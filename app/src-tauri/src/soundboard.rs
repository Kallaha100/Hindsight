//! The soundboard's settings, sounds and hotkeys. The sound itself is handled in recorder::soundboard.
use crate::{change_config, config_path, text, App, Res};
use parking_lot::Mutex;
use recorder::config::{Config, Sound};
use recorder::save::tool;
use recorder::soundboard::{cable, real_mic, Board, Cable, Status};
use recorder::Command;
use serde::Serialize;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use tauri::{AppHandle, Emitter, Manager, State};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey};
use windows::Win32::UI::WindowsAndMessaging::*;

const NO_WINDOW: u32 = 0x0800_0000;
const LONGEST: &str = "120"; // seconds

#[derive(Default)]
pub struct Soundboard {
    board: Mutex<Option<Board>>,
    status: Mutex<Status>,
    /// Hotkeys another program already uses.
    taken: Mutex<Vec<String>>,
    keys: AtomicU32,
}

fn sounds_dir(app: &AppHandle) -> PathBuf {
    config_path(app).with_file_name("sounds")
}

/// Starts, changes or stops the soundboard to match the settings.
pub fn apply(app: &AppHandle, c: &Config) {
    let st = app.state::<App>();
    let mut set = c.soundboard.clone();
    set.mic = c.mic.clone();
    let mut b = st.soundboard.board.lock();
    let was = b.is_some();
    match (&*b, set.on) {
        (Some(b), true) => b.set(set),
        (None, true) => {
            recorder::full_speed();
            let (a1, a2) = (app.clone(), app.clone());
            *b = Some(Board::start(
                set,
                move |s| {
                    let old = std::mem::replace(&mut *a1.state::<App>().soundboard.status.lock(), s.clone());
                    if let Some(p) = s.problem.as_ref().filter(|p| old.problem.as_ref() != Some(p)) {
                        crate::report::log(&format!("soundboard: {p}"));
                    }
                    let _ = a1.emit("soundboard", s);
                },
                move |part| a2.state::<App>().sup.send(&Command::Played { part }),
            ));
        }
        (Some(_), false) => {
            *b = None;
            *st.soundboard.status.lock() = Status::default();
        }
        (None, false) => {}
    }
    drop(b);
    if was || c.soundboard.on {
        bind(app, c);
    }
}

// ---- hotkeys ----

const REBIND: u32 = WM_APP + 1;

fn bind(app: &AppHandle, c: &Config) {
    let b = &c.soundboard;
    let mut keys: Vec<(Option<String>, String)> = vec![];
    if b.on {
        keys.extend(b.stop_hotkey.clone().map(|k| (None, k)));
        keys.extend(b.sounds.iter().filter_map(|s| Some((Some(s.id.clone()), s.hotkey.clone()?))));
    }
    let st = app.state::<App>();
    let mut id = st.soundboard.keys.load(Relaxed);
    if id == 0 {
        let (tx, rx) = std::sync::mpsc::channel();
        let app = app.clone();
        std::thread::spawn(move || listen(&app, tx));
        id = rx.recv().unwrap_or(0);
        st.soundboard.keys.store(id, Relaxed);
    }
    let p = Box::into_raw(Box::new(keys));
    unsafe {
        if PostThreadMessageW(id, REBIND, WPARAM(p as usize), LPARAM(0)).is_err() {
            drop(Box::from_raw(p));
        }
    }
}

type Keys = Vec<(Option<String>, String)>;

fn listen(app: &AppHandle, ready: std::sync::mpsc::Sender<u32>) {
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE); // creates the message queue
        let _ = ready.send(GetCurrentThreadId());
        let mut keys: Keys = vec![];
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            match msg.message {
                REBIND => {
                    (0..keys.len()).for_each(|i| drop(UnregisterHotKey(None, i as i32 + 1)));
                    keys = *Box::from_raw(msg.wParam.0 as *mut Keys);
                    let ok = |i: usize, k: &str| recorder::ui::parse_hotkey(k).is_some_and(|(m, v)| RegisterHotKey(None, i as i32 + 1, m, v).is_ok());
                    let taken: Vec<String> = keys.iter().enumerate().filter(|(i, k)| !ok(*i, &k.1)).map(|(_, k)| k.1.clone()).collect();
                    *app.state::<App>().soundboard.taken.lock() = taken.clone();
                    let _ = app.emit("soundboard-taken", taken);
                }
                WM_HOTKEY => match keys.get(msg.wParam.0.wrapping_sub(1)) {
                    Some((Some(id), _)) => drop(play(app, id)),
                    Some((None, _)) => stop(app),
                    None => {}
                },
                _ => {}
            }
        }
    }
}

/// Every hotkey must work and be used only once.
pub fn check_hotkeys(c: &Config) -> Res<()> {
    let b = &c.soundboard;
    let mut seen: Vec<(String, String)> = vec![(c.hotkey.to_lowercase(), "saving a clip".into())];
    let all = b.stop_hotkey.iter().map(|k| (k, "stopping sounds")).chain(b.sounds.iter().filter_map(|s| Some((s.hotkey.as_ref()?, s.name.as_str()))));
    for (k, name) in all {
        if recorder::ui::parse_hotkey(k).is_none() {
            return Err("That hotkey can't be used. Combine Ctrl, Alt or Win with another key.".into());
        }
        if let Some((_, other)) = seen.iter().find(|s| s.0 == k.to_lowercase()) {
            return Err(format!("{k} is already used for {other}"));
        }
        seen.push((k.to_lowercase(), name.into()));
    }
    Ok(())
}

// ---- called from the interface ----

fn play(app: &AppHandle, id: &str) -> Res<()> {
    let st = app.state::<App>();
    let s = st.config.lock().soundboard.sounds.iter().find(|s| s.id == id).cloned().ok_or("That sound no longer exists")?;
    let b = st.soundboard.board.lock();
    let b = b.as_ref().ok_or("Turn the soundboard on first")?;
    b.play(id, sounds_dir(app).join(format!("{id}.pcm")), s.percent as f32 / 100.0).map_err(|_| format!("{} is missing. Remove it and add it again.", s.name))
}

fn stop(app: &AppHandle) {
    if let Some(b) = &*app.state::<App>().soundboard.board.lock() {
        b.stop_sounds();
    }
}

#[derive(Serialize)]
pub struct Info {
    cable: Option<Cable>,
    status: Status,
    taken: Vec<String>,
    /// Windows plays everything into the virtual microphone, so the user hears nothing.
    swallowed: bool,
}

fn with_com<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    std::thread::spawn(|| {
        let _com = recorder::Com::init();
        f()
    })
    .join()
    .ok()
}

#[tauri::command(async)]
pub fn soundboard_info(st: State<App>) -> Info {
    let (cable, swallowed) = with_com(|| {
        let c = cable();
        let s = c.as_ref().is_some_and(|c| recorder::audio::default_speaker().as_ref() == Some(&c.render));
        (c, s)
    })
    .unwrap_or_default();
    Info { cable, swallowed, status: st.soundboard.status.lock().clone(), taken: st.soundboard.taken.lock().clone() }
}

#[tauri::command(async)]
pub fn soundboard_on(app: AppHandle, on: bool) -> Res<Config> {
    let mut c = app.state::<App>().config.lock().clone();
    if on && c.mic.is_none() {
        // Remember the real microphone, because Windows' default may become the virtual one.
        c.mic = with_com(|| real_mic(None, cable().as_ref())).flatten();
    }
    c.soundboard.on = on;
    change_config(&app, c)
}

/// Lets the user pick sound files and keeps a ready-to-play copy of each.
#[tauri::command(async)]
pub fn soundboard_add(app: AppHandle) -> Res<Config> {
    use tauri_plugin_dialog::DialogExt;
    let files: Vec<PathBuf> = match std::env::var_os("HINDSIGHT_DATA").and(std::env::var_os("HINDSIGHT_TEST_SOUND")) {
        Some(t) => vec![t.into()], // tests can't click the Windows file dialog
        None => app.dialog().file().add_filter("Sounds", &["mp3", "wav", "m4a", "aac", "ogg", "opus", "flac", "wma"]).blocking_pick_files().unwrap_or_default().into_iter().filter_map(|f| f.into_path().ok()).collect(),
    };
    let dir = sounds_dir(&app);
    fs::create_dir_all(&dir).map_err(text)?;
    let mut new = vec![];
    let mut failed = None;
    for f in files {
        let name = f.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let id = format!("{:x}{}", chrono::Local::now().timestamp_micros(), new.len());
        let (part, out) = (dir.join(format!("{id}.part")), dir.join(format!("{id}.pcm")));
        let ok = std::process::Command::new(tool("ffmpeg"))
            .args(["-v", "error", "-nostdin", "-y", "-i"])
            .arg(&f)
            .args(["-map", "0:a:0", "-t", LONGEST, "-ac", "2", "-ar", "48000", "-f", "s16le"])
            .arg(&part)
            .creation_flags(NO_WINDOW)
            .status()
            .is_ok_and(|s| s.success());
        let bytes = fs::metadata(&part).map_or(0, |m| m.len());
        if !ok || bytes < 4 || fs::rename(&part, &out).is_err() {
            let _ = fs::remove_file(&part);
            failed = Some(name);
            continue;
        }
        new.push(Sound { id, name, hotkey: None, percent: 100, seconds: bytes as f64 / 192_000.0 });
    }
    let mut c = app.state::<App>().config.lock().clone();
    if c.soundboard.sounds.len() + new.len() > 100 {
        new.iter().for_each(|s| drop(fs::remove_file(dir.join(format!("{}.pcm", s.id)))));
        return Err("There is room for 100 sounds. Remove some first.".into());
    }
    c.soundboard.sounds.extend(new);
    let c = change_config(&app, c)?;
    if let Some(n) = failed {
        let _ = app.emit("config", &c); // keep the ones that did work
        return Err(format!("{n} has no sound Hindsight can read"));
    }
    Ok(c)
}

#[tauri::command(async)]
pub fn soundboard_remove(app: AppHandle, id: String) -> Res<Config> {
    let mut c = app.state::<App>().config.lock().clone();
    let known = c.soundboard.sounds.iter().any(|s| s.id == id);
    c.soundboard.sounds.retain(|s| s.id != id);
    let c = change_config(&app, c)?;
    if known {
        let _ = fs::remove_file(sounds_dir(&app).join(format!("{id}.pcm"))); // our own copy, not the user's file
    }
    Ok(c)
}

#[tauri::command(async)]
pub fn soundboard_play(app: AppHandle, id: String) -> Res<()> {
    play(&app, &id)
}

#[tauri::command(async)]
pub fn soundboard_stop(app: AppHandle) {
    stop(&app)
}

// VB-Audio's own package, unchanged. Only this exact file is accepted, whatever the server sends.
const CABLE_URL: &str = "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip";
const CABLE_SHA256: &str = "bc44e8974191a5a2427d6c979e2dab08dbb09925f3f435dfa2f0ba3e45b6eb90";
const CABLE_BYTES: u64 = 1_324_680;

async fn download_cable(url: &str) -> Res<Vec<u8>> {
    use sha2::{Digest, Sha256};
    let offline = |_| "Couldn't download VB-CABLE. Check your internet connection, or get it from VB-Audio's website.".to_string();
    // The same one as the updater. Only fails if that has already set it.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(60)).build().map_err(text)?;
    let r = client.get(url).send().await.and_then(|r| r.error_for_status()).map_err(offline)?;
    let other = || "VB-Audio's download has changed, so Hindsight didn't open it. Get VB-CABLE from their website instead.".to_string();
    if r.content_length().is_some_and(|n| n != CABLE_BYTES) {
        return Err(other());
    }
    let b = r.bytes().await.map_err(offline)?;
    let sum: String = Sha256::digest(&b).iter().map(|x| format!("{x:02x}")).collect();
    if sum == CABLE_SHA256 { Ok(b.to_vec()) } else { Err(other()) }
}

/// Unpacks into an empty folder and returns the setup program.
fn unpack_cable(zip: &[u8], dir: &std::path::Path) -> Res<PathBuf> {
    let _ = fs::remove_dir_all(dir);
    fs::create_dir_all(dir).map_err(text)?;
    let pack = dir.join("pack.zip");
    fs::write(&pack, zip).map_err(text)?;
    let tar = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32\\tar.exe");
    let ok = std::process::Command::new(tar).arg("-xf").arg(&pack).arg("-C").arg(dir).creation_flags(NO_WINDOW).status().is_ok_and(|s| s.success());
    let _ = fs::remove_file(pack);
    let setup = dir.join("VBCABLE_Setup_x64.exe");
    (ok && setup.exists()).then_some(setup).ok_or_else(|| "VB-CABLE couldn't be unpacked".into())
}

/// Downloads VB-CABLE and opens VB-Audio's own setup. Windows asks the user for permission first.
#[tauri::command]
pub async fn install_cable(app: AppHandle) -> Res<()> {
    let zip = download_cable(CABLE_URL).await?;
    let dir = app.path().app_local_data_dir().map_err(text)?.join("vbcable");
    tauri::async_runtime::spawn_blocking(move || {
        use windows::core::{w, HSTRING};
        let setup = unpack_cable(&zip, &dir)?;
        let _com = recorder::Com::init();
        let r = unsafe { windows::Win32::UI::Shell::ShellExecuteW(None, w!("runas"), &HSTRING::from(setup.as_os_str()), None, &HSTRING::from(dir.as_os_str()), SW_SHOWNORMAL) };
        if r.0 as usize > 32 { Ok(()) } else { Err("The setup wasn't started".into()) }
    })
    .await
    .map_err(text)?
}

#[tauri::command]
pub fn open_page(page: String) -> Res<()> {
    let url = match page.as_str() {
        "cable" => "https://vb-audio.com/Cable/",
        "sound" => "ms-settings:sound",
        _ => return Err("Unknown page".into()),
    };
    std::process::Command::new("explorer.exe").arg(url).spawn().map(|_| ()).map_err(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Goes online: cargo test -p hindsight -- --ignored vb_cable
    #[test]
    #[ignore]
    fn vb_cable_download_is_checked() {
        let get = |u: &str| tauri::async_runtime::block_on(download_cable(u));
        let dir = std::env::temp_dir().join("hindsight-vbcable-test");
        let setup = unpack_cable(&get(CABLE_URL).unwrap(), &dir).unwrap();
        assert!(fs::metadata(setup).unwrap().len() > 500_000 && !dir.join("pack.zip").exists());
        let _ = fs::remove_dir_all(dir);
        // An older package from the same place, and a file that isn't there.
        assert!(get(&CABLE_URL.replace("46", "43")).unwrap_err().contains("has changed"));
        assert!(get(&CABLE_URL.replace("46", "0")).unwrap_err().contains("Couldn't download"));
    }
}
