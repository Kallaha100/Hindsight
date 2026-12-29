//! Joins clips that were saved earlier and overlap. The recorder adds overlapping clips together as they are
//! saved (see `save.rs`); this is for clips from before that, or saved with it switched off.
//!
//! Overlapping clips hold the very same encoded pictures, so those show where one continues the other. A still
//! picture looks the same at many places, though. Then the sound has to decide, and if it can't, nothing is joined.
use crate::denoise::clean;
use crate::ring::{Places, RATE, SEC};
use crate::save::{decode, ffmpeg, in_use, meta_dir, mux, put, thumbnail, Clip, Kept, Temp, LONGEST};
use crate::{mkv, save::safe_name};
use anyhow::{bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// How far the times in the clips' details can be off, in seconds. They were noted after saving.
const SLACK: f64 = 15.0;
/// Sounds of the same moment can sit this far apart in two clips, in samples.
const DRIFT: i64 = RATE / 20;

#[derive(Default, Debug, serde::Serialize)]
pub struct Report {
    /// The new clips, and the ones each was made from.
    pub made: Vec<(Clip, Vec<PathBuf>)>,
    /// Clips that could overlap another but belong to an unfinished edit or the compilation.
    pub editing: usize,
    /// Pairs that may overlap, but without proof.
    pub unsure: usize,
}

struct Packet {
    /// 100 ns from the start of the clip.
    time: i64,
    size: usize,
    hash: String,
}

/// When a clip began and ended, in seconds. Only roughly right.
fn when(c: &Clip) -> Option<(f64, f64)> {
    let end = chrono::DateTime::parse_from_rfc3339(&c.created).ok()?.timestamp_millis() as f64 / 1000.0;
    Some((end - c.seconds, end))
}

fn near(a: &Clip, b: &Clip) -> bool {
    let (Some(x), Some(y)) = (when(a), when(b)) else { return false };
    y.0 < x.1 + SLACK && (a.width, a.height, a.fps) == (b.width, b.height, b.fps)
}

/// Finds overlapping clips and makes one clip of each group. The originals are left for the caller to remove.
pub fn run(dir: &Path, clips: &[Clip], cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<Report> {
    let mut report = Report::default();
    // An edited clip was encoded again, so it can't continue a recording.
    let mut all: Vec<&Clip> = clips.iter().filter(|c| c.made_from.is_empty() && !c.title.ends_with(" edited") && when(c).is_some()).collect();
    all.sort_by(|a, b| when(a).partial_cmp(&when(b)).unwrap_or(std::cmp::Ordering::Equal));
    let busy: HashSet<&PathBuf> = all.iter().filter(|c| in_use(&c.file, dir)).map(|c| &c.file).collect();
    report.editing = (0..all.len()).filter(|&i| busy.contains(&all[i].file) && (i > 0 && near(all[i - 1], all[i]) || i + 1 < all.len() && near(all[i], all[i + 1]))).count();
    all.retain(|c| !busy.contains(&c.file));

    let tmp = Temp(meta_dir(dir).join(format!("tmp-{}", chrono::Local::now().timestamp_micros())));
    fs::create_dir_all(&tmp.0)?;
    let mut i = 0;
    while i < all.len() {
        // Each clip with where it begins in the combined one.
        let mut group = vec![(all[i], 0i64)];
        let mut listed: Option<Vec<Packet>> = None;
        while let Some(next) = all.get(i + 1).filter(|n| near(all[i], n)) {
            if cancel.load(Relaxed) {
                bail!("Cancelled");
            }
            progress(i as f64 / all.len() as f64);
            let a = match listed.take() {
                Some(a) => a,
                None => packets(&all[i].file, None)?,
            };
            let b = packets(&next.file, None)?;
            match meet(all[i], &a, next, &b)? {
                Meet::At(k) => {
                    let at = group.last().map_or(0, |g| g.1) + a[k].time;
                    if at + (next.seconds * SEC as f64) as i64 > LONGEST {
                        break;
                    }
                    group.push((next, at));
                }
                Meet::No => break,
                Meet::Unsure => {
                    report.unsure += 1;
                    break;
                }
            }
            listed = Some(b);
            i += 1;
        }
        i += 1;
        if group.len() > 1 {
            let clip = join(dir, &tmp.0, &group, cancel)?;
            report.made.push((clip, group.iter().map(|g| g.0.file.clone()).collect()));
        }
    }
    progress(1.0);
    Ok(report)
}

/// All pictures of a clip as they are in the file. Writes them to `raw` too, one after the other.
fn packets(file: &Path, raw: Option<&Path>) -> Result<Vec<Packet>> {
    let list = Temp(meta_dir(file.parent().context("Not a clip")?).join(format!("tmp-list-{}", chrono::Local::now().timestamp_micros())));
    fs::create_dir_all(&list.0)?;
    let txt = list.0.join("list");
    let copy = ["-map", "0:v:0", "-c", "copy", "-bsf:v", "h264_mp4toannexb"].map(Into::into);
    let mut a: Vec<std::ffi::OsString> = vec!["-i".into(), file.into()];
    a.extend(copy.clone());
    a.extend(["-f".into(), "framemd5".into(), txt.clone().into()]);
    if let Some(r) = raw {
        a.extend(copy);
        a.extend(["-f".into(), "h264".into(), r.into()]);
    }
    ffmpeg(&a)?;
    let text = fs::read_to_string(txt)?;
    let base = text.lines().find_map(|l| l.strip_prefix("#tb 0: ")).and_then(|t| t.split_once('/')).context("no time base")?;
    let (n, d): (i64, i64) = (base.0.trim().parse()?, base.1.trim().parse()?);
    let v = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| {
        let f: Vec<&str> = l.split(',').map(str::trim).collect();
        if f.len() < 6 {
            bail!("unreadable list of pictures");
        }
        Ok(Packet { time: f[2].parse::<i64>()? * SEC * n / d, size: f[4].parse()?, hash: f[5].into() })
    });
    let v = v.collect::<Result<Vec<_>>>()?;
    if v.is_empty() {
        bail!("no pictures in {}", file.display());
    }
    Ok(v)
}

#[derive(Debug, PartialEq)]
enum Meet {
    /// The second clip begins at this picture of the first.
    At(usize),
    No,
    Unsure,
}

fn meet(a: &Clip, pa: &[Packet], b: &Clip, pb: &[Packet]) -> Result<Meet> {
    let (Some(x), Some(y)) = (when(a), when(b)) else { return Ok(Meet::No) };
    // Every place where the rest of the first clip is the beginning of the second.
    let places: Vec<usize> = (1..pa.len())
        .filter(|&i| pa.len() - i < pb.len() && pa[i..].iter().zip(pb).all(|(p, q)| p.hash == q.hash))
        .filter(|&i| (pa[i].time as f64 / SEC as f64 - (y.0 - x.0)).abs() < SLACK)
        .collect();
    if places.is_empty() {
        return Ok(Meet::No);
    }
    let sounds: Vec<(Vec<f32>, Vec<f32>)> = (a.tracks.iter())
        .filter_map(|t| Some((t, b.tracks.iter().find(|u| u.id == t.id)?)))
        .map(|(t, u)| Ok((small(&decode(&a.file, t.stream)?), small(&decode(&b.file, u.stream)?))))
        .collect::<Result<_>>()?;
    let mut alike: Vec<(Option<f64>, usize)> = places.iter().map(|&i| (likeness(&sounds, pa[i].time), i)).collect();
    alike.sort_by(|p, q| q.0.partial_cmp(&p.0).unwrap_or(std::cmp::Ordering::Equal));
    let best = alike[0];
    let second = alike.get(1).and_then(|s| s.0).unwrap_or(0.0);
    if let Some(r) = best.0 {
        // A steady hum fits anywhere, so the sound also has to fit in only one way.
        let other = second.max(elsewhere(&sounds, pa[best.1].time));
        if r > 0.9 && r - other > 0.1 || r > 0.7 && r - other > 0.3 {
            return Ok(Meet::At(best.1));
        }
    }
    // Otherwise the pictures must prove it: enough of them that exist only once.
    let i = places[0];
    let mut count: HashMap<&str, usize> = HashMap::new();
    for p in pa[..i].iter().chain(pb) {
        *count.entry(&p.hash).or_default() += 1;
    }
    let moving = pa[i..].iter().filter(|p| p.size > 200 && count[p.hash.as_str()] == 1).count();
    if places.len() == 1 && moving >= 10 && best.0.is_none_or(|r| r > 0.5) {
        return Ok(Meet::At(i));
    }
    // Clearly different sound means that only the pictures look alike.
    Ok(if best.0.is_some_and(|r| r < 0.5) { Meet::No } else { Meet::Unsure })
}

const SMALL: i64 = 8000;
/// One channel at 8 kHz: enough to compare.
fn small(pcm: &[f32]) -> Vec<f32> {
    pcm.chunks_exact(12).map(|c| c.iter().sum::<f32>() / 12.0).collect()
}

/// How alike the sound is if the second clip begins at `time` of the first: 1 is the same, nothing is silence.
fn likeness(sounds: &[(Vec<f32>, Vec<f32>)], time: i64) -> Option<f64> {
    let (mut same, mut all) = (0.0, 0.0);
    for (a, b) in sounds {
        let at = (time * SMALL / SEC) as usize;
        // The end of a clip can miss sound that was still on its way.
        let end = a.len().saturating_sub(SMALL as usize / 2);
        let (_, dot, power) = slide(a.get(at..end).unwrap_or_default(), b, DRIFT * SMALL / RATE, 10 * SMALL as usize);
        same += dot;
        all += power;
    }
    (all > 1e-3).then(|| same / all)
}

/// The best likeness at other times nearby.
fn elsewhere(sounds: &[(Vec<f32>, Vec<f32>)], time: i64) -> f64 {
    [-7, -5, -3, 3, 5, 7].iter().map(|k| time + k * SEC / 10).filter(|t| *t > 0).filter_map(|t| likeness(sounds, t)).fold(0.0, f64::max)
}

/// Finds how many samples later than expected `b` is in `a`. Also returns how much of the sound is shared,
/// and how much that could have been.
fn slide(a: &[f32], b: &[f32], reach: i64, most: usize) -> (i64, f64, f64) {
    let len = a.len().min(b.len()).min(most + 2 * reach as usize);
    if len as i64 <= 4 * reach {
        return (0, 0.0, 0.0);
    }
    let b = &b[reach as usize..len - reach as usize];
    let power = |s: &[f32]| s.iter().map(|v| (v * v) as f64).sum::<f64>();
    let pb = power(b);
    let mut best = (0, 0.0, (power(&a[reach as usize..][..b.len()]) * pb).sqrt());
    for lag in -reach..=reach {
        let a = &a[(reach + lag) as usize..][..b.len()];
        // In pieces, so that it can use the processor's wide instructions.
        let mut sums = [0f32; 16];
        let mut dot = 0f64;
        for (x, y) in a.chunks(4096).zip(b.chunks(4096)) {
            for (x, y) in x.chunks_exact(16).zip(y.chunks_exact(16)) {
                (0..16).for_each(|i| sums[i] += x[i] * y[i]);
            }
            dot += std::mem::take(&mut sums).iter().map(|s| *s as f64).sum::<f64>();
        }
        if dot > best.1 {
            best = (lag, dot, (power(a) * pb).sqrt());
        }
    }
    best
}

/// Adds the sound of the next clip, which begins at sample `at`, to what is there already.
fn continue_sound(sound: &mut Vec<f32>, at: usize, end: usize, next: &[f32]) {
    const FADE: usize = RATE as usize / 50;
    // Decoded sound can be a few samples shorter than the clip.
    let end = end.min(sound.len() / 2);
    let len = end.saturating_sub(at); // of the overlap
    let shared = |s: &[f32]| s.get(at * 2..end * 2).map(small).unwrap_or_default();
    let (a, b) = (shared(sound), small(&next[..next.len().min(len * 2)]));
    let (coarse, dot, power) = slide(&a, &b, DRIFT * SMALL / RATE, 10 * SMALL as usize);
    let mut lag = 0i64;
    if power > 1e-4 && dot / power > 0.5 {
        // To the exact sample.
        let mono = |s: &[f32]| s.chunks_exact(2).map(|c| c[0] + c[1]).collect::<Vec<_>>();
        let c = coarse * RATE / SMALL;
        let from = (at as i64 + c).max(0) as usize;
        let skip = (from as i64 - at as i64 - c) as usize;
        let n = (3 * RATE as usize).min(len.saturating_sub(DRIFT as usize));
        let fine = slide(&mono(sound.get(from * 2..(from + n).min(end) * 2).unwrap_or_default()), &mono(next.get(skip * 2..(skip + n) * 2).unwrap_or_default()), 12, n);
        lag = c + fine.0;
    }
    // Change over where it is quietest, clear of the end of the first clip.
    let first = DRIFT as usize + FADE;
    let last = len.saturating_sub(RATE as usize / 2 + FADE).min(3 * RATE as usize);
    let loud = |n: usize| next.get(n * 2..(n + FADE) * 2).map_or(0.0, |s| s.iter().map(|v| v * v).sum::<f32>());
    let n = (first..last).step_by(FADE / 2).min_by(|x, y| loud(*x).total_cmp(&loud(*y))).unwrap_or(len / 2);
    let put = ((at + n) as i64 + lag).max(0) as usize;
    sound.resize(sound.len().max((put + FADE) * 2), 0.0);
    sound.truncate((put + FADE) * 2);
    for i in 0..FADE * 2 {
        let k = (i / 2) as f32 / FADE as f32;
        let new = next.get(n * 2 + i).copied().unwrap_or(0.0);
        sound[put * 2 + i] = sound[put * 2 + i] * (1.0 - k) + new * k;
    }
    sound.extend(next.get((n + FADE) * 2..).unwrap_or_default());
}

fn join(dir: &Path, tmp: &Path, group: &[(&Clip, i64)], cancel: &AtomicBool) -> Result<Clip> {
    let samples = |t: i64| (t * RATE / SEC) as usize;
    let length = |c: &Clip| (c.seconds * SEC as f64) as i64;
    let (first, (last, last_at)) = (group[0].0, group[group.len() - 1]);
    let total = last_at + length(last);

    // Pictures: each clip up to where the next one begins, without encoding anything again.
    let picture = tmp.join("v.mkv");
    let raw = tmp.join("v.h264");
    let mut out = BufWriter::with_capacity(1 << 20, File::create(&picture)?);
    let mut expected = vec![];
    for (n, (c, at)) in group.iter().enumerate() {
        let until = group.get(n + 1).map_or(i64::MAX, |g| g.1 - at);
        let list = packets(&c.file, Some(&raw))?;
        let mut data = BufReader::with_capacity(1 << 20, File::open(&raw)?);
        let mut held: Vec<(i64, bool, Vec<u8>)> = vec![];
        let mut write = |held: &mut Vec<(i64, bool, Vec<u8>)>, begin: bool| -> Result<()> {
            let refs: Vec<_> = held.iter().map(|(t, k, d)| (*t, *k, d.as_slice())).collect();
            if begin {
                mkv::start(&mut out, (c.width, c.height), c.fps, &[], &refs)?;
            }
            mkv::append(&mut out, &refs)?;
            held.clear();
            Ok(())
        };
        let mut begin = n == 0;
        for p in list.into_iter().take_while(|p| p.time < until) {
            let mut d = vec![0; p.size];
            data.read_exact(&mut d)?;
            let key = mkv::nals(&d).iter().any(|n| n[0] & 31 == 5);
            if key && !held.is_empty() {
                write(&mut held, std::mem::take(&mut begin))?;
            }
            held.push((at + p.time, key, d));
            expected.push(p.hash);
        }
        write(&mut held, begin)?;
        if cancel.load(Relaxed) {
            bail!("Cancelled");
        }
    }
    out.flush()?;
    drop(out);
    fs::remove_file(&raw)?;

    // Sound: one track after the other.
    let mut tracks: Vec<Kept> = vec![];
    let mut cleaned = None;
    for t in group.iter().flat_map(|g| &g.0.tracks) {
        if tracks.iter().any(|k| k.id == t.id) {
            continue;
        }
        let mut sound: Vec<f32> = vec![];
        for (n, (c, at)) in group.iter().enumerate() {
            let own = match c.tracks.iter().find(|u| u.id == t.id) {
                Some(u) => decode(&c.file, u.stream)?,
                None => vec![0.0; samples(length(c)) * 2],
            };
            if n == 0 {
                sound = own;
            } else {
                let end = samples(group[n - 1].1 + length(group[n - 1].0));
                continue_sound(&mut sound, samples(*at), end, &own);
            }
        }
        sound.resize(samples(total) * 2, 0.0);
        let file = tmp.join(format!("a{}.pcm", tracks.len()));
        put(&file, 0, &sound)?;
        // The combined track has the microphone cleaned if any of the clips did.
        if let Some(u) = group.iter().flat_map(|g| &g.0.tracks).find(|u| u.id == t.id && u.cleaned) {
            let quiet = tmp.join("clean.pcm");
            put(&quiet, 0, &clean(&sound, u.clean_percent, cancel)?)?;
            cleaned = Some((t.id.clone(), quiet, u.clean_percent));
        }
        tracks.push(Kept { id: t.id.clone(), name: t.name.clone(), kind: t.kind, file, places: Places::new() });
        if cancel.load(Relaxed) {
            bail!("Cancelled");
        }
    }
    tracks.sort_by(|a, b| (a.kind, &a.name).cmp(&(b.kind, &b.name)));
    let quiet = cleaned.as_ref().and_then(|(id, f, p)| Some((tracks.iter().position(|t| t.id == *id)?, f.as_path(), *p)));
    let (part, infos) = mux(tmp, &picture, &tracks, quiet)?;

    // The originals go after this, so be certain that nothing is missing.
    let got = packets(&part, Some(&raw)).map(|l| l.into_iter().map(|p| p.hash).collect::<Vec<_>>());
    let _ = fs::remove_file(&raw);
    // The first picture of each later clip may carry its headers twice or once, so compare the count and the rest.
    if got.as_ref().map(|g| g.len()).unwrap_or(0) != expected.len() || got?.iter().zip(&expected).filter(|(a, b)| a != b).count() >= group.len() {
        bail!("The combined clip was not complete, so nothing was changed");
    }

    let stem = safe_name(&format!("{} combined", first.file.file_stem().unwrap_or_default().to_string_lossy()));
    let name = (1..).map(|n| if n == 1 { stem.clone() } else { format!("{stem} ({n})") }).find(|n| !dir.join(format!("{n}.mp4")).exists()).unwrap_or(stem);
    let file = dir.join(format!("{name}.mp4"));
    fs::rename(part, &file)?;
    let seconds = total as f64 / SEC as f64;
    let thumb = meta_dir(dir).join(format!("{name}.jpg"));
    let thumb = thumbnail(&file, seconds, &thumb).is_ok().then_some(thumb);
    let clip = Clip { file, thumb, seconds, tracks: infos, created: last.created.clone(), ..first.clone() };
    fs::write(meta_dir(dir).join(format!("{name}.json")), serde_json::to_vec_pretty(&clip)?)?;
    Ok(clip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::save::tests::{pictures, World};
    use crate::save::save;

    /// Saves at these seconds. Gives the clips the times they would have had.
    fn saved(w: &mut World, at: &[i64]) -> (PathBuf, Vec<Clip>) {
        let clips = at.iter().map(|&t| {
            w.record(t);
            let mut c = save(&w.sh).unwrap().0;
            // Noted a different while after each clip ended.
            c.created = (chrono::DateTime::from_timestamp(1_800_000_000 + t + t % 4, 0).unwrap()).to_rfc3339();
            c
        });
        let clips = clips.collect();
        let dir = w.sh.config.lock().clips_dir.clone();
        (dir, clips)
    }
    fn go(dir: &Path, clips: &[Clip]) -> Report {
        run(dir, clips, &false.into(), &|_| {}).unwrap()
    }

    fn check(w: &mut World) {
        let (dir, clips) = saved(w, &[12, 18, 25]);
        let r = go(&dir, &clips);
        assert_eq!((r.made.len(), r.unsure, r.editing), (1, 0, 0));
        let (c, from) = &r.made[0];
        assert_eq!(from.len(), 3);
        assert!((c.seconds - 24.0).abs() < 0.01, "{}", c.seconds);
        // Pictures: evenly spaced, and the same as in the clips.
        let all = pictures(&c.file);
        assert_eq!(all.len(), 24 * 30);
        assert!(all.windows(2).all(|p| (p[1].0 - p[0].0 - 3000).abs() < 100));
        let (a, z) = (pictures(&clips[0].file), pictures(&clips[2].file));
        assert!(a.iter().zip(&all).all(|(p, q)| p.1 == q.1) && z.iter().rev().zip(all.iter().rev()).all(|(p, q)| p.1 == q.1));
        // Sound: every moment matches the clip it came from, including around the changes.
        for t in &c.tracks {
            let got = decode(&c.file, t.stream).unwrap();
            assert!((got.len() as i64 / 2 - 24 * RATE).abs() < 2048);
            for (n, clip) in clips.iter().enumerate() {
                let Some(u) = clip.tracks.iter().find(|u| u.id == t.id) else { continue };
                let own = decode(&clip.file, u.stream).unwrap();
                let at = [0, 6, 13][n] * RATE as usize;
                for s in (1..(clip.seconds as usize - 1) * 5).map(|k| k * RATE as usize / 5) {
                    let (x, y) = (&got[(at + s) * 2..][..19_200], &own[s * 2..][..19_200]);
                    if y.chunks(960).any(|c| c.iter().all(|v| v.abs() < 0.05)) {
                        continue;
                    }
                    let (_, dot, power) = slide(x, y, 1000, 19_200);
                    assert!(dot / power > 0.97, "{} of clip {n} at {:.1} s: {:.3}", t.name, s as f64 / RATE as f64, dot / power);
                }
            }
        }
    }

    #[test]
    fn older_clips_combine() {
        check(&mut World::new("older", false));
    }

    #[test]
    fn still_picture_is_placed_by_its_sound() {
        let mut w = World::showing("still", false, "smptebars");
        w.talk = true;
        check(&mut w);
    }

    #[test]
    fn nothing_is_joined_without_proof() {
        // A still picture with no sound, and one with a steady tone.
        for mute in [true, false] {
            let mut w = World::showing(&format!("proof-{mute}"), false, "smptebars");
            w.mute = mute;
            let (dir, clips) = saved(&mut w, &[23, 28]);
            let r = go(&dir, &clips);
            assert_eq!((r.made.len(), w.clips()), (0, 2), "mute {mute}");
        }
        // The same still picture with other sound: saved too late to overlap.
        let mut w = World::showing("proof-late", false, "smptebars");
        w.talk = true;
        let (dir, clips) = saved(&mut w, &[12, 24]);
        assert_eq!((go(&dir, &clips).made.len(), w.clips()), (0, 2));
        // One belongs to an unfinished edit.
        let mut w = World::new("proof-edit", false);
        let (dir, clips) = saved(&mut w, &[12, 18]);
        fs::write(meta_dir(&dir).join(clips[0].file.with_extension("edit").file_name().unwrap()), "{}").unwrap();
        let r = go(&dir, &clips);
        assert_eq!((r.made.len(), r.editing, w.clips()), (0, 1, 2));
        assert_eq!(fs::read_dir(meta_dir(&dir)).unwrap().flatten().filter(|e| e.path().is_dir()).count(), 0);
    }
}
