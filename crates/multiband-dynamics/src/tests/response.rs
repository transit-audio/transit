//! The strip's response function (ADR 0053 amendment 2026-12-10, D5) against an f64 evaluation of the
//! split's own sections, at every rate and crossover pair of the flat-sum test: within 0.01 dB at 200
//! log-spaced frequencies from 20 Hz to 20 kHz, both ends included. Negative control: the unwarped
//! analog prototype misses the bound near Nyquist.

use crate::response::{RESPONSE_FLOOR_DB, band_response_db};

const RATES: [f64; 4] = [44_100.0, 48_000.0, 96_000.0, 192_000.0];
const PAIRS: [(f32, f32); 4] = [(90.0, 2_500.0), (30.0, 60.0), (2_000.0, 4_000.0), (2_000.0, 16_000.0)];
const POINTS: usize = 200;

/// The magnitudes of one Butterworth section's low and high pass at `s = j·t` (t the frequency over
/// the section's own, both warped or both not).
fn section(t: f64) -> (f64, f64) {
    let k = core::f64::consts::SQRT_2;
    let den = ((1.0 - t * t).powi(2) + (k * t).powi(2)).sqrt();
    (1.0 / den, t * t / den)
}

/// The three bands in dB from their sections: each LP4 and HP4 is two sections.
fn reference(f1: f64, f2: f64, sr: f64, f: f64, warped: bool) -> [f64; 3] {
    let x = |f: f64| if warped { (core::f64::consts::PI * f / sr).tan() } else { f };
    let ((lp1, hp1), (lp2, hp2)) = (section(x(f) / x(f1)), section(x(f) / x(f2)));
    [lp1 * lp1, hp1 * hp1 * lp2 * lp2, hp1 * hp1 * hp2 * hp2].map(|m| (20.0 * m.log10()).max(f64::from(RESPONSE_FLOOR_DB)))
}

/// The largest error in dB over the points, against the warped or the unwarped reference.
fn worst(sr: f64, (f1, f2): (f32, f32), warped: bool) -> f64 {
    (0..POINTS)
        .map(|i| {
            let f = 20.0 * 1000f64.powf(i as f64 / (POINTS - 1) as f64);
            let got = band_response_db(f1, f2, sr as f32, f as f32);
            let want = reference(f64::from(f1), f64::from(f2), sr, f, warped);
            got.iter().zip(want).map(|(g, w)| (f64::from(*g) - w).abs()).fold(0.0, f64::max)
        })
        .fold(0.0, f64::max)
}

#[test]
fn the_response_function_is_the_splits_digital_response() {
    for sr in RATES {
        for pair in PAIRS {
            let e = worst(sr, pair, true);
            assert!(e <= 0.01, "{sr} Hz, {pair:?}: off by {e} dB");
        }
    }
}

#[test]
fn an_unwarped_prototype_misses_the_bound_near_nyquist() {
    let e = worst(44_100.0, (2_000.0, 16_000.0), false);
    assert!(e > 1.0, "off by only {e} dB");
}

#[test]
fn a_response_is_finite_floored_and_never_above_unity_for_any_input() {
    for sr in [f32::NAN, 0.0, 1_000.0, 44_100.0, f32::INFINITY] {
        for f in [f32::NAN, f32::NEG_INFINITY, 0.0, 20.0, 20_000.0, f32::INFINITY] {
            for v in band_response_db(90.0, 2_500.0, sr, f) {
                assert!((RESPONSE_FLOOR_DB..=0.001).contains(&v), "{v} at {f} Hz, {sr} Hz");
            }
        }
    }
}
