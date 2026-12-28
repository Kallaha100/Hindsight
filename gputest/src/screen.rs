//! Fills the main screen with the test picture, so the recording contains nothing else.
use recorder::selftest::{strip, COLORS};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::*;

static COUNT: AtomicU32 = AtomicU32::new(0);
static CLOSE: AtomicBool = AtomicBool::new(false);
pub static CANCELLED: AtomicBool = AtomicBool::new(false);

unsafe fn fill(dc: HDC, r: RECT, c: [u8; 3]) {
    let b = CreateSolidBrush(COLORREF(c[0] as u32 | (c[1] as u32) << 8 | (c[2] as u32) << 16));
    FillRect(dc, &r, b);
    let _ = DeleteObject(b.into());
}

unsafe fn cells(dc: HDC, w: i32, h: i32) {
    let n = COUNT.load(Relaxed);
    for k in 0..8 {
        let v = if n >> k & 1 == 1 { 235 } else { 16 };
        fill(dc, RECT { left: k * w / 8, top: 0, right: (k + 1) * w / 8, bottom: strip(h as u32) as i32 }, [v; 3]);
    }
}

unsafe extern "system" fn proc(hw: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let mut r = RECT::default();
    let _ = GetClientRect(hw, &mut r);
    let (w, h) = (r.right, r.bottom);
    match m {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hw, &mut ps);
            let top = strip(h as u32) as i32;
            for (i, c) in COLORS.iter().enumerate() {
                let (x, y) = (i as i32 % 4, i as i32 / 4);
                fill(dc, RECT { left: x * w / 4, top: top + y * (h - top) / 2, right: (x + 1) * w / 4, bottom: top + (y + 1) * (h - top) / 2 }, *c);
            }
            cells(dc, w, h);
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0));
            let f = CreateFontW(-h / 45, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"));
            let old = SelectObject(dc, f.into());
            let mut t: Vec<u16> = "Testing. This closes by itself.\nPress Esc to stop.".encode_utf16().collect();
            let mut tr = RECT { left: w * 3 / 4, top: top + h / 20, right: w, bottom: top + h / 6 };
            DrawTextW(dc, &mut t, &mut tr, DT_CENTER);
            SelectObject(dc, old);
            let _ = DeleteObject(f.into());
            let _ = EndPaint(hw, &ps);
        }
        WM_TIMER => {
            if CLOSE.load(Relaxed) {
                let _ = DestroyWindow(hw);
                return LRESULT(0);
            }
            COUNT.fetch_add(1, Relaxed);
            let dc = GetDC(Some(hw));
            cells(dc, w, h);
            ReleaseDC(Some(hw), dc);
        }
        WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => {
            CANCELLED.store(true, Relaxed);
            CLOSE.store(true, Relaxed);
        }
        WM_SETCURSOR => {
            SetCursor(None);
            return LRESULT(1);
        }
        WM_DESTROY => PostQuitMessage(0),
        _ => return DefWindowProcW(hw, m, wp, lp),
    }
    LRESULT(0)
}

pub struct Screen(Option<std::thread::JoinHandle<()>>);

impl Screen {
    pub fn show() -> Self {
        CLOSE.store(false, Relaxed);
        Self(Some(std::thread::spawn(|| unsafe {
            let class = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: GetModuleHandleW(None).unwrap_or_default().into(), lpszClassName: w!("HindsightTest"), ..Default::default() };
            RegisterClassW(&class);
            let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
            let Ok(hw) = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, w!("HindsightTest"), w!("Hindsight GPU test"), WS_POPUP | WS_VISIBLE, 0, 0, w, h, None, None, None, None) else { return };
            let _ = SetForegroundWindow(hw);
            SetTimer(Some(hw), 1, 10, None);
            let mut m = MSG::default();
            while GetMessageW(&mut m, None, 0, 0).as_bool() {
                DispatchMessageW(&m);
            }
        })))
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        CLOSE.store(true, Relaxed);
        if let Some(t) = self.0.take() {
            let _ = t.join();
        }
    }
}
