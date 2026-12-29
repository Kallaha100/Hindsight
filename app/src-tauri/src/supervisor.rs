//! Runs the recorder as a separate process and brings it back if it ever stops.
use parking_lot::Mutex;
use recorder::config::Config;
use recorder::{Command, Event};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

#[derive(Default)]
struct Inner {
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<Option<Child>>,
    config: Mutex<Config>,
    paused: AtomicBool,
    running: AtomicBool,
    stopping: AtomicBool,
    /// The newest status and when it came, for a problem report.
    last: Mutex<Option<(Instant, Event)>>,
    starts: AtomicU32,
}

pub struct Supervisor {
    app: AppHandle,
    inner: Arc<Inner>,
}

fn write(inner: &Inner, c: &Command) {
    if let (Some(i), Ok(s)) = (inner.stdin.lock().as_mut(), serde_json::to_string(c)) {
        let _ = writeln!(i, "{s}");
    }
}

impl Supervisor {
    pub fn new(app: AppHandle) -> Self {
        Self { app, inner: Default::default() }
    }

    /// The newest status, and how often the recorder was started.
    pub fn now(&self) -> (Option<(Instant, Event)>, u32) {
        (self.inner.last.lock().clone(), self.inner.starts.load(Relaxed))
    }

    pub fn send(&self, c: &Command) {
        if let Command::Config { config } = c {
            *self.inner.config.lock() = (**config).clone();
        }
        write(&self.inner, c);
    }

    pub fn set_paused(&self, on: bool) {
        self.inner.paused.store(on, Relaxed);
        self.send(&Command::Pause { on });
    }

    pub fn start(&self, config: Config) {
        *self.inner.config.lock() = config;
        if self.inner.running.swap(true, Relaxed) {
            return;
        }
        let (app, inner) = (self.app.clone(), self.inner.clone());
        std::thread::spawn(move || {
            let mut quick_failures = 0u64;
            while !inner.stopping.load(Relaxed) {
                let t = Instant::now();
                if let Err(e) = run_once(&app, &inner) {
                    crate::report::log(&format!("recorder: {e}"));
                    let _ = app.emit("recorder", Event::Error { message: format!("The recorder could not start: {e}") });
                }
                if inner.stopping.load(Relaxed) {
                    break;
                }
                quick_failures = if t.elapsed() > Duration::from_secs(60) { 0 } else { quick_failures + 1 };
                std::thread::sleep(Duration::from_millis((500 * quick_failures).clamp(500, 15_000)));
            }
        });
    }

    /// Closing stdin asks the recorder to finish; a clip being saved gets time to complete.
    pub fn stop(&self) {
        self.inner.stopping.store(true, Relaxed);
        write(&self.inner, &Command::Quit);
        *self.inner.stdin.lock() = None;
        if let Some(mut c) = self.inner.child.lock().take() {
            let end = Instant::now() + Duration::from_secs(20);
            while matches!(c.try_wait(), Ok(None)) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(30));
            }
            let _ = c.kill();
        }
    }
}

fn run_once(app: &AppHandle, inner: &Inner) -> std::io::Result<()> {
    const NO_WINDOW: u32 = 0x0800_0000;
    let cfg = serde_json::to_string(&*inner.config.lock())?;
    let mut child = std::process::Command::new(std::env::current_exe()?)
        .args(["--recorder", &cfg])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(crate::report::open("recorder").map_or(Stdio::null(), Stdio::from))
        .creation_flags(NO_WINDOW)
        .spawn()?;
    inner.starts.fetch_add(1, Relaxed);
    let out = child.stdout.take().expect("piped");
    *inner.stdin.lock() = child.stdin.take();
    *inner.child.lock() = Some(child);
    if inner.paused.load(Relaxed) {
        write(inner, &Command::Pause { on: true });
    }
    let mut tip = String::new();
    for line in BufReader::new(out).lines() {
        let Ok(ev) = serde_json::from_str::<Event>(&line?) else { continue };
        if let Event::Status { state, detail, .. } = &ev {
            *inner.last.lock() = Some((Instant::now(), ev.clone()));
            let t = match state.as_str() {
                "recording" => format!("Hindsight: recording {detail}"),
                "paused" => "Hindsight: paused".into(),
                "waiting" => format!("Hindsight: {}", detail.to_lowercase()),
                "error" => "Hindsight: not recording".into(),
                _ => "Hindsight".into(),
            };
            if t != tip {
                if let Some(tray) = app.tray_by_id("tray") {
                    let _ = tray.set_tooltip(Some(&t));
                }
                tip = t;
            }
        }
        if app.get_webview_window("main").is_some() {
            let _ = app.emit("recorder", ev);
        }
    }
    *inner.stdin.lock() = None;
    if let Some(mut c) = inner.child.lock().take() {
        let code = c.wait();
        if !inner.stopping.load(Relaxed) {
            crate::report::log(&format!("the recorder ended by itself, {}", code.map_or("unknown code".into(), |c| c.to_string())));
        }
    }
    Ok(())
}
