//! Editor support: sound for the preview, and saving an edit as a new clip.
use crate::compile::video;
use crate::{all_clips, own_clip, App, Res};
use parking_lot::Mutex;
use recorder::compile::Picture;
use recorder::edit::{export, Edit, Overlay, Segment, Sound, Subtitles, Zoom};
use recorder::save::{meta_dir, tool};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use tauri::ipc::Response;
use tauri::{AppHandle, Emitter, State};

#[derive(Default)]
pub struct Exporting(Mutex<Option<Arc<AtomicBool>>>);

impl Exporting {
    pub fn active(&self) -> bool {
        self.0.lock().is_some()
    }
}

/// Sound files the user chose. The interface can't read any others.
#[derive(Default)]
pub struct Picked(Mutex<HashSet<PathBuf>>);

impl App {
    pub fn picks(&self, files: Vec<PathBuf>) {
        self.picked.0.lock().extend(files);
    }
    pub fn has_picked(&self, file: &std::path::Path) -> bool {
        self.picked.0.lock().contains(file)
    }
}

fn pcm(input: &std::path::Path, stream: usize) -> Res<Vec<u8>> {
    const NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new(tool("ffmpeg"))
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(input)
        .args(["-map", &format!("0:a:{stream}"), "-t", "600", "-ac", "2", "-ar", "32000", "-f", "s16le", "-"])
        .creation_flags(NO_WINDOW)
        .output()
        .map_err(|e| format!("Couldn't read the sound: {e}"))?;
    if out.stdout.is_empty() {
        return Err("There is no sound in that file, or its type isn't supported".into());
    }
    Ok(out.stdout)
}

#[tauri::command(async)]
pub fn pick_sound(app: AppHandle, st: State<App>) -> Option<PathBuf> {
    use tauri_plugin_dialog::DialogExt;
    // Tests can't click the Windows file dialog.
    if let Some(t) = std::env::var_os("HINDSIGHT_DATA").and(std::env::var_os("HINDSIGHT_TEST_SOUND")) {
        st.picked.0.lock().insert(t.clone().into());
        return Some(t.into());
    }
    let p = app.dialog().file().add_filter("Sounds", &["mp3", "wav", "m4a", "aac", "ogg", "opus", "flac", "wma"]).blocking_pick_file()?.into_path().ok()?;
    st.picked.0.lock().insert(p.clone());
    Some(p)
}

fn picked(st: &App, file: &std::path::Path) -> Res<PathBuf> {
    if !st.picked.0.lock().contains(file) {
        return Err("Choose that sound again".into());
    }
    file.exists().then(|| file.to_path_buf()).ok_or_else(|| format!("{} was moved or deleted", file.file_name().unwrap_or_default().to_string_lossy()))
}

#[tauri::command(async)]
pub fn sound_audio(st: State<App>, file: PathBuf) -> Res<Response> {
    Ok(Response::new(pcm(&picked(&st, &file)?, 0)?))
}

/// One sound track as 16-bit stereo at 32 kHz: plenty for a preview, and a third less memory.
#[tauri::command(async)]
pub fn track_audio(st: State<App>, file: PathBuf, stream: usize) -> Res<Response> {
    Ok(Response::new(pcm(&video(&st, &file)?, stream)?))
}

/// The same, with background noise removed, at 48 kHz.
#[tauri::command(async)]
pub fn clean_audio(st: State<App>, file: PathBuf, stream: usize) -> Res<Response> {
    let pcm = recorder::denoise::clean_track(&video(&st, &file)?, stream, 100, &AtomicBool::new(false)).map_err(|e| format!("Couldn't clean up the microphone: {e:#}"))?;
    Ok(Response::new(pcm.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect::<Vec<u8>>()))
}

#[derive(Deserialize)]
pub struct Text {
    /// Base64 PNG the size of the finished video.
    png: String,
    start: f64,
    end: f64,
    fade_in: f64,
    fade_out: f64,
}

/// Subtitles, drawn as wide as the finished video.
#[derive(Deserialize)]
pub struct Strips {
    /// Base64 PNGs, all the same size. `blank` and `shows` say which one by its number.
    pngs: Vec<String>,
    blank: usize,
    /// How far down they go.
    top: u32,
    shows: Vec<Show>,
}

#[derive(Deserialize)]
struct Show {
    png: usize,
    start: f64,
    end: f64,
}

#[derive(Deserialize)]
pub struct Request {
    title: String,
    subtitles: Option<Strips>,
    segments: Vec<Segment>,
    volumes: BTreeMap<String, f64>,
    crop_x: Option<f64>,
    crop_shape: (u32, u32),
    texts: Vec<Text>,
    zooms: Vec<Zoom>,
    sounds: Vec<Sound>,
    clean_mic: bool,
    clean_percent: u32,
}

#[derive(Clone, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
enum Progress {
    Working { value: f64 },
    Done { file: PathBuf },
    Failed { message: String },
    Cancelled,
}

pub fn decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0);
    for b in s.bytes().take_while(|b| *b != b'=') {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

#[tauri::command(async)]
pub fn export_edit(app: AppHandle, st: State<App>, edit: Request) -> Res<()> {
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut g = st.exporting.0.lock();
        if g.is_some() {
            return Err("Another clip is still being saved".into());
        }
        *g = Some(cancel.clone());
    }
    let dir = st.config.lock().clips_dir.clone();
    let tmp = meta_dir(&dir).join(format!("tmp-text-{}", std::process::id()));
    let result = prepare(&st, edit, &tmp);
    let edit = match result {
        Ok(v) => v,
        Err(e) => {
            *st.exporting.0.lock() = None;
            return Err(e);
        }
    };
    let all = all_clips(&st);
    std::thread::spawn(move || {
        use tauri::Manager;
        let r = export(&dir, &edit, &all, &cancel, &|value| {
            let _ = app.emit("export", Progress::Working { value });
        });
        let _ = fs::remove_dir_all(&tmp);
        *app.state::<App>().exporting.0.lock() = None;
        let _ = app.emit(
            "export",
            match r {
                Ok(c) => Progress::Done { file: c.file },
                Err(_) if cancel.load(Relaxed) => Progress::Cancelled,
                Err(e) => Progress::Failed { message: format!("{e:#}") },
            },
        );
    });
    Ok(())
}

/// Checks what the interface asked for and writes its text pictures to `tmp`.
pub fn prepare(st: &App, r: Request, tmp: &std::path::Path) -> Res<Edit> {
    let segments = r.segments.into_iter().map(|s| Ok(Segment { file: video(st, &s.file)?, ..s })).collect::<Res<Vec<_>>>()?;
    let sounds = r.sounds.into_iter().map(|s| Ok(Sound { file: picked(st, &s.file)?, ..s })).collect::<Res<Vec<_>>>()?;
    fs::create_dir_all(tmp).map_err(|e| e.to_string())?;
    let mut overlays = vec![];
    for (i, t) in r.texts.into_iter().enumerate() {
        let png = tmp.join(format!("{i}.png"));
        fs::write(&png, decode(&t.png).ok_or("Couldn't read the text")?).map_err(|e| e.to_string())?;
        overlays.push(Overlay { png, start: t.start, end: t.end, fade_in: t.fade_in, fade_out: t.fade_out });
    }
    let subtitles = r.subtitles.map(|s| {
        let name = |n: usize| tmp.join(format!("s{n}.png"));
        for (n, p) in s.pngs.iter().enumerate() {
            fs::write(name(n), decode(p).ok_or("Couldn't read a subtitle")?).map_err(|e| e.to_string())?;
        }
        Ok::<_, String>(Subtitles { pictures: s.shows.iter().map(|q| Picture { png: name(q.png), start: q.start, end: q.end }).collect(), blank: name(s.blank), top: s.top })
    });
    let subtitles = subtitles.transpose()?;
    Ok(Edit { subtitles, title: r.title, segments, volumes: r.volumes, crop_x: r.crop_x, crop_shape: r.crop_shape, overlays, zooms: r.zooms, sounds, clean_mic: r.clean_mic, clean_percent: r.clean_percent })
}

/// Where the unfinished edit of a clip is remembered.
fn edit_file(st: &App, clip: &std::path::Path) -> Res<PathBuf> {
    let p = own_clip(st, clip)?;
    Ok(meta_dir(p.parent().ok_or("Not a clip")?).join(p.with_extension("edit").file_name().ok_or("Not a clip")?))
}

#[tauri::command(async)]
pub fn load_edit(st: State<App>, file: PathBuf) -> Res<Option<serde_json::Value>> {
    let Ok(b) = fs::read(edit_file(&st, &file)?) else { return Ok(None) };
    let v: Option<serde_json::Value> = serde_json::from_slice(&b).ok();
    // These sounds were chosen by the user when the edit was made.
    for s in v.iter().filter_map(|v| v["edit"]["sounds"].as_array()).flatten().filter_map(|s| s["file"].as_str()) {
        st.picked.0.lock().insert(s.into());
    }
    Ok(v)
}

#[tauri::command(async)]
pub fn store_edit(st: State<App>, file: PathBuf, edit: Option<serde_json::Value>) -> Res<()> {
    let p = edit_file(&st, &file)?;
    let Some(v) = edit else {
        let _ = fs::remove_file(p);
        return Ok(());
    };
    for s in v["edit"]["sounds"].as_array().into_iter().flatten() {
        if !s["file"].as_str().is_some_and(|f| st.picked.0.lock().contains(std::path::Path::new(f))) {
            return Err("Choose that sound again".into());
        }
    }
    let tmp = p.with_extension("edit-tmp");
    fs::write(&tmp, v.to_string()).and_then(|_| fs::rename(&tmp, &p)).map_err(|e| format!("Couldn't remember this edit: {e}"))
}

/// Small pictures from the whole clip side by side, for the timeline.
#[tauri::command(async)]
pub fn filmstrip(st: State<App>, file: PathBuf, seconds: f64, count: u32) -> Res<Response> {
    const NO_WINDOW: u32 = 0x0800_0000;
    let count = count.clamp(1, 60);
    let filter = format!("fps={count}/{:.3}:round=up,scale=-2:56,format=yuvj420p,tpad=stop={count}:stop_mode=clone,tile={count}x1", seconds.max(0.1));
    let out = std::process::Command::new(tool("ffmpeg"))
        .args(["-v", "error", "-nostdin", "-skip_frame", "nokey", "-i"])
        .arg(video(&st, &file)?)
        .args(["-an", "-vf", &filter, "-frames:v", "1", "-c:v", "mjpeg", "-q:v", "5", "-f", "image2pipe", "-"])
        .creation_flags(NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if out.stdout.is_empty() {
        return Err("No pictures".into());
    }
    Ok(Response::new(out.stdout))
}

#[tauri::command]
pub fn cancel_export(st: State<App>) {
    if let Some(c) = st.exporting.0.lock().as_ref() {
        c.store(true, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64() {
        assert_eq!(super::decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(super::decode("aGVsbG8h").unwrap(), b"hello!");
        assert!(super::decode("a b").is_none());
    }
}
