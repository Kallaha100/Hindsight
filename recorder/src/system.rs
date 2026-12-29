//! Facts about this PC for a problem report: Windows, graphics cards, and what Hindsight uses right now.
use crate::util::now;
use std::collections::{BTreeMap, HashMap};
use std::os::windows::process::CommandExt;
use std::time::{Duration, Instant};
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS};
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Performance::*;
use windows::Win32::System::ProcessStatus::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;

/// "Windows 11, build 26100.1234"
pub fn windows_version() -> String {
    const KEY: PCWSTR = w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
    let mut buf = [0u16; 64];
    let mut size = std::mem::size_of_val(&buf) as u32;
    let mut part = 0u32;
    let mut part_size = 4;
    unsafe {
        let text = RegGetValueW(HKEY_LOCAL_MACHINE, KEY, w!("CurrentBuild"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut size)) == ERROR_SUCCESS;
        let _ = RegGetValueW(HKEY_LOCAL_MACHINE, KEY, w!("UBR"), RRF_RT_REG_DWORD, None, Some(&mut part as *mut _ as _), Some(&mut part_size));
        if !text {
            return "Windows, unknown version".into();
        }
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let build = String::from_utf16_lossy(&buf[..end]);
    format!("Windows {}, build {build}.{part}", if build.parse::<u32>().is_ok_and(|b| b >= 22000) { 11 } else { 10 })
}

/// Every real graphics card with its driver version and memory.
pub fn graphics_cards() -> Vec<String> {
    let mut v = vec![];
    unsafe {
        let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else { return v };
        for i in 0.. {
            let Ok(a) = f.EnumAdapters1(i) else { break };
            let Ok(d) = a.GetDesc1() else { continue };
            if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let end = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
            let driver = a.CheckInterfaceSupport(&IDXGIDevice::IID).map_or("unknown".into(), |n| format!("{}.{}.{}.{}", n >> 48 & 0xffff, n >> 32 & 0xffff, n >> 16 & 0xffff, n & 0xffff));
            let card = format!("{}, driver {driver}, {:.1} GB", String::from_utf16_lossy(&d.Description[..end]).trim(), d.DedicatedVideoMemory as f64 / 1073741824.0);
            // Virtual screens show the same card again.
            if !v.contains(&card) {
                v.push(card);
            }
        }
    }
    v
}

/// Process id -> parent and name.
fn processes() -> HashMap<u32, (u32, String)> {
    let mut map = HashMap::new();
    unsafe {
        if let Ok(h) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut ok = Process32FirstW(h, &mut e).is_ok();
            while ok {
                let end = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                map.insert(e.th32ProcessID, (e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..end]).to_lowercase()));
                ok = Process32NextW(h, &mut e).is_ok();
            }
            let _ = CloseHandle(h);
        }
    }
    map
}

/// Whose work this is. Other programs are never named.
fn owner(pid: u32, app: u32, all: &HashMap<u32, (u32, String)>) -> &'static str {
    let name = |p: u32| all.get(&p).map_or("", |x| x.1.as_str());
    if name(pid) == "dwm.exe" {
        return "Windows desktop";
    }
    let mut p = pid;
    for _ in 0..16 {
        if p == app {
            return match name(pid) {
                "msedgewebview2.exe" => "Hindsight window",
                _ if pid == app => "Hindsight app",
                n if n == name(app) => "Hindsight recorder",
                _ => "Hindsight tools",
            };
        }
        match all.get(&p) {
            Some(&(parent, _)) if parent != 0 && parent != p => p = parent,
            _ => break,
        }
    }
    "everything else"
}

struct Query(PDH_HQUERY);
impl Drop for Query {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.0) };
    }
}

/// Every instance of a counter with its value.
unsafe fn values(c: PDH_HCOUNTER) -> Vec<(String, f64)> {
    let (mut size, mut n) = (0u32, 0u32);
    PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut n, None);
    if size == 0 {
        return vec![];
    }
    // Whole items, so the list is aligned. The names follow it in the same memory.
    let one = std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    let mut buf: Vec<PDH_FMT_COUNTERVALUE_ITEM_W> = Vec::with_capacity(size as usize / one + 1);
    if PdhGetFormattedCounterArrayW(c, PDH_FMT_DOUBLE, &mut size, &mut n, Some(buf.as_mut_ptr())) != 0 {
        return vec![];
    }
    let list = std::slice::from_raw_parts(buf.as_ptr(), n as usize);
    list.iter().filter(|i| i.FmtValue.CStatus == 0 || i.FmtValue.CStatus == 1).map(|i| (i.szName.to_string().unwrap_or_default(), i.FmtValue.Anonymous.doubleValue)).collect()
}

/// `pid_123_luid_0x0_0x1_phys_0_eng_3_engtype_VideoEncode` -> 123 and VideoEncode
fn instance(name: &str) -> Option<(u32, &str)> {
    let pid = name.strip_prefix("pid_")?.split('_').next()?.parse().ok()?;
    Some((pid, name.split_once("engtype_").map_or("", |x| x.1)))
}

/// What the graphics card does for Hindsight and for the rest, measured for a second.
/// `app` is the process id of the app itself.
pub fn graphics_use(app: u32) -> Vec<String> {
    let mut out = vec![];
    unsafe {
        let mut q = PDH_HQUERY::default();
        if PdhOpenQueryW(None, 0, &mut q) != 0 {
            return out;
        }
        let q = Query(q);
        let (mut load, mut memory) = (PDH_HCOUNTER::default(), PDH_HCOUNTER::default());
        let a = PdhAddEnglishCounterW(q.0, w!("\\GPU Engine(*)\\Utilization Percentage"), 0, &mut load);
        let b = PdhAddEnglishCounterW(q.0, w!("\\GPU Process Memory(*)\\Dedicated Usage"), 0, &mut memory);
        if a != 0 || b != 0 {
            return out;
        }
        PdhCollectQueryData(q.0);
        std::thread::sleep(Duration::from_millis(1000));
        PdhCollectQueryData(q.0);
        let all = processes();
        let mut sums: BTreeMap<&str, (BTreeMap<String, f64>, f64)> = BTreeMap::new();
        for (name, v) in values(load) {
            if let Some((pid, engine)) = instance(&name).filter(|x| !x.1.is_empty()) {
                *sums.entry(owner(pid, app, &all)).or_default().0.entry(engine.to_string()).or_default() += v;
            }
        }
        for (name, v) in values(memory) {
            if let Some((pid, _)) = instance(&name) {
                sums.entry(owner(pid, app, &all)).or_default().1 += v;
            }
        }
        for (who, (engines, bytes)) in sums {
            let e: Vec<String> = engines.iter().filter(|e| *e.1 >= 0.05).map(|(n, v)| format!("{n} {v:.1}%")).collect();
            // Windows counts shared pictures many times over for the desktop, so only our own memory is worth telling.
            let memory = if who.starts_with("Hindsight") { format!(", {:.0} MB", bytes / 1048576.0) } else { String::new() };
            out.push(format!("{who}: {}{memory}", if e.is_empty() { "idle".into() } else { e.join(", ") }));
        }
    }
    out
}

/// Memory of each of our own programs.
pub fn memory_use(app: u32) -> Vec<String> {
    let all = processes();
    let mut sums: BTreeMap<&str, (u32, usize, u32)> = BTreeMap::new();
    for &pid in all.keys() {
        let who = owner(pid, app, &all);
        if !who.starts_with("Hindsight") {
            continue;
        }
        unsafe {
            let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { continue };
            let mut m = PROCESS_MEMORY_COUNTERS::default();
            let mut handles = 0;
            let _ = GetProcessMemoryInfo(h, &mut m, std::mem::size_of_val(&m) as u32);
            let _ = GetProcessHandleCount(h, &mut handles);
            let _ = CloseHandle(h);
            let s = sums.entry(who).or_default();
            *s = (s.0 + 1, s.1 + m.PagefileUsage, s.2 + handles);
        }
    }
    sums.into_iter().map(|(who, (n, bytes, handles))| format!("{who}: {} MB, {handles} handles{}", bytes / 1048576, if n > 1 { format!(", {n} processes") } else { String::new() })).collect()
}

/// NVIDIA's own tool tells the clock speeds. A percentage means little without them.
pub fn clocks() -> Option<String> {
    const NO_WINDOW: u32 = 0x0800_0000;
    let exe = std::path::PathBuf::from(std::env::var_os("SystemRoot")?).join("System32\\nvidia-smi.exe");
    if !exe.exists() {
        return None;
    }
    let mut c = std::process::Command::new(exe)
        .args(["--query-gpu=clocks.gr,clocks.video,clocks.mem,pstate,temperature.gpu", "--format=csv,noheader"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .creation_flags(NO_WINDOW)
        .spawn()
        .ok()?;
    let end = Instant::now() + Duration::from_secs(4);
    while matches!(c.try_wait(), Ok(None)) {
        if Instant::now() > end {
            let _ = c.kill();
            let _ = c.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let o = c.wait_with_output().ok()?;
    let t = String::from_utf8_lossy(&o.stdout).trim().to_string();
    let v: Vec<&str> = t.lines().next()?.split(',').map(str::trim).collect();
    (o.status.success() && v.len() == 5).then(|| format!("core {}, video {}, memory {}, state {}, {} °C", v[0], v[1], v[2], v[3], v[4]))
}

/// Seconds since the PC was started, sleep included.
pub fn seconds_since_boot() -> i64 {
    now() / 10_000_000
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn facts() {
        assert!(windows_version().contains("build "));
        assert_eq!(instance("pid_12_luid_0x0_0x1_phys_0_eng_3_engtype_VideoEncode"), Some((12, "VideoEncode")));
        assert_eq!(instance("pid_7_luid_0x0_0x1_phys_0"), Some((7, "")));
        let me = std::process::id();
        assert!(memory_use(me).iter().any(|l| l.starts_with("Hindsight app: ")));
        let p = |parent, name: &str| (parent, name.to_string());
        let all = HashMap::from([(1, p(9, "hindsight.exe")), (2, p(1, "hindsight.exe")), (3, p(1, "msedgewebview2.exe")), (4, p(3, "msedgewebview2.exe")), (5, p(9, "game.exe")), (6, p(0, "dwm.exe")), (9, p(9, "explorer.exe"))]);
        let who: Vec<_> = (1..=6).map(|i| owner(i, 1, &all)).collect();
        assert_eq!(who, ["Hindsight app", "Hindsight recorder", "Hindsight window", "Hindsight window", "everything else", "Windows desktop"]);
    }
}
