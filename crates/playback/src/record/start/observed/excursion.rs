//! Excursions (the sweep ruling, `codex-judge-076-sweep.md` section 1; design O3 over line 7).
//!
//! DETECTION. The four-point and dense comparisons establish LEVELS robustly: a median of four (or
//! two, or eight pair centers) outvotes one or two displaced observations, and agreement passes
//! with two thirds of the used set. That robustness is right for the level and is unchanged here.
//! What it must not do is HIDE the displaced observations: an observation whose paired capture
//! time departs from the established level by more than `L` is an undeclared displacement step and
//! return above 2 ms, which O3 forbids placing Exact across "whatever frame it gives" (a buffered
//! capture followed by an undeclared loss produces the same observations with another truth: the
//! indistinguishable pair). So every such observation records an uncertain interval in the
//! transition store, found by [`Found::Excursion`]; the decision then sees it in the region or
//! before it, and cannot reach `Settling::NotNeeded` across it.
//!
//! WHERE THE LINE IS. Evidence entry `j` is an EXCURSION when the group of up to four valid
//! observations before it (ending at `j - 1`) and the group of up to four after it (beginning at
//! `j + 1`), each formed exactly as a four-point split forms its groups (sparse sides take two),
//! BOTH establish a level in `φ`, and `j`'s `φ` departs from EACH of them, carried at that group's
//! own supported drift to `j`'s first frame, by more than `L` (by more than `S` where `j` itself
//! demonstrably alternates, as the singleton rule tests it: an adjacent observation deviates the
//! other way by more than `L` and the pair's center is within `L`; the design's healthy centered
//! alternation keeps its allowance, a lone outlier does not borrow it). An
//! observation that departs from one neighboring level only is the edge of a step, which the
//! four-point split judges; a group that does not establish makes its split not clean, an interval
//! already. An observation ALONE beside a cut (no valid observation at all between it and a
//! boundary, the generation's start or the ring's) is judged against the one level beside it: nothing on
//! the other side can support a new level, so a departure beyond `L` there is an unsupported step
//! or return (the sweep's host displacements whose late stamp fails the next admissions). The design's tolerance for isolated outliers (line 7, agreement) now holds only for an
//! observation within `L` (or `S`) of a neighboring established level: an outlier beyond both is
//! an undeclared step and return above 2 ms, and there O3 governs. Only `φ` is judged: a host-only
//! or common displacement moves `φ` too, and a displacement of the callback times alone is a
//! dispatch candidate, cleared only by its own recovery test (unchanged).
//!
//! THE OUTCOME, IN ONE PLACE: [`excursion_outcome`]. Detection is common to every outcome; the
//! decision consults the excursion records only where it would otherwise publish, and that one
//! function chooses what an excursion does to the start.
use super::compare::Group;
use super::decide::{Cause, Decision, Refusal};
use super::history::{Entry, Found, History, Interval};
use super::phase::{L_NS, Phase, S_NS};
use super::settle::Settling;
use super::store::Record;

#[cfg(test)]
thread_local! {
    /// Test builds: excursion detection off on this thread (the usability-cost measurement only).
    static WITHOUT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test builds: run `f` on this thread with excursion detection off, as the decision was before it
/// (`4d0b7fe8`), to measure which starts it now refuses. The clock worker's pump and the rig's
/// shadow both run on the test's thread.
#[cfg(test)]
pub(crate) fn measured_without_excursions<T>(f: impl FnOnce() -> T) -> T {
    WITHOUT.with(|w| w.set(true));
    let result = f();
    WITHOUT.with(|w| w.set(false));
    result
}

/// Whether excursion detection is off on this thread (never, outside test builds).
fn measuring_without() -> bool {
    #[cfg(test)]
    return WITHOUT.with(std::cell::Cell::get);
    #[cfg(not(test))]
    false
}

/// Where a detected excursion lies against a start that is otherwise ready to place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Excursion {
    /// It touches the start's region (its frames intersect or abut it).
    Touching,
    /// It lies before the region and the start's settling second is not met after it.
    Unsettled,
}

/// THE ONE PLACE an excursion's outcome is chosen. The accepted contract (O3: no Exact across an
/// undeclared displacement step or return above 2 ms; the maintainer's option B: a refused start
/// keeps its audio as an unplaced take) refuses: `Unstable` where it touches the region, `Changed`
/// where it lies before it unsettled (design line 8's dispositions). An open product question with
/// the maintainer asks whether such a start should instead be placed APPROXIMATE, marked, with the
/// excursion as its stated uncertainty; NOT DECIDED and NOT BUILT. Were it decided, this function is
/// its only branch (`frame` is the estimate the start would otherwise be placed at).
pub(crate) fn excursion_outcome(at: Excursion, _frame: u64) -> Decision {
    match at {
        Excursion::Touching => Decision::Refused(Refusal::Unstable(Cause::Excursion)),
        Excursion::Unsettled => Decision::Refused(Refusal::Changed),
    }
}

impl Record {
    /// Whether every member of the record was found by excursion detection alone (such a record
    /// is consulted only by [`History::excursion_at`]).
    pub(crate) fn excursion_only(&self) -> bool {
        self.found(Found::Excursion)
            && !(self.found(Found::FourPoint)
                || self.found(Found::Dense)
                || self.found(Found::Veto)
                || self.found(Found::Admission)
                || self.found(Found::Dispatch))
    }
}

impl History {
    /// Whether evidence entry `j` departs in `φ` beyond the limit from both neighboring established
    /// levels, or, where a cut leaves fewer than two valid observations on one side, from the one
    /// level beside it (module comment). False while its after side is not known yet, or where a
    /// group it is judged against does not establish.
    pub(crate) fn excursion(&self, j: u64) -> bool {
        let scale = self.scale();
        let Some(entry) = self.entry(j).filter(|e| e.is_evidence()).copied() else { return false };
        let (before_k, before) = match j.checked_sub(1) {
            Some(previous) => self.before_side(previous, i128::from(entry.first_frame)),
            None => (0, [Entry::EMPTY; 4]),
        };
        // The after side: its group once known; a boundary right after `j` cuts it (no group).
        let (after_k, after) = match self.entry(j + 1) {
            None => return false,
            Some(next) if !next.is_evidence() => (0, [Entry::EMPTY; 4]),
            Some(_) => match self.after_side(j + 1) {
                Some(side) => side,
                None => return false,
            },
        };
        let group = |k: usize, members: &[Entry; 4]| if k >= 2 { Group::of(scale, &members[..k]) } else { None };
        // Alone on a side: no valid observation at all between `j` and the cut there.
        let alone_before = j.checked_sub(1).and_then(|p| self.entry(p)).is_none_or(|e| !e.is_evidence());
        let alone_after = after_k == 0;
        match (group(before_k, &before), group(after_k, &after)) {
            (Some(before), Some(after)) => self.departs(j, &entry, &before) && self.departs(j, &entry, &after),
            // Alone beside a cut (a boundary, the generation's or the ring's start): the one level
            // beside it is all there is and nothing on the other side can support a new level, so
            // a departure from it is a step or return no comparison can see (the singleton rule's
            // `φ` test, design line 6 vii, applied to every observation, not only the containing
            // one).
            (Some(level), None) if alone_after => self.departs(j, &entry, &level),
            (None, Some(level)) if alone_before => self.departs(j, &entry, &level),
            _ => false,
        }
    }

    /// Whether `entry` (evidence entry `j`) departs from `group`'s established `φ` level, carried at
    /// the group's own supported drift from its mean first frame to the entry's, by more than `L`.
    /// Up to `S` is allowed only where `j` itself demonstrably alternates (the singleton rule's test,
    /// design line 6 vii): an adjacent observation deviates from the same level in the opposite
    /// direction by more than `L`, and the pair's center lies within `L` of it. (The group's own
    /// "alternates" flag is not enough here: one observation beyond `L` beside one a nanosecond the
    /// other way satisfies it.) A group that does not establish gives no level: false.
    fn departs(&self, j: u64, entry: &Entry, group: &Group) -> bool {
        let scale = self.scale();
        let level = group.level(Phase::Capture);
        if !level.established {
            return false;
        }
        let at2 = group.frame_sum * 2 / group.count;
        // Twice the entry's deviation from the level carried to its first frame.
        let deviation2 = |e: &Entry| -> Option<i128> {
            let frame = i128::from(e.first_frame);
            let delta2 = scale.value(e, Phase::Capture)?.checked_mul(2)?.checked_sub(level.med2)?;
            let drift2 = level.slope.num.checked_mul(2 * frame - at2)?.checked_mul(scale.q)?.checked_div(level.slope.den)?;
            delta2.checked_sub(drift2)
        };
        let (Some(d), Some(l2), Some(s2)) = (deviation2(entry), scale.ns(2 * L_NS), scale.ns(2 * S_NS)) else {
            // Out of range: no level to depart from (the comparisons refuse such a stream).
            return false;
        };
        if d.abs() <= l2 {
            return false;
        }
        if d.abs() > s2 {
            return true;
        }
        let alternates = |neighbor: Option<u64>| {
            let partner = neighbor.and_then(|n| self.entry(n)).filter(|e| e.is_evidence()).and_then(deviation2);
            partner.is_some_and(|p| p.signum() == -d.signum() && p.abs() > l2 && (d + p).abs() <= 2 * l2)
        };
        !(alternates(j.checked_sub(1)) || alternates(Some(j + 1)))
    }

    /// Record the excursion at `j`, if it is one: the interval of its own frames, `[first frame of
    /// j, first frame of the entry after it)` (its displacement step and its return), final, in
    /// the history scope of its own frames.
    /// Called once per entry, when the four-point split after it finalizes or is found
    /// unevaluated (its after group known, or cut).
    pub(super) fn excursions(&mut self, j: u64) {
        if measuring_without() || !self.excursion(j) {
            return;
        }
        let (Some(e), Some(next)) = (self.entry(j).copied(), self.entry(j + 1).copied()) else { return };
        let interval = Interval {
            start_frame: e.first_frame,
            end_frame: next.first_frame.max(e.end()),
            start_host: e.host_ns,
            end_host: next.host_ns.max(e.host_ns),
            found_by: Found::Excursion,
        };
        self.cmp.excursions += 1;
        self.cmp.last_excursion = Some(interval);
        let (scope, newest, rate) = (self.scope_at_frame(interval.start_frame), self.next_frame.unwrap_or(0), self.rate);
        self.store.union(interval, scope, true, false, newest, rate);
    }

    /// Where an excursion record of `scope` lies against a start whose region spans `[start, end]`
    /// and whose settling second counts back from `f_hat`: touching it, before it unsettled, or
    /// (None) neither; with the settled span's first frame where one lay before it, settled.
    pub(super) fn excursion_at(&self, scope: u64, start: u64, end: u64, f_hat: u64) -> (Option<Excursion>, Option<u64>) {
        let records = self.store.records().iter().filter(|r| r.scope == scope && r.excursion_only());
        if records.clone().any(|r| r.touches_region(start, end)) {
            return (Some(Excursion::Touching), None);
        }
        match self.settling_of(f_hat, start, scope, Record::excursion_only) {
            Settling::NotNeeded => (None, None),
            Settling::Settled { since } => (None, Some(since)),
            // The generic settling of the same second has already waited for a dispatch candidate
            // and refused an evicted one; what remains is a second not met after an excursion.
            Settling::Short { .. } | Settling::Dispatch | Settling::Evicted => (Some(Excursion::Unsettled), None),
        }
    }

    /// Test builds: entry `j`'s `φ` departure in ns from its before and after neighboring levels
    /// (both groups complete and established), as [`History::excursion`] measures it, without the
    /// alternation allowance. None where either group is missing or does not establish.
    #[cfg(test)]
    pub(crate) fn departures_ns(&self, j: u64) -> Option<(f64, f64)> {
        let scale = self.scale();
        let entry = *self.entry(j).filter(|e| e.is_evidence())?;
        let (before_k, before) = self.before_side(j.checked_sub(1)?, i128::from(entry.first_frame));
        let (after_k, after) = self.after_side(j + 1)?;
        let groups = (before_k >= 2)
            .then(|| Group::of(scale, &before[..before_k]))
            .flatten()
            .zip((after_k >= 2).then(|| Group::of(scale, &after[..after_k])).flatten())?;
        let deviation = |group: &Group| -> Option<f64> {
            let level = group.level(Phase::Capture);
            if !level.established {
                return None;
            }
            let at2 = group.frame_sum * 2 / group.count;
            let frame = i128::from(entry.first_frame);
            let delta2 = scale.value(&entry, Phase::Capture)? * 2 - level.med2;
            let drift2 = level.slope.num * (2 * frame - at2) * scale.q / level.slope.den;
            Some((delta2 - drift2) as f64 / 2.0 / scale.r as f64)
        };
        Some((deviation(&groups.0)?, deviation(&groups.1)?))
    }

    /// The excursions found so far and the newest (a diagnostic).
    #[cfg(test)]
    pub(crate) fn excursions_found(&self) -> (u64, Option<Interval>) {
        (self.cmp.excursions, self.cmp.last_excursion)
    }
}
