//! Checks that Hindsight's recording, saving, sharing and editing work on this PC's graphics card.
//! Runs offline and writes a text report. Nothing is sent anywhere.
mod screen;

use anyhow::{bail, ensure, Context, Result};
use recorder::config::Config;
use recorder::edit::{Edit, Segment};
use recorder::ring::Kind;
use recorder::save::{tool, Clip};
use recorder::{selftest, share, Command, Event};
use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::{io::AsRawHandle, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{FILETIME, HANDLE};
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_LOOP, SND_MEMORY};
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::GetProcessTimes;

struct Report {
    text: String,
    passed: u32,
    failed: Vec<String>,
}

impl Report {
    fn line(&mut self, s: impl AsRef<str>) {
        println!("{}", s.as_ref());
        let _ = writeln!(self.text, "{}", s.as_ref());
    }
    fn check(&mut self, name: &str, r: Result<String>) -> bool {
        match r {
            Ok(d) => {
                self.passed += 1;
                self.line(format!("  OK      {name}: {d}"));
                true
            }
            Err(e) => {
                self.failed.push(name.into());
                self.line(format!("  FAILED  {name}: {e:#}"));
                false
            }
        }
    }
    /// Worth knowing, but not a failure.
    fn note(&mut self, name: &str, d: &str) {
        self.line(format!("  -       {name}: {d}"));
    }
}

fn reg(path: PCWSTR, name: PCWSTR) -> String {
    let mut b = [0u16; 256];
    let mut n = 512u32;
    let ok = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, path, name, RRF_RT_REG_SZ, None, Some(b.as_mut_ptr() as _), Some(&mut n)) }.is_ok();
    if ok { String::from_utf16_lossy(&b[..(n as usize / 2).saturating_sub(1)]).trim().into() } else { "unknown".into() }
}

/// Quiet 440 Hz tone that loops without a gap.
fn tone() -> Vec<u8> {
    let pcm: Vec<u8> = (0..48_000).flat_map(|i| (((i as f32 * 440.0 / 48_000.0 * std::f32::consts::TAU).sin() * 900.0) as i16).to_le_bytes()).collect();
    let mut v = b"RIFF".to_vec();
    v.extend((36 + pcm.len() as u32).to_le_bytes());
    v.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    v.extend(48_000u32.to_le_bytes());
    v.extend(96_000u32.to_le_bytes());
    v.extend(b"\x02\0\x10\0data");
    v.extend((pcm.len() as u32).to_le_bytes());
    v.extend(pcm);
    v
}

fn cpu_time(h: HANDLE) -> f64 {
    let (mut a, mut b, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    let _ = unsafe { GetProcessTimes(h, &mut a, &mut b, &mut k, &mut u) };
    let s = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e7;
    s(k) + s(u)
}

struct Live {
    clip: Clip,
    encoder: String,
    dropped: u64,
    cpu: f64,
}

/// Runs the real recorder in its own process, exactly as the app does.
fn record(dir: &Path, fps: u32, log: &Path) -> Result<Live> {
    let cfg = Config { clips_dir: dir.into(), fps, buffer_secs: 5, mic_enabled: false, popup: false, sound: false, hotkey: "Ctrl+Alt+Shift+F12".into(), setup_done: true, ..Default::default() };
    let mut child = std::process::Command::new(std::env::current_exe()?)
        .args(["--recorder", &serde_json::to_string(&cfg)?])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(fs::File::create(log)?)
        .creation_flags(0x0800_0000)
        .spawn()?;
    let mut input = child.stdin.take().context("no pipe")?;
    let out = child.stdout.take().context("no pipe")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for l in BufReader::new(out).lines().map_while(Result::ok) {
            if let Ok(e) = serde_json::from_str::<Event>(&l) {
                let _ = tx.send(e);
            }
        }
    });
    let handle = HANDLE(child.as_raw_handle());
    let r = (|| {
        let start = Instant::now();
        let (mut cpu0, mut asked, mut last) = (None, None, String::new());
        let (mut encoder, mut dropped, mut cpu) = (String::new(), 0, 0.0);
        loop {
            if screen::CANCELLED.load(Relaxed) {
                bail!("stopped with Esc");
            }
            if start.elapsed() > Duration::from_secs(30) {
                bail!("nothing was saved within 30 s. Last state: {last}");
            }
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Event::Status { state, detail, buffered, encoder: e, dropped: d, .. }) => {
                    last = format!("{state} {detail}");
                    (encoder, dropped) = (e, d);
                    if buffered > 1.0 && cpu0.is_none() {
                        cpu0 = Some((cpu_time(handle), Instant::now()));
                    }
                    if buffered >= 5.0 && asked.is_none() {
                        if let Some((c, t)) = cpu0 {
                            cpu = (cpu_time(handle) - c) / t.elapsed().as_secs_f64() * 100.0;
                        }
                        writeln!(input, "{}", serde_json::to_string(&Command::Save)?)?;
                        asked = Some(());
                    }
                }
                Ok(Event::Saved { clip, .. }) => return Ok(Live { clip, encoder, dropped, cpu }),
                Ok(Event::Error { message }) => bail!("{message}"),
                Err(mpsc::RecvTimeoutError::Disconnected) => bail!("the recorder stopped. Last state: {last}"),
                _ => {}
            }
        }
    })();
    drop(input);
    let end = Instant::now() + Duration::from_secs(8);
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    let hung = matches!(child.try_wait(), Ok(None));
    let _ = child.kill();
    let r = r?;
    ensure!(!hung, "the recorder did not close");
    Ok(r)
}

fn colors(file: &Path, w: u32, h: u32, at: f64, limit: u8) -> Result<String> {
    let (e, d) = selftest::color_error(file, w, h, at)?;
    ensure!(e <= limit, "off by {e} of 255 at {d}");
    Ok(format!("within {e} of 255"))
}

fn run(rep: &mut Report, dir: &Path) -> Result<()> {
    rep.line(format!("Hindsight GPU test {}, {}", env!("CARGO_PKG_VERSION"), chrono::Local::now().format("%Y-%m-%d %H:%M")));
    let cv = w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
    rep.line(format!("Windows build {} ({})", reg(cv, w!("CurrentBuildNumber")), reg(cv, w!("DisplayVersion"))));
    rep.line(format!("Processor: {}", reg(w!("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0"), w!("ProcessorNameString"))));
    let gpus = selftest::gpus()?;
    for g in &gpus {
        let s: Vec<_> = g.screens.iter().map(|s| format!("{}x{}{}", s.0, s.1, if s.2 { " HDR" } else { "" })).collect();
        rep.line(format!("Graphics: {}, driver {}, screens: {}", g.name, g.driver, if s.is_empty() { "none".into() } else { s.join(", ") }));
    }
    let hdr = gpus.iter().any(|g| g.screens.iter().any(|s| s.2));

    for g in gpus.iter().filter(|g| [0x1002, 0x1022, 0x10de, 0x8086].contains(&g.vendor)) {
        rep.line(format!("\nEncoder on {}", g.name));
        // The first is long because some slowdowns only start after a few seconds.
        for (w, h, fps, secs) in [(1920, 1080, 60, 6), (2560, 1440, 30, 2), (1366, 768, 30, 2)] {
            let f = dir.join("e.mkv");
            let r = selftest::encode(g, w, h, fps, secs, &f).and_then(|e| {
                let c = selftest::counters(&f)?;
                ensure!(c.len() == e.frames, "{} frames encoded but {} play back", e.frames, c.len());
                if let Some(i) = (0..c.len()).find(|i| c[*i] != *i as u8) {
                    bail!("frame {i} shows picture {}", c[i]);
                }
                ensure!(e.late * 4 < e.frames, "too slow for this size: {} of {} frames had to wait", e.late, e.frames);
                // The very first frames may wait for the encoder to warm up; the end must keep pace.
                let end = e.delays[e.delays.len() * 3 / 4..].iter().fold(0f64, |a, b| a.max(*b));
                ensure!(end < 250.0, "falls behind: frames near the end are {end:.0} ms late");
                let col = colors(&f, w, h, 1.0, 8)?;
                Ok(format!("{}, {} frames in order, colours {col}, slowest frame {:.0} ms, {} waited", e.encoder, e.frames, e.slowest_ms, e.late))
            });
            rep.check(&format!("{w}x{h} at {fps} fps"), r);
        }
    }

    rep.line("\nRecording the screen");
    let sound = tone();
    let mut clip = None;
    for fps in [30, 60] {
        let log = dir.join("log.txt");
        let live = {
            let _screen = screen::Screen::show();
            std::thread::sleep(Duration::from_millis(400));
            unsafe {
                let _ = PlaySoundW(PCWSTR(sound.as_ptr() as _), None, SND_MEMORY | SND_ASYNC | SND_LOOP);
            }
            let l = record(dir, fps, &log);
            unsafe {
                let _ = PlaySoundW(PCWSTR::null(), None, Default::default());
            }
            l
        };
        let name = format!("{fps} fps");
        match live {
            Err(e) => {
                rep.check(&name, Err(e));
                // Only our own video messages: other lines could name programs that were running.
                for l in fs::read_to_string(&log).unwrap_or_default().lines().filter(|l| l.contains(" video ") || l.contains(" recording ")) {
                    rep.line(format!("          log: {}", l.get(24..).unwrap_or(l)));
                }
                if screen::CANCELLED.load(Relaxed) {
                    return Ok(());
                }
            }
            Ok(l) => {
                let c = &l.clip;
                let r = selftest::counters(&c.file).and_then(|v| {
                    let want = c.seconds * fps as f64;
                    ensure!((v.len() as f64) > want * 0.95, "{} frames, expected {want:.0}", v.len());
                    let moved = v.windows(2).filter(|p| p[0] != p[1]).count() as f64 / v.len() as f64;
                    let back = v.windows(2).filter(|p| (p[1].wrapping_sub(p[0])) > 128).count();
                    ensure!(l.dropped as f64 <= want * 0.05, "{} frames were skipped", l.dropped);
                    ensure!(back == 0, "{back} frames are out of order");
                    ensure!(moved > if fps == 60 { 0.5 } else { 0.8 }, "picture only changed in {:.0}% of frames", moved * 100.0);
                    Ok(format!("{}x{}, {}, {} frames, {:.0}% with new picture, {} skipped, {:.0}% of one CPU core", c.width, c.height, l.encoder, v.len(), moved * 100.0, l.dropped, l.cpu))
                });
                rep.check(&name, r);
                let col = colors(&c.file, c.width, c.height, 2.5, 12);
                if hdr && col.is_err() {
                    rep.note(&format!("{name} colours"), &format!("{:#}. HDR is on, which can cause this", col.unwrap_err()));
                } else {
                    rep.check(&format!("{name} colours"), col);
                }
                let me = recorder::util::exe_name(&std::env::current_exe()?.to_string_lossy());
                let found = c.tracks.iter().any(|t| t.id == me && t.kind == Kind::App);
                rep.check(&format!("{name} sound"), if found { Ok("test tone has its own track".into()) } else { Err(anyhow::anyhow!("test tone was not recorded. Is a sound device connected?")) });
                clip = Some(l.clip);
            }
        }
    }

    // Sharing and editing do not depend on the live recording, so they are tested either way.
    rep.line("\nSharing and editing");
    let clip = match clip {
        Some(c) => c,
        None => {
            let part = dir.join("x.mp4");
            recorder::save::ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=1920x1080:r=30:d=5", "-c:v", "libopenh264", "-b:v", "8M"].iter().map(Into::into).chain([part.clone().into()]).collect::<Vec<_>>())?;
            recorder::save::finish(dir, &part, "x", 5.0, (1920, 1080), 30, vec![])?
        }
    };
    let amd = gpus.iter().any(|g| [0x1002, 0x1022].contains(&g.vendor));
    let nvidia = gpus.iter().any(|g| g.vendor == 0x10de);
    let mut results = vec![];
    let tmp = dir.join("t.mp4");
    share::try_all(&clip.file, clip.seconds, clip.fps, &tmp, |n, r| {
        let r = r.and_then(|_| {
            let got = selftest::counters(&tmp)?.len() as f64;
            ensure!((got - clip.seconds * clip.fps as f64).abs() < 3.0, "wrong number of frames: {got}");
            Ok(())
        });
        results.push((n.to_string(), r));
    });
    for (n, r) in results {
        let needed = n == "libopenh264" || (n == "h264_amf" && amd) || (n == "h264_nvenc" && nvidia);
        match r {
            Ok(()) => _ = rep.check(&n, Ok("works".into())),
            Err(e) if needed => _ = rep.check(&n, Err(e)),
            Err(_) => rep.note(&n, "not available here"),
        }
    }
    // Busy, noisy video, so it really has to be squeezed.
    let limit = 1_000_000;
    let part = dir.join("n.mp4");
    let make: Vec<std::ffi::OsString> = ["-f", "lavfi", "-i", "testsrc2=s=1920x1080:r=30:d=4,noise=alls=30:allf=t,format=yuv420p", "-c:v", "libopenh264", "-b:v", "12M"].iter().map(Into::into).chain([part.clone().into()]).collect();
    let noisy = recorder::save::ffmpeg(&make).and_then(|_| recorder::save::finish(dir, &part, "n", 4.0, (1920, 1080), 30, vec![]));
    let r = noisy.and_then(|c| share::make(dir, &c, limit, &false.into(), &|_| {})).and_then(|f| {
        let size = fs::metadata(&f)?.len();
        ensure!(size <= limit, "{size} bytes is over the limit");
        selftest::counters(&f)?;
        Ok(format!("{size} bytes with a limit of {limit}, using {}", share::working().unwrap_or("a plain copy")))
    });
    rep.check("Share", r);
    let seg = |a: f64, b: f64| Segment { file: clip.file.clone(), start: a, end: b, fade_in: 0.0, fade_out: 0.0, audio: Default::default() };
    let e = Edit { title: "t".into(), segments: vec![seg(0.0, 1.0), seg(2.0, 4.0)], crop_x: Some(0.5), ..Default::default() };
    let r = recorder::edit::export(dir, &e, std::slice::from_ref(&clip), &false.into(), &|_| {}).and_then(|c| {
        let n = selftest::counters(&c.file)?.len();
        ensure!(n as u32 == clip.fps * 3, "{n} frames, expected {}", clip.fps * 3);
        Ok(format!("cut and vertical crop, using {}", share::working().unwrap_or("?")))
    });
    rep.check("Edit", r);
    Ok(())
}

/// Removes the user's name and folders from anything that ended up in an error message.
fn scrub(mut s: String) -> String {
    for (var, to) in [("TEMP", "<temp>"), ("USERPROFILE", "<home>"), ("COMPUTERNAME", "<pc>"), ("USERNAME", "<user>")] {
        if let Ok(v) = std::env::var(var).map(|v| v.trim().to_string()) {
            if v.len() > 2 {
                s = s.replace(&v, to).replace(&v.replace('\\', "/"), to);
            }
        }
    }
    s
}

fn wait(msg: &str) {
    print!("\n{msg}");
    let _ = std::io::stdout().flush();
    let _ = std::io::stdin().read_line(&mut String::new());
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "--recorder") {
        recorder::run_process(args.get(2).and_then(|c| serde_json::from_str(c).ok()).unwrap_or_default(), false);
        return;
    }
    if args.get(1).is_some_and(|a| a == "--encode") {
        // For development: --encode <part of GPU name> <width> <height> <fps> <seconds>
        let _com = recorder::Com::init();
        let n = |i: usize| args[i].parse().expect("number");
        let r = recorder::start_media().map_err(Into::into).and_then(|_| selftest::gpus()).and_then(|g| {
            let g = g.iter().find(|g| g.name.contains(&args[2])).context("no such GPU")?;
            selftest::encode(g, n(3), n(4), n(5), n(6), &std::env::temp_dir().join("hindsight-encode.mkv"))
        });
        match r {
            Ok(e) => println!("{}x{}@{} late {} delays {}", args[3], args[4], args[5], e.late, e.delays.iter().map(|d| format!("{d:.0}")).collect::<Vec<_>>().join(" ")),
            Err(e) => println!("{e:#}"),
        }
        return;
    }
    unsafe {
        use windows::Win32::UI::HiDpi::*;
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    println!("HINDSIGHT GPU TEST\n");
    println!("Checks whether Hindsight, a clip recorder, works on your graphics card.");
    println!("It takes about a minute.\n");
    println!("- Your screen fills with coloured blocks twice, for a few seconds each time.");
    println!("- You will hear a quiet tone. Please don't touch the PC while the blocks are showing.");
    println!("- Your microphone is not used. Sound from other programs is recorded during");
    println!("  the test, never checked or included, and deleted at the end.");
    println!("- Nothing is installed and nothing is sent anywhere. You get a text file with");
    println!("  your graphics card, processor, Windows version, screen size and the results.");
    if !tool("ffmpeg").is_file() {
        println!("\nThe \"tools\" folder is missing. Right-click the zip, choose \"Extract All\",\nand start the test from the extracted folder.");
        wait("Press Enter to close.");
        return;
    }
    wait("Press Enter to start, or close this window to cancel.");
    println!();

    let _com = recorder::Com::init();
    let media = recorder::start_media().context("Windows media features are missing");
    let dir = std::env::temp_dir().join(format!("hindsight-gpu-test-{}", std::process::id()));
    let mut rep = Report { text: String::new(), passed: 0, failed: vec![] };
    if let Err(e) = media.and_then(|_| Ok(fs::create_dir_all(&dir)?)).and_then(|_| run(&mut rep, &dir)) {
        rep.check("Test run", Err(e));
    }
    let _ = fs::remove_dir_all(&dir);
    if screen::CANCELLED.load(Relaxed) {
        rep.line("\nThe test was stopped early.");
    }
    let end = if rep.failed.is_empty() { format!("\nRESULT: all {} checks passed", rep.passed) } else { format!("\nRESULT: {} passed, {} failed ({})", rep.passed, rep.failed.len(), rep.failed.join("; ")) };
    rep.line(end);

    let name = "Hindsight-GPU-report.txt";
    let text = scrub(rep.text).replace('\n', "\r\n");
    let here = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
    let file: Option<PathBuf> = [here, std::env::temp_dir()].into_iter().map(|d| d.join(name)).find(|p| fs::write(p, &text).is_ok());
    match file {
        Some(f) => {
            println!("\nDone. Please send this file back:\n{}", f.display());
            if !args.iter().any(|a| a == "--quiet") {
                let _ = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", f.display())).spawn();
            }
        }
        None => println!("\nThe report could not be saved. Please copy the text above instead."),
    }
    wait("Press Enter to close.");
}
