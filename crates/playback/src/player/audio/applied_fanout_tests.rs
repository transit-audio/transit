//! The fan-out (ADR 0043 section 5, installment 1d): one publisher, two independent rings (the
//! host's ledger lane and the output worker's sender lane), each with its own bounded loss
//! accounting, observed through the real publisher, the real drain and the real transport sender:
//! multiple overflows of one lane, a dropped Stop, a gapless runtime fault and runtime replacement.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::*;
use crate::player::MidiGuardUpdate;
use crate::player::midi_out::sync::{Message, Outcome, PortConfig, Sender, Status};
use crate::timeline_map::Position;
use transit_time::TempoMap;

const H0: u64 = 1_000_000_000;

fn host(frame: u64) -> u64 {
    H0 + frame / 3 * 62_500
}

fn draft(kind: AppliedKind, playing: bool, frame: u64) -> Draft {
    Draft {
        action: None,
        kind,
        epoch: frame,
        position: Position { sample: 0, fraction: 0, denominator: 1 },
        playing,
        output_frame: frame,
        host_ns: Some(host(frame)),
        frame_fs: 0,
        span_frames: 0,
        sample_rate: 48_000,
        device_rate: 48_000,
        speed: 1000,
        looped: None,
    }
}

/// A sender with one active Song Position port, bound to `lane`'s runtime and loss.
fn sender_for(lane: &Consumer) -> Sender {
    let mut sender = Sender::new(1, 16);
    let port = sender.add_port().unwrap();
    sender.set_open(port, true);
    sender.configure(port, PortConfig { transport: true, ..PortConfig::default() });
    let request = sender.guard_request();
    sender.guard_settled(request.revision, &MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
    sender.bind(lane.runtime(), lane.watch());
    sender
}

/// Drain `lane` as the output worker does and observe each record.
fn observe(sender: &mut Sender, lane: &mut Consumer, now: u64) -> usize {
    let mut out = Vec::new();
    lane.drain(&mut out);
    for event in &out {
        sender.observe(event, &std::sync::Arc::new(TempoMap::default()), PlanGeneration::EMPTY, now);
    }
    out.len()
}

/// Dispatch everything due up to `until`, every send succeeding.
fn run(sender: &mut Sender, until: u64) -> Vec<Message> {
    let mut sent = Vec::new();
    for _ in 0..64 {
        let Some(due) = sender.next_deadline().filter(|d| *d <= until) else { break };
        sender.dispatch(due.max(1), &mut |w| {
            sent.push(w.message);
            Outcome::Sent
        });
    }
    sent
}

/// Two overflows of the sender lane, each dropping a final Stop, while the ledger lane is drained in
/// time and loses nothing: each lane counts only its own drops; the sender sends its owed Stop, does
/// not trust the records published before each drop, trusts the record after each gap, and starts
/// the receiver again only from a fresh applied Start.
#[test]
fn each_lane_counts_its_own_overflows_and_the_sender_recovers_after_each_gap() {
    let (mut publisher, mut lanes) = fan_out(1);
    publisher.settle_test();
    let mut sender = sender_for(&lanes.sender);
    let mut ledger = Vec::new();
    publisher.publish(draft(AppliedKind::Start, true, 48_000));
    assert_eq!(observe(&mut sender, &mut lanes.sender, H0), 1);
    assert_eq!(run(&mut sender, 3 * H0), [Message::Start]);

    for episode in 1..=2u64 {
        // Playing records until the sender lane is full, then the Stop that ends playback: dropped.
        let mut published = 0;
        while published < CAPACITY {
            publisher.publish(draft(AppliedKind::Basis, true, 48_000 + 3 * published as u64));
            published += 1;
            if published % 1024 == 0 {
                assert!(!lanes.ledger.drain(&mut ledger), "the ledger lane, drained in time, loses nothing");
            }
        }
        publisher.publish(draft(AppliedKind::Stop, false, 600_000));
        assert!(!lanes.ledger.drain(&mut ledger), "the ledger lane took the Stop");
        assert_eq!(lanes.ledger.dropped(), 0);
        assert_eq!(lanes.sender.dropped(), episode, "the sender lane counts only its own drops");

        let untrusted = sender.untrusted();
        assert!(observe(&mut sender, &mut lanes.sender, 4 * H0) > 0);
        assert_eq!(sender.untrusted() - untrusted, CAPACITY as u64, "records that may predate the drop are not trusted");
        assert_eq!(sender.status(0, 4 * H0), Status::Fault);
        assert_eq!(run(&mut sender, 5 * H0), [Message::Stop], "the dropped Stop still reaches the wire once");
        sender.resync(0, sender.counts(0).faults, &std::sync::Arc::new(TempoMap::default()), PlanGeneration::EMPTY, 5 * H0);
        assert!(run(&mut sender, 6 * H0).is_empty(), "no Resync from pre-drop evidence");

        // The next record follows the gap: trusted. Stopped, so Resync restarts nothing.
        publisher.publish(draft(AppliedKind::Locate, false, 700_000));
        observe(&mut sender, &mut lanes.sender, 6 * H0);
        sender.resync(0, sender.counts(0).faults, &std::sync::Arc::new(TempoMap::default()), PlanGeneration::EMPTY, 6 * H0);
        assert!(run(&mut sender, 7 * H0).is_empty(), "no Start or Continue while transit is stopped");
        assert_eq!(sender.status(0, 7 * H0), Status::Stopped, "recovered from the record after the gap");

        // A fresh applied Start runs the receiver again.
        publisher.publish(draft(AppliedKind::Start, true, 48_000 * (10 + 10 * episode)));
        observe(&mut sender, &mut lanes.sender, 7 * H0);
        assert_eq!(run(&mut sender, 40 * H0), [Message::Start]);
        assert!(!lanes.ledger.drain(&mut ledger));
    }
    assert_eq!(lanes.ledger.dropped(), 0);
    let ids: Vec<u64> = ledger.iter().map(|e| e.publication).collect();
    assert!(ids.windows(2).all(|w| w[1] == w[0] + 1), "the ledger lane saw every publication, in order, with no gap");
}

/// A runtime fault leaves no gap: both lanes report it, the sender trusts no later record of that
/// runtime (records published before the fault and still in the ring included), and only a newly
/// bound runtime's evidence is fresh; the old runtime's records drained after the replacement are
/// refused as stale.
#[test]
fn a_runtime_fault_reaches_both_lanes_and_only_a_replacement_runtime_is_trusted() {
    let (mut publisher, mut lanes) = fan_out(1);
    publisher.settle_test();
    let mut sender = sender_for(&lanes.sender);
    publisher.publish(draft(AppliedKind::Start, true, 48_000));
    observe(&mut sender, &mut lanes.sender, H0);
    assert_eq!(run(&mut sender, 3 * H0), [Message::Start]);
    publisher.publish(draft(AppliedKind::Basis, true, 60_000));
    publisher.runtime_fault();
    publisher.runtime_fault();
    assert_eq!((lanes.ledger.dropped(), lanes.sender.dropped()), (1, 1), "once per lane, for both");
    observe(&mut sender, &mut lanes.sender, 3 * H0);
    assert_eq!(sender.untrusted(), 1, "the playing record published before the fault");
    assert_eq!(run(&mut sender, 4 * H0), [Message::Stop]);
    sender.resync(0, sender.counts(0).faults, &std::sync::Arc::new(TempoMap::default()), PlanGeneration::EMPTY, 4 * H0);
    assert!(run(&mut sender, 9 * H0).is_empty());

    // Runtime replacement: a new runtime with its own lanes.
    let (mut next, mut fresh) = fan_out(2);
    next.settle_test();
    sender.bind(2, fresh.sender.watch());
    publisher.publish(draft(AppliedKind::Start, true, 96_000));
    observe(&mut sender, &mut lanes.sender, 9 * H0);
    assert_eq!(sender.stale(), 1, "the faulted runtime's late record is refused");
    next.publish(draft(AppliedKind::Start, true, 48_000 * 220));
    observe(&mut sender, &mut fresh.sender, 9 * H0);
    assert_eq!(run(&mut sender, 300 * H0), [Message::Start], "the new runtime's start recovers the port");
    assert_eq!(sender.status(0, 300 * H0), Status::Running);
}
