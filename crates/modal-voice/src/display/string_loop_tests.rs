//! The solved partials against the string that plays (#778): a `KarplusString` set up as the voice
//! sets it, struck by a quiet impulse, its output's spectral peaks measured; each of the first
//! partials sits where [`string_partials`] puts it, for a plain, a stiff, a very stiff and a
//! curved-bridge string and for Chord Strings' strings. The stiff strings' partials are measurably
//! off the whole harmonics, so a picture at the harmonics would fail here.

use super::*;
use crate::string::KarplusString;
use transit_resonator::stmlib::random::Random;

/// Samples measured: about half a second at the voice's rate.
const N: usize = 16_384;

/// The string's output for `N` samples after an impulse of 0.01 (below the curved bridge's 0.025),
/// its parameters' ramps settled first.
fn render(frequency: F, dispersion: F, brightness: F, damping: F) -> Vec<f64> {
    let mut s = KarplusString::default();
    s.init(true);
    s.set_frequency(frequency);
    s.set_dispersion(dispersion);
    s.set_brightness(F(brightness.0));
    s.set_damping(damping);
    s.set_position(F(0.8));
    let mut random = Random::default();
    let block = crate::MAX_BLOCK_SIZE;
    let mut out = Vec::with_capacity(N + block);
    let mut blocks = 0;
    while out.len() < N {
        let mut input = vec![F::ZERO; block];
        if blocks == 2 {
            input[0] = F(0.01);
        }
        let mut o = vec![F::ZERO; block];
        let mut a = vec![F::ZERO; block];
        s.process(&input, &mut o, &mut a, &mut random);
        if blocks >= 2 {
            out.extend(o.iter().map(|x| f64::from(x.0)));
        }
        blocks += 1;
    }
    out.truncate(N);
    out
}

/// The Hann-windowed magnitude of `x` at `f` cycles a sample.
fn magnitude(x: &[f64], f: f64) -> f64 {
    let (mut re, mut im) = (0.0, 0.0);
    let (step_c, step_s) = ((TAU * f).cos(), (TAU * f).sin());
    let (mut c, mut s) = (1.0, 0.0);
    #[allow(clippy::cast_precision_loss)]
    let n = x.len() as f64;
    for (i, v) in x.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let w = 0.5 - 0.5 * (TAU * i as f64 / n).cos();
        re += v * w * c;
        im -= v * w * s;
        (c, s) = (c * step_c - s * step_s, s * step_c + c * step_s);
    }
    (re * re + im * im).sqrt()
}

/// The spectral peak nearest `guess` (cycles a sample): the largest of a scan over 2% either side,
/// refined by a golden-section search; `None` when the largest is at the scan's edge.
fn peak_near(x: &[f64], guess: f64) -> Option<f64> {
    let (lo, hi) = (guess * 0.98, guess * 1.02);
    let steps = 80;
    let at = |i: usize| {
        #[allow(clippy::cast_precision_loss)]
        let f = lo + (hi - lo) * i as f64 / f64::from(steps);
        f
    };
    let best = (0..=steps as usize).max_by(|a, b| magnitude(x, at(*a)).total_cmp(&magnitude(x, at(*b))))?;
    if best == 0 || best == steps as usize {
        return None;
    }
    let (mut a, mut b) = (at(best - 1), at(best + 1));
    let phi = 0.5 * (5f64.sqrt() - 1.0);
    for _ in 0..40 {
        let (c, d) = (b - phi * (b - a), a + phi * (b - a));
        if magnitude(x, c) > magnitude(x, d) {
            b = d;
        } else {
            a = c;
        }
    }
    Some(0.5 * (a + b))
}

/// The first `count` solved partials of a string at `frequency` against its measured peaks:
/// returns the worst relative difference and the solved ratios.
fn check(frequency: F, dispersion: F, brightness: F, damping: F, count: usize) -> (f64, Vec<f32>) {
    let solved = loop_partials(frequency, frequency, dispersion, brightness, damping);
    assert!(solved.len() >= count, "{} partials solved", solved.len());
    let x = render(frequency, dispersion, brightness, damping);
    let mut worst = 0.0f64;
    for (k, r) in solved.iter().take(count).enumerate() {
        let want = f64::from(*r) * f64::from(frequency.0);
        let got = peak_near(&x, want).unwrap_or_else(|| panic!("partial {}: no peak within 2% of {want}", k + 1));
        worst = worst.max((got / want - 1.0).abs());
    }
    (worst, solved)
}

#[test]
fn the_solved_partials_are_where_the_string_rings() {
    let c3 = crate::part::note_frequency(F(48.0));
    let c2 = crate::part::note_frequency(F(36.0));
    // Plain (the dead band), stiff, very stiff, a curved bridge, at C3 and C2.
    for (name, frequency, geometry) in
        [("plain C3", c3, 0.25), ("stiff C3", c3, 0.5), ("very stiff C3", c3, 0.75), ("bridge C3", c3, 0.1), ("stiff C2", c2, 0.6)]
    {
        let (worst, solved) = check(frequency, F(geometry), F(0.6), F(0.8), 12);
        println!("{name}: worst {:.4}% over 12 partials", worst * 100.0);
        assert!(worst < 1e-4, "{name}: a partial is {:.3}% off its solved place ({solved:?})", worst * 100.0);
    }
}

#[test]
fn a_stiff_string_stretches_its_partials_off_the_harmonics_and_a_plain_one_does_not() {
    let c3 = crate::part::note_frequency(F(48.0));
    let off = |geometry: f32| {
        let p = loop_partials(c3, c3, F(geometry), F(0.6), F(0.8));
        let f1 = f64::from(p[0]);
        p.iter().take(12).enumerate().map(|(k, r)| (f64::from(*r) / (f1 * (k as f64 + 1.0)) - 1.0).abs()).fold(0.0, f64::max)
    };
    // Plain: every partial within 0.1% of a whole multiple of the first.
    assert!(off(0.25) < 1e-3, "plain: {}", off(0.25));
    // Stiff: some partial more than 1% off (the measured string agrees: the test above).
    assert!(off(0.5) > 1e-2, "stiff: {}", off(0.5));
    assert!(off(0.75) > off(0.5) * 0.5, "very stiff: {}", off(0.75));
}

#[test]
fn chord_strings_partials_are_where_their_strings_ring() {
    let c3 = crate::part::note_frequency(F(48.0));
    for (semitones, brightness) in [(-12.0, 0.3), (0.0, 0.3), (7.0, 0.8), (14.0, 0.6)] {
        let b = F(brightness);
        let dispersion = if b < 0.5 { F::ZERO } else { (b - 0.5) * -0.4 };
        let frequency = c3 * semitones_to_ratio(F(semitones));
        let (worst, solved) = check(frequency, dispersion, b, F(0.8), 10);
        println!("{semitones} st at {brightness}: worst {:.4}% over 10 partials", worst * 100.0);
        assert!(worst < 1e-4, "{semitones} st at {brightness}: {:.3}% off ({solved:?})", worst * 100.0);
        // The public form: the same partials as ratios to the key.
        let public = chord_string_partials(48.0, semitones, brightness, 0.8);
        let scale = frequency.0 / c3.0;
        for (a, b) in public.iter().zip(&solved) {
            assert!((a - b * scale).abs() <= 1e-5 * a.abs(), "{a} against {}", b * scale);
        }
    }
}
