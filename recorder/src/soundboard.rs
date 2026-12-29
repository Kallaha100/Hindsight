//! Sends the microphone plus played sounds into a virtual cable, whose other end other programs use as a microphone.
//! One thread only moves sound and never waits for anything else. Another finds and opens the devices.
use crate::audio::{default_id, endpoints, enumerator, Event};
use crate::config::Soundboard;
use crate::ring::SEC;
use crate::util::now;
use anyhow::Result;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;
use windows::core::{w, HSTRING};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::Win32::System::Threading::*;

const RATE: i64 = 48_000;
/// How much is handed to Windows ahead of time, 20 ms.
const AHEAD: u32 = 960;

/// A driver whose speaker end comes out again as a microphone.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Cable {
    /// The microphone to choose in other programs.
    pub name: String,
    pub maker: &'static str,
    pub capture: String,
    pub render: String,
}

const CABLES: [(&str, &str); 2] = [("(VB-Audio Virtual Cable)", "VB-Audio"), ("(Steam Streaming Microphone)", "Steam")];

/// COM must be initialised on the calling thread.
pub fn cable() -> Option<Cable> {
    let (ins, outs) = (endpoints(eCapture).ok()?, endpoints(eRender).ok()?);
    CABLES.iter().find_map(|(tag, maker)| {
        let (capture, name) = ins.iter().find(|d| d.1.contains(tag))?.clone();
        let render = outs.iter().find(|d| d.1.contains(tag))?.0.clone();
        Some(Cable { name, maker, capture, render })
    })
}

/// The real microphone: the chosen one, else Windows' default, else any. Never the cable itself, that would be a loop.
pub fn real_mic(wanted: Option<&str>, cable: Option<&Cable>) -> Option<String> {
    let ok = |id: &String| cable.is_none_or(|c| c.capture != *id);
    wanted.map(String::from).filter(ok).or_else(|| default_id(eCapture).filter(ok)).or_else(|| endpoints(eCapture).ok()?.into_iter().map(|d| d.0).find(ok))
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct Status {
    /// The cable is open and other programs can hear us.
    pub live: bool,
    pub mic: bool,
    pub hearing: bool,
    pub playing: Vec<String>,
    pub problem: Option<String>,
}

/// A stretch of a sound that was just played, for the recording.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Played {
    pub file: PathBuf,
    pub voice: u32,
    pub from: usize,
    pub frames: usize,
    pub gain: f32,
    pub time: i64,
}

/// A device's volume in decibels, and whether it is muted.
fn volume(id: &str) -> Result<(f32, bool)> {
    unsafe {
        let v: IAudioEndpointVolume = enumerator()?.GetDevice(&HSTRING::from(id))?.Activate(CLSCTX_ALL, None)?;
        Ok((v.GetMasterVolumeLevel()?, v.GetMute()?.as_bool()))
    }
}

// ---- mixing ----

struct Voice {
    key: u32,
    sound: String,
    file: PathBuf,
    pcm: Arc<Vec<i16>>,
    gain: f32,
    /// Next frame for the cable and for the headphones. None if it doesn't play there.
    at: [Option<usize>; 2],
    fade: [f32; 2],
    stopping: bool,
    began: i64,
    reported: usize,
}

impl Voice {
    fn add(&mut self, side: usize, out: &mut [[f32; 2]], volume: f32) {
        let Some(mut p) = self.at[side] else { return };
        for f in out {
            if self.stopping {
                self.fade[side] -= 1.0 / 480.0; // 10 ms, so stopping doesn't click
            }
            if p * 2 + 1 >= self.pcm.len() || self.fade[side] <= 0.0 {
                self.at[side] = None;
                return;
            }
            let g = self.gain * volume * self.fade[side] / 32768.0;
            f[0] += self.pcm[p * 2] as f32 * g;
            f[1] += self.pcm[p * 2 + 1] as f32 * g;
            p += 1;
        }
        self.at[side] = Some(p);
    }
}

/// Turns down instead of distorting when voice and sounds are loud together.
struct Limiter(f32);
impl Limiter {
    fn run(&mut self, out: &mut [[f32; 2]]) {
        for f in out {
            let peak = f[0].abs().max(f[1].abs());
            let need = if peak > 0.97 { 0.97 / peak } else { 1.0 };
            self.0 = if need < self.0 { need } else { self.0 + (need - self.0) * 0.0004 };
            f[0] *= self.0;
            f[1] *= self.0;
        }
    }
}

/// The microphone and the cable run on different clocks. This keeps a small supply between them by
/// playing the microphone a hair faster or slower, far too little to hear.
struct Supply {
    q: VecDeque<[f32; 2]>,
    frac: f64,
    running: bool,
    target: usize,
    avg: f64,
    fade: f32,
    gap: usize,
    starved: bool,
}
impl Supply {
    fn new() -> Self {
        Self { q: VecDeque::with_capacity(16_384), frac: 0.0, running: false, target: 900, avg: 900.0, fade: 0.0, gap: 0, starved: false }
    }
    fn reset(&mut self) {
        *self = Self { q: std::mem::take(&mut self.q), ..Self::new() };
        self.q.clear();
    }
    fn push(&mut self, f: [f32; 2]) {
        self.q.push_back(f);
    }
    fn add(&mut self, out: &mut [[f32; 2]], volume: f32) {
        if self.q.len() > self.target + 4800 {
            let extra = self.q.len() - self.target;
            self.q.drain(..extra);
            self.avg = self.target as f64;
            self.fade = 0.0;
        }
        if !self.running {
            if self.q.len() < self.target {
                self.gap += out.len();
                return;
            }
            // It ran dry for a moment, so this microphone needs a bit more in reserve.
            if self.starved && self.gap < 9600 {
                self.target = (self.target + 240).min(4800);
                #[cfg(test)]
                println!("reserve raised to {}", self.target);
            }
            (self.running, self.fade, self.avg, self.starved) = (true, 0.0, self.q.len() as f64, false);
        }
        self.avg += (self.q.len() as f64 - self.avg) * 0.02;
        let step = 1.0 + ((self.avg - self.target as f64) / RATE as f64 * 0.5).clamp(-0.004, 0.004);
        for f in out {
            if self.q.len() < 5 {
                (self.running, self.gap, self.starved) = (false, 0, true);
                return;
            }
            self.fade = (self.fade + 1.0 / 240.0).min(1.0);
            let t = self.frac as f32;
            for (c, o) in f.iter_mut().enumerate() {
                let (a, b, d, e) = (self.q[0][c], self.q[1][c], self.q[2][c], self.q[3][c]);
                // Cubic through four neighbours.
                let v = b + 0.5 * t * (d - a + t * (2.0 * a - 5.0 * b + 4.0 * d - e + t * (3.0 * (b - d) + e - a)));
                *o += v * volume * self.fade;
            }
            self.frac += step;
            while self.frac >= 1.0 {
                self.q.pop_front();
                self.frac -= 1.0;
            }
        }
    }
}

struct Mixer {
    mic: Supply,
    voices: Vec<Voice>,
    limit: [Limiter; 2],
    set: Soundboard,
    /// Makes up for a boost Windows adds at the other end of the cable.
    trim: f32,
    next: u32,
    out: Vec<[f32; 2]>,
}
impl Mixer {
    fn new(set: Soundboard) -> Self {
        Self { mic: Supply::new(), voices: vec![], limit: [Limiter(1.0), Limiter(1.0)], set, trim: 1.0, next: 1, out: Vec::with_capacity(4800) }
    }
    fn play(&mut self, sound: String, file: PathBuf, pcm: Arc<Vec<i16>>, gain: f32, sides: [bool; 2]) {
        // The same sound again starts over.
        self.voices.iter_mut().filter(|v| v.sound == sound).for_each(|v| v.stopping = true);
        self.voices.push(Voice { key: self.next, sound, file, pcm, gain, at: sides.map(|s| s.then_some(0)), fade: [1.0; 2], stopping: false, began: now() + AHEAD as i64 * SEC / RATE, reported: 0 });
        self.next = self.next.wrapping_add(1);
    }
    /// Sound for the cable (0) or the headphones (1).
    fn fill(&mut self, side: usize, frames: usize) -> &[[f32; 2]] {
        self.out.clear();
        self.out.resize(frames, [0.0; 2]);
        let volume = if side == 0 { 1.0 } else { self.set.hear_percent as f32 / 100.0 };
        if side == 0 {
            self.mic.add(&mut self.out, self.set.mic_percent as f32 / 100.0);
        }
        self.voices.iter_mut().for_each(|v| v.add(side, &mut self.out, volume));
        self.limit[side].run(&mut self.out);
        if side == 0 {
            self.out.iter_mut().flatten().for_each(|x| *x *= self.trim);
        }
        &self.out
    }
    /// Reports what was played since last time and forgets sounds that ended.
    fn report(&mut self, every: usize, played: &mut dyn FnMut(Played)) {
        for v in &mut self.voices {
            let done = v.at == [None; 2];
            let at = v.at[0].or(v.at[1]).unwrap_or(if v.stopping { v.reported } else { v.pcm.len() / 2 });
            if at > v.reported && (done || at - v.reported >= every) {
                let time = v.began + v.reported as i64 * SEC / RATE;
                played(Played { file: v.file.clone(), voice: v.key, from: v.reported, frames: at - v.reported, gain: v.gain, time });
                v.reported = at;
            }
        }
        self.voices.retain(|v| v.at != [None; 2]);
    }
}

// ---- devices ----

struct Out {
    client: IAudioClient,
    render: IAudioRenderClient,
    ev: Event,
}
struct In {
    client: IAudioClient,
    cap: IAudioCaptureClient,
    ev: Event,
}
// SAFETY: WASAPI clients made in the multithreaded apartment may be used from any of its threads. Each has one owner.
unsafe impl Send for Out {}
unsafe impl Send for In {}
impl Drop for Out {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}
impl Drop for In {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

const FORMAT: WAVEFORMATEX = WAVEFORMATEX { wFormatTag: 3, nChannels: 2, nSamplesPerSec: 48_000, nAvgBytesPerSec: 384_000, nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0 };

unsafe fn client(id: &str) -> Result<(IAudioClient, Event)> {
    let c: IAudioClient = enumerator()?.GetDevice(&HSTRING::from(id))?.Activate(CLSCTX_ALL, None)?;
    let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    c.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, &FORMAT, None)?;
    let ev = Event::new()?;
    c.SetEventHandle(ev.0)?;
    Ok((c, ev))
}
impl Out {
    fn open(id: &str) -> Result<Self> {
        unsafe {
            let (client, ev) = client(id)?;
            let render = client.GetService()?;
            client.Start()?;
            Ok(Self { client, render, ev })
        }
    }
    fn feed(&self, side: usize, m: &mut Mixer) -> windows::core::Result<()> {
        unsafe {
            let n = AHEAD.saturating_sub(self.client.GetCurrentPadding()?);
            if n > 0 {
                let p = self.render.GetBuffer(n)? as *mut [f32; 2];
                std::ptr::copy_nonoverlapping(m.fill(side, n as usize).as_ptr(), p, n as usize);
                self.render.ReleaseBuffer(n, 0)?;
            }
            Ok(())
        }
    }
}
impl In {
    fn open(id: &str) -> Result<Self> {
        unsafe {
            let (client, ev) = client(id)?;
            let cap = client.GetService()?;
            client.Start()?;
            Ok(Self { client, cap, ev })
        }
    }
    fn drain(&self, m: &mut Mixer) -> windows::core::Result<()> {
        unsafe {
            loop {
                let (mut p, mut n, mut fl) = (std::ptr::null_mut(), 0u32, 0u32);
                self.cap.GetBuffer(&mut p, &mut n, &mut fl, None, None)?;
                if n == 0 {
                    return Ok(());
                }
                let silent = fl & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || p.is_null();
                for i in 0..n as usize {
                    m.mic.push(if silent { [0.0; 2] } else { std::ptr::read_unaligned((p as *const [f32; 2]).add(i)) });
                }
                self.cap.ReleaseBuffer(n)?;
            }
        }
    }
}

enum Msg {
    Play { sound: String, file: PathBuf, pcm: Arc<Vec<i16>>, gain: f32 },
    Stop,
    Set(Soundboard),
    Trim(f32),
    Cable(Option<Out>),
    Phones(Option<Out>),
    Mic(Option<In>),
}

/// Set by the sound thread when a device stopped working: cable, headphones, microphone.
type Dead = Arc<[AtomicBool; 3]>;
type OnStatus = Arc<dyn Fn(Status) + Send + Sync>;
type OnPlayed = Arc<dyn Fn(Played) + Send + Sync>;

/// Only moves sound. Everything that can take long happens elsewhere.
fn pump(rx: &Receiver<Msg>, set: Soundboard, dead: &Dead, quit: &AtomicBool, status: &dyn Fn(Status), played: &dyn Fn(Played)) {
    let mut task = 0;
    unsafe {
        if let Ok(h) = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task) {
            let _ = AvSetMmThreadPriority(h, AVRT_PRIORITY_HIGH);
        }
    }
    let mut m = Mixer::new(set);
    let (mut cable, mut phones, mut mic): (Option<Out>, Option<Out>, Option<In>) = (None, None, None);
    let mut last = None;
    while !quit.load(Relaxed) {
        while let Ok(msg) = rx.try_recv() {
            match msg {
                Msg::Play { sound, file, pcm, gain } => m.play(sound, file, pcm, gain, [cable.is_some(), phones.is_some()]),
                Msg::Stop => m.voices.iter_mut().for_each(|v| v.stopping = true),
                Msg::Set(s) => m.set = s,
                Msg::Trim(t) => m.trim = t,
                Msg::Cable(c) => cable = c,
                Msg::Phones(p) => phones = p,
                Msg::Mic(i) => {
                    mic = i;
                    m.mic.reset();
                }
            }
        }
        if mic.as_ref().is_some_and(|i| i.drain(&mut m).is_err()) {
            mic = None;
            m.mic.reset();
            dead[2].store(true, Relaxed);
        }
        if cable.as_ref().is_some_and(|c| c.feed(0, &mut m).is_err()) {
            cable = None;
            dead[0].store(true, Relaxed);
        }
        if phones.as_ref().is_some_and(|c| c.feed(1, &mut m).is_err()) {
            phones = None;
            dead[1].store(true, Relaxed);
        }
        // Without a cable nobody takes the microphone's sound away.
        if cable.is_none() {
            m.mic.reset();
        }
        for (side, gone) in [cable.is_none(), phones.is_none()].into_iter().enumerate() {
            if gone {
                m.voices.iter_mut().for_each(|v| v.at[side] = None);
            }
        }
        m.report(4800, &mut |p| played(p));
        let mut playing: Vec<String> = m.voices.iter().filter(|v| !v.stopping).map(|v| v.sound.clone()).collect();
        playing.sort();
        let new = Status { live: cable.is_some(), mic: mic.is_some(), hearing: phones.is_some(), playing, problem: None };
        if last.as_ref() != Some(&new) {
            status(new.clone());
            last = Some(new);
        }
        let mut ev = vec![];
        ev.extend(cable.as_ref().map(|c| c.ev.0));
        ev.extend(phones.as_ref().map(|c| c.ev.0));
        // The cable sets the pace. The microphone is emptied along the way.
        if cable.is_none() {
            ev.extend(mic.as_ref().map(|c| c.ev.0));
        }
        if ev.is_empty() {
            std::thread::sleep(Duration::from_millis(50));
        } else {
            unsafe { WaitForMultipleObjects(&ev, false, 50) };
        }
    }
}

/// Finds and opens devices, and again when they change or fail.
fn watch(rx: &Receiver<Soundboard>, mut set: Soundboard, tx: &Sender<Msg>, dead: &Dead, quit: &AtomicBool, problem: &dyn Fn(Option<String>)) {
    let _com = crate::Com::init();
    let mut open: [Option<String>; 3] = Default::default();
    let mut trim = 1.0;
    while !quit.load(Relaxed) {
        let c = cable();
        let phones = default_id(eRender).filter(|id| set.hear && c.as_ref().is_none_or(|c| c.render != *id));
        let want = [c.as_ref().map(|c| c.render.clone()), phones, real_mic(set.mic.as_deref(), c.as_ref()).filter(|_| c.is_some())];
        let mut trouble = c.is_none().then(|| "The virtual microphone is missing.".to_string());
        if let Some(c) = &c {
            let (db, muted) = volume(&c.capture).unwrap_or_default();
            if muted || volume(&c.render).is_ok_and(|v| v.1) {
                trouble = Some("The virtual microphone is muted in Windows' sound settings.".into());
            }
            // Only a boost is undone. Turning it down stays the user's choice.
            let new = 10f32.powf(-db.max(0.0) / 20.0);
            if new != trim {
                trim = new;
                let _ = tx.send(Msg::Trim(trim));
            }
        }
        for (i, id) in want.into_iter().enumerate() {
            if dead[i].swap(false, Relaxed) {
                open[i] = None;
                let _ = tx.send(Msg::Trim(trim));
            }
            if open[i] == id {
                continue;
            }
            let r = match (&id, i) {
                (None, 0) => Ok(Msg::Cable(None)),
                (None, 1) => Ok(Msg::Phones(None)),
                (None, _) => Ok(Msg::Mic(None)),
                (Some(d), 0) => Out::open(d).map(|o| Msg::Cable(Some(o))),
                (Some(d), 1) => Out::open(d).map(|o| Msg::Phones(Some(o))),
                (Some(d), _) => In::open(d).map(|o| Msg::Mic(Some(o))),
            };
            match r {
                Ok(m) => {
                    let _ = tx.send(m);
                    open[i] = id;
                }
                Err(e) => {
                    let what = ["The virtual microphone", "Your headphones", "Your microphone"][i];
                    trouble = trouble.or(Some(format!("{what} couldn't be opened. {e:#}")));
                }
            }
        }
        problem(trouble);
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(s) => set = s,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// The running soundboard. Dropping it hands the microphone back.
pub struct Board {
    tx: Sender<Msg>,
    watch: Sender<Soundboard>,
    quit: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Board {
    pub fn start(set: Soundboard, on_status: impl Fn(Status) + Send + Sync + 'static, on_played: impl Fn(Played) + Send + Sync + 'static) -> Self {
        let (tx, rx) = channel();
        let (wtx, wrx) = channel();
        let quit = Arc::new(AtomicBool::new(false));
        let dead: Dead = Default::default();
        let state = Arc::new(parking_lot::Mutex::new(Status::default()));
        let on_status: OnStatus = Arc::new(on_status);
        let on_played: OnPlayed = Arc::new(on_played);
        let tell = {
            let state = state.clone();
            move |change: &dyn Fn(&mut Status)| {
                let mut s = state.lock();
                let old = s.clone();
                change(&mut s);
                if *s != old {
                    on_status(s.clone());
                }
            }
        };
        let (q, d, s, t2) = (quit.clone(), dead.clone(), set.clone(), tell.clone());
        let pump = std::thread::Builder::new().name("soundboard".into()).spawn(move || {
            let _com = crate::Com::init();
            while !q.load(Relaxed) {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    pump(&rx, s.clone(), &d, &q, &|n| t2(&|s| *s = Status { problem: s.problem.take(), ..n.clone() }), &|p| on_played(p))
                }));
                if r.is_err() {
                    d.iter().for_each(|x| x.store(true, Relaxed)); // devices are opened again
                }
            }
        });
        let (q, t) = (quit.clone(), tx.clone());
        let watcher = std::thread::Builder::new().name("soundboard devices".into()).spawn(move || watch(&wrx, set, &t, &dead, &q, &|p| tell(&|s| s.problem = p.clone())));
        Self { tx, watch: wtx, quit, threads: [pump, watcher].into_iter().flatten().collect() }
    }

    pub fn set(&self, s: Soundboard) {
        let _ = self.tx.send(Msg::Set(s.clone()));
        let _ = self.watch.send(s);
    }

    /// `file` holds 16-bit stereo at 48 kHz. Read here, so the sound thread never waits for the disk.
    pub fn play(&self, sound: &str, file: PathBuf, gain: f32) -> std::io::Result<()> {
        let pcm = std::fs::read(&file)?.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        let _ = self.tx.send(Msg::Play { sound: sound.into(), file, pcm: Arc::new(pcm), gain });
        Ok(())
    }

    pub fn stop_sounds(&self) {
        let _ = self.tx.send(Msg::Stop);
    }
}
impl Drop for Board {
    fn drop(&mut self) {
        self.quit.store(true, Relaxed);
        self.watch = channel().0; // wakes the device thread
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(i: usize) -> f32 {
        ((i as f64 * 440.0 * std::f64::consts::TAU / 48_000.0).sin() * 0.5) as f32
    }

    /// A microphone clock that is off by 0.02% for ten minutes must neither run dry nor pile up delay.
    #[test]
    fn different_clocks_stay_together() {
        for drift in [0.9998, 1.0, 1.0002] {
            let mut s = Supply::new();
            let (mut made, mut due, mut dry, mut jump, mut prev) = (0usize, 0f64, 0, 0f32, 0f32);
            for i in 0..60_000 {
                due += 480.0 * drift;
                while (made as f64) < due {
                    s.push([tone(made); 2]);
                    made += 1;
                }
                let mut out = [[0f32; 2]; 480];
                s.add(&mut out, 1.0);
                if i > 100 {
                    dry += !s.running as usize;
                    assert!(s.q.len() < 1500, "{} waiting", s.q.len());
                    for f in out {
                        jump = jump.max((f[0] - prev).abs());
                        prev = f[0];
                    }
                }
                prev = out[479][0];
            }
            assert_eq!(dry, 0);
            // The steepest step of this tone is 0.029. A click would be much larger.
            assert!(jump < 0.031, "{jump}");
        }
    }

    #[test]
    fn a_stuttering_microphone_gets_more_reserve() {
        let mut s = Supply::new();
        for i in 0..2000 {
            if i % 4 == 0 {
                (0..1920).for_each(|_| s.push([0.1; 2])); // 40 ms at a time
            }
            s.add(&mut [[0f32; 2]; 480], 1.0);
        }
        assert!(s.running && s.target > 900, "{}", s.target);
    }

    #[test]
    fn sounds_play_stop_and_are_reported() {
        let mut m = Mixer::new(Soundboard { hear_percent: 50, ..Default::default() });
        let pcm = Arc::new(vec![16384i16; 48_000 * 2]);
        let mut got = vec![];
        m.play("a".into(), "a".into(), pcm.clone(), 1.0, [true, true]);
        assert_eq!(m.fill(0, 480)[100], [0.5, 0.5]);
        assert_eq!(m.fill(1, 480)[100], [0.25, 0.25]);
        for _ in 0..200 {
            m.fill(0, 480);
            m.fill(1, 480);
            m.report(4800, &mut |p| got.push(p));
        }
        assert!(m.voices.is_empty());
        assert_eq!(got.iter().map(|p| p.frames).sum::<usize>(), 48_000);
        assert!(got.windows(2).all(|w| w[0].from + w[0].frames == w[1].from && (w[0].time + w[0].frames as i64 * SEC / RATE - w[1].time).abs() < 2));
        // Pressing it again starts over, and stopping fades instead of cutting off.
        m.play("a".into(), "a".into(), pcm.clone(), 1.0, [true, false]);
        m.fill(0, 480);
        m.play("a".into(), "a".into(), pcm, 1.0, [true, false]);
        m.fill(0, 960);
        m.report(1, &mut |_| {});
        assert_eq!(m.voices.len(), 1);
        m.voices[0].stopping = true;
        // Slightly under 0.5, because the two copies together were just turned down.
        let out = m.fill(0, 960);
        assert!(out[0][0] > 0.47 && out[240][0] > 0.2 && out[600][0] == 0.0);
    }

    #[test]
    fn loud_together_is_not_distorted() {
        let mut m = Mixer::new(Default::default());
        for s in ["a", "b", "c"] {
            m.play(s.into(), s.into(), Arc::new(vec![30_000i16; 9600]), 2.0, [true, false]);
        }
        assert!(m.fill(0, 4800).iter().all(|f| f[0] <= 0.971));
    }

    /// Listens to a device and keeps when each sample was heard.
    fn listen(id: String, secs: f64) -> std::thread::JoinHandle<(i64, Vec<f32>)> {
        std::thread::spawn(move || {
            let _com = crate::Com::init();
            let d = In::open(&id).unwrap();
            let (mut first, mut out) = (0, vec![]);
            let end = std::time::Instant::now() + Duration::from_secs_f64(secs);
            while std::time::Instant::now() < end {
                unsafe {
                    WaitForSingleObject(d.ev.0, 100);
                    loop {
                        let (mut p, mut n, mut fl, mut at) = (std::ptr::null_mut(), 0u32, 0u32, 0u64);
                        d.cap.GetBuffer(&mut p, &mut n, &mut fl, None, Some(&mut at)).unwrap();
                        if n == 0 {
                            break;
                        }
                        if out.is_empty() {
                            first = at as i64;
                        }
                        out.extend((0..n as usize).map(|i| if fl & 2 != 0 { 0.0 } else { (*(p as *const [f32; 2]).add(i))[0] }));
                        d.cap.ReleaseBuffer(n).unwrap();
                    }
                }
            }
            (first, out)
        })
    }

    /// Needs a virtual microphone and a real one: cargo test -p recorder --lib -- --ignored real_devices --nocapture
    /// Nothing that is heard gets saved, and it is silent in the headphones.
    #[test]
    #[ignore]
    fn real_devices() {
        let _com = crate::Com::init();
        let c = cable().expect("no virtual microphone");
        let mic = real_mic(None, Some(&c)).expect("no microphone");
        println!("{} fed from {:?}", c.name, endpoints(eCapture).unwrap().into_iter().find(|d| d.0 == mic).map(|d| d.1));
        let state = Arc::new(parking_lot::Mutex::new((Status::default(), vec![])));
        let (s1, s2) = (state.clone(), state.clone());
        let mut set = Soundboard { on: true, mic: Some(mic.clone()), hear_percent: 0, ..Default::default() };
        let b = Board::start(set.clone(), move |s| s1.lock().0 = s, move |p| s2.lock().1.push(p));
        std::thread::sleep(Duration::from_secs(3));
        println!("{:?}", state.lock().0);

        let (raw, sent) = (listen(mic, 6.0), listen(c.capture.clone(), 6.0));
        let ((t0, a), (t1, b1)) = (raw.join().unwrap(), sent.join().unwrap());
        // Differences bring out the noise, which is easy to line up.
        let thin = |v: &[f32]| -> Vec<f32> { let q: Vec<f32> = v.chunks_exact(8).map(|c| c.iter().sum()).collect(); q.windows(2).map(|w| w[1] - w[0]).collect() };
        let (a, b1) = (thin(&a), thin(&b1));
        let n = a.len().min(b1.len()) - 2400;
        let score = |lag: usize| { let (mut x, mut y, mut z) = (0f64, 0f64, 0f64); for i in 0..n { let (p, q) = (a[i] as f64, b1[i + lag] as f64); x += p * q; y += p * p; z += q * q } x / (y * z).sqrt().max(1e-12) };
        let best = (0..2400).map(|l| (score(l), l)).max_by(|x, y| x.0.total_cmp(&y.0)).unwrap();
        println!("voice delay {:.1} ms (match {:.2})", best.1 as f64 / 6.0 + (t1 - t0) as f64 / 1e4, best.0);

        // Ten seconds of a clean tone, without the microphone.
        set.mic_percent = 0;
        b.set(set);
        let file = std::env::temp_dir().join("hindsight-tone.pcm");
        std::fs::write(&file, (0..480_000).flat_map(|i| { let v = ((tone(i) * 32767.0) as i16).to_le_bytes(); [v[0], v[1], v[0], v[1]] }).collect::<Vec<u8>>()).unwrap();
        let heard = listen(c.capture, 11.5);
        std::thread::sleep(Duration::from_millis(500));
        let pressed = now();
        b.play("tone", file.clone(), 1.0).unwrap();
        let (t, h) = heard.join().unwrap();
        let _ = std::fs::remove_file(file);
        let on = h.iter().position(|x| x.abs() > 0.05).expect("nothing arrived");
        let off = h.iter().rposition(|x| x.abs() > 0.05).unwrap();
        println!("sound delay {:.1} ms, lasted {:.3} s", (t + on as i64 * SEC / RATE - pressed) as f64 / 1e4, (off - on) as f64 / 48e3);
        // For a pure tone, x[i+1] + x[i-1] is always 2 cos(w) x[i]. Any click or gap breaks that.
        let k = 2.0 * (440.0 * std::f64::consts::TAU / 48e3).cos();
        let bad: Vec<usize> = (on + 480..off - 480).filter(|&i| (h[i + 1] as f64 + h[i - 1] as f64 - k * h[i] as f64).abs() > 0.01).collect();
        let level = (h[on + 480..off - 480].iter().map(|x| (x * x) as f64).sum::<f64>() / (off - on - 960) as f64).sqrt() * 2f64.sqrt();
        println!("level {level:.3} of 0.500, {} broken samples, first at {:?} s", bad.len(), bad.first().map(|i| (i - on) as f64 / 48e3));
        let got: usize = state.lock().1.iter().map(|p: &Played| p.frames).sum();
        println!("reported to the recording: {got} of 480000");
        drop(b);
        assert!(bad.is_empty() && got == 480_000 && (level - 0.5).abs() < 0.03);
    }
}
