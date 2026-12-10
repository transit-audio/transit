//! The band split (ADR 0053 decision 2): a Linkwitz-Riley 4th-order three-way split with the low band
//! allpass-compensated, on trapezoidal state-variable sections.
//!
//! With `LP4(f)` and `HP4(f)` the 4th-order Linkwitz-Riley low and high pass (each two 2nd-order
//! Butterworth sections at `f`) and `AP(f) = LP4(f) + HP4(f)` (a 2nd-order allpass with Q = 1/√2):
//! Low = `LP4(f1)·AP(f2)`, Mid = `HP4(f1)·LP4(f2)`, High = `HP4(f1)·HP4(f2)`, and their sum is
//! `AP(f1)·AP(f2)`: unit magnitude at every frequency, for any `f1` and `f2`.
//!
//! One section is the analog prototype `1 / (s² + k·s + 1)` at `s = j·tan(ω/2) / g`,
//! `g = tan(π·f/fs)`, `k = √2`, realized as the trapezoidal-integrator SVF of
//! `transit-instrument-core`'s `svf.rs` with every output from one state: low pass `v2`, high pass
//! `v0 - k·v1 - v2`, allpass `v0 - 2k·v1`. Seven section ticks per channel and sample.

use crate::math;

/// `k = 1/Q` of every section: Butterworth, Q = 1/√2.
pub(crate) const K: f32 = core::f32::consts::SQRT_2;

/// Integrator states at or below this magnitude, and non-finite ones, are flushed to zero
/// (`util::flush` in `transit-dsp` and `transit-instrument-core`).
pub(crate) const FLUSH: f32 = 1.0e-25;

/// Flushes denormals and non-finite values in feedback paths to zero.
#[inline]
pub(crate) fn flush(x: f32) -> f32 {
    if x.is_finite() && x.abs() > FLUSH { x } else { 0.0 }
}

/// One section's coefficients for the prewarped integrator gain `g` (shared by every channel).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Coefs {
    pub(crate) a1: f32,
    pub(crate) a2: f32,
    pub(crate) a3: f32,
}

impl Coefs {
    /// The coefficients of a Butterworth section at `f` hertz and sample rate `sr`. The caller keeps
    /// `f` below Nyquist (the used crossovers are at most 0.49·sr, ADR 0053 decision 2.4).
    pub(crate) fn at(f: f32, sr: f32) -> Coefs {
        let g = math::tan(math::PI * f / sr);
        let a1 = 1.0 / (1.0 + g * (g + K));
        let a2 = g * a1;
        Coefs { a1, a2, a3: g * a2 }
    }
}

impl Default for Coefs {
    fn default() -> Self {
        Coefs::at(1000.0, 48_000.0)
    }
}

/// One channel's integrator memories of one section.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Section {
    pub(crate) ic1: f32,
    pub(crate) ic2: f32,
}

impl Section {
    /// One sample through the section: `(v1, v2)`, the normalized band and the low-pass outputs.
    #[inline]
    fn tick(&mut self, c: &Coefs, v0: f32) -> (f32, f32) {
        let v3 = v0 - self.ic2;
        let v1 = c.a1 * self.ic1 + c.a2 * v3;
        let v2 = self.ic2 + c.a2 * self.ic1 + c.a3 * v3;
        self.ic1 = flush(2.0 * v1 - self.ic1);
        self.ic2 = flush(2.0 * v2 - self.ic2);
        (v1, v2)
    }

    #[inline]
    fn low(&mut self, c: &Coefs, v0: f32) -> f32 {
        self.tick(c, v0).1
    }

    #[inline]
    fn high(&mut self, c: &Coefs, v0: f32) -> f32 {
        let (v1, v2) = self.tick(c, v0);
        v0 - K * v1 - v2
    }

    #[inline]
    fn allpass(&mut self, c: &Coefs, v0: f32) -> f32 {
        let (v1, _) = self.tick(c, v0);
        v0 - 2.0 * K * v1
    }

    /// Both outputs of a Butterworth section from one state: `(low pass, high pass)`.
    #[inline]
    fn both(&mut self, c: &Coefs, v0: f32) -> (f32, f32) {
        let (v1, v2) = self.tick(c, v0);
        (v2, v0 - K * v1 - v2)
    }
}

/// The split's sections per channel.
pub(crate) const SECTIONS: usize = 7;

/// One channel of the three-way split.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Split {
    pub(crate) s: [Section; SECTIONS],
}

impl Split {
    /// One sample: `[low, mid, high]`. `c1` and `c2` are the coefficients at the two crossovers.
    #[inline]
    pub(crate) fn tick(&mut self, c1: &Coefs, c2: &Coefs, x: f32) -> [f32; 3] {
        let (_, bands) = self.run(c1, c2, x);
        bands
    }

    /// One sample: `LP4(f1)` (the low band before its allpass) and `[low, mid, high]`. The sections,
    /// in order: at `f1` the shared first section, the second low pass and the second high pass; the
    /// same three at `f2` on the high branch; the allpass at `f2` on the low branch.
    #[inline]
    fn run(&mut self, c1: &Coefs, c2: &Coefs, x: f32) -> (f32, [f32; 3]) {
        let [a1, b1, c1s, a2, b2, c2s, d2] = &mut self.s;
        let (lp, hp) = a1.both(c1, x);
        let low4 = b1.low(c1, lp);
        let high4 = c1s.high(c1, hp);
        let (lp2, hp2) = a2.both(c2, high4);
        let mid = b2.low(c2, lp2);
        let high = c2s.high(c2, hp2);
        let low = d2.allpass(c2, low4);
        (low4, [low, mid, high])
    }

    /// Test seam: [`Split::tick`] without the low band's allpass compensation (the low band is
    /// `LP4(f1)` alone), for the flat-sum test's negative control.
    #[cfg(test)]
    pub(crate) fn tick_uncompensated(&mut self, c1: &Coefs, c2: &Coefs, x: f32) -> [f32; 3] {
        let (low4, [_, mid, high]) = self.run(c1, c2, x);
        [low4, mid, high]
    }
}
