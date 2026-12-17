//! Attack and release timing (decisions 3.1, 3.5 and 14): a level step fed to one band's gain state
//! reaches 63.2 % of its step after attack × Time samples (the reduction, the level rising) and after
//! release × Time samples (the boost, the level falling), within one sample, and follows the analytic
//! one-pole; Time x0.10 and x10 scale both; the detector falls as stated. Counted in samples.

use super::{over_the_top_bands, prepared};
use crate::processor::Band;
use crate::{BandControl, Control, FALL_MS};

const SR: f32 = 48_000.0;

/// A level in dB as the linear detector input that gives it.
fn lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Feeds `band` the constant detector input `d` for `n` samples; returns the reduction or boost state
/// after each.
fn feed(band: &mut Band, d: f32, n: usize, boost: bool) -> std::vec::Vec<f32> {
    let mut m = [0.0f32; 4];
    (0..n)
        .map(|_| {
            band.tick(d, 1.0, 1.0, 1.0, &mut m, &mut [0.0; 2]);
            (if boost { band.b } else { band.r }) as f32
        })
        .collect()
}

/// The first sample index (1-based count) at which `trace` reaches 63.2 % of `target`.
fn reach(trace: &[f32], target: f32) -> usize {
    let goal = (1.0 - (-1.0f64).exp()) as f32 * target;
    trace.iter().position(|&v| v >= goal).map_or(usize::MAX, |i| i + 1)
}

fn check_one_pole(trace: &[f32], target: f32, tau: f64) {
    for (i, &v) in trace.iter().enumerate() {
        let want = f64::from(target) * (1.0 - (-((i + 1) as f64) / tau).exp());
        assert!((f64::from(v) - want).abs() <= 1e-3 * f64::from(target), "sample {i}: {v} vs {want}");
    }
}

#[test]
fn the_reduction_attacks_and_the_boost_releases_in_attack_and_release_times_scaled_by_time() {
    for time in [1.0f32, 0.1, 10.0] {
        for (b, &d) in over_the_top_bands().iter().enumerate() {
            let mut p = prepared(SR, 1);
            p.set(Control::Time, time);
            p.reset();
            let band = &mut p.bands[b];
            // The detector follows its input at once, so the level steps (the fall is tested below).
            band.fall = 0.0;
            // Reduction: from between the thresholds to 20 dB over the upper one (above the knee).
            let level = d.down_threshold_db + 20.0;
            let target = 20.0 * (1.0 - 1.0 / d.down_ratio);
            let tau = f64::from(d.attack_ms * time) * f64::from(SR) / 1000.0;
            feed(band, lin((d.down_threshold_db + d.up_threshold_db) / 2.0), 10, false);
            assert_eq!(band.r, 0.0);
            let trace = feed(band, lin(level), (tau * 6.0) as usize + 8, false);
            let n = reach(&trace, target);
            assert!((n as f64 - tau).abs() <= 1.0, "band {b}, Time x{time}: reduction reached 63.2% after {n}, want {tau}");
            check_one_pole(&trace, target, tau);
            // Boost: from between the thresholds to 20 dB under the lower one (below the knee).
            let level = d.up_threshold_db - 20.0;
            let target = 20.0 * (1.0 - 1.0 / d.up_ratio);
            let tau = f64::from(d.release_ms * time) * f64::from(SR) / 1000.0;
            feed(band, lin((d.down_threshold_db + d.up_threshold_db) / 2.0), (tau * 30.0) as usize, true);
            assert_eq!(band.b, 0.0, "band {b}: the boost released to 0");
            let trace = feed(band, lin(level), (tau * 6.0) as usize + 8, true);
            let n = reach(&trace, target);
            assert!((n as f64 - tau).abs() <= 1.0, "band {b}, Time x{time}: boost reached 63.2% after {n}, want {tau}");
            check_one_pole(&trace, target, tau);
        }
    }
}

#[test]
fn the_boost_stops_at_attack_speed_and_the_reduction_lets_go_at_release_speed() {
    let mut p = prepared(SR, 1);
    p.set(Control::Band(0, BandControl::Attack), 2.0);
    p.set(Control::Band(0, BandControl::Release), 200.0);
    p.reset();
    let band = &mut p.bands[0];
    band.fall = 0.0;
    // Full boost, then the level jumps between the thresholds: the boost falls with the attack.
    feed(band, lin(-80.0), 200_000, true);
    let start = band.b as f32;
    let trace = feed(band, lin(-30.0), 200, true);
    let tau = 2.0 * f64::from(SR) / 1000.0;
    let n = trace.iter().position(|&v| v <= start * (-1.0f64).exp() as f32).map_or(usize::MAX, |i| i + 1);
    assert!((n as f64 - tau).abs() <= 1.0, "boost fell to 36.8% after {n}, want {tau}");
    // Full reduction, then the level drops between the thresholds: the reduction falls with the release.
    feed(band, lin(0.0), 10_000, false);
    let start = band.r as f32;
    let trace = feed(band, lin(-30.0), 20_000, false);
    let tau = 200.0 * f64::from(SR) / 1000.0;
    let n = trace.iter().position(|&v| v <= start * (-1.0f64).exp() as f32).map_or(usize::MAX, |i| i + 1);
    assert!((n as f64 - tau).abs() <= 1.0, "reduction fell to 36.8% after {n}, want {tau}");
}

#[test]
fn the_detectors_fall_in_their_fixed_times() {
    for sr in [44_100.0f32, 48_000.0, 192_000.0] {
        let mut p = prepared(sr, 1);
        for (b, fall_ms) in FALL_MS.iter().enumerate() {
            let band = &mut p.bands[b];
            let mut m = [0.0f32; 4];
            band.tick(1.0, 1.0, 1.0, 1.0, &mut m, &mut [0.0; 2]);
            assert_eq!(band.env, 1.0);
            let tau = f64::from(*fall_ms) * f64::from(sr) / 1000.0;
            let mut n = 0usize;
            while band.env > (-1.0f64).exp() as f32 {
                band.tick(0.0, 1.0, 1.0, 1.0, &mut m, &mut [0.0; 2]);
                n += 1;
            }
            assert!((n as f64 - tau).abs() <= 1.0, "{sr} Hz band {b}: fell to 1/e after {n}, want {tau}");
            // A louder input rises at once.
            band.tick(0.5, 1.0, 1.0, 1.0, &mut m, &mut [0.0; 2]);
            assert_eq!(band.env, 0.5);
        }
    }
}

#[test]
fn the_gain_change_is_rounded_once_from_the_f64_states() {
    // A boost of 20.0000009 dB against a reduction of 20 dB: rounded once, the change is 9e-7 dB and
    // the gain 1.0000001; rounding each state to f32 first (both to 20.0) would make it exactly 1.
    let mut p = prepared(SR, 1);
    let band = &mut p.bands[0];
    band.fall = 0.0;
    // Coefficients of 1 hold both states, and a level between the thresholds makes both targets 0, so
    // `target + (state - target)·1` returns each state exactly.
    band.att = 1.0;
    band.rel = 1.0;
    band.b = 20.000_000_9;
    band.r = 20.0;
    let mut m = [0.0f32; 4];
    let (gain, _) = band.tick(lin(-30.0), 1.0, 1.0, 1.0, &mut m, &mut [0.0; 2]);
    assert_eq!((band.b, band.r), (20.000_000_9, 20.0));
    assert_eq!(gain, 1.000_000_1, "gain {gain}");
}
