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

use super::driver::{Lifecycle, ReceiptKind, Tagged};
use super::intent::{AppliedEvidence, EvidenceOutcome};
use super::ledger::Ledger;
use super::types::Event;

/// One evidence record as the host drained it: its publication id and what it says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drained<S> {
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
    /// Records refused: drained under or naming another runtime, or a duplicate or older publication.
    pub refused: u32,
}

/// The host's evidence reader state: the runtime it reads and the newest publication it applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EvidenceIntake {
    runtime: u64,
    newest: Option<u64>,
}

impl EvidenceIntake {
    /// Apply `records`, drained under `runtime`, to `ledger` in order.
    pub fn admit<S: Copy + Ord>(&mut self, ledger: &mut Ledger<S>, runtime: u64, records: &[Drained<S>]) -> IntakeReport {
        let mut report = IntakeReport::default();
        if runtime != ledger.runtime() {
            report.refused = count(records.len());
            return report;
        }
        if runtime != self.runtime {
            // A new runtime numbers its publications afresh.
            *self = Self { runtime, newest: None };
        }
        for record in records {
            let stale = self.newest.is_some_and(|newest| record.publication <= newest);
            if stale || record.evidence.runtime != runtime {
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
    /// One drain pass under `runtime`: the evidence first, then the receipts read before it, each
    /// retiring its fact as [`Lifecycle::receipt`] does. Returns the intake's report and each
    /// receipt's tagged event, in order.
    pub fn evidence_then_receipts(
        &mut self,
        intake: &mut EvidenceIntake,
        runtime: u64,
        evidence: &[Drained<S>],
        receipts: &[(S, ReceiptKind)],
    ) -> (IntakeReport, Vec<Option<Tagged<Event>>>) {
        let report = intake.admit(&mut self.requests, runtime, evidence);
        let events = receipts.iter().map(|&(s, kind)| self.receipt(runtime, s, kind)).collect();
        (report, events)
    }
}

#[cfg(test)]
#[path = "evidence_tests.rs"]
mod evidence_tests;
