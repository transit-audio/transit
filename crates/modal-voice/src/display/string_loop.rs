//! Where a string's partials sound (#778): the frequencies at which the string's loop
//! (`KarplusString::process`) turns its signal by a whole number of turns, solved from the loop's
//! own parts. A stiff string (the string model's geometry above 26%) reads part of its delay
//! through an allpass, which moves its partials off the whole harmonics; a curved bridge (below
//! 24%, and always on Chord Strings) blends in a DC blocker, which lifts the lowest partials.
//!
//! The loop at rest, every part linear: the four-point Hermite read of the main delay, the
//! stiffness allpass or the AC-blocking blend, the three-tap damping filter (one sample of delay,
//! for which the delay is shortened by one) and the damping low-pass (a trapezoidal state-variable
//! filter, for whose delay the string's table shortens the delay). Left out, so the places are
//! those of a quiet, steady string: the curved bridge's delay modulation (it acts only above a
//! level of 0.025), the noise's (random, past 81.5% of the geometry), the parameters' ramps
//! between blocks, and the resampling below 11.7 Hz. The damping the voice lowers while it plays
//! (some strikes, the bow) moves the low-pass a little; the knob's is used.

use super::{F, FrequencyApproximation, interpolate, semitones_to_ratio, tan};
use crate::resources::LUT_SVF_SHIFT;
use std::f64::consts::{PI, TAU};
use transit_resonator::stmlib::constrain;

/// The partials of the string model at `midi_pitch` (the key plus Tune) for the panel's geometry,
/// brightness and damping (each 0 to 1, as the part reads them): frequency ratios to the key,
/// ascending, those below 0.49 of the rate (as the modal bank's modes).
#[must_use]
pub fn string_partials(midi_pitch: f32, geometry: f32, brightness: f32, damping: f32) -> Vec<f32> {
    let key = crate::part::note_frequency(F(midi_pitch));
    loop_partials(key, key, F(geometry), F(brightness), F(damping))
}

/// The partials of the Chord Strings string transposed by `semitones` (a chord table entry) at
/// `midi_pitch`, as ratios to the key's frequency, ascending, below 0.49 of the rate. The voice
/// gives these strings a curved bridge from the brightness (`Voice::process`: none of the stiffness
/// the string model takes from the geometry).
#[must_use]
pub fn chord_string_partials(midi_pitch: f32, semitones: f32, brightness: f32, damping: f32) -> Vec<f32> {
    let key = crate::part::note_frequency(F(midi_pitch));
    let frequency = key * semitones_to_ratio(F(semitones));
    let b = F(brightness);
    let dispersion = if b < 0.5 { F::ZERO } else { (b - 0.5) * -0.4 };
    loop_partials(frequency, key, dispersion, b, F(damping))
}

/// The partials of a string at `frequency` (a fraction of the rate) as ratios to `key`: each
/// frequency below 0.49 of the rate where the loop's phase lag is a whole number of turns.
/// `dispersion` is the control the voice passes to `set_dispersion`.
pub(super) fn loop_partials(frequency: F, key: F, dispersion: F, brightness: F, damping: F) -> Vec<f32> {
    let l = StringLoop::new(frequency, dispersion, brightness, damping);
    let top = 0.49 * TAU;
    // Eight steps per harmonic: the loop's phase grows by well under a turn in a step.
    let step = TAU * f64::from(frequency.0) / 8.0;
    let mut out = Vec::new();
    let mut turns = 1.0;
    let mut lo = step * 1e-3;
    while lo < top {
        let hi = (lo + step).min(top);
        while l.lag(hi) >= TAU * turns {
            let (mut a, mut b) = (lo, hi);
            for _ in 0..60 {
                let m = 0.5 * (a + b);
                if l.lag(m) < TAU * turns {
                    a = m;
                } else {
                    b = m;
                }
            }
            #[allow(clippy::cast_possible_truncation)]
            out.push((0.5 * (a + b) / (TAU * f64::from(key.0))) as f32);
            turns += 1.0;
        }
        lo = hi;
    }
    out
}

/// The loop's linear parts at rest, as `KarplusString::process_internal` sets them up.
#[derive(Clone, Copy, Debug)]
pub(super) struct StringLoop {
    /// The Hermite read: its whole samples, its fraction and its four taps' weights (at -1, 0, 1
    /// and 2 samples past the whole ones).
    whole: f64,
    fraction: f64,
    taps: [f64; 4],
    /// The stiffness allpass: its delay in whole samples and its gain.
    allpass: Option<(f64, f64)>,
    /// The AC-blocking blend (`ac_blocking_amount`) and the DC blocker's pole.
    blend: f64,
    pole: f64,
    /// The damping low-pass's `g` and damping `r`.
    g: f64,
    r: f64,
}

impl StringLoop {
    pub(super) fn new(frequency: F, dispersion: F, brightness: F, damping: F) -> Self {
        let rate = crate::SAMPLE_RATE;
        // `set_dispersion`: the control around a dead band at 0.25.
        let dispersion = if dispersion < 0.24 {
            (dispersion - 0.24) * 4.166
        } else if dispersion > 0.26 {
            (dispersion - 0.26) * 1.35135
        } else {
            F::ZERO
        };
        let delay = constrain(1.0 / frequency, F(4.0), F::from_usize(crate::string::DELAY_LINE_SIZE) - 4.0);
        // The damping low-pass and the delay's compensation for it.
        let mut cutoff = (24.0 + damping * damping * 48.0 + brightness * brightness * 24.0).min(F(84.0));
        let mut damping_f = (frequency * semitones_to_ratio(cutoff)).min(F(0.499));
        if damping >= 0.95 {
            let to_infinite = 20.0 * (damping - 0.95);
            damping_f += to_infinite * (0.4999 - damping_f);
            cutoff += to_infinite * (128.0 - cutoff);
        }
        let compensation = 1.0 - interpolate(&LUT_SVF_SHIFT, cutoff, 1.0);
        let delay = delay * compensation - 1.0;
        // The stiffness section.
        let stretch_point = if dispersion <= 0.0 { F::ZERO } else { dispersion * (2.0 - dispersion) * 0.475 };
        let ap_gain = -0.618 * dispersion / (0.15 + dispersion.abs());
        let ap_delay = delay * stretch_point;
        let main_delay = delay - ap_delay;
        let (read, allpass) = if ap_delay >= 4.0 && main_delay >= 4.0 {
            (main_delay, Some((f64::from(ap_delay.0.trunc()), f64::from(ap_gain.0))))
        } else {
            (delay, None)
        };
        let whole = read.0.trunc();
        let fraction = read.0 - whole;
        let blend = if dispersion < 0.0 { -dispersion } else { F::ZERO };
        let pole = 1.0 - F(20.0) / rate;
        Self {
            whole: f64::from(whole),
            fraction: f64::from(fraction),
            taps: hermite_taps(fraction),
            allpass,
            blend: f64::from(blend.0),
            pole: f64::from(pole.0),
            g: f64::from(tan(FrequencyApproximation::Accurate, damping_f).0),
            r: 2.0,
        }
    }

    /// The loop's phase lag at `w` radians a sample (0 to pi), unwrapped: every part's, summed.
    pub(super) fn lag(&self, w: f64) -> f64 {
        // The Hermite read: its whole samples and fraction, plus its taps' small departure from a
        // linear phase.
        let (mut re, mut im) = (0.0, 0.0);
        for (i, t) in self.taps.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let k = i as f64 - 1.0;
            re += t * (w * k).cos();
            im -= t * (w * k).sin();
        }
        let departure = wrap(-im.atan2(re) - w * self.fraction);
        let mut lag = w * (self.whole + self.fraction) + departure;
        // The allpass `(z^-M - g) / (1 - g z^-M)`.
        if let Some((m, g)) = self.allpass {
            let t = m * w;
            lag += t + 2.0 * (g * t.sin()).atan2(1.0 - g * t.cos());
        }
        // The blend `(1 - a) + a (1 - z^-1) / (1 - p z^-1)`.
        if self.blend != 0.0 {
            let (c, s) = (w.cos(), -w.sin());
            let (nr, ni) = (1.0 - c, -s);
            let (dr, di) = (1.0 - self.pole * c, -self.pole * s);
            let d2 = dr * dr + di * di;
            let (qr, qi) = ((nr * dr + ni * di) / d2, (ni * dr - nr * di) / d2);
            let a = self.blend;
            lag -= (a * qi).atan2(1.0 - a + a * qr);
        }
        // The three-tap damping filter: one sample.
        lag += w;
        // The trapezoidal low-pass: the bilinear map of `1 / (s^2 + r s + 1)`.
        let x = (0.5 * w).tan() / self.g;
        lag + (self.r * x).atan2(1.0 - x * x)
    }
}

/// The four taps' weights of `DelayLine::read_hermite` at `fraction`: the read's own arithmetic
/// applied to each tap alone.
fn hermite_taps(fraction: f32) -> [f64; 4] {
    let read = |xm1: f32, x0: f32, x1: f32, x2: f32| {
        let c = (x1 - xm1) * 0.5;
        let v = x0 - x1;
        let w = c + v;
        let a = w + v + (x2 - x0) * 0.5;
        let b_neg = w + a;
        let f = fraction;
        f64::from((((a * f) - b_neg) * f + c) * f + x0)
    };
    [read(1.0, 0.0, 0.0, 0.0), read(0.0, 1.0, 0.0, 0.0), read(0.0, 0.0, 1.0, 0.0), read(0.0, 0.0, 0.0, 1.0)]
}

/// `x` brought into `-pi..=pi`.
fn wrap(x: f64) -> f64 {
    let y = (x + PI).rem_euclid(TAU) - PI;
    if y == -PI { PI } else { y }
}

#[cfg(test)]
#[path = "string_loop_tests.rs"]
mod tests;
