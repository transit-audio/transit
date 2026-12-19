//! ADR 0043 slice 1 (installment 1b): the pending position intentions at ledger level (pending
//! A/B/A, continuation retargeting, receipt retirement, stale identities and ruling 7's unresolved
//! applied epoch), and the observational invariant through the lifecycle: keeping them changes no
//! submission, retirement, capability, pending-work predicate or position write.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::host::lifecycle::{
    Applied, Beside, Effect, Event, Held, HostEvent, Ledger, Lifecycle, Observed, Port, ReceiptKind, RecordPrep, RecordStart, Retired, Submission,
    Submitted, capabilities,
};
use std::time::Duration;
use transit_playback::CountIn;

const A: Samples = 48_000;
const B: Samples = 96_000;

fn origin(reset_generation: u64) -> PositionOrigin {
    PositionOrigin { reset_generation, ..PositionOrigin::default() }
}

/// The Locate operations' (action, target) pairs, oldest first.
fn locates(l: &Ledger<u64>) -> Vec<(u64, Samples)> {
    l.pending_positions()
        .filter_map(|p| match (p.operation, p.target) {
            (Operation::Locate(locate), PositionTarget::At(at)) => Some((locate.action, at)),
            _ => None,
        })
        .collect()
}

#[test]
fn pending_locate_a_then_b_then_a_makes_only_the_final_a_effective() {
    let mut l = Ledger::<u64>::default();
    l.locate_from(1, A, origin(0));
    l.locate_from(2, B, origin(0));
    // An older outstanding A is not the effective latest intention: an SPP to A must be admitted.
    let effective = *l.effective_position_intention().unwrap();
    assert!(effective.intends(B) && !effective.intends(A));
    assert!(l.pending_positions().any(|p| p.intends(A)), "the older A is still pending");
    // The final A is.
    l.locate_from(3, A, origin(0));
    let effective = *l.effective_position_intention().unwrap();
    assert!(effective.intends(A));
    assert!(matches!(effective.operation, Operation::Locate(PlayerLocate { action: 3, runtime: 0, .. })));
    assert!(effective.order > l.pending_positions().find(|p| p.intends(B)).unwrap().order, "operation order follows admission");
    assert_eq!(effective.source_generation, None, "a local Locate has no source generation");
    // The matrix still counts the same three Locates.
    assert_eq!(l.tracked().locates, 3);
}

#[test]
fn a_continuation_is_retargeted_under_its_identity_and_a_new_one_gets_a_new_identity() {
    let mut l = Ledger::<u64>::default();
    l.locate_from(1, A, origin(0));
    let resume = |at| Some((ContinuationKind::Resume, PositionTarget::At(at)));
    l.observe_continuation(resume(B), 4, None);
    let first = *l.effective_position_intention().unwrap();
    let Operation::Continuation(c) = first.operation else { panic!("the continuation is the latest intention") };
    assert_eq!((c.kind, first.target, first.reset_generation), (ContinuationKind::Resume, PositionTarget::At(B), 4));
    // Unchanged: nothing moves.
    l.observe_continuation(resume(B), 4, None);
    assert_eq!(*l.effective_position_intention().unwrap(), first);
    // Retargeted: the same identity, the new target, a later order.
    l.observe_continuation(resume(A), 4, None);
    let retargeted = *l.effective_position_intention().unwrap();
    assert_eq!(retargeted.operation, Operation::Continuation(c));
    assert!(retargeted.intends(A) && retargeted.order > first.order);
    // Another continuation (Park): a new identity. AtCursor names no position.
    l.observe_continuation(Some((ContinuationKind::Park, PositionTarget::AtCursor)), 4, None);
    let park = *l.effective_position_intention().unwrap();
    let Operation::Continuation(p) = park.operation else { panic!("Park's continuation") };
    assert!(p.kind == ContinuationKind::Park && p.id != c.id);
    assert!(!park.intends(A) && !park.intends(B));
    // Park's target changed (a Locate in Park): retargeted under Park's identity.
    l.observe_continuation(Some((ContinuationKind::Park, PositionTarget::At(B))), 4, None);
    assert_eq!(l.effective_position_intention().unwrap().operation, Operation::Continuation(p));
    // The continuation ends: the tracked Locate is what is left.
    l.observe_continuation(None, 4, None);
    assert!(l.effective_position_intention().unwrap().intends(A));
    // The ledger's own answers never saw any of it.
    assert_eq!(l.tracked().locates, 1);
    assert!(l.sync_blocked());
}

#[test]
fn a_receipt_retires_only_its_own_position_intention() {
    let mut l = Ledger::<u64>::default();
    l.locate_from(1, A, origin(0));
    l.locate_from(2, B, origin(0));
    l.locate_from(3, A, origin(0));
    assert_eq!(l.receipt(0, 2), Retired::Locate);
    assert_eq!(locates(&l), [(1, A), (3, A)]);
    // Another runtime's receipt retires nothing.
    assert_eq!(l.receipt(1, 1), Retired::Nothing);
    assert_eq!(locates(&l), [(1, A), (3, A)]);
    assert_eq!(l.receipt(0, 1), Retired::Locate);
    assert_eq!(locates(&l), [(3, A)]);
    assert!(l.effective_position_intention().unwrap().intends(A));
    assert_eq!(l.receipt(0, 3), Retired::Locate);
    assert!(l.effective_position_intention().is_none());
    assert!(l.idle());
}

/// Evidence matches its operation by runtime and action, never by position: a Player may apply a
/// position other than the one requested, and the matching evidence still fills the epoch.
#[test]
fn matching_evidence_at_another_applied_position_fills_the_epoch() {
    let mut l = Ledger::<u64>::default();
    l.locate_from(5, A, origin(1));
    let evidence = AppliedEvidence { runtime: 0, action: Some(5), epoch: 12, position: A + 37, playing: false };
    assert_eq!(l.applied_evidence(&evidence), EvidenceOutcome::Resolved);
    match l.effective_position_intention().map(|p| (p.target, p.operation)) {
        Some((PositionTarget::At(target), Operation::Locate(locate))) => {
            assert_eq!(locate.applied, AppliedEpoch::Applied(12));
            assert_eq!(target, A, "the requested target is kept as requested");
        }
        other => panic!("the Locate is still pending: {other:?}"),
    }
}

#[test]
fn the_applied_epoch_stays_unresolved_until_matching_evidence_and_stale_evidence_creates_nothing() {
    let mut l = Ledger::<u64>::default();
    l.locate_from(5, A, PositionOrigin { source_generation: Some(2), reset_generation: 1, epoch_at_submission: Some(9) });
    let applied = |l: &Ledger<u64>| match l.effective_position_intention().map(|p| p.operation) {
        Some(Operation::Locate(locate)) => Some((locate.applied, locate.epoch_at_submission)),
        _ => None,
    };
    // A submission-time epoch is kept apart; the applied epoch is unresolved.
    assert_eq!(applied(&l), Some((AppliedEpoch::Unresolved, Some(9))));
    let evidence = |runtime, action, epoch| AppliedEvidence { runtime, action, epoch, position: A, playing: true };
    // Another runtime's, an autonomous application's and another action's evidence resolve nothing.
    for stale in [evidence(1, Some(5), 12), evidence(0, None, 12), evidence(0, Some(6), 12)] {
        assert_eq!(l.applied_evidence(&stale), EvidenceOutcome::NoLiveOperation);
        assert_eq!(applied(&l), Some((AppliedEpoch::Unresolved, Some(9))));
    }
    // Matching evidence supplies the epoch that application produced.
    assert_eq!(l.applied_evidence(&evidence(0, Some(5), 12)), EvidenceOutcome::Resolved);
    assert_eq!(applied(&l), Some((AppliedEpoch::Applied(12), Some(9))));
    // Retired by its receipt: late evidence never recreates it.
    assert_eq!(l.receipt(0, 5), Retired::Locate);
    assert_eq!(l.applied_evidence(&evidence(0, Some(5), 13)), EvidenceOutcome::NoLiveOperation);
    assert!(l.effective_position_intention().is_none());
    // After the Player's retirement an equal sequence on the new Player is another operation: the
    // old runtime's evidence leaves it unresolved.
    l.locate_from(7, B, origin(1));
    l.retire_runtime();
    assert!(l.effective_position_intention().is_none(), "the retirement retired its intention");
    l.locate_from(7, B, origin(1));
    assert_eq!(l.applied_evidence(&evidence(0, Some(7), 20)), EvidenceOutcome::NoLiveOperation);
    assert_eq!(applied(&l), Some((AppliedEpoch::Unresolved, None)));
    assert_eq!(l.applied_evidence(&evidence(1, Some(7), 21)), EvidenceOutcome::Resolved);
}

// The observational invariant: the same script through two lifecycles, one keeping its position
// intentions and one forgetting them after every step, answers identically at every step.

/// A Player that tracks every submission under the next sequence and records every call.
#[derive(Default)]
struct Recorder {
    next: u64,
    calls: Vec<String>,
}

impl Recorder {
    fn tracked(&mut self) -> Submitted<u64> {
        self.next += 1;
        Submitted::Tracked(self.next)
    }
}

impl Port<u64> for Recorder {
    fn submit(&mut self, submission: Submission) -> Submitted<u64> {
        let answer = self.tracked();
        self.calls.push(format!("submit {submission:?} {answer:?}"));
        answer
    }
    fn host(&mut self, effect: Effect, requests: &Ledger<u64>) -> Vec<Submitted<u64>> {
        self.calls.push(format!("host {effect:?} {:?} idle={}", requests.tracked(), requests.idle()));
        Vec::new()
    }
    fn finish_pass(&mut self, faulted: bool, _count_in: Option<CountIn>, _record_off_sent: bool) -> Option<Submitted<u64>> {
        let answer = self.tracked();
        self.calls.push(format!("finish {faulted} {answer:?}"));
        Some(answer)
    }
    fn record_refused(&mut self, start: RecordStart) {
        self.calls.push(format!("record refused {start:?}"));
    }
    fn admit_held(&mut self, held: Held) {
        self.calls.push(format!("admit held {held:?}"));
    }
}

type L = Lifecycle<u64, &'static str>;

/// One step of the script.
#[derive(Clone, Copy)]
enum Do {
    Admit(Event, bool),
    Receipt(u64, bool),
    StopFrontier(u64),
}

/// Everything the lifecycle answers after a step, besides the intentions.
fn answers(l: &L, applied: &Option<Applied<&'static str>>) -> String {
    let beside = Beside { take_resources: false, held: l.held.get().is_some(), deferred: l.deferred.len(), faulted: l.faulted };
    format!(
        "{applied:?} | {:?} | {:?} {:?} {:?} | idle={} sync_blocked={} | {:?} | {:?} | held={:?}",
        l.phase,
        l.requests.tracked(),
        l.requests.group(),
        l.requests.owed_since(),
        l.requests.idle(),
        l.requests.sync_blocked(),
        capabilities(&l.phase, &l.requests, beside),
        l.requests.locates(),
        l.held.get(),
    )
}

fn run(script: &[Do], forget: bool, mut each: impl FnMut(&L)) -> (Vec<String>, Vec<String>) {
    let mut l = L::default();
    let mut port = Recorder::default();
    let mut seen = Vec::new();
    for step in script {
        let applied = match *step {
            Do::Admit(event, playing) => {
                let o = Observed { playing, ..Observed::default() };
                Some(l.admit(HostEvent::new(event).unwrap(), o, None, Duration::ZERO, &mut port))
            }
            Do::Receipt(s, playing) => {
                let o = Observed { playing, ..Observed::default() };
                l.receipt(0, s, ReceiptKind::Applied).and_then(|tagged| l.deliver(tagged, o, Duration::ZERO, &mut port))
            }
            Do::StopFrontier(s) => {
                let mut last = None;
                for tagged in l.frontiers(0, s, 0) {
                    last = l.deliver(tagged, Observed::default(), Duration::ZERO, &mut port);
                }
                last
            }
        };
        each(&l);
        if forget {
            l.requests.forget_intentions();
        }
        seen.push(answers(&l, &applied));
    }
    (seen, port.calls)
}

#[test]
fn keeping_position_intentions_changes_no_answer_of_the_ledger_or_the_lifecycle() {
    let (mut control, _publisher) = transit_playback::record::start::pair(transit_mix::EngineEpoch::FIRST);
    let ticket = control.prepare().unwrap().ticket();
    let record = RecordStart { ticket, from: Some(0), count_in: None };
    let script = [
        Do::Admit(Event::Play, false),
        Do::Receipt(1, true),
        Do::Admit(Event::Locate(A), true),
        Do::Admit(Event::Locate(B), true),
        Do::Receipt(2, true),
        Do::Admit(Event::Stop, true),
        Do::Admit(Event::Locate(10), true),
        Do::Admit(Event::PlayExact(5), true),
        Do::StopFrontier(4),
        Do::Receipt(3, false),
        Do::Admit(Event::Record(RecordPrep::Ready(record)), false),
        Do::Admit(Event::Locate(500), true),
        Do::Admit(Event::Locate(700), true),
        Do::Admit(Event::Stop, true),
        Do::StopFrontier(9),
    ];
    // The script does reach the intentions it is meant to exercise.
    let mut intents = Vec::new();
    let (kept, kept_calls) = run(&script, false, |l| intents.push(l.requests.effective_position_intention().map(|p| p.target)));
    assert_eq!(intents[3], Some(PositionTarget::At(B)), "Locate B is the latest");
    assert_eq!(intents[6], Some(PositionTarget::At(10)), "Park's target after a Locate in Park");
    assert_eq!(intents[12], Some(PositionTarget::At(700)), "the retargeted Resume");
    assert_eq!(intents[13], Some(PositionTarget::AtCursor), "Park after a Stop in Resume");
    let (forgotten, forgotten_calls) = run(&script, true, |_| {});
    for (i, (k, f)) in kept.iter().zip(&forgotten).enumerate() {
        assert_eq!(k, f, "step {i}: the intentions changed an answer");
    }
    assert_eq!(kept_calls, forgotten_calls, "the intentions changed what was submitted or done");
}
