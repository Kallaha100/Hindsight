//! Smallest useful Matroska writer: one H.264 track with exact timestamps.
//! FFmpeg reads this on save, so clips keep real timing even if frames were skipped.
use std::io::{Result, Write};

fn size(n: usize) -> [u8; 8] {
    let mut b = (n as u64).to_be_bytes();
    b[0] = 1;
    b
}
fn el(id: &[u8], body: &[u8]) -> Vec<u8> {
    [id, &size(body.len()), body].concat()
}
fn uint(id: &[u8], v: u64) -> Vec<u8> {
    el(id, &v.to_be_bytes())
}

/// NAL units of an Annex B stream, without start codes.
pub fn nals(d: &[u8]) -> Vec<&[u8]> {
    let mut starts = vec![];
    let mut i = 0;
    while i + 3 <= d.len() {
        if d[i..i + 3] == [0, 0, 1] {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = vec![];
    for (k, &s) in starts.iter().enumerate() {
        let mut e = starts.get(k + 1).map_or(d.len(), |n| n - 3);
        while e > s && d[e - 1] == 0 {
            e -= 1;
        }
        if e > s {
            out.push(&d[s..e]);
        }
    }
    out
}

fn avcc(sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let mut v = vec![1, sps[1], sps[2], sps[3], 0xff, 0xe1];
    v.extend((sps.len() as u16).to_be_bytes());
    v.extend(sps);
    v.push(1);
    v.extend((pps.len() as u16).to_be_bytes());
    v.extend(pps);
    if [100, 110, 122, 244].contains(&sps[1]) {
        v.extend([0xfd, 0xf8, 0xf8, 0]); // 4:2:0, 8 bit
    }
    v
}

/// `packets`: (time in 100 ns from the clip start, keyframe, Annex B data).
pub fn write(w: &mut impl Write, dims: (u32, u32), fps: u32, header: &[u8], packets: &[(i64, bool, &[u8])]) -> Result<()> {
    start(w, dims, fps, header, packets)?;
    append(w, packets).map(|_| ())
}

/// Everything that comes before the pictures.
pub fn start(w: &mut impl Write, dims: (u32, u32), fps: u32, header: &[u8], packets: &[(i64, bool, &[u8])]) -> Result<()> {
    let first = packets.first().map(|p| p.2).unwrap_or_default();
    let head = nals(header);
    let all: Vec<&[u8]> = nals(first).into_iter().chain(head).collect();
    let find = |t: u8| all.iter().find(|n| n[0] & 31 == t && n.len() > 3).copied();
    let (Some(sps), Some(pps)) = (find(7), find(8)) else {
        return Err(std::io::Error::other("video has no stream header"));
    };
    w.write_all(&el(&[0x1a, 0x45, 0xdf, 0xa3], &[el(&[0x42, 0x82], b"matroska"), uint(&[0x42, 0x87], 4), uint(&[0x42, 0x85], 2)].concat()))?;
    // Segment of unknown length.
    w.write_all(&[0x18, 0x53, 0x80, 0x67, 0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff])?;
    w.write_all(&el(&[0x15, 0x49, 0xa9, 0x66], &uint(&[0x2a, 0xd7, 0xb1], 100_000)))?; // 0.1 ms ticks
    let video = [uint(&[0xb0], dims.0 as u64), uint(&[0xba], dims.1 as u64)].concat();
    let track = [
        uint(&[0xd7], 1),
        uint(&[0x73, 0xc5], 1),
        uint(&[0x83], 1),
        uint(&[0x23, 0xe3, 0x83], 1_000_000_000 / fps as u64),
        el(&[0x86], b"V_MPEG4/ISO/AVC"),
        el(&[0x63, 0xa2], &avcc(sps, pps)),
        el(&[0xe0], &video),
    ]
    .concat();
    w.write_all(&el(&[0x16, 0x54, 0xae, 0x6b], &el(&[0xae], &track)))
}

/// Adds pictures. Returns the time of each keyframe and how many bytes after the start of this call it begins.
/// The file can be cut there and continued with another call.
pub fn append(w: &mut impl Write, packets: &[(i64, bool, &[u8])]) -> Result<Vec<(i64, u64)>> {
    let (mut keys, mut at) = (vec![], 0);
    let mut i = 0;
    while i < packets.len() {
        let base = packets[i].0 / 1000;
        let mut body = uint(&[0xe7], base as u64);
        let begin = i;
        while i < packets.len() && packets[i].0 / 1000 - base < 30_000 && (i == begin || !packets[i].1) {
            let (t, key, data) = packets[i];
            let mut b = vec![0x81];
            b.extend(((t / 1000 - base) as i16).to_be_bytes());
            b.push(if key { 0x80 } else { 0 });
            for n in nals(data) {
                b.extend((n.len() as u32).to_be_bytes());
                b.extend(n);
            }
            body.extend(el(&[0xa3], &b));
            i += 1;
        }
        let cluster = el(&[0x1f, 0x43, 0xb6, 0x75], &body);
        if packets[begin].1 {
            keys.push((packets[begin].0, at));
        }
        at += cluster.len() as u64;
        w.write_all(&cluster)?;
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    #[test]
    fn splits_nals() {
        let d = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 9];
        assert_eq!(super::nals(&d), vec![&[0x67, 1, 2][..], &[0x68, 3], &[0x65, 9]]);
    }
}
