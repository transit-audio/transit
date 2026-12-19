//! The transition between the dry path and the processed path (#816; ADR 0053 amendment 2026-12-13,
//! M1): a complementary raised cosine on the processor's sample clock.
//!
//! With `K` = [`transition_samples`] (3 ms, half samples rounded up) and
//! `F(k) = (1 - cos(π·k/K))/2` for `0 ≤ k ≤ K` (0 before, 1 after), the processed path's weight `w`
//! is the processed-path request filtered by the `K` nonnegative steps `F(j) - F(j-1)`: every change
//! of request adds its own step response, `+F` for an entry and `-F` for a return, starting with
//! `F(1)` on the sample of the change and reaching its endpoint on the `K`th. The output is
//! `(1 - w)·dry + w·processed`, the endpoints taken directly. A running transition is never reversed
//! by stepping its table index back (that leaves a slope break); a reversal is one more step
//! response. A return interrupted by a new request for processing keeps the request asserted for `K`
//! samples from the interruption, so repeated reversals cannot hold the output at partial
//! cancellation; afterwards the request follows the controls again.
//!
//! Real time: the table is computed in [`Transition::prepare`] (the only allocation and the only
//! `cos`); [`Transition::next`] and [`Transition::settle`] neither allocate nor call a transcendental
//! function. Completed steps fold into an exact endpoint (0 or 1), so nothing drifts.

use alloc::vec::Vec;

use crate::math;

/// The transition's length in milliseconds.
pub const TRANSITION_MS: f32 = 3.0;

/// The step responses in flight at most: an entry, a return interrupting it and an entry
/// interrupting that return (which starts the hold) fit, and nothing changes during the hold.
const EVENTS: usize = 4;

/// The transition's length in samples at `sample_rate` (sanitized as the processor does):
/// `round(0.003·fs)` with half samples rounded up, at least 1.
#[must_use]
pub fn transition_samples(sample_rate: f32) -> usize {
    let n = f64::from(crate::sane_rate(sample_rate)) * f64::from(TRANSITION_MS) * 0.001;
    // Half samples round up; `n` is positive and small, so the cast is exact.
    ((n + 0.5) as usize).max(1)
}

/// One change of the processed-path request: the sample it happened on and its direction.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Step {
    pub(crate) start: u64,
    pub(crate) entry: bool,
}

/// The transition's state (every mutable item is in the processor's state record).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Transition {
    /// `F(0..=K)`, exact 0 and 1 at the ends (sized in `prepare`).
    pub(crate) table: Vec<f32>,
    /// The endpoint the completed steps add up to: processed (`true`) or dry.
    pub(crate) base: bool,
    /// The steps in flight, oldest first; `len` of them are live.
    pub(crate) steps: [Step; EVENTS],
    pub(crate) len: usize,
    /// The request as last seen (the controls' or the hold's).
    pub(crate) request: bool,
    /// The request is held for processing until this sample of the clock.
    pub(crate) hold_until: u64,
    /// The last weight given.
    pub(crate) weight: f32,
}

impl Transition {
    /// Builds the table for `sample_rate`. Allocates.
    pub(crate) fn prepare(&mut self, sample_rate: f32) {
        self.build(transition_samples(sample_rate));
    }

    /// The table for a transition of `k` samples (test seam: `k = 1` is an abrupt switch).
    pub(crate) fn build(&mut self, k: usize) {
        let k = k.max(1);
        self.table = (0..=k)
            .map(|i| {
                if i == 0 {
                    0.0
                } else if i == k {
                    1.0
                } else {
                    ((1.0 - math::cos_f64(core::f64::consts::PI * i as f64 / k as f64)) * 0.5) as f32
                }
            })
            .collect();
    }

    /// Selects an endpoint at once, nothing in flight and no hold (`reset`, `prepare`, initial
    /// snapping).
    pub(crate) fn settle(&mut self, processed: bool) {
        self.base = processed;
        self.steps = [Step::default(); EVENTS];
        self.len = 0;
        self.request = processed;
        self.hold_until = 0;
        self.weight = if processed { 1.0 } else { 0.0 };
    }

    /// The last weight of the processed path (the processor's test seam reads it).
    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn weight(&self) -> f32 {
        self.weight
    }

    /// `K`, the length in samples (0 before `prepare`).
    pub(crate) fn samples(&self) -> u64 {
        self.table.len().saturating_sub(1) as u64
    }

    /// One sample: `wants` is the controls' request for the processed path, `now` the sample's
    /// position on the processor's clock (one past the previous sample's). Returns `w`, the processed
    /// path's weight, exactly 0 or 1 at the endpoints.
    #[inline]
    pub(crate) fn next(&mut self, wants: bool, now: u64) -> f32 {
        let k = self.samples();
        let want = wants || now < self.hold_until;
        if want != self.request {
            if want && self.steps[..self.len].iter().any(|s| !s.entry) {
                // A return interrupted by a request for processing: hold the request for K samples.
                self.hold_until = now.saturating_add(k);
            }
            if self.len == EVENTS {
                // Not reachable under the hold (see `EVENTS`); fold the oldest so the work stays bounded.
                self.base = self.steps[0].entry;
                self.steps.copy_within(1.., 0);
                self.len -= 1;
            }
            self.steps[self.len] = Step { start: now, entry: want };
            self.len += 1;
            self.request = want;
        }
        // Completed steps (the oldest first) fold into the endpoint.
        while self.len > 0 && now.wrapping_sub(self.steps[0].start).saturating_add(1) >= k {
            self.base = self.steps[0].entry;
            self.steps.copy_within(1.., 0);
            self.len -= 1;
        }
        let mut w = if self.base { 1.0f32 } else { 0.0 };
        for s in &self.steps[..self.len] {
            let age = now.wrapping_sub(s.start).saturating_add(1) as usize;
            let f = self.table.get(age).copied().unwrap_or(1.0);
            if s.entry {
                w += f;
            } else {
                w -= f;
            }
        }
        self.weight = if self.len == 0 { w } else { w.clamp(0.0, 1.0) };
        self.weight
    }
}
