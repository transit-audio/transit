//! Smoothing and ramps on the processor's own sample clock (ADR 0053 decisions 2.5, 3.5, 4 and 5).

use crate::math;

/// The one-pole coefficient of a time constant of `ms` milliseconds at `sr`: `e^(-1/n)` with
/// `n = ms·sr/1000` samples (`transit-dsp`'s `time_coef`). Below a thousandth of a sample the
/// smoother jumps (coefficient 0).
#[inline]
pub(crate) fn time_coef(ms: f32, sr: f32) -> f32 {
    let n = ms * 0.001 * sr;
    let n = if n.is_finite() { n.max(0.0) } else { 0.0 };
    if n < 1.0e-3 { 0.0 } else { math::exp(-1.0 / n) }
}

/// A one-pole smoother in its own value with `transit-dsp`'s `Smoother` snap (ADR 0053 decision 1):
/// it lands on the target once within `1e-6·(1 + |target|)` of it, or once a step no longer moves it
/// (an f32 stall at a long time constant).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Smoother {
    pub(crate) cur: f32,
    pub(crate) target: f32,
    pub(crate) coef: f32,
}

impl Smoother {
    pub(crate) const fn new(v: f32) -> Self {
        Self { cur: v, target: v, coef: 0.0 }
    }

    /// Sets the target; a non-finite value is ignored.
    #[inline]
    pub(crate) fn set(&mut self, v: f32) {
        if v.is_finite() {
            self.target = v;
        }
    }

    pub(crate) fn snap(&mut self) {
        self.cur = self.target;
    }

    /// One sample's step; returns the new value.
    #[inline]
    pub(crate) fn next(&mut self) -> f32 {
        if self.cur != self.target {
            let previous = self.cur;
            self.cur = self.target + (self.cur - self.target) * self.coef;
            if ((self.cur - self.target).abs() <= 1.0e-6 * (1.0 + self.target.abs())) | (self.cur == previous) {
                self.cur = self.target;
            }
        }
        self.cur
    }
}

/// A linear ramp between 0 and 1 (the band solo mute and the On ramp, decision 4): it moves by
/// `step` per sample toward its target and lands on it exactly.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Ramp {
    pub(crate) cur: f32,
    pub(crate) target: f32,
}

impl Ramp {
    pub(crate) fn snap(&mut self) {
        self.cur = self.target;
    }

    /// One sample's step of at most `step` (a non-positive or non-finite step jumps).
    #[inline]
    pub(crate) fn next(&mut self, step: f32) -> f32 {
        if self.cur != self.target {
            if !(step.is_finite() && step > 0.0) {
                self.cur = self.target;
            } else if self.cur < self.target {
                self.cur = (self.cur + step).min(self.target);
            } else {
                self.cur = (self.cur - step).max(self.target);
            }
        }
        self.cur
    }
}

/// The per-sample step of a linear ramp of `ms` milliseconds at `sr` from 0 to 1 (infinity for a ramp
/// shorter than a thousandth of a sample, which then jumps).
pub(crate) fn ramp_step(ms: f32, sr: f32) -> f32 {
    let n = ms * 0.001 * sr;
    if n.is_finite() && n >= 1.0e-3 { 1.0 / n } else { f32::INFINITY }
}
