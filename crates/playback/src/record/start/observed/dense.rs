//! The dense comparison (design section a line 6 iv, scope as corrected by the confirmation
//! judgment 1a): at a split whose own four-point split finalized clean, once the ninth following
//! observation is admitted, the medians of eight overlapping adjacent-pair centers on each side,
//! per phase, after the supported drift. A residual above `L` is a DENSE-ONLY DETECTION: an
//! interval over all eighteen observations.
use super::compare::Outcome;
use super::history::{Entry, Found, History, Interval};
use super::phase::{L_NS, Phase, Scale, Slope, median2, residual_within_times};

/// Observations per side.
pub(crate) const SIDE: usize = 9;
const PAIRS: usize = SIDE - 1;

/// One side: the quadrupled median of its doubled pair centers, its supported slope from its first
/// and last pair centers, and the sum of its first frames (its mean is the side's position).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DenseSide {
    pub med4: i128,
    pub slope: Slope,
    pub frame_sum: i128,
}

impl DenseSide {
    /// `values` (scaled, frame order) and their first frames.
    pub(crate) fn of(scale: Scale, values: &[i128; SIDE], frames: &[i128; SIDE]) -> Option<DenseSide> {
        let mut pairs = [0i128; PAIRS];
        for (i, pair) in pairs.iter_mut().enumerate() {
            *pair = values[i].checked_add(values[i + 1])?;
        }
        // Slope: (last center - first center) over their distance; both doubled, so they cancel.
        let rise = pairs[PAIRS - 1].checked_sub(pairs[0])?;
        let run = (frames[SIDE - 2] + frames[SIDE - 1]) - (frames[0] + frames[1]);
        let slope = scale.frames(run).map_or(Slope::ZERO, |den| Slope::supported(rise, den));
        Some(DenseSide { med4: median2(&pairs)?, slope, frame_sum: frames.iter().sum() })
    }
}

/// One phase's comparison of two sides: whether the residual after the common supported drift
/// exceeds `L`, and the residual in ns (logs and measured ranges only).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DenseResult {
    pub displaced: bool,
    pub residual_ns: f64,
}

/// The dense comparison of `before` and `after` in one phase.
pub(crate) fn dense(scale: Scale, before: &DenseSide, after: &DenseSide) -> DenseResult {
    let slope = Slope::common(before.slope, after.slope);
    // Distance between the sides' mean first frames: (after - before) / 9.
    let dist_num = after.frame_sum - before.frame_sum;
    let delta4 = after.med4.checked_sub(before.med4);
    let within = delta4.and_then(|d| residual_within_times(scale, 4, d, slope, dist_num, SIDE as i128, L_NS));
    let drift = slope.num as f64 * dist_num as f64 * scale.q as f64 / (slope.den as f64 * SIDE as f64);
    let residual_ns = delta4.map_or(f64::INFINITY, |d| (d as f64 / 4.0 - drift) / scale.r as f64);
    DenseResult { displaced: within != Some(true), residual_ns }
}

impl History {
    /// The dense comparison at split `s|s+1`, per phase (`φ`, `ψ`): None unless the eighteen
    /// observations `s-8` to `s+9` are all admitted evidence on one placement segment and the
    /// central four-point split finalized clean.
    pub(crate) fn dense_at(&self, s: u64) -> Option<[DenseResult; 2]> {
        let scale = self.scale();
        let first = s.checked_sub(PAIRS as u64)?;
        let mut members = [Entry::EMPTY; 2 * SIDE];
        for (i, member) in members.iter_mut().enumerate() {
            *member = *self.entry(first + i as u64).filter(|e| e.is_evidence())?;
        }
        let Outcome::Final(split) = self.split_after(s) else {
            return None;
        };
        if !split.clean {
            return None;
        }
        let side = |half: &[Entry], phase| -> Option<DenseSide> {
            let mut values = [0i128; SIDE];
            let mut frames = [0i128; SIDE];
            for ((value, frame), member) in values.iter_mut().zip(frames.iter_mut()).zip(half) {
                *value = scale.value(member, phase)?;
                *frame = i128::from(member.first_frame);
            }
            DenseSide::of(scale, &values, &frames)
        };
        let (before, after) = members.split_at(SIDE);
        let mut results = [DenseResult { displaced: true, residual_ns: f64::INFINITY }; 2];
        for (result, phase) in results.iter_mut().zip([Phase::Capture, Phase::Callback]) {
            if let (Some(b), Some(a)) = (side(before, phase), side(after, phase)) {
                *result = dense(scale, &b, &a);
            }
        }
        // Scope: both four-point groups dense, or no four-point detection over the span.
        let both_dense = split.before.count == 4 && split.after.count == 4;
        let (start, end) = (members[0].first_frame, members[2 * SIDE - 1].end());
        let scope = self.scope_at_frame(start);
        let overlapped =
            self.store.records().iter().any(|r| r.scope == scope && (r.found(Found::FourPoint) || r.found(Found::Dispatch)) && r.touches(start, end));
        // A pending or cleared dispatch candidate is a stretch of not-clean four-point splits too.
        let candidate =
            |first: u64, last: u64| self.stretch_interval(first, last, Found::Dispatch).is_some_and(|i| i.start_frame <= end && i.end_frame >= start);
        let held = self.cmp.stretch.is_some_and(|st| st.dispatch && candidate(st.first, st.last))
            || self.cmp.cleared.is_some_and(|c| candidate(c.first, c.last));
        (both_dense || !(overlapped || held)).then_some(results)
    }

    /// Run every dense comparison whose ninth following observation is admitted and whose central
    /// split has been passed by the four-point stage. Bounded: each split is visited once.
    pub(super) fn dense_comparisons(&mut self) {
        loop {
            let s = self.cmp.dense_next.max(self.oldest() + PAIRS as u64);
            if s.saturating_add(SIDE as u64) >= self.pushed || s >= self.cmp.next {
                self.cmp.dense_next = s;
                return;
            }
            self.cmp.dense_next = s + 1;
            let Some(results) = self.dense_at(s) else {
                continue;
            };
            self.cmp.dense_evaluated += 1;
            for result in &results {
                let (low, high) = self.cmp.dense_range_ns.unwrap_or((result.residual_ns, result.residual_ns));
                self.cmp.dense_range_ns = Some((low.min(result.residual_ns), high.max(result.residual_ns)));
            }
            if results.iter().any(|r| r.displaced) {
                let (Some(a), Some(b)) = (self.entry(s - PAIRS as u64).copied(), self.entry(s + SIDE as u64).copied()) else {
                    continue;
                };
                let interval =
                    Interval { start_frame: a.first_frame, end_frame: b.end(), start_host: a.host_ns, end_host: b.host_ns, found_by: Found::Dense };
                self.cmp.dense_found += 1;
                self.report(interval, true, false);
            }
        }
    }
}
