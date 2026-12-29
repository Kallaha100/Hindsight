//! Turns an edit into a new clip. The clips it is made from are never changed.
use crate::compile::{subtitle_filter, subtitle_input, Picture};
use crate::ring::Kind;
use crate::save::{finish_from, meta_dir, Clip, TrackInfo};
use crate::share::encode_with;
use crate::video::auto_bitrate;
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

#[derive(Deserialize, Clone, Debug)]
pub struct Segment {
    pub file: PathBuf,
    pub start: f64,
    pub end: f64,
    /// Seconds to fade picture and sound from and to nothing.
    #[serde(default)]
    pub fade_in: f64,
    #[serde(default)]
    pub fade_out: f64,
    /// Sound tracks that were cut or changed in volume, by track id. The others play as they are.
    #[serde(default)]
    pub audio: BTreeMap<String, Vec<Piece>>,
}

/// A stretch of one sound track that is heard, in seconds of its clip. Between pieces it is silent.
#[derive(Deserialize, Clone, Debug)]
pub struct Piece {
    pub a: f64,
    pub b: f64,
    pub gain: f64,
    pub fade_in: f64,
    pub fade_out: f64,
    /// Time and volume, joined by straight lines. Without any, `gain` counts.
    pub points: Vec<(f64, f64)>,
}

impl Piece {
    fn at(&self, t: f64) -> f64 {
        let q = &self.points;
        let level = match q.iter().position(|x| x.0 > t) {
            _ if q.is_empty() => self.gain,
            None => q[q.len() - 1].1,
            Some(0) => q[0].1,
            Some(k) => q[k - 1].1 + (q[k].1 - q[k - 1].1) * (t - q[k - 1].0) / (q[k].0 - q[k - 1].0).max(1e-6),
        };
        let len = self.b - self.a;
        let (i, o) = fit(self.fade_in, self.fade_out, len);
        let up = if i < NONE { 1.0 } else { (t - self.a) / i };
        let down = if o < NONE { 1.0 } else { (len - (t - self.a)) / o };
        level.clamp(0.0, 2.0) * up.min(down).clamp(0.0, 1.0)
    }
}

/// Volume over time as straight lines from `from` to `to`. Must match `curve` in sound.js.
fn curve(pieces: &[Piece], from: f64, to: f64) -> Vec<(f64, f64)> {
    let mut blocks: Vec<(Option<&Piece>, f64, f64)> = vec![];
    let mut at = from;
    for p in pieces {
        let (a, b) = (p.a.max(from), p.b.min(to));
        if b - a < 1e-4 {
            continue;
        }
        if a - at > 1e-4 {
            blocks.push((None, at, a));
        }
        blocks.push((Some(p), a, b));
        at = b;
    }
    if to - at > 1e-4 {
        blocks.push((None, at, to));
    }
    let mut out: Vec<(f64, f64)> = vec![];
    for (p, a, b) in blocks {
        let f = |t: f64| p.map_or(0.0, |p| p.at(t));
        let mut ts = vec![a, b];
        if let Some(p) = p {
            let (i, o) = fit(p.fade_in, p.fade_out, p.b - p.a);
            ts.extend([p.a + i, p.b - o]);
            ts.extend(p.points.iter().map(|x| x.0));
            ts.retain(|t| *t >= a && *t <= b);
            ts.sort_by(f64::total_cmp);
            // A fade across a sloping line is bent, so follow it in small steps.
            if !p.points.is_empty() && i + o > 0.0 {
                let fine = ts.windows(2).flat_map(|w| (1..=8).map(move |n| w[0] + (w[1] - w[0]) * n as f64 / 8.0));
                ts = std::iter::once(a).chain(fine).collect();
            }
        }
        // Jumps take 5 ms, so they don't click.
        if out.last().is_some_and(|l| (l.1 - f(a)).abs() > 1e-4) {
            let t = (a + 0.005).min((a + b) / 2.0);
            ts.retain(|x| *x > t);
            ts.insert(0, t);
        }
        for t in ts {
            if out.last().is_none_or(|l| t > l.0 + 1e-6) {
                out.push((t, f(t)));
            }
        }
    }
    out
}

/// The same as a filter with a comma behind, for sound that begins at `start` in its clip.
fn volume_line(pieces: Option<&Vec<Piece>>, start: f64, d: f64) -> Result<String> {
    let Some(pieces) = pieces else { return Ok(String::new()) };
    if pieces.len() > 1000 || pieces.iter().any(|p| p.points.len() > 1000 || ![p.a, p.b, p.gain].iter().chain(p.points.iter().flat_map(|x| [&x.0, &x.1])).all(|v| v.is_finite())) {
        bail!("Invalid sound");
    }
    let c = curve(pieces, start, start + d);
    if c.iter().all(|x| (x.1 - 1.0).abs() < 1e-4) {
        return Ok(String::new());
    }
    // Halving the list each time keeps this quick, however many points there are.
    fn tree(c: &[(f64, f64)], start: f64) -> String {
        match c {
            [] => "0".into(),
            [a] => format!("{:.5}", a.1),
            [a, b] if (a.1 - b.1).abs() < 1e-6 => format!("{:.5}", a.1),
            [a, b] => format!("({:.5}+(t-{:.6})*{:.6})", a.1, a.0 - start, (b.1 - a.1) / (b.0 - a.0)),
            _ => {
                let m = c.len() / 2;
                format!("if(lt(t,{:.6}),{},{})", c[m].0 - start, tree(&c[..=m], start), tree(&c[m..], start))
            }
        }
    }
    let v = tree(&c, start);
    Ok(format!("aeval='val(0)*{v}|val(1)*{v}':c=same,"))
}

/// A picture the size of the finished video, shown from `start` to `end`.
#[derive(Deserialize, Clone, Debug)]
pub struct Overlay {
    pub png: PathBuf,
    pub start: f64,
    pub end: f64,
    #[serde(default)]
    pub fade_in: f64,
    #[serde(default)]
    pub fade_out: f64,
}

/// Moves in on a point of the picture, then back out.
#[derive(Deserialize, Clone, Debug)]
pub struct Zoom {
    pub start: f64,
    pub end: f64,
    /// Middle of the zoomed area, 0 to 1 across the full picture.
    pub x: f64,
    pub y: f64,
    pub scale: f64,
    /// Seconds to move in and out.
    pub ease_in: f64,
    pub ease_out: f64,
    #[serde(default)]
    pub curve: Curve,
}

#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Curve {
    /// Starts and stops gently.
    #[default]
    Smooth,
    /// The same speed all the way.
    Steady,
    /// Starts fast, stops gently.
    Snappy,
}

/// A sound file laid over the clip.
#[derive(Deserialize, Clone, Debug)]
pub struct Sound {
    pub file: PathBuf,
    /// Where it begins in the finished clip.
    pub start: f64,
    /// Where in the sound file to begin.
    pub offset: f64,
    pub seconds: f64,
    pub volume: f64,
    #[serde(default)]
    pub fade_in: f64,
    #[serde(default)]
    pub fade_out: f64,
}

/// Pictures of subtitles, in order and never at the same time. All are as wide as the video and equally tall.
#[derive(Clone, Debug)]
pub struct Subtitles {
    pub pictures: Vec<Picture>,
    /// Shown in between, see-through and the same size.
    pub blank: PathBuf,
    /// How far down they go.
    pub top: u32,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct Edit {
    pub title: String,
    pub segments: Vec<Segment>,
    /// Track id to volume. Missing means unchanged, 0 removes the track.
    #[serde(default)]
    pub volumes: BTreeMap<String, f64>,
    /// Where to crop: 0 is the left edge, 1 the right. None keeps the full picture.
    #[serde(default)]
    pub crop_x: Option<f64>,
    /// Shape of the crop as width and height, such as 16 and 9.
    #[serde(default = "tall")]
    pub crop_shape: (u32, u32),
    #[serde(default)]
    pub overlays: Vec<Overlay>,
    #[serde(default)]
    pub zooms: Vec<Zoom>,
    #[serde(default)]
    pub sounds: Vec<Sound>,
    /// Remove background noise from the microphone.
    #[serde(default)]
    pub clean_mic: bool,
    /// How much of the noise to take away, 0 to 100.
    #[serde(default = "crate::save::full")]
    pub clean_percent: u32,
    #[serde(skip)]
    pub subtitles: Option<Subtitles>,
}

fn tall() -> (u32, u32) {
    (9, 16)
}

pub const MAX_PARTS: usize = 80;

/// Fade lengths that fit in `len` together. Must match `fit` in player.js.
fn fit(a: f64, b: f64, len: f64) -> (f64, f64) {
    let ok = |v: f64| if v.is_finite() { v.clamp(0.0, 10.0) } else { 0.0 };
    let (a, b) = (ok(a), ok(b));
    let k = if a + b > len { len.max(0.0) / (a + b) } else { 1.0 };
    (a * k, b * k)
}
/// Fades shorter than this count as none.
const NONE: f64 = 0.01;

/// Sound fades. Never less than 4 ms, which stops clicks where sound is cut mid-wave.
pub(crate) fn sound_fades(a: f64, b: f64, len: f64) -> String {
    let (a, b) = fit(a, b, len);
    let (a, b) = (a.max(0.004), b.max(0.004));
    format!("afade=t=in:d={a:.5},afade=t=out:st={:.5}:d={b:.5}", (len - b).max(0.0))
}

/// Picture fades, each with a comma in front. `extra` goes to the filter as is.
pub(crate) fn picture_fades(a: f64, b: f64, len: f64, extra: &str) -> String {
    let (a, b) = fit(a, b, len);
    let mut s = String::new();
    if a >= NONE {
        let _ = write!(s, ",fade=t=in:st=0:d={a:.5}{extra}");
    }
    if b >= NONE {
        let _ = write!(s, ",fade=t=out:st={:.5}:d={b:.5}{extra}", len - b);
    }
    s
}

/// The video with its zooms, as a chain from [vc] to [vz]. Must match `zoomAt` in player.js.
fn zoom_filter(zooms: &[Zoom], w: u32, h: u32, fps: u32, total: u64) -> String {
    let frame = |t: f64| ((t.max(0.0) * fps as f64 - 1e-6).ceil() as u64).min(total);
    let mut sorted: Vec<&Zoom> = zooms.iter().filter(|z| z.start.is_finite() && z.end.is_finite() && z.scale > 1.0).collect();
    sorted.sort_by(|a, b| a.start.total_cmp(&b.start));
    // Zooming is slow to compute, so only the zoomed stretches go through it.
    let mut pieces: Vec<(u64, u64, Option<&Zoom>)> = vec![];
    let mut at = 0;
    for z in sorted {
        let (a, b) = (frame(z.start).max(at), frame(z.end));
        if b <= a {
            continue;
        }
        if a > at {
            pieces.push((at, a, None));
        }
        pieces.push((a, b, Some(z)));
        at = b;
    }
    if at < total || pieces.is_empty() {
        pieces.push((at, total, None));
    }
    let n = pieces.len();
    let mut g = format!("[vc]split={n}");
    (0..n).for_each(|i| g += &format!("[z{i}]"));
    g += ";\n";
    for (i, (a, b, z)) in pieces.iter().enumerate() {
        g += &format!("[z{i}]trim=start_frame={a}:end_frame={b},setpts=PTS-STARTPTS");
        if let Some(z) = z {
            let t = format!("(on+{a})/{fps}");
            let (i, o) = fit(z.ease_in, z.ease_out, z.end - z.start);
            // How far in we are, from either end.
            let up = if i < NONE { "1".into() } else { format!("({t}-{:.4})/{i:.4}", z.start) };
            let down = if o < NONE { "1".into() } else { format!("({:.4}-{t})/{o:.4}", z.end) };
            let k = format!("clip(min({up},{down}),0,1)");
            let eased = match z.curve {
                Curve::Smooth => format!("{k}*{k}*(3-2*{k})"),
                Curve::Steady => k,
                Curve::Snappy => format!("(1-pow(1-{k},3))"),
            };
            let s = z.scale.min(5.0);
            // Zoom around the one point that ends up in the right place, so both directions move together.
            let fixed = |c: f64| ((c - 0.5 / s) / (1.0 - 1.0 / s)).clamp(0.0, 1.0);
            // The filter only moves in whole pixels. Doubling the picture first makes those steps too small to see.
            g += &format!(
                ",scale=iw*2:ih*2:flags=bicubic,format=yuv444p,zoompan=z='1+{:.4}*{eased}':x='iw*{:.6}*(1-1/zoom)+0.5':y='ih*{:.6}*(1-1/zoom)+0.5':d=1:s={w}x{h}:fps={fps},format=yuv420p",
                s - 1.0, fixed(z.x), fixed(z.y)
            );
        }
        g += &format!(",setsar=1[y{i}z];\n");
    }
    (0..n).for_each(|i| g += &format!("[y{i}z]"));
    g + &format!("concat=n={n}:v=1:a=0,fps={fps}[vz];")
}

pub struct Job {
    pub inputs: Vec<OsString>,
    /// The graph expects the subtitles, if there are any, as one more input after these.
    pub graph: String,
    pub tracks: Vec<TrackInfo>,
    pub size: (u32, u32),
    pub fps: u32,
    pub seconds: f64,
    pub frames: u64,
}

/// `cleaned` has the noise-free microphone of each clip that has one, by clip file.
pub fn build(e: &Edit, clips: &[Clip], cleaned: &BTreeMap<PathBuf, PathBuf>) -> Result<Job> {
    let find = |f: &Path| clips.iter().find(|c| c.file == f).context("One of the clips no longer exists");
    let base = find(&e.segments.first().context("There is nothing left to save")?.file)?;
    if e.zooms.len() > 40 || e.sounds.len() > 40 {
        bail!("This edit has too many zooms or sounds. The most is 40 of each.");
    }
    if e.segments.len() > MAX_PARTS {
        bail!("This edit has too many parts. The most is {MAX_PARTS}.");
    }
    let (w, h, fps) = (base.width, base.height, base.fps.max(1));

    // Every sound track used anywhere, unless it was muted.
    let mut tracks: Vec<TrackInfo> = vec![];
    for s in &e.segments {
        for t in &find(&s.file)?.tracks {
            let muted = e.volumes.get(&t.id).is_some_and(|v| *v <= 0.001);
            if !muted && !tracks.iter().any(|x| x.id == t.id) {
                tracks.push(t.clone());
            }
        }
    }
    tracks.sort_by(|a, b| (a.kind, &a.name).cmp(&(b.kind, &b.name)));
    tracks.iter_mut().enumerate().for_each(|(i, t)| {
        t.stream = i + 1;
        t.cleaned = e.clean_mic && t.kind == Kind::Mic;
        t.clean_percent = e.clean_percent;
    });
    // A cleaned track gets a second lane, used for the combined sound in place of the original.
    let lanes: Vec<(&TrackInfo, bool)> = tracks.iter().map(|t| (t, false)).chain(tracks.iter().filter(|t| t.cleaned).map(|t| (t, true))).collect();
    let mut input = 0;

    let mut g = String::new();
    let mut inputs: Vec<OsString> = vec![];
    let mut frames_total = 0u64;
    for (i, s) in e.segments.iter().enumerate() {
        let c = find(&s.file)?;
        if !(s.start.is_finite() && s.end.is_finite()) {
            bail!("Invalid part");
        }
        let start = s.start.clamp(0.0, c.seconds);
        // Whole frames, so picture and sound can never drift apart over many cuts.
        let frames = ((s.end.min(c.seconds) - start) * fps as f64).round().max(1.0) as u64;
        let d = frames as f64 / fps as f64;
        frames_total += frames;
        inputs.extend(["-ss".into(), format!("{start:.4}").into(), "-t".into(), format!("{:.4}", d + 0.5).into(), "-i".into(), s.file.clone().into()]);
        let fit = if (c.width, c.height) == (w, h) { String::new() } else { format!("scale={w}:{h}:force_original_aspect_ratio=decrease:flags=lanczos,pad={w}:{h}:-1:-1,") };
        let main = input;
        input += 1;
        writeln!(g, "[{main}:v:0]setpts=PTS-STARTPTS,fps={fps},{fit}setsar=1,format=yuv420p,tpad=stop_mode=clone:stop_duration=1,trim=end_frame={frames},setpts=PTS-STARTPTS{}[v{i}];", picture_fades(s.fade_in, s.fade_out, d, ""))?;
        for (k, (t, clean)) in lanes.iter().enumerate() {
            match c.tracks.iter().find(|x| x.id == t.id) {
                Some(x) => {
                    let from = if *clean {
                        let f = cleaned.get(&s.file).context("The cleaned microphone is missing")?;
                        inputs.extend(["-ss".into(), format!("{start:.4}").into(), "-t".into(), format!("{:.4}", d + 0.5).into(), "-i".into(), f.clone().into()]);
                        input += 1;
                        format!("{}:a:0", input - 1)
                    } else {
                        format!("{main}:a:{}", x.stream)
                    };
                    let vol = e.volumes.get(&t.id).copied().unwrap_or(1.0).clamp(0.0, 2.0);
                    writeln!(g, "[{from}]aresample=48000,aformat=channel_layouts=stereo:sample_fmts=fltp,asetpts=PTS-STARTPTS,volume={vol:.3},apad,atrim=end={d:.6},{}{}[s{i}x{k}];", volume_line(s.audio.get(&t.id), start, d)?, sound_fades(s.fade_in, s.fade_out, d))?
                }
                None => writeln!(g, "anullsrc=r=48000:cl=stereo,atrim=end={d:.6},aformat=sample_fmts=fltp[s{i}x{k}];")?,
            }
        }
    }
    let n = e.segments.len();
    for i in 0..n {
        write!(g, "[v{i}]")?;
        (0..lanes.len()).try_for_each(|k| write!(g, "[s{i}x{k}]"))?;
    }
    write!(g, "concat=n={n}:v=1:a={}[vc]", lanes.len())?;
    let base = input;
    let mut extra = tracks.len();
    let clean_lane: Vec<Option<usize>> = tracks.iter().map(|t| t.cleaned.then(|| { extra += 1; extra - 1 })).collect();
    let lane = |k: usize| if k < tracks.len() { format!("[t{k}]") } else { format!("[c{k}]") };
    (0..lanes.len()).try_for_each(|k| write!(g, "{}", lane(k)))?;
    writeln!(g, ";")?;

    let seconds = frames_total as f64 / fps as f64;
    if e.zooms.is_empty() {
        writeln!(g, "[vc]null[vz];")?;
    } else {
        writeln!(g, "{}", zoom_filter(&e.zooms, w, h, fps, frames_total))?;
    }

    let size = match e.crop_x {
        Some(x) => {
            let (a, b) = if e.crop_shape.0 == 0 || e.crop_shape.1 == 0 { tall() } else { e.crop_shape };
            let cw = (h as u64 * a as u64 / b as u64).clamp(64, w as u64) as u32 & !1;
            let left = ((w - cw) as f64 * x.clamp(0.0, 1.0)).round() as u32 & !1;
            writeln!(g, "[vz]crop={cw}:{h}:{left}:0[p0];")?;
            (cw, h)
        }
        None => {
            writeln!(g, "[vz]null[p0];")?;
            (w, h)
        }
    };
    for (j, o) in e.overlays.iter().enumerate() {
        inputs.extend(["-i".into(), o.png.clone().into()]);
        // Same colour standard as the video, or text colours would shift.
        write!(g, "[{}:v]scale=out_color_matrix=bt709:out_range=tv,format=yuva420p", base + j)?;
        // Fading needs a moving picture, so only then is the still one repeated for as long as it shows.
        let first = (o.start.max(0.0) * fps as f64 - 1e-3).ceil();
        let len = o.end - first / fps as f64;
        let fades = picture_fades(o.fade_in, o.fade_out, len, ":alpha=1");
        if !fades.is_empty() {
            // Never past the end, or the picture underneath would go on for as long.
            let frames = (len * fps as f64).ceil().min(frames_total as f64 - first).max(1.0);
            write!(g, ",loop=loop=-1:size=1,settb=1/{fps},setpts=N,trim=end_frame={frames}{fades},setpts=PTS+{first}")?;
        }
        writeln!(g, "[q{j}];")?;
        writeln!(g, "[p{j}][q{j}]overlay=0:0:format=yuv420:enable='gte(t,{:.4})*lt(t,{:.4})'[p{}];", o.start, o.end, j + 1)?;
    }
    let sounds: Vec<&Sound> = e.sounds.iter().filter(|s| s.volume > 0.001 && s.start < seconds && s.seconds > 0.01).collect();
    let done = match subtitles(e) {
        Some(s) => {
            writeln!(g, "{}", subtitle_filter(e.overlays.len(), base + e.overlays.len() + sounds.len(), s.top))?;
            "ps".into()
        }
        None => format!("p{}", e.overlays.len()),
    };
    write!(g, "[{done}]trim=end_frame={frames_total},format=yuv420p[vout]")?;

    // Added sounds share one extra track, so the clip can be edited again later.
    if !sounds.is_empty() {
        for (j, s) in sounds.iter().enumerate() {
            inputs.extend(["-i".into(), s.file.clone().into()]);
            let start = s.start.max(0.0);
            let d = s.seconds.min(seconds - start);
            let from = s.offset.max(0.0);
            write!(g, ";\n[{}:a:0]aresample=48000,aformat=channel_layouts=stereo:sample_fmts=fltp,atrim=start={from:.5}:end={:.5},asetpts=PTS-STARTPTS,volume={:.3},", base + e.overlays.len() + j, from + d, s.volume.clamp(0.0, 2.0))?;
            // adelay leaves broken timestamps when the start of the file was cut off, hence the renumbering.
            write!(g, "{},adelay={}S:all=1,asetpts=N/SR/TB,apad,atrim=end={seconds:.6}[y{j}]", sound_fades(s.fade_in, s.fade_out, d), (start * 48000.0).round() as u64)?;
        }
        write!(g, ";\n")?;
        (0..sounds.len()).try_for_each(|j| write!(g, "[y{j}]"))?;
        write!(g, "amix=inputs={}:normalize=0[t{}]", sounds.len(), tracks.len())?;
        let id = (1..).map(|i| if i == 1 { "added-sounds".to_string() } else { format!("added-sounds-{i}") }).find(|id| !tracks.iter().any(|t| t.id == *id)).unwrap_or_default();
        tracks.push(TrackInfo { stream: tracks.len() + 1, id, name: "Added sounds".into(), kind: Kind::App, cleaned: false, clean_percent: 100 });
    }
    if !tracks.is_empty() {
        for k in 0..tracks.len() {
            match clean_lane.get(k).copied().flatten() {
                Some(c) => write!(g, ";\n[t{k}]anull[o{k}];\n[c{c}]anull[m{k}]")?,
                None => write!(g, ";\n[t{k}]asplit[o{k}][m{k}]")?,
            }
        }
        writeln!(g, ";")?;
        (0..tracks.len()).try_for_each(|k| write!(g, "[m{k}]"))?;
        write!(g, "amix=inputs={}:normalize=0,alimiter=limit=0.97:level=disabled:latency=1[mix]", tracks.len())?;
    }
    Ok(Job { inputs, graph: g, tracks, size, fps, seconds, frames: frames_total })
}

fn subtitles(e: &Edit) -> Option<&Subtitles> {
    e.subtitles.as_ref().filter(|s| !s.pictures.is_empty())
}

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Makes the edited video. `work` is a folder for temporary files, and `quality` 1 is as good as a recording.
pub fn render(work: &Path, e: &Edit, clips: &[Clip], out: &Path, quality: f64, cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<Job> {
    let mut cleaned = BTreeMap::new();
    if e.clean_mic {
        for s in &e.segments {
            let mic = clips.iter().find(|c| c.file == s.file).and_then(|c| c.tracks.iter().find(|t| t.kind == Kind::Mic));
            if let Some(t) = mic.filter(|t| e.volumes.get(&t.id).is_none_or(|v| *v > 0.001) && !cleaned.contains_key(&s.file)) {
                let wav = work.join(format!("mic{}.wav", cleaned.len()));
                crate::denoise::clean_to_file(&s.file, t.stream, e.clean_percent, &wav, cancel)?;
                cleaned.insert(s.file.clone(), wav);
            }
        }
    }
    let job = build(e, clips, &cleaned)?;
    // The graph can outgrow the Windows command line, so it goes in a file.
    let graph = work.join("graph.txt");
    fs::write(&graph, &job.graph)?;
    let mut before = job.inputs.clone();
    if let Some(s) = subtitles(e) {
        before.extend(subtitle_input(&work.join("subtitles.txt"), &s.pictures, &s.blank, job.fps, job.frames)?);
    }
    before.extend(["-/filter_complex".into(), graph.into(), "-map".into(), "[vout]".into()]);
    let mut after: Vec<OsString> = vec![];
    if !job.tracks.is_empty() {
        let names = std::iter::once("All audio").chain(job.tracks.iter().map(|t| t.name.as_str()));
        for (i, n) in names.enumerate() {
            let label = if i == 0 { "[mix]".into() } else { format!("[o{}]", i - 1) };
            before.extend(["-map".into(), label.into()]);
            after.extend([format!("-metadata:s:a:{i}").into(), format!("title={n}").into(), format!("-metadata:s:a:{i}").into(), format!("handler_name={n}").into()]);
            after.extend([format!("-disposition:a:{i}").into(), if i == 0 { "default" } else { "0" }.into()]);
        }
        after.extend(["-c:a", "aac", "-b:a", "192k"].map(Into::into));
    }
    after.extend(["-map_metadata", "-1", "-movflags", "+faststart"].map(Into::into));
    let bps = (auto_bitrate(job.size.0, job.size.1, job.fps) as f64 * quality) as u64;
    encode_with(&before, &after, bps, job.fps, out, job.seconds, cancel, progress)?;
    Ok(job)
}

/// Saves an edit as a new clip.
pub fn export(dir: &Path, e: &Edit, clips: &[Clip], cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<Clip> {
    let tmp = Temp(meta_dir(dir).join(format!("tmp-edit-{}", chrono::Local::now().timestamp_micros())));
    fs::create_dir_all(&tmp.0)?;
    let part = tmp.0.join("out.mp4");
    let job = render(&tmp.0, e, clips, &part, 1.0, cancel, progress)?;
    let title = match e.title.trim() {
        "" => "Edited clip",
        t => t,
    };
    let from: std::collections::BTreeSet<String> = e.segments.iter().filter_map(|s| Some(s.file.file_name()?.to_string_lossy().into_owned())).collect();
    finish_from(dir, &part, title, job.seconds, job.size, job.fps, job.tracks, from.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn none() -> BTreeMap<PathBuf, PathBuf> {
        BTreeMap::new()
    }

    fn clip(file: &str, tracks: &[(&str, Kind)]) -> Clip {
        let tracks = tracks.iter().enumerate().map(|(i, (n, k))| TrackInfo { stream: i + 1, id: n.to_string(), name: n.to_string(), kind: *k, cleaned: false, clean_percent: 100 }).collect();
        Clip { file: file.into(), thumb: None, title: file.into(), created: String::new(), seconds: 10.0, width: 2560, height: 1440, fps: 30, tracks, made_from: vec![] }
    }
    fn seg(file: &str, start: f64, end: f64) -> Segment {
        Segment { file: file.into(), start, end, fade_in: 0.0, fade_out: 0.0, audio: Default::default() }
    }

    #[test]
    fn merges_tracks_and_drops_muted() {
        let clips = [clip("a", &[("game", Kind::Game), ("discord", Kind::Discord)]), clip("b", &[("mic", Kind::Mic), ("game", Kind::Game)])];
        let e = Edit { segments: vec![seg("a", 1.0, 3.01), seg("b", 0.0, 99.0)], volumes: [("discord".to_string(), 0.0)].into(), ..Default::default() };
        let j = build(&e, &clips, &none()).unwrap();
        assert_eq!(j.tracks.iter().map(|t| (t.stream, t.id.as_str())).collect::<Vec<_>>(), [(1, "game"), (2, "mic")]);
        assert_eq!(j.seconds, 12.0); // 60 frames + the whole 10 s clip
        assert!(j.graph.contains("[1:a:2]") && j.graph.contains("anullsrc"));
    }

    #[test]
    fn added_sounds_get_their_own_track() {
        let s = |start: f64| Sound { file: "s.mp3".into(), start, offset: 0.0, seconds: 99.0, volume: 1.0, fade_in: 0.0, fade_out: 0.0 };
        let clips = [clip("a", &[("game", Kind::Game), ("added-sounds", Kind::App)])];
        let e = Edit { segments: vec![seg("a", 0.0, 4.0)], sounds: vec![s(1.0), s(50.0)], ..Default::default() };
        let j = build(&e, &clips, &none()).unwrap();
        // The one after the end is left out, and earlier added sounds stay separate.
        assert_eq!(j.tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["game", "added-sounds", "added-sounds-2"]);
        assert_eq!(j.inputs.iter().filter(|i| *i == "s.mp3").count(), 1);
        assert!(j.graph.contains("end=3.00000") && j.graph.contains("adelay=48000S"));
        assert!(build(&Edit { segments: vec![seg("a", 0.0, 4.0)], sounds: vec![s(0.0); 41], ..Default::default() }, &clips, &none()).is_err());
    }

    #[test]
    fn vertical_is_even_and_inside() {
        for x in [0.0, 0.37, 1.0, 7.0] {
            let j = build(&Edit { segments: vec![seg("a", 0.0, 1.0)], crop_x: Some(x), crop_shape: (9, 16), ..Default::default() }, &[clip("a", &[])], &none()).unwrap();
            assert_eq!(j.size, (810, 1440));
            assert!(!j.graph.contains("amix"));
        }
    }

    #[test]
    fn wide_crop_and_fades() {
        let mut c = clip("a", &[("game", Kind::Game)]);
        (c.width, c.height) = (3440, 1440);
        let s = Segment { fade_in: 1.0, fade_out: 9.0, ..seg("a", 0.0, 5.0) };
        let j = build(&Edit { segments: vec![s], crop_x: Some(0.5), crop_shape: (16, 9), ..Default::default() }, &[c], &none()).unwrap();
        assert_eq!(j.size, (2560, 1440));
        // Too long for the part together, so both are shortened alike.
        assert!(j.graph.contains(",fade=t=in:st=0:d=0.50000,fade=t=out:st=0.50000:d=4.50000[v0]"), "{}", j.graph);
        assert!(j.graph.contains("afade=t=in:d=0.50000,afade=t=out:st=0.50000:d=4.50000"));
        assert_eq!(fit(f64::NAN, -3.0, 2.0), (0.0, 0.0));
        assert_eq!(picture_fades(0.0, 0.0, 2.0, ""), "");
    }

    #[test]
    fn cleaned_mic_only_reaches_the_mix() {
        let clips = [clip("a", &[("game", Kind::Game), ("mic", Kind::Mic)]), clip("b", &[("game", Kind::Game)])];
        let e = Edit { segments: vec![seg("a", 0.0, 2.0), seg("b", 0.0, 2.0)], clean_mic: true, ..Default::default() };
        assert!(build(&e, &clips, &none()).is_err());
        let j = build(&e, &clips, &[("a".into(), "m.wav".into())].into()).unwrap();
        assert_eq!(j.tracks.iter().map(|t| t.cleaned).collect::<Vec<_>>(), [false, true]);
        // The wav is input 1, so the second clip moves to 2.
        assert!(j.graph.contains("[1:a:0]") && j.graph.contains("[2:v:0]") && j.graph.contains("[0:a:2]"), "{}", j.graph);
        assert!(j.graph.contains("[t1]anull[o1]") && j.graph.contains("[c2]anull[m1]"), "{}", j.graph);
    }

    #[test]
    fn only_zoomed_stretches_are_processed() {
        let z = |start: f64, end: f64, x: f64| Zoom { start, end, x, y: 0.5, scale: 2.0, ease_in: 0.3, ease_out: 0.3, curve: Curve::Smooth };
        let g = zoom_filter(&[z(5.0, 6.0, 0.9), z(1.0, 2.0, 0.6), z(9.0, 99.0, 0.5), z(50.0, 60.0, 0.5)], 1920, 1080, 30, 300);
        assert_eq!(g.matches("zoompan").count(), 3);
        for part in ["start_frame=0:end_frame=30,", "start_frame=30:end_frame=60,", "start_frame=60:end_frame=150,", "start_frame=270:end_frame=300,", "concat=n=6"] {
            assert!(g.contains(part), "{part}\n{g}");
        }
        // Centre 0.6 at 2x is reached by zooming around 0.7; 0.9 is as far right as it goes.
        assert!(g.contains("iw*0.700000*") && g.contains("iw*1.000000*"));
    }

    #[test]
    fn sound_can_be_cut_and_shaped_alone() {
        let p = |a: f64, b: f64, points: Vec<(f64, f64)>| Piece { a, b, gain: 1.0, fade_in: 0.0, fade_out: 0.0, points };
        let at = |c: &[(f64, f64)], t: f64| {
            let k = c.iter().position(|x| x.0 >= t).unwrap();
            if k == 0 { c[0].1 } else { c[k - 1].1 + (c[k].1 - c[k - 1].1) * (t - c[k - 1].0) / (c[k].0 - c[k - 1].0) }
        };
        // Silent from 3 to 4, then rising from 0 to 2 between 5 and 7.
        let c = curve(&[p(0.0, 3.0, vec![]), p(4.0, 10.0, vec![(5.0, 0.0), (7.0, 2.0)])], 1.0, 9.0);
        for (t, v) in [(1.0, 1.0), (2.9, 1.0), (3.01, 0.0), (3.9, 0.0), (4.5, 0.0), (6.0, 1.0), (8.0, 2.0)] {
            assert!((at(&c, t) - v).abs() < 0.01, "{t}: {} {c:?}", at(&c, t));
        }
        assert_eq!((c[0].0, c[c.len() - 1].0), (1.0, 9.0));
        // Untouched sound needs no filter, not even when it was split.
        assert_eq!(volume_line(Some(&vec![p(0.0, 3.0, vec![]), p(3.0, 9.0, vec![])]), 0.0, 9.0).unwrap(), "");
        assert!(volume_line(Some(&vec![]), 0.0, 9.0).unwrap().contains("val(0)*0"));
        assert!(volume_line(Some(&vec![p(0.0, f64::NAN, vec![])]), 0.0, 9.0).is_err());
    }

    #[test]
    fn rejects_nonsense() {
        let c = [clip("a", &[])];
        assert!(build(&Edit::default(), &c, &none()).is_err());
        assert!(build(&Edit { segments: vec![seg("gone", 0.0, 1.0)], ..Default::default() }, &c, &none()).is_err());
        assert!(build(&Edit { segments: vec![seg("a", f64::NAN, 1.0)], ..Default::default() }, &c, &none()).is_err());
        assert!(build(&Edit { segments: vec![seg("a", 0.0, 1.0); MAX_PARTS + 1], ..Default::default() }, &c, &none()).is_err());
    }

    /// Saves a real edit with a cut, a crop, text, music and subtitles, and checks when the subtitles show.
    #[test]
    #[ignore]
    fn real_subtitles() {
        let dir = std::env::temp_dir().join(format!("hindsight-editsubs-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let make = |args: &str| crate::save::ffmpeg(&args.replace("@/", &(dir.display().to_string().replace('\\', "/") + "/")).split(' ').map(OsString::from).collect::<Vec<_>>()).unwrap();
        make("-f lavfi -i color=blue:s=640x360:r=30:d=4 -f lavfi -i sine=300:d=4 -c:v libopenh264 -b:v 2M -c:a aac @/a.mp4");
        make("-f lavfi -i sine=900:d=2 @/s.wav");
        make("-f lavfi -i color=red:s=202x100:r=1:d=1,format=rgba -frames:v 1 @/red.png");
        make("-f lavfi -i color=black@0:s=202x100:r=1:d=1,format=rgba -frames:v 1 @/blank.png");
        make("-f lavfi -i color=black@0:s=202x360:r=1:d=1,format=rgba -frames:v 1 @/text.png");
        let (a, png) = (dir.join("a.mp4"), |n: &str| dir.join(n));
        let mut c = clip("a", &[("game", Kind::Game)]);
        (c.file, c.seconds, c.width, c.height) = (a.clone(), 4.0, 640, 360);
        c.tracks[0].stream = 0;
        let part = |start: f64, end: f64| Segment { file: a.clone(), start, end, fade_in: 0.0, fade_out: 0.0, audio: Default::default() };
        let mut e = Edit {
            segments: vec![part(0.0, 1.0), part(2.0, 4.0)],
            crop_x: Some(0.5),
            crop_shape: (9, 16),
            overlays: vec![Overlay { png: png("text.png"), start: 0.5, end: 2.0, fade_in: 0.2, fade_out: 0.0 }],
            sounds: vec![Sound { file: png("s.wav"), start: 0.5, offset: 0.0, seconds: 1.0, volume: 1.0, fade_in: 0.0, fade_out: 0.0 }],
            ..Default::default()
        };
        // Two that touch, across the cut, and one until the very end.
        let show = |start: f64, end: f64| Picture { png: png("red.png"), start, end };
        e.subtitles = Some(Subtitles { pictures: vec![show(0.5, 0.8), show(0.8, 1.5), show(2.5, 3.0)], blank: png("blank.png"), top: 260 });
        let red = |e: &Edit| {
            let j = render(&dir, e, std::slice::from_ref(&c), &png("out.mp4"), 1.0, &false.into(), &|_| {}).unwrap();
            assert_eq!((j.size, j.frames, j.tracks.len()), ((202, 360), 90, 2));
            make("-y -i @/out.mp4 -vf scale=1:9:flags=area,format=rgb24 -fps_mode passthrough -f rawvideo @/f.raw");
            let f = fs::read(png("f.raw")).unwrap();
            assert_eq!(f.len(), 90 * 27);
            f.chunks_exact(27).enumerate().filter(|(_, p)| p[24] > 150 && p[26] < 90 && p[2] > 150).map(|(i, _)| i).collect::<Vec<_>>()
        };
        assert_eq!(red(&e), (15..45).chain(75..90).collect::<Vec<_>>());
        e.subtitles = None;
        assert!(red(&e).is_empty());
        // A picture that isn't see-through would move everything, so it is refused.
        make("-f lavfi -i color=red:s=202x100:r=1:d=1,format=rgb24 -frames:v 1 @/bad.png");
        e.subtitles = Some(Subtitles { pictures: vec![Picture { png: png("bad.png"), start: 0.0, end: 1.0 }], blank: png("blank.png"), top: 260 });
        assert!(render(&dir, &e, std::slice::from_ref(&c), &png("bad.mp4"), 1.0, &false.into(), &|_| {}).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
