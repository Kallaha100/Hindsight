#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod compile;
mod edit;
mod report;
mod share;
mod soundboard;
mod supervisor;
mod update;

use parking_lot::Mutex;
use recorder::config::Config;
use recorder::save::{meta_dir, Clip};
use recorder::Command;
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use supervisor::Supervisor;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_dialog::DialogExt;

struct App {
    config: Mutex<Config>,
    paused: Mutex<bool>,
    sup: Supervisor,
    share: share::Sharing,
    exporting: edit::Exporting,
    picked: edit::Picked,
    updates: update::Updates,
    soundboard: soundboard::Soundboard,
    comp: compile::Compiling,
    /// Older clips are being combined. Set to stop it.
    combining: Mutex<Option<Arc<AtomicBool>>>,
}
impl App {
    /// A clip or compilation is being worked on right now.
    fn is_busy(&self) -> bool {
        self.exporting.active() || self.share.active() || self.comp.active() || self.combining.lock().is_some()
    }
}
type Res<T> = Result<T, String>;
fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn config_path(app: &AppHandle) -> PathBuf {
    // Lets tests run without touching real settings.
    if let Some(d) = std::env::var_os("HINDSIGHT_DATA") {
        return PathBuf::from(d).join("config.json");
    }
    app.path().app_config_dir().unwrap_or_default().join("config.json")
}

fn load(path: &Path) -> Config {
    match fs::read(path).map(|b| serde_json::from_slice::<Config>(&b)) {
        Ok(Ok(c)) => c.sanitized(),
        Ok(Err(_)) => {
            // Keep the unreadable file for inspection instead of silently losing it.
            let _ = fs::rename(path, path.with_extension("broken.json"));
            Config::default()
        }
        Err(_) => Config::default(),
    }
}

/// Write to a side file first so a crash cannot leave half a config behind.
fn store(path: &Path, c: &Config) -> Res<()> {
    fs::create_dir_all(path.parent().ok_or("no folder")?).map_err(text)?;
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(c).map_err(text)?).map_err(text)?;
    fs::rename(&tmp, path).map_err(text)
}

#[derive(Serialize)]
struct Info {
    config: Config,
    monitors: Vec<recorder::video::MonitorInfo>,
    mics: Vec<recorder::audio::MicInfo>,
    paused: bool,
    autostart: bool,
}

#[tauri::command(async)]
fn info(app: AppHandle, st: State<App>) -> Info {
    // A fresh thread, because COM setup belongs to the thread that uses it.
    let mics = std::thread::spawn(|| {
        let _com = recorder::Com::init();
        let c = recorder::soundboard::cable();
        (recorder::audio::mics().unwrap_or_default(), c)
    });
    let (mut mics, cable) = mics.join().unwrap_or_default();
    // The soundboard's own output is not a microphone to record.
    if st.config.lock().soundboard.on {
        mics.retain(|m| cable.as_ref().is_none_or(|c| c.capture != m.id));
    }
    Info {
        config: st.config.lock().clone(),
        monitors: recorder::video::monitors(),
        mics,
        paused: *st.paused.lock(),
        autostart: app.autolaunch().is_enabled().unwrap_or(false),
    }
}

#[tauri::command(async)]
fn set_config(app: AppHandle, config: Config) -> Res<Config> {
    change_config(&app, config)
}

fn change_config(app: &AppHandle, config: Config) -> Res<Config> {
    let st = app.state::<App>();
    let config = config.sanitized();
    if recorder::ui::parse_hotkey(&config.hotkey).is_none() {
        return Err("That hotkey can't be used. Combine Ctrl, Alt or Win with another key.".into());
    }
    soundboard::check_hotkeys(&config)?;
    fs::create_dir_all(&config.clips_dir).map_err(|e| format!("Can't use that folder: {e}"))?;
    let _ = app.asset_protocol_scope().allow_directory(&config.clips_dir, true);
    store(&config_path(app), &config)?;
    *st.config.lock() = config.clone();
    st.sup.send(&Command::Config { config: Box::new(config.clone()) });
    soundboard::apply(app, &config);
    Ok(config)
}

/// Called once the user has accepted how the app works. Nothing is recorded before that.
#[tauri::command]
fn begin(st: State<App>) {
    st.sup.start(st.config.lock().clone());
}

#[tauri::command]
fn save_clip(st: State<App>) {
    st.sup.send(&Command::Save);
}

#[tauri::command]
fn set_paused(app: AppHandle, on: bool) {
    pause(&app, on);
}

fn pause(app: &AppHandle, on: bool) {
    let st = app.state::<App>();
    *st.paused.lock() = on;
    st.sup.set_paused(on);
    let _ = app.emit("paused", on);
}

#[tauri::command]
fn set_autostart(app: AppHandle, on: bool) -> Res<()> {
    let a = app.autolaunch();
    if on { a.enable() } else { a.disable() }.map_err(text)
}

#[derive(Serialize)]
struct Listed {
    #[serde(flatten)]
    clip: Clip,
    /// There is an unfinished edit of this clip.
    edited: bool,
    /// It was edited, came out of an edit, or is part of one.
    used: bool,
    bytes: u64,
}

/// "Start with Windows" may still point at a copy from before Hindsight was installed.
fn fix_autostart(app: &AppHandle) {
    let installed = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join("uninstall.exe").exists())).unwrap_or(false);
    let a = app.autolaunch();
    if installed && a.is_enabled().unwrap_or(false) {
        let _ = a.enable();
    }
}

#[tauri::command(async)]
fn clips(st: State<App>) -> Vec<Listed> {
    let all = all_clips(&st);
    let drafts: Vec<Option<HashSet<String>>> = all.iter().map(draft).collect();
    // A clip is used if it was edited, came out of an edit, or is part of another clip.
    let parts: HashSet<&String> = drafts.iter().flatten().flatten().chain(all.iter().flat_map(|c| &c.made_from)).collect();
    let used: Vec<bool> = all
        .iter()
        .zip(&drafts)
        // Clips saved before version 1.0.1 don't say where they came from, only their name does.
        .map(|(c, d)| d.is_some() || !c.made_from.is_empty() || c.title.ends_with(" edited") || c.file.file_name().is_some_and(|n| parts.contains(&n.to_string_lossy().into_owned())))
        .collect();
    let edited: Vec<bool> = drafts.iter().map(|d| d.is_some()).collect();
    all.into_iter().zip(edited).zip(used).map(|((clip, edited), used)| Listed { bytes: fs::metadata(&clip.file).map_or(0, |m| m.len()), clip, edited, used }).collect()
}

/// The clips an unfinished edit is made of, or nothing if there is no such edit.
fn draft(c: &Clip) -> Option<HashSet<String>> {
    let b = fs::read(meta_dir(c.file.parent()?).join(c.file.with_extension("edit").file_name()?)).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&b).unwrap_or_default();
    Some(v["edit"]["segments"].as_array().into_iter().flatten().filter_map(|s| Some(Path::new(s["file"].as_str()?).file_name()?.to_string_lossy().into_owned())).collect())
}

fn all_clips(st: &App) -> Vec<Clip> {
    let dir = st.config.lock().clips_dir.clone();
    let mut v: Vec<Clip> = fs::read_dir(meta_dir(&dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_slice::<Clip>(&fs::read(e.path()).ok()?).ok())
        .filter_map(|mut c| {
            // The folder may have been moved since the clip was saved.
            c.file = dir.join(c.file.file_name()?);
            c.thumb = c.thumb.and_then(|t| Some(meta_dir(&dir).join(t.file_name()?)));
            c.file.exists().then_some(c)
        })
        .collect();
    v.sort_by(|a, b| b.created.cmp(&a.created));
    v
}

/// Only files that are clips in our own folder may be touched from the UI.
fn own_clip(st: &App, file: &Path) -> Res<PathBuf> {
    let p = st.config.lock().clips_dir.join(file.file_name().ok_or("Not a clip")?);
    (p.extension().is_some_and(|e| e == "mp4") && p.exists()).then_some(p).ok_or_else(|| "That clip no longer exists".into())
}

/// Stop converting a clip that is about to be deleted, so the file is free.
fn app_share_release(st: &App, file: &Path) {
    if st.share.cancel_if(file) {
        std::thread::sleep(std::time::Duration::from_millis(400));
    }
}

/// Moves clips to the Recycle Bin. Returns how many went.
#[tauri::command(async)]
fn delete_clips(st: State<App>, files: Vec<PathBuf>) -> Res<usize> {
    let mut failed = None;
    let mut gone = 0;
    for f in &files {
        match delete(&st, f) {
            Ok(()) => gone += 1,
            Err(e) => failed = Some(e),
        }
    }
    match failed {
        Some(e) => Err(format!("{} of {} clips couldn't be deleted. {e}", files.len() - gone, files.len())),
        None => Ok(gone),
    }
}

#[derive(Serialize)]
struct Combined {
    /// How many longer clips there are now, and from how many.
    made: usize,
    from: usize,
    editing: usize,
    unsure: usize,
    /// Originals that couldn't be moved to the Recycle Bin.
    left: usize,
}

/// Makes one clip of each group of saved clips that overlap. The originals go to the Recycle Bin.
#[tauri::command(async)]
fn combine_clips(app: AppHandle, st: State<App>) -> Res<Option<Combined>> {
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut g = st.combining.lock();
        if g.is_some() {
            return Err("Clips are already being combined".into());
        }
        *g = Some(cancel.clone());
    }
    let dir = st.config.lock().clips_dir.clone();
    let all = all_clips(&st);
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        recorder::combine::run(&dir, &all, &cancel, &|v| {
            let _ = app.emit("combining", v);
        })
    }));
    let out = match r {
        Ok(Ok(r)) => {
            let from: Vec<&PathBuf> = r.made.iter().flat_map(|m| &m.1).collect();
            let left = from.iter().filter(|f| delete(&st, f).is_err()).count();
            Ok(Some(Combined { made: r.made.len(), from: from.len(), editing: r.editing, unsure: r.unsure, left }))
        }
        Ok(Err(_)) if cancel.load(Relaxed) => Ok(None),
        Ok(Err(e)) => Err(format!("Couldn't combine the clips: {e:#}")),
        Err(_) => Err("Couldn't combine the clips".into()),
    };
    *st.combining.lock() = None;
    out
}

#[tauri::command]
fn cancel_combine(st: State<App>) {
    if let Some(c) = st.combining.lock().as_ref() {
        c.store(true, Relaxed);
    }
}

fn delete(st: &App, file: &Path) -> Res<()> {
    let p = own_clip(st, file)?;
    app_share_release(st, &p);
    trash::delete(&p).map_err(|e| format!("Couldn't move it to the Recycle Bin: {e}"))?;
    let meta = meta_dir(&st.config.lock().clips_dir);
    for d in fs::read_dir(meta.join("shared")).into_iter().flatten().flatten() {
        let _ = fs::remove_file(d.path().join(p.file_name().unwrap_or_default()));
    }
    // Its details stay for now, counted from today, in case it is restored.
    for ext in ["json", "jpg", "edit"] {
        let details = meta.join(p.with_extension(ext).file_name().unwrap_or_default());
        if let Ok(f) = fs::File::options().write(true).open(details) {
            let _ = f.set_modified(std::time::SystemTime::now());
        }
    }
    Ok(())
}

#[tauri::command]
fn reveal(st: State<App>, file: Option<PathBuf>) -> Res<()> {
    if let Some(f) = file {
        return show_in_folder(&compile::video(&st, &f)?);
    }
    let d = st.config.lock().clips_dir.clone();
    fs::create_dir_all(&d).map_err(text)?;
    std::process::Command::new("explorer.exe").arg(d).spawn().map(|_| ()).map_err(text)
}

fn show_in_folder(file: &Path) -> Res<()> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", file.display())).spawn().map(|_| ()).map_err(text)
}

#[tauri::command(async)]
fn pick_folder(app: AppHandle) -> Option<PathBuf> {
    app.dialog().file().blocking_pick_folder()?.into_path().ok()
}

#[tauri::command(async)]
fn pick_game(app: AppHandle) -> Option<String> {
    let p = app.dialog().file().add_filter("Programs", &["exe"]).blocking_pick_file()?.into_path().ok()?;
    Some(recorder::util::exe_name(&p.to_string_lossy()))
}

fn open_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    // Built on demand and destroyed on close, so the tray app stays small.
    let app = app.clone();
    std::thread::spawn(move || {
        let w = WebviewWindowBuilder::new(&app, "main", WebviewUrl::App("index.html".into()))
            .title("Hindsight")
            .inner_size(1180.0, 780.0)
            .min_inner_size(860.0, 600.0)
            .theme(Some(tauri::Theme::Dark))
            .background_color(tauri::window::Color(23, 24, 28, 255));
        let _ = if aside() { w.position(-9000.0, -9000.0).focused(false).skip_taskbar(true) } else { w.center() }.build();
    });
}

/// Tests stay out of the way of whatever the user is doing.
pub fn aside() -> bool {
    std::env::var_os("HINDSIGHT_DATA").and(std::env::var_os("HINDSIGHT_TEST_ASIDE")).is_some()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "--recorder") {
        let cfg = args.get(2).and_then(|c| serde_json::from_str(c).ok()).unwrap_or_default();
        recorder::run_process(cfg, true);
        return;
    }
    let hidden = args.iter().any(|a| a == "--hidden");
    let mut builder = tauri::Builder::default();
    // Test copies have their own settings folder and may run beside the real one.
    if std::env::var_os("HINDSIGHT_DATA").is_none() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| open_window(app)));
    }
    builder
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec!["--hidden"])))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![info, set_config, begin, save_clip, set_paused, set_autostart, clips, delete_clips, combine_clips, cancel_combine, reveal, pick_folder, pick_game, share::share, share::share_info, share::set_share_limit, share::share_edit, share::share_again, share::share_drag, share::share_copy, edit::track_audio, edit::clean_audio, edit::load_edit, edit::store_edit, edit::filmstrip, edit::pick_sound, edit::sound_audio, edit::export_edit, edit::cancel_export, update::update_status, update::check_update, update::install_update, soundboard::soundboard_info, soundboard::soundboard_on, soundboard::soundboard_add, soundboard::soundboard_remove, soundboard::soundboard_play, soundboard::soundboard_stop, soundboard::install_cable, soundboard::open_page, compile::comp_load, compile::comp_store, compile::comp_pick, compile::comp_import, compile::comp_render, compile::comp_save_to, compile::comp_pictures, compile::comp_size, compile::comp_save, compile::comp_show, compile::comp_cancel, compile::comp_listen, compile::speech_info, compile::speech_get, compile::speech_remove, report::log_problem, report::report_text, report::report_save, report::report_show])
        .setup(move |app| {
            let h = app.handle().clone();
            report::start(&h);
            let config = load(&config_path(&h));
            let _ = h.asset_protocol_scope().allow_directory(&config.clips_dir, true);
            recorder::share::clean(&config.clips_dir);
            let ready = config.setup_done;
            let sup = Supervisor::new(h.clone());
            if ready {
                sup.start(config.clone());
            }
            app.manage(App { config: Mutex::new(config.clone()), soundboard: Default::default(), paused: Mutex::new(false), sup, share: Default::default(), exporting: Default::default(), picked: Default::default(), updates: Default::default(), comp: Default::default(), combining: Default::default() });
            update::start(h.clone());
            soundboard::apply(&h, &config);
            fix_autostart(&h);

            let open = MenuItem::with_id(app, "open", "Open Hindsight", true, None::<&str>)?;
            let save = MenuItem::with_id(app, "save", "Save clip now", true, None::<&str>)?;
            let pause_item = MenuItem::with_id(app, "pause", "Pause or resume recording", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let mut tray = TrayIconBuilder::with_id("tray")
                .tooltip("Hindsight")
                .menu(&Menu::with_items(app, &[&open, &save, &pause_item, &quit])?)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, e| match e.id().as_ref() {
                    "open" => open_window(app),
                    "save" => app.state::<App>().sup.send(&Command::Save),
                    "pause" => {
                        let on = !*app.state::<App>().paused.lock();
                        pause(app, on)
                    }
                    "quit" => {
                        app.state::<App>().sup.stop();
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|t, e| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                        open_window(t.app_handle());
                    }
                });
            if let Some(i) = app.default_window_icon() {
                tray = tray.icon(i.clone());
            }
            tray.build(app)?;
            if !hidden || !ready {
                open_window(&h);
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Hindsight could not start")
        .run(|_, e| {
            // Closing the window keeps recording from the tray.
            if let tauri::RunEvent::ExitRequested { code: None, api, .. } = e {
                api.prevent_exit();
            }
        });
}
