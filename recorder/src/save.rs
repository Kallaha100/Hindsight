use crate::ring::{render_part, Kind, Places, RATE, SEC};
use crate::config::Config;
use crate::{mkv, Shared};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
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
        w.write_all(&sample(*s))?;
    }
    w.flush()?;
    Ok(())
}

pub(crate) struct Temp(pub(crate) PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Clip info and thumbnails live next to the clips, so the folder can be moved as one piece.
pub fn meta_dir(clips: &Path) -> PathBuf {
    clips.join(".hindsight")
}

/// Combined clips stop growing here. The editor's preview has sound for just as long.
pub(crate) const LONGEST: i64 = 600 * SEC;

fn sample(s: f32) -> [u8; 2] {
    ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()
}

/// Virus scanners and search tools look at new files and may hold them for a moment. Waits for that.
fn patient<T>(mut f: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    for _ in 0..30 {
        match f() {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => std::thread::sleep(std::time::Duration::from_millis(100)),
            r => return r,
        }
    }
    f()
}

/// Opens a working file to continue it at byte `at`. Cuts it there, or fills it up with zeros.
fn cut(file: &Path, at: u64) -> std::io::Result<File> {
    patient(|| {
        let mut f = File::options().create(true).truncate(false).write(true).open(file)?;
        f.set_len(at)?;
        f.seek(SeekFrom::End(0))?;
        Ok(f)
    })
}

/// What is taken from memory for one clip.
struct Recording {
    video: Vec<(i64, bool, Vec<u8>)>,
    header: Vec<u8>,
    fps: u32,
    dims: (u32, u32),
    start: i64,
    end: i64,
    tracks: Vec<Heard>,
}
struct Heard {
    id: String,
    name: String,
    kind: Kind,
    chunks: Vec<(i64, u32, Vec<i16>)>,
}

/// The newest clip and the files it was made from: one with the pictures and one per sound track.
/// Clips that overlap are cut from the same recording, so the files can be cut where the next
/// clip begins and continued from there. Nothing is encoded twice and there is no seam.
pub(crate) struct Last {
    clip: Clip,
    start: i64,
    end: i64,
    /// Where each keyframe is in the picture file, by its time.
    keys: BTreeMap<i64, u64>,
    tracks: Vec<Kept>,
    /// How much noise was removed from the microphone, if any.
    clean: Option<u32>,
    dir: Temp,
}
pub(crate) struct Kept {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) kind: Kind,
    pub(crate) file: PathBuf,
    pub(crate) places: Places,
}

/// Lets go of the last clip's files once the buffer no longer reaches back to it.
pub(crate) fn forget_old(sh: &Shared) {
    // Not while a clip is being saved: that has the files, or is about to take them.
    let Some(mut last) = sh.last.try_lock() else { return };
    let Some(newest) = last.as_ref().map(|l| l.keys.keys().next_back().copied()) else { return };
    if !sh.config.lock().combine || sh.video.lock().packets.front().is_none_or(|p| Some(p.time) > newest) {
        *last = None;
    }
}

/// Saves what is in memory. True if it was added to the clip before it.
pub fn save(sh: &Shared) -> Result<(Clip, bool)> {
    let cfg = sh.config.lock().clone();
    let last = sh.last.lock().take();
    let rec = record(sh, cfg.buffer_secs as i64 * SEC)?;
    fs::create_dir_all(&cfg.clips_dir).with_context(|| format!("Cannot use the folder {}", cfg.clips_dir.display()))?;

    let title = || sh.current_label().unwrap_or_else(|| "Screen".into());
    let mut done = None;
    if let Some(last) = last.filter(|l| cfg.combine && can_join(l, &rec, &cfg.clips_dir)) {
        match build(sh, &rec, &cfg, title(), Some(last)) {
            Ok(l) => done = Some((l, true)),
            // The clip before is still whole, so this one can stand on its own.
            Err(e) => sh.log(&format!("clips not combined: {e:#}")),
        }
    }
    let (new, joined) = match done {
        Some(d) => d,
        None => (build(sh, &rec, &cfg, title(), None)?, false),
    };
    let clip = new.clip.clone();
    if cfg.combine {
        *sh.last.lock() = Some(new);
    }
    Ok((clip, joined))
}

/// Copies out under the locks, so the slow work doesn't hold up recording.
fn record(sh: &Shared, len: i64) -> Result<Recording> {
    let (video, header, fps, dims) = {
        let v = sh.video.lock();
        let s = v.start_for(len).context("Nothing recorded yet. Give it a few seconds.")?;
        let p: Vec<(i64, bool, Vec<u8>)> = v.packets.iter().skip(s).map(|p| (p.time, p.key, p.data.clone())).collect();
        (p, v.header.clone(), v.fps, v.size)
    };
    let start = video[0].0;
    let end = video.last().map_or(start, |p| p.0) + SEC / fps as i64;
    if end - start < SEC / 2 {
        bail!("Nothing recorded yet. Give it a few seconds.");
    }
    let tracks = (sh.audio.lock().tracks.iter())
        .map(|(k, t)| Heard {
            id: k.clone(),
            name: t.name.clone(),
            kind: t.kind,
            chunks: t.chunks.iter().filter(|c| c.time > start - SEC && c.time < end).map(|c| (c.time, c.source, c.data.clone())).collect(),
        })
        .collect();
    Ok(Recording { video, header, fps, dims, start, end, tracks })
}

/// They overlap if the new clip's first picture is in the last clip as well.
fn can_join(last: &Last, rec: &Recording, clips: &Path) -> bool {
    last.keys.contains_key(&rec.start) && rec.end - last.start <= LONGEST && last.clip.file.parent() == Some(clips) && last.clip.file.exists() && !in_use(&last.clip.file, clips)
}

/// Part of an unfinished edit or of the compilation. Those keep the clip as they know it.
pub fn in_use(file: &Path, clips: &Path) -> bool {
    let meta = meta_dir(clips);
    let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let edits = fs::read_dir(&meta).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "edit"));
    let own = meta.join(file.with_extension("edit").file_name().unwrap_or_default());
    own.exists() || edits.chain([meta.join("compilation").join("project.json")]).any(|p| fs::read_to_string(p).is_ok_and(|t| t.contains(&name)))
}

/// Makes a clip, or a longer one that replaces `last`.
fn build(sh: &Shared, rec: &Recording, cfg: &Config, title: String, last: Option<Last>) -> Result<Last> {
    let joining = last.as_ref().map(|l| l.clip.clone());
    let samples = |t: i64| (t * RATE / SEC).max(0);
    // The last moments of a clip may miss sound that was still on its way, so take over a little earlier.
    let seam = last.as_ref().map_or(0, |l| samples(rec.start.min(l.end - SEC / 2) - l.start));
    let mut new = match last {
        Some(l) => l,
        None => {
            let dir = Temp(meta_dir(&cfg.clips_dir).join(format!("tmp-{}", chrono::Local::now().timestamp_micros())));
            fs::create_dir_all(&dir.0)?;
            let clip = Clip { file: PathBuf::new(), thumb: None, title, created: String::new(), seconds: 0.0, width: rec.dims.0, height: rec.dims.1, fps: rec.fps, tracks: vec![], made_from: vec![] };
            Last { clip, start: rec.start, end: rec.end, keys: BTreeMap::new(), tracks: vec![], clean: cfg.clean_mic.then_some(cfg.clean_percent), dir }
        }
    };
    new.end = rec.end;
    let total = samples(new.end - new.start);

    // Pictures: exactly as they were encoded.
    let picture = new.dir.0.join("v.mkv");
    let refs: Vec<_> = rec.video.iter().map(|(t, k, d)| (t - new.start, *k, d.as_slice())).collect();
    let known = new.keys.get(&rec.start).copied();
    let mut f = BufWriter::with_capacity(1 << 20, cut(&picture, known.unwrap_or(0))?);
    if known.is_none() {
        mkv::start(&mut f, rec.dims, rec.fps, &rec.header, &refs)?;
    }
    let at = f.stream_position()?;
    new.keys.retain(|t, _| *t < rec.start);
    let first = new.start;
    new.keys.extend(mkv::append(&mut f, &refs)?.into_iter().map(|(t, o)| (t + first, at + o)));
    f.flush()?;
    drop(f);

    // Sound: one file per program, all as long as the clip.
    for (i, t) in rec.tracks.iter().enumerate() {
        let known = new.tracks.iter().position(|k| k.id == t.id);
        let mut places = known.map(|k| std::mem::take(&mut new.tracks[k].places)).unwrap_or_default();
        let pcm = render_part(&t.chunks, new.start, seam, total, &mut places);
        let k = match known {
            Some(k) => k,
            // About -66 dB: inaudible.
            None if !pcm.iter().any(|s| s.abs() > 0.0005) => continue,
            None => {
                let file = new.dir.0.join(format!("a{}-{i}.pcm", new.tracks.len()));
                new.tracks.push(Kept { id: t.id.clone(), name: t.name.clone(), kind: t.kind, file, places: Places::new() });
                new.tracks.len() - 1
            }
        };
        new.tracks[k].places = places;
        put(&new.tracks[k].file, seam, &pcm)?;
    }
    for k in &new.tracks {
        // A program that stopped before the new part is silent from there on.
        if !rec.tracks.iter().any(|t| t.id == k.id) {
            put(&k.file, seam, &[])?;
        }
        cut(&k.file, total as u64 * 4)?;
    }
    new.tracks.sort_by(|a, b| (a.kind, &a.name).cmp(&(b.kind, &b.name)));
    if let Some(game) = new.tracks.iter().find(|t| t.kind == Kind::Game && joining.is_none()) {
        new.clip.title = game.name.clone();
    }

    // Only the combined sound is cleaned. The microphone's own track stays as it was, so this can be undone.
    let quiet = new.dir.0.join("clean.pcm");
    let mic = new.tracks.iter().position(|t| t.kind == Kind::Mic).filter(|_| new.clean.is_some());
    let cleaned = mic.filter(|&m| {
        clean_from(&new.tracks[m].file, &quiet, seam, new.clean.unwrap_or(100)).inspect_err(|e| sh.log(&format!("microphone not cleaned: {e:#}"))).is_ok()
    });
    if joining.is_some() && mic != cleaned {
        bail!("the microphone could not be cleaned");
    }
    if mic != cleaned {
        new.clean = None; // for whatever is added to this clip, too
    }

    let percent = new.clean.unwrap_or(cfg.clean_percent);
    let (part, mut infos) = mux(&new.dir.0, &picture, &new.tracks, cleaned.map(|i| (i, quiet.as_path(), percent)))?;
    infos.iter_mut().for_each(|t| t.clean_percent = percent);

    let seconds = (new.end - new.start) as f64 / SEC as f64;
    new.clip = match joining {
        None => finish(&cfg.clips_dir, &part, &new.clip.title, seconds, rec.dims, rec.fps, infos)?,
        Some(old) => replace(old, &part, seconds, infos)?,
    };
    // The other files are needed if the next clip overlaps this one.
    let _ = fs::remove_file(new.dir.0.join("mix.pcm"));
    Ok(new)
}

/// Puts pictures and sound together in `dir`. `quiet` is the number of the track that has a cleaned version
/// for the combined sound, that version, and how much was cleaned.
pub(crate) fn mux(dir: &Path, picture: &Path, tracks: &[Kept], quiet: Option<(usize, &Path, u32)>) -> Result<(PathBuf, Vec<TrackInfo>)> {
    let mut args: Vec<std::ffi::OsString> = vec!["-i".into(), picture.into()];
    let mut infos = vec![];
    if !tracks.is_empty() {
        let mix = dir.join("mix.pcm");
        let parts: Vec<&Path> = tracks.iter().enumerate().map(|(i, t)| quiet.filter(|q| q.0 == i).map_or(t.file.as_path(), |q| q.1)).collect();
        mix_down(&parts, &mix)?;
        for file in [mix.as_path()].into_iter().chain(tracks.iter().map(|t| t.file.as_path())) {
            args.extend(["-f", "s16le", "-ar", "48000", "-ac", "2", "-i"].map(Into::into));
            args.push(file.into());
        }
        args.extend(["-map", "0:v"].map(Into::into));
        for i in 0..=tracks.len() {
            let n = if i == 0 { "All audio" } else { &tracks[i - 1].name };
            args.extend(["-map".into(), format!("{}:a", i + 1).into(), format!("-metadata:s:a:{i}").into(), format!("title={n}").into(), format!("-metadata:s:a:{i}").into(), format!("handler_name={n}").into()]);
            args.extend([format!("-disposition:a:{i}").into(), if i == 0 { "default" } else { "0" }.into()]);
        }
        for (i, t) in tracks.iter().enumerate() {
            infos.push(TrackInfo { stream: i + 1, id: t.id.clone(), name: t.name.clone(), kind: t.kind, cleaned: quiet.is_some_and(|q| q.0 == i), clean_percent: quiet.map_or(100, |q| q.2) });
        }
        args.extend(["-c:a", "aac", "-b:a", "192k"].map(Into::into));
    }
    args.extend(["-c:v", "copy", "-video_track_timescale", "90000", "-movflags", "+faststart"].map(Into::into));
    let part = dir.join("out.mp4");
    args.push(part.clone().into());
    ffmpeg(&args)?;
    Ok((part, infos))
}

/// Swaps in a longer version of a clip. Until the moment of the swap the old one is untouched.
fn replace(old: Clip, part: &Path, seconds: f64, tracks: Vec<TrackInfo>) -> Result<Clip> {
    let dir = old.file.parent().context("Not a clip")?.to_path_buf();
    // Fails while another program, such as our own sharing, is reading the clip.
    patient(|| fs::rename(part, &old.file)).context("the clip is in use")?;
    let name = old.file.with_extension("");
    let name = name.file_name().unwrap_or_default().to_string_lossy();
    let thumb = meta_dir(&dir).join(format!("{name}.jpg"));
    let thumb = thumbnail(&old.file, seconds, &thumb).is_ok().then_some(thumb);
    let clip = Clip { thumb, seconds, tracks, created: chrono::Local::now().to_rfc3339(), ..old };
    // From here on the clip is on disk, so a problem with its details must not save the new part a second time.
    let details = meta_dir(&dir).join(format!("{name}.json"));
    let _ = serde_json::to_vec_pretty(&clip).map_err(std::io::Error::from).and_then(|b| fs::write(details, b));
    Ok(clip)
}

/// Continues a sound file from sample `at`.
pub(crate) fn put(file: &Path, at: i64, pcm: &[f32]) -> Result<()> {
    let mut w = BufWriter::with_capacity(1 << 18, cut(file, at as u64 * 4)?);
    for s in pcm {
        w.write_all(&sample(*s))?;
    }
    w.flush()?;
    Ok(())
}

/// A sound file from sample `at`.
fn get(file: &Path, at: i64) -> Result<Vec<f32>> {
    let mut f = patient(|| File::open(file))?;
    f.seek(SeekFrom::Start(at as u64 * 4))?;
    let mut b = vec![];
    f.read_to_end(&mut b)?;
    Ok(b.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32767.0).collect())
}

/// Removes the noise from sample `seam` on, and leaves what was already cleaned.
fn clean_from(mic: &Path, out: &Path, seam: i64, percent: u32) -> Result<()> {
    const FADE: i64 = RATE / 100;
    // The noise remover needs a moment to get to know the room.
    let from = (seam - 3 * RATE).max(0);
    let new = crate::denoise::clean(&get(mic, from)?, percent, &false.into())?;
    let fade = FADE.min(seam);
    let mut tail = new[((seam - fade - from) * 2) as usize..].to_vec();
    if fade > 0 && out.exists() {
        let old = get(out, seam - fade)?;
        for (i, (n, o)) in tail.iter_mut().zip(&old).take(fade as usize * 2).enumerate() {
            let k = (i / 2) as f32 / fade as f32;
            *n = *n * k + o * (1.0 - k);
        }
    }
    put(out, seam - fade, &tail)
}

/// Adds sound files together, a piece at a time. The whole is lowered rather than distorted
/// when several loud programs overlap.
fn mix_down(parts: &[&Path], out: &Path) -> Result<()> {
    let pass = |each: &mut dyn FnMut(&[i32]) -> std::io::Result<()>| -> Result<()> {
        let mut files = parts.iter().map(|p| Ok(BufReader::with_capacity(1 << 16, patient(|| File::open(p))?))).collect::<std::io::Result<Vec<_>>>()?;
        let len = fs::metadata(parts[0])?.len() as usize / 2;
        let (mut raw, mut done) = (vec![0u8; 1 << 16], 0);
        while done < len {
            let n = (len - done).min(raw.len() / 2);
            let mut sum = vec![0i32; n];
            for f in &mut files {
                f.read_exact(&mut raw[..n * 2])?;
                sum.iter_mut().zip(raw.chunks_exact(2)).for_each(|(s, b)| *s += i16::from_le_bytes([b[0], b[1]]) as i32);
            }
            each(&sum)?;
            done += n;
        }
        Ok(())
    };
    let mut peak = 32767;
    pass(&mut |s| {
        peak = s.iter().fold(peak, |m, v| m.max(v.abs()));
        Ok(())
    })?;
    let mut w = BufWriter::with_capacity(1 << 18, cut(out, 0)?);
    pass(&mut |s| s.iter().try_for_each(|v| w.write_all(&((*v as i64 * 32767 / peak as i64) as i16).to_le_bytes())))?;
    w.flush()?;
    Ok(())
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ring::{Chunk, Packet, Track};

    const FPS: i64 = 30;
    /// Frames don't arrive exactly on time.
    fn time(i: i64) -> i64 {
        7 * SEC + i * SEC / FPS + i * 7919 % 9000
    }

    pub(crate) struct World {
        pub(crate) sh: Shared,
        /// Changing sound instead of steady tones.
        pub(crate) talk: bool,
        pub(crate) mute: bool,
        frames: Vec<Vec<u8>>,
        shown: i64,
        heard: i64,
    }
    impl World {
        /// A recorder with a moving test picture, saving to its own folder.
        pub(crate) fn new(name: &str, combine: bool) -> Self {
            Self::showing(name, combine, "testsrc2")
        }
        pub(crate) fn showing(name: &str, combine: bool, picture: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("hindsight-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let raw = dir.join("source.h264");
            let a = format!("-f lavfi -i {picture}=s=320x180:r={FPS}:d=40 -c:v libopenh264 -slices 1 -b:v 1M -g {FPS} -f h264");
            let mut a: Vec<std::ffi::OsString> = a.split(' ').map(Into::into).collect();
            a.push(raw.clone().into());
            ffmpeg(&a).unwrap();
            // One packet per picture, with its headers in front.
            let (mut frames, mut now) = (vec![], vec![]);
            for n in mkv::nals(&fs::read(&raw).unwrap()) {
                now.extend([0, 0, 0, 1]);
                now.extend(n);
                if [1, 5].contains(&(n[0] & 31)) {
                    frames.push(std::mem::take(&mut now));
                }
            }
            assert_eq!(frames.len() as i64, 40 * FPS);
            fs::remove_file(raw).unwrap();
            let cfg = Config { clips_dir: dir, combine, buffer_secs: 10, ..Default::default() };
            let sh = Shared::new(cfg, false);
            sh.video.lock().reset(FPS as u32, (320, 180), vec![]);
            Self { sh, talk: false, mute: false, frames, shown: 0, heard: 0 }
        }

        /// Records up to this many seconds. Sound arrives 30 ms late, in jittery pieces.
        pub(crate) fn record(&mut self, seconds: i64) {
            while self.shown < seconds * FPS {
                let i = self.shown;
                self.sh.video.lock().push(Packet { time: time(i), key: i % FPS == 0, data: self.frames[i as usize].clone() }, 11 * SEC);
                self.shown += 1;
            }
            while self.heard < seconds * 100 - 3 {
                let i = self.heard;
                let at = 7 * SEC + i * SEC / 100 + i * 7907 % 60_000;
                let mut a = self.sh.audio.lock();
                // The game plays all the time, the voice only from second 14 to 22, music only until 9.
                for (id, kind, from, to, hz) in [("game", Kind::Game, 0, 99, 220.0), ("voice", Kind::Discord, 14, 22, 500.0), ("music", Kind::App, 0, 9, 900.0)] {
                    if (from * 100..to * 100).contains(&i) && !self.mute {
                        a.tracks.entry(id.into()).or_insert_with(|| Track { name: id.into(), kind, chunks: Default::default(), level: 0.0, level_at: 0 });
                        let noise = |k: i64| {
                            let x = ((i * 480 + k) as u64).wrapping_add(id.len() as u64 * 999_983).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                            let x = (x ^ x >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                            ((x ^ x >> 27) >> 50) as i16 - 8192
                        };
                        let data = (0..480).flat_map(|k| if self.talk { [noise(k / 8 * 8); 2] } else { [((((i * 480 + k) as f64 * hz * std::f64::consts::TAU / 48_000.0).sin()) * 9000.0) as i16; 2] }).collect();
                        a.push(id, Chunk { time: at, source: 1, data }, 13 * SEC);
                    }
                }
                self.heard += 1;
            }
        }

        pub(crate) fn clips(&self) -> usize {
            fs::read_dir(&self.sh.config.lock().clips_dir).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "mp4")).count()
        }
    }
    impl Drop for World {
        fn drop(&mut self) {
            self.sh.last.lock().take();
            let _ = fs::remove_dir_all(&self.sh.config.lock().clips_dir);
        }
    }

    fn output(file: &Path, args: &str) -> String {
        let o = Command::new(tool("ffmpeg")).args(["-v", "error", "-i"]).arg(file).args(args.split(' ')).output().unwrap();
        assert!(o.status.success() && o.stderr.is_empty(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    }
    /// Time in 1/90000 s and a fingerprint of every decoded picture.
    pub(crate) fn pictures(file: &Path) -> Vec<(i64, String)> {
        let t = output(file, "-map 0:v -fps_mode passthrough -enc_time_base 1:90000 -f framemd5 -");
        t.lines().filter(|l| !l.starts_with('#')).map(|l| l.split(',').map(str::trim).collect::<Vec<_>>()).map(|f| (f[2].parse().unwrap(), f[5].to_string())).collect()
    }

    /// Two or more overlapping clips must equal one long recording, picture by picture and sample by sample.
    #[test]
    fn overlapping_clips_become_one() {
        let mut w = World::new("overlap", true);
        w.record(12);
        let (a, joined) = save(&w.sh).unwrap();
        assert!(!joined);
        w.record(18);
        let (b, joined) = save(&w.sh).unwrap();
        assert!(joined && b.file == a.file && b.title == a.title);
        w.record(25);
        let (c, joined) = save(&w.sh).unwrap();
        assert!(joined && w.clips() == 1);

        // The first clip began on the keyframe at second 1.
        let shown = pictures(&c.file);
        assert_eq!(shown.len() as i64, 24 * FPS);
        let source = w.sh.config.lock().clips_dir.join("all.mkv");
        let all: Vec<_> = (FPS..25 * FPS).map(|i| (time(i) - time(FPS), i % FPS == 0, w.frames[i as usize].as_slice())).collect();
        mkv::write(&mut File::create(&source).unwrap(), (320, 180), FPS as u32, &[], &all).unwrap();
        for (i, (got, want)) in shown.iter().zip(pictures(&source)).enumerate() {
            assert_eq!(got.1, want.1, "picture {i}");
            let due = (time(i as i64 + FPS) - time(FPS)) * 9 / 1000;
            assert!((got.0 - due).abs() <= 10, "picture {i} at {} instead of {due}", got.0);
        }

        let names: Vec<_> = c.tracks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["game", "voice", "music"]);
        // The kept sound is what one long recording would have given: a wave without a single jump.
        let last = w.sh.last.lock();
        let last = last.as_ref().unwrap();
        let len = (last.end - last.start) * RATE / SEC;
        for t in &last.tracks {
            let pcm = get(&t.file, 0).unwrap();
            assert_eq!(pcm.len() as i64, len * 2);
            let (from, to, hz) = match t.name.as_str() {
                "game" => (0.1, 23.9, 220.0),
                "voice" => (13.1, 20.9, 500.0),
                _ => (0.1, 7.9, 900.0f64),
            };
            let steepest = (hz * std::f64::consts::TAU / 48_000.0 * 9000.0 / 32767.0) as f32 * 1.02 + 0.0001;
            let part = &pcm[(from * 96_000.0) as usize / 2 * 2..(to * 96_000.0) as usize / 2 * 2];
            for (i, p) in part.chunks_exact(2).zip(part[2..].chunks_exact(2)).enumerate() {
                assert!((p.0[0] - p.1[0]).abs() <= steepest, "{} jumps at {:.4} s", t.name, from + i as f64 / 48_000.0);
            }
            assert!(part.chunks(960).all(|c| c.iter().any(|s| s.abs() > 0.2)), "{} has a hole", t.name);
        }
        // And it survives into the file, for the combined track and each program.
        for i in 0..4 {
            let d = decode(&c.file, i).unwrap();
            assert!((d.len() as i64 / 2 - len).abs() < 2048, "{} {len}", d.len() / 2);
        }
        let on_disk: Clip = serde_json::from_slice(&fs::read(meta_dir(c.file.parent().unwrap()).join(c.file.with_extension("json").file_name().unwrap())).unwrap()).unwrap();
        assert!((on_disk.seconds - c.seconds).abs() < 1e-6 && (c.seconds - 24.0).abs() < 0.01);
    }

    #[test]
    fn microphone_is_cleaned_across_the_join() {
        let mut w = World::new("overlap-mic", true);
        w.sh.config.lock().clean_mic = true;
        let mut r = 9u32;
        let mut hiss = |w: &World, from: i64, to: i64| {
            for i in from * 100..to * 100 {
                let data = (0..960)
                    .map(|_| {
                        r ^= r << 13;
                        r ^= r >> 17;
                        r ^= r << 5;
                        ((r as f32 / u32::MAX as f32 - 0.5) * 3000.0) as i16
                    })
                    .collect();
                let mut a = w.sh.audio.lock();
                a.tracks.entry("mic".into()).or_insert_with(|| Track { name: "Microphone".into(), kind: Kind::Mic, chunks: Default::default(), level: 0.0, level_at: 0 });
                a.push("mic", Chunk { time: 7 * SEC + i * SEC / 100, source: 5, data }, 13 * SEC);
            }
        };
        hiss(&w, 0, 12);
        w.record(12);
        save(&w.sh).unwrap();
        w.sh.config.lock().clean_mic = false; // the clip keeps the way it began
        hiss(&w, 12, 17);
        w.record(17);
        let (c, joined) = save(&w.sh).unwrap();
        assert!(joined && c.tracks.iter().any(|t| t.kind == Kind::Mic && t.cleaned));
        let last = w.sh.last.lock();
        let dir = &last.as_ref().unwrap().dir.0;
        let pcm = get(&dir.join("clean.pcm"), 0).unwrap();
        // Quiet everywhere, so also where the parts meet. The hiss itself is at 0.026.
        for (i, c) in pcm.chunks(9600).enumerate().skip(10) {
            let loud = (c.iter().map(|s| s * s).sum::<f32>() / c.len() as f32).sqrt();
            assert!(loud < 0.004, "{loud} at {:.1} s", i as f32 / 10.0);
        }
    }

    #[test]
    fn other_clips_stay_apart() {
        // Switched off.
        let mut w = World::new("overlap-off", false);
        w.record(12);
        save(&w.sh).unwrap();
        w.record(15);
        assert!(!save(&w.sh).unwrap().1 && w.clips() == 2);
        assert!(w.sh.last.lock().is_none());

        // Too late to overlap.
        let mut w = World::new("overlap-apart", true);
        w.record(12);
        let (a, _) = save(&w.sh).unwrap();
        forget_old(&w.sh);
        assert!(w.sh.last.lock().is_some());
        w.record(24);
        forget_old(&w.sh);
        assert!(w.sh.last.lock().is_none());
        let (b, joined) = save(&w.sh).unwrap();
        assert!(!joined && w.clips() == 2);
        // Being edited, also as part of another clip.
        w.record(26);
        let edit = meta_dir(b.file.parent().unwrap()).join(a.file.with_extension("edit").file_name().unwrap());
        fs::write(&edit, serde_json::json!({ "edit": { "segments": [{ "file": b.file }] } }).to_string()).unwrap();
        let (c, joined) = save(&w.sh).unwrap();
        assert!(!joined && w.clips() == 3);
        fs::remove_file(edit).unwrap();
        // Being read by another program. Nothing may be lost.
        w.record(28);
        let before = fs::read(&c.file).unwrap();
        let held = { use std::os::windows::fs::OpenOptionsExt; File::options().read(true).share_mode(1).open(&c.file).unwrap() };
        let (d, joined) = save(&w.sh).unwrap();
        drop(held);
        assert!(!joined && w.clips() == 4 && fs::read(&c.file).unwrap() == before);
        // A scanner looking at every file for a moment is no reason to give up.
        w.record(29);
        let files: Vec<_> = {
            let l = w.sh.last.lock();
            let l = l.as_ref().unwrap();
            fs::read_dir(&l.dir.0).unwrap().flatten().map(|e| e.path()).chain([l.clip.file.clone()]).collect()
        };
        assert!(files.len() >= 3);
        let held: Vec<_> = files.iter().map(|p| { use std::os::windows::fs::OpenOptionsExt; File::options().read(true).share_mode(0).open(p).unwrap() }).collect();
        let scan = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(700));
            drop(held);
        });
        let (d2, joined) = save(&w.sh).unwrap();
        scan.join().unwrap();
        assert!(joined && d2.file == d.file && w.clips() == 4);
        // Deleted by the user.
        fs::remove_file(&d.file).unwrap();
        w.record(30);
        assert!(!save(&w.sh).unwrap().1 && w.clips() == 4);
        // Nothing is left behind.
        w.sh.last.lock().take();
        let left = fs::read_dir(meta_dir(a.file.parent().unwrap())).unwrap().flatten().filter(|e| e.path().is_dir()).count();
        assert_eq!(left, 0);
    }
}
