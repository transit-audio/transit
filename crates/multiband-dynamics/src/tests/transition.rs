//! The dry/processed transition (#816; ADR 0053 amendment 2026-12-13, M1, its qualification T1).
//! The path transition is isolated at unity gain through the `hold_split` seam (the processed path is
//! then the unity split; nothing else changes), its twin renders giving the dry input `x` and the
//! processed sum `s` sample for sample:
//!
//! - exact form: the output is `(1 - w)·x + w·s` with `w = F(k)` of the 3 ms raised cosine, the first
//!   sample of a change at `F(1)`, the endpoint reached on the `K`th, `K = round(0.003·fs)` (half up)
//!   at 44.1, 48 and 96 kHz;
//! - no click: decision 14's 12 kHz fourth-order high-pass, 50 ms window, -60 dB relative to the
//!   steady peaks, at 48 kHz, both directions, at 90, 100 and 2,500 Hz and the unity split's two
//!   cancellation frequencies nearby, four starting phases, and reversals at a quarter, half and three
//!   quarters of the way. The high-passed steady tone is taken out (`(1-w)·HP(x) + w·HP(s)`), so what
//!   is measured is what the transition adds. Negative controls: an abrupt switch (`K = 1`, through
//!   the seam) fails it at a demonstrated phase; an abrupt reversal of a running table index (modeled
//!   on the same `x` and `s`) fails the reversal fixture;
//! - the amplitude envelope (a sine and a cosine of equal level on the two channels): at each default
//!   crossover and its cancellation frequency at most 1.1 ms below -6 dB and 0.25 ms below -20 dB,
//!   one sample of discretization allowed;
//! - the #816 kick swept across the transition, both directions, with and without its click: the
//!   first 20 ms peak within 1 dB of the dry peak;
//! - white and pink noise: short-window energy and per-band energy, reported;
//! - repeated reversals cannot hold the output at partial cancellation; Depth automation across 0;
//!   block-size independence with interrupted transitions at the same frames.

use super::{fingerprint, fresh, kick, noise, sine};
use crate::split::{Coefs, Split};
use crate::{BandControl, Control, MultibandDynamics, transition_samples};
use alloc::vec;
use alloc::vec::Vec;

const SR: f32 = 48_000.0;
/// The unity split's two cancellation frequencies near the default crossovers at 48 kHz (its phase
/// is 180 degrees from the dry signal there).
const CANCEL: [f64; 2] = [86.95, 2_586.12];

/// A change of the seam at a frame: `true` requests the processed path.
type Toggle = (usize, bool);

/// Renders `input` through a new instance whose `hold_split` seam starts at `start` (selected at once
/// by reset) and changes at the frames in `toggles`; returns the output and the weight per sample.
fn render(sr: f32, input: &[Vec<f32>], start: bool, toggles: &[Toggle]) -> (Vec<Vec<f32>>, Vec<f32>) {
    render_with(fresh(sr, input.len()), input, start, toggles)
}

fn render_with(mut p: MultibandDynamics, input: &[Vec<f32>], start: bool, toggles: &[Toggle]) -> (Vec<Vec<f32>>, Vec<f32>) {
    p.hold_split(start);
    p.reset();
    let n = input[0].len();
    let mut out = input.to_vec();
    let mut w = Vec::with_capacity(n);
    for i in 0..n {
        if let Some(&(_, on)) = toggles.iter().find(|t| t.0 == i) {
            p.hold_split(on);
        }
        let mut frame: Vec<[f32; 1]> = out.iter().map(|c| [c[i]]).collect();
        let mut views: Vec<&mut [f32]> = frame.iter_mut().map(|f| &mut f[..]).collect();
        p.process(&mut views, 1);
        for (c, f) in out.iter_mut().zip(&frame) {
            c[i] = f[0];
        }
        w.push(p.processed_weight());
    }
    (out, w)
}

/// The processed sum alone: the unity split held from the start.
fn split_path(sr: f32, input: &[Vec<f32>]) -> Vec<Vec<f32>> {
    render(sr, input, true, &[]).0
}

/// The table `F(0..=K)` as the record states it, in f64.
fn f_ref(k: usize) -> Vec<f64> {
    (0..=k).map(|i| (1.0 - (core::f64::consts::PI * i as f64 / k as f64).cos()) / 2.0).collect()
}

#[test]
fn the_transition_takes_exactly_round_three_ms_and_mixes_the_two_paths_by_the_raised_cosine() {
    for (sr, k) in [(44_100.0f32, 132usize), (48_000.0, 144), (96_000.0, 288)] {
        assert_eq!(transition_samples(sr), k, "{sr} Hz");
        let n = (sr * 0.2) as usize;
        let input = vec![noise(21, n, 0.7), sine(2_500.0, 0.5, f64::from(sr), n)];
        let s = split_path(sr, &input);
        let (on, off) = (n / 4, n / 2);
        let (out, w) = render(sr, &input, false, &[(on, true), (off, false)]);
        let f = f_ref(k);
        for i in 0..n {
            // The weight the record states: F(i - on + 1) entering, 1 - F(i - off + 1) returning.
            let want = if i < on {
                0.0
            } else if i < off {
                f[(i - on + 1).min(k)]
            } else {
                1.0 - f[(i - off + 1).min(k)]
            };
            assert!((f64::from(w[i]) - want).abs() <= 1e-6, "{sr} Hz sample {i}: weight {} want {want}", w[i]);
            assert!((0.0..=1.0).contains(&w[i]));
            for c in 0..2 {
                let (x, sv) = (input[c][i], s[c][i]);
                let y = if w[i] == 0.0 {
                    x
                } else if w[i] == 1.0 {
                    sv
                } else {
                    (1.0 - w[i]) * x + w[i] * sv
                };
                assert_eq!(out[c][i].to_bits(), y.to_bits(), "{sr} Hz channel {c} sample {i}");
            }
        }
        // The endpoints are reached on the Kth sample, exactly: the split's, then the input's bits.
        assert_eq!((w[on + k - 2] < 1.0, w[on + k - 1]), (true, 1.0), "{sr} Hz: entry completes in K");
        assert_eq!((w[off + k - 2] > 0.0, w[off + k - 1]), (true, 0.0), "{sr} Hz: return completes in K");
        assert!((0..2).all(|c| out[c][off + k - 1..].iter().zip(&input[c][off + k - 1..]).all(|(a, b)| a.to_bits() == b.to_bits())));
        assert_eq!(w[on], f[1] as f32, "the first sample of a change uses F(1)");
    }
}

/// One RBJ high-pass biquad section in f64 (as `clicks.rs`).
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

/// Decision 14's fourth-order Butterworth high-pass at 12 kHz, in f64.
fn high_passed(x: &[f32]) -> Vec<f64> {
    let mut s1 = Hp::new(12_000.0, 0.541_196_100_146_197, f64::from(SR));
    let mut s2 = Hp::new(12_000.0, 1.306_562_964_876_376_5, f64::from(SR));
    x.iter().map(|&v| s2.tick(s1.tick(f64::from(v)))).collect()
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// The transition's click in dB relative to the steady peaks: the high-passed output less the
/// high-passed steady signals weighted as they are mixed, over the 50 ms after `at`.
fn click_db(x: &[f32], s: &[f32], y: &[f32], w: &[f32], at: usize) -> f64 {
    let (hx, hs, hy) = (high_passed(x), high_passed(s), high_passed(y));
    let mut worst = 0.0f64;
    for i in at..at + 2_400 {
        let wi = f64::from(w[i]);
        worst = worst.max((hy[i] - ((1.0 - wi) * hx[i] + wi * hs[i])).abs());
    }
    let level = peak(&x[at - 4_800..at]).max(peak(&s[at - 4_800..at]));
    20.0 * (worst / f64::from(level)).log10()
}

const TONES: [f64; 5] = [90.0, 100.0, 2_500.0, CANCEL[0], CANCEL[1]];

#[test]
fn the_path_transition_adds_no_click_in_either_direction_or_on_a_reversal() {
    let n = 40_000;
    let at = 24_000;
    let k = transition_samples(SR);
    let mut worst = f64::NEG_INFINITY;
    let mut failures = Vec::new();
    for f in TONES {
        let input = vec![sine(f, 0.5, f64::from(SR), n)];
        let s = split_path(SR, &input);
        // Four starting phases: the change a quarter of the tone's period apart.
        let period = (f64::from(SR) / f) as usize;
        for q in 0..4 {
            let t = at + q * period / 4;
            let mut cases: Vec<(&str, bool, Vec<Toggle>)> = vec![("entry", false, vec![(t, true)]), ("return", true, vec![(t, false)])];
            for (name, frac) in [("a quarter", 4), ("half", 2)] {
                cases.push((name, false, vec![(t, true), (t + k / frac, false)]));
                cases.push((name, true, vec![(t, false), (t + k / frac, true)]));
            }
            cases.push(("three quarters", false, vec![(t, true), (t + 3 * k / 4, false)]));
            cases.push(("three quarters", true, vec![(t, false), (t + 3 * k / 4, true)]));
            for (name, start, toggles) in cases {
                let (y, w) = render(SR, &input, start, &toggles);
                let db = click_db(&input[0], &s[0], &y[0], &w, t);
                worst = worst.max(db);
                if db > -60.0 {
                    failures.push(std::format!("{f} Hz phase {q}/4 {name} from {start}: {db:.1} dB"));
                }
            }
        }
    }
    std::eprintln!("path transition click: worst {worst:.1} dB over every tone, phase, direction and reversal");
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn negative_control_an_abrupt_switch_clicks() {
    let n = 40_000;
    let at = 24_000;
    let mut worst = f64::NEG_INFINITY;
    for f in TONES {
        let input = vec![sine(f, 0.5, f64::from(SR), n)];
        let s = split_path(SR, &input);
        let period = (f64::from(SR) / f) as usize;
        for q in 0..4 {
            let t = at + q * period / 4;
            let mut p = fresh(SR, 1);
            p.set_transition_samples(1);
            let (y, w) = render_with(p, &input, false, &[(t, true)]);
            worst = worst.max(click_db(&input[0], &s[0], &y[0], &w, t));
        }
    }
    std::eprintln!("abrupt switch click: worst {worst:.1} dB");
    assert!(worst > -60.0, "an abrupt switch left only {worst} dB");
}

/// The weights an abrupt reversal of a running table index would give (the rejected design): entry
/// at `t`, the index stepped back from `t + r`.
fn index_reversal_weights(n: usize, t: usize, r: usize, k: usize) -> Vec<f32> {
    let f = f_ref(k);
    let mut idx = 0usize;
    (0..n)
        .map(|i| {
            if i >= t && i < t + r {
                idx = (idx + 1).min(k);
            } else if i >= t + r {
                idx = idx.saturating_sub(1);
            }
            f[idx] as f32
        })
        .collect()
}

#[test]
fn negative_control_an_abrupt_index_reversal_clicks_where_the_step_responses_do_not() {
    let (n, at, k) = (40_000, 24_000, transition_samples(SR));
    let mut worst_model = f64::NEG_INFINITY;
    let mut worst_device = f64::NEG_INFINITY;
    for f in [90.0, 100.0, CANCEL[0]] {
        let input = vec![sine(f, 0.5, f64::from(SR), n)];
        let s = split_path(SR, &input);
        for r in [k / 4, k / 2, 3 * k / 4] {
            let w = index_reversal_weights(n, at, r, k);
            let y: Vec<f32> = (0..n).map(|i| (1.0 - w[i]) * input[0][i] + w[i] * s[0][i]).collect();
            worst_model = worst_model.max(click_db(&input[0], &s[0], &y, &w, at));
            let (yd, wd) = render(SR, &input, false, &[(at, true), (at + r, false)]);
            worst_device = worst_device.max(click_db(&input[0], &s[0], &yd[0], &wd, at));
        }
    }
    std::eprintln!("reversal fixture: index reversal {worst_model:.1} dB, step responses {worst_device:.1} dB");
    assert!(worst_model > -60.0, "the index reversal left only {worst_model} dB");
    assert!(worst_device <= -60.0, "the device's reversal left {worst_device} dB");
}

/// Samples of the transition's window whose envelope (`sqrt(l² + r²)` over the steady level) is
/// below `limit`, and the envelope's minimum in dB.
fn below(l: &[f32], r: &[f32], from: usize, to: usize, level: f32, limit: f32) -> (usize, f64) {
    let mut count = 0;
    let mut min = f64::INFINITY;
    for i in from..to {
        let e = (l[i] * l[i] + r[i] * r[i]).sqrt() / level;
        min = min.min(20.0 * f64::from(e).log10());
        if e < limit {
            count += 1;
        }
    }
    (count, min)
}

#[test]
fn the_amplitude_envelope_spends_at_most_the_stated_time_in_cancellation() {
    let (n, at, k) = (36_000, 24_000, transition_samples(SR));
    let ms = |m: f32| (m * 0.001 * SR) as usize;
    let (lim6, lim20) = (ms(1.1) + 1, ms(0.25) + 1);
    for f in [90.0, 2_500.0, CANCEL[0], CANCEL[1]] {
        let input = vec![
            sine(f, 0.5, f64::from(SR), n),
            sine(f, 0.5, f64::from(SR), n)
                .iter()
                .enumerate()
                .map(|(i, _)| (0.5 * (core::f64::consts::TAU * f * i as f64 / f64::from(SR)).cos()) as f32)
                .collect(),
        ];
        for (name, start, toggles) in [("entry", false, vec![(at, true)]), ("return", true, vec![(at, false)])] {
            let (y, _) = render(SR, &input, start, &toggles);
            let (n6, min) = below(&y[0], &y[1], at, at + k + 1, 0.5, 0.501_187);
            let (n20, _) = below(&y[0], &y[1], at, at + k + 1, 0.5, 0.1);
            std::eprintln!("envelope {f} Hz {name}: minimum {min:.1} dB, {n6} samples below -6 dB, {n20} below -20 dB");
            assert!(n6 <= lim6 && n20 <= lim20, "{f} Hz {name}: {n6} samples below -6 dB (at most {lim6}), {n20} below -20 dB (at most {lim20})");
        }
        // Interrupted transitions: reported, not bounded.
        for (name, frac) in [("a quarter", 4), ("half", 2)] {
            let (y, _) = render(SR, &input, false, &[(at, true), (at + k / frac, false)]);
            let (n6, min) = below(&y[0], &y[1], at, at + 3 * k, 0.5, 0.501_187);
            std::eprintln!("envelope {f} Hz entry reversed at {name}: minimum {min:.1} dB, {n6} samples below -6 dB");
        }
    }
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / x.len() as f64).sqrt()
}

#[test]
fn a_kick_across_the_transition_keeps_its_first_20_ms_peak_within_1_db() {
    let k = transition_samples(SR);
    let lead = 9_600;
    let ms = |m: f32| (m * 0.001 * SR) as usize;
    for click in [0.5, 0.0] {
        let mut x = vec![0.0f32; lead];
        x.extend(kick(SR, -6.0, click));
        let input = vec![x];
        let first = lead..lead + ms(20.0);
        let dry_peak = 20.0 * f64::from(peak(&input[0][first.clone()])).log10();
        let dry_rms = rms(&input[0][first.clone()]);
        let (mut lo, mut hi, mut worst_rms) = (f64::INFINITY, f64::NEG_INFINITY, 0.0f64);
        let mut offset = 0;
        while offset <= k + ms(12.0) {
            let t = lead - k + offset;
            for (start, on) in [(false, true), (true, false)] {
                let (y, _) = render(SR, &input, start, &[(t, on)]);
                let p = 20.0 * f64::from(peak(&y[0][first.clone()])).log10();
                let r = 20.0 * (rms(&y[0][first.clone()]) / dry_rms).log10();
                (lo, hi) = (lo.min(p), hi.max(p));
                worst_rms = if r.abs() > worst_rms.abs() { r } else { worst_rms };
                assert!(
                    (p - dry_peak).abs() <= 1.0,
                    "click {click}, change {offset} samples from {} before the onset, {}: first 20 ms peak {p:.2} dBFS, dry {dry_peak:.2}",
                    k,
                    if on { "entry" } else { "return" }
                );
            }
            offset += 12;
        }
        std::eprintln!(
            "kick, click {click}: dry peak {dry_peak:.2} dBFS; across the sweep {lo:.2} to {hi:.2} dBFS; largest first-20-ms RMS change {worst_rms:+.2} dB"
        );
    }
}

/// Deterministic pink noise (the integer white source through Paul Kellet's economy filter, in f64).
fn pink(seed: u32, n: usize, amp: f32) -> Vec<f32> {
    let white = noise(seed, n, 1.0);
    let (mut b0, mut b1, mut b2) = (0.0f64, 0.0f64, 0.0f64);
    let raw: Vec<f64> = white
        .iter()
        .map(|&w| {
            let w = f64::from(w);
            b0 = 0.99765 * b0 + w * 0.0990460;
            b1 = 0.96300 * b1 + w * 0.2965164;
            b2 = 0.57000 * b2 + w * 1.0526913;
            b0 + b1 + b2 + w * 0.1848
        })
        .collect();
    let p = raw.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    raw.iter().map(|v| (v / p * f64::from(amp)) as f32).collect()
}

/// Energy of `x` in the three default bands, through the device's own split.
fn band_energy(x: &[f32]) -> [f64; 3] {
    let (c1, c2) = (Coefs::at(90.0, SR), Coefs::at(2_500.0, SR));
    let mut s = Split::default();
    let mut e = [0.0f64; 3];
    for &v in x {
        for (acc, b) in e.iter_mut().zip(s.tick(&c1, &c2, v)) {
            *acc += f64::from(b) * f64::from(b);
        }
    }
    e
}

#[test]
fn noise_across_the_transition_is_measured() {
    let (n, at, k) = (24_000, 14_400, transition_samples(SR));
    let win = (0.001 * SR) as usize;
    for (name, x) in [("white", noise(77, n, 0.5)), ("pink", pink(78, n, 0.5))] {
        let input = vec![x];
        for (dir, start, on) in [("entry", false, true), ("return", true, false)] {
            let (y, _) = render(SR, &input, start, &[(at, on)]);
            assert!(y[0].iter().all(|v| v.is_finite()));
            // 1 ms windows sliding over the transition: the largest energy drop against the dry input.
            let mut worst = 0.0f64;
            for i in (at - win)..(at + k) {
                let r = 20.0 * (rms(&y[0][i..i + win]) / rms(&input[0][i..i + win])).log10();
                worst = worst.min(r);
            }
            let span = at..at + k;
            let (eo, ei) = (band_energy(&y[0][span.clone()]), band_energy(&input[0][span]));
            let bands: Vec<f64> = eo.iter().zip(ei).map(|(o, i)| 10.0 * (o / i).log10()).collect();
            std::eprintln!(
                "{name} noise {dir}: deepest 1 ms energy change {worst:+.2} dB; over the transition low/mid/high {:+.2} {:+.2} {:+.2} dB",
                bands[0],
                bands[1],
                bands[2]
            );
        }
    }
}

#[test]
fn repeated_reversals_reach_the_processed_endpoint_before_every_new_return() {
    let k = transition_samples(SR);
    let n = 30 * k;
    let input = vec![sine(90.0, 0.5, f64::from(SR), n)];
    for every in [k / 4, k / 2, 3 * k / 4] {
        let toggles: Vec<Toggle> = (1..n / every).map(|i| (i * every, i % 2 == 1)).collect();
        let (y, w) = render(SR, &input, false, &toggles);
        assert!(y[0].iter().all(|v| v.is_finite()) && w.iter().all(|v| (0.0..=1.0).contains(v)));
        // Between two returns the weight reaches 1. No run of partial weights reaches 3K: an entry, a
        // return interrupting it (at most K - 1 later) and an entry interrupting that return (at most
        // K - 1 later, starting the K-sample hold) are all complete when the hold ends.
        let (mut run, mut longest, mut since_full, mut returns) = (0usize, 0usize, true, 0usize);
        for i in 1..n {
            if w[i] > 0.0 && w[i] < 1.0 {
                run += 1;
                longest = longest.max(run);
            } else {
                run = 0;
            }
            if w[i] == 1.0 {
                since_full = true;
            }
            if w[i] < w[i - 1] && w[i - 1] == 1.0 {
                assert!(since_full, "every {every}: a return at {i} without reaching the processed endpoint");
                since_full = false;
                returns += 1;
            }
        }
        std::eprintln!("reversal every {every} samples: longest partial run {longest} samples (K {k}), {returns} returns");
        assert!(longest < 3 * k, "every {every}: a partial run of {longest} samples");
    }
}

#[test]
fn depth_automation_across_zero_leaves_and_returns_to_the_dry_path() {
    let n = 96_000;
    let input = vec![sine(100.0, 0.5, f64::from(SR), n), noise(5, n, 0.1)];
    for every in [48usize, 480, 4_800, 14_400] {
        let mut p = fresh(SR, 2);
        let mut out = input.clone();
        let mut at = 0;
        let mut i = 0;
        let mut ws = Vec::new();
        while at < n - 24_000 {
            p.set(Control::Depth, if i % 2 == 0 { 40.0 } else { 0.0 });
            i += 1;
            let m = every.min(n - at);
            let mut views: Vec<&mut [f32]> = out.iter_mut().map(|c| &mut c[at..at + m]).collect();
            p.process(&mut views, m);
            assert_eq!(p.latency(), 0);
            ws.push(p.processed_weight());
            at += m;
        }
        p.set(Control::Depth, 0.0);
        let mut views: Vec<&mut [f32]> = out.iter_mut().map(|c| &mut c[at..]).collect();
        p.process(&mut views, n - at);
        assert!(out.iter().flatten().all(|v| v.is_finite()) && ws.iter().all(|v| (0.0..=1.0).contains(v)));
        // Depth glides to exactly 0 (its 20 ms smoothing snaps), then the 3 ms return: the last 100 ms
        // of the half second after the final change are the input.
        let tail = n - 4_800;
        assert_eq!(p.processed_weight(), 0.0, "every {every}");
        assert!((0..2).all(|c| out[c][tail..].iter().zip(&input[c][tail..]).all(|(a, b)| a.to_bits() == b.to_bits())), "every {every}");
        // When the dry path came back: the first frame from which the output is the input to the end.
        let back = (0..n).rev().find(|&j| out[0][j].to_bits() != input[0][j].to_bits()).map_or(0, |j| j + 1);
        std::eprintln!(
            "Depth toggled every {every} frames: exact input again {:.1} ms after the final change to 0 %",
            (back - at) as f32 / SR * 1000.0
        );
    }
}

#[test]
fn an_activating_control_meets_the_click_bound() {
    // The real controls, not the seam: Depth 0 to 50 % on the default ratios (2:1 down), a band Gain
    // 0 to +6 dB, a solo of one band; each step at a block start on a 100 Hz sine at -6 dBFS, the
    // processed twin taking the same step with the split held.
    let (n, at) = (48_000, 24_000);
    let input = [sine(100.0, 0.5, f64::from(SR), n)];
    for (c, v) in [(Control::Depth, 50.0), (Control::Band(0, BandControl::Gain), 6.0), (Control::Band(1, BandControl::Solo), 1.0)] {
        let step = |hold: bool| -> (Vec<f32>, Vec<f32>) {
            let mut p = fresh(SR, 1);
            p.hold_split(hold);
            p.reset();
            let mut y = input[0].clone();
            let mut w = vec![0.0f32; n];
            for i in 0..n {
                if i == at {
                    p.set(c, v);
                }
                let mut f = [y[i]];
                p.process(&mut [&mut f[..]], 1);
                y[i] = f[0];
                w[i] = p.processed_weight();
            }
            (y, w)
        };
        let (s, _) = step(true);
        let (y, w) = step(false);
        let db = click_db(&input[0], &s, &y, &w, at);
        std::eprintln!("activating {c:?} -> {v}: transition click {db:.1} dB");
        assert!(db <= -60.0, "{c:?}: {db} dB");
    }
}

#[test]
fn interrupted_transitions_render_the_same_at_every_block_size() {
    let n = 20_000;
    let k = transition_samples(SR);
    let input = vec![noise(31, n, 0.6), sine(2_500.0, 0.4, f64::from(SR), n)];
    // Seam and Depth changes at the same frames, some inside a running transition.
    let events: Vec<(usize, u8)> = vec![(4_096, 0), (4_096 + k / 3, 1), (4_096 + k / 2, 0), (9_000, 2), (13_000, 3), (13_000 + k / 4, 2)];
    let sizes: [&[usize]; 6] = [&[1], &[32], &[128], &[512], &[1024], &[1, 7, 300, 64, 1024, 3, 513, 128, 2, 999]];
    let mut reference: Option<(Vec<Vec<f32>>, Vec<u64>)> = None;
    for s in sizes {
        let mut p = fresh(SR, 2);
        let mut io = input.clone();
        let (mut at, mut i) = (0, 0);
        while at < n {
            for &(_, e) in events.iter().filter(|(f, _)| *f == at) {
                match e {
                    0 => p.hold_split(true),
                    1 => p.hold_split(false),
                    2 => p.set(Control::Depth, 60.0),
                    _ => p.set(Control::Depth, 0.0),
                }
            }
            let next = events.iter().map(|(f, _)| *f).filter(|&f| f > at).min().unwrap_or(n);
            let m = s[i % s.len()].min(next - at);
            i += 1;
            let mut views: Vec<&mut [f32]> = io.iter_mut().map(|c| &mut c[at..at + m]).collect();
            p.process(&mut views, m);
            at += m;
        }
        let print = fingerprint(&p);
        match &reference {
            None => reference = Some((io, print)),
            Some((r, rp)) => {
                assert!(r.iter().flatten().zip(io.iter().flatten()).all(|(a, b)| a.to_bits() == b.to_bits()), "blocks {s:?}");
                assert_eq!(rp, &print, "blocks {s:?}: end state");
            }
        }
    }
}
