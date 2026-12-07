//! ADR 0043 slice 1 (installment 1c): application evidence into the ledger, ordered against receipt
//! retirement (the record's ruling 7 and the 1b review's ordering requirement).
//!
//! For a Locate (the operations this ledger tracks) and an urgent Stop, playback publishes the
//! applied record before the receipt of the command that caused it
//! (`transit_playback::player::applied`); this is not true of every command (a Record's count-in or
//! clock-wait start is published after its receipt). The host therefore reads one drain pass in this
//! order: receipts first (so every Locate receipt it holds has its record already published), then
//! the evidence ring, and applies the evidence to the ledger **before** it retires those receipts
//! ([`Lifecycle::evidence_then_receipts`]). Evidence needed to resolve a live operation is consumed
//! while that operation is live; evidence arriving after its operation retired resolves nothing and
//! recreates nothing.
//!
//! [`EvidenceIntake`] rejects what is not this runtime's fresh evidence: records drained under
//! another runtime, records whose own runtime differs, and duplicate or older publication ids
//! (publication ids are ordered within a runtime and restart with a new one). Matching itself is the
//! ledger's: by runtime and action identity, never by position, so a Player-adjusted applied
//! position still resolves its operation.
//!
//! The host drain (installment 1d, `drain_tagged`) converts the records of the Player's ledger lane
//! into [`Drained`] values under the runtime its receipts are drained under, reading the receipts
//! first and retiring them after the intake.
//!
//! Publisher identity (installment 1d part 2, the part 1 review's finding 8): each record keeps the
//! playback runtime that published it ([`Drained::publisher`]), and the host binds each ledger
//! runtime to the publisher of the Player that owns it (at its install, and at the old Player's
//! retirement, when the ledger moves to the replacement). The intake accepts only the bound
//! publisher's records: between a replacement's attach and the old Player's retirement the new
//! Player's records are refused whatever their publication numbers, never applied to the old
//! Player's operations.
//!
//! Lane loss: the ledger lane is bounded; a record it dropped is gone. When the lane reports a new
//! loss, every live Locate of the bound runtime still unresolved is marked
//! [`super::intent::AppliedEpoch::Lost`] (its evidence may never arrive; evidence that does still
//! resolves it), and the report counts the loss.

use super::driver::{Lifecycle, ReceiptKind, Tagged};
use super::intent::{AppliedEvidence, EvidenceOutcome};
use super::ledger::Ledger;
use super::types::Event;

/// One evidence record as the host drained it: the playback runtime that published it, its
/// publication id and what it says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drained<S> {
    pub publisher: u64,
    pub publication: u64,
    pub evidence: AppliedEvidence<S>,
}

/// What one intake did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IntakeReport {
    /// Records that resolved a live operation's applied epoch.
    pub resolved: u32,
    /// Fresh records that matched no live operation (autonomous ones, or a retired operation's).
    pub unmatched: u32,
    /// Records refused: drained under or naming another runtime, published by another Player's
    /// runtime than the one bound, or a duplicate or older publication.
    pub refused: u32,
    /// Losses of the evidence lane noticed.
    pub losses: u32,
    /// Live Locates marked [`super::intent::AppliedEpoch::Lost`] by them.
    pub lost: u32,
}

/// The host's evidence reader state: the ledger runtime it reads, the publisher bound to it, the
/// newest publication it applied and the lane's dropped count it has acted on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EvidenceIntake {
    runtime: u64,
    publisher: Option<u64>,
    newest: Option<u64>,
    dropped: u64,
}

impl EvidenceIntake {
    /// Follow the ledger runtime `runtime` bound to `publisher`: another pairing numbers its
    /// publications and counts its losses afresh.
    fn follow(&mut self, runtime: u64, publisher: Option<u64>) {
        if (runtime, publisher) != (self.runtime, self.publisher) {
            *self = Self { runtime, publisher, newest: None, dropped: 0 };
        }
    }

    /// The evidence lane of `publisher`, bound to `runtime`, has dropped `dropped` records so far:
    /// a new loss marks the runtime's unresolved live Locates lost.
    pub fn lane_loss<S: Copy + Ord>(&mut self, ledger: &mut Ledger<S>, runtime: u64, publisher: Option<u64>, dropped: u64) -> IntakeReport {
        let mut report = IntakeReport::default();
        if runtime != ledger.runtime() || publisher.is_none() {
            return report;
        }
        self.follow(runtime, publisher);
        if dropped > self.dropped {
            self.dropped = dropped;
            report.losses = 1;
            report.lost = count(ledger.evidence_lost(runtime));
        }
        report
    }

    /// Apply `records`, drained under `runtime` whose bound publisher is `publisher`, to `ledger`
    /// in order. With no bound publisher every record is refused.
    pub fn admit<S: Copy + Ord>(&mut self, ledger: &mut Ledger<S>, runtime: u64, publisher: Option<u64>, records: &[Drained<S>]) -> IntakeReport {
        let mut report = IntakeReport::default();
        if runtime != ledger.runtime() || publisher.is_none() {
            report.refused = count(records.len());
            return report;
        }
        // A new runtime numbers its publications afresh.
        self.follow(runtime, publisher);
        for record in records {
            let stale = self.newest.is_some_and(|newest| record.publication <= newest);
            if stale || record.evidence.runtime != runtime || Some(record.publisher) != publisher {
                report.refused += 1;
                continue;
            }
            self.newest = Some(record.publication);
            match ledger.applied_evidence(&record.evidence) {
                EvidenceOutcome::Resolved => report.resolved += 1,
                EvidenceOutcome::NoLiveOperation => report.unmatched += 1,
            }
        }
        report
    }
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl<S: Copy + Ord, C> Lifecycle<S, C> {
    /// The evidence lane of `publisher` (bound to `runtime`) reports `dropped` records lost so far.
    pub fn evidence_lane_loss(&mut self, intake: &mut EvidenceIntake, runtime: u64, publisher: Option<u64>, dropped: u64) -> IntakeReport {
        intake.lane_loss(&mut self.requests, runtime, publisher, dropped)
    }

    /// One drain pass under `runtime`: the evidence first, then the receipts read before it, each
    /// retiring its fact as [`Lifecycle::receipt`] does. Returns the intake's report and each
    /// receipt's tagged event, in order.
    pub fn evidence_then_receipts(
        &mut self,
        intake: &mut EvidenceIntake,
        runtime: u64,
        publisher: Option<u64>,
        evidence: &[Drained<S>],
        receipts: &[(S, ReceiptKind)],
    ) -> (IntakeReport, Vec<Option<Tagged<Event>>>) {
        let report = intake.admit(&mut self.requests, runtime, publisher, evidence);
        let events = receipts.iter().map(|&(s, kind)| self.receipt(runtime, s, kind)).collect();
        (report, events)
    }
}

#[cfg(test)]
#[path = "evidence_tests.rs"]
mod evidence_tests;
