use crate::ring::{render, Kind, SEC};
use crate::{mkv, Shared};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrackInfo {
    /// Audio stream number in the file. 0 is the combined track.
    pub stream: usize,
    pub id: String,
    pub name: String,
    pub kind: Kind,
    /// The combined track has this one with its noise removed. The track itself is always the original.
    #[serde(default)]
    pub cleaned: bool,
    #[serde(default = "full")]
    pub clean_percent: u32,
}
pub(crate) fn full() -> u32 {
    100
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Clip {
    pub file: PathBuf,
    pub thumb: Option<PathBuf>,
    pub title: String,
    pub created: String,
    pub seconds: f64,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub tracks: Vec<TrackInfo>,
    /// File names of the clips this one was edited from. Empty for a recording.
    #[serde(default)]
    pub made_from: Vec<String>,
}

pub fn tool(name: &str) -> PathBuf {
    let exe = format!("{name}.exe");
    if let Some(p) = std::env::var_os("HINDSIGHT_TOOLS").map(|d| PathBuf::from(d).join(&exe)).filter(|p| p.exists()) {
        return p;
    }
    let here = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
    for d in [here.clone(), here.join("tools"), PathBuf::from("tools")] {
        if d.join(&exe).exists() {
            return d.join(&exe);
        }
    }
    exe.into()
}

/// Runs FFmpeg hidden and at low priority so a save never disturbs a game.
pub fn ffmpeg(args: &[std::ffi::OsString]) -> Result<()> {
    const NO_WINDOW: u32 = 0x0800_0000;
    const BELOW_NORMAL: u32 = 0x0000_4000;
    let out = Command::new(tool("ffmpeg"))
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"])
        .args(args)
        .stdin(Stdio::null())
        .creation_flags(NO_WINDOW | BELOW_NORMAL)
        .output()
        .context("FFmpeg could not be started")?;
    if !out.status.success() {
        bail!("FFmpeg: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

/// One sound track as 48 kHz stereo.
pub fn decode(file: &Path, stream: usize) -> Result<Vec<f32>> {
    const NO_WINDOW: u32 = 0x0800_0000;
    let out = Command::new(tool("ffmpeg"))
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(file)
        .args(["-map", &format!("0:a:{stream}"), "-ac", "2", "-ar", "48000", "-f", "f32le", "-"])
        .stdin(Stdio::null())
        .creation_flags(NO_WINDOW)
        .output()
        .context("FFmpeg could not be started")?;
    if !out.status.success() {
        bail!("FFmpeg: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

pub(crate) fn wav(path: &Path, pcm: &[f32]) -> Result<()> {
    let bytes = pcm.len() as u32 * 2;
    let mut w = BufWriter::new(File::create(path)?);
    w.write_all(b"RIFF")?;
    w.write_all(&(36 + bytes).to_le_bytes())?;
    w.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x02\0")?;
    w.write_all(&48_000u32.to_le_bytes())?;
    w.write_all(&192_000u32.to_le_bytes())?;
    w.write_all(b"\x04\0\x10\0data")?;
    w.write_all(&bytes.to_le_bytes())?;
    for s in pcm {
        w.write_all(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())?;
    }
    w.flush()?;
    Ok(())
}

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Clip info and thumbnails live next to the clips, so the folder can be moved as one piece.
pub fn meta_dir(clips: &Path) -> PathBuf {
    clips.join(".hindsight")
}

pub fn save(sh: &Shared) -> Result<Clip> {
    let cfg = sh.config.lock().clone();
    let len = cfg.buffer_secs as i64 * SEC;

    // Copy out under the locks, then do the slow work without holding up recording.
    let (video, header, fps, dims) = {
        let v = sh.video.lock();
        let s = v.start_for(len).context("Nothing recorded yet. Give it a few seconds.")?;
        let p: Vec<(i64, bool, Vec<u8>)> = v.packets.iter().skip(s).map(|p| (p.time, p.key, p.data.clone())).collect();
        (p, v.header.clone(), v.fps, v.size)
    };
    let t0 = video[0].0;
    let span = video.last().unwrap().0 - t0 + SEC / fps as i64;
    if span < SEC / 2 {
        bail!("Nothing recorded yet. Give it a few seconds.");
    }
    let tracks: Vec<_> = {
        let a = sh.audio.lock();
        a.tracks
            .iter()
            .map(|(k, t)| {
                let c: Vec<_> = t.chunks.iter().filter(|c| c.time > t0 - SEC && c.time < t0 + span).map(|c| (c.time, c.source, c.data.clone())).collect();
                (k.clone(), t.name.clone(), t.kind, c)
            })
            .collect()
    };

    let stamp = chrono::Local::now();
    let mut rendered: Vec<_> = tracks
        .into_iter()
        .filter(|t| !t.3.is_empty())
        .map(|(k, n, kind, c)| (k, n, kind, render(&c, t0, span)))
        .filter(|t| t.3.iter().any(|s| s.abs() > 0.0005)) // about -66 dB: inaudible
        .collect();
    rendered.sort_by(|a, b| (a.2, &a.1).cmp(&(b.2, &b.1)));
    let title = rendered.iter().find(|t| t.2 == Kind::Game).map(|t| t.1.clone()).or_else(|| sh.current_label()).unwrap_or_else(|| "Screen".into());

    fs::create_dir_all(&cfg.clips_dir).with_context(|| format!("Cannot use the folder {}", cfg.clips_dir.display()))?;
    let meta = meta_dir(&cfg.clips_dir);
    fs::create_dir_all(&meta)?;
    let tmp = Temp(meta.join(format!("tmp-{}", stamp.timestamp_millis())));
    fs::create_dir_all(&tmp.0)?;

    let refs: Vec<_> = video.iter().map(|(t, k, d)| (t - t0, *k, d.as_slice())).collect();
    let mut f = BufWriter::with_capacity(1 << 20, File::create(tmp.0.join("v.mkv"))?);
    mkv::write(&mut f, dims, fps, &header, &refs)?;
    f.flush()?;
    drop(f);

    let mut args: Vec<std::ffi::OsString> = vec!["-i".into(), tmp.0.join("v.mkv").into()];
    let mut infos = vec![];
    if !rendered.is_empty() {
        let mut mix = vec![0f32; rendered[0].3.len()];
        // Only the combined sound is cleaned. The microphone's own track stays as it was, so this can be undone.
        let cleaned = rendered.iter().find(|t| cfg.clean_mic && t.2 == Kind::Mic).and_then(|t| {
            crate::denoise::clean(&t.3, cfg.clean_percent, &false.into()).inspect_err(|e| sh.log(&format!("microphone not cleaned: {e:#}"))).ok()
        });
        for t in &rendered {
            let pcm = cleaned.as_ref().filter(|_| t.2 == Kind::Mic).unwrap_or(&t.3);
            mix.iter_mut().zip(pcm).for_each(|(m, s)| *m += s);
        }
        // Lower the whole mix rather than distort when several loud programs overlap.
        let peak = mix.iter().fold(0f32, |m, s| m.max(s.abs()));
        if peak > 1.0 {
            mix.iter_mut().for_each(|s| *s /= peak);
        }
        wav(&tmp.0.join("a0.wav"), &mix)?;
        for (i, t) in rendered.iter().enumerate() {
            wav(&tmp.0.join(format!("a{}.wav", i + 1)), &t.3)?;
            infos.push(TrackInfo { stream: i + 1, id: t.0.clone(), name: t.1.clone(), kind: t.2, cleaned: t.2 == Kind::Mic && cleaned.is_some(), clean_percent: cfg.clean_percent });
        }
        for i in 0..=rendered.len() {
            args.extend(["-i".into(), tmp.0.join(format!("a{i}.wav")).into()]);
        }
        args.extend(["-map", "0:v"].map(Into::into));
        for i in 0..=rendered.len() {
            let n = if i == 0 { "All audio" } else { &rendered[i - 1].1 };
            args.extend(["-map".into(), format!("{}:a", i + 1).into(), format!("-metadata:s:a:{i}").into(), format!("title={n}").into(), format!("-metadata:s:a:{i}").into(), format!("handler_name={n}").into()]);
            args.extend([format!("-disposition:a:{i}").into(), if i == 0 { "default" } else { "0" }.into()]);
        }
        args.extend(["-c:a", "aac", "-b:a", "192k"].map(Into::into));
    }
    args.extend(["-c:v", "copy", "-video_track_timescale", "90000", "-movflags", "+faststart"].map(Into::into));
    let part = tmp.0.join("out.mp4");
    args.push(part.clone().into());
    ffmpeg(&args)?;

    finish(&cfg.clips_dir, &part, &title, span as f64 / SEC as f64, dims, fps, infos)
}

/// Moves a finished video into the clips folder and adds its thumbnail and details.
pub fn finish(dir: &Path, part: &Path, title: &str, seconds: f64, dims: (u32, u32), fps: u32, tracks: Vec<TrackInfo>) -> Result<Clip> {
    finish_from(dir, part, title, seconds, dims, fps, tracks, vec![])
}

#[allow(clippy::too_many_arguments)]
pub fn finish_from(dir: &Path, part: &Path, title: &str, seconds: f64, dims: (u32, u32), fps: u32, tracks: Vec<TrackInfo>, made_from: Vec<String>) -> Result<Clip> {
    let meta = meta_dir(dir);
    fs::create_dir_all(&meta)?;
    let stamp = chrono::Local::now();
    let safe = safe_name(title);
    let stem = format!("{safe} {}", stamp.format("%Y-%m-%d %H-%M-%S"));
    // Never overwrite an existing clip.
    let name = (1..).map(|n| if n == 1 { stem.clone() } else { format!("{stem} ({n})") }).find(|n| !dir.join(format!("{n}.mp4")).exists()).unwrap_or(stem);
    let file = dir.join(format!("{name}.mp4"));
    fs::rename(part, &file)?;
    let thumb = meta.join(format!("{name}.jpg"));
    let thumb = thumbnail(&file, seconds, &thumb).is_ok().then_some(thumb);
    let clip = Clip { file, thumb, title: title.into(), created: stamp.to_rfc3339(), seconds, width: dims.0, height: dims.1, fps, tracks, made_from };
    fs::write(meta.join(format!("{name}.json")), serde_json::to_vec_pretty(&clip)?)?;
    Ok(clip)
}

/// A title turned into something Windows accepts as a file name.
pub fn safe_name(title: &str) -> String {
    let safe: String = title.chars().filter(|c| !r#"<>:"/\|?*"#.contains(*c) && !c.is_control()).take(80).collect();
    match safe.trim().trim_end_matches('.') {
        "" => "Clip".into(),
        s => s.into(),
    }
}

pub fn thumbnail(file: &Path, seconds: f64, out: &Path) -> Result<()> {
    let at = format!("{:.2}", seconds / 2.0);
    // Fit inside a square, so vertical clips get a sensible size too.
    let scale = "scale=640:640:force_original_aspect_ratio=decrease:force_divisible_by=2";
    let args: Vec<std::ffi::OsString> = vec!["-ss".into(), at.into(), "-i".into(), file.into(), "-frames:v".into(), "1".into(), "-vf".into(), scale.into(), "-q:v".into(), "4".into(), out.into()];
    ffmpeg(&args)
}
