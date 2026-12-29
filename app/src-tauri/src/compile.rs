//! The compilation maker (beta): other videos, finished edits, speech recognition and saving.
use crate::edit::{decode, prepare, Request};
use crate::{all_clips, config_path, own_clip, show_in_folder, text, App, Res};
use parking_lot::Mutex;
use recorder::compile::{import, join, Part, Picture, Plan};
use recorder::edit::{render, Overlay, Sound};
use recorder::save::{meta_dir, safe_name, Clip};
use recorder::speech::{listen, Cue, Voice, FINDER, MODEL};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};

const NO_WINDOW: u32 = 0x0800_0000;

#[derive(Default)]
pub struct Compiling {
    /// What is being worked on, and how to stop it.
    jobs: Mutex<HashMap<&'static str, Arc<AtomicBool>>>,
    /// Files the user chose that were not looked at yet.
    chosen: Mutex<HashSet<PathBuf>>,
    /// Videos outside the list of clips: files the user added, and finished edits. The interface can't use any others.
    videos: Mutex<HashMap<PathBuf, Clip>>,
    save_to: Mutex<Option<PathBuf>>,
    folder: Mutex<Option<PathBuf>>,
    saved: Mutex<Option<PathBuf>>,
}

impl Compiling {
    pub fn active(&self) -> bool {
        !self.jobs.lock().is_empty()
    }
    pub fn videos(&self) -> Vec<Clip> {
        self.videos.lock().values().cloned().collect()
    }
}

/// Runs one job of a kind at a time and tells the interface how far it is.
fn job<T>(app: &AppHandle, kind: &'static str, f: impl FnOnce(&AtomicBool, &dyn Fn(f64)) -> Res<T>) -> Res<T> {
    let st = app.state::<App>();
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut g = st.comp.jobs.lock();
        if g.contains_key(kind) {
            return Err("That is already being done".into());
        }
        g.insert(kind, cancel.clone());
    }
    struct Done<'a>(&'a App, &'static str);
    impl Drop for Done<'_> {
        fn drop(&mut self) {
            self.0.comp.jobs.lock().remove(self.1);
        }
    }
    let _done = Done(&st, kind);
    #[derive(Clone, Serialize)]
    struct Step {
        kind: &'static str,
        value: f64,
    }
    let r = f(&cancel, &|value| drop(app.emit("comp", Step { kind, value })));
    if cancel.load(Relaxed) { Err("Cancelled".into()) } else { r }
}

#[tauri::command]
pub fn comp_cancel(st: State<App>, kind: String) {
    if let Some(c) = st.comp.jobs.lock().get(kind.as_str()) {
        c.store(true, Relaxed);
    }
}

fn dir(st: &App) -> PathBuf {
    meta_dir(&st.config.lock().clips_dir).join("compilation")
}

/// A clip, or a video that is part of the compilation.
pub fn video(st: &App, file: &Path) -> Res<PathBuf> {
    if st.comp.videos.lock().contains_key(file) {
        return file.exists().then(|| file.to_path_buf()).ok_or_else(|| format!("{} was moved or deleted", file.file_name().unwrap_or_default().to_string_lossy()));
    }
    own_clip(st, file)
}

fn allow(app: &AppHandle, st: &App, c: &Clip) {
    let _ = app.asset_protocol_scope().allow_file(&c.file);
    st.comp.videos.lock().insert(c.file.clone(), c.clone());
}

// ---- the unfinished compilation ----

fn files<'a>(v: &'a Value, list: &str) -> impl Iterator<Item = &'a Value> {
    v[list].as_array().into_iter().flatten()
}

/// Sounds in the compilation and in the edits inside it.
fn sounds(p: &Value) -> Vec<PathBuf> {
    files(p, "sounds").chain(files(p, "items").flat_map(|i| files(&i["edit"], "sounds"))).filter_map(|s| s["file"].as_str()).map(PathBuf::from).collect()
}

#[derive(Serialize)]
pub struct Loaded {
    project: Value,
    missing: Vec<String>,
}

/// Reads the compilation that was being made, without the videos that no longer exist.
#[tauri::command(async)]
pub fn comp_load(app: AppHandle, st: State<App>) -> Option<Loaded> {
    let d = dir(&st);
    let mut p: Value = serde_json::from_slice(&fs::read(d.join("project.json")).ok()?).ok()?;
    // The clips folder may have been moved, so files in it are found by name.
    let place = |c: &mut Value| -> Option<Clip> {
        let mut clip: Clip = serde_json::from_value(c.clone()).ok()?;
        let name = clip.file.file_name()?.to_owned();
        let inside = clip.file.parent().is_some_and(|x| x.ends_with(".hindsight/compilation"));
        let mine = clip.file.parent().is_some_and(|x| x.join(".hindsight").join(Path::new(&name).with_extension("json")).exists()) || d.parent()?.join(Path::new(&name).with_extension("json")).exists();
        if inside {
            clip.file = d.join(&name);
        } else if mine {
            clip.file = own_clip(&st, &clip.file).ok()?;
        }
        if !clip.file.exists() {
            return None;
        }
        if inside || !mine {
            clip.thumb = clip.thumb.and_then(|t| Some(d.join(t.file_name()?)));
            allow(&app, &st, &clip);
        }
        *c = serde_json::to_value(&clip).ok()?;
        Some(clip)
    };
    let mut missing = vec![];
    let mut used: HashSet<PathBuf> = HashSet::new();
    let mut note = |c: &Clip| used.extend([Some(c.file.clone()), c.thumb.clone()].into_iter().flatten());
    if let Some(items) = p["items"].as_array_mut() {
        items.retain_mut(|i| match place(&mut i["source"]) {
            Some(c) => {
                note(&c);
                true
            }
            None => {
                missing.push(i["source"]["title"].as_str().unwrap_or("A video").to_string());
                false
            }
        });
    }
    let needed: Vec<String> = files(&p, "items").filter_map(|i| i["render"].as_u64()).map(|n| n.to_string()).collect();
    if let Some(r) = p["renders"].as_object_mut() {
        r.retain(|k, c| needed.contains(k) && place(c).inspect(&mut note).is_some());
    }
    st.picks(sounds(&p));
    // Finished edits and copies that nothing refers to anymore.
    if !st.comp.active() {
        for f in fs::read_dir(&d).into_iter().flatten().flatten().map(|e| e.path()) {
            if f.extension().is_some_and(|e| e == "mp4" || e == "jpg") && !used.contains(&f) {
                let _ = fs::remove_file(f);
            } else if f.is_dir() && f.file_name().is_some_and(|n| n.to_string_lossy().starts_with("tmp-")) {
                let _ = fs::remove_dir_all(f);
            }
        }
    }
    Some(Loaded { project: p, missing })
}

#[tauri::command(async)]
pub fn comp_store(st: State<App>, project: Value) -> Res<()> {
    let clips = files(&project, "items").map(|i| &i["source"]).chain(project["renders"].as_object().into_iter().flat_map(|r| r.values()));
    for f in clips.filter_map(|c| c["file"].as_str()) {
        // One that was just deleted is left out the next time this is opened.
        if !st.comp.videos.lock().contains_key(Path::new(f)) && Path::new(f).exists() {
            own_clip(&st, Path::new(f))?;
        }
    }
    if !sounds(&project).iter().all(|f| st.has_picked(f)) {
        return Err("Choose that sound again".into());
    }
    let d = dir(&st);
    fs::create_dir_all(&d).map_err(text)?;
    let tmp = d.join("project.tmp");
    fs::write(&tmp, project.to_string()).and_then(|_| fs::rename(&tmp, d.join("project.json"))).map_err(|e| format!("Couldn't remember this compilation: {e}"))
}

// ---- videos ----

#[tauri::command(async)]
pub fn comp_pick(app: AppHandle, st: State<App>) -> Vec<PathBuf> {
    use tauri_plugin_dialog::DialogExt;
    let f: Vec<PathBuf> = match std::env::var_os("HINDSIGHT_DATA").and(std::env::var_os("HINDSIGHT_TEST_VIDEOS")) {
        Some(t) => std::env::split_paths(&t).collect(), // tests can't click the Windows file dialog
        None => app.dialog().file().add_filter("Videos", &["mp4", "mov", "m4v", "mkv", "webm", "avi", "wmv", "flv", "ts", "mts", "m2ts", "mpg", "mpeg", "3gp", "gif"]).blocking_pick_files().unwrap_or_default().into_iter().filter_map(|f| f.into_path().ok()).collect(),
    };
    st.comp.chosen.lock().extend(f.iter().cloned());
    f
}

#[tauri::command(async)]
pub fn comp_import(app: AppHandle, st: State<App>, file: PathBuf) -> Res<Clip> {
    if !st.comp.chosen.lock().contains(&file) {
        return Err("Choose that video again".into());
    }
    // One of Hindsight's own has separate sound tracks, which would be lost.
    if let Some(c) = all_clips(&st).into_iter().find(|c| c.file == file) {
        return Ok(c);
    }
    let m = fs::metadata(&file).map_err(text)?;
    let sum = Sha256::digest(format!("{}|{}|{:?}", file.display(), m.len(), m.modified().ok()));
    let id: String = sum.iter().take(8).map(|b| format!("{b:02x}")).collect();
    let d = dir(&st);
    fs::create_dir_all(&d).map_err(text)?;
    let c = job(&app, "import", |cancel, progress| import(&file, &d.join(format!("v{id}.mp4")), &d.join(format!("v{id}.jpg")), cancel, progress).map_err(|e| format!("{e:#}")))?;
    allow(&app, &st, &c);
    Ok(c)
}

/// Finishes the edit of one video, so the compilation can play it as a normal file.
#[tauri::command(async)]
pub fn comp_render(app: AppHandle, st: State<App>, edit: Request) -> Res<Clip> {
    let d = dir(&st);
    let name = format!("e{:x}", chrono::Local::now().timestamp_micros());
    let tmp = d.join(format!("tmp-{name}"));
    let r = job(&app, "render", |cancel, progress| {
        let e = prepare(&st, edit, &tmp)?;
        let mut all = all_clips(&st);
        all.extend(st.comp.videos());
        let part = tmp.join("out.mp4");
        // It is encoded once more in the end, so it gets more data than a clip.
        let j = render(&tmp, &e, &all, &part, 2.5, cancel, progress).map_err(|e| format!("{e:#}"))?;
        let file = d.join(format!("{name}.mp4"));
        fs::rename(&part, &file).map_err(text)?;
        Ok(Clip { file, thumb: None, title: e.title, created: chrono::Local::now().to_rfc3339(), seconds: j.seconds, width: j.size.0, height: j.size.1, fps: j.fps, tracks: j.tracks, made_from: vec![] })
    });
    let _ = fs::remove_dir_all(&tmp);
    let c = r?;
    allow(&app, &st, &c);
    Ok(c)
}

// ---- saving ----

/// Where the finished video goes. Asks when `ask` is set, and otherwise proposes a place.
#[tauri::command(async)]
pub fn comp_save_to(app: AppHandle, st: State<App>, title: String, ask: bool) -> Option<PathBuf> {
    use tauri_plugin_dialog::DialogExt;
    let name = match title.trim() {
        "" => "Compilation".into(),
        t => safe_name(t),
    };
    let folder = st.comp.folder.lock().clone().unwrap_or_else(|| st.config.lock().clips_dir.join("Compilations"));
    let free = (1..).map(|n| folder.join(if n == 1 { format!("{name}.mp4") } else { format!("{name} ({n}).mp4") })).find(|p| !p.exists())?;
    if !ask {
        *st.comp.save_to.lock() = Some(free.clone());
        return Some(free);
    }
    let _ = fs::create_dir_all(&folder);
    // Windows asks before an existing file is replaced.
    let mut p = app.dialog().file().add_filter("Video", &["mp4"]).set_directory(&folder).set_file_name(free.file_name()?.to_string_lossy()).blocking_save_file()?.into_path().ok()?;
    if p.extension().is_none_or(|e| !e.eq_ignore_ascii_case("mp4")) {
        p.as_mut_os_string().push(".mp4");
    }
    *st.comp.folder.lock() = p.parent().map(Path::to_path_buf);
    *st.comp.save_to.lock() = Some(p.clone());
    Some(p)
}

/// Takes the pictures of texts and subtitles, a few at a time. `from` is the number of the first.
#[tauri::command(async)]
pub fn comp_pictures(st: State<App>, from: usize, pngs: Vec<String>) -> Res<()> {
    let d = dir(&st).join("tmp-save");
    if from == 0 {
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).map_err(text)?;
    }
    for (i, p) in pngs.iter().enumerate() {
        fs::write(d.join(format!("{}.png", from + i)), decode(p).ok_or("Couldn't read a picture")?).map_err(text)?;
    }
    Ok(())
}

#[derive(Deserialize)]
struct Shown {
    png: usize,
    start: f64,
    end: f64,
    #[serde(default)]
    fade_in: f64,
    #[serde(default)]
    fade_out: f64,
}
#[derive(Deserialize)]
struct Piece {
    file: PathBuf,
    overlays: Vec<Shown>,
    subtitles: Vec<Shown>,
}
#[derive(Deserialize)]
pub struct Order {
    parts: Vec<Piece>,
    sounds: Vec<Sound>,
    width: u32,
    height: u32,
    fps: u32,
    fill: bool,
    /// How much data to use, where 1 is the same as a recording.
    quality: f64,
    /// The empty picture for between subtitles, and how far down the subtitle pictures go.
    blank: Option<(usize, u32)>,
}

fn bitrate(w: u32, h: u32, fps: u32, quality: f64) -> u64 {
    ((recorder::video::auto_bitrate(w, h, fps) as f64 * quality.clamp(0.5, 4.0)) as u64).min(150_000_000)
}

/// Bytes the finished video will be about.
#[tauri::command]
pub fn comp_size(width: u32, height: u32, fps: u32, quality: f64, seconds: f64) -> f64 {
    (bitrate(width, height, fps, quality) + 320_000) as f64 / 8.0 * seconds
}

#[tauri::command(async)]
pub fn comp_save(app: AppHandle, st: State<App>, order: Order) -> Res<PathBuf> {
    let to = st.comp.save_to.lock().clone().ok_or("Choose where to save it first")?;
    if !(64..=4096).contains(&order.width) || !(64..=4096).contains(&order.height) || ![24, 30, 60].contains(&order.fps) || (order.width | order.height) & 1 == 1 {
        return Err("That size can't be used".into());
    }
    let d = dir(&st).join("tmp-save");
    let png = |n: usize| d.join(format!("{n}.png"));
    let mut all = all_clips(&st);
    all.extend(st.comp.videos());
    let r = job(&app, "save", |cancel, progress| {
        let parts = order.parts.into_iter().map(|p| {
            let file = video(&st, &p.file)?;
            // It must not write over a video it is made of.
            if file == to {
                return Err("One of the videos has that name. Choose another one.".into());
            }
            let c = all.iter().find(|c| c.file == file).ok_or("One of the videos no longer exists")?;
            Ok(Part {
                sound: !c.tracks.is_empty(),
                seconds: c.seconds,
                overlays: p.overlays.iter().map(|o| Overlay { png: png(o.png), start: o.start, end: o.end, fade_in: o.fade_in, fade_out: o.fade_out }).collect(),
                subtitles: p.subtitles.iter().map(|o| Picture { png: png(o.png), start: o.start, end: o.end }).collect(),
                file,
            })
        }).collect::<Res<Vec<_>>>()?;
        let sounds = order.sounds.into_iter().map(|s| st.has_picked(&s.file).then_some(s).ok_or("Choose that sound again".to_string())).collect::<Res<Vec<_>>>()?;
        let plan = Plan { parts, sounds, width: order.width, height: order.height, fps: order.fps, fill: order.fill, bps: bitrate(order.width, order.height, order.fps, order.quality), blank: order.blank.map(|(n, y)| (png(n), y)) };
        let work = d.join("work");
        fs::create_dir_all(&work).map_err(text)?;
        fs::create_dir_all(to.parent().ok_or("Choose another place")?).map_err(|e| format!("Can't save there: {e}"))?;
        let part = to.with_extension("part.mp4");
        let r = join(&work, &plan, &part, cancel, progress).map_err(|e| format!("{e:#}")).and_then(|_| fs::rename(&part, &to).map_err(|e| format!("Couldn't save it there: {e}")));
        if r.is_err() {
            let _ = fs::remove_file(&part);
        }
        r
    });
    let _ = fs::remove_dir_all(&d);
    r?;
    *st.comp.saved.lock() = Some(to.clone());
    Ok(to)
}

/// Shows the video that was saved last in its folder.
#[tauri::command]
pub fn comp_show(st: State<App>) -> Res<()> {
    show_in_folder(st.comp.saved.lock().as_ref().filter(|p| p.exists()).ok_or("It was moved or deleted")?)
}

// ---- subtitles ----

struct Get {
    url: &'static str,
    name: &'static str,
    bytes: u64,
    sha256: &'static str,
}
// Whisper by OpenAI, in the whisper.cpp version. Only these exact files are accepted, whatever the servers send.
const PARTS: [Get; 3] = [
    Get { url: "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip", name: "whisper.zip", bytes: 9_168_428, sha256: "ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b" },
    Get { url: "https://huggingface.co/ggml-org/whisper-vad/resolve/9ffd54a1e1ee413ddf265af9913beaf518d1639b/ggml-silero-v5.1.2.bin", name: FINDER, bytes: 885_098, sha256: "29940d98d42b91fbd05ce489f3ecf7c72f0a42f027e4875919a28fb4c04ea2cf" },
    Get { url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-large-v3-turbo-q5_0.bin", name: MODEL, bytes: 574_041_195, sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2" },
];

fn speech_dir(app: &AppHandle) -> PathBuf {
    match std::env::var_os("HINDSIGHT_DATA") {
        Some(d) => PathBuf::from(d).join("speech"),
        None => app.path().app_local_data_dir().unwrap_or_else(|_| config_path(app)).join("speech"),
    }
}
/// Written once everything is in place and checked.
fn mark(d: &Path) -> PathBuf {
    d.join("ready-1")
}

#[derive(Serialize)]
pub struct Speech {
    ready: bool,
    bytes: u64,
}

#[tauri::command]
pub fn speech_info(app: AppHandle) -> Speech {
    Speech { ready: mark(&speech_dir(&app)).exists(), bytes: PARTS.iter().map(|p| p.bytes).sum() }
}

fn matches(file: &Path, g: &Get) -> bool {
    let sum = || -> std::io::Result<String> {
        let mut f = fs::File::open(file)?;
        let (mut h, mut b) = (Sha256::new(), vec![0u8; 1 << 20]);
        loop {
            match f.read(&mut b)? {
                0 => return Ok(h.finalize().iter().map(|x| format!("{x:02x}")).collect()),
                n => h.update(&b[..n]),
            }
        }
    };
    fs::metadata(file).is_ok_and(|m| m.len() == g.bytes) && sum().is_ok_and(|s| s == g.sha256)
}

/// Continues where an interrupted download stopped.
async fn download(g: &Get, d: &Path, cancel: &AtomicBool, progress: impl Fn(u64)) -> Res<()> {
    let out = d.join(g.name);
    if matches(&out, g) {
        return Ok(());
    }
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let wait = std::time::Duration::from_secs(30);
    let client = reqwest::Client::builder().connect_timeout(wait).read_timeout(wait).build().map_err(text)?;
    let part = d.join(format!("{}.part", g.name));
    let mut tries = 0;
    loop {
        let mut f = fs::File::options().create(true).append(false).truncate(false).write(true).open(&part).map_err(text)?;
        let mut have = f.metadata().map_err(text)?.len();
        if have >= g.bytes {
            have = 0;
        }
        let r = async {
            let mut q = client.get(g.url);
            if have > 0 {
                q = q.header("Range", format!("bytes={have}-"));
            }
            let mut r = q.send().await?.error_for_status()?;
            if r.status().as_u16() != 206 {
                have = 0;
            }
            Ok::<_, reqwest::Error>((r.chunk().await?, r))
        }
        .await;
        let mut failed = r.is_err();
        if let Ok((mut chunk, mut r)) = r {
            f.set_len(have).and_then(|_| f.seek(SeekFrom::Start(have))).map_err(text)?;
            let before = have;
            while let Some(c) = chunk {
                if cancel.load(Relaxed) {
                    return Err("Cancelled".into());
                }
                have += c.len() as u64;
                if have > g.bytes {
                    break;
                }
                f.write_all(&c).map_err(|e| format!("Couldn't save the download: {e}"))?;
                progress(have);
                chunk = match r.chunk().await {
                    Ok(c) => c,
                    Err(_) => {
                        failed = true;
                        None
                    }
                };
            }
            if have > before + 5_000_000 {
                tries = 0; // it is getting somewhere
            }
        }
        drop(f);
        if have == g.bytes && !failed {
            if matches(&part, g) {
                return fs::rename(&part, &out).map_err(text);
            }
            let _ = fs::remove_file(&part);
            return Err("The download isn't the file Hindsight expected, so it was thrown away. Try again later.".into());
        }
        if have > g.bytes {
            let _ = fs::remove_file(&part);
            return Err("The download has changed, so Hindsight didn't use it".into());
        }
        tries += 1;
        if cancel.load(Relaxed) {
            return Err("Cancelled".into());
        }
        if tries > 3 {
            return Err("Couldn't download it. Check your internet connection and try again. It continues where it stopped.".into());
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}

fn unpack(d: &Path) -> Res<()> {
    let tar = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32\\tar.exe");
    let ok = std::process::Command::new(tar)
        .current_dir(d)
        .args(["-xf", PARTS[0].name, "--strip-components", "1", "Release/whisper-cli.exe", "Release/whisper-vad-speech-segments.exe", "Release/whisper.dll", "Release/ggml.dll", "Release/ggml-base.dll", "Release/ggml-cpu-*.dll"])
        .creation_flags(NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success());
    if !ok || !d.join("whisper-cli.exe").exists() {
        return Err("Speech recognition couldn't be unpacked".into());
    }
    // Microsoft's runtime, which not every PC has.
    let near = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join("tools")));
    for t in std::env::var_os("HINDSIGHT_TOOLS").map(PathBuf::from).into_iter().chain(near) {
        for f in fs::read_dir(t.join("runtime")).into_iter().flatten().flatten() {
            let _ = fs::copy(f.path(), d.join(f.file_name()));
        }
    }
    Ok(())
}

/// Downloads speech recognition. It is kept, so this happens once.
#[tauri::command(async)]
pub fn speech_get(app: AppHandle) -> Res<()> {
    let d = speech_dir(&app);
    job(&app, "speech", |cancel, progress| {
        fs::create_dir_all(&d).map_err(text)?;
        let total: u64 = PARTS.iter().map(|p| p.bytes).sum();
        let mut done = 0;
        for g in &PARTS {
            // Commands already run on a thread that belongs to the network code, which can't wait for itself.
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::scope(|s| {
                let get = s.spawn(|| tauri::async_runtime::block_on(download(g, &d, cancel, move |n| tx.send(n).unwrap_or(()))));
                let mut last = 0;
                for n in rx {
                    if n > last + 1_000_000 {
                        last = n;
                        progress((done + n) as f64 / total as f64);
                    }
                }
                get.join().unwrap_or_else(|_| Err("The download stopped unexpectedly".into()))
            })?;
            done += g.bytes;
        }
        unpack(&d)?;
        let _ = fs::remove_file(d.join(PARTS[0].name));
        fs::write(mark(&d), "").map_err(text)
    })
}

#[tauri::command(async)]
pub fn speech_remove(app: AppHandle, st: State<App>) -> Res<()> {
    if st.comp.jobs.lock().keys().any(|k| ["speech", "listen"].contains(k)) {
        return Err("Subtitles are being made right now".into());
    }
    fs::remove_dir_all(speech_dir(&app)).map_err(text)
}

#[derive(Serialize)]
pub struct Heard {
    cues: Vec<Cue>,
    language: String,
}

#[tauri::command(async)]
pub fn comp_listen(app: AppHandle, st: State<App>, voices: Vec<Voice>, language: String) -> Res<Heard> {
    let d = speech_dir(&app);
    if !mark(&d).exists() {
        return Err("Speech recognition isn't downloaded yet".into());
    }
    if !language.chars().all(|c| c.is_ascii_lowercase()) || language.len() > 4 {
        return Err("Unknown language".into());
    }
    let voices = voices.into_iter().map(|v| Ok(Voice { file: video(&st, &v.file)?, ..v })).collect::<Res<Vec<_>>>()?;
    let (cues, language) = job(&app, "listen", |cancel, progress| listen(&d, &voices, &language, cancel, progress).map_err(|e| format!("{e:#}")))?;
    Ok(Heard { cues, language })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Goes online: cargo test -p hindsight -- --ignored speech
    #[test]
    #[ignore]
    fn speech_download_continues_and_is_checked() {
        let d = std::env::temp_dir().join(format!("hindsight-speech-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let go = |g: &Get, cancel: bool| tauri::async_runtime::block_on(download(g, &d, &AtomicBool::new(cancel), |_| {}));
        for g in &PARTS[..2] {
            go(g, false).unwrap();
        }
        // Half a file is there already.
        let whole = fs::read(d.join(FINDER)).unwrap();
        fs::remove_file(d.join(FINDER)).unwrap();
        fs::write(d.join("finder.bin.part"), &whole[..400_000]).unwrap();
        assert_eq!(go(&PARTS[1], true).unwrap_err(), "Cancelled");
        assert_eq!(fs::metadata(d.join("finder.bin.part")).unwrap().len(), 400_000);
        go(&PARTS[1], false).unwrap();
        assert!(fs::read(d.join(FINDER)).unwrap() == whole);
        // What is there is wrong, so what comes out is thrown away.
        fs::write(d.join("finder.bin.part"), vec![1u8; 400_000]).unwrap();
        fs::remove_file(d.join(FINDER)).unwrap();
        assert!(go(&PARTS[1], false).unwrap_err().contains("expected"));
        assert!(!d.join(FINDER).exists() && !d.join("finder.bin.part").exists());
        unpack(&d).unwrap();
        assert!(d.join("ggml-cpu-haswell.dll").exists() && !d.join("wchess.exe").exists());
        fs::remove_dir_all(&d).unwrap();
    }
}
