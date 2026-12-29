//! ADR 0043 slice 1 (installment 1b): the pending position intentions, kept beside the request
//! ledger and observational only (record section 2, "pending-locate equivalence", and the
//! 2026-12-06 amendment's ruling 7).
//!
//! Every pending position operation is kept with its target, its operation order, the source
//! generation it was admitted under (none for a local operation), the session reset generation,
//! and what identifies it:
//! - a submitted Player Locate: the Player runtime and its action sequence, and its **applied
//!   epoch, unresolved** until matching application evidence ([`AppliedEvidence`]) supplies the
//!   epoch that application produced. A transport epoch read at submission may be kept only in the
//!   separately named [`PlayerLocate::epoch_at_submission`], never as the applied epoch;
//! - Park's or Resume's target: a continuation identity ([`Continuation`]), never a fictitious
//!   submitted Locate. Retargeting the continuation replaces its target under the same identity.
//!
//! Observational: nothing here changes what the ledger submits, retires, counts or blocks on. The
//! Locates the matrix counts stay the ledger's own list. [`Intentions::effective`] is the effective
//! latest position intention that duplicate filtering reads (installment 1f,
//! `StudioApp::locate_duplicate`): the live operation admitted last. Retiring an
//! operation removes only that operation; late evidence for a retired operation, or evidence from
//! another runtime, recreates and resolves nothing.

use super::phase::{AfterStop, ParkEnd, TransportPhase};
use transit_time::Samples;

/// Where a pending position operation leaves the transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PositionTarget {
    /// An explicit position.
    At(Samples),
    /// Park's `end` AtCursor: wherever the cursor is when Park completes.
    AtCursor,
    /// Park's `end` ReturnToZero.
    ReturnToZero,
    /// Park's `end` Kept: wherever the transport already stands.
    Kept,
}

/// The transport epoch an application produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppliedEpoch {
    /// No matching application evidence has arrived yet (ruling 7).
    Unresolved,
    /// The epoch the application of this operation produced, from its evidence.
    Applied(u64),
    /// Unresolved while the host's evidence lane lost records: its evidence may have been among
    /// them and may never arrive (installment 1d part 2). Matching evidence that does arrive still
    /// resolves it.
    Lost,
}

/// A submitted Player Locate's identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerLocate<S> {
    /// The runtime number of the Player it was submitted to ([`super::Ledger::runtime`]).
    pub runtime: u64,
    /// Its action sequence on that Player.
    pub action: S,
    /// Unresolved until matching application evidence supplies it.
    pub applied: AppliedEpoch,
    /// A transport epoch read when it was submitted, if the submitter had one: kept apart, never
    /// the applied epoch.
    pub epoch_at_submission: Option<u64>,
}

/// Which continuation carries a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContinuationKind {
    Park,
    Resume,
}

/// Park's or Resume's continuation identity: the kind and a number that stays while the
/// continuation is retargeted and changes when a new continuation begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Continuation {
    pub kind: ContinuationKind,
    pub id: u64,
}

/// What a pending position operation is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation<S> {
    Locate(PlayerLocate<S>),
    Continuation(Continuation),
}

/// One pending position operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingPosition<S> {
    pub target: PositionTarget,
    /// Operation order: the later admitted operation has the higher order.
    pub order: u64,
    /// The source selection it was admitted under; `None` for a local operation.
    pub source_generation: Option<u64>,
    pub reset_generation: u64,
    pub operation: Operation<S>,
}

impl<S> PendingPosition<S> {
    /// The operation leaves the transport at exactly `at`. Park's AtCursor, ReturnToZero and Kept name
    /// no position, so they never equal one.
    pub fn intends(&self, at: Samples) -> bool {
        self.target == PositionTarget::At(at)
    }
}

/// Where a submitted Locate came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PositionOrigin {
    pub source_generation: Option<u64>,
    pub reset_generation: u64,
    pub epoch_at_submission: Option<u64>,
}

/// What application evidence carries (ruling 7; produced from installment 1c): the Player
/// runtime, the action identity when the application was command-caused (`None` for an autonomous
/// wrap or end), the epoch the application produced, the position and the play state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppliedEvidence<S> {
    pub runtime: u64,
    pub action: Option<S>,
    pub epoch: u64,
    pub position: Samples,
    pub playing: bool,
}

/// What evidence did to the pending operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceOutcome {
    /// The matching live operation's applied epoch is now the evidence's epoch.
    Resolved,
    /// No live operation matches (another runtime's, a retired operation's, or an autonomous
    /// application): nothing is created or changed.
    NoLiveOperation,
}

/// The continuation the phase carries, if any: StopPending Park (its `end`) or Resume (its
/// target). Reset carries none.
pub fn continuation_of(phase: &TransportPhase) -> Option<(ContinuationKind, PositionTarget)> {
    match *phase {
        TransportPhase::StopPending { then: AfterStop::Park { end } } => Some((
            ContinuationKind::Park,
            match end {
                ParkEnd::Target(at) => PositionTarget::At(at),
                ParkEnd::AtCursor => PositionTarget::AtCursor,
                ParkEnd::ReturnToZero => PositionTarget::ReturnToZero,
                ParkEnd::Kept => PositionTarget::Kept,
            },
        )),
        TransportPhase::StopPending { then: AfterStop::Resume(at) } => Some((ContinuationKind::Resume, PositionTarget::At(at))),
        _ => None,
    }
}

/// The pending position intentions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Intentions<S> {
    /// Each tracked Player Locate, oldest first.
    locates: Vec<PendingPosition<S>>,
    /// Park's or Resume's continuation, while one is pending.
    continuation: Option<PendingPosition<S>>,
    /// The next operation order. Orders compare live operations only; the ledger's retirement of
    /// every fact (a fault, shutdown, the Player's retirement) starts the intentions afresh.
    next_order: u64,
    /// The next continuation identity, likewise.
    next_continuation: u64,
}

impl<S> Default for Intentions<S> {
    fn default() -> Self {
        Self { locates: Vec::new(), continuation: None, next_order: 0, next_continuation: 0 }
    }
}

impl<S: Copy + PartialEq> Intentions<S> {
    fn order(&mut self) -> u64 {
        let order = self.next_order;
        self.next_order = self.next_order.wrapping_add(1);
        order
    }

    /// A Player Locate to `at` was submitted to the Player of `runtime` with sequence `action`.
    pub fn locate(&mut self, runtime: u64, action: S, at: Samples, origin: PositionOrigin) {
        let order = self.order();
        self.locates.push(PendingPosition {
            target: PositionTarget::At(at),
            order,
            source_generation: origin.source_generation,
            reset_generation: origin.reset_generation,
            operation: Operation::Locate(PlayerLocate {
                runtime,
                action,
                applied: AppliedEpoch::Unresolved,
                epoch_at_submission: origin.epoch_at_submission,
            }),
        });
    }

    /// The Locate `action` of `runtime` retired (its receipt): only that operation is removed.
    pub fn retire_locate(&mut self, runtime: u64, action: S) {
        self.locates.retain(|p| !matches!(p.operation, Operation::Locate(l) if l.runtime == runtime && l.action == action));
    }

    /// The phase's continuation after a transition: a new continuation begins with a new identity
    /// and order; the same kind with another target is retargeted (same identity, the new target,
    /// a new order); none ends it.
    pub fn observe(&mut self, continuation: Option<(ContinuationKind, PositionTarget)>, reset_generation: u64, source_generation: Option<u64>) {
        let Some((kind, target)) = continuation else {
            self.continuation = None;
            return;
        };
        match self.continuation {
            Some(PendingPosition { operation: Operation::Continuation(c), target: old, .. }) if c.kind == kind => {
                if old != target {
                    let order = self.order();
                    if let Some(p) = &mut self.continuation {
                        *p = PendingPosition { target, order, source_generation, reset_generation, operation: Operation::Continuation(c) };
                    }
                }
            }
            _ => {
                let order = self.order();
                let id = self.next_continuation;
                self.next_continuation = self.next_continuation.wrapping_add(1);
                self.continuation = Some(PendingPosition {
                    target,
                    order,
                    source_generation,
                    reset_generation,
                    operation: Operation::Continuation(Continuation { kind, id }),
                });
            }
        }
    }

    /// Fill the applied epoch of the live Locate the evidence names. Evidence of another runtime,
    /// of a retired Locate, or with no action (an autonomous application) changes nothing.
    /// The host's evidence lane of `runtime` lost records: every live Locate of that runtime still
    /// unresolved may have lost its evidence. Returns how many were marked.
    pub fn evidence_lost(&mut self, runtime: u64) -> usize {
        let mut marked = 0;
        for p in &mut self.locates {
            if let Operation::Locate(l) = &mut p.operation
                && l.runtime == runtime
                && l.applied == AppliedEpoch::Unresolved
            {
                l.applied = AppliedEpoch::Lost;
                marked += 1;
            }
        }
        marked
    }

    pub fn applied(&mut self, evidence: &AppliedEvidence<S>) -> EvidenceOutcome {
        let Some(action) = evidence.action else { return EvidenceOutcome::NoLiveOperation };
        for p in &mut self.locates {
            if let Operation::Locate(l) = &mut p.operation
                && l.runtime == evidence.runtime
                && l.action == action
            {
                l.applied = AppliedEpoch::Applied(evidence.epoch);
                return EvidenceOutcome::Resolved;
            }
        }
        EvidenceOutcome::NoLiveOperation
    }

    /// The effective latest position intention: the live operation admitted last.
    pub fn effective(&self) -> Option<&PendingPosition<S>> {
        self.locates.iter().chain(self.continuation.iter()).max_by_key(|p| p.order)
    }

    /// Every live operation, Locates oldest first, then the continuation.
    pub fn pending(&self) -> impl Iterator<Item = &PendingPosition<S>> {
        self.locates.iter().chain(self.continuation.iter())
    }
}

#[cfg(test)]
#[path = "intent_tests.rs"]
mod intent_tests;
