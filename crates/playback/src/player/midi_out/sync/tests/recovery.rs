//! The transport sender's recovery contract (ADR 0043 section 5, installment 1c part 2, review
//! round 1): a loss invalidates what the sender knew, so Resync needs evidence published after the
//! loss; a basis change while a recovery is unsent keeps the boundary Stop and plans the recovery
//! again (or holds with only the Stop); a later stop or jump keeps an earlier queued boundary Stop;
//! deactivation discharges an owed Stop before relinquishing; lateness is counted at dispatch.
use super::*;

/// A rig whose receiver runs from song zero (Start sent a lead before `host(48_000)` plus the
/// port's output delay), with `config`.
fn running_with(config: PortConfig) -> Rig {
    let mut rig = Rig::new(config);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    assert_eq!(rig.run(H0, 2 * H0 + H0 / 2).len(), 1);
    rig
}

/// The review's sequence: Start sent; the audio runtime faults (a loss that leaves no publication
/// gap: a faulted runtime publishes nothing more); the sticky Stop is sent; Resync then schedules
/// nothing, because the pre-loss record that still says "playing" is no evidence of the stopped
/// transport. Resync before the Stop went keeps only that Stop; a later record of the faulted
/// runtime is not trusted; a new runtime's start recovers.
#[test]
fn resync_after_a_runtime_fault_sends_only_the_owed_stop() {
    let mut rig = running_with(song());
    rig.watch.lose();
    let now = 3 * H0;
    rig.sender.resync(0, &rig.map, PlanGeneration::EMPTY, now);
    assert_eq!(rig.sender.status(0, now), Status::Fault, "Resync saw the loss itself");
    assert!(rig.sender.scheduled().is_empty(), "no recovery from the pre-loss record: {:?}", rig.sender.scheduled());
    assert_eq!(rig.sender.next_deadline(), Some(0), "only the owed Stop");
    assert_eq!(sent(&rig.run(now, now)), [(Message::Stop, now)]);

    // The review's order: the sticky Stop was sent, then Resync.
    rig.sender.resync(0, &rig.map, PlanGeneration::EMPTY, now);
    assert!(rig.sender.scheduled().is_empty(), "{:?}", rig.sender.scheduled());
    assert!(rig.run(now, 10 * H0).is_empty(), "no SPP or Continue while transit is stopped");
    assert_eq!(rig.sender.status(0, 10 * H0), Status::Fault);

    // A record of the faulted runtime leaves no gap that accounts for the loss: not trusted.
    rig.feed(record(1, AppliedKind::Start, 0, true, 576_000), 11 * H0);
    assert_eq!(rig.sender.untrusted(), 1);
    rig.sender.resync(0, &rig.map, PlanGeneration::EMPTY, 11 * H0);
    assert!(rig.run(11 * H0, 20 * H0).is_empty());
    assert_eq!(rig.sender.status(0, 20 * H0), Status::Fault);

    // A new runtime's start is fresh evidence and recovers.
    rig.sender.bind(2, LossWatch::detached(2));
    let mut start = record(0, AppliedKind::Start, 0, true, 1_392_000);
    start.runtime = 2;
    rig.feed(start, 21 * H0);
    assert_eq!(sent(&rig.run(21 * H0, 30 * H0)), [(Message::Start, host(1_392_000) - LEAD)]);
}

/// The review's overflow case: Start sent; a record still in the ring (a playing locate) was
/// published before the overflow that dropped the final Stop. After the sticky Stop, neither that
/// record nor Resync restarts the receiver. The next record, after the dropped record's gap, is
/// current evidence: stopped, so Resync recovers in a new generation without Start or Continue.
#[test]
fn resync_after_an_overflow_dropped_the_final_stop_does_not_restart_the_receiver() {
    let mut rig = running_with(song());
    // Publication 2 (the Stop) is dropped; publication 1 is still to be drained.
    rig.watch.lose();
    let now = 3 * H0;
    assert_eq!(sent(&rig.run(now, now)), [(Message::Stop, now)]);
    rig.feed(record(1, AppliedKind::Locate, 4 * SIXTEENTH, true, 150_000), now);
    assert_eq!(rig.sender.untrusted(), 1, "published before the drop");
    rig.sender.resync(0, &rig.map, PlanGeneration::EMPTY, now);
    assert!(rig.sender.scheduled().is_empty(), "{:?}", rig.sender.scheduled());
    assert!(rig.run(now, 10 * H0).is_empty());
    assert_eq!(rig.sender.status(0, 10 * H0), Status::Fault);

    rig.feed(record(3, AppliedKind::Locate, 8 * SIXTEENTH, false, 480_000), 10 * H0);
    assert_eq!(rig.sender.untrusted(), 1, "after the gap: trusted");
    assert_eq!(rig.sender.status(0, 10 * H0), Status::Fault, "a stopped locate is not a fresh start");
    rig.sender.resync(0, &rig.map, PlanGeneration::EMPTY, 10 * H0);
    assert_eq!(rig.sender.status(0, 10 * H0), Status::Stopped, "recovered from current evidence");
    assert!(rig.run(10 * H0, 20 * H0).is_empty(), "stopped: no Start or Continue");
}

/// The review's sequence: the receiver runs; a playing locate under map M1 queues Stop, SPP and
/// Continue; before the Stop is dispatched a Basis record brings map M2 (60 BPM, a sixteenth of
/// 12000 samples). The Stop stays at the locate's boundary; the SPP and its deadline are M2's.
#[test]
fn a_basis_record_before_the_locate_stop_replans_the_recovery_under_the_new_map() {
    let mut rig = running_with(song());
    let now = host(96_000) - 100_000_000;
    rig.feed(record(1, AppliedKind::Locate, 10 * SIXTEENTH, true, 96_000), now);
    assert_eq!(rig.sender.scheduled().len(), 3, "Stop, SPP 11, Continue under M1");
    let m2 = TempoMap::new(60.0, 4, 4).unwrap();
    let p2 = PlanGeneration::from_raw(2);
    // 1500 frames after the locate: sample 61500, sixteenth 5.125 under M2.
    let mut basis = record(2, AppliedKind::Basis, 10 * SIXTEENTH + 1_500, true, 97_500);
    basis.plan = p2;
    rig.sender.observe(&basis, &m2, p2, now + 1);
    // Sixteenth 6 (sample 72000) is 10500 frames on, at host(108_000); M2's tick period is
    // 41 666 666.7 ns, so its lead is 41 666 667 ns.
    let at = host(108_000) - 41_666_667;
    let wires = rig.run(now + 1, 5 * H0);
    assert_eq!(sent(&wires), [(Message::Stop, host(96_000)), (Message::SongPosition(6), at), (Message::Continue, at)]);
    assert_eq!(rig.sender.status(0, 5 * H0), Status::Running);
}

/// The same with a Basis record whose presentation mapping is invalid: only the boundary Stop goes
/// out, the port shows that timing is unavailable, and a later Basis record with a mapping plans
/// the recovery.
#[test]
fn a_basis_record_without_a_presentation_before_the_locate_stop_leaves_only_the_stop() {
    let mut rig = running_with(song());
    let now = host(96_000) - 100_000_000;
    rig.feed(record(1, AppliedKind::Locate, 10 * SIXTEENTH, true, 96_000), now);
    let mut basis = record(2, AppliedKind::Basis, 10 * SIXTEENTH + 1_500, true, 97_500);
    basis.host_ns = None;
    rig.feed(basis, now + 1);
    assert_eq!(rig.sender.status(0, now + 1), Status::NoPresentation);
    assert_eq!(sent(&rig.sender.scheduled()), [(Message::Stop, host(96_000))]);
    assert_eq!(sent(&rig.run(now + 1, 5 * H0)), [(Message::Stop, host(96_000))]);
    assert_eq!(rig.sender.status(0, 5 * H0), Status::NoPresentation);

    // Sample 63000 at frame 99000: sixteenth 11 (sample 66000) is presented at host(102_000).
    let later = host(99_000) - 1;
    rig.feed(record(3, AppliedKind::Basis, 10 * SIXTEENTH + 3_000, true, 99_000), later);
    let at = host(102_000) - LEAD;
    assert_eq!(sent(&rig.run(later, 6 * H0)), [(Message::SongPosition(11), at), (Message::Continue, at)]);
}

/// A stopping record, or a second jump, observed before a playing locate's Stop was dispatched
/// keeps that Stop at the first jump's boundary: the receiver never runs on past a local jump.
#[test]
fn a_stop_or_a_second_jump_before_the_locate_stop_keeps_the_first_boundary() {
    let now = host(96_000) - 100_000_000;
    let mut rig = running_with(song());
    rig.feed(record(1, AppliedKind::Locate, 10 * SIXTEENTH, true, 96_000), now);
    rig.feed(record(2, AppliedKind::Stop, 10 * SIXTEENTH + 3_000, false, 99_000), now + 1);
    assert_eq!(sent(&rig.run(now + 1, 5 * H0)), [(Message::Stop, host(96_000))]);

    let mut rig = running_with(song());
    rig.feed(record(1, AppliedKind::Locate, 10 * SIXTEENTH, true, 96_000), now);
    rig.feed(record(2, AppliedKind::Locate, 20 * SIXTEENTH, true, 99_000), now + 1);
    // Sixteenth 20 is presented at host(99_000), and its lead fits after the kept Stop.
    let at = host(99_000) - LEAD;
    assert_eq!(sent(&rig.run(now + 1, 5 * H0)), [(Message::Stop, host(96_000)), (Message::SongPosition(20), at), (Message::Continue, at)]);
}

/// The review's sequence: the receiver runs with output delay +500 ms; a local Stop applies, so the
/// wire Stop is due at its boundary plus 500 ms; Transport is disabled before that deadline. The
/// Stop is still sent at its deadline, the port keeps its place in the guard request until then,
/// and only then is it relinquished under a new guard revision. A failed Stop relinquishes too,
/// as a sync fault; a receiver left running with no Stop queued gets its Stop at once.
#[test]
fn disabling_transport_still_sends_the_owed_stop_before_relinquishing() {
    let delayed = PortConfig { output_delay_ms: 500.0, ..song() };
    let off = PortConfig { transport: false, ..delayed };
    let stopping = || {
        let mut rig = running_with(delayed);
        rig.feed(record(1, AppliedKind::Stop, 6 * SIXTEENTH, false, 96_000), 2_600_000_000);
        rig
    };
    let due = host(96_000) + 500_000_000;

    let mut rig = stopping();
    let before = rig.sender.guard_request();
    rig.sender.configure(0, off);
    assert_eq!(rig.sender.guard_request(), before, "suppression stays while the Stop is owed");
    assert_eq!(sent(&rig.sender.scheduled()), [(Message::Stop, due)]);
    let wires = rig.run(2_600_000_000, 5 * H0);
    assert_eq!(sent(&wires), [(Message::Stop, due)]);
    assert!(!wires[0].late);
    let after = rig.sender.guard_request();
    assert!(after.sending.is_empty());
    assert_eq!(after.revision, before.revision + 1, "relinquished under a new revision");
    assert_eq!((rig.sender.status(0, 5 * H0), rig.sender.next_deadline()), (Status::Off, None));

    let mut rig = stopping();
    rig.sender.configure(0, off);
    let mut tries = Vec::new();
    rig.sender.dispatch(due, &mut |w| {
        tries.push(w.message);
        Outcome::Failed
    });
    assert_eq!(tries, [Message::Stop]);
    assert!(rig.sender.guard_request().sending.is_empty(), "the port faulted: relinquished");
    assert_eq!((rig.sender.status(0, due), rig.sender.next_deadline()), (Status::Fault, None));

    let mut rig = running_with(song());
    rig.sender.configure(0, PortConfig { transport: false, ..song() });
    assert_eq!(rig.sender.guard_request().sending, [0]);
    assert_eq!(sent(&rig.run(3 * H0, 3 * H0)), [(Message::Stop, 3 * H0)]);
    assert!(rig.sender.guard_request().sending.is_empty());
}

/// A message scheduled in time but dispatched after its deadline is sent once, marked and counted
/// late; one dispatched at its deadline is not.
#[test]
fn a_message_dispatched_after_its_deadline_counts_as_late() {
    let mut rig = Rig::new(song());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let due = host(48_000) - LEAD;
    assert!(!rig.sender.scheduled()[0].late, "scheduled in time");
    let mut wires = Vec::new();
    rig.sender.dispatch(due + 1_000_000, &mut |w| {
        wires.push(*w);
        Outcome::Sent
    });
    assert_eq!(sent(&wires), [(Message::Start, due)]);
    assert!(wires[0].late);
    let counts = rig.sender.counts(0);
    assert_eq!((counts.sent, counts.late), (1, 1));
}
