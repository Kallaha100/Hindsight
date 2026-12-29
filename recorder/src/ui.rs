//! Global hotkey, the small "clip saved" popup and its sound. Plain Win32, so nothing heavy loads mid-game.
use crate::Shared;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::Arc;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

static THREAD: AtomicU32 = AtomicU32::new(0);
const REBIND: u32 = WM_APP + 1;
const TOAST: u32 = WM_APP + 2;

pub fn parse_hotkey(s: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut mods = MOD_NOREPEAT;
    let mut key = None;
    for part in s.split('+').map(|p| p.trim().to_uppercase()) {
        match part.as_str() {
            "CTRL" => mods |= MOD_CONTROL,
            "ALT" => mods |= MOD_ALT,
            "SHIFT" => mods |= MOD_SHIFT,
            "WIN" => mods |= MOD_WIN,
            k => {
                let code = match k {
                    "SPACE" => 0x20,
                    "PAGEUP" => 0x21,
                    "PAGEDOWN" => 0x22,
                    "END" => 0x23,
                    "HOME" => 0x24,
                    "INSERT" => 0x2D,
                    "DELETE" => 0x2E,
                    "PAUSE" => 0x13,
                    "SCROLLLOCK" => 0x91,
                    _ if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => k.as_bytes()[0] as u32,
                    _ if k.len() == 4 && k.starts_with("NUM") && k.as_bytes()[3].is_ascii_digit() => 0x60 + (k.as_bytes()[3] - b'0') as u32,
                    _ => match k.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
                        Some(n @ 1..=24) => 0x6F + n,
                        _ => return None,
                    },
                };
                if key.replace(code).is_some() {
                    return None;
                }
            }
        }
    }
    let key = key?;
    // A bare letter as a global hotkey would swallow normal typing.
    let bare_ok = (0x70..=0x87).contains(&key) || matches!(key, 0x13 | 0x91 | 0x2D);
    (bare_ok || mods.0 & (MOD_CONTROL | MOD_ALT | MOD_WIN).0 != 0).then_some((mods, key))
}

pub fn rebind() {
    unsafe {
        let _ = PostThreadMessageW(THREAD.load(Relaxed), REBIND, WPARAM(0), LPARAM(0));
    }
}

pub fn toast(title: &str, body: &str) {
    let b = Box::into_raw(Box::new((title.to_string(), body.to_string())));
    unsafe {
        if PostThreadMessageW(THREAD.load(Relaxed), TOAST, WPARAM(b as usize), LPARAM(0)).is_err() {
            drop(Box::from_raw(b));
        }
    }
}

/// Two soft rising notes.
pub fn chime() {
    static WAV: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let wav = WAV.get_or_init(|| {
        let rate = 44_100f32;
        let pcm: Vec<u8> = (0..(rate * 0.34) as usize)
            .flat_map(|i| {
                let t = i as f32 / rate;
                let note = |start: f32, f: f32| {
                    let x = t - start;
                    if x < 0.0 { 0.0 } else { (x * f * std::f32::consts::TAU).sin() * (-x * 14.0).exp() * (x * 200.0).min(1.0) }
                };
                (((note(0.0, 659.3) + note(0.09, 987.8)) * 0.16 * 32767.0) as i16).to_le_bytes()
            })
            .collect();
        let mut v = b"RIFF".to_vec();
        v.extend((36 + pcm.len() as u32).to_le_bytes());
        v.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        v.extend(44_100u32.to_le_bytes());
        v.extend(88_200u32.to_le_bytes());
        v.extend(b"\x02\0\x10\0data");
        v.extend((pcm.len() as u32).to_le_bytes());
        v.extend(pcm);
        v
    });
    unsafe {
        let _ = PlaySoundW(PCWSTR(wav.as_ptr() as _), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let mut r = RECT::default();
            let _ = GetClientRect(h, &mut r);
            let px = |v: i32| v * GetDpiForSystem() as i32 / 96;
            let bg = CreateSolidBrush(COLORREF(0x001B1614));
            FillRect(dc, &r, bg);
            let _ = DeleteObject(bg.into());
            let bar = CreateSolidBrush(COLORREF(0x004D6BFF));
            FillRect(dc, &RECT { right: px(4), ..r }, bar);
            let _ = DeleteObject(bar.into());
            SetBkMode(dc, TRANSPARENT);
            let p = GetWindowLongPtrW(h, GWLP_USERDATA) as *const (String, String);
            if !p.is_null() {
                for (text, top, size, weight, color) in [(&(*p).0, 13, 16, 600, 0x00F5F1EFu32), (&(*p).1, 36, 13, 400, 0x00B5A9A3)] {
                    let f = CreateFontW(-px(size), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"));
                    let old = SelectObject(dc, f.into());
                    SetTextColor(dc, COLORREF(color));
                    let mut t: Vec<u16> = text.encode_utf16().collect();
                    let mut tr = RECT { left: px(20), top: px(top), right: r.right - px(14), bottom: r.bottom };
                    DrawTextW(dc, &mut t, &mut tr, DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
                    SelectObject(dc, old);
                    let _ = DeleteObject(f.into());
                }
            }
            let _ = EndPaint(h, &ps);
            LRESULT(0)
        }
        WM_TIMER => {
            let _ = DestroyWindow(h);
            LRESULT(0)
        }
        WM_DESTROY => {
            let p = SetWindowLongPtrW(h, GWLP_USERDATA, 0) as *mut (String, String);
            if !p.is_null() {
                drop(Box::from_raw(p));
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

unsafe fn show(data: *mut (String, String), prev: &mut HWND) {
    if IsWindow(Some(*prev)).as_bool() {
        let _ = DestroyWindow(*prev);
    }
    let px = |v: i32| v * GetDpiForSystem() as i32 / 96;
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = GetMonitorInfoW(MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY), &mut mi);
    let (ww, wh) = (px(300), px(68));
    let r = mi.rcMonitor;
    // Never takes focus and lets clicks through, so it cannot interrupt a game.
    let ex = WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED;
    match CreateWindowExW(ex, w!("HindsightToast"), w!("Hindsight"), WS_POPUP, r.right - ww - px(24), r.top + px(24), ww, wh, None, None, None, None) {
        Ok(h) => {
            SetWindowLongPtrW(h, GWLP_USERDATA, data as isize);
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), 242, LWA_ALPHA);
            if std::env::var_os("HINDSIGHT_DATA").is_none() {
                let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE); // keep it out of the next clip
            }
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            SetTimer(Some(h), 1, 2600, None);
            *prev = h;
        }
        Err(_) => drop(Box::from_raw(data)),
    }
}

pub fn run(sh: Arc<Shared>, on_hotkey: impl Fn()) {
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE); // creates the message queue
        THREAD.store(GetCurrentThreadId(), Relaxed);
        let class = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: GetModuleHandleW(None).unwrap_or_default().into(), lpszClassName: w!("HindsightToast"), ..Default::default() };
        RegisterClassW(&class);
        let bind = || {
            let _ = UnregisterHotKey(None, 1);
            let hk = sh.config.lock().hotkey.clone();
            let ok = parse_hotkey(&hk).is_some_and(|(m, k)| RegisterHotKey(None, 1, m, k).is_ok());
            *sh.hotkey_error.lock() = (!ok).then(|| format!("{hk} is already used by another program. Pick a different hotkey."));
        };
        bind();
        let mut prev = HWND::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            match msg.message {
                WM_HOTKEY => on_hotkey(),
                REBIND => bind(),
                TOAST => show(msg.wParam.0 as *mut _, &mut prev),
                _ => {
                    DispatchMessageW(&msg);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hotkeys() {
        assert_eq!(parse_hotkey("Ctrl+F10"), Some((MOD_NOREPEAT | MOD_CONTROL, 0x79)));
        assert_eq!(parse_hotkey("alt + shift + s").unwrap().1, 0x53);
        assert!(parse_hotkey("F9").is_some());
        assert_eq!(parse_hotkey("Ctrl+Num7").unwrap().1, 0x67);
        for bad in ["", "Ctrl", "A", "Shift+A", "Ctrl+A+B", "Ctrl+F99", "Num1", "Ctrl+Num", "Ctrl+Foo"] {
            assert!(parse_hotkey(bad).is_none(), "{bad}");
        }
    }
}
