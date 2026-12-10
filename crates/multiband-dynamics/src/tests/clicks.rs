//! Automation without clicks, at the core (decision 14): a 100 Hz sine at 48 kHz into the device at its
//! defaults except Low Gain +6 dB and Mid Gain -6 dB; after 500 ms one parameter steps at a block
//! start; the output high-passed at 12 kHz (fourth-order Butterworth, here in f64) holds no sample
//! above -60 dB relative to the larger of the output's steady peaks before and after the step, in the
//! 50 ms after it. Each step with a negative control fails the bound with that parameter's smoothing
//! taken off (in process, through the `unsmooth` seam).
//!
//! The sine is at -6 dBFS as the record states, except for the Upward step: at -6 dBFS every band
//! sits above its lower threshold, so the boost is 0 and Upward moves nothing (with or without
//! smoothing). That step uses -50 dBFS, below the lower thresholds, where Upward has work to do.
//!
//! Input is a pure gain before the detectors: at Depth 100 the dynamics answer its 48 dB rise with their
//! own attack, which puts more above 12 kHz than the bound allows (measured -49.5 dB), and the same rise
//! made by the source (a fade with the Input smoother's own shape) measures the same, so the parameter
//! adds nothing to it. Input alone is held to the bound at Depth 0 and to the source's figure at Depth
//! 100. The crossovers meet the bound at Depth 0 and at Depth 100: a gliding crossover's coefficients
//! are recomputed every sample (on the 16-sample tick alone they measured -50.1 and -59.0 dB).

use super::prepared;
use crate::{BandControl, Control};
use alloc::vec::Vec;

const SR: f32 = 48_000.0;
const STEP_AT: usize = 24_000;
const BLOCK: usize = 64;
const MINUS_6: f32 = 0.501_187_2;
const MINUS_50: f32 = 0.003_162_278;

/// One RBJ high-pass biquad section in f64 (transposed direct form II).
struct Hp {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Hp {
    fn new(f: f64, q: f64, sr: f64) -> Hp {
        let w = core::f64::consts::TAU * f / sr;
        let (s, c) = w.sin_cos();
        let alpha = s / (2.0 * q);
        let a0 = 1.0 + alpha;
        let b0 = (1.0 + c) / 2.0 / a0;
        Hp { b: [b0, -(1.0 + c) / a0, b0], a: [-2.0 * c / a0, (1.0 - alpha) / a0], z: [0.0; 2] }
    }

    fn tick(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

fn high_passed(x: &[f32]) -> Vec<f64> {
    let mut s1 = Hp::new(12_000.0, 0.541_196_100_146_197, f64::from(SR));
    let mut s2 = Hp::new(12_000.0, 1.306_562_964_876_376_5, f64::from(SR));
    x.iter().map(|&v| s2.tick(s1.tick(f64::from(v)))).collect()
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// The click level in dB relative to the steady peaks for one step.
fn click_db(control: Control, from: f32, to: f32, amp: f32, unsmoothed: bool) -> f64 {
    click_db_with(control, from, to, amp, unsmoothed, 100.0)
}

fn click_db_with(control: Control, from: f32, to: f32, amp: f32, unsmoothed: bool, depth: f32) -> f64 {
    let mut p = prepared(SR, 1);
    p.set(Control::Depth, depth);
    p.set(Control::Band(0, BandControl::Gain), 6.0);
    p.set(Control::Band(1, BandControl::Gain), -6.0);
    p.set(control, from);
    p.reset();
    if unsmoothed {
        p.unsmooth(control);
    }
    let total = 2 * STEP_AT;
    let mut x = super::sine(100.0, amp, f64::from(SR), total);
    let mut at = 0;
    while at < total {
        if at == STEP_AT {
            p.set(control, to);
        }
        let mut view = [&mut x[at..at + BLOCK]];
        p.process(&mut view, BLOCK);
        at += BLOCK;
    }
    let hp = high_passed(&x);
    let before = peak(&x[STEP_AT - 4_800..STEP_AT]);
    let after = peak(&x[total - 4_800..]);
    let click = hp[STEP_AT..STEP_AT + 2_400].iter().fold(0.0f64, |m, v| m.max(v.abs()));
    20.0 * (click / f64::from(before.max(after))).log10()
}

/// The click level for the same 48 dB rise made by the source instead of the Input parameter: Input
/// fixed at +24 dB, the sine faded in from -48 dB by the Input smoother's own one-pole at the step.
fn source_fade_db() -> f64 {
    let mut p = prepared(SR, 1);
    p.set(Control::Band(0, BandControl::Gain), 6.0);
    p.set(Control::Band(1, BandControl::Gain), -6.0);
    p.set(Control::Input, 24.0);
    p.reset();
    let total = 2 * STEP_AT;
    let mut x = super::sine(100.0, MINUS_6, f64::from(SR), total);
    let coef = crate::smooth::time_coef(crate::processor::LEVEL_MS, SR);
    let mut g = crate::math::db_to_gain(-48.0);
    for (n, v) in x.iter_mut().enumerate() {
        if n >= STEP_AT {
            g = 1.0 + (g - 1.0) * coef;
        }
        *v *= g;
    }
    let mut at = 0;
    while at < total {
        let mut view = [&mut x[at..at + BLOCK]];
        p.process(&mut view, BLOCK);
        at += BLOCK;
    }
    let hp = high_passed(&x);
    let before = peak(&x[STEP_AT - 4_800..STEP_AT]);
    let after = peak(&x[total - 4_800..]);
    let click = hp[STEP_AT..STEP_AT + 2_400].iter().fold(0.0f64, |m, v| m.max(v.abs()));
    20.0 * (click / f64::from(before.max(after))).log10()
}

#[test]
fn smoothed_steps_stay_under_the_bound_and_unsmoothed_ones_break_it() {
    let low = |c| Control::Band(0, c);
    let steps: [(Control, f32, f32, f32); 9] = [
        (Control::Depth, 0.0, 100.0, MINUS_6),
        (Control::Downward, 0.0, 100.0, MINUS_6),
        (Control::Upward, 0.0, 100.0, MINUS_50),
        (Control::Output, -24.0, 24.0, MINUS_6),
        (low(BandControl::Gain), -24.0, 24.0, MINUS_6),
        (Control::XoverLow, 90.0, 400.0, MINUS_6),
        (Control::XoverHigh, 2_500.0, 600.0, MINUS_6),
        (low(BandControl::Solo), 0.0, 1.0, MINUS_6),
        (low(BandControl::On), 1.0, 0.0, MINUS_6),
    ];
    let mut failures = Vec::new();
    for (c, from, to, amp) in steps {
        let smooth = click_db(c, from, to, amp, false);
        let hard = click_db(c, from, to, amp, true);
        std::eprintln!("click {c:?} {from} -> {to}: smoothed {smooth:.1} dB, unsmoothed {hard:.1} dB");
        if smooth > -60.0 {
            failures.push(std::format!("{c:?} {from} -> {to}: smoothed step leaves {smooth} dB"));
        }
        if hard <= -60.0 {
            failures.push(std::format!("{c:?} {from} -> {to}: the unsmoothed step leaves only {hard} dB"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn the_input_step_is_smooth_itself_and_adds_nothing_to_the_dynamics_answer() {
    let (c, from, to) = (Control::Input, -24.0, 24.0);
    let quiet = click_db_with(c, from, to, MINUS_6, false, 0.0);
    let full = click_db(c, from, to, MINUS_6, false);
    let hard = click_db(c, from, to, MINUS_6, true);
    let fade = source_fade_db();
    std::eprintln!(
        "click Input {from} -> {to}: smoothed at Depth 0 {quiet:.1} dB, at Depth 100 {full:.1} dB, unsmoothed at Depth 100 {hard:.1} dB, the same rise from the source {fade:.1} dB"
    );
    assert!(quiet <= -60.0, "smoothed at Depth 0 leaves {quiet} dB");
    assert!(hard > -60.0 && hard >= full + 20.0, "unsmoothed at Depth 100 leaves only {hard} dB (smoothed {full} dB)");
    assert!((full - fade).abs() <= 0.5, "Input step {full} dB vs the source's own fade {fade} dB");
}

#[test]
fn crossover_steps_meet_the_bound_at_depth_zero_too() {
    for (c, from, to) in [(Control::XoverLow, 90.0f32, 400.0f32), (Control::XoverHigh, 2_500.0, 600.0)] {
        let quiet = click_db_with(c, from, to, MINUS_6, false, 0.0);
        std::eprintln!("click {c:?} {from} -> {to}: smoothed at Depth 0 {quiet:.1} dB");
        assert!(quiet <= -60.0, "{c:?}: smoothed at Depth 0 leaves {quiet} dB");
    }
}

#[test]
fn threshold_ratio_and_time_steps_stay_under_the_bound() {
    let low = |c| Control::Band(0, c);
    let steps: [(Control, f32, f32); 4] = [
        (low(BandControl::DownThreshold), -60.0, 0.0),
        (low(BandControl::DownThreshold), 0.0, -60.0),
        (low(BandControl::DownRatio), 1.0, 8.0),
        (Control::Time, 0.1, 10.0),
    ];
    for (c, from, to) in steps {
        let smooth = click_db(c, from, to, MINUS_6, false);
        std::eprintln!("click {c:?} {from} -> {to}: {smooth:.1} dB");
        assert!(smooth <= -60.0, "{c:?} {from} -> {to}: {smooth} dB");
    }
}
