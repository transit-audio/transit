//! Application evidence into the ledger (ADR 0043 slice 1, installment 1c).
#![allow(clippy::unwrap_used)]
use super::*;
use crate::host::lifecycle::{AppliedEpoch, Operation, PositionOrigin};

type L = Lifecycle<u64, ()>;

fn evidence(runtime: u64, action: Option<u64>, epoch: u64, position: i64) -> AppliedEvidence<u64> {
    AppliedEvidence { runtime, action, epoch, position, playing: true }
}

/// The playback runtime publishing the evidence in these tests.
const P: Option<u64> = Some(7);

fn drained(publication: u64, evidence: AppliedEvidence<u64>) -> Drained<u64> {
    Drained { publisher: 7, publication, evidence }
}

/// The applied epoch of the live Locate `action`, if it is still live.
fn applied(l: &L, action: u64) -> Option<AppliedEpoch> {
    l.requests.pending_positions().find_map(|p| match p.operation {
        Operation::Locate(locate) if locate.action == action => Some(locate.applied),
        _ => None,
    })
}

/// A lifecycle with two Locates submitted from a selected source (generation 2), each with a
/// submission-time epoch kept apart.
fn two_source_locates() -> L {
    let mut l = L::default();
    let origin = PositionOrigin { source_generation: Some(2), reset_generation: 0, epoch_at_submission: Some(40) };
    l.requests.locate_from(5, 100, origin);
    l.requests.locate_from(6, 200, origin);
    l
}

#[test]
fn evidence_drained_with_its_receipt_resolves_the_operation_while_it_is_live() {
    let mut l = two_source_locates();
    let runtime = l.requests.runtime();
    assert_eq!(applied(&l, 6), Some(AppliedEpoch::Unresolved), "the submission epoch is never the applied epoch");
    let mut intake = EvidenceIntake::default();
    // One pass: Locate 5's receipt was read, then the ring held both records (the Player moved
    // Locate 5 to 120: matching is by identity, not position).
    let records = [drained(0, evidence(runtime, Some(5), 41, 120)), drained(1, evidence(runtime, Some(6), 42, 200))];
    let (report, events) = l.evidence_then_receipts(&mut intake, runtime, P, &records, &[(5, ReceiptKind::Applied)]);
    assert_eq!(
        report,
        IntakeReport { resolved: 2, unmatched: 0, refused: 0, ..IntakeReport::default() },
        "Locate 5's evidence was consumed before its receipt retired it"
    );
    assert_eq!(events.iter().map(|e| e.map(|t| t.event())).collect::<Vec<_>>(), [Some(Event::LocateOrLoopReceipt { applied: true })]);
    assert_eq!(applied(&l, 5), None, "retired by its receipt");
    assert_eq!(applied(&l, 6), Some(AppliedEpoch::Applied(42)));
    let six = l.requests.pending_positions().next().unwrap();
    assert_eq!(six.source_generation, Some(2), "a selected-source operation receives its application identity");
    let Operation::Locate(locate) = six.operation else { panic!("not a Locate") };
    assert_eq!(locate.epoch_at_submission, Some(40), "kept apart from the applied epoch");
}

#[test]
fn late_evidence_resolves_nothing_and_recreates_nothing() {
    let mut l = two_source_locates();
    let runtime = l.requests.runtime();
    let mut intake = EvidenceIntake::default();
    // Locate 5 retired in an earlier pass without evidence (as if the evidence were read late).
    let (_, events) = l.evidence_then_receipts(&mut intake, runtime, P, &[], &[(5, ReceiptKind::Applied)]);
    assert!(events[0].is_some());
    let (report, _) = l.evidence_then_receipts(&mut intake, runtime, P, &[drained(0, evidence(runtime, Some(5), 41, 100))], &[]);
    assert_eq!(report, IntakeReport { resolved: 0, unmatched: 1, refused: 0, ..IntakeReport::default() });
    assert_eq!(l.requests.pending_positions().count(), 1, "the retired intention is not recreated");
    assert_eq!(applied(&l, 6), Some(AppliedEpoch::Unresolved));
}

#[test]
fn stale_runtimes_and_duplicate_or_older_publications_are_refused() {
    let mut l = two_source_locates();
    let runtime = l.requests.runtime();
    let mut intake = EvidenceIntake::default();
    // Drained under another runtime: everything refused, nothing resolved.
    let (report, _) = l.evidence_then_receipts(&mut intake, runtime + 1, P, &[drained(0, evidence(runtime + 1, Some(5), 41, 100))], &[]);
    assert_eq!(report, IntakeReport { resolved: 0, unmatched: 0, refused: 1, ..IntakeReport::default() });
    // A record naming another runtime inside this runtime's drain.
    let (report, _) = l.evidence_then_receipts(&mut intake, runtime, P, &[drained(0, evidence(runtime + 7, Some(5), 41, 100))], &[]);
    assert_eq!(report.refused, 1);
    assert_eq!(applied(&l, 5), Some(AppliedEpoch::Unresolved));
    // Fresh, then the same publication again, then an older one: only the first acts.
    let records = [
        drained(3, evidence(runtime, Some(5), 41, 100)),
        drained(3, evidence(runtime, Some(6), 99, 200)),
        drained(2, evidence(runtime, Some(6), 98, 200)),
    ];
    let (report, _) = l.evidence_then_receipts(&mut intake, runtime, P, &records, &[]);
    assert_eq!(report, IntakeReport { resolved: 1, unmatched: 0, refused: 2, ..IntakeReport::default() });
    assert_eq!(applied(&l, 6), Some(AppliedEpoch::Unresolved), "a duplicate or older publication changes nothing");
    // An autonomous record (no action) matches nothing and creates nothing.
    let (report, _) = l.evidence_then_receipts(&mut intake, runtime, P, &[drained(4, evidence(runtime, None, 50, 0))], &[]);
    assert_eq!(report, IntakeReport { resolved: 0, unmatched: 1, refused: 0, ..IntakeReport::default() });
    assert_eq!(l.requests.pending_positions().count(), 2);
    // A new runtime numbers its publications afresh.
    l.requests.retire_runtime();
    let fresh = l.requests.runtime();
    l.requests.locate_from(5, 100, PositionOrigin::default());
    let record = Drained { publisher: 8, ..drained(0, evidence(fresh, Some(5), 1, 100)) };
    let (report, _) = l.evidence_then_receipts(&mut intake, fresh, Some(8), &[record], &[]);
    assert_eq!(report.resolved, 1);
}

/// The part 1 review's finding 8: a record keeps the playback runtime that published it. Records of
/// a publisher other than the one bound to the ledger runtime are refused whatever their
/// publication numbers (a replacement Player's, drained before the old Player's retirement, even
/// with publication ids above the old watermark); with no bound publisher nothing is applied.
#[test]
fn only_the_bound_publishers_records_are_applied_whatever_their_publication_numbers() {
    let mut l = two_source_locates();
    let runtime = l.requests.runtime();
    let mut intake = EvidenceIntake::default();
    let (report, _) = l.evidence_then_receipts(&mut intake, runtime, P, &[drained(3, evidence(runtime, None, 50, 0))], &[]);
    assert_eq!(report.unmatched, 1);
    // The replacement's records: numbered above the watermark, same action sequence as a live Locate.
    let replacement = Drained { publisher: 9, ..drained(40, evidence(runtime, Some(6), 77, 200)) };
    let (report, _) = l.evidence_then_receipts(&mut intake, runtime, P, &[replacement], &[]);
    assert_eq!(report, IntakeReport { refused: 1, ..IntakeReport::default() }, "another publisher is refused");
    assert_eq!(applied(&l, 6), Some(AppliedEpoch::Unresolved), "the old Player's operation is not resolved by the new one's record");
    let (report, _) = l.evidence_then_receipts(&mut intake, runtime, None, &[drained(41, evidence(runtime, Some(6), 77, 200))], &[]);
    assert_eq!(report.refused, 1, "no bound publisher: nothing applied");
    assert_eq!(applied(&l, 6), Some(AppliedEpoch::Unresolved));
}

/// Ledger-lane loss is handled explicitly: a new loss marks the bound runtime's unresolved live
/// Locates lost (never resolved ones), once per newly reported loss; evidence that still arrives
/// resolves a lost one; another runtime's loss marks nothing.
#[test]
fn a_ledger_lane_loss_marks_unresolved_live_locates_lost_once_per_new_loss() {
    let mut l = two_source_locates();
    let runtime = l.requests.runtime();
    let mut intake = EvidenceIntake::default();
    let (report, _) = l.evidence_then_receipts(&mut intake, runtime, P, &[drained(0, evidence(runtime, Some(5), 41, 100))], &[]);
    assert_eq!(report.resolved, 1);
    assert_eq!(l.evidence_lane_loss(&mut intake, runtime + 1, P, 1), IntakeReport::default(), "another runtime's loss marks nothing");
    let report = l.evidence_lane_loss(&mut intake, runtime, P, 1);
    assert_eq!((report.losses, report.lost), (1, 1));
    assert_eq!((applied(&l, 5), applied(&l, 6)), (Some(AppliedEpoch::Applied(41)), Some(AppliedEpoch::Lost)));
    assert_eq!(l.evidence_lane_loss(&mut intake, runtime, P, 1), IntakeReport::default(), "the same loss is acted on once");
    let (report, _) = l.evidence_then_receipts(&mut intake, runtime, P, &[drained(2, evidence(runtime, Some(6), 43, 200))], &[]);
    assert_eq!(report.resolved, 1);
    assert_eq!(applied(&l, 6), Some(AppliedEpoch::Applied(43)), "evidence that arrives still resolves a lost one");
    assert_eq!(l.evidence_lane_loss(&mut intake, runtime, P, 2).losses, 1, "a further loss is noticed");
}
