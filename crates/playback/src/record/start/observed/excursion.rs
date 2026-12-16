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
//! THE INVARIANT (the review of this delta, `codex-review-076-excursion.md`, and the coordinator's
//! direction): Exact is published only when EVERY admitted observation from the start's region to
//! the newest one on its placement segment has been POSITIVELY JUDGED CONSISTENT in the start's own
//! history scope ([`Judgment`]; the coverage check in `decide.rs`). An observation not judged yet
//! (its split's after side unknown) is checked provisionally against the placement level (design
//! line 12's trailing test, now from the first unjudged observation on) and holds the start until
//! it is judged; one that cannot be judged (no level beside it) refuses. Excursion detection only
//! chooses the REASON reported: correctness does not depend on its being complete.
//!
//! THE JUDGMENT of evidence entry `j`, made once, when the split after it finalizes or is found
//! unevaluated (its after side known or cut), from the valid observations beside it on its
//! segment (up to four before and four after, sparse sides two, exactly as a split forms its
//! groups), every value carried to `j`'s first frame at the sides' common supported drift:
//! - CONSISTENT when `j` lies within `L` of a TIGHT neighboring level: a side whose members lie
//!   within `L` of each other (a lone neighbor beside a cut is a side of one), or that demonstrably
//!   alternates with every member within `S` (then within `S` where `j` itself alternates) (the edge of a step belongs to its own side; the
//!   four-point split judges the step). A side holding another displaced observation is not tight,
//!   so two sparse excursions cannot shield each other (the review's C4).
//! - Otherwise judged against its SURROUNDING level, the median of every neighbor on both sides
//!   together (one displaced neighbor cannot move a median of up to eight far, where it moves a
//!   median of two by half; at a cut, the generation's start included, the one side there is):
//!   CONSISTENT within `L` (within `S` only where `j` ITSELF demonstrably alternates, the singleton
//!   rule's test, design line 6 vii); otherwise an EXCURSION, recorded as an uncertain interval
//!   over its own frames, in the scope of its own frames, found by [`Found::Excursion`].
//!   Each side is taken in adjacent pairs (a lone neighbor beside a cut is left out), so the
//!   neighbors of an alternating stream balance (one neighbor alone is always the other phase);
//!   the level establishes as a group's does, or where a side group beside it establishes.
//! - UNJUDGEABLE when fewer than two neighbors are left for its surrounding level, or that level
//!   does not establish.
//!
//! Only `φ` is judged: a host-only or common displacement moves `φ` too, and a displacement of the
//! callback times alone is a dispatch candidate, cleared only by its own recovery test.
//!
//! THE OUTCOME, IN ONE PLACE: [`excursion_outcome`]. Detection is common to every outcome; the
//! decision consults the excursion records only where it would otherwise publish, and that one
//! function chooses what an excursion does to the start.
use super::compare::Group;
use super::decide::{Cause, Decision, Refusal};
use super::history::{Entry, Found, History, Interval};
use super::phase::{L_NS, Phase, S_NS, Scale, Slope, alternates, median2, within_count};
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

/// What the comparisons found about one evidence entry's `φ` (module comment).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Judgment {
    /// Not judged yet: the split after it has not finalized (its after side is not known).
    Pending,
    /// Within `L` of a tight neighboring level, or of its surrounding level (`S` where it
    /// demonstrably alternates).
    Consistent,
    /// Beyond the limit from its surrounding level and from every tight neighboring level.
    Excursion,
    /// No level to judge it against.
    Unjudgeable,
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
    /// The judgment of evidence entry `j` once its after side is known or cut (module comment).
    /// Bounded: at most eight neighbors, one sort of eight, checked arithmetic (out of range:
    /// unjudgeable).
    pub(crate) fn judge(&self, j: u64) -> Judgment {
        self.judged_as(j).unwrap_or(Judgment::Unjudgeable)
    }

    fn judged_as(&self, j: u64) -> Option<Judgment> {
        let scale = self.scale();
        let entry = *self.entry(j).filter(|e| e.is_evidence())?;
        let (bk, before) = match j.checked_sub(1) {
            Some(previous) => self.before_side(previous, i128::from(entry.first_frame)),
            None => (0, [Entry::EMPTY; 4]),
        };
        let (ak, after) = match self.entry(j + 1) {
            None => return Some(Judgment::Pending),
            Some(next) if !next.is_evidence() => (0, [Entry::EMPTY; 4]),
            Some(_) => match self.after_side(j + 1) {
                Some(side) => side,
                None => return Some(Judgment::Pending),
            },
        };
        // The drift carried to `j`: the sides' common supported slope (one side's own where only
        // one forms a group).
        let group = |k: usize, members: &[Entry; 4]| if k >= 2 { Group::of(scale, &members[..k]) } else { None };
        let slope = match (group(bk, &before), group(ak, &after)) {
            (Some(b), Some(a)) => Slope::common(b.capture.slope, a.capture.slope),
            (Some(g), None) | (None, Some(g)) => g.capture.slope,
            (None, None) => Slope::ZERO,
        };
        // Every value kept `den` times over (the slope's denominator), in a scale whose units match.
        let den = slope.den;
        let carried = Scale { r: scale.r.checked_mul(den)?, q: scale.q.checked_mul(den)? };
        let at = i128::from(entry.first_frame);
        let carry = |m: &Entry| -> Option<i128> {
            let drift = slope.num.checked_mul(at - i128::from(m.first_frame))?.checked_mul(scale.q)?;
            scale.value(m, Phase::Capture)?.checked_mul(den)?.checked_add(drift)
        };
        let mut values = [0i128; 8];
        for (value, member) in values.iter_mut().zip(before[..bk].iter().chain(&after[..ak])) {
            *value = carry(member)?;
        }
        let x2 = scale.value(&entry, Phase::Capture)?.checked_mul(den)?.checked_mul(2)?;
        let (l2, s2) = (carried.ns(L_NS)?.checked_mul(2)?, carried.ns(S_NS)?.checked_mul(2)?);
        // Within `L` of the doubled level `med2`, or within `S` where `j` ITSELF demonstrably
        // alternates about it (the singleton rule's test, design line 6 vii): an adjacent
        // observation deviates the other way beyond `L` and the pair's center lies within `L`.
        let consistent_with = |med2: i128| -> bool {
            let Some(d) = x2.checked_sub(med2) else { return false };
            let partner = |p: i128| {
                p.checked_mul(2)
                    .and_then(|p2| p2.checked_sub(med2))
                    .is_some_and(|p| p.signum() == -d.signum() && p.abs() > l2 && d.checked_add(p).is_some_and(|sum| sum.abs() <= 2 * l2))
            };
            let alternates_itself = (bk >= 1 && partner(values[bk - 1])) || (ak >= 1 && partner(values[bk]));
            d.abs() <= l2 || (d.abs() <= s2 && alternates_itself)
        };
        // A TIGHT neighboring level beside it (module comment): flat, every member within `L` of
        // every other (a lone neighbor beside a cut is a side of one), or demonstrably alternating
        // with every member within `S` of its level.
        let tight = |side: &[i128]| -> bool {
            let (Some(&low), Some(&high), Some(med2)) = (side.iter().min(), side.iter().max(), median2(side)) else { return false };
            let flat = high.checked_sub(low).and_then(|spread| spread.checked_mul(2)).is_some_and(|spread2| spread2 <= l2);
            let alternating = alternates(carried, side, med2) && within_count(carried, side, med2, S_NS) == side.len();
            (flat || alternating) && consistent_with(med2)
        };
        if tight(&values[..bk]) || tight(&values[bk..bk + ak]) {
            return Some(Judgment::Consistent);
        }
        // The SURROUNDING level: every neighbor on both sides together, each side in adjacent
        // pairs (a lone neighbor beside a cut left out: an alternating stream's neighbors then
        // balance, where one neighbor alone is always the other phase).
        let mut neighbors = [0i128; 8];
        let mut n = 0;
        let kept = |k: usize| if k == 1 { 0 } else { k };
        for &v in values[bk - kept(bk)..bk].iter().chain(&values[bk..bk + kept(ak)]) {
            neighbors[n] = v;
            n += 1;
        }
        if n < 2 {
            return Some(Judgment::Unjudgeable);
        }
        let neighbors = &neighbors[..n];
        let med2 = median2(neighbors)?;
        let need = (2 * n).div_ceil(3);
        // It establishes as a group does, or a side group beside it establishes (design line 6 i:
        // an alternating side whose pairing the excluded observation shifts still gives a level).
        let side_established = |k: usize, members: &[Entry; 4]| group(k, members).is_some_and(|g| g.capture.established);
        let established = within_count(carried, neighbors, med2, L_NS) >= need
            || (alternates(carried, neighbors, med2) && within_count(carried, neighbors, med2, S_NS) >= need)
            || side_established(bk, &before)
            || side_established(ak, &after);
        if !established {
            return Some(Judgment::Unjudgeable);
        }
        Some(if consistent_with(med2) { Judgment::Consistent } else { Judgment::Excursion })
    }

    /// Judge evidence entry `j` (called once per entry, when the four-point split after it
    /// finalizes or is found unevaluated), keep the judgment in its entry, and record an
    /// excursion: the interval of its own frames, `[first frame of j, first frame of the entry
    /// after it)` (its displacement step and its return), final, in the history scope of its own
    /// frames.
    pub(super) fn judge_entry(&mut self, j: u64) {
        let judgment = if measuring_without() { Judgment::Consistent } else { self.judge(j) };
        self.set_judgment(j, judgment);
        if judgment != Judgment::Excursion {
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
