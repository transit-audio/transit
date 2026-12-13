//! Flat sum at Depth 0 (decisions 2.2 and 14): the split's sum has unit magnitude within ±0.01 dB from
//! 20 Hz to 0.45·fs and the phase of the digital `AP(f1)·AP(f2)` within 0.5 degree, at 44.1, 48, 96
//! and 192 kHz and four crossover pairs. Negative control in process: without the low band's allpass
//! the octave pairs dip by about 3.6 dB and fail the bound. And the device at Depth 0 with the
//! processed path held (the active unity split; without the hold Depth 0 selects the dry path, #816)
//! equals the bare split sum sample for sample.

use super::{depth_zero, noise, prepared, run};
use crate::Control;
use crate::split::{Coefs, Split};
use alloc::vec::Vec;

const RATES: [f64; 4] = [44_100.0, 48_000.0, 96_000.0, 192_000.0];
const PAIRS: [(f32, f32); 4] = [(90.0, 2_500.0), (30.0, 60.0), (2_000.0, 4_000.0), (2_000.0, 16_000.0)];
const POINTS: usize = 200;

/// The split's summed impulse response, one second long, trailing exact zeros dropped.
fn impulse_response(sr: f64, f1: f32, f2: f32, compensated: bool) -> Vec<f64> {
    let c1 = Coefs::at(f1, sr as f32);
    let c2 = Coefs::at(f2, sr as f32);
    let mut s = Split::default();
    let n = sr as usize;
    let mut h: Vec<f64> = (0..n)
        .map(|i| {
            let x = if i == 0 { 1.0 } else { 0.0 };
            let [l, m, hi] = if compensated { s.tick(&c1, &c2, x) } else { s.tick_uncompensated(&c1, &c2, x) };
            f64::from(l + m + hi)
        })
        .collect();
    while h.last() == Some(&0.0) {
        h.pop();
    }
    h
}

/// The DFT of `h` at angular frequency `w` (radians per sample), in f64, with a rotating phasor
/// renormalized every 1024 samples.
fn dft(h: &[f64], w: f64) -> (f64, f64) {
    let (mut re, mut im) = (0.0, 0.0);
    let (sw, cw) = (-w).sin_cos();
    let (mut pr, mut pi) = (1.0f64, 0.0f64);
    for (n, &x) in h.iter().enumerate() {
        if n % 1024 == 0 {
            let (s, c) = (-w * n as f64).sin_cos();
            (pr, pi) = (c, s);
        }
        re += x * pr;
        im += x * pi;
        (pr, pi) = (pr * cw - pi * sw, pr * sw + pi * cw);
    }
    (re, im)
}

/// The phase in degrees of the digital `AP(fc)` (the analog allpass through the bilinear transform
/// with the device's prewarp `g = tan(π·fc/fs)`) at angular frequency `w`.
fn ap_phase_deg(fc: f64, sr: f64, w: f64) -> f64 {
    let g = (core::f64::consts::PI * fc / sr).tan();
    let t = (w / 2.0).tan() / g; // s = j·t
    let k = core::f64::consts::SQRT_2;
    // (1 - t² - j·k·t) / (1 - t² + j·k·t): phase = -2·atan2(k·t, 1 - t²).
    (-2.0 * (k * t).atan2(1.0 - t * t)).to_degrees()
}

fn wrap_deg(d: f64) -> f64 {
    let mut d = d % 360.0;
    if d > 180.0 {
        d -= 360.0;
    }
    if d < -180.0 {
        d += 360.0;
    }
    d
}

/// The largest magnitude error in dB and phase error in degrees over the 200 log-spaced points.
fn errors(sr: f64, f1: f32, f2: f32, compensated: bool) -> (f64, f64) {
    let h = impulse_response(sr, f1, f2, compensated);
    let (lo, hi) = (20.0f64, 0.45 * sr);
    let (mut mag, mut phase) = (0.0f64, 0.0f64);
    for i in 0..POINTS {
        let f = lo * (hi / lo).powf(i as f64 / (POINTS - 1) as f64);
        let w = core::f64::consts::TAU * f / sr;
        let (re, im) = dft(&h, w);
        let db = 10.0 * (re * re + im * im).log10();
        mag = mag.max(db.abs());
        let want = ap_phase_deg(f64::from(f1), sr, w) + ap_phase_deg(f64::from(f2), sr, w);
        phase = phase.max(wrap_deg(im.atan2(re).to_degrees() - want).abs());
    }
    (mag, phase)
}

#[test]
fn the_split_sums_flat_with_the_allpass_phase_at_every_rate_and_pair() {
    let mut worst = (0.0f64, 0.0f64);
    for sr in RATES {
        for (f1, f2) in PAIRS {
            let (mag, phase) = errors(sr, f1, f2, true);
            assert!(mag <= 0.01, "{sr} Hz, {f1}/{f2}: magnitude off by {mag} dB");
            assert!(phase <= 0.5, "{sr} Hz, {f1}/{f2}: phase off by {phase} degrees");
            worst = (worst.0.max(mag), worst.1.max(phase));
        }
    }
    std::eprintln!("flat sum: worst magnitude error {:.3e} dB, worst phase error {:.3e} degrees", worst.0, worst.1);
}

#[test]
fn without_the_low_bands_allpass_the_octave_pairs_fail_the_bound() {
    for sr in RATES {
        for (f1, f2) in [(30.0, 60.0), (2_000.0, 4_000.0)] {
            let (mag, _) = errors(sr, f1, f2, false);
            assert!(mag > 1.0, "{sr} Hz, {f1}/{f2}: the uncompensated sum is off by only {mag} dB");
        }
    }
}

#[test]
fn the_device_at_depth_zero_is_the_bare_split_sample_for_sample() {
    for (sr, ch) in [(48_000.0f32, 2usize), (44_100.0, 1), (96_000.0, 2)] {
        let mut p = prepared(sr, ch);
        p.set(Control::XoverLow, 150.0);
        p.set(Control::XoverHigh, 5_000.0);
        depth_zero(&mut p);
        // The used pair as the device holds it: exp2 of the log2-domain smoothers, snapped by reset.
        let (f1, f2) = p.crossovers_now();
        let (u1, u2) = crate::used_crossovers(150.0, 5_000.0, sr);
        assert!((f1 / u1 - 1.0).abs() < 1e-6 && (f2 / u2 - 1.0).abs() < 1e-6, "{f1} {f2}");
        let (c1, c2) = (Coefs::at(f1, sr), Coefs::at(f2, sr));
        let input: Vec<Vec<f32>> = (0..ch).map(|c| noise(7 + c as u32, 9_000, 0.8)).collect();
        let mut io = input.clone();
        run(&mut p, &mut io, 128);
        for (c, (x, y)) in input.iter().zip(&io).enumerate() {
            let mut s = Split::default();
            for (n, (&xi, &yi)) in x.iter().zip(y).enumerate() {
                let [l, m, h] = s.tick(&c1, &c2, xi);
                assert_eq!((l + m + h).to_bits(), yi.to_bits(), "{sr} Hz channel {c} sample {n}");
            }
        }
    }
}
