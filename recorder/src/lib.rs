//! Background recorder. Runs in its own process and talks JSON lines over stdin/stdout.
pub mod audio;
pub mod combine;
pub mod compile;
pub mod config;
pub mod denoise;
mod duplicate;
pub mod edit;
pub mod encoder;
pub mod games;
pub mod mkv;
pub mod ring;
pub mod save;
pub mod selftest;
pub mod share;
pub mod soundboard;
pub mod speech;
pub mod system;
pub mod ui;
pub mod util;
pub mod video;

use config::Config;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "cmd", rename_all = "lowercase")]
pub enum Command {
    Config { config: Box<Config> },
    Save,
    Pause { on: bool },
    /// The soundboard just played this.
    Played { part: soundboard::Played },
    Quit,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Level {
    pub id: String,
    pub name: String,
    pub kind: ring::Kind,
    pub level: f32,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum Event {
    Status { state: String, detail: String, buffered: f32, buffer_mb: f32, dropped: u64, encoder: String, hotkey_error: Option<String>, tracks: Vec<Level> },
    Saving,
    Saved {
        clip: save::Clip,
        /// It was added to the clip before it.
        #[serde(default)]
        joined: bool,
    },
    Error { message: String },
}

pub struct Shared {
    pub config: Mutex<Config>,
    pub video: Mutex<ring::VideoRing>,
    pub audio: Mutex<ring::AudioRing>,
    pub quit: AtomicBool,
    pub paused: AtomicBool,
    pub video_restart: AtomicBool,
    pub dropped: AtomicU64,
    pub encoder: Mutex<String>,
    pub current_game: Mutex<Option<String>>,
    pub hotkey_error: Mutex<Option<String>>,
    /// True when the app started us, so its own sounds must be left out too.
    pub has_parent: bool,
    state: Mutex<(String, String)>,
    label: Mutex<Option<String>>,
    saving: AtomicBool,
    /// The newest clip, for as long as another one could overlap it.
    last: Mutex<Option<save::Last>>,
}

impl Shared {
    fn new(config: Config, has_parent: bool) -> Self {
        Self {
            config: Mutex::new(config),
            video: Default::default(),
            audio: Default::default(),
            quit: false.into(),
            paused: false.into(),
            video_restart: false.into(),
            dropped: 0.into(),
            encoder: Default::default(),
            current_game: Default::default(),
            hotkey_error: Default::default(),
            has_parent,
            state: Mutex::new(("starting".into(), String::new())),
            label: Default::default(),
            saving: false.into(),
            last: Default::default(),
        }
    }
    pub fn set_state(&self, state: &str, detail: &str) {
        let mut s = self.state.lock();
        if s.0 != state || s.1 != detail {
            *s = (state.into(), detail.into());
        }
        if state == "recording" {
            *self.label.lock() = Some(detail.into());
        }
    }
    pub fn current_label(&self) -> Option<String> {
        self.label.lock().clone()
    }
    pub fn log(&self, m: &str) {
        eprintln!("{} {m}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f"));
    }
    /// Sleep that notices shutdown quickly.
    pub fn nap(&self, ms: u64) {
        let mut left = ms;
        while left > 0 && !self.quit.load(Relaxed) {
            let s = left.min(100);
            std::thread::sleep(Duration::from_millis(s));
            left -= s;
        }
    }
    fn status(&self) -> Event {
        let (state, detail) = self.state.lock().clone();
        let (buffered, buffer_mb) = {
            let v = self.video.lock();
            ((v.span() as f32 / ring::SEC as f32).min(self.config.lock().buffer_secs as f32), v.bytes as f32 / 1e6)
        };
        let t = util::now();
        let tracks = (self.audio.lock().tracks.iter())
            .map(|(id, k)| Level { id: id.clone(), name: k.name.clone(), kind: k.kind, level: if t - k.level_at > ring::SEC * 3 / 10 { 0.0 } else { k.level } })
            .collect();
        Event::Status { state, detail, buffered, buffer_mb, dropped: self.dropped.load(Relaxed), encoder: self.encoder.lock().clone(), hotkey_error: self.hotkey_error.lock().clone(), tracks }
    }
}

/// COM for the current thread, undone on drop.
pub struct Com(bool);
impl Com {
    pub fn init() -> Self {
        use windows::Win32::System::Com::*;
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() })
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { windows::Win32::System::Com::CoUninitialize() }
        }
    }
}

/// AMD's encoder polls with short sleeps. Windows stretches those to 15.6 ms for programs without a
/// visible window, which halves its speed after a few seconds. Ask for normal precision instead.
fn precise_timers() {
    full_speed();
    unsafe { windows::Win32::Media::timeBeginPeriod(1) };
}

/// Windows slows down programs without a visible window. Sound must not wait for that.
pub fn full_speed() {
    use windows::Win32::System::Threading::*;
    let keep = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION | PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    unsafe {
        let _ = SetProcessInformation(GetCurrentProcess(), ProcessPowerThrottling, &keep as *const _ as _, std::mem::size_of_val(&keep) as u32);
    }
}

/// Needed once per process before any encoding.
pub fn start_media() -> windows::core::Result<()> {
    use windows::Win32::Media::MediaFoundation::{MFStartup, MFSTARTUP_LITE, MF_VERSION};
    precise_timers();
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }
}

fn emit(e: &Event) {
    if let Ok(s) = serde_json::to_string(e) {
        let mut o = std::io::stdout().lock();
        let _ = writeln!(o, "{s}");
        let _ = o.flush();
    }
}

/// Saves on its own thread; extra presses while one is running are ignored.
fn save_async(sh: &Arc<Shared>) {
    if sh.saving.swap(true, Relaxed) {
        return;
    }
    let sh = sh.clone();
    std::thread::spawn(move || {
        emit(&Event::Saving);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| save::save(&sh))).unwrap_or_else(|_| Err(anyhow::anyhow!("Saving failed unexpectedly")));
        let (popup, sound) = {
            let c = sh.config.lock();
            (c.popup, c.sound)
        };
        match r {
            Ok((clip, joined)) => {
                if sound {
                    ui::chime();
                }
                if popup {
                    ui::toast(if joined { "Added to your last clip" } else { "Clip saved" }, &format!("{} · {:.0} seconds", clip.title, clip.seconds));
                }
                emit(&Event::Saved { clip, joined });
            }
            Err(e) => {
                sh.log(&format!("save: {e:#}"));
                if popup {
                    ui::toast("Clip not saved", &format!("{e:#}"));
                }
                emit(&Event::Error { message: format!("{e:#}") });
            }
        }
        sh.saving.store(false, Relaxed);
    });
}

/// Keep a worker alive: if it panics, start it again.
fn worker(sh: &Arc<Shared>, name: &'static str, f: fn(Arc<Shared>)) -> std::thread::JoinHandle<()> {
    let sh = sh.clone();
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            while !sh.quit.load(Relaxed) {
                let s = sh.clone();
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || f(s))).is_err() {
                    sh.log(&format!("{name} crashed, restarting"));
                    sh.nap(1000);
                }
            }
        })
        .expect("thread")
}

/// Runs until stdin closes or a quit command arrives, so it can never outlive the app.
pub fn run_process(config: Config, has_parent: bool) {
    use windows::Win32::System::Threading::{GetCurrentProcess, SetPriorityClass, ABOVE_NORMAL_PRIORITY_CLASS};
    use windows::Win32::UI::HiDpi::*;
    let _com = Com::init();
    unsafe {
        // Covers the encoder driver's helper threads too. We need very little CPU, but need it on time.
        let _ = SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS);
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if let Err(e) = start_media() {
            emit(&Event::Error { message: format!("Windows media features are missing: {e}") });
            return;
        }
    }
    let sh = Arc::new(Shared::new(config.sanitized(), has_parent));
    let threads = [
        worker(&sh, "video", |s| {
            let _com = Com::init();
            video::run(s)
        }),
        worker(&sh, "audio", audio::run),
    ];
    let s = sh.clone();
    std::thread::spawn(move || {
        let s2 = s.clone();
        ui::run(s, move || save_async(&s2));
    });
    let s = sh.clone();
    std::thread::spawn(move || {
        while !s.quit.load(Relaxed) {
            emit(&s.status());
            save::forget_old(&s);
            s.nap(200);
        }
    });

    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        match serde_json::from_str(&line) {
            Ok(Command::Config { config }) => {
                let new = config.sanitized();
                let old = std::mem::replace(&mut *sh.config.lock(), new.clone());
                if !old.same_video(&new) {
                    sh.video_restart.store(true, Relaxed);
                }
                if old.hotkey != new.hotkey {
                    ui::rebind();
                }
            }
            Ok(Command::Save) => save_async(&sh),
            Ok(Command::Pause { on }) => {
                sh.paused.store(on, Relaxed);
                if on {
                    // Paused means nothing from before can be saved later.
                    sh.audio.lock().tracks.clear();
                    let mut v = sh.video.lock();
                    let (f, z) = (v.fps, v.size);
                    v.reset(f, z, vec![]);
                }
            }
            Ok(Command::Played { part }) => {
                if let Err(e) = audio::played(&sh, &part) {
                    sh.log(&format!("soundboard: {e:#}"));
                }
            }
            Ok(Command::Quit) => break,
            Err(e) => sh.log(&format!("bad command: {e}")),
        }
    }
    sh.quit.store(true, Relaxed);
    let give_up = std::time::Instant::now() + Duration::from_secs(20);
    while (sh.saving.load(Relaxed) || threads.iter().any(|t| !t.is_finished())) && std::time::Instant::now() < give_up {
        std::thread::sleep(Duration::from_millis(50));
    }
    sh.last.lock().take(); // removes its working files
}
