//! The transport sender's recovery contract (ADR 0043 section 5, installment 1c part 2, review
//! round 1): a loss invalidates what the sender knew, so Resync needs evidence published after the
//! loss; a basis change while a recovery is unsent keeps the boundary Stop and plans the recovery
//! again (or holds with only the Stop); a later stop or jump keeps an earlier queued boundary Stop;
//! deactivation discharges an owed Stop before relinquishing; lateness is counted at dispatch.
//! Review round 2: freshness is settled per loss, so a gap observed before a loss was reported
//! never pays for it.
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
    rig.sender.resync(0, rig.sender.counts(0).faults, &rig.map, PlanGeneration::EMPTY, now);
    assert_eq!(rig.sender.status(0, now), Status::Fault, "Resync saw the loss itself");
    assert!(rig.sender.scheduled().is_empty(), "no recovery from the pre-loss record: {:?}", rig.sender.scheduled());
    assert_eq!(rig.sender.next_deadline(), Some(0), "only the owed Stop");
    assert_eq!(sent(&rig.run(now, now)), [(Message::Stop, now)]);

    // The review's order: the sticky Stop was sent, then Resync.
    rig.sender.resync(0, rig.sender.counts(0).faults, &rig.map, PlanGeneration::EMPTY, now);
    assert!(rig.sender.scheduled().is_empty(), "{:?}", rig.sender.scheduled());
    assert!(rig.run(now, 10 * H0).is_empty(), "no SPP or Continue while transit is stopped");
    assert_eq!(rig.sender.status(0, 10 * H0), Status::Fault);

    // A record of the faulted runtime leaves no gap that accounts for the loss: not trusted.
    rig.feed(record(1, AppliedKind::Start, 0, true, 576_000), 11 * H0);
    assert_eq!(rig.sender.untrusted(), 1);
    rig.sender.resync(0, rig.sender.counts(0).faults, &rig.map, PlanGeneration::EMPTY, 11 * H0);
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
    rig.sender.resync(0, rig.sender.counts(0).faults, &rig.map, PlanGeneration::EMPTY, now);
    assert!(rig.sender.scheduled().is_empty(), "{:?}", rig.sender.scheduled());
    assert!(rig.run(now, 10 * H0).is_empty());
    assert_eq!(rig.sender.status(0, 10 * H0), Status::Fault);

    rig.feed(record(3, AppliedKind::Locate, 8 * SIXTEENTH, false, 480_000), 10 * H0);
    assert_eq!(rig.sender.untrusted(), 1, "after the gap: trusted");
    assert_eq!(rig.sender.status(0, 10 * H0), Status::Fault, "a stopped locate is not a fresh start");
    rig.sender.resync(0, rig.sender.counts(0).faults, &rig.map, PlanGeneration::EMPTY, 10 * H0);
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
    rig.sender.observe(&basis, &std::sync::Arc::new(m2.clone()), p2, now + 1);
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

/// The round 2 review's sequence: Start sent; publication 1 is missing with no reported loss, so
/// the gap before publication 2 (a playing Basis) faults the port and its sticky Stop goes out;
/// publication 3 (a playing Basis) is published but not yet delivered when the runtime faults and
/// stops (a reported loss, no gap). Publication 3 predates that fault: the earlier unreported gap
/// must not pay for it, so neither Resync nor a later record of that runtime restarts the receiver.
#[test]
fn an_earlier_unreported_gap_never_pays_for_a_later_runtime_fault() {
    let mut rig = running_with(song());
    let now = 2 * H0 + H0 / 2;
    rig.feed(record(2, AppliedKind::Basis, 30_000, true, 78_000), now);
    assert_eq!(rig.sender.status(0, now), Status::Fault, "the unreported gap is a loss");
    assert_eq!(rig.sender.untrusted(), 0, "publication 2 follows the gap");
    assert_eq!(sent(&rig.run(now, now)), [(Message::Stop, now)]);

    rig.watch.lose();
    let later = 3 * H0;
    rig.feed(record(3, AppliedKind::Basis, 54_000, true, 102_000), later);
    rig.sender.resync(0, rig.sender.counts(0).faults, &rig.map, PlanGeneration::EMPTY, later);
    assert!(rig.sender.scheduled().is_empty(), "no recovery from the pre-fault record: {:?}", rig.sender.scheduled());
    assert!(rig.run(later, 20 * H0).is_empty(), "no Start, Continue or Song Position after the runtime fault");
    assert_eq!(rig.sender.untrusted(), 1, "publication 3 may predate the fault");
    assert_eq!(rig.sender.status(0, 20 * H0), Status::Fault);

    rig.feed(record(4, AppliedKind::Start, 0, true, 1_008_000), 20 * H0);
    rig.sender.resync(0, rig.sender.counts(0).faults, &rig.map, PlanGeneration::EMPTY, 20 * H0);
    assert!(rig.run(20 * H0, 40 * H0).is_empty(), "a later record of the faulted runtime restarts nothing");
    assert_eq!((rig.sender.untrusted(), rig.sender.status(0, 40 * H0)), (2, Status::Fault));
}

/// An ordinary overflow (publication 1 dropped and counted before publication 2 was pushed)
/// recovers from the record after its gap whether the sender notices the count at a dispatch before
/// that record or only when observing it. If the gap were observed before the count (a publisher
/// that pushed before counting), the two cannot be told apart from an unreported gap followed by an
/// unrelated loss: the sender then does not trust, and the restart planned from the gap record is
/// canceled before it reaches the wire (a missed recovery, never a restart while stopped).
#[test]
fn an_overflow_recovers_after_its_gap_only_when_its_count_was_noticed_first() {
    let now = 3 * H0;
    let start = || record(2, AppliedKind::Start, 0, true, 480_000);
    let at = host(480_000) - LEAD;

    // The count is noticed at a dispatch, then the gap.
    let mut rig = running_with(song());
    rig.watch.lose();
    assert_eq!(sent(&rig.run(now, now)), [(Message::Stop, now)]);
    rig.feed(start(), now);
    assert_eq!(sent(&rig.run(now, 20 * H0)), [(Message::Start, at)]);
    assert_eq!((rig.sender.untrusted(), rig.sender.status(0, 20 * H0)), (0, Status::Running));

    // The count is noticed only when the record after the gap is observed (read before its gap).
    let mut rig = running_with(song());
    rig.watch.lose();
    rig.feed(start(), now);
    assert_eq!(sent(&rig.run(now, 20 * H0)), [(Message::Stop, now), (Message::Start, at)]);
    assert_eq!((rig.sender.untrusted(), rig.sender.status(0, 20 * H0)), (0, Status::Running));

    // The gap is observed before the count: not trusted once the count arrives.
    let mut rig = running_with(song());
    rig.feed(start(), now);
    assert_eq!(sent(&rig.sender.scheduled()), [(Message::Start, at)], "the gap record recovered");
    rig.watch.lose();
    assert_eq!(sent(&rig.run(now, 20 * H0)), [(Message::Stop, now)], "the restart was canceled");
    rig.feed(record(3, AppliedKind::Start, 0, true, 1_008_000), 20 * H0);
    assert!(rig.run(20 * H0, 40 * H0).is_empty());
    assert_eq!((rig.sender.untrusted(), rig.sender.status(0, 40 * H0)), (1, Status::Fault));
}

/// Two reported losses and one gap: an overflow dropped publication 1 and the runtime then faulted.
/// Noticed together before publication 2, the one gap pays for one loss only, so publication 2 is
/// not trusted; noticed apart (the overflow before publication 2, the fault after it), publication
/// 2 recovers and the fault then cancels the recovery before it is sent. Two overflows noticed
/// together need both gaps: the record between them is not trusted, the record after the second is.
#[test]
fn two_losses_need_a_gap_each_observed_after_they_were_noticed() {
    let now = 3 * H0;
    let at = host(480_000) - LEAD;

    let mut rig = running_with(song());
    rig.watch.lose();
    rig.watch.lose();
    rig.feed(record(2, AppliedKind::Start, 0, true, 480_000), now);
    rig.sender.resync(0, rig.sender.counts(0).faults, &rig.map, PlanGeneration::EMPTY, now);
    assert_eq!(sent(&rig.run(now, 20 * H0)), [(Message::Stop, now)]);
    assert_eq!((rig.sender.untrusted(), rig.sender.status(0, 20 * H0)), (1, Status::Fault));

    let mut rig = running_with(song());
    rig.watch.lose();
    assert_eq!(sent(&rig.run(now, now)), [(Message::Stop, now)]);
    rig.feed(record(2, AppliedKind::Start, 0, true, 480_000), now);
    assert_eq!(sent(&rig.sender.scheduled()), [(Message::Start, at)]);
    rig.watch.lose();
    assert!(rig.run(now, 20 * H0).is_empty(), "the runtime fault canceled the Start");
    rig.feed(record(3, AppliedKind::Start, 0, true, 1_008_000), 20 * H0);
    assert!(rig.run(20 * H0, 40 * H0).is_empty());
    assert_eq!((rig.sender.untrusted(), rig.sender.status(0, 40 * H0)), (1, Status::Fault));

    let mut rig = running_with(song());
    rig.watch.lose();
    rig.watch.lose();
    rig.feed(record(2, AppliedKind::Start, 0, true, 480_000), now);
    assert_eq!(sent(&rig.run(now, 20 * H0)), [(Message::Stop, now)]);
    assert_eq!(rig.sender.untrusted(), 1, "publication 2 may predate the second drop");
    rig.feed(record(4, AppliedKind::Start, 0, true, 1_008_000), 20 * H0);
    assert_eq!(rig.sender.untrusted(), 1, "after both gaps: trusted");
    assert_eq!(sent(&rig.run(20 * H0, 40 * H0)), [(Message::Start, host(1_008_000) - LEAD)]);
    assert_eq!(rig.sender.status(0, 40 * H0), Status::Running);
}

/// Installment 1d, the initial publication baseline: a runtime numbers its publications from 0, so
/// records dropped before the first record a freshly bound sender observes are a gap from 0. Two
/// reported drops followed by publication 2 are paid by that gap and the record is trusted (a Start
/// there starts the receiver, with no Stop before it, since it was never started (ADR 0043
/// amendment 2026-12-10, point 10); without the baseline the
/// record stayed untrusted and nothing started); the same first record with no reported drop is an
/// unreported gap,
/// which faults the port (no Stop: it was never started) rather than passing silently, the record after it
/// then counting as fresh as after any unreported gap.
#[test]
fn drops_before_the_first_observed_record_are_a_gap_from_publication_zero() {
    let mut rig = Rig::new(song());
    rig.watch.lose();
    rig.watch.lose();
    rig.feed(record(2, AppliedKind::Start, 0, true, 48_000), H0);
    assert_eq!(rig.sender.untrusted(), 0, "the gap from 0 pays both reported drops");
    assert_eq!(sent(&rig.run(H0, 3 * H0)), [(Message::Start, host(48_000) - LEAD)]);

    let mut rig = Rig::new(song());
    rig.feed(record(2, AppliedKind::Start, 0, true, 48_000), H0);
    assert_eq!(rig.sender.counts(0).faults, 1, "an unreported gap before the first record faults the port");
    let messages: Vec<Message> = rig.run(H0, 3 * H0).iter().map(|w| w.message).collect();
    assert_eq!(messages, [Message::Start], "no Stop to a receiver never started");
}

/// Round 2 review item 0d: a start held for its unmeasured compensation is settled from the record
/// it was held from, not from whatever record came just before the settling one. Start at song
/// zero (unsettled), then an unsettled Basis half a sixteenth later (a second adoption), then the
/// settled Basis: the receiver gets Start at song zero with the measured A (negative control:
/// settled from the immediately preceding record, the unaligned Basis, the start was planned as a
/// recovery: SPP 1 and Continue). An unsettled Rate becomes the anchor as a recovery.
#[test]
fn a_held_start_is_settled_from_its_own_record_through_later_unsettled_records() {
    let unsettled = |mut e: AppliedEvent, a: u64| {
        e.settled = false;
        e.compensation = a;
        e
    };
    let settled = |mut e: AppliedEvent, a: u64| {
        e.compensation = a;
        e
    };
    let a: u64 = 480;
    let a_ns = (a * 1_000_000_000).div_ceil(48_000);
    let mut rig = Rig::new(song());
    rig.feed(unsettled(record(0, AppliedKind::Start, 0, true, 48_000), 0), H0);
    rig.feed(unsettled(record(1, AppliedKind::Basis, SIXTEENTH / 2, true, 51_000), 0), H0);
    assert!(rig.run(H0, 3 * H0).is_empty(), "held: nothing from unsettled records");
    assert_eq!(rig.sender.status(0, H0), Status::Starting);
    rig.feed(settled(record(2, AppliedKind::Basis, SIXTEENTH, true, 54_000), a), H0);
    assert_eq!(sent(&rig.run(H0, 3 * H0)), [(Message::Start, host(48_000) + a_ns - LEAD)], "the held Start at song zero, with the measured A");

    // An unsettled Rate while held: the progression moved, so the start is held from the Rate as a
    // recovery and settled from it.
    let mut rig = Rig::new(song());
    rig.feed(unsettled(record(0, AppliedKind::Start, 0, true, 48_000), 0), H0);
    rig.feed(unsettled(record(1, AppliedKind::Rate, SIXTEENTH, true, 54_000), 0), H0);
    rig.feed(unsettled(record(2, AppliedKind::Basis, SIXTEENTH * 3 / 2, true, 57_000), 0), H0);
    assert!(rig.run(H0, 3 * H0).is_empty());
    rig.feed(settled(record(3, AppliedKind::Basis, 2 * SIXTEENTH, true, 60_000), a), H0);
    let at = host(54_000) + a_ns - LEAD;
    assert_eq!(sent(&rig.run(H0, 3 * H0)), [(Message::SongPosition(1), at), (Message::Continue, at)], "from the Rate's own record");
}
