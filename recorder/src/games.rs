//! Deciding whether a program is a game, using only its path and Windows' own game list.
use crate::util::{exe_name, process_path, window_pid};
use parking_lot::Mutex;
use std::collections::HashSet;
use std::time::{Duration, Instant};
use windows::core::{w, PWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const FOLDERS: &[&str] = &[
    "\\steamapps\\common\\", "\\epic games\\", "\\riot games\\", "\\xboxgames\\", "\\gog galaxy\\games\\", "\\gog games\\",
    "\\ubisoft game launcher\\games\\", "\\ea games\\", "\\origin games\\", "\\battle.net\\games\\", "\\.minecraft\\", "\\roblox\\versions\\",
];
const NOT_GAMES: &[&str] = &[
    "epicgameslauncher.exe", "epicwebhelper.exe", "riotclientservices.exe", "riot client.exe", "leagueclient.exe", "leagueclientux.exe",
    "wallpaper32.exe", "wallpaper64.exe", "wallpaperengine.exe", "ui32.exe", "steamvr.exe", "vrmonitor.exe", "vrserver.exe",
    "vrcompositor.exe", "vrdashboard.exe", "explorer.exe", "chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe",
    "discord.exe", "obs64.exe", "vlc.exe", "spotify.exe", "code.exe", "unrealcefsubprocess.exe", "crashreportclient.exe",
];

struct Cache {
    at: Option<Instant>,
    set: Option<HashSet<String>>,
}
static WINDOWS_LIST: Mutex<Cache> = Mutex::new(Cache { at: None, set: None });

/// Games that Windows Game Bar has recognised.
fn windows_knows(path: &str) -> bool {
    let mut c = WINDOWS_LIST.lock();
    if c.at.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
        c.set = Some(read_game_config_store());
        c.at = Some(Instant::now());
    }
    c.set.as_ref().is_some_and(|s| s.contains(path))
}

fn read_game_config_store() -> HashSet<String> {
    let mut out = HashSet::new();
    unsafe {
        let mut root = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, w!("System\\GameConfigStore\\Children"), None, KEY_READ, &mut root).is_err() {
            return out;
        }
        for i in 0.. {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(root, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None).is_err() {
                break;
            }
            let mut buf = [0u16; 1024];
            let mut size = std::mem::size_of_val(&buf) as u32;
            let r = RegGetValueW(root, windows::core::PCWSTR(name.as_ptr()), w!("MatchedExeFullPath"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut size));
            if r.is_ok() {
                let s = String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]);
                out.insert(s.to_lowercase());
            }
        }
        let _ = RegCloseKey(root);
    }
    out
}

pub fn is_game(path: &str, user_games: &[String]) -> bool {
    let lower = path.to_lowercase();
    let exe = exe_name(&lower);
    if user_games.contains(&exe) {
        return true;
    }
    !NOT_GAMES.contains(&exe.as_str()) && (FOLDERS.iter().any(|f| lower.contains(f)) || windows_knows(&lower))
}

/// The game window in the foreground, if there is one.
pub fn foreground_game(user_games: &[String]) -> Option<(HWND, String)> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let path = process_path(window_pid(hwnd))?;
        is_game(&path, user_games).then_some((hwnd, path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classification() {
        assert!(is_game(r"D:\SteamLibrary\steamapps\common\Portal 2\portal2.exe", &[]));
        assert!(!is_game(r"C:\Program Files\Epic Games\Launcher\EpicGamesLauncher.exe", &[]));
        assert!(!is_game(r"C:\Tools\thing.exe", &[]));
        assert!(is_game(r"C:\Tools\Thing.exe", &["thing.exe".into()]));
    }
}
