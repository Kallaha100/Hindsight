//! Removes background noise from the microphone with DeepFilterNet, a small neural network that runs on the CPU.
//! Runs only after a clip is saved or while it is edited, never while recording.
use crate::save::{decode, wav};
use anyhow::{bail, Context, Result};
use df::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::{ArrayView2, ArrayViewMut2};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST};

/// How far the network's output trails its input, in samples.
const DELAY: usize = 1440;

/// Both channels as one. A microphone that only fills one side keeps its loudness.
fn mono(stereo: &[f32]) -> Vec<f32> {
    let power = |c: usize| stereo.iter().skip(c).step_by(2).map(|s| (s * s) as f64).sum::<f64>();
    let (l, r) = (power(0), power(1));
    let (a, b) = if l < r * 0.01 { (0.0, 1.0) } else if r < l * 0.01 { (1.0, 0.0) } else { (0.5, 0.5) };
    stereo.chunks_exact(2).map(|s| s[0] * a + s[1] * b).collect()
}

/// Takes and returns 48 kHz stereo of the same length, in step with the original.
/// Below 100 percent some of the original is mixed back in.
pub fn clean(stereo: &[f32], percent: u32, cancel: &AtomicBool) -> Result<Vec<f32>> {
    // A thread of its own, so games go first and a failure in the network can't take the program down.
    let mut out = std::thread::scope(|s| {
        s.spawn(|| {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST);
            }
            catch_unwind(AssertUnwindSafe(|| process(stereo, cancel))).unwrap_or_else(|_| bail!("The noise remover stopped working"))
        })
        .join()
        .unwrap_or_else(|_| bail!("The noise remover stopped working"))
    })?;
    let k = percent.min(100) as f32 / 100.0;
    if k < 1.0 {
        out.iter_mut().zip(stereo).for_each(|(o, raw)| *o = *o * k + raw * (1.0 - k));
    }
    Ok(out)
}

fn process(stereo: &[f32], cancel: &AtomicBool) -> Result<Vec<f32>> {
    let mut input = mono(stereo);
    let len = input.len();
    let mut net = DfTract::new(DfParams::default(), &RuntimeParams::default_with_ch(1)).context("The noise remover could not start")?;
    let hop = net.hop_size;
    input.resize((len + DELAY).next_multiple_of(hop), 0.0);
    let mut out = vec![0f32; input.len()];
    for (x, y) in input.chunks_exact(hop).zip(out.chunks_exact_mut(hop)) {
        if cancel.load(Relaxed) {
            bail!("Cancelled");
        }
        net.process(ArrayView2::from_shape((1, hop), x)?, ArrayViewMut2::from_shape((1, hop), y)?)?;
    }
    Ok(out[DELAY..DELAY + len].iter().flat_map(|s| [*s, *s]).collect())
}

/// One sound track of a clip, cleaned.
pub fn clean_track(clip: &Path, stream: usize, percent: u32, cancel: &AtomicBool) -> Result<Vec<f32>> {
    clean(&decode(clip, stream)?, percent, cancel)
}

pub fn clean_to_file(clip: &Path, stream: usize, percent: u32, out: &Path, cancel: &AtomicBool) -> Result<()> {
    wav(out, &clean_track(clip, stream, percent, cancel)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hiss_goes_and_length_stays() {
        let mut r = 9u32;
        let hiss: Vec<f32> = (0..96_002)
            .map(|_| {
                r ^= r << 13;
                r ^= r >> 17;
                r ^= r << 5;
                (r as f32 / u32::MAX as f32 - 0.5) * 0.1
            })
            .collect();
        let out = clean(&hiss, 100, &false.into()).unwrap();
        assert_eq!(out.len(), hiss.len());
        let loud = |x: &[f32]| x[48_000..].iter().map(|s| s * s).sum::<f32>();
        assert!(loud(&out) < loud(&hiss) / 100.0, "{} {}", loud(&out), loud(&hiss));
        assert!(clean(&hiss, 100, &true.into()).is_err());
        assert!(clean(&[], 100, &false.into()).unwrap().is_empty());
        // Half strength leaves about half the hiss.
        let half = clean(&hiss, 50, &false.into()).unwrap();
        assert!((loud(&half) / loud(&hiss) - 0.25).abs() < 0.05);
        // Sound on one side only isn't halved.
        assert_eq!(mono(&[0.5, 0.0, 0.25, 0.0]), [0.5, 0.25]);
    }
}
