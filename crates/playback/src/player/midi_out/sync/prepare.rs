//! A local start prepared on the idle grid (ADR 0043 section 5, "From idle, choose a future crossing
//! on the existing grid with this preparation lead ... Prepare local playback so its compensated
//! Main q=0 reference is that crossing before per-port delay"; installment 2b).
//!
//! While the output worker sends idle clock on a grid anchored in the runtime's device frames, it
//! publishes the grid ([`GridHint`]). A Play from a stopped transport then carries
//! [`StartAlign`]: the grid, the session samples from the start position to its first clock crossing
//! and the grid periods that cover the preparation lead there. The callback places the start
//! ([`aligned_start`]) so that this crossing's compensated presentation instant (its device frame
//! plus Main's compensation A) falls exactly on a grid crossing (to the first output frame at or
//! after it), at least that lead after the output frame it is applied at, so the worker's Start or
//! Continue goes right after an idle tick and the first running Clock is the next grid crossing.
//! The start waits at most the lead plus one period beyond where it would have begun.
//!
//! The lead is measured from the output frame the callback applies the command at, with no output
//! delay: a port whose negative Delay exceeds what that leaves sends its start late, as before
//! (amendment 2026-12-09, item 3); preparing further ahead for it is not built here.

use super::clock::GridHint;
use super::timing::{CLOCK_TICKS, FX, MIN_LEAD_NS};
use transit_time::{SampleRate, Samples, TempoMap};

/// Where a local start is prepared on the idle grid (see the module documentation).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StartAlign {
    /// The runtime whose output frames the grid is in.
    pub runtime: u64,
    /// A grid crossing: an exact output frame, in [`FX`] units of a frame.
    pub frame_fx: i128,
    /// The grid's period, in the same units.
    pub period_fx: i128,
    /// Session samples from the start position to its first clock crossing (0 when it is on one).
    pub offset: f64,
    /// The whole grid periods covering the preparation lead at that crossing's tempo, in the same
    /// units: the worker's Start or Continue goes this far before the start's crossing.
    pub lead_fx: i128,
}

/// The preparation of a start from `from` (session samples) under the session tempo map `map` on the
/// idle grid `hint`.
#[must_use]
pub fn start_alignment(hint: &GridHint, map: &TempoMap, from: Samples) -> Option<StartAlign> {
    let rate = SampleRate::new(hint.sample_rate).ok()?;
    if hint.period_fx <= 0 || hint.device_rate == 0 {
        return None;
    }
    let crossing = |k: i64| map.tick_to_samples_f(k.saturating_mul(CLOCK_TICKS), rate);
    let mut k = (map.samples_to_ticks_f(from, rate) / CLOCK_TICKS as f64).floor() as i64;
    while crossing(k) < from as f64 {
        k = k.saturating_add(1);
    }
    while k > i64::MIN && crossing(k - 1) >= from as f64 {
        k -= 1;
    }
    let offset = (crossing(k) - from as f64).max(0.0);
    // The preparation lead at the crossing's tempo, `max(one tick period, 5 ms)`, then the whole
    // grid periods covering it (to a nanosecond).
    let bpm = map.tempo_at_tick(k.saturating_mul(CLOCK_TICKS));
    let lead = (60e9 / (24.0 * bpm)).ceil().max(MIN_LEAD_NS as f64);
    let grid_ns = hint.period_fx as f64 / FX as f64 * 1e9 / f64::from(hint.device_rate);
    if !(lead.is_finite() && grid_ns.is_finite() && grid_ns > 0.0) {
        return None;
    }
    let m = (((lead - 1.0) / grid_ns).ceil() as i128).max(1);
    Some(StartAlign { runtime: hint.runtime, frame_fx: hint.frame_fx, period_fx: hint.period_fx, offset, lead_fx: m * hint.period_fx })
}

/// The output frame a start prepared on the grid presents its position at, when that is later than
/// `natural` (where it would be presented if started now). `next_output`: the next output frame the
/// callback consumes (the lead counts from it); `compensation`: Main's A in session samples;
/// `frames_per_sample`: output frames per session sample at the transport's speed. `None`: start now
/// (the grid is not ahead, or the wait would exceed a second).
#[must_use]
pub fn aligned_start(align: &StartAlign, natural: u64, next_output: u64, compensation: u64, frames_per_sample: f64, device_rate: u32) -> Option<u64> {
    if align.period_fx <= 0 || !(frames_per_sample.is_finite() && frames_per_sample > 0.0) {
        return None;
    }
    // From the start's output frame to its crossing's compensated instant, FX units of a frame.
    let shift = ((align.offset + compensation as f64) * frames_per_sample * FX as f64).round() as i128;
    let lower = (i128::from(natural) * FX + shift).max(i128::from(next_output) * FX + align.lead_fx);
    let n = (lower - align.frame_fx).div_euclid(align.period_fx) + i128::from((lower - align.frame_fx).rem_euclid(align.period_fx) != 0);
    let crossing = align.frame_fx + n * align.period_fx;
    let at = (crossing - shift).div_euclid(FX) + i128::from((crossing - shift).rem_euclid(FX) != 0);
    let at = u64::try_from(at).ok()?;
    (at > natural && at - natural <= u64::from(device_rate)).then_some(at)
}

#[cfg(test)]
#[path = "prepare_tests.rs"]
mod tests;
