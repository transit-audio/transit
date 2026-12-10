//! The transport sender's faults, accounting and guard (ADR 0043 section 5, installment 1c part 2):
//! stale runtimes and publications, a publication gap or loss checked at the dispatch boundary, the
//! sticky wire Stop surviving queue saturation and preceding any recovery, recovery only by a fresh
//! applied start or an explicit Resync, successful-send accounting independent of publications, a
//! compensation change while sending, and the guard: pending sends nothing.
use super::*;
use crate::player::MidiGuardPending;

/// A rig whose receiver runs from song zero (Start sent at `host(48_000) - LEAD`).
fn running() -> Rig {
    let mut rig = Rig::new(song());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    assert_eq!(rig.run(H0, 2 * H0).len(), 1);
    rig
}

/// Records of another runtime and old publications are refused; a publication gap is a loss: the
/// port faults, cancels what it had scheduled and owes a sticky Stop; a record scheduled with a map
/// of another plan faults it the same way.
#[test]
fn stale_records_are_refused_and_a_gap_or_a_foreign_map_faults_the_port() {
    let mut rig = running();
    let mut foreign = record(1, AppliedKind::Locate, 4 * SIXTEENTH, true, 96_000);
    foreign.runtime = 2;
    rig.feed(foreign, 2 * H0);
    rig.feed(record(0, AppliedKind::Locate, 4 * SIXTEENTH, true, 96_000), 2 * H0);
    assert_eq!(rig.sender.stale(), 2);
    assert!(rig.sender.scheduled().is_empty() && rig.sender.status(0, 2 * H0) == Status::Running);
    rig.feed(record(1, AppliedKind::Locate, 4 * SIXTEENTH, true, 96_000), 2 * H0);
    assert_eq!(rig.sender.scheduled().len(), 3, "Stop, SPP, Continue");
    // Publication 2 is missing.
    rig.feed(record(3, AppliedKind::Locate, 8 * SIXTEENTH, true, 99_000), 2 * H0);
    assert_eq!(rig.sender.status(0, 2 * H0), Status::Fault);
    assert_eq!(rig.sender.label(0, 2 * H0), Some(SYNC_FAULT));
    assert!(rig.sender.scheduled().is_empty(), "the old generation's messages are canceled");
    assert_eq!(rig.sender.counts(0).canceled, 3);
    assert_eq!(rig.sender.next_deadline(), Some(0), "a sticky Stop is owed now");
    assert_eq!(sent(&rig.run(2 * H0, 2 * H0)), [(Message::Stop, 2 * H0)]);

    let mut rig = running();
    rig.sender.observe(&record(1, AppliedKind::Locate, 0, true, 96_000), &rig.map, PlanGeneration::from_raw(9), 2 * H0);
    assert_eq!(rig.sender.status(0, 2 * H0), Status::Fault, "no matching map: nothing can be scheduled truthfully");
}

/// Publication loss is checked at the dispatch boundary, before every message, not only when
/// records are observed: a loss reported between the SPP and the Continue stops the Continue; no
/// Stop follows, since the receiver had no Start or Continue since the locate's Stop (ADR 0043
/// amendment 2026-12-10, point 10). Later records do not recover the port; a fresh applied start published
/// after the loss (after the dropped record's gap) does, after the sticky Stop, in a new
/// generation.
#[test]
fn a_loss_seen_at_the_dispatch_boundary_faults_and_only_a_fresh_start_recovers_after_the_sticky_stop() {
    let mut rig = running();
    rig.feed(record(1, AppliedKind::Locate, 10 * SIXTEENTH, true, 96_000), 2 * H0);
    let watch = rig.watch.clone();
    let mut wires = Vec::new();
    for at in [host(96_000), host(96_000) + 125_000_000 - LEAD] {
        rig.sender.dispatch(at, &mut |w| {
            wires.push(*w);
            if w.message == Message::SongPosition(11) {
                watch.lose(); // An overflow concurrent with the dispatch.
            }
            Outcome::Sent
        });
    }
    let messages: Vec<_> = wires.iter().map(|w| w.message).collect();
    assert_eq!(messages, [Message::Stop, Message::SongPosition(11)], "Continue never left after the loss, and no second Stop");
    assert_eq!(rig.sender.status(0, 3 * H0), Status::Fault);
    assert_eq!(rig.sender.counts(0).canceled, 1);
    assert!(rig.run(3 * H0, 3 * H0).is_empty(), "no sticky Stop is owed");

    // Publication 2 was the dropped record. A locate or a stop does not recover; a fresh start does.
    rig.feed(record(3, AppliedKind::Locate, 20 * SIXTEENTH, true, 150_000), 3 * H0);
    rig.feed(record(4, AppliedKind::Stop, 20 * SIXTEENTH, false, 153_000), 3 * H0);
    assert!(rig.run(3 * H0, 5 * H0).is_empty());
    assert_eq!(rig.sender.status(0, 5 * H0), Status::Fault);
    rig.feed(record(5, AppliedKind::Start, 0, true, 288_000), 6 * H0);
    assert_eq!(sent(&rig.run(6 * H0, 8 * H0)), [(Message::Start, host(288_000) - LEAD)]);
    assert_eq!(rig.sender.status(0, 8 * H0), Status::Running);
}

/// The sticky Stop survives a failed send and precedes the recovery's sequence.
#[test]
fn a_sticky_stop_that_failed_to_send_still_precedes_the_recovery() {
    let mut rig = running();
    rig.watch.lose();
    let mut tries = Vec::new();
    rig.sender.dispatch(2 * H0, &mut |w| {
        tries.push(w.message);
        Outcome::Failed
    });
    assert_eq!(tries, [Message::Stop]);
    assert_eq!(rig.sender.counts(0).failed, 1);
    // Publication 1 was the dropped record; the start after its gap is fresh.
    rig.feed(record(2, AppliedKind::Start, 5 * SIXTEENTH, true, 144_000), 3 * H0);
    let at = host(144_000) - LEAD;
    assert_eq!(sent(&rig.run(3 * H0, 5 * H0)), [(Message::Stop, 3 * H0), (Message::SongPosition(5), at), (Message::Continue, at)]);
}

/// A full queue faults the port; its sticky Stop needs no queue slot and still goes out.
#[test]
fn a_full_queue_faults_the_port_and_its_sticky_stop_still_goes_out() {
    let mut rig = Rig::with_queue(song(), 2);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    rig.run(H0, 2 * H0);
    rig.feed(record(1, AppliedKind::Locate, 10 * SIXTEENTH, true, 96_000), 2 * H0);
    assert_eq!(rig.sender.status(0, 2 * H0), Status::Fault, "Stop, SPP and Continue do not fit in two slots");
    assert_eq!(sent(&rig.run(2 * H0, 5 * H0)), [(Message::Stop, 2 * H0)]);
}

/// An explicit Resync of a faulted port sends the sticky Stop, then the ordered position sequence at
/// the earliest prepared sixteenth of the latest record published after the loss, in a new
/// generation.
#[test]
fn resync_sends_the_sticky_stop_then_the_ordered_position_sequence() {
    let mut rig = running();
    // Publication 1 is dropped; the basis record after its gap is current evidence.
    rig.watch.lose();
    rig.feed(record(2, AppliedKind::Basis, 4 * SIXTEENTH, true, 72_000), 2 * H0);
    let before = rig.sender.scheduled().len();
    rig.sender.dispatch(2 * H0, &mut |_| Outcome::Sent);
    assert_eq!((before, rig.sender.status(0, 2 * H0)), (0, Status::Fault));
    rig.sender.resync(0, rig.sender.counts(0).faults, &rig.map, PlanGeneration::EMPTY, 2 * H0);
    // The latest record presents sixteenth 4 at host(72_000) = 2.5 s; now is 2 s, so sixteenth 4's
    // lead fits.
    let at = host(72_000) - LEAD;
    assert_eq!(sent(&rig.run(2 * H0, 3 * H0)), [(Message::SongPosition(4), at), (Message::Continue, at)]);
    assert_eq!(rig.sender.last_sent(0), Some(Message::Continue));
}

/// Successful sends are counted per port and survive faults, failed sends and a new runtime.
#[test]
fn successful_sends_are_counted_independently_of_publications_faults_and_runtimes() {
    let mut rig = running();
    rig.feed(record(1, AppliedKind::Locate, 10 * SIXTEENTH, true, 96_000), 2 * H0);
    rig.sender.dispatch(host(96_000), &mut |_| Outcome::Failed);
    let counts = rig.sender.counts(0);
    assert_eq!(
        (counts.sent, counts.failed, counts.faults),
        (1, 2, 1),
        "the failed Stop faults the port and its sticky Stop fails too; the Start stays counted"
    );
    rig.run(host(96_000), 4 * H0);
    let after = rig.sender.counts(0);
    assert_eq!(after.sent, 2, "the owed sticky Stop went out: {after:?}");
    rig.sender.bind(2, LossWatch::detached(2));
    assert_eq!(rig.sender.counts(0), after, "a new runtime resets no count");
    assert_eq!(rig.sender.last_sent(0), Some(Message::Stop));
}

/// A change of Main's compensation A while the port is sending faults it; while stopped it does not.
#[test]
fn a_compensation_change_faults_a_sending_port_only() {
    let mut rig = running();
    let mut basis = record(1, AppliedKind::Basis, 4 * SIXTEENTH, true, 72_000);
    basis.compensation = 480;
    rig.feed(basis, 2 * H0);
    assert_eq!(rig.sender.status(0, 2 * H0), Status::Fault);

    let mut rig = Rig::new(song());
    rig.feed(record(0, AppliedKind::Stop, 0, false, 48_000), H0);
    let mut start = record(1, AppliedKind::Start, 0, true, 96_000);
    start.compensation = 480;
    rig.feed(start, H0);
    assert_eq!(rig.sender.status(0, H0), Status::Starting, "a stopped port takes the new A");
}

/// A port whose Transport is switched on sends nothing until the guard update for that
/// configuration is acknowledged: a pending update or an acknowledgment of an older configuration
/// leaves it pending.
#[test]
fn a_pending_guard_update_prevents_the_first_send() {
    let mut sender = Sender::new(1, 8);
    let port = sender.add_port().unwrap();
    sender.set_open(port, true);
    sender.configure(port, song());
    let request = sender.guard_request();
    sender.guard_settled(request.revision, &MidiGuardUpdate::Pending(MidiGuardPending::Refused));
    assert_eq!(sender.status(port, 0), Status::GuardPending);
    let watch = LossWatch::detached(1);
    sender.bind(1, watch);
    let map = TempoMap::default();
    sender.observe(&record(0, AppliedKind::Start, 0, true, 48_000), &std::sync::Arc::new(map.clone()), PlanGeneration::EMPTY, H0);
    let mut sends = 0;
    sender.dispatch(3 * H0, &mut |_| {
        sends += 1;
        Outcome::Sent
    });
    assert_eq!((sends, sender.next_deadline()), (0, None), "pending: nothing scheduled, nothing sent");
    // An acknowledgment of an older configuration activates nothing.
    sender.configure(port, PortConfig { transport: false, ..song() });
    sender.configure(port, song());
    sender.guard_settled(request.revision, &MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
    assert_eq!(sender.status(port, 0), Status::GuardPending);
    let current = sender.guard_request();
    sender.guard_settled(current.revision, &MidiGuardUpdate::Acknowledged { revision: 2, cutoffs: Vec::new() });
    assert_eq!(sender.status(port, 0), Status::Stopped);
    sender.observe(&record(1, AppliedKind::Start, 0, true, 288_000), &std::sync::Arc::new(map.clone()), PlanGeneration::EMPTY, 6 * H0);
    let mut out = Vec::new();
    sender.dispatch(7 * H0, &mut |w| {
        out.push(w.message);
        Outcome::Sent
    });
    assert_eq!(out, [Message::Start]);
    // Switching Transport off cancels what the port scheduled except the Stop owed to its running
    // receiver; it keeps its place in the guard request until that Stop was sent.
    sender.observe(&record(2, AppliedKind::Locate, 0, true, 336_000), &std::sync::Arc::new(map.clone()), PlanGeneration::EMPTY, 7 * H0);
    assert!(sender.scheduled().len() > 1);
    sender.configure(port, PortConfig { transport: false, ..song() });
    assert_eq!(sender.scheduled().iter().map(|w| w.message).collect::<Vec<_>>(), [Message::Stop]);
    assert_eq!(sender.guard_request().sending, [port]);
    sender.dispatch(9 * H0, &mut |_| Outcome::Sent);
    assert!(sender.scheduled().is_empty() && sender.status(port, 9 * H0) == Status::Off);
    assert!(sender.guard_request().sending.is_empty());
}
