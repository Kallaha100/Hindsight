//! Makes a copy of a clip that fits a chat app's upload limit.
use crate::save::{meta_dir, tool, Clip};
use anyhow::{bail, Context, Result};
use parking_lot::Mutex;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, SystemTime};

#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Plan {
    pub video_bps: u64,
    pub audio_bps: u64,
    pub height: u32,
    pub fps: u32,
}

/// Fewer, cleaner pixels look better than many smeared ones, so size follows the bits available.
pub fn plan(seconds: f64, width: u32, height: u32, fps: u32, limit: u64) -> Plan {
    let total = (limit as f64 * 8.0 * 0.96 / seconds.max(0.5)) as u64;
    let audio_bps = if total > 1_500_000 { 128_000 } else if total > 700_000 { 96_000 } else { 64_000 };
    let video_bps = total.saturating_sub(audio_bps).clamp(100_000, 40_000_000);
    let shape = width as f64 / height.max(1) as f64;
    let fps = if fps > 30 && video_bps < 5_000_000 { 30 } else { fps };
    let fits = |h: u32| video_bps as f64 / (h as f64 * h as f64 * shape * fps as f64) >= 0.045;
    let height = [2160, 1440, 1080, 900, 720, 540, 480].into_iter().filter(|&h| h <= height).find(|&h| fits(h)).unwrap_or(if shape < 1.0 { 640 } else { 360 }.min(height));
    Plan { video_bps, audio_bps, height: height & !1, fps }
}

const ENCODERS: &[(&str, &[&str])] = &[
    ("h264_nvenc", &["-preset", "p7", "-tune", "hq", "-rc", "vbr", "-multipass", "fullres", "-spatial-aq", "1", "-temporal-aq", "1", "-rc-lookahead", "32", "-bf", "3"]),
    ("h264_amf", &["-usage", "transcoding", "-quality", "quality", "-rc", "vbr_peak"]),
    ("h264_qsv", &["-preset", "veryslow", "-look_ahead", "1"]),
    ("h264_mf", &["-hw_encoding", "1"]),
    ("libopenh264", &[]),
];
static WORKING: Mutex<Option<usize>> = Mutex::new(None);

pub(crate) fn run(args: &[std::ffi::OsString], seconds: f64, cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<()> {
    const NO_WINDOW: u32 = 0x0800_0000;
    const BELOW_NORMAL: u32 = 0x0000_4000;
    let mut child = Command::new(tool("ffmpeg"))
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-progress", "pipe:1", "-stats_period", "0.1"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(NO_WINDOW | BELOW_NORMAL)
        .spawn()
        .context("FFmpeg could not be started")?;
    // Read errors separately, or a chatty failure could fill the pipe and hang both sides.
    let mut err = child.stderr.take().context("no pipe")?;
    let errors = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });
    for line in BufReader::new(child.stdout.take().context("no pipe")?).lines().map_while(Result::ok) {
        if cancel.load(Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Cancelled");
        }
        if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.parse::<f64>().ok()) {
            progress((us / 1e6 / seconds).clamp(0.0, 1.0));
        }
    }
    let ok = child.wait()?.success();
    let e = errors.join().unwrap_or_default();
    if !ok {
        bail!("{}", e.trim().lines().last().unwrap_or("FFmpeg failed"));
    }
    Ok(())
}

fn encode(src: &Path, clip: &Clip, p: Plan, out: &Path, cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<()> {
    let strs = |s: &[&str]| s.iter().map(Into::into).collect::<Vec<std::ffi::OsString>>();
    let mut before = strs(&["-hwaccel", "auto", "-i"]);
    before.push(src.into());
    // Only the combined track: chat apps play just the first one.
    before.extend(strs(&["-map", "0:v:0", "-map", "0:a:0?", "-map_metadata", "-1"]));
    before.extend(strs(&["-vf", &format!("fps={},scale=-2:{}:flags=lanczos,format=yuv420p", p.fps, p.height)]));
    let after = strs(&["-c:a", "aac", "-b:a", &p.audio_bps.to_string(), "-movflags", "+faststart"]);
    encode_with(&before, &after, p.video_bps, p.fps, out, clip.seconds, cancel, progress)
}

/// Encodes H.264 with the best encoder that works on this PC.
#[allow(clippy::too_many_arguments)]
pub fn encode_with(before: &[std::ffi::OsString], after: &[std::ffi::OsString], bps: u64, fps: u32, out: &Path, seconds: f64, cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<()> {
    let known = *WORKING.lock();
    let order: Vec<usize> = known.into_iter().chain((0..ENCODERS.len()).filter(|i| Some(*i) != known)).collect();
    let mut last = None;
    for i in order {
        match attempt(i, before, after, bps, fps, out, seconds, cancel, progress) {
            Ok(()) => {
                *WORKING.lock() = Some(i);
                return Ok(());
            }
            Err(e) if cancel.load(Relaxed) => return Err(e),
            Err(e) => last = Some(e.context(ENCODERS[i].0)),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("No video encoder works on this PC")))
}

#[allow(clippy::too_many_arguments)]
fn attempt(i: usize, before: &[std::ffi::OsString], after: &[std::ffi::OsString], bps: u64, fps: u32, out: &Path, seconds: f64, cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<()> {
    let (name, extra) = ENCODERS[i];
    let mut a = before.to_vec();
    let mut add = |s: &[&str]| a.extend(s.iter().map(Into::into));
    add(&["-c:v", name]);
    add(extra);
    add(&["-b:v", &bps.to_string(), "-maxrate", &(bps * 2).to_string(), "-bufsize", &(bps * 4).to_string(), "-g", &(fps * 4).to_string()]);
    add(&["-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709"]);
    a.extend_from_slice(after);
    a.push(out.into());
    run(&a, seconds, cancel, progress)
}

/// Tries every encoder on its own, with the settings used for sharing.
pub fn try_all(src: &Path, seconds: f64, fps: u32, out: &Path, mut each: impl FnMut(&str, Result<()>)) {
    let before: Vec<std::ffi::OsString> = vec!["-i".into(), src.into(), "-map".into(), "0:v:0".into(), "-vf".into(), "format=yuv420p".into()];
    for (i, e) in ENCODERS.iter().enumerate() {
        let _ = fs::remove_file(out);
        each(e.0, attempt(i, &before, &[], 4_000_000, fps, out, seconds, &false.into(), &|_| {}));
    }
}

/// The encoder that sharing and editing settled on.
pub fn working() -> Option<&'static str> {
    WORKING.lock().map(|i| ENCODERS[i].0)
}

pub fn dir(clips: &Path) -> PathBuf {
    meta_dir(clips).join("shared")
}

/// Shared copies are temporary. Anything older than a day goes, and so do work folders left by a crash.
pub fn clean(clips: &Path) {
    // Details of deleted clips are kept a while, so one restored from the Recycle Bin is back in the list.
    for e in fs::read_dir(meta_dir(clips)).into_iter().flatten().flatten() {
        let p = e.path();
        let mine = p.extension().is_some_and(|x| x == "json" || x == "jpg" || x == "edit");
        if mine && p.file_name().is_some_and(|n| !clips.join(n).with_extension("mp4").exists()) && e.metadata().and_then(|m| m.modified()).is_ok_and(|t| SystemTime::now().duration_since(t).unwrap_or_default() > Duration::from_secs(60 * 86_400)) {
            let _ = fs::remove_file(p);
        }
    }
    // Edits that were being shared when the program stopped.
    for e in fs::read_dir(dir(clips).join("edits")).into_iter().flatten().flatten() {
        if e.metadata().and_then(|m| m.modified()).is_ok_and(|t| SystemTime::now().duration_since(t).unwrap_or_default() > Duration::from_secs(86_400)) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
    for e in fs::read_dir(meta_dir(clips)).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| SystemTime::now().duration_since(t).unwrap_or_default() > Duration::from_secs(86_400));
        if old && e.file_name().to_string_lossy().starts_with("tmp-") && e.path().is_dir() {
            let _ = fs::remove_dir_all(e.path());
        }
    }
    let folders = fs::read_dir(dir(clips)).into_iter().flatten().flatten().filter(|e| e.path().is_dir()).map(|e| e.path());
    for e in folders.chain([dir(clips)]).filter_map(|d| fs::read_dir(d).ok()).flatten().flatten().filter(|e| e.path().is_file()) {
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| SystemTime::now().duration_since(t).unwrap_or_default() > Duration::from_secs(86_400));
        if old {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// Returns a file no larger than `limit`. The original is never changed.
pub fn make(clips: &Path, clip: &Clip, limit: u64, cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<PathBuf> {
    clean(clips);
    // One folder per limit, so a copy made for another limit is never handed out.
    let d = dir(clips).join(format!("{} MB", limit / 1_000_000));
    fs::create_dir_all(&d)?;
    let name = clip.file.file_name().context("Not a clip")?;
    let out = d.join(name);
    let size = |p: &Path| fs::metadata(p).map(|m| m.len());
    let made = |p: &Path| fs::metadata(p).and_then(|m| m.modified());
    if size(&out).is_ok_and(|s| s > 0 && s <= limit) && made(&out)? >= made(&clip.file)? {
        progress(1.0);
        return Ok(out);
    }
    let part = d.join(format!("{}.part.mp4", std::process::id()));
    let result = (|| {
        // Small clips only need the extra sound tracks removed, with no quality loss.
        if size(&clip.file)? < limit * 5 / 4 {
            let a: Vec<std::ffi::OsString> = vec!["-i".into(), clip.file.clone().into()];
            let rest = ["-map", "0:v:0", "-map", "0:a:0?", "-map_metadata", "-1", "-c", "copy", "-movflags", "+faststart"].map(Into::into);
            let a: Vec<_> = a.into_iter().chain(rest).chain([part.clone().into()]).collect();
            if run(&a, clip.seconds, cancel, &|_| {}).is_ok() && size(&part)? <= limit {
                return Ok(());
            }
        }
        let mut target = limit;
        for _ in 0..5 {
            if cancel.load(Relaxed) {
                bail!("Cancelled");
            }
            encode(&clip.file, clip, plan(clip.seconds, clip.width, clip.height, clip.fps, target), &part, cancel, progress)?;
            let got = size(&part)?;
            if got <= limit {
                return Ok(());
            }
            // Encoders only aim for a size. Aim lower by however much this one missed.
            target = (target as f64 * limit as f64 / got as f64 * 0.97) as u64;
        }
        bail!("This clip is too long to fit in {} MB", limit / 1_000_000)
    })();
    let done = result.and_then(|_| {
        let _ = fs::remove_file(&out);
        fs::rename(&part, &out).context("The previous copy is still in use. Try again in a moment.")
    });
    if done.is_err() {
        let _ = fs::remove_file(&part);
    }
    done.map(|_| out)
}

#[cfg(test)]
mod tests {
    use super::*;
    const LIMIT: u64 = 9_000_000;
    #[test]
    fn plans() {
        let short = plan(5.0, 2560, 1440, 30, LIMIT);
        assert_eq!((short.height, short.fps), (1440, 30));
        let half = plan(30.0, 2560, 1440, 60, LIMIT);
        assert_eq!((half.height, half.fps), (900, 30));
        let long = plan(120.0, 2560, 1440, 30, LIMIT);
        assert!(long.height <= 540 && long.audio_bps == 64_000);
        // Never upscales, and always fits on paper.
        assert_eq!(plan(5.0, 640, 360, 30, LIMIT).height, 360);
        for s in [1.0, 15.0, 30.0, 60.0, 121.0] {
            let p = plan(s, 2560, 1440, 60, LIMIT);
            assert!((p.video_bps + p.audio_bps) as f64 * s / 8.0 < LIMIT as f64);
        }
    }
}
