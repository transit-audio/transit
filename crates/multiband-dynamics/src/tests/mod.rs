//! The core's tests (ADR 0053 decision 14, slice 1). Deterministic: no wall clock, no device; time is
//! counted in samples. Audio renders through the split or the gain are compared in process (against an
//! f64 reference or a second render), never against a pinned hash.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod blocks;
mod clicks;
mod curves;
mod flat_sum;
mod hostile;
mod meters;
mod overshoot_816;
mod params;
mod timing;

use crate::{Control, MultibandDynamics};
use alloc::vec::Vec;

/// A processor prepared at `sr` for `ch` channels with "Over the top" selected: the settings the
/// decision 14 tests were written against, which were the defaults until #816. Since then a new
/// instance is neutral (the maintainer, 2026-12-13: "Approve neutral defaults for Multiband Dynamics.
/// A freshly inserted instance should produce no audible change until the musician adjusts a control
/// or deliberately selects a preset."), so the tests of the dynamics select the preset deliberately;
/// [`fresh`] is a new instance.
pub(crate) fn prepared(sr: f32, ch: usize) -> MultibandDynamics {
    let mut p = fresh(sr, ch);
    over_the_top(&mut p);
    p
}

/// A new instance prepared at `sr` for `ch` channels: the defaults, neutral.
pub(crate) fn fresh(sr: f32, ch: usize) -> MultibandDynamics {
    let mut p = MultibandDynamics::new();
    p.prepare(sr, ch);
    p
}

/// Processes `io` in place in blocks of `block` frames.
pub(crate) fn run(p: &mut MultibandDynamics, io: &mut [Vec<f32>], block: usize) {
    let frames = io.first().map_or(0, Vec::len);
    let mut at = 0;
    while at < frames {
        let n = block.min(frames - at);
        let mut views: Vec<&mut [f32]> = io.iter_mut().map(|c| &mut c[at..at + n]).collect();
        p.process(&mut views, n);
        at += n;
    }
}

/// The processor's state record, every word kept.
pub(crate) fn fingerprint(p: &MultibandDynamics) -> Vec<u64> {
    #[derive(Default)]
    struct Words(Vec<u64>);
    impl core::hash::Hasher for Words {
        fn write(&mut self, bytes: &[u8]) {
            self.0.extend(bytes.iter().map(|&b| u64::from(b)));
        }
        fn write_u64(&mut self, w: u64) {
            self.0.push(w);
        }
        fn finish(&self) -> u64 {
            0
        }
    }
    let mut h = Words::default();
    p.fingerprint(&mut transit_state_record::Writer::new(&mut h));
    h.0
}

/// A deterministic integer noise source in [-1, 1) (a 32-bit LCG's top bits, scaled by a power of two).
pub(crate) fn noise(seed: u32, n: usize, amp: f32) -> Vec<f32> {
    let mut s = seed;
    (0..n)
        .map(|_| {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((s >> 8) as i32 - (1 << 23)) as f32 / (1 << 23) as f32 * amp
        })
        .collect()
}

/// A sine of `freq` hertz at amplitude `amp`, `n` samples at `sr` (computed in f64 for the tests).
pub(crate) fn sine(freq: f64, amp: f32, sr: f64, n: usize) -> Vec<f32> {
    (0..n).map(|i| (amp as f64 * (core::f64::consts::TAU * freq * i as f64 / sr).sin()) as f32).collect()
}

/// The factory preset "Over the top" (`assets/presets/multiband_dynamics/Over the top.json`), every
/// parameter in [`Control::ALL`]'s order: Depth, Time, Downward, Upward, Input, Output, the two
/// crossovers, then per band (Low, Mid, High) the Down and Up thresholds, the Down and Up ratios,
/// Attack, Release, Gain, Solo and On. Not yet tuned or qualified (#816).
pub(crate) const OVER_THE_TOP: [f32; Control::COUNT] = [
    100.0, 1.0, 100.0, 100.0, 0.0, 0.0, 90.0, 2_500.0, //
    -20.0, -40.0, 8.0, 3.0, 35.0, 120.0, 0.0, 0.0, 1.0, //
    -16.0, -34.0, 8.0, 3.0, 15.0, 80.0, 0.0, 0.0, 1.0, //
    -24.0, -46.0, 8.0, 3.0, 5.0, 40.0, 0.0, 0.0, 1.0,
];

/// [`OVER_THE_TOP`]'s band settings (Low, Mid, High), the per-band values the tests of the ballistics
/// and meters read beside a processor set by [`prepared`] (they read `BAND_DEFAULTS` while those were
/// the preset's values).
pub(crate) fn over_the_top_bands() -> [crate::BandDefaults; crate::BANDS] {
    core::array::from_fn(|b| {
        let v = |i: usize| OVER_THE_TOP[8 + 9 * b + i];
        crate::BandDefaults { down_threshold_db: v(0), up_threshold_db: v(1), down_ratio: v(2), up_ratio: v(3), attack_ms: v(4), release_ms: v(5) }
    })
}

/// Selects "Over the top" deliberately: sets [`OVER_THE_TOP`] and resets (the processor lands on the
/// preset at once, as a host restoring it does).
pub(crate) fn over_the_top(p: &mut MultibandDynamics) {
    for (c, v) in Control::ALL.iter().zip(OVER_THE_TOP) {
        p.set(*c, v);
    }
    p.reset();
}

/// Sets Depth to 0: the device is the bare split (decision 2.2).
pub(crate) fn depth_zero(p: &mut MultibandDynamics) {
    p.set(Control::Depth, 0.0);
    p.reset();
}
