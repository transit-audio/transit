//! A start's placement from the observed decision and, on an eligible duplex device, the input
//! ordinal its latch carried (design sections b and f, the mapping's arms): pure over the history,
//! no allocation, bounded work. The caller holds one [`Start`] per pending start, steps it after
//! every drain and commits the first result that is not [`Placement::Pending`].
//!
//! The ordinal is used only when the latch carried one (eligibility is fixed where the recorder is
//! built: a paired input whose capture does not precede its render publishes none) and THE HISTORY
//! CHECK passes. It is never used before the observed decision has had its chance. PRECEDENCE
//! (the maintainer's ruling of 2026-12-16): observed Exact; else observed Estimated (its basis
//! holds); else the eligible ordinal as the FALLBACK (estimated, never exact); else Unplaced. The
//! ordinal gives callback-relative alignment with no physical latency correction, so block-scale
//! error is possible on healthy hardware; a supported observed level is the better estimate.
//!
//! The ordinal's admission is NOT timestamp admission (the ordinal ruling: requiring timestamp
//! validity for it is a category error). It rests on the backend's guaranteed same-cycle capture
//! before render (eligibility), on this generation's history (one per generation; its rate checked
//! per entry), on genuine delivered frames covering the lead-adjusted ordinal, and on uninterrupted
//! correspondence from the originating callback's block through that frame: every entry between
//! them carries a well-formed ordinal and rate, none is a hole, a declared break or a failed
//! admission, and they are contiguous. Valid or `Invalid` stamps both qualify; S-D's timing veto
//! still governs every TIMED placement (the observed decision).
//!
//! The result is APPROXIMATE: callback-relative, with no reported-latency correction and no claim of
//! sample-exact physical alignment. A documented measurement limitation, fundamentally unobservable
//! here: a constant buffer length cannot reveal a silently skipped or duplicated driver block;
//! without independent evidence (position counters, busy skips, reset notifications, which the
//! backends declare as breaks where they observe them) physical continuity is unverifiable.
use super::decide::{Decision, Refusal, frame_of};
use super::history::History;

/// What an estimated placement rests on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Basis {
    /// The observed decision's timing basis (the observed level, labeled estimated).
    Observed,
    /// The eligible duplex input ordinal, after the history check.
    DuplexOrdinal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Placement {
    Exact(u64),
    Estimated { frame: u64, basis: Basis },
    Pending,
    Refused(Refusal),
}

/// The duplex input ordinal a latch carried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ordinal {
    /// The lead-adjusted input frame the start is placed at.
    pub frame: u64,
    /// The first frame of the originating callback's block: the input block whose published
    /// position the render read in the same device cycle (at most `frame`).
    pub origin: u64,
}

/// The history check of an ordinal (design section b, as the ordinal ruling corrects it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OrdinalCheck {
    /// Delivered frames of this generation hold the ordinal, in uninterrupted correspondence from
    /// the originating callback's block.
    Admitted,
    /// The ordinal lies beyond every frame the history has seen: wait for its block.
    Ahead,
    /// A hole, a declared break, a failed admission or a malformed ordinal or rate lies between the
    /// originating block and the ordinal (both included), or either was evicted.
    Fails,
}

impl History {
    /// THE HISTORY CHECK of a duplex ordinal: bounded by the ring (one binary search per end, then
    /// the entries from the originating block to the ordinal's, normally one or two).
    pub(crate) fn ordinal_check(&self, ordinal: Ordinal) -> OrdinalCheck {
        let o = ordinal.frame;
        if self.next_frame().is_none_or(|next| o >= next) {
            return OrdinalCheck::Ahead;
        }
        let (Some(first), Some(last)) = (self.containing(ordinal.origin.min(o)), self.containing(o)) else {
            return OrdinalCheck::Fails;
        };
        let mut end: Option<u64> = None;
        for seq in first..=last {
            let Some(entry) = self.entry(seq) else { return OrdinalCheck::Fails };
            if !entry.carries_ordinal() || end.is_some_and(|end| entry.first_frame != end) {
                return OrdinalCheck::Fails;
            }
            end = Some(entry.end());
        }
        if end.is_some_and(|end| o < end) { OrdinalCheck::Admitted } else { OrdinalCheck::Fails }
    }
}

/// One pending start: its output host time `t_ns` (zero: the output had no map at the latch), the
/// ordinal its latch carried, the deadline (set by the first step that sees it Started) and the
/// observed decision once it committed (a committed decision is immutable).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Start {
    t_ns: u64,
    ordinal: Option<Ordinal>,
    deadline_ns: u64,
    observed: Option<Decision>,
}

impl Start {
    /// The start seen Started at host time `now` (none: the deadline has passed already).
    pub(crate) fn new(t_ns: u64, ordinal: Option<Ordinal>, now: Option<u64>) -> Self {
        Self { t_ns, ordinal, deadline_ns: now.map_or(0, |now| now.saturating_add(super::WAIT_NS)), observed: None }
    }
    #[cfg(test)]
    pub(crate) fn deadline_ns(&self) -> u64 {
        self.deadline_ns
    }
    /// Test builds: the start's output host time `T` and the ordinal its latch carried.
    #[cfg(test)]
    pub(crate) fn latch_for_test(&self) -> (u64, Option<Ordinal>) {
        (self.t_ns, self.ordinal)
    }
    /// The observed decision, once it committed.
    pub(crate) fn observed(&self) -> Option<Decision> {
        self.observed
    }

    /// The press of a punch in on the fly, at host time `p_ns`, on the latch's own line (the
    /// coordinator's ruling of 2026-12-17, option A: one timing source per take): the observed level
    /// the latch was placed from, by the latch's own expression ([`frame_of`]:
    /// `round_half_away((P - λ)·R)`, as `F` is of `T`), at the nominal rate R (the decision measures
    /// no rate of its own). None before an observed Exact or Estimated decision, and for a press
    /// before the input's first frame. Exact speaks for the latch only: no evidence around the press
    /// is checked.
    pub(crate) fn press_frame(&self, history: &History, p_ns: u64) -> Option<u64> {
        match self.observed? {
            Decision::Exact { level2, .. } | Decision::Estimated { level2, .. } => frame_of(history.scale(), p_ns, level2),
            Decision::Pending(_) | Decision::Refused(_) => None,
        }
    }

    /// Decide after a drain at host time `now` (none: no host time, so the deadline has passed).
    pub(crate) fn step(&mut self, history: &History, now: Option<u64>) -> Placement {
        let passed = now.is_none_or(|now| now >= self.deadline_ns);
        // A zero T never reaches the observed decision: only the ordinal can place it.
        if self.t_ns == 0 {
            return self.with_ordinal(history, passed, Placement::Refused(Refusal::NoTiming));
        }
        let decision = match self.observed {
            Some(decision) => decision,
            None => history.decide(self.t_ns, now, self.deadline_ns),
        };
        if !matches!(decision, Decision::Pending(_)) {
            self.observed = Some(decision);
        }
        match decision {
            Decision::Exact { frame, .. } => Placement::Exact(frame),
            Decision::Pending(_) if !passed => Placement::Pending,
            // Still pending at the deadline: no usable timing.
            Decision::Pending(_) => self.with_ordinal(history, passed, Placement::Refused(Refusal::NoTiming)),
            // Precedence: an observed Estimated wins over the ordinal (the ruling's one line).
            Decision::Estimated { frame, .. } => Placement::Estimated { frame, basis: Basis::Observed },
            Decision::Refused(refusal) => self.with_ordinal(history, passed, Placement::Refused(refusal)),
        }
    }

    /// The eligible ordinal after the history check, waiting for its block before the deadline;
    /// otherwise `fallback` (the observed result, or the zero-T refusal).
    fn with_ordinal(&self, history: &History, passed: bool, fallback: Placement) -> Placement {
        let Some(ordinal) = self.ordinal else { return fallback };
        match history.ordinal_check(ordinal) {
            OrdinalCheck::Admitted => Placement::Estimated { frame: ordinal.frame, basis: Basis::DuplexOrdinal },
            OrdinalCheck::Ahead if !passed => Placement::Pending,
            OrdinalCheck::Ahead | OrdinalCheck::Fails => fallback,
        }
    }
}
