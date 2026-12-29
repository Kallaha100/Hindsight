//! Turns speech into subtitles with Whisper, on this PC. Nothing is sent anywhere.
//!
//! Silence is taken out first, so only speech costs time, and every voice goes through in one run.
use crate::save::ffmpeg;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

pub const MODEL: &str = "model.bin";
pub const FINDER: &str = "finder.bin";
const RATE: usize = 16_000;
/// Silence between two stretches of speech, in seconds. Enough for them not to run together.
const GAP: f64 = 0.8;

/// One sound track to listen to.
#[derive(Clone, Debug, Deserialize)]
pub struct Voice {
    pub item: u32,
    /// Who is heard on it: "you", "friends" or "other".
    pub who: String,
    pub file: PathBuf,
    pub stream: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Word {
    /// Starts with a space, except in languages that don't use them.
    pub t: String,
    pub a: f64,
    pub b: f64,
}

/// A subtitle. Times are in seconds of its video.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Cue {
    pub item: u32,
    pub who: String,
    pub text: String,
    pub start: f64,
    pub end: f64,
    pub words: Vec<Word>,
}

/// Speech from `voice` between `start` and `end`, which begins at `at` in the sound that Whisper hears.
#[derive(Clone, Debug)]
struct Chunk {
    voice: usize,
    start: f64,
    end: f64,
    at: f64,
}

/// Runs one of Whisper's programs in its own folder, where short names work whatever the folder is called.
fn whisper(dir: &Path, exe: &str, args: &[String], cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<Vec<u8>> {
    const NO_WINDOW: u32 = 0x0800_0000;
    const IDLE: u32 = 0x0000_0040; // only uses what games and other programs leave over
    let mut child = Command::new(dir.join(exe)).current_dir(dir).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(NO_WINDOW | IDLE).spawn().context("Speech recognition could not be started")?;
    let mut out = child.stdout.take().context("no pipe")?;
    let reader = std::thread::spawn(move || {
        let mut v = vec![];
        let _ = out.read_to_end(&mut v);
        v
    });
    // The error stream is read elsewhere, so cancelling doesn't have to wait for the next line.
    let err = child.stderr.take().context("no pipe")?;
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for l in BufReader::new(err).split(b'\n').map_while(Result::ok) {
            let _ = tx.send(String::from_utf8_lossy(&l).trim().to_string());
        }
    });
    let mut last = String::new();
    let mut see = |l: String| {
        if let Some(p) = l.split("progress =").nth(1).and_then(|p| p.trim().trim_end_matches('%').parse::<f64>().ok()) {
            progress(p / 100.0);
        }
        if !l.is_empty() {
            last = l;
        }
    };
    let status = loop {
        if cancel.load(Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Cancelled");
        }
        if let Ok(l) = rx.recv_timeout(std::time::Duration::from_millis(100)) {
            see(l);
        }
        if let Some(s) = child.try_wait()? {
            break s;
        }
    };
    rx.iter().for_each(&mut see);
    let out = reader.join().unwrap_or_default();
    if !status.success() {
        let code = status.code().unwrap_or(0) as u32;
        match code {
            0xC000_0135 => bail!("Speech recognition needs a part of Windows that is missing: the Microsoft Visual C++ Redistributable (x64)"),
            0xC000_001D => bail!("This PC's processor is too old for speech recognition"),
            _ => bail!("Speech recognition stopped working ({code:#x}): {last}"),
        }
    }
    Ok(out)
}

/// Lines such as "Speech segment 0: start = 307.00, end = 377.00", in hundredths of a second.
fn stretches(out: &str) -> Vec<(f64, f64)> {
    let num = |l: &str, k: &str| l.split(k).nth(1)?.split(',').next()?.trim().parse::<f64>().ok().map(|v| v / 100.0);
    out.lines().filter(|l| l.contains("Speech segment")).filter_map(|l| Some((num(l, "start =")?, num(l, "end =")?))).collect()
}

/// Joins stretches that belong together and leaves room around them, so no first or last sound is lost.
fn chunks(voice: usize, found: &[(f64, f64)], length: f64) -> Vec<Chunk> {
    let mut v: Vec<Chunk> = vec![];
    for (a, b) in found {
        let (a, b) = ((a - 0.25).max(0.0), (b + 0.25).min(length));
        match v.last_mut() {
            Some(l) if a - l.end < 0.35 => l.end = b.max(l.end),
            _ if b > a => v.push(Chunk { voice, start: a, end: b, at: 0.0 }),
            _ => {}
        }
    }
    v
}

/// Reads 16-bit mono sound as FFmpeg writes it.
fn samples(file: &Path) -> Result<Vec<u8>> {
    let b = fs::read(file)?;
    let at = b.windows(4).position(|w| w == b"data").context("Not a sound file")? + 8;
    Ok(b[at.min(b.len())..].to_vec())
}

fn write_wav(file: &Path, pcm: &[u8]) -> Result<()> {
    let mut f = std::io::BufWriter::new(fs::File::create(file)?);
    let n = pcm.len() as u32;
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + n).to_le_bytes())?;
    f.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0")?;
    f.write_all(&(RATE as u32).to_le_bytes())?;
    f.write_all(&(RATE as u32 * 2).to_le_bytes())?;
    f.write_all(b"\x02\0\x10\0data")?;
    f.write_all(&n.to_le_bytes())?;
    f.write_all(pcm)?;
    Ok(f.flush()?)
}

/// `dir` has Whisper and its models. Returns the subtitles and the language that was spoken.
pub fn listen(dir: &Path, voices: &[Voice], language: &str, cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<(Vec<Cue>, String)> {
    let work = dir.join("work");
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work)?;
    let r = listen_in(dir, &work, voices, language, cancel, progress);
    let _ = fs::remove_dir_all(&work);
    r
}

fn listen_in(dir: &Path, work: &Path, voices: &[Voice], language: &str, cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<(Vec<Cue>, String)> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get() / 2).clamp(2, 8).to_string();
    let mut all: Vec<Chunk> = vec![];
    let mut heard: Vec<u8> = vec![];
    for (i, v) in voices.iter().enumerate() {
        if cancel.load(Relaxed) {
            bail!("Cancelled");
        }
        let wav = work.join("one.wav");
        ffmpeg(&["-i".into(), v.file.clone().into(), "-map".into(), format!("0:a:{}", v.stream).into(), "-ac".into(), "1".into(), "-ar".into(), RATE.to_string().into(), "-c:a".into(), "pcm_s16le".into(), "-map_metadata".into(), "-1".into(), "-fflags".into(), "+bitexact".into(), wav.clone().into()])?;
        let pcm = samples(&wav)?;
        // Shorter than this there is nothing to say, and nothing for the program to work with.
        if pcm.len() > RATE / 5 {
            let out = whisper(dir, "whisper-vad-speech-segments.exe", &["-f", "work/one.wav", "-vm", FINDER, "-np", "-t", "2"].map(String::from), cancel, &|_| {})?;
            for mut c in chunks(i, &stretches(&String::from_utf8_lossy(&out)), pcm.len() as f64 / 2.0 / RATE as f64) {
                let at = |t: f64| ((t * RATE as f64) as usize * 2).min(pcm.len() & !1);
                c.at = heard.len() as f64 / 2.0 / RATE as f64;
                heard.extend_from_slice(&pcm[at(c.start)..at(c.end)]);
                heard.resize(heard.len() + (GAP * RATE as f64) as usize * 2, 0);
                all.push(c);
            }
        }
        progress((i + 1) as f64 / voices.len() as f64 * 0.1);
    }
    if all.is_empty() {
        return Ok((vec![], language.into()));
    }
    write_wav(&work.join("all.wav"), &heard)?;
    // -mc 0: a mistake in one place can't repeat itself in the rest. -dtw: when each word is really said.
    let args = ["-m", MODEL, "-f", "work/all.wav", "-l", language, "-t", &threads, "-mc", "0", "-sns", "-nfa", "-dtw", "large.v3.turbo", "-ojf", "-of", "work/out", "-pp"].map(String::from);
    whisper(dir, "whisper-cli.exe", &args, cancel, &|v| progress(0.1 + v * 0.9))?;
    let json = fs::read(work.join("out.json")).context("Speech recognition gave no result")?;
    progress(1.0);
    read(&json, &all, voices)
}

struct Token {
    text: Vec<u8>,
    time: f64,
}

/// Finds out which video each word belongs to and puts the words together into subtitles.
fn read(json: &[u8], all: &[Chunk], voices: &[Voice]) -> Result<(Vec<Cue>, String)> {
    // One letter can be divided over two tokens, which isn't valid text until they are joined.
    // So every byte is kept as a character of its own for now.
    let wide: String = json.iter().map(|b| *b as char).collect();
    let v: serde_json::Value = serde_json::from_str(&wide).context("Speech recognition gave an unreadable result")?;
    let bytes = |s: &str| s.chars().map(|c| c as u8).collect::<Vec<u8>>();
    let language = v["result"]["language"].as_str().unwrap_or("en").to_string();
    let mut tokens: Vec<Token> = vec![];
    for t in v["transcription"].as_array().into_iter().flatten().flat_map(|s| s["tokens"].as_array().into_iter().flatten()) {
        // Higher numbers are marks for time and language, not words.
        if t["id"].as_u64().is_none_or(|i| i >= 50_257) {
            continue;
        }
        // The exact time is measured slightly after a word starts.
        let time = match t["t_dtw"].as_f64() {
            Some(d) if d >= 0.0 => d / 100.0 - 0.12,
            _ => t["offsets"]["from"].as_f64().unwrap_or(0.0) / 1000.0,
        };
        tokens.push(Token { text: bytes(t["text"].as_str().unwrap_or("")), time });
    }
    let mut cues = vec![];
    let mut at = 0;
    for (i, c) in all.iter().enumerate() {
        // Up to the middle of the silence that follows.
        let limit = if i + 1 < all.len() { all[i + 1].at - GAP / 2.0 } else { f64::MAX };
        let n = tokens[at..].iter().position(|t| t.time >= limit).unwrap_or(tokens.len() - at);
        let v = &voices[c.voice];
        cues.extend(subtitles(words(&tokens[at..at + n], c), c).into_iter().map(|(words, start, end)| Cue { item: v.item, who: v.who.clone(), text: words.iter().map(|w| w.t.as_str()).collect::<String>().trim().into(), start, end, words }));
        at += n;
    }
    drop_echoes(&mut cues);
    cues.sort_by(|a, b| (a.item, a.start).partial_cmp(&(b.item, b.start)).unwrap_or(std::cmp::Ordering::Equal));
    Ok((cues, language))
}

/// Languages written without spaces between words.
fn dense(c: char) -> bool {
    matches!(c as u32, 0x0E00..=0x0EFF | 0x1000..=0x109F | 0x1780..=0x17FF | 0x3040..=0x30FF | 0x3400..=0x9FFF)
}

fn words(tokens: &[Token], c: &Chunk) -> Vec<Word> {
    let mut v: Vec<(Vec<u8>, f64)> = vec![];
    for t in tokens {
        let starts = t.text.first() == Some(&b' ') || std::str::from_utf8(&t.text).is_ok_and(|s| s.chars().next().is_some_and(dense));
        match v.last_mut() {
            Some(l) if !starts => l.0.extend(&t.text),
            _ => v.push((t.text.clone(), t.time)),
        }
    }
    let mut out: Vec<Word> = vec![];
    // Sounds are described in brackets, such as [Music] or (laughs).
    let mut inside = false;
    for (b, time) in v {
        let t = String::from_utf8_lossy(&b).into_owned();
        let bare = t.trim();
        inside |= bare.starts_with(['[', '(', '*', '♪']);
        let skip = inside || !bare.chars().any(char::is_alphanumeric);
        if inside && bare.trim_end_matches(['.', ',', '!', '?']).ends_with([']', ')', '*', '♪']) {
            inside = false;
        }
        if skip {
            continue;
        }
        let a = (c.start + time - c.at).clamp(c.start, c.end);
        let a = out.last().map_or(a, |l| a.max(l.a + 0.02));
        out.push(Word { t, a, b: a });
    }
    for i in 0..out.len() {
        let natural = out[i].a + 0.2 + out[i].t.trim().chars().count() as f64 * 0.06;
        out[i].b = natural.min(out.get(i + 1).map_or(c.end, |n| n.a)).max(out[i].a + 0.02);
    }
    out
}

/// Divides words over subtitles that are short enough to read, at pauses and ends of sentences.
fn subtitles(words: Vec<Word>, c: &Chunk) -> Vec<(Vec<Word>, f64, f64)> {
    let mut v: Vec<Vec<Word>> = vec![];
    for w in words {
        let next = v.last().is_none_or(|l: &Vec<Word>| {
            let len: usize = l.iter().map(|x| x.t.chars().map(|c| if dense(c) { 2 } else { 1 }).sum::<usize>()).sum();
            let last = l.last().map_or("", |x| x.t.trim());
            let stop = last.ends_with(['.', '!', '?', '…', '。', '！', '？']);
            let comma = last.ends_with([',', '、', '，']);
            w.a - l.last().map_or(0.0, |x| x.b) > 0.7 || w.b - l[0].a > 6.0 || len + w.t.chars().count() > 60 || (stop && len > 12) || (comma && len > 34)
        });
        if next {
            v.push(vec![]);
        }
        if let Some(l) = v.last_mut() {
            l.push(w);
        }
    }
    let starts: Vec<f64> = v.iter().map(|l| l[0].a).collect();
    v.into_iter()
        .enumerate()
        .map(|(i, l)| {
            // Stays long enough to read, but never over the next one.
            let (a, b) = (l[0].a, l[l.len() - 1].b);
            let end = (b + 0.3).max(a + 0.9).min(starts.get(i + 1).copied().unwrap_or(c.end + 0.6));
            (l, a, end)
        })
        .collect()
}

/// Friends who come out of the speakers are heard by the microphone too. They were not said by you.
fn drop_echoes(cues: &mut Vec<Cue>) {
    let plain = |s: &str| s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect::<Vec<_>>();
    let friends: Vec<(u32, f64, f64, Vec<String>)> = cues.iter().filter(|c| c.who == "friends").map(|c| (c.item, c.start, c.end, plain(&c.text))).collect();
    cues.retain(|c| {
        if c.who != "you" {
            return true;
        }
        let mine = plain(&c.text);
        let near: Vec<&String> = friends.iter().filter(|f| f.0 == c.item && f.1 < c.end + 0.5 && f.2 > c.start - 0.5).flat_map(|f| &f.3).collect();
        let same = mine.iter().filter(|w| near.contains(w)).count();
        mine.len() < 3 || (same as f64) < mine.len() as f64 * 0.8
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn voice(item: u32, who: &str) -> Voice {
        Voice { item, who: who.into(), file: "x".into(), stream: 1 }
    }
    fn json(tokens: &[(&[u8], u64, i64)]) -> Vec<u8> {
        let mut v = br#"{"result":{"language":"da"},"transcription":[{"tokens":["#.to_vec();
        for (i, (t, id, dtw)) in tokens.iter().enumerate() {
            if i > 0 {
                v.push(b',');
            }
            v.extend(b"{\"text\":\"");
            v.extend(*t);
            v.extend(format!("\",\"id\":{id},\"t_dtw\":{dtw},\"offsets\":{{\"from\":0,\"to\":0}}}}").bytes());
        }
        v.extend(b"]}]}");
        v
    }
    #[test]
    fn finds_and_joins_stretches() {
        let s = stretches("Detected 3\nSpeech segment 0: start = 307.00, end = 377.00\nSpeech segment 1: start = 407.00, end = 563.00\nSpeech segment 2: start = 1210.00, end = 1286.00\n");
        assert_eq!(s, [(3.07, 3.77), (4.07, 5.63), (12.1, 12.86)]);
        let c = chunks(0, &s, 13.0);
        assert_eq!(c.len(), 2);
        assert!((c[0].start - 2.82).abs() < 1e-9 && (c[0].end - 5.88).abs() < 1e-9 && c[1].end == 13.0);
    }
    #[test]
    fn words_go_back_to_their_own_video() {
        let voices = [voice(7, "you"), voice(9, "friends")];
        let all = [Chunk { voice: 0, start: 10.0, end: 12.0, at: 0.0 }, Chunk { voice: 1, start: 3.0, end: 5.0, at: 2.8 }];
        // "Så" comes as two tokens with half a letter each.
        let j = json(&[(b"[_BEG_]", 50_364, -1), (b" S\xc3", 5, 112), (b"\xa5", 6, 120), (b" godt", 7, 150), (b".", 8, 160), (b" [", 9, 200), (b"Music", 9, 201), (b"]", 9, 202), (b" Hej", 10, 332)]);
        let (c, l) = read(&j, &all, &voices).unwrap();
        assert_eq!((c.len(), l.as_str()), (2, "da"));
        assert_eq!((c[0].item, c[0].who.as_str(), c[0].text.as_str()), (7, "you", "Så godt."));
        assert!((c[0].start - 11.0).abs() < 1e-6 && c[0].words.len() == 2);
        assert_eq!((c[1].item, c[1].text.as_str()), (9, "Hej"));
        assert!((c[1].start - 3.4).abs() < 1e-6);
    }
    #[test]
    fn long_speech_is_divided() {
        let c = Chunk { voice: 0, start: 0.0, end: 30.0, at: 0.0 };
        let w: Vec<Word> = (0..40).map(|i| Word { t: format!(" word{i}{}", if i == 6 { "." } else { "" }), a: i as f64 * 0.3, b: i as f64 * 0.3 + 0.3 }).collect();
        let s = subtitles(w, &c);
        assert!(s.iter().all(|l| l.0.iter().map(|w| w.t.len()).sum::<usize>() <= 62));
        assert!(s.windows(2).all(|p| p[0].2 <= p[1].1 + 1e-9), "never at the same time");
        assert!(s.iter().any(|l| l.0.last().unwrap().t.ends_with('.')));
        assert_eq!(s.iter().map(|l| l.0.len()).sum::<usize>(), 40);
    }
    #[test]
    fn speakers_do_not_echo() {
        let cue = |who: &str, text: &str, start: f64| Cue { item: 1, who: who.into(), text: text.into(), start, end: start + 2.0, words: vec![] };
        let mut c = vec![cue("friends", "Run to the bridge!", 5.0), cue("you", "run to the bridge", 5.1), cue("you", "Run to the bridge", 20.0), cue("you", "Yes", 5.2)];
        drop_echoes(&mut c);
        assert_eq!(c.len(), 3);
    }
    /// Needs Whisper and its models in the folder HINDSIGHT_SPEECH, and a test recording in HINDSIGHT_SPEECH_WAV.
    #[test]
    #[ignore]
    fn real_speech() {
        let (Some(dir), Some(wav)) = (std::env::var_os("HINDSIGHT_SPEECH"), std::env::var_os("HINDSIGHT_SPEECH_WAV")) else { return };
        let t = std::time::Instant::now();
        let v = [Voice { stream: 0, file: wav.clone().into(), ..voice(1, "you") }, Voice { stream: 0, file: wav.into(), ..voice(2, "other") }];
        let (c, l) = listen(Path::new(&dir), &v, "auto", &false.into(), &|_| {}).unwrap();
        println!("{l} in {:.1} s", t.elapsed().as_secs_f64());
        for c in &c {
            println!("{} {} {:.2}-{:.2} {} | {}", c.item, c.who, c.start, c.end, c.text, c.words.iter().map(|w| format!("{:.2}", w.a)).collect::<Vec<_>>().join(" "));
        }
        let one: Vec<&Cue> = c.iter().filter(|c| c.item == 1).collect();
        assert!(one.iter().any(|c| c.text.contains("dragon") && (c.start - 4.07).abs() < 0.5 || c.text.contains("Watch") && (c.start - 3.07).abs() < 0.4));
        assert!(c.iter().filter(|c| c.item == 2).count() > 2);
    }
}
