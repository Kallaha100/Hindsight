//! The small always-on-top window with a file you can drag into another program.
use crate::{all_clips, own_clip, App, Res};
use parking_lot::Mutex;
use recorder::save::Clip;
use recorder::edit::{render, Edit};
use recorder::save::{safe_name, thumbnail};
use recorder::share::make;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use windows::core::HSTRING;
use windows::Win32::Foundation::{DRAGDROP_S_DROP, HWND};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::{OleFlushClipboard, OleSetClipboard, DROPEFFECT_COPY, DROPEFFECT_NONE};
use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GetCursorPos, GetWindowThreadProcessId, WindowFromPoint, GA_ROOT};
use windows::Win32::UI::Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName, SHDoDragDrop};

/// An edit that is shared without becoming a clip. Its files go when nothing uses it any more.
struct Work {
    edit: Edit,
    clips: Vec<Clip>,
    dir: PathBuf,
    done: Mutex<Option<Clip>>,
}
impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Work {
    /// The edited video at full quality. Made once, however often the size limit changes.
    fn video(&self, original: &Clip, cancel: &AtomicBool, progress: &dyn Fn(f64)) -> anyhow::Result<Clip> {
        let mut done = self.done.lock();
        if let Some(c) = &*done {
            return Ok(c.clone());
        }
        let file = self.dir.join(format!("{}.mp4", safe_name(&self.edit.title)));
        let job = render(&self.dir, &self.edit, &self.clips, &file, 1.0, cancel, progress)?;
        let thumb = self.dir.join("thumb.jpg");
        let thumb = thumbnail(&file, job.seconds, &thumb).is_ok().then_some(thumb);
        let clip = Clip { file, thumb, title: self.edit.title.clone(), seconds: job.seconds, width: job.size.0, height: job.size.1, fps: job.fps, tracks: job.tracks, ..original.clone() };
        *done = Some(clip.clone());
        Ok(clip)
    }
}

#[derive(Clone, Serialize)]
pub struct Job {
    clip: Clip,
    progress: f64,
    file: Option<PathBuf>,
    bytes: u64,
    limit_mb: u32,
    error: Option<String>,
    #[serde(skip)]
    cancel: Arc<AtomicBool>,
    #[serde(skip)]
    work: Option<Arc<Work>>,
}

#[derive(Default)]
pub struct Sharing(Mutex<Option<Job>>);

impl Sharing {
    /// A copy is being made right now.
    pub fn active(&self) -> bool {
        self.0.lock().as_ref().is_some_and(|j| j.file.is_none() && j.error.is_none())
    }

    /// Cancels the current conversion if it is for this file.
    pub fn cancel_if(&self, file: &Path) -> bool {
        let j = self.0.lock();
        let hit = j.as_ref().is_some_and(|j| j.clip.file == file && j.file.is_none() && j.error.is_none());
        if hit {
            j.as_ref().inspect(|j| j.cancel.store(true, Relaxed));
        }
        hit
    }
}

/// Change the current job, unless a newer one has replaced it.
fn change(app: &AppHandle, mine: &Arc<AtomicBool>, f: impl FnOnce(&mut Job)) {
    let st = app.state::<App>();
    let mut g = st.share.0.lock();
    if let Some(j) = g.as_mut().filter(|j| Arc::ptr_eq(&j.cancel, mine)) {
        f(j);
        let _ = app.emit_to("share", "share", j.clone());
    }
}

/// A clip's details, with paths that are right even if the folder was moved.
fn details(st: &App, file: &Path) -> Res<Clip> {
    let p = own_clip(st, file)?;
    all_clips(st).into_iter().find(|c| c.file == p).ok_or_else(|| "Can't read this clip's details".into())
}

#[tauri::command(async)]
pub fn share(app: AppHandle, st: State<App>, file: PathBuf) -> Res<()> {
    let clip = details(&st, &file)?;
    start(&app, clip, None)
}

/// Shares an edit of `file`. Nothing is added to the clips.
#[tauri::command(async)]
pub fn share_edit(app: AppHandle, st: State<App>, file: PathBuf, edit: crate::edit::Request) -> Res<()> {
    let mut clip = details(&st, &file)?;
    let dir = recorder::share::dir(&st.config.lock().clips_dir).join("edits").join(chrono::Local::now().timestamp_micros().to_string());
    let edit = crate::edit::prepare(&st, edit, &dir)?;
    clip.title = edit.title.clone();
    let work = Work { edit, clips: all_clips(&st), dir, done: Default::default() };
    start(&app, clip, Some(Arc::new(work)))
}

/// Makes the copy in the window again, after a problem or a change of limit.
#[tauri::command(async)]
pub fn share_again(app: AppHandle, st: State<App>) -> Res<()> {
    let job = st.share.0.lock().as_ref().map(|j| (j.clip.clone(), j.work.clone()));
    job.map_or(Ok(()), |(clip, work)| start(&app, clip, work))
}

fn start(app: &AppHandle, clip: Clip, work: Option<Arc<Work>>) -> Res<()> {
    let st = app.state::<App>();
    let (dir, limit_mb) = {
        let c = st.config.lock();
        (c.clips_dir.clone(), c.share_mb)
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let job = Job { clip: clip.clone(), progress: 0.0, file: None, bytes: 0, limit_mb, error: None, cancel: cancel.clone(), work: work.clone() };
    if let Some(old) = st.share.0.lock().replace(job.clone()) {
        old.cancel.store(true, Relaxed);
    }
    show(app)?;
    let _ = app.emit_to("share", "share", job);
    let app = app.clone();
    std::thread::spawn(move || {
        // One conversion at a time; a replaced one has been told to stop.
        static BUSY: Mutex<()> = Mutex::new(());
        let _busy = BUSY.lock();
        let show = |v: f64| change(&app, &cancel, |j| j.progress = v);
        let r = match &work {
            None => make(&dir, &clip, limit_mb as u64 * 1_000_000, &cancel, &show),
            Some(w) => w.video(&clip, &cancel, &|v| show(v * 0.6)).and_then(|c| {
                change(&app, &cancel, |j| j.clip.thumb = c.thumb.clone());
                make(&dir, &c, limit_mb as u64 * 1_000_000, &cancel, &|v| show(0.6 + v * 0.4))
            }),
        };
        change(&app, &cancel, |j| match r {
            Ok(f) => {
                j.bytes = fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
                j.progress = 1.0;
                j.file = Some(f);
            }
            Err(e) => {
                let e = format!("{e:#}");
                if e != "Cancelled" {
                    crate::report::log(&format!("share: {e}"));
                }
                j.error = Some(e);
            }
        });
    });
    Ok(())
}

/// Remembers the new limit and makes the current clip again to fit it.
#[tauri::command(async)]
pub fn set_share_limit(app: AppHandle, st: State<App>, mb: u32) -> Res<()> {
    let config = {
        let mut c = st.config.lock();
        let new = recorder::config::Config { share_mb: mb, ..c.clone() }.sanitized();
        crate::store(&crate::config_path(&app), &new)?;
        *c = new.clone();
        new
    };
    let _ = app.emit_to("main", "config", config);
    share_again(app, st)
}

fn show(app: &AppHandle) -> Res<()> {
    if let Some(w) = app.get_webview_window("share") {
        if crate::aside() {
            return Ok(());
        }
        let _ = w.unminimize();
        let _ = w.show();
        return w.set_focus().map_err(|e| e.to_string());
    }
    let (w, h) = (340.0, 384.0);
    let mut b = WebviewWindowBuilder::new(app, "share", WebviewUrl::App("index.html#share".into()))
        .title("Share clip")
        .inner_size(w, h)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .always_on_top(true)
        .theme(Some(tauri::Theme::Dark))
        .background_color(tauri::window::Color(23, 24, 28, 255));
    // Bottom right, clear of the taskbar and out of the way of the chat it will be dropped on.
    if let Ok(Some(m)) = app.primary_monitor() {
        let (area, scale) = (m.work_area(), m.scale_factor());
        let right = (area.position.x as f64 + area.size.width as f64) / scale;
        let bottom = (area.position.y as f64 + area.size.height as f64) / scale;
        b = b.position(right - w - 32.0, bottom - h - 64.0);
    }
    if crate::aside() {
        b = b.position(-9000.0, -9000.0).focused(false).skip_taskbar(true).always_on_top(false);
    }
    let win = b.build().map_err(|e| e.to_string())?;
    let app = app.clone();
    win.on_window_event(move |e| {
        if let WindowEvent::Destroyed = e {
            if let Some(j) = app.state::<App>().share.0.lock().take() {
                j.cancel.store(true, Relaxed);
            }
        }
    });
    Ok(())
}

#[tauri::command]
pub fn share_info(st: State<App>) -> Option<Job> {
    st.share.0.lock().clone()
}

fn ready_file(st: &App) -> Res<PathBuf> {
    let f = st.share.0.lock().as_ref().and_then(|j| j.file.clone()).filter(|f| f.exists());
    f.ok_or_else(|| "The clip isn't ready yet".into())
}

/// The same object Explorer makes for a file, so every program that accepts files accepts it.
fn data_object(file: &Path) -> windows::core::Result<IDataObject> {
    unsafe {
        // The shell only accepts backslashes, unlike the rest of Windows.
        let path = file.to_string_lossy().replace('/', "\\");
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        item.BindToHandler(None, &BHID_DataObject)
    }
}

/// Drag and clipboard calls must run on the window's own thread.
fn on_main<T: Send + 'static>(app: &AppHandle, f: impl FnOnce() -> Res<T> + Send + 'static) -> Res<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || drop(tx.send(f()))).map_err(|e| e.to_string())?;
    rx.recv().map_err(|e| e.to_string())?
}

/// Letting go over one of our own windows is a change of mind, not a drop.
fn over_ourselves() -> bool {
    let mut p = Default::default();
    let mut pid = 0;
    unsafe {
        if GetCursorPos(&mut p).is_ok() {
            GetWindowThreadProcessId(GetAncestor(WindowFromPoint(p), GA_ROOT), Some(&mut pid));
        }
    }
    pid == std::process::id()
}

/// Starts a normal Windows file drag. Returns true if another program took the file.
#[tauri::command(async)]
pub fn share_drag(app: AppHandle, st: State<App>, window: WebviewWindow) -> Res<bool> {
    let file = ready_file(&st)?;
    let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
    let dropped = on_main(&app, move || unsafe {
        let d = data_object(&file).map_err(|e| e.to_string())?;
        match SHDoDragDrop(Some(HWND(hwnd as _)), &d, None, DROPEFFECT_COPY) {
            Ok(effect) => Ok(effect != DROPEFFECT_NONE && !over_ourselves()),
            Err(e) => Ok(e.code() == DRAGDROP_S_DROP && !over_ourselves()),
        }
    })?;
    if dropped {
        // Done. The file itself stays for a day, so the other program can take its time reading it.
        let _ = window.close();
    }
    Ok(dropped)
}

#[tauri::command(async)]
pub fn share_copy(app: AppHandle, st: State<App>) -> Res<()> {
    copy_file(&app, ready_file(&st)?)
}

/// Puts a file on the clipboard, as if it was copied in Explorer.
pub fn copy_file(app: &AppHandle, file: PathBuf) -> Res<()> {
    on_main(app, move || unsafe {
        let d = data_object(&file).map_err(|e| e.to_string())?;
        // Flushing keeps the file on the clipboard after the app closes.
        OleSetClipboard(&d).and_then(|_| OleFlushClipboard()).map_err(|e| format!("Couldn't copy: {e}"))?;
        Ok(())
    })
}
