//! Slots, the open-only guard set and explicit Resync outcomes (ADR 0043 amendment 2026-12-07 (2),
//! item 2, rule 6, and item 4): a freed slot is reused; a port switched off while it owes a Stop
//! keeps its slot until that Stop was sent or its send failed; a port that is not open stays out of
//! the guard set, holds back no acknowledgment and is never activated, and its open is a new
//! revision; a port hosted again with an unresolved fault is faulted and owes a Stop; Resync answers
//! inactive, uncertain or recovered.
use super::*;

fn acknowledge(sender: &mut Sender) {
    let revision = sender.guard_request().revision;
    sender.guard_settled(revision, &MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
}

/// A sender with `n` ports, Transport on; `open` says which are open.
fn sender_with(open: &[bool]) -> Sender {
    let mut sender = Sender::new(open.len(), 16);
    for (i, &is_open) in open.iter().enumerate() {
        assert_eq!(sender.add_port(), Some(i));
        sender.set_open(i, is_open);
        sender.configure(i, song());
    }
    sender.bind(1, LossWatch::detached(1));
    sender
}

#[test]
fn a_port_that_is_not_open_is_outside_the_guard_set_and_never_activated_until_it_opens() {
    let mut sender = sender_with(&[true, false]);
    let first = sender.guard_request();
    assert_eq!(first.sending, [0], "only the open port is in the guard set");
    acknowledge(&mut sender);
    assert_eq!((sender.status(0, H0), sender.status(1, H0)), (Status::Stopped, Status::GuardPending), "the healthy port activates alone");
    assert!(!sender.active(1));
    // Its open joins the guard set as a new revision, pending until acknowledged.
    sender.set_open(1, true);
    let second = sender.guard_request();
    assert!(second.revision > first.revision);
    assert_eq!(second.sending, [0, 1]);
    // An acknowledgment of the superseded revision activates nothing.
    sender.guard_settled(first.revision, &MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
    assert_eq!(sender.status(1, H0), Status::GuardPending);
    acknowledge(&mut sender);
    assert_eq!(sender.status(1, H0), Status::Stopped);
    // An active port whose handle goes away stays guarded (its sends fail and fault it).
    let before = sender.guard_request().revision;
    sender.set_open(1, false);
    assert_eq!((sender.guard_request().revision, sender.guard_request().sending), (before, vec![0, 1]));
}

#[test]
fn a_freed_slot_is_reused_and_a_draining_port_keeps_its_slot_until_its_stop_was_sent_or_failed() {
    let mut sender = sender_with(&[true, true]);
    acknowledge(&mut sender);
    assert_eq!(sender.add_port(), None, "both slots hold a port");
    // Port 1 owes nothing: freed at once, and the slot is reused.
    sender.configure(1, PortConfig::default());
    assert!(sender.freeable(1), "owing nothing: freed at once");
    sender.free_port(1);
    assert!(!sender.hosted(1));
    assert_eq!(sender.add_port(), Some(1), "the freed slot is reused");
    assert_eq!(sender.counts(1), Counts::default(), "a reused slot starts its port from zero");
    sender.configure(1, PortConfig::default());
    sender.free_port(1);
    // Port 0 runs.
    sender.observe(&record(0, AppliedKind::Start, 0, true, 48_000), &std::sync::Arc::new(TempoMap::default()), PlanGeneration::EMPTY, H0);
    sender.dispatch(host(48_000), &mut |_| Outcome::Sent);
    assert_eq!(sender.last_sent(0), Some(Message::Start));
    // Port 0 switched off while its receiver runs: it drains and keeps the slot.
    sender.configure(0, PortConfig::default());
    assert!(!sender.freeable(0), "draining its owed Stop");
    assert!(sender.guard_request().sending.contains(&0));
    let mut failed = sender_with(&[true]);
    acknowledge(&mut failed);
    failed.observe(&record(0, AppliedKind::Start, 0, true, 48_000), &std::sync::Arc::new(TempoMap::default()), PlanGeneration::EMPTY, H0);
    failed.dispatch(host(48_000), &mut |_| Outcome::Sent);
    failed.configure(0, PortConfig::default());
    sender.dispatch(host(96_000), &mut |_| Outcome::Sent);
    assert!(sender.freeable(0), "its Stop was sent");
    failed.dispatch(host(96_000), &mut |_| Outcome::Failed);
    assert!(failed.freeable(0), "its Stop failed: freed alike");
    assert!(failed.faulted(0) && failed.counts(0).faults == 1, "the failed Stop is a fault the record keeps");
}

#[test]
fn a_port_hosted_again_with_an_unresolved_fault_is_faulted_and_owes_a_stop_unless_its_last_message_was_one() {
    for (last, owes) in [(Some(Message::Start), true), (Some(Message::Stop), false), (None, true)] {
        let mut sender = sender_with(&[true]);
        sender.restore_fault(0, last);
        acknowledge(&mut sender);
        assert_eq!(sender.status(0, H0), Status::Fault, "{last:?}");
        let mut wires = Vec::new();
        sender.dispatch(H0, &mut |w| {
            wires.push(w.message);
            Outcome::Sent
        });
        assert_eq!(wires == [Message::Stop], owes, "{last:?}: {wires:?}");
        assert_eq!(sender.counts(0).faults, 0, "restoring is not a new fault");
    }
}

#[test]
fn resync_answers_stale_inactive_uncertain_or_recovered() {
    let map = TempoMap::default();
    // Not faulted: stale (there is no fault to resync); faulted but not active: inactive.
    let mut sender = sender_with(&[true]);
    assert_eq!(
        sender.resync(0, sender.counts(0).faults, &std::sync::Arc::new(map.clone()), PlanGeneration::EMPTY, H0),
        ResyncOutcome::Stale,
        "not faulted"
    );
    sender.restore_fault(0, Some(Message::Stop));
    assert_eq!(
        sender.resync(0, sender.counts(0).faults, &std::sync::Arc::new(map.clone()), PlanGeneration::EMPTY, H0),
        ResyncOutcome::Inactive,
        "awaiting its guard"
    );
    // Faulted and active, bound with nothing published and no loss: stopped, recovered.
    acknowledge(&mut sender);
    assert_eq!(sender.resync(0, sender.counts(0).faults, &std::sync::Arc::new(map.clone()), PlanGeneration::EMPTY, H0), ResyncOutcome::Recovered);
    assert_eq!(sender.status(0, H0), Status::Stopped);
    // Faulted after a loss, with no evidence since: uncertain, still faulted.
    let mut rig = Rig::new(song());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    rig.run(H0, 2 * H0);
    rig.watch.lose();
    rig.sender.observe_loss();
    assert_eq!(rig.sender.resync(0, rig.sender.counts(0).faults, &rig.map, PlanGeneration::EMPTY, 3 * H0), ResyncOutcome::Uncertain);
    assert_eq!(rig.sender.status(0, 3 * H0), Status::Fault);
    // A request for an older fault count: stale, nothing changed.
    assert_eq!(rig.sender.resync(0, rig.sender.counts(0).faults - 1, &rig.map, PlanGeneration::EMPTY, 3 * H0), ResyncOutcome::Stale);
}

/// Review r1, non-blocking 5: the comparison is inside the one loss-aware call. A request admitted
/// for the port's fault (its count read then), and a loss reported after that and before the
/// worker's call: the loss observed inside the call is a new fault (a new count), the request for
/// the older fault is stale, not uncertain, and it changes nothing more and sends nothing.
#[test]
fn a_loss_reported_after_admission_makes_the_request_stale_inside_the_call() {
    let mut rig = Rig::new(song());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    assert_eq!(sent(&rig.run(H0, 2 * H0)).first().map(|(m, _)| *m), Some(Message::Start));
    rig.watch.lose();
    rig.sender.observe_loss();
    assert_eq!(sent(&rig.run(2 * H0, 2 * H0)).iter().map(|(m, _)| *m).collect::<Vec<_>>(), [Message::Stop], "the fault's sticky Stop");
    let admitted = rig.sender.counts(0).faults;
    assert_eq!(admitted, 1);
    // Reported after the admission read the identity, not yet observed by anyone.
    rig.watch.lose();
    assert_eq!(rig.sender.resync(0, admitted, &rig.map, PlanGeneration::EMPTY, 3 * H0), ResyncOutcome::Stale);
    assert_eq!(rig.sender.counts(0).faults, admitted + 1, "the loss observed inside the call is a new fault");
    assert_eq!(rig.sender.status(0, 3 * H0), Status::Fault, "the newer fault stays unresolved");
    assert!(rig.sender.scheduled().is_empty(), "no recovery scheduled");
    assert!(rig.run(3 * H0, 10 * H0).is_empty(), "nothing sent: the last message was the Stop");
}
