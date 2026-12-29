//! One recording stream per program that makes sound, plus the microphone.
//! Uses Windows' process loopback: no virtual devices and nothing touches the target program.
use crate::config::{Config, Mode};
use crate::games;
use crate::ring::{Chunk, Kind, Track, SEC};
use crate::util::{exe_name, friendly_name, now, process_path};
use crate::Shared;
use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::Arc;
use windows::core::{implement, w, Interface, HSTRING};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::Variant::VT_BLOB;

/// Programs that replay other programs' sound. Recording them would duplicate everything.
const ROUTERS: &[&str] = &[
    "steelseriessonar.exe", "steelseriesgg.exe", "steelseriesengine.exe", "voicemeeter.exe", "voicemeeterpro.exe", "voicemeeter8.exe",
    "voicemeeter8x64.exe", "voicemeeter_x64.exe", "voicemeeterpro_x64.exe", "wavelink.exe", "elgato.wavelink.exe", "goxlr app.exe",
    "nvidia broadcast.exe", "audiodg.exe", "audiorelay.exe", "obs64.exe",
];
const DISCORD: &[&str] = &["discord.exe", "discordptb.exe", "discordcanary.exe", "vesktop.exe"];

#[derive(Clone, Debug, serde::Serialize)]
pub struct MicInfo {
    pub id: String,
    pub name: String,
    pub default: bool,
}

pub(crate) fn enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { Ok(CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?) }
}

unsafe fn device_id(d: &IMMDevice) -> Result<String> {
    let p = d.GetId()?;
    let s = p.to_string()?;
    CoTaskMemFree(Some(p.0 as _));
    Ok(s)
}

/// Windows' default speaker or microphone.
pub(crate) fn default_id(flow: EDataFlow) -> Option<String> {
    unsafe { device_id(&enumerator().ok()?.GetDefaultAudioEndpoint(flow, eConsole).ok()?).ok() }
}

pub fn default_speaker() -> Option<String> {
    default_id(eRender)
}

/// Id and name of every connected speaker or microphone.
pub(crate) fn endpoints(flow: EDataFlow) -> Result<Vec<(String, String)>> {
    unsafe {
        let list = enumerator()?.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
        let one = |i| -> Result<_> {
            let d = list.Item(i)?;
            Ok((device_id(&d)?, d.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?.to_string()))
        };
        Ok((0..list.GetCount()?).filter_map(|i| one(i).ok()).collect())
    }
}

/// COM must be initialised on the calling thread.
pub fn mics() -> Result<Vec<MicInfo>> {
    let default = default_id(eCapture);
    Ok(endpoints(eCapture)?.into_iter().map(|(id, name)| MicInfo { default: Some(&id) == default.as_ref(), id, name }).collect())
}

fn outputs() -> Result<Vec<IAudioSessionManager2>> {
    unsafe {
        let list = enumerator()?.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        // One broken device must not hide the others.
        Ok((0..list.GetCount()?).filter_map(|i| list.Item(i).ok()?.Activate(CLSCTX_ALL, None).ok()).collect())
    }
}

/// Process ids with an open audio session on any of these outputs.
fn sessions(outputs: &[IAudioSessionManager2]) -> Result<Vec<u32>> {
    unsafe {
        let mut pids = vec![];
        for m in outputs {
            let _ = (|| -> Result<()> {
                let e = m.GetSessionEnumerator()?;
                for j in 0..e.GetCount()? {
                    let c: IAudioSessionControl2 = e.GetSession(j)?.cast()?;
                    if c.GetState()? != AudioSessionStateExpired {
                        pids.push(c.GetProcessId()?);
                    }
                }
                Ok(())
            })();
        }
        pids.sort_unstable();
        pids.dedup();
        pids.retain(|&p| p != 0);
        Ok(pids)
    }
}

fn parents() -> HashMap<u32, u32> {
    let mut map = HashMap::new();
    unsafe {
        if let Ok(h) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut ok = Process32FirstW(h, &mut e).is_ok();
            while ok {
                map.insert(e.th32ProcessID, e.th32ParentProcessID);
                ok = Process32NextW(h, &mut e).is_ok();
            }
            let _ = CloseHandle(h);
        }
    }
    map
}

fn descends_from(mut pid: u32, root: u32, parents: &HashMap<u32, u32>) -> bool {
    for _ in 0..16 {
        if pid == root {
            return true;
        }
        match parents.get(&pid) {
            Some(&p) if p != 0 => pid = p,
            _ => return false,
        }
    }
    false
}

struct Stream {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    key: String,
}
impl Stream {
    fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

enum Source {
    Process(u32),
    Mic(Option<String>),
}

fn start(sh: &Arc<Shared>, key: String, source: Source) -> Stream {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let stop = Arc::new(AtomicBool::new(false));
    let (sh, s2, k2, id) = (sh.clone(), stop.clone(), key.clone(), NEXT.fetch_add(1, Relaxed));
    let thread = std::thread::Builder::new()
        .name(format!("audio {key}"))
        .spawn(move || {
            let _com = crate::Com::init();
            if let Err(e) = capture(&sh, &k2, id, &source, &s2) {
                sh.log(&format!("audio {k2}: {e:#}"));
            }
        })
        .ok();
    Stream { stop, thread, key }
}

/// Watches for programs starting and stopping sound.
pub fn run(sh: Arc<Shared>) {
    let _com = crate::Com::init();
    let mut streams: HashMap<u32, Stream> = HashMap::new();
    let mut retry_at: HashMap<u32, i64> = HashMap::new();
    let mut info: HashMap<u32, (String, String)> = HashMap::new(); // pid -> exe, path. Empty for our own programs.
    let mut devices = vec![];
    let mut devices_at = i64::MIN / 2;
    let mut mic: Option<(Option<String>, Stream)> = None;
    let mut mic_retry = 0;
    while !sh.quit.load(Relaxed) {
        let cfg = sh.config.lock().clone();
        let active = !sh.paused.load(Relaxed);
        let t = now();

        let want_mic = active && cfg.mic_enabled;
        let mic_id = if want_mic { wanted_mic(&cfg) } else { None };
        if mic.as_ref().is_some_and(|(id, s)| !want_mic || *id != mic_id || s.finished()) {
            mic = None;
            mic_retry = t + SEC;
        }
        if want_mic && mic.is_none() && mic_id.is_some() && t >= mic_retry {
            add_track(&sh, "mic", "Microphone", Kind::Mic);
            mic = Some((mic_id.clone(), start(&sh, "mic".into(), Source::Mic(mic_id))));
        }

        // Opening devices is the costly part, so the list is reused for a few seconds.
        if t - devices_at > 5 * SEC {
            devices_at = t;
            match outputs() {
                Ok(d) => devices = d,
                Err(e) => sh.log(&format!("audio devices: {e:#}")),
            }
        }
        match sessions(&devices) {
            Ok(mut pids) => {
                if !active {
                    pids.clear();
                }
                info.retain(|p, _| pids.contains(p));
                retry_at.retain(|p, _| pids.contains(p));
                let game = sh.current_game.lock().clone();
                let mut wanted: HashMap<u32, (String, String, Kind)> = HashMap::new();
                for pid in pids {
                    let (exe, path) = info.entry(pid).or_insert_with(|| {
                        let me = std::process::id();
                        let family = parents();
                        let root = if sh.has_parent { family.get(&me).copied().unwrap_or(me) } else { me };
                        if descends_from(pid, root, &family) {
                            return Default::default();
                        }
                        let p = process_path(pid).unwrap_or_default();
                        (exe_name(&p), p)
                    });
                    if let Some(kind) = classify(&cfg, exe, path, game.as_deref()) {
                        wanted.insert(pid, (exe.clone(), path.clone(), kind));
                    }
                }
                streams.retain(|pid, s| {
                    if s.finished() {
                        retry_at.insert(*pid, t + 3 * SEC);
                    }
                    wanted.contains_key(pid) && !s.finished()
                });
                for (pid, (exe, path, kind)) in wanted {
                    if streams.contains_key(&pid) || retry_at.get(&pid).is_some_and(|&r| r > t) {
                        continue;
                    }
                    let name = if kind == Kind::Discord { "Discord".into() } else { friendly_name(&path) };
                    add_track(&sh, &exe, &name, kind);
                    streams.insert(pid, start(&sh, exe, Source::Process(pid)));
                }
            }
            Err(e) => sh.log(&format!("audio sessions: {e:#}")),
        }

        let keep = (cfg.buffer_secs as i64 + 3) * SEC;
        let mic_on = mic.is_some();
        sh.audio.lock().trim(now(), keep, |k| (k == "mic" && mic_on) || streams.values().any(|s| s.key == k));
        sh.nap(500);
    }
}

/// With the soundboard on, Windows' default may be its virtual microphone, which would record everything twice.
fn wanted_mic(cfg: &Config) -> Option<String> {
    if !cfg.soundboard.on {
        return cfg.mic.clone().or_else(|| default_id(eCapture));
    }
    static CABLE: parking_lot::Mutex<Option<(i64, Option<crate::soundboard::Cable>)>> = parking_lot::Mutex::new(None);
    let mut c = CABLE.lock();
    if c.as_ref().is_none_or(|c| now() - c.0 > 10 * SEC) {
        *c = Some((now(), crate::soundboard::cable()));
    }
    crate::soundboard::real_mic(cfg.mic.as_deref(), c.as_ref().and_then(|c| c.1.as_ref()))
}

/// Adds what the soundboard played as a track of its own.
pub fn played(sh: &Shared, p: &crate::soundboard::Played) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let (keep, off) = {
        let c = sh.config.lock();
        ((c.buffer_secs as i64 + 3) * SEC, c.excluded_apps.iter().any(|e| e == "soundboard"))
    };
    if off || sh.paused.load(Relaxed) {
        return Ok(());
    }
    let mut f = std::fs::File::open(&p.file)?;
    f.seek(SeekFrom::Start(p.from as u64 * 4))?;
    let mut b = vec![];
    f.take(p.frames as u64 * 4).read_to_end(&mut b)?;
    let data = b.chunks_exact(2).map(|b| (i16::from_le_bytes([b[0], b[1]]) as f32 * p.gain) as i16).collect();
    add_track(sh, "soundboard", "Soundboard", Kind::App);
    sh.audio.lock().push("soundboard", Chunk { time: p.time, source: p.voice, data }, keep);
    Ok(())
}

fn add_track(sh: &Shared, key: &str, name: &str, kind: Kind) {
    let mut a = sh.audio.lock();
    let t = a.tracks.entry(key.into()).or_insert_with(|| Track { name: name.into(), kind, chunks: Default::default(), level: 0.0, level_at: 0 });
    t.kind = kind;
}

fn classify(cfg: &Config, exe: &str, path: &str, current_game: Option<&str>) -> Option<Kind> {
    if exe.is_empty() || ROUTERS.contains(&exe) || cfg.excluded_apps.iter().any(|e| e == exe) {
        return None;
    }
    if DISCORD.contains(&exe) {
        return Some(Kind::Discord);
    }
    if current_game == Some(exe) || games::is_game(path, &cfg.games) {
        return Some(Kind::Game);
    }
    (cfg.mode == Mode::Monitor).then_some(Kind::App)
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Done(HANDLE);
impl IActivateAudioInterfaceCompletionHandler_Impl for Done_Impl {
    fn ActivateCompleted(&self, _: windows::core::Ref<IActivateAudioInterfaceAsyncOperation>) -> windows::core::Result<()> {
        unsafe { SetEvent(self.0) }
    }
}

pub(crate) struct Event(pub HANDLE);
impl Event {
    pub fn new() -> Result<Self> {
        unsafe { Ok(Self(CreateEventW(None, false, false, None)?)) }
    }
}
impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

unsafe fn process_client(pid: u32) -> Result<IAudioClient> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS { TargetProcessId: pid, ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE },
        },
    };
    // ManuallyDrop: the blob points at our stack, so the usual PROPVARIANT cleanup must not free it.
    let pv = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 { blob: BLOB { cbSize: std::mem::size_of_val(&params) as u32, pBlobData: &mut params as *mut _ as *mut u8 } },
            }),
        },
    });
    let ev = Event::new()?;
    let handler: IActivateAudioInterfaceCompletionHandler = Done(ev.0).into();
    let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*pv), &handler)?;
    if WaitForSingleObject(ev.0, 5000) != WAIT_OBJECT_0 {
        // Leak the event: a late callback may still signal it.
        std::mem::forget(ev);
        bail!("Windows did not start app audio capture");
    }
    let (mut hr, mut unk) = (windows::core::HRESULT(0), None);
    op.GetActivateResult(&mut hr, &mut unk)?;
    hr.ok()?;
    Ok(unk.context("no audio client")?.cast()?)
}

fn capture(sh: &Shared, key: &str, id: u32, source: &Source, stop: &AtomicBool) -> Result<()> {
    unsafe {
        let mut task = 0;
        let _ = AvSetMmThreadCharacteristicsW(w!("Audio"), &mut task);
        let format = WAVEFORMATEX { wFormatTag: WAVE_FORMAT_PCM as u16, nChannels: 2, nSamplesPerSec: 48_000, nAvgBytesPerSec: 192_000, nBlockAlign: 4, wBitsPerSample: 16, cbSize: 0 };
        let mut flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        let client = match source {
            Source::Process(pid) => {
                flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
                process_client(*pid)?
            }
            Source::Mic(dev) => {
                let e = enumerator()?;
                let d = match dev {
                    Some(d) => e.GetDevice(&HSTRING::from(d))?,
                    None => e.GetDefaultAudioEndpoint(eCapture, eConsole)?,
                };
                d.Activate(CLSCTX_ALL, None)?
            }
        };
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &format, None)?;
        let ev = Event::new()?;
        client.SetEventHandle(ev.0)?;
        let cap: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        while !stop.load(Relaxed) {
            WaitForSingleObject(ev.0, 250);
            loop {
                let (mut p, mut n, mut fl, mut qpc) = (std::ptr::null_mut(), 0u32, 0u32, 0u64);
                match cap.GetBuffer(&mut p, &mut n, &mut fl, None, Some(&mut qpc)) {
                    Ok(()) => {}
                    Err(e) => {
                        let _ = client.Stop();
                        return Err(e.into());
                    }
                }
                if n == 0 {
                    break;
                }
                let bad_time = qpc == 0 || fl & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0;
                let time = if bad_time { now() - n as i64 * SEC / 48_000 } else { qpc as i64 };
                if fl & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 && !p.is_null() {
                    let data = std::slice::from_raw_parts(p as *const i16, n as usize * 2).to_vec();
                    let keep = (sh.config.lock().buffer_secs as i64 + 3) * SEC;
                    sh.audio.lock().push(key, Chunk { time, source: id, data }, keep);
                }
                cap.ReleaseBuffer(n)?;
            }
        }
        let _ = client.Stop();
        Ok(())
    }
}
