//! Puts whole videos after each other in one file, with text, subtitles and music on top.
//! Each part is encoded on its own and then joined, so memory use doesn't grow with the length.
use crate::edit::{picture_fades, sound_fades, Overlay, Sound};
use crate::ring::Kind;
use crate::save::{thumbnail, tool, Clip, TrackInfo};
use crate::share::{encode_with, run, working};
use crate::video::auto_bitrate;
use anyhow::{bail, Context, Result};
use std::ffi::OsString;
use std::fmt::Write;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Id of the only sound track of a video that Hindsight didn't record.
pub const OUTSIDE: &str = "outside";

#[derive(Debug, Default, PartialEq, Clone)]
pub struct Probe {
    pub seconds: f64,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub sound: bool,
    pub hdr: bool,
    /// The preview and the editor can use the file as it is.
    pub ready: bool,
}

/// Reads what FFmpeg says about a file. The program that is made for this isn't included, to keep the installer small.
fn read_probe(s: &str, mp4: bool) -> Option<Probe> {
    let mut p = Probe::default();
    let d = s.split("Duration: ").nth(1)?.split(',').next()?;
    for part in d.split(':') {
        p.seconds = p.seconds * 60.0 + part.trim().parse::<f64>().ok()?;
    }
    // Cover pictures in the file are listed as video too.
    let line = s.lines().find(|l| l.contains("Stream #") && l.contains("Video: ") && !l.contains("attached pic"))?;
    let v = line.split("Video: ").nth(1)?;
    let (w, h) = v.split([' ', ',']).find_map(|w| {
        let (a, b) = w.split_once('x')?;
        Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?)).filter(|d| d.0 >= 16 && d.1 >= 16)
    })?;
    let number = |unit: &str| v.split(',').find_map(|x| x.trim().strip_suffix(unit)?.trim().parse::<f64>().ok());
    let fps = number(" fps").or_else(|| number(" tbr")).unwrap_or(30.0);
    p.fps = (fps.round() as u32).clamp(10, 60);
    p.hdr = v.contains("smpte2084") || v.contains("arib-std-b67");
    let turned = s.split("rotation of ").nth(1).and_then(|r| r.split(' ').next()?.parse::<f64>().ok()).map_or(0, |r| r.round() as i32);
    let sar = v.split("SAR ").nth(1).and_then(|r| {
        let (a, b) = r.split(' ').next()?.split_once(':')?;
        Some(a.parse::<f64>().ok()? / b.parse::<f64>().ok()?)
    });
    let sar = sar.filter(|r| r.is_finite() && *r > 0.1 && *r < 10.0).unwrap_or(1.0);
    let w = (w as f64 * sar).round() as u32;
    (p.width, p.height) = if turned % 180 != 0 { (h, w) } else { (w, h) };
    let audio = s.lines().find(|l| l.contains("Stream #") && l.contains("Audio: ")).and_then(|l| l.split("Audio: ").nth(1));
    p.sound = audio.is_some();
    let simple = v.starts_with("h264") && (v.contains(" yuv420p") || v.contains(" yuvj420p")) && audio.is_none_or(|a| a.starts_with("aac") || a.starts_with("mp3"));
    p.ready = mp4 && simple && !p.hdr && turned == 0 && sar == 1.0 && w % 2 == 0 && h % 2 == 0 && w.max(h) <= 4096 && fps <= 61.0;
    Some(p)
}

pub fn probe(file: &Path) -> Result<Probe> {
    let out = std::process::Command::new(tool("ffmpeg")).args(["-hide_banner", "-nostdin", "-i"]).arg(file).creation_flags(0x0800_0000).output().context("FFmpeg could not be started")?;
    let mp4 = file.extension().is_some_and(|e| ["mp4", "m4v", "mov"].iter().any(|x| e.eq_ignore_ascii_case(x)));
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let p = read_probe(&String::from_utf8_lossy(&out.stderr), mp4).with_context(|| format!("{name} can't be opened as a video"))?;
    if p.seconds < 0.1 {
        bail!("{name} has no length");
    }
    Ok(p)
}

/// Makes any video usable. Common ones are used where they are, others get a copy at `copy`.
pub fn import(file: &Path, copy: &Path, thumb: &Path, cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<Clip> {
    let p = probe(file)?;
    let (mut w, mut h, mut path) = (p.width, p.height, file.to_path_buf());
    if !p.ready {
        let k = (3840.0 / w.max(h) as f64).min(1.0);
        (w, h) = (((w as f64 * k) as u32).max(64) & !1, ((h as f64 * k) as u32).max(64) & !1);
        path = copy.to_path_buf();
        if !copy.exists() {
            let part = copy.with_extension("part.mp4");
            let tone = if p.hdr { "zscale=t=linear:npl=203,format=gbrpf32le,zscale=p=bt709,tonemap=mobius:param=0.7:desat=0:peak=4.9,zscale=t=bt709:m=bt709:r=tv," } else { "" };
            let before: Vec<OsString> = vec!["-i".into(), file.into(), "-map".into(), "0:v:0".into(), "-map".into(), "0:a:0?".into(), "-map_metadata".into(), "-1".into(), "-vf".into(), format!("{tone}fps={},scale={w}:{h}:flags=lanczos,setsar=1,format=yuv420p", p.fps).into()];
            let after = ["-c:a", "aac", "-ac", "2", "-ar", "48000", "-b:a", "256k", "-movflags", "+faststart"].map(OsString::from);
            let done = encode_with(&before, &after, auto_bitrate(w, h, p.fps) as u64 * 2, p.fps, &part, p.seconds, cancel, progress);
            if let Err(e) = done.and_then(|_| Ok(fs::rename(&part, copy)?)) {
                let _ = fs::remove_file(&part);
                return Err(e);
            }
        }
    }
    let thumb = (thumb.exists() || thumbnail(&path, p.seconds, thumb).is_ok()).then(|| thumb.to_path_buf());
    let tracks = if p.sound { vec![TrackInfo { stream: 0, id: OUTSIDE.into(), name: "Sound".into(), kind: Kind::App, cleaned: false, clean_percent: 100 }] } else { vec![] };
    let title = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    Ok(Clip { file: path, thumb, title, created: chrono::Local::now().to_rfc3339(), seconds: p.seconds, width: w, height: h, fps: p.fps, tracks, made_from: vec![] })
}

/// A subtitle picture and when it shows, in seconds of its part.
#[derive(Clone, Debug)]
pub struct Picture {
    pub png: PathBuf,
    pub start: f64,
    pub end: f64,
}

pub struct Part {
    pub file: PathBuf,
    pub sound: bool,
    pub seconds: f64,
    /// Times are in seconds of this part.
    pub overlays: Vec<Overlay>,
    /// In order and never at the same time. All the same size.
    pub subtitles: Vec<Picture>,
}

pub struct Plan {
    pub parts: Vec<Part>,
    /// Times are in seconds of the whole video.
    pub sounds: Vec<Sound>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Cut off the edges instead of adding black bars when a video has another shape.
    pub fill: bool,
    pub bps: u64,
    /// See-through picture the size of the subtitle pictures, and how far down they go.
    pub blank: Option<(PathBuf, u32)>,
}

/// Frames of each part. Counted from the start of the video, so rounding never adds up.
fn frames(parts: &[Part], fps: u32) -> Vec<u64> {
    let (mut at, mut done) = (0.0, 0u64);
    parts
        .iter()
        .map(|p| {
            at += p.seconds;
            let end = ((at * fps as f64).round() as u64).max(done + 1);
            let n = end - done;
            done = end;
            n
        })
        .collect()
}

/// A PNG with 8 bits each of red, green, blue and see-through.
fn with_alpha(png: &Path) -> bool {
    let mut b = [0u8; 26];
    fs::File::open(png).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut b)).is_ok() && b[..4] == *b"\x89PNG" && b[24..] == [8, 6]
}

/// A list of pictures that FFmpeg reads as one video, exact to the frame.
pub(crate) fn subtitle_list(pictures: &[Picture], blank: &Path, fps: u32, frames: u64) -> String {
    let mut s = String::from("ffconcat version 1.0\n");
    let mut add = |f: &Path, n: u64| {
        if n > 0 {
            let _ = writeln!(s, "file '{}'\noption framerate {fps}\nduration {:.6}", f.display().to_string().replace('\\', "/").replace('\'', "'\\''"), n as f64 / fps as f64);
        }
    };
    let frame = |t: f64| ((t.max(0.0) * fps as f64 - 1e-3).ceil() as u64).min(frames);
    let mut at = 0;
    for q in pictures {
        let (a, b) = (frame(q.start).max(at), frame(q.end));
        if b > a {
            add(blank, a - at);
            add(&q.png, b - a);
            at = b;
        }
    }
    // Not one frame more, or the picture underneath would go on for as long.
    add(blank, frames - at);
    s
}

/// Writes the list and returns how FFmpeg opens it.
pub(crate) fn subtitle_input(list: &Path, pictures: &[Picture], blank: &Path, fps: u32, frames: u64) -> Result<[OsString; 6]> {
    // FFmpeg starts over when pictures of another kind follow, which would move everything in time.
    if pictures.iter().map(|q| q.png.as_path()).chain([blank]).any(|f| !with_alpha(f)) {
        bail!("A subtitle couldn't be drawn");
    }
    fs::write(list, subtitle_list(pictures, blank, fps, frames))?;
    Ok(["-f".into(), "concat".into(), "-safe".into(), "0".into(), "-i".into(), list.into()])
}

/// The last picture stays until the video ends, so one that lasts until then is not gone after a frame.
/// Puts subtitles from `input` on picture `[p{on}]` and calls the result `[ps]`.
pub(crate) fn subtitle_filter(on: usize, input: usize, top: u32) -> String {
    format!("[{input}:v]scale=out_color_matrix=bt709:out_range=tv,format=yuva420p[qs];\n[p{on}][qs]overlay=0:{top}:format=yuv420:eof_action=repeat[ps];")
}

fn encode_part(work: &Path, i: usize, plan: &Plan, n: u64, cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<()> {
    let (p, w, h, fps) = (&plan.parts[i], plan.width, plan.height, plan.fps);
    let d = n as f64 / fps as f64;
    let mut inputs: Vec<OsString> = vec!["-i".into(), p.file.clone().into()];
    let fit = if plan.fill { format!("scale={w}:{h}:force_original_aspect_ratio=increase:flags=lanczos,crop={w}:{h}") } else { format!("scale={w}:{h}:force_original_aspect_ratio=decrease:flags=lanczos,pad={w}:{h}:-1:-1") };
    let mut g = format!("[0:v:0]setpts=PTS-STARTPTS,fps={fps},{fit},setsar=1,format=yuv420p,tpad=stop_mode=clone:stop_duration=1,trim=end_frame={n},setpts=PTS-STARTPTS[p0];\n");
    let mut last = 0;
    for (j, o) in p.overlays.iter().enumerate() {
        inputs.extend(["-i".into(), o.png.clone().into()]);
        write!(g, "[{}:v]scale=out_color_matrix=bt709:out_range=tv,format=yuva420p", j + 1)?;
        let first = (o.start.max(0.0) * fps as f64 - 1e-3).ceil();
        let len = o.end - first / fps as f64;
        let fades = picture_fades(o.fade_in, o.fade_out, len, ":alpha=1");
        if !fades.is_empty() {
            write!(g, ",loop=loop=-1:size=1,settb=1/{fps},setpts=N,trim=end_frame={}{fades},setpts=PTS+{first}", (len * fps as f64).ceil().min(n as f64 - first).max(1.0))?;
        }
        writeln!(g, "[q{j}];\n[p{j}][q{j}]overlay=0:0:format=yuv420:enable='gte(t,{:.4})*lt(t,{:.4})'[p{}];", o.start, o.end, j + 1)?;
        last = j + 1;
    }
    if let (Some((blank, top)), false) = (&plan.blank, p.subtitles.is_empty()) {
        inputs.extend(subtitle_input(&work.join(format!("s{i}.txt")), &p.subtitles, blank, fps, n)?);
        writeln!(g, "{}", subtitle_filter(last, last + 1, *top))?;
        writeln!(g, "[ps]trim=end_frame={n},format=yuv420p[v];")?;
    } else {
        writeln!(g, "[p{last}]trim=end_frame={n},format=yuv420p[v];")?;
    }
    // The first sound track is everything together.
    match p.sound {
        true => write!(g, "[0:a:0]aresample=48000,aformat=channel_layouts=stereo:sample_fmts=fltp,asetpts=PTS-STARTPTS,apad,atrim=end={d:.6},{}[a]", sound_fades(0.0, 0.0, d))?,
        false => write!(g, "anullsrc=r=48000:cl=stereo,atrim=end={d:.6}[a]")?,
    }
    let graph = work.join(format!("g{i}.txt"));
    fs::write(&graph, g)?;
    let mut before = inputs;
    before.extend(["-/filter_complex".into(), graph.into(), "-map".into(), "[a]".into(), "-c:a".into(), "pcm_s16le".into(), work.join(format!("{i}.wav")).into(), "-map".into(), "[v]".into()]);
    // The frames are evenly spaced already. Left to itself, FFmpeg may repeat the last one.
    let after = ["-an", "-fps_mode", "passthrough", "-map_metadata", "-1", "-video_track_timescale", "90000"].map(OsString::from);
    encode_with(&before, &after, plan.bps, fps, &work.join(format!("{i}.mp4")), d, cancel, progress)
}

/// Makes the finished video. `work` is an empty folder for temporary files.
pub fn join(work: &Path, plan: &Plan, out: &Path, cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<()> {
    if plan.parts.is_empty() {
        bail!("There are no videos to save");
    }
    let counts = frames(&plan.parts, plan.fps);
    let total: u64 = counts.iter().sum();
    // Parts can only be joined if one encoder made them all. If it gives up halfway, the one that took over does everything.
    for again in [false, true] {
        let (mut done, mut used) = (0, vec![]);
        for (i, n) in counts.iter().enumerate() {
            encode_part(work, i, plan, *n, cancel, &|v| progress((done as f64 + v * *n as f64) / total as f64 * 0.96)).with_context(|| format!("Video {}", i + 1))?;
            done += n;
            used.push(working());
        }
        if used.windows(2).all(|u| u[0] == u[1]) {
            break;
        }
        if again {
            bail!("The video encoder on this PC keeps failing");
        }
    }
    for ext in ["mp4", "wav"] {
        let list: String = counts.iter().enumerate().map(|(i, n)| format!("file '{i}.{ext}'\nduration {:.6}\n", *n as f64 / plan.fps as f64)).collect();
        fs::write(work.join(format!("{ext}.txt")), format!("ffconcat version 1.0\n{list}"))?;
    }
    let seconds = total as f64 / plan.fps as f64;
    let mut a: Vec<OsString> = vec![];
    for ext in ["mp4", "wav"] {
        a.extend(["-f".into(), "concat".into(), "-safe".into(), "0".into(), "-i".into(), work.join(format!("{ext}.txt")).into()]);
    }
    let sounds: Vec<&Sound> = plan.sounds.iter().filter(|s| s.volume > 0.001 && s.start < seconds && s.seconds > 0.01).collect();
    let mut g = String::from("[1:a:0]aformat=channel_layouts=stereo:sample_fmts=fltp[m];\n");
    for (j, s) in sounds.iter().enumerate() {
        a.extend(["-i".into(), s.file.clone().into()]);
        let start = s.start.max(0.0);
        let d = s.seconds.min(seconds - start);
        let from = s.offset.max(0.0);
        write!(g, "[{}:a:0]aresample=48000,aformat=channel_layouts=stereo:sample_fmts=fltp,atrim=start={from:.5}:end={:.5},asetpts=PTS-STARTPTS,volume={:.3},", j + 2, from + d, s.volume.clamp(0.0, 2.0))?;
        writeln!(g, "{},adelay={}S:all=1,asetpts=N/SR/TB,apad,atrim=end={seconds:.6}[y{j}];", sound_fades(s.fade_in, s.fade_out, d), (start * 48000.0).round() as u64)?;
    }
    write!(g, "[m]")?;
    (0..sounds.len()).try_for_each(|j| write!(g, "[y{j}]"))?;
    write!(g, "amix=inputs={}:normalize=0:duration=first,alimiter=limit=0.97:level=disabled:latency=1[a]", sounds.len() + 1)?;
    let graph = work.join("mix.txt");
    fs::write(&graph, g)?;
    a.extend(["-/filter_complex".into(), graph.into()]);
    a.extend(["-map", "0:v:0", "-map", "[a]", "-c:v", "copy", "-c:a", "aac", "-b:a", "320k", "-map_metadata", "-1", "-movflags", "+faststart"].map(OsString::from));
    a.push(out.into());
    run(&a, seconds, cancel, &|v| progress(0.96 + v * 0.04))?;
    if cancel.load(Relaxed) {
        bail!("Cancelled");
    }
    progress(1.0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const TEXT: &str = "Input #0, mov,mp4, from 'x.mp4':\n  Duration: 00:01:05.50, start: 0.000000, bitrate: 11 kb/s\n";
    #[test]
    fn probes() {
        let plain = format!("{TEXT}  Stream #0:0[0x1](und): Video: h264 (High) (avc1 / 0x31637661), yuv420p(tv, bt709, progressive), 1920x1080 [SAR 1:1 DAR 16:9], 11000 kb/s, 59.94 fps, 59.94 tbr, 90k tbn (default)\n  Stream #0:1: Audio: aac (LC), 48000 Hz\n");
        let p = read_probe(&plain, true).unwrap();
        assert_eq!((p.seconds, p.width, p.height, p.fps, p.sound, p.ready), (65.5, 1920, 1080, 60, true, true));
        assert!(!read_probe(&plain, false).unwrap().ready); // such as MKV
        // A phone held upright, in HDR.
        let phone = format!("{TEXT}  Stream #0:0: Video: hevc (Main 10) (hvc1 / 0x31637668), yuv420p10le(tv, bt2020nc/bt2020/arib-std-b67), 1920x1080, 29.97 fps, 30 tbr\n      Side data:\n        displaymatrix: rotation of -90.00 degrees\n");
        let p = read_probe(&phone, true).unwrap();
        assert_eq!((p.width, p.height, p.fps, p.sound, p.hdr, p.ready), (1080, 1920, 30, false, true, false));
        let cover = format!("{TEXT}  Stream #0:0: Video: mjpeg, yuvj420p, 500x500, 90k tbr (attached pic)\n  Stream #0:1: Audio: mp3\n");
        assert!(read_probe(&cover, true).is_none());
    }
    fn part(seconds: f64) -> Part {
        Part { file: "a.mp4".into(), sound: true, seconds, overlays: vec![], subtitles: vec![] }
    }
    #[test]
    fn frame_counts_do_not_drift() {
        let parts: Vec<Part> = (0..100).map(|_| part(1.01)).collect();
        let f = frames(&parts, 30);
        assert_eq!(f.iter().sum::<u64>(), 3030);
        assert!(f.iter().all(|n| (30..=31).contains(n)));
    }
    #[test]
    fn subtitle_lists_cover_the_whole_part() {
        let mut p = part(3.0);
        p.subtitles = vec![Picture { png: "C:\\it's\\1.png".into(), start: 1.0, end: 1.5 }, Picture { png: "2.png".into(), start: 1.5, end: 9.0 }];
        let s = subtitle_list(&p.subtitles, Path::new("b.png"), 30, 90);
        let sum: f64 = s.lines().filter_map(|l| l.strip_prefix("duration ")?.parse::<f64>().ok()).sum();
        assert!((sum - 3.0).abs() < 1e-3, "{s}");
        assert!(s.contains("C:/it'\\''s/1.png"));
    }
    /// Joins real videos of different shapes and checks that nothing is lost or out of step.
    #[test]
    #[ignore]
    fn real_join() {
        let dir = std::env::temp_dir().join(format!("hindsight-join-{}", std::process::id()));
        fs::create_dir_all(dir.join("w")).unwrap();
        let make = |args: &str| crate::save::ffmpeg(&args.replace("@/", &(dir.display().to_string().replace('\\', "/") + "/")).split(' ').map(OsString::from).collect::<Vec<_>>()).unwrap();
        // White flashes and beeps at the same moments: 1 s into the first video, 0.5 s into the last.
        make("-f lavfi -i color=black:s=640x360:r=30:d=2.03,drawbox=c=white:t=fill:enable='between(t,1,1.2)' -f lavfi -i sine=1000:d=2.03,volume='between(t,1,1.2)':eval=frame -c:v libopenh264 -b:v 2M -c:a aac @/a.mp4");
        make("-f lavfi -i color=blue:s=360x640:r=60:d=1.51 -c:v libopenh264 -b:v 2M @/b.mkv");
        make("-f lavfi -i color=black:s=1280x544:r=24:d=2,drawbox=c=white:t=fill:enable='between(t,0.5,0.7)' -f lavfi -i sine=1000:d=2,volume='between(t,0.5,0.7)':eval=frame -c:v libopenh264 -b:v 2M -c:a aac @/c.mp4");
        make("-f lavfi -i color=red:s=640x100:r=1:d=1,format=rgba -frames:v 1 @/red.png");
        make("-f lavfi -i color=black@0:s=640x100:r=1:d=1,format=rgba -frames:v 1 @/blank.png");
        let clip = |n: &str| import(&dir.join(n), &dir.join(format!("{n}.copy.mp4")), &dir.join(format!("{n}.jpg")), &false.into(), &|_| {}).unwrap();
        let clips = [clip("a.mp4"), clip("b.mkv"), clip("c.mp4")];
        assert_eq!((clips[1].width, clips[1].height, clips[1].tracks.len()), (360, 640, 0));
        assert!(clips[1].file.ends_with("b.mkv.copy.mp4") && clips[0].file.ends_with("a.mp4"));
        let parts = clips.iter().enumerate().map(|(i, c)| Part {
            file: c.file.clone(), sound: !c.tracks.is_empty(), seconds: c.seconds,
            overlays: if i == 2 { vec![Overlay { png: dir.join("blank.png"), start: 1.0, end: 9.0, fade_in: 0.3, fade_out: 0.0 }] } else { vec![] },
            subtitles: if i == 1 { vec![Picture { png: dir.join("red.png"), start: 0.5, end: 1.0 }] } else { vec![] },
        }).collect::<Vec<_>>();
        let total = clips.iter().map(|c| c.seconds).sum::<f64>();
        let last = clips[0].seconds + clips[1].seconds + 0.5;
        let plan = Plan { parts, sounds: vec![], width: 640, height: 360, fps: 60, fill: false, bps: 6_000_000, blank: Some((dir.join("blank.png"), 260)) };
        let out = dir.join("out.mp4");
        join(&dir.join("w"), &plan, &out, &false.into(), &|_| {}).unwrap();
        let p = probe(&out).unwrap();
        assert_eq!((p.width, p.height, p.fps, p.sound, p.ready), (640, 360, 60, true, true));
        // Every frame, made tiny.
        make("-i @/out.mp4 -vf scale=16:9:flags=area,format=rgb24 -fps_mode passthrough -f rawvideo @/f.raw");
        let f = fs::read(dir.join("f.raw")).unwrap();
        let f: Vec<&[u8]> = f.chunks_exact(16 * 9 * 3).collect();
        assert_eq!(f.len() as f64, (total * 60.0).round());
        let px = |i: usize, x: usize, y: usize| { let o = (y * 16 + x) * 3; (f[i][o] as i32, f[i][o + 1] as i32, f[i][o + 2] as i32) };
        let white: Vec<f64> = (1..f.len()).filter(|&i| px(i, 8, 4).1 > 128 && px(i - 1, 8, 4).1 <= 128).map(|i| i as f64 / 60.0).collect();
        let sound = crate::save::decode(&out, 0).unwrap();
        let loud: Vec<f64> = sound.chunks(480 * 2).map(|c| c.iter().fold(0f32, |m, s| m.max(s.abs())) > 0.03).collect::<Vec<_>>().windows(2).enumerate().filter(|(_, w)| !w[0] && w[1]).map(|(i, _)| (i + 1) as f64 / 100.0).collect();
        println!("flashes {white:?}, beeps {loud:?}, expected 1.0 and {last:.3}, {} frames", f.len());
        for l in [&white, &loud] {
            assert!(l.len() == 2 && (l[0] - 1.0).abs() < 0.03 && (l[1] - last).abs() < 0.05);
        }
        // The subtitle is there from its first to its last frame and nowhere else.
        let red: Vec<usize> = (0..f.len()).filter(|&i| px(i, 8, 7).0 > 150 && px(i, 8, 7).1 < 90).collect();
        let first = (clips[0].seconds * 60.0).round() as usize + 30;
        println!("subtitle on frames {:?} to {:?}, expected {first} to {}", red.first(), red.last(), first + 29);
        assert!(red.len() == 30 && red[0].abs_diff(first) <= 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
