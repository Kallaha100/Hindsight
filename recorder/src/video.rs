//! Screen or window -> GPU colour conversion -> hardware encoder -> ring buffer.
//! Frames stay in video memory until they are compressed.
use crate::config::{Config, Mode};
use crate::duplicate::{self, Duplicate, Next};
use crate::encoder::Encoder;
use crate::games;
use crate::ring::{Packet, SEC};
use crate::util::{exe_name, friendly_name, now};
use crate::Shared;
use anyhow::{bail, Context, Result};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;
use windows::core::{Interface, BOOL};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::WinRT::Direct3D11::*;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow, MONITORINFOF_PRIMARY};

#[derive(Clone, Debug, serde::Serialize)]
pub struct MonitorInfo {
    pub id: String,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
    #[serde(skip)]
    pub handle: isize,
}

pub fn monitors() -> Vec<MonitorInfo> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
        let mut i = MONITORINFOEXW::default();
        i.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(m, &mut i as *mut _ as *mut MONITORINFO).as_bool() {
            let r = i.monitorInfo.rcMonitor;
            let end = i.szDevice.iter().position(|&c| c == 0).unwrap_or(32);
            (*(out.0 as *mut Vec<MonitorInfo>)).push(MonitorInfo {
                id: String::from_utf16_lossy(&i.szDevice[..end]),
                width: (r.right - r.left) as u32,
                height: (r.bottom - r.top) as u32,
                primary: i.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                handle: m.0 as isize,
            });
        }
        true.into()
    }
    let mut v: Vec<MonitorInfo> = vec![];
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

enum Target {
    Monitor(HMONITOR),
    Window(HWND),
}

/// Output size: even numbers, same shape as the source, never upscaled.
/// Which screen "Follow the game" is on. Handles are plain numbers here.
#[derive(Default)]
struct Follow {
    /// The game's window and its screen.
    game: Option<(isize, isize)>,
    /// A different screen that was seen once. It has to be seen twice, so a window being dragged across doesn't count.
    maybe: Option<isize>,
    gone: Option<i64>,
}

impl Follow {
    /// `front` is the game in front and its screen. Returns the screen to record, or None for the usual one.
    /// Changing screens empties the buffer, so this stays put when the player only switches to another program,
    /// and for `keep` after the game closes, so its last moments can still be saved.
    fn update(&mut self, front: Option<(isize, isize)>, exists: impl Fn(isize) -> bool, now: i64, keep: i64) -> Option<isize> {
        match (front, self.game) {
            (Some((_, screen)), Some((_, old))) if screen != old && self.maybe != Some(screen) => self.maybe = Some(screen),
            (Some(f), _) => {
                (self.game, self.maybe, self.gone) = (Some(f), None, None);
            }
            (None, Some((w, _))) => {
                self.maybe = None;
                if exists(w) {
                    self.gone = None;
                } else if now - *self.gone.get_or_insert(now) >= keep {
                    (self.game, self.gone) = (None, None);
                }
            }
            (None, None) => {}
        }
        self.game.map(|g| g.1)
    }
}

/// The screen to record right now.
fn choose_monitor(cfg: &Config, follow: &mut Follow) -> Option<HMONITOR> {
    let all = monitors();
    if cfg.follow_game && all.len() > 1 {
        let front = games::foreground_game(&cfg.games).map(|(h, _)| (h.0 as isize, unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) }.0 as isize));
        let on = follow.update(front, |w| unsafe { IsWindow(Some(HWND(w as _))) }.as_bool(), now(), cfg.buffer_secs as i64 * SEC);
        if let Some(m) = all.iter().find(|m| Some(m.handle) == on) {
            return Some(HMONITOR(m.handle as _));
        }
    } else {
        *follow = Follow::default();
    }
    let pick = all.iter().find(|m| Some(&m.id) == cfg.monitor.as_ref()).or_else(|| all.iter().find(|m| m.primary)).or(all.first());
    pick.map(|m| HMONITOR(m.handle as _))
}

pub fn output_size(w: u32, h: u32, limit: Option<u32>) -> (u32, u32) {
    let (w, h) = (w.max(128), h.max(128));
    let (mut ow, mut oh) = match limit {
        Some(l) if l < h => (w as u64 * l as u64 / h as u64, l as u64),
        _ => (w as u64, h as u64),
    };
    // H.264 hardware encoders stop at 4096 in either direction.
    let biggest = ow.max(oh);
    if biggest > 4096 {
        (ow, oh) = (ow * 4096 / biggest, oh * 4096 / biggest);
    }
    ((ow as u32).max(128) & !1, (oh as u32).max(128) & !1)
}

pub fn auto_bitrate(w: u32, h: u32, fps: u32) -> u32 {
    // Extra frames cost less than proportionally because they resemble each other.
    let bits = w as f64 * h as f64 * 30.0 * 0.18 * (fps as f64 / 30.0).powf(0.7);
    (bits as u32).clamp(4_000_000, 60_000_000)
}

/// Windows leaves one full picture in graphics memory each time a capture starts, until the program ends.
/// So after this many the recorder ends, and the app starts a fresh one.
const CAPTURES: u32 = 20;

pub fn run(sh: Arc<Shared>) {
    // Ask Windows to schedule this short, regular work on time even when a game keeps every core busy.
    unsafe {
        let mut task = 0;
        let _ = AvSetMmThreadCharacteristicsW(windows::core::w!("Capture"), &mut task);
    }
    let (mut failures, mut captures) = (0u32, 0u32);
    let mut follow = Follow::default();
    while !sh.quit.load(Relaxed) {
        let cfg = sh.config.lock().clone();
        sh.video_restart.store(false, Relaxed);
        if sh.paused.load(Relaxed) {
            sh.set_state("paused", "");
            sh.nap(300);
            continue;
        }
        let (target, label) = match cfg.mode {
            Mode::Monitor => match choose_monitor(&cfg, &mut follow) {
                Some(m) => (Target::Monitor(m), "Screen".to_string()),
                None => {
                    sh.set_state("waiting", "No screen found");
                    sh.nap(1000);
                    continue;
                }
            },
            Mode::Game => match games::foreground_game(&cfg.games) {
                Some((h, path)) => {
                    *sh.current_game.lock() = Some(exe_name(&path));
                    (Target::Window(h), friendly_name(&path))
                }
                None => {
                    sh.set_state("waiting", "Waiting for a game");
                    sh.nap(1000);
                    continue;
                }
            },
        };
        // A new recording empties the buffer anyway, so nothing is lost by doing it here.
        if captures >= CAPTURES && sh.has_parent && !sh.saving.load(Relaxed) {
            sh.log("starting fresh to free graphics memory");
            sh.last.lock().take(); // removes its working files
            std::process::exit(0);
        }
        captures += 1;
        let started = now();
        let r = session(&sh, &cfg, target, &label, &mut follow);
        *sh.current_game.lock() = None;
        if now() - started > 30 * SEC {
            failures = 0;
        }
        if let Err(e) = r {
            failures += 1;
            sh.log(&format!("video restart {failures}: {e:#}"));
            sh.set_state("error", &format!("{e:#}"));
            sh.nap((500 * failures as u64).min(10_000));
        }
    }
}

pub(crate) struct Converter {
    ctx: ID3D11VideoContext,
    dev: ID3D11VideoDevice,
    en: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    pool: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    next: usize,
    src: (u32, u32),
}

impl Converter {
    pub(crate) unsafe fn new(device: &ID3D11Device, ctx: &ID3D11DeviceContext, src: (u32, u32), out: (u32, u32), fps: u32) -> Result<Self> {
        let dev: ID3D11VideoDevice = device.cast()?;
        let ctx: ID3D11VideoContext = ctx.cast()?;
        let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
        let en = dev.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: src.0,
            InputHeight: src.1,
            OutputFrameRate: rate,
            OutputWidth: out.0,
            OutputHeight: out.1,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        })?;
        let vp = dev.CreateVideoProcessor(&en, 0)?;
        // Full-range RGB in, limited-range BT.709 out (bit layout of D3D11_VIDEO_PROCESSOR_COLOR_SPACE).
        ctx.VideoProcessorSetStreamColorSpace(&vp, 0, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 2 << 4 });
        ctx.VideoProcessorSetOutputColorSpace(&vp, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 1 << 2 | 1 << 4 });
        ctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
        // Keep the picture's shape if a window changes size mid-recording.
        let scale = (out.0 as f64 / src.0 as f64).min(out.1 as f64 / src.1 as f64);
        let (dw, dh) = ((src.0 as f64 * scale) as i32, (src.1 as f64 * scale) as i32);
        let (dx, dy) = ((out.0 as i32 - dw) / 2, (out.1 as i32 - dh) / 2);
        ctx.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&RECT { left: dx, top: dy, right: dx + dw, bottom: dy + dh }));
        ctx.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&RECT { left: 0, top: 0, right: src.0 as i32, bottom: src.1 as i32 }));

        let mut pool = vec![];
        for _ in 0..POOL {
            let mut t = None;
            device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: out.0,
                    Height: out.1,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_NV12,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_VIDEO_ENCODER.0) as u32,
                    ..Default::default()
                },
                None,
                Some(&mut t),
            )?;
            let t = t.context("no texture")?;
            let mut v = None;
            dev.CreateVideoProcessorOutputView(&t, &en, &D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC { ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D, ..Default::default() }, Some(&mut v))?;
            pool.push((t, v.context("no output view")?));
        }
        Ok(Self { ctx, dev, en, vp, pool, next: 0, src })
    }

    pub(crate) unsafe fn convert(&mut self, frame: &ID3D11Texture2D) -> Result<ID3D11Texture2D> {
        let mut desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC { ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D, ..Default::default() };
        desc.Anonymous.Texture2D = D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 };
        let mut view = None;
        self.dev.CreateVideoProcessorInputView(frame, &self.en, &desc, Some(&mut view))?;
        let (tex, out) = &self.pool[self.next];
        self.next = (self.next + 1) % self.pool.len();
        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), ..Default::default() };
        stream.pInputSurface = std::mem::ManuallyDrop::new(view);
        let r = self.ctx.VideoProcessorBlt(&self.vp, out, 0, std::slice::from_ref(&stream));
        std::mem::ManuallyDrop::drop(&mut stream.pInputSurface);
        r?;
        Ok(tex.clone())
    }
}

/// Converted frames that can wait on the encoder before the oldest could be overwritten.
pub(crate) const POOL: usize = 12;

unsafe fn adapter_for(mon: HMONITOR) -> Result<(IDXGIAdapter1, LUID)> {
    let f: IDXGIFactory1 = CreateDXGIFactory1()?;
    for i in 0.. {
        let Ok(a) = f.EnumAdapters1(i) else { break };
        for o in 0.. {
            let Ok(out) = a.EnumOutputs(o) else { break };
            if out.GetDesc()?.Monitor == mon {
                let luid = a.GetDesc1()?.AdapterLuid;
                return Ok((a, luid));
            }
        }
    }
    bail!("Could not find the graphics card for this screen")
}

struct Timer(HANDLE);
impl Timer {
    fn new() -> Result<Self> {
        unsafe { Ok(Self(CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)?)) }
    }
    fn until(&self, t: i64) {
        let d = t - now();
        if d > 0 {
            unsafe {
                if SetWaitableTimer(self.0, &-d, 0, None, None, false).is_ok() {
                    WaitForSingleObject(self.0, 1000);
                } else {
                    std::thread::sleep(Duration::from_nanos(d as u64 * 100));
                }
            }
        }
    }
}
impl Drop for Timer {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Is the game in front, and does it fill its screen? Other programs' windows and the desktop must stay out of its clips.
unsafe fn in_front(game: HWND) -> bool {
    let owner = |w| {
        let mut p = 0;
        GetWindowThreadProcessId(w, Some(&mut p));
        p
    };
    owner(GetForegroundWindow()) == owner(game) && !IsIconic(game).as_bool()
}
unsafe fn fills(game: HWND, mon: HMONITOR) -> bool {
    let (mut i, mut r) = (MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() }, RECT::default());
    let m = if GetMonitorInfoW(mon, &mut i).as_bool() && GetWindowRect(game, &mut r).is_ok() { i.rcMonitor } else { return false };
    r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
}

/// Ends a capture and hands back its pictures. Windows keeps every picture that isn't closed in graphics memory.
struct CaptureGuard {
    item: GraphicsCaptureItem,
    closed: i64,
    frames: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    device: IDirect3DDevice,
}
impl Drop for CaptureGuard {
    fn drop(&mut self) {
        let _ = self.item.RemoveClosed(self.closed);
        let _ = self.session.Close();
        while let Ok(f) = self.frames.TryGetNextFrame() {
            let _ = f.Close();
        }
        let _ = self.frames.Close();
        let _ = self.device.Close();
    }
}

fn session(sh: &Arc<Shared>, cfg: &Config, target: Target, label: &str, follow: &mut Follow) -> Result<()> {
    unsafe {
        let mon = match target {
            Target::Monitor(m) => m,
            Target::Window(h) => MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST),
        };
        let (adapter, luid) = adapter_for(mon)?;
        let (mut device, mut ctx) = (None, None);
        D3D11CreateDevice(&adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx))?;
        let (device, ctx) = (device.context("no device")?, ctx.context("no context")?);
        let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        let dxgi: IDXGIDevice = device.cast()?;
        // Our work per frame is tiny; going first keeps capture smooth when a game fills the GPU.
        let _ = dxgi.SetGPUThreadPriority(7);
        let rt: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;

        // Windows 10 can't hide its yellow outline, so whole screens are recorded in a way that has none.
        let fills_now = !matches!(target, Target::Window(h) if !fills(h, mon));
        let mut dup = match target {
            _ if !fills_now => None,
            _ if duplicate::needed() => Duplicate::new(&device, &ctx, mon)?,
            _ => None,
        };
        let cannot = dup.is_none() && fills_now;

        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = match target {
            Target::Monitor(m) => interop.CreateForMonitor(m)?,
            Target::Window(h) => interop.CreateForWindow(h)?,
        };
        let closed = Arc::new(AtomicBool::new(false));
        let c2 = closed.clone();
        let token = item.Closed(&TypedEventHandler::new(move |_, _| {
            c2.store(true, Relaxed);
            Ok(())
        }))?;

        let mut size = item.Size()?;
        if let Some(d) = &dup {
            (size.Width, size.Height) = (d.size.0 as i32, d.size.1 as i32);
        }
        if size.Width < 64 || size.Height < 64 {
            bail!("Window is too small to record");
        }
        let mut pool_size = size;
        let out = output_size(size.Width as u32, size.Height as u32, cfg.height);
        let bitrate = cfg.bitrate_kbps.map(|k| k * 1000).unwrap_or_else(|| auto_bitrate(out.0, out.1, cfg.fps));
        let mut enc = Encoder::new(&device, luid, out.0, out.1, cfg.fps, bitrate)?;
        let mut conv = Converter::new(&device, &ctx, (size.Width as u32, size.Height as u32), out, cfg.fps)?;

        let frames = Direct3D11CaptureFramePool::CreateFreeThreaded(&rt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)?;
        let cap = frames.CreateCaptureSession(&item)?;
        let guard = CaptureGuard { item: item.clone(), closed: token, frames: frames.clone(), session: cap.clone(), device: rt.clone() };
        // Newer Windows only; older versions simply show a border or deliver more frames.
        let _ = cap.SetIsBorderRequired(false);
        let _ = cap.SetIsCursorCaptureEnabled(true);
        let _ = cap.SetMinUpdateInterval(TimeSpan { Duration: SEC / cfg.fps as i64 - 20_000 });
        if dup.is_none() {
            cap.StartCapture()?;
        }

        let timer = Timer::new()?;
        let keep = |sh: &Shared| (sh.config.lock().buffer_secs as i64 + 1) * SEC;
        sh.video.lock().reset(cfg.fps, out, vec![]);
        sh.log(&format!("recording {label} {}x{} -> {}x{} @{} {} kbps with {}{}", size.Width, size.Height, out.0, out.1, cfg.fps, bitrate / 1000, enc.name, if dup.is_some() { ", without outline" } else { "" }));
        *sh.encoder.lock() = enc.name.clone();

        let mut epoch = None;
        let begin = now();
        let mut index = 0i64;
        let mut last: Option<ID3D11Texture2D> = None;
        let step = |i: i64| i * SEC / cfg.fps as i64;
        let mut next_check = now() + SEC;
        loop {
            if sh.quit.load(Relaxed) || sh.paused.load(Relaxed) || sh.video_restart.load(Relaxed) || closed.load(Relaxed) {
                break;
            }
            // Converting reuses the oldest picture, so it must not still be with the encoder.
            if let Some(d) = dup.as_mut().filter(|_| enc.busy() < POOL - 1) {
                let hold = matches!(target, Target::Window(h) if !in_front(h) || !fills(h, mon));
                match d.next(hold)? {
                    Next::Picture(t) => last = Some(conv.convert(&t)?),
                    Next::Changed => {
                        sh.log("screen size changed");
                        break;
                    }
                    _ => {}
                }
            }
            // Newest frame wins.
            let mut newest: Option<Direct3D11CaptureFrame> = None;
            while let Ok(f) = frames.TryGetNextFrame() {
                if let Some(old) = newest.replace(f) {
                    let _ = old.Close();
                }
            }
            if let Some(f) = newest {
                let cs = f.ContentSize()?;
                if (cs.Width, cs.Height) != (pool_size.Width, pool_size.Height) {
                    let _ = f.Close();
                    if cs.Width < 64 || cs.Height < 64 {
                        sh.nap(100);
                    } else if matches!(target, Target::Monitor(_)) {
                        // Screen resolution changed: start over at the new size.
                        sh.log("screen size changed");
                        break;
                    } else {
                        pool_size = cs;
                        frames.Recreate(&rt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, cs)?;
                        conv = Converter::new(&device, &ctx, (cs.Width as u32, cs.Height as u32), out, cfg.fps)?;
                    }
                } else {
                    let access: IDirect3DDxgiInterfaceAccess = f.Surface()?.cast()?;
                    let tex: ID3D11Texture2D = access.GetInterface()?;
                    debug_assert_eq!(conv.src, (cs.Width as u32, cs.Height as u32));
                    // Converting reuses the oldest picture, so it must not still be with the encoder.
                    if enc.busy() < POOL - 1 {
                        last = Some(conv.convert(&tex)?);
                    }
                    let _ = f.Close();
                }
            }

            let Some(tex) = &last else {
                if now() - begin > 5 * SEC {
                    bail!("No picture is arriving from the screen");
                }
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            let start = *epoch.get_or_insert_with(|| {
                sh.set_state("recording", label);
                now()
            });
            // Constant frame rate: repeat the last picture for any tick we missed.
            let due = (now() - start) * cfg.fps as i64 / SEC;
            if due - index > 5 * cfg.fps as i64 {
                sh.log("long stall (sleep or GPU reset), starting a fresh buffer");
                break;
            }
            let keep_for = keep(sh);
            let mut sink = |p: crate::encoder::Encoded| sh.video.lock().push(Packet { time: start + step(p.index), key: p.key, data: p.data }, keep_for);
            while index <= due {
                let full = |e: &Encoder| e.backlog() >= POOL / 2 || e.busy() >= POOL - 1;
                if full(&enc) {
                    enc.pump(&mut sink)?;
                }
                if full(&enc) {
                    // Encoder is behind. Skip this tick; the timeline stays right because packets carry their own time.
                    sh.dropped.fetch_add(1, Relaxed);
                } else {
                    enc.submit(index, tex);
                }
                index += 1;
            }
            enc.pump(&mut sink)?;
            if !enc.header.is_empty() {
                let mut v = sh.video.lock();
                if v.header.is_empty() {
                    v.header = enc.header.clone();
                }
            }
            if enc.backlog() >= POOL / 2 && enc.in_flight == 0 {
                bail!("Encoder is not accepting frames");
            }
            if now() > next_check {
                next_check = now() + SEC;
                device.GetDeviceRemovedReason()?;
                if let (Target::Monitor(m), true) = (&target, cfg.follow_game) {
                    let live = Config { buffer_secs: sh.config.lock().buffer_secs, ..cfg.clone() };
                    if choose_monitor(&live, follow).is_some_and(|c| c != *m) {
                        sh.log("following the game to another screen");
                        break;
                    }
                }
                if let Target::Window(h) = target {
                    // The capture API's own "closed" event is not reliable for this.
                    let other_game = games::foreground_game(&cfg.games).is_some_and(|(f, _)| f != h);
                    if !IsWindow(Some(h)).as_bool() || other_game {
                        break;
                    }
                    // The two ways of recording suit different windows, so start over if the game went in or out of full screen.
                    if duplicate::needed() && in_front(h) && (!fills(h, mon) && dup.is_some() || fills(h, mon) && dup.is_none() && !cannot) {
                        sh.log("the game changed between window and full screen");
                        break;
                    }
                }
            }
            timer.until(start + step(index));
        }
        drop(guard);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn follows_the_game() {
        let mut f = Follow::default();
        let (yes, no) = (|_: isize| true, |_: isize| false);
        assert_eq!(f.update(None, yes, 0, 30), None);
        assert_eq!(f.update(Some((7, 2)), yes, 1, 30), Some(2));
        assert_eq!(f.update(None, yes, 2, 30), Some(2)); // looking at another program
        assert_eq!(f.update(Some((7, 1)), yes, 3, 30), Some(2)); // moved, not sure yet
        assert_eq!(f.update(Some((7, 2)), yes, 4, 30), Some(2)); // moved back
        assert_eq!(f.update(Some((7, 1)), yes, 5, 30), Some(2));
        assert_eq!(f.update(Some((7, 1)), yes, 6, 30), Some(1)); // moved for real
        assert_eq!(f.update(None, no, 10, 30), Some(1)); // closed, its last moments are kept
        assert_eq!(f.update(None, no, 39, 30), Some(1));
        assert_eq!(f.update(None, no, 40, 30), None);
    }

    #[test]
    fn sizes() {
        assert_eq!(output_size(2560, 1440, None), (2560, 1440));
        assert_eq!(output_size(2560, 1440, Some(1080)), (1920, 1080));
        assert_eq!(output_size(1280, 720, Some(1080)), (1280, 720));
        assert_eq!(output_size(5120, 1440, None), (4096, 1152));
        assert_eq!(output_size(1367, 769, None), (1366, 768));
    }
}
