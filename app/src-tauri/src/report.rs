//! "Report a problem": the app's own log, and a text file about a problem that people can send themselves.
//! Nothing here goes online, and names, folders and titles are taken out.
use crate::{all_clips, App, Res};
use recorder::config::{Config, Mode};
use recorder::{system, Event};
use regex::Regex;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, OnceLock};
use std::time::Instant;
use tauri::{AppHandle, Manager, State};

const LOG_BYTES: u64 = 1_000_000;
static DIR: OnceLock<PathBuf> = OnceLock::new();
static STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Call once, before anything is logged.
pub fn start(app: &AppHandle) {
    let _ = *STARTED;
    // Tests must not write into the real logs.
    let dir = std::env::var_os("HINDSIGHT_DATA").map(|d| PathBuf::from(d).join("logs")).or_else(|| app.path().app_log_dir().ok());
    if let Some(d) = dir {
        let _ = DIR.set(d);
    }
    log(&format!("started, version {}", app.package_info().version));
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        log(&format!("crash: {p}"));
        before(p);
    }));
}

pub fn open(name: &str) -> Option<File> {
    let dir = DIR.get()?;
    fs::create_dir_all(dir).ok()?;
    let p = dir.join(format!("{name}.log"));
    if fs::metadata(&p).is_ok_and(|m| m.len() > LOG_BYTES) {
        let _ = fs::rename(&p, dir.join(format!("{name}.old.log")));
    }
    OpenOptions::new().create(true).append(true).open(p).ok()
}

pub fn log(text: &str) {
    static ONE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _one = ONE.lock();
    if let Some(mut f) = open("app") {
        let line: String = text.trim().chars().take(1500).map(|c| if c.is_control() { ' ' } else { c }).collect();
        let _ = f.write_all(format!("{} {line}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f")).as_bytes());
    }
}

/// Something went wrong in a window.
#[tauri::command(async)]
pub fn log_problem(text: String) {
    log(&format!("window: {text}"));
}

/// The end of a log, its older part included.
fn tail(name: &str, lines: usize) -> Vec<String> {
    let Some(dir) = DIR.get() else { return vec![] };
    let read = |n: String| fs::read(dir.join(n)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let all = read(format!("{name}.old.log")) + &read(format!("{name}.log"));
    let v: Vec<&str> = all.lines().filter(|l| !l.trim().is_empty()).collect();
    v[v.len().saturating_sub(lines)..].iter().map(|l| l.to_string()).collect()
}

/// Takes personal details out of log lines.
struct Cleaner {
    names: Option<Regex>,
    /// Keep the names of recorded games.
    games: bool,
}

impl Cleaner {
    fn new(mut names: Vec<String>, games: bool) -> Self {
        names.iter_mut().for_each(|n| *n = n.trim().to_string());
        names.retain(|n| n.chars().count() >= 2);
        // Longest first, so a name inside another one doesn't leave a piece behind.
        names.sort_by_key(|n| std::cmp::Reverse(n.len()));
        names.dedup();
        let any: Vec<String> = names.iter().map(|n| regex::escape(n)).collect();
        // Whole words only, or a short name would eat parts of other words.
        let names = (!any.is_empty()).then(|| Regex::new(&format!(r"(?i)(^|\W|_)(?:{})($|\W|_)", any.join("|"))).ok()).flatten();
        Self { names, games }
    }

    fn line(&self, line: &str) -> String {
        static STAMP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d(\.\d+)? ").unwrap());
        static RECORDING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^recording (.+) (\d+x\d+ -> \d+x\d+ @\d+ .*)$").unwrap());
        static AUDIO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^audio ([^:]+): ").unwrap());
        static FOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)(\b[a-z]:[\\/]|\\\\)[^:"\r\n]*"#).unwrap());
        // A file name may have spaces, so everything back to the last colon goes too.
        static FILE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"(?i)[^:"\r\n]*\.(mp4|mkv|mov|avi|webm|m4v|wmv|flv|ts|mp3|wav|ogg|opus|flac|m4a|aac|wma|pcm|jpe?g|png|webp|gif|json|edit|txt|exe|dll|lnk|bin|part|tmp)\b"#).unwrap()
        });
        let at = STAMP.find(line).map_or(0, |m| m.end());
        let (stamp, text) = line.split_at(at);
        if let Some(c) = RECORDING.captures(text) {
            let what = if &c[1] == "Screen" || self.games { &c[1] } else { "a game" };
            return format!("{stamp}recording {what} {}", &c[2]);
        }
        let text = AUDIO.replace(text, |c: &regex::Captures| match &c[1] {
            k @ ("mic" | "devices" | "sessions") => format!("audio {k}: "),
            _ => "audio of a program: ".into(),
        });
        let text = FOLDER.replace_all(&text, "<path>");
        let text = FILE.replace_all(&text, " <file>");
        let mut text = text.into_owned();
        if let Some(n) = &self.names {
            // Twice, because two names next to each other share the space between them.
            for _ in 0..2 {
                text = n.replace_all(&text, "$1<name>$2").into_owned();
            }
        }
        format!("{stamp}{}", text.trim_start())
    }
}

/// Everything a log line could give away that we know of.
fn personal(st: &App, cfg: &Config) -> Vec<String> {
    let mut v: Vec<String> = ["USERNAME", "COMPUTERNAME", "USERDOMAIN"].iter().filter_map(|k| std::env::var(k).ok()).collect();
    v.extend(std::env::var_os("USERPROFILE").and_then(|p| Some(Path::new(&p).file_name()?.to_string_lossy().into_owned())));
    v.extend(cfg.soundboard.sounds.iter().map(|s| s.name.clone()));
    v.extend(cfg.games.iter().chain(&cfg.excluded_apps).map(|e| e.trim_end_matches(".exe").to_string()));
    for c in all_clips(st) {
        v.extend(c.file.file_stem().map(|n| n.to_string_lossy().into_owned()));
        v.extend(c.tracks.into_iter().filter(|t| t.kind == recorder::ring::Kind::App || t.kind == recorder::ring::Kind::Game).map(|t| t.name));
        v.push(c.title);
    }
    v
}

fn since(t: Instant) -> String {
    let m = t.elapsed().as_secs() / 60;
    format!("{} h {} min", m / 60, m % 60)
}

/// The report, without what the person writes themselves.
#[tauri::command(async)]
pub fn report_text(app: AppHandle, st: State<App>, games: bool) -> String {
    let cfg = st.config.lock().clone();
    let me = std::process::id();
    let clocks = std::thread::spawn(system::clocks);
    let load = system::graphics_use(me);
    let on = |b: bool| if b { "on" } else { "off" };
    let mut l: Vec<String> = vec![];
    l.push(format!("Hindsight {}, {}", app.package_info().version, chrono::Local::now().format("%Y-%m-%d %H:%M")));
    l.push(system::windows_version());
    l.extend(system::graphics_cards().into_iter().map(|g| format!("Graphics: {g}")));
    l.extend(recorder::video::monitors().iter().map(|m| format!("Screen: {}x{}{}", m.width, m.height, if m.primary { ", main" } else { "" })));

    l.extend(["".into(), "SETTINGS".into()]);
    l.push(format!("Records {}{}, {} s", if cfg.mode == Mode::Monitor { "the whole screen" } else { "only while gaming" }, if cfg.follow_game { ", follows the game" } else { "" }, cfg.buffer_secs));
    l.push(format!("{} at {} fps, bitrate {}", cfg.height.map_or("Screen's own size".into(), |h| format!("{h}p")), cfg.fps, cfg.bitrate_kbps.map_or("automatic".into(), |b| format!("{b} kbps"))));
    l.push(format!("Microphone {}, {}, cleaning {} at {}%", on(cfg.mic_enabled), if cfg.mic.is_some() { "chosen" } else { "Windows default" }, on(cfg.clean_mic), cfg.clean_percent));
    l.push(format!("Hotkey {}, shared clips up to {} MB, combining {}, popup {}, sound {}", cfg.hotkey, cfg.share_mb, on(cfg.combine), on(cfg.popup), on(cfg.sound)));
    l.push(format!("Beta features {}, soundboard {}, looks for updates {}", on(cfg.beta), on(cfg.soundboard.on), on(cfg.check_updates)));

    l.extend(["".into(), "RIGHT NOW".into()]);
    l.push(format!("App running for {}, PC on for {} h", since(*STARTED), system::seconds_since_boot() / 3600));
    let (status, starts) = st.sup.now();
    match status {
        // `detail` can hold the name of a game.
        Some((at, Event::Status { state, buffered, buffer_mb, dropped, encoder, hotkey_error, tracks, .. })) => {
            l.push(format!("Recorder: {state}, started {starts} times, last heard {} s ago", at.elapsed().as_secs()));
            l.push(format!("Buffer {buffered:.0} s, {buffer_mb:.0} MB, {dropped} frames skipped, {} sound tracks", tracks.len()));
            l.push(format!("Encoder: {}", if encoder.is_empty() { "none yet" } else { &encoder }));
            if hotkey_error.is_some() {
                l.push("The hotkey is taken by another program".into());
            }
        }
        _ => l.push(format!("Recorder: nothing heard, started {starts} times")),
    }
    l.extend(system::memory_use(me).into_iter().map(|m| format!("Memory, {m}")));
    l.extend(load.into_iter().map(|g| format!("Graphics, {g}")));
    if let Ok(Some(c)) = clocks.join() {
        l.push(format!("Graphics clock: {c}"));
    }

    let clean = Cleaner::new(personal(&st, &cfg), games);
    for (title, name) in [("APP LOG", "app"), ("RECORDER LOG", "recorder")] {
        l.extend(["".into(), title.into()]);
        let t = tail(name, 60);
        if t.is_empty() {
            l.push("empty".into());
        }
        l.extend(t.iter().map(|x| clean.line(x)));
    }
    l.join("\n")
}

fn reports() -> Res<PathBuf> {
    Ok(DIR.get().and_then(|d| d.parent()).ok_or("There is no folder for reports")?.join("reports"))
}

/// Saves exactly what was shown and puts the file on the clipboard, ready to paste into a chat.
/// Returns whether it got onto the clipboard, which another program may be using.
#[tauri::command(async)]
pub fn report_save(app: AppHandle, text: String) -> Res<bool> {
    let dir = reports()?;
    fs::create_dir_all(&dir).map_err(|e| format!("Couldn't save the report: {e}"))?;
    let mut old: Vec<PathBuf> = fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("Hindsight report "))).collect();
    old.sort();
    for p in old.iter().rev().skip(9) {
        let _ = fs::remove_file(p);
    }
    let file = dir.join(format!("Hindsight report {}.txt", chrono::Local::now().format("%Y-%m-%d %H-%M-%S")));
    fs::write(&file, text.replace("\r\n", "\n").replace('\n', "\r\n")).map_err(|e| format!("Couldn't save the report: {e}"))?;
    Ok(crate::share::copy_file(&app, file).inspect_err(|e| log(&format!("report: {e}"))).is_ok())
}

/// Shows the newest report in its folder.
#[tauri::command(async)]
pub fn report_show() -> Res<()> {
    let newest = fs::read_dir(reports()?).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "txt")).max();
    crate::show_in_folder(&newest.ok_or("There is no report yet")?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nothing_personal_is_left() {
        let c = |games| Cleaner::new(["Bob", "Bobs clip", "My Sounds", "ab"].map(String::from).to_vec(), games);
        let t = "2026-12-29 14:33:40.176 ";
        for (from, to) in [
            ("recording Elden Ring 2560x1440 -> 1920x1080 @30 9000 kbps with NVIDIA", "recording a game 2560x1440 -> 1920x1080 @30 9000 kbps with NVIDIA"),
            ("recording Screen 2560x1440 -> 1920x1080 @30 9000 kbps with NVIDIA", "recording Screen 2560x1440 -> 1920x1080 @30 9000 kbps with NVIDIA"),
            ("audio secret app.exe: Class not registered", "audio of a program: Class not registered"),
            ("audio mic: Element not found. (0x80070490)", "audio mic: Element not found. (0x80070490)"),
            (r"save: Cannot use the folder D:\Bob, private\Clips: Access is denied. (os error 5)", "save: Cannot use the folder <path>: Access is denied. (os error 5)"),
            (r"save: \\server\share\x y: gone", "save: <path>: gone"),
            ("window: Holiday, Bob's trip.mov can't be opened as a video", "window: <file> can't be opened as a video"),
            ("window: The edit of bobs clip couldn't be used", "window: The edit of <name> couldn't be used"),
            ("window: BOB bob Bobby grab", "window: <name> <name> Bobby grab"),
            ("video restart 1: No picture is arriving from the screen", "video restart 1: No picture is arriving from the screen"),
        ] {
            assert_eq!(c(false).line(&format!("{t}{from}")), format!("{t}{to}"));
        }
        assert!(c(true).line(&format!("{t}recording Elden Ring 2560x1440 -> 1920x1080 @30 1 kbps")).contains("Elden Ring"));
        assert_eq!(c(false).line("no time here"), "no time here");
    }
}
