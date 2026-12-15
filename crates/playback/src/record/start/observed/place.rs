//! A start's placement from the observed decision and, on an eligible duplex device, the input
//! ordinal its latch carried (design sections b and f, the mapping's arms): pure over the history,
//! no allocation, bounded work. The caller holds one [`Start`] per pending start, steps it after
//! every drain and commits the first result that is not [`Placement::Pending`].
//!
//! The ordinal is used only when the latch carried one (eligibility is fixed where the recorder is
//! built: a paired input whose capture does not precede its render publishes none) and THE HISTORY
//! CHECK passes: the generation's history holds an admitted observation whose frames contain it.
//! It is never used before the observed decision has had its chance: an exact decision wins.
use super::decide::{Decision, Refusal};
use super::history::History;

/// What an approximate placement rests on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Basis {
    /// The observed decision passed every check on arrival-only timing.
    Arrival,
    /// The eligible duplex input ordinal, after the history check.
    DuplexOrdinal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Placement {
    Exact(u64),
    Approximate { frame: u64, basis: Basis },
    Pending,
    Refused(Refusal),
}

/// The history check of an ordinal `o` (design section b).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OrdinalCheck {
    /// An admitted observation of this generation holds `o`.
    Admitted,
    /// `o` lies beyond every frame the history has seen: wait for its block.
    Ahead,
    /// The observation holding `o` is not evidence (unusable, failed, a hole) or was evicted.
    Fails,
}

impl History {
    /// THE HISTORY CHECK: is the ordinal `o` inside an admitted observation of this generation?
    pub(crate) fn ordinal_check(&self, o: u64) -> OrdinalCheck {
        if self.next_frame().is_none_or(|next| o >= next) {
            return OrdinalCheck::Ahead;
        }
        let admitted = self.containing(o).and_then(|seq| self.entry(seq)).is_some_and(|e| e.is_evidence() && e.first_frame <= o && o < e.end());
        if admitted { OrdinalCheck::Admitted } else { OrdinalCheck::Fails }
    }
}

/// One pending start: its output host time `t_ns` (zero: the output had no map at the latch), the
/// ordinal its latch carried, the deadline (set by the first step that sees it Started) and the
/// observed decision once it committed (a committed decision is immutable).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Start {
    t_ns: u64,
    ordinal: Option<u64>,
    deadline_ns: u64,
    observed: Option<Decision>,
}

impl Start {
    /// The start seen Started at host time `now` (none: the deadline has passed already).
    pub(crate) fn new(t_ns: u64, ordinal: Option<u64>, now: Option<u64>) -> Self {
        Self { t_ns, ordinal, deadline_ns: now.map_or(0, |now| now.saturating_add(super::WAIT_NS)), observed: None }
    }
    pub(crate) fn t_ns(&self) -> u64 {
        self.t_ns
    }
    pub(crate) fn deadline_ns(&self) -> u64 {
        self.deadline_ns
    }
    /// The observed decision, once it committed.
    pub(crate) fn observed(&self) -> Option<Decision> {
        self.observed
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
            Decision::Approximate { frame, .. } => self.with_ordinal(history, passed, Placement::Approximate { frame, basis: Basis::Arrival }),
            Decision::Refused(refusal) => self.with_ordinal(history, passed, Placement::Refused(refusal)),
        }
    }

    /// The eligible ordinal after the history check, waiting for its block before the deadline;
    /// otherwise `fallback` (the observed result, or the zero-T refusal).
    fn with_ordinal(&self, history: &History, passed: bool, fallback: Placement) -> Placement {
        let Some(o) = self.ordinal else { return fallback };
        match history.ordinal_check(o) {
            OrdinalCheck::Admitted => Placement::Approximate { frame: o, basis: Basis::DuplexOrdinal },
            OrdinalCheck::Ahead if !passed => Placement::Pending,
            OrdinalCheck::Ahead | OrdinalCheck::Fails => fallback,
        }
    }
}
