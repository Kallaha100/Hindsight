//! In-memory buffers. All times are QPC in 100 ns units, shared by audio and video.
use std::collections::{BTreeMap, VecDeque};

pub const SEC: i64 = 10_000_000;
pub const RATE: i64 = 48_000;

pub struct Packet {
    pub time: i64,
    pub key: bool,
    pub data: Vec<u8>,
}

#[derive(Default)]
pub struct VideoRing {
    pub packets: VecDeque<Packet>,
    pub fps: u32,
    pub size: (u32, u32),
    /// SPS/PPS, for encoders that do not repeat them on each keyframe.
    pub header: Vec<u8>,
    pub bytes: usize,
}

impl VideoRing {
    pub fn reset(&mut self, fps: u32, size: (u32, u32), header: Vec<u8>) {
        *self = Self { fps, size, header, ..Default::default() };
    }

    pub fn push(&mut self, p: Packet, keep: i64) {
        let newest = p.time;
        self.bytes += p.data.len();
        self.packets.push_back(p);
        // Drop the oldest group of pictures once the next one alone covers the window.
        while let Some(next_key) = self.packets.iter().skip(1).position(|p| p.key).map(|i| i + 1) {
            if newest - self.packets[next_key].time < keep {
                break;
            }
            for p in self.packets.drain(..next_key) {
                self.bytes -= p.data.len();
            }
        }
    }

    pub fn span(&self) -> i64 {
        match (self.packets.front(), self.packets.back()) {
            (Some(a), Some(b)) => b.time - a.time,
            _ => 0,
        }
    }

    /// Index of the keyframe to start at for a clip of `len`, at or before the wanted time.
    pub fn start_for(&self, len: i64) -> Option<usize> {
        let want = self.packets.back()?.time - len;
        let mut best = None;
        for (i, p) in self.packets.iter().enumerate().filter(|(_, p)| p.key) {
            if best.is_some() && p.time > want {
                break;
            }
            best = Some(i);
        }
        best
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Game,
    Discord,
    Mic,
    App,
}

/// Interleaved stereo 16-bit audio.
pub struct Chunk {
    pub time: i64,
    pub source: u32,
    pub data: Vec<i16>,
}

pub struct Track {
    pub name: String,
    pub kind: Kind,
    pub chunks: VecDeque<Chunk>,
    pub level: f32,
    pub level_at: i64,
}

#[derive(Default)]
pub struct AudioRing {
    pub tracks: BTreeMap<String, Track>,
}

impl AudioRing {
    pub fn push(&mut self, key: &str, chunk: Chunk, keep: i64) {
        let Some(t) = self.tracks.get_mut(key) else { return };
        let peak = chunk.data.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0) as f32 / 32768.0;
        let decayed = if chunk.time - t.level_at > SEC / 5 { 0.0 } else { t.level * 0.85 };
        t.level = peak.max(decayed);
        t.level_at = chunk.time;
        // Silence is implied by gaps, so it costs no memory. Windows dithers silent
        // streams by one step, hence the small threshold.
        if peak > 2.5 / 32768.0 {
            let cutoff = chunk.time - keep;
            t.chunks.push_back(chunk);
            while t.chunks.front().is_some_and(|c| c.time < cutoff) {
                t.chunks.pop_front();
            }
        }
    }

    pub fn trim(&mut self, now: i64, keep: i64, alive: impl Fn(&str) -> bool) {
        self.tracks.retain(|key, t| {
            while t.chunks.front().is_some_and(|c| c.time < now - keep) {
                t.chunks.pop_front();
            }
            !t.chunks.is_empty() || alive(key)
        });
    }
}

/// Lay chunks out on a continuous timeline. Small timing jitter is ignored so
/// there are no clicks; real gaps become silence. Sources are mixed together.
pub fn render(chunks: &[(i64, u32, Vec<i16>)], start: i64, len: i64) -> Vec<f32> {
    render_part(chunks, start, 0, len * RATE / SEC, &mut Places::new())
}

/// Where each chunk was put: (source, time) to samples after the start.
pub type Places = BTreeMap<(u32, i64), i64>;

/// The samples `from..to` of a timeline that begins at `start`. Chunks in `places` go exactly where they went
/// before, so a recording rendered in two parts is the same as one rendered at once.
/// Afterwards `places` holds these chunks.
pub fn render_part(chunks: &[(i64, u32, Vec<i16>)], start: i64, from: i64, to: i64, places: &mut Places) -> Vec<f32> {
    let frames = (to - from).max(0) as usize;
    let mut out = vec![0f32; frames * 2];
    let mut next: BTreeMap<u32, i64> = BTreeMap::new();
    let before = std::mem::take(places);
    for (time, source, data) in chunks {
        let ideal = (time - start) * RATE / SEC;
        let pos = match (before.get(&(*source, *time)), next.get(source)) {
            (Some(&p), _) => p,
            (_, Some(&n)) if (n - ideal).abs() < RATE / 25 => n,
            _ => ideal,
        };
        places.insert((*source, *time), pos);
        for (i, f) in data.chunks_exact(2).enumerate() {
            let at = pos - from + i as i64;
            if at >= 0 && (at as usize) < frames {
                out[at as usize * 2] += f[0] as f32 / 32768.0;
                out[at as usize * 2 + 1] += f[1] as f32 / 32768.0;
            }
        }
        next.insert(*source, pos + data.len() as i64 / 2);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring(secs: i64, keep: i64) -> VideoRing {
        let mut r = VideoRing::default();
        r.reset(30, (1, 1), vec![]);
        for i in 0..secs * 30 {
            r.push(Packet { time: i * SEC / 30, key: i % 30 == 0, data: vec![0; 10] }, keep * SEC);
        }
        r
    }

    #[test]
    fn video_is_bounded_and_starts_on_key() {
        let r = ring(100, 30);
        assert!(r.packets[0].key);
        assert!(r.span() >= 30 * SEC && r.span() <= 31 * SEC, "{}", r.span());
        assert_eq!(r.bytes, r.packets.len() * 10);
    }

    #[test]
    fn start_covers_requested_length() {
        let r = ring(100, 60);
        let s = r.start_for(30 * SEC).unwrap();
        let got = r.packets.back().unwrap().time - r.packets[s].time;
        assert!(r.packets[s].key && got >= 30 * SEC && got < 31 * SEC);
        // Shorter buffer than asked: everything we have.
        assert_eq!(ring(5, 60).start_for(30 * SEC), Some(0));
        assert_eq!(VideoRing::default().start_for(SEC), None);
    }

    #[test]
    fn jitter_is_smoothed_and_gaps_kept() {
        let ten_ms = vec![16384i16; 960];
        let c = vec![
            (0, 1, ten_ms.clone()),
            (SEC / 100 + 5_000, 1, ten_ms.clone()), // 0.5 ms late: still contiguous
            (SEC / 2, 1, ten_ms),
        ];
        let out = render(&c, 0, SEC);
        assert_eq!(out.len(), 96_000);
        assert!(out[..1920].iter().all(|&s| s == 0.5));
        assert_eq!(out[1920], 0.0);
        assert_eq!(out[48_000], 0.5);
    }

    #[test]
    fn sources_mix_and_edges_clip() {
        let d = vec![8192i16; 960];
        let out = render(&[(0, 1, d.clone()), (0, 2, d.clone()), (-SEC / 200, 3, d)], 0, SEC / 100);
        assert_eq!(out.len(), 960);
        assert_eq!(out[0], 0.75);
        assert_eq!(out[959], 0.5);
    }

    #[test]
    fn silent_tracks_disappear() {
        let mut a = AudioRing::default();
        a.tracks.insert("x".into(), Track { name: "x".into(), kind: Kind::App, chunks: Default::default(), level: 0.0, level_at: 0 });
        a.push("x", Chunk { time: 0, source: 0, data: vec![0; 960] }, SEC);
        assert!(a.tracks["x"].chunks.is_empty());
        a.push("x", Chunk { time: 0, source: 0, data: vec![9; 960] }, SEC);
        a.trim(SEC / 2, SEC, |_| false);
        assert_eq!(a.tracks.len(), 1);
        a.trim(SEC * 3, SEC, |_| false);
        assert!(a.tracks.is_empty());
    }
}
