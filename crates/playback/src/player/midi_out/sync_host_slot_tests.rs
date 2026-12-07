#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Slots, waiting ports, open-only guard sets, per-port records and explicit Resync outcomes on
//! the output worker (ADR 0043 amendment 2026-12-07 (2), item 2, rule 6, and item 4), on the fake
//! backend with the stepped clock. No hardware MIDI is opened.
use super::super::stepped::{MidiClock, install};
use super::*;
use crate::player::applied::{AppliedKind, Lanes, Publisher, fan_out};
use crate::player::midi_out::sync::Status;
use sync_host::{ResyncRequest, ResyncResult, SyncOutput};
use transit_midi_io::fake::Fake;

const T0: u64 = 1_000_000_000;
const START: u8 = 0xfa;
const STOP: u8 = 0xfc;

fn host(frame: u64) -> u64 {
    T0 + frame / 3 * 62_500
}

fn port_of(key: &PortKey) -> MidiOutPort {
    MidiOutPort { backend: key.backend.as_str().into(), name: key.name.clone(), ordinal: key.ordinal, id: key.id.clone() }
}

fn book() -> Arc<crate::plan_bridge::MapBook> {
    let book = Arc::new(crate::plan_bridge::MapBook::default());
    book.issue(transit_mix::PlanGeneration::EMPTY, Arc::new(transit_time::TempoMap::default()), transit_mix::PlanGeneration::EMPTY);
    book
}

fn on(key: &PortKey) -> SyncOutput {
    SyncOutput { port: port_of(key), config: sync::PortConfig { transport: true, ..sync::PortConfig::default() } }
}

struct Rig {
    fake: Fake,
    clock: MidiClock,
    out: Out,
    publisher: Publisher,
}

impl Rig {
    fn new() -> Self {
        let fake = Fake::default();
        let clock = MidiClock::new(T0);
        let (mut out, _playback, _echo) = Out::new();
        {
            let _stepped = install(&clock);
            out.start(fake.io(), HostOrigin::default()).unwrap();
        }
        let (publisher, Lanes { sender, .. }) = fan_out(1);
        out.sync_bind(sender, book());
        Self { fake, clock, out, publisher }
    }

    fn serve(&mut self, outputs: Vec<SyncOutput>) {
        self.out.sync_outputs(outputs);
        self.clock.settle();
    }

    fn status(&self) -> sync_host::SyncStatus {
        self.clock.settle();
        self.out.sync_status()
    }

    fn guard(&self) -> (u64, Vec<MidiOutPort>) {
        self.status().guard.unwrap()
    }

    fn acknowledge(&mut self) {
        let (revision, _) = self.guard();
        assert!(self.out.sync_guard(self.out.sync_instance(), revision, MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() }));
        self.clock.settle();
    }

    fn hosted(&self, key: &PortKey) -> Option<Status> {
        self.status().hosted(&port_of(key)).map(|p| p.status)
    }

    fn sent(&self, key: &PortKey) -> Vec<u8> {
        self.fake.sent(key).iter().map(|m| m[0]).collect()
    }

    fn publish(&mut self, kind: AppliedKind, playing: bool, frame: u64) {
        self.publisher.publish_test(kind, 0, playing, frame, host(frame));
        self.clock.settle();
    }

    /// A Resync request as if admitted earlier and taken now (left straight in the mailbox).
    fn take_request(&mut self, key: &PortKey, worker: u64, count: u64) {
        self.out.shared.mail.lock().unwrap().resync.push(ResyncRequest { port: port_of(key), worker, count });
        self.out.shared.mail_pending.store(true, Ordering::Release);
        self.clock.settle();
    }

    fn record(&self, key: &PortKey) -> sync_host::SyncRecord {
        self.status().record(&port_of(key)).cloned().unwrap()
    }
}

/// A present port whose open fails next to a healthy one, and a configured port that is not
/// present: the healthy port's guard is acknowledged and it sends; the others stay outside the
/// guard set, are never activated, and the failed one joins the guard set (pending, then
/// acknowledged) once a retried open succeeds (the next configuration change retries it).
#[test]
fn a_port_that_fails_to_open_or_is_missing_holds_back_no_healthy_port_and_joins_when_it_opens() {
    let mut rig = Rig::new();
    let healthy = rig.fake.add_output("Healthy");
    let refused = rig.fake.add_output("Refused");
    let missing = PortKey { name: "Missing".into(), ..healthy.clone() };
    let missing = PortKey { id: String::new(), ..missing };
    rig.fake.refuse_output(&refused, true);
    rig.serve(vec![on(&healthy), on(&refused), on(&missing)]);
    assert_eq!(rig.guard().1, [port_of(&healthy)], "only the open port is guarded");
    let status = rig.status();
    assert_eq!(status.hosted(&port_of(&refused)).map(|p| p.open), Some(Some(sync_host::OpenState::Failed)));
    assert_eq!(status.hosted(&port_of(&missing)).map(|p| p.open), Some(None));
    rig.acknowledge();
    assert_eq!(
        (rig.hosted(&healthy), rig.hosted(&refused), rig.hosted(&missing)),
        (Some(Status::Stopped), Some(Status::GuardPending), Some(Status::GuardPending))
    );
    rig.publish(AppliedKind::Start, true, 48_000);
    rig.clock.step_to(host(48_000));
    assert_eq!((rig.sent(&healthy), rig.sent(&refused)), (vec![START], vec![]), "the healthy port sends; the refused one never");
    // The open succeeds at the next retry (a configuration change): a new revision, pending.
    rig.fake.refuse_output(&refused, false);
    let (before, _) = rig.guard();
    rig.serve(vec![on(&healthy), on(&refused), SyncOutput { config: sync::PortConfig { output_delay_ms: 1.0, ..on(&missing).config }, ..on(&missing) }]);
    let (after, sending) = rig.guard();
    assert!(after > before);
    assert_eq!(sending, [port_of(&healthy), port_of(&refused)]);
    assert_eq!(rig.hosted(&refused), Some(Status::GuardPending), "pending until acknowledged");
    rig.acknowledge();
    assert_eq!(rig.hosted(&refused), Some(Status::Stopped), "it starts at the next applied start");
}

/// Sixteen slots: a seventeenth served port waits (not hosted, not in the status) while a removed
/// port's owed Stop holds the last slot, and is hosted as soon as that Stop was sent; it is never
/// skipped.
#[test]
fn a_port_waits_for_a_slot_held_by_a_removed_ports_owed_stop_and_is_hosted_when_it_frees() {
    let mut rig = Rig::new();
    let keys: Vec<PortKey> = (0..sync_host::SYNC_PORTS).map(|i| rig.fake.add_output(&format!("Out {i}"))).collect();
    let extra = rig.fake.add_output("Replacement");
    rig.serve(keys.iter().map(on).collect());
    rig.acknowledge();
    rig.publish(AppliedKind::Start, true, 48_000);
    rig.clock.step_to(host(48_000));
    assert_eq!(rig.sent(&keys[15]), [START]);
    // A Stop applied at a later boundary: queued, not yet due.
    rig.publish(AppliedKind::Stop, false, 96_000);
    let mut next: Vec<SyncOutput> = keys[..15].iter().map(on).collect();
    next.push(on(&extra));
    rig.serve(next);
    assert_eq!(rig.hosted(&keys[15]), Some(Status::Off), "draining its owed Stop: it keeps its slot");
    assert_eq!(rig.hosted(&extra), None, "no free slot: waiting, not hosted");
    rig.clock.step_to(host(96_000));
    assert_eq!(rig.sent(&keys[15]), [START, STOP]);
    assert_eq!(rig.hosted(&keys[15]), None, "freed once its Stop was sent");
    assert_eq!(rig.hosted(&extra), Some(Status::GuardPending), "hosted in the freed slot, pending its guard");
    rig.acknowledge();
    assert_eq!(rig.hosted(&extra), Some(Status::Stopped));
}

/// Slot reuse with stale requests and fault records outside the slots: A's fault, A switched off
/// (its slot freed) and reused by B, B faulted; a request for A's fault taken then is `inactive`
/// for A (A is not hosted) and leaves B's fault alone; A switched on again is hosted in another
/// slot with its record (the same unresolved identity), a request with that count recovers it, and
/// A's next fault never repeats a count.
#[test]
fn fault_records_name_the_port_not_the_slot_and_a_request_for_another_port_never_touches_the_slot() {
    let mut rig = Rig::new();
    let a = rig.fake.add_output("A");
    let b = rig.fake.add_output("B");
    rig.serve(vec![on(&a)]);
    rig.acknowledge();
    rig.publish(AppliedKind::Start, true, 48_000);
    rig.clock.step_to(host(48_000));
    // Runtime 1 faults: A faulted, its sticky Stop sent.
    rig.publisher.fault_test();
    rig.clock.step_to(host(48_000) + 1);
    assert_eq!(rig.sent(&a), [START, STOP]);
    let instance = rig.out.sync_instance();
    let fault_a = rig.record(&a);
    assert!(fault_a.unresolved && fault_a.faults == 1);
    // A off (owing nothing now: its Stop was its last message): freed; B takes the slot.
    rig.serve(vec![on(&b)]);
    assert_eq!(rig.hosted(&a), None);
    assert_eq!(rig.hosted(&b), Some(Status::GuardPending));
    rig.acknowledge();
    let (mut next, lanes) = fan_out(2);
    rig.out.sync_bind(lanes.sender, book());
    rig.clock.settle();
    next.publish_test(AppliedKind::Start, 0, true, 96_000, host(96_000));
    rig.clock.step_to(host(96_000));
    next.fault_test();
    rig.clock.step_to(host(96_000) + 1);
    let fault_b = rig.record(&b);
    assert!(fault_b.unresolved && fault_b.faults == 1, "{fault_b:?}");
    // The request for A's fault, taken now.
    rig.take_request(&a, instance, 1);
    assert_eq!(rig.record(&a).last_resync.map(|r| (r.count, r.result)), Some((1, ResyncResult::Inactive)), "A is not hosted");
    assert_eq!(rig.record(&b), fault_b, "B's fault untouched");
    // A on again: hosted in another slot with its unresolved fault.
    rig.serve(vec![on(&b), on(&a)]);
    rig.acknowledge();
    assert_eq!(rig.hosted(&a), Some(Status::Fault), "shown again with the same identity");
    assert_eq!(rig.record(&a).faults, 1);
    assert_eq!(rig.sent(&a), [START, STOP], "its last message was a Stop: none owed");
    rig.take_request(&a, instance + 1, 1);
    assert_eq!(rig.record(&a).last_resync.map(|r| r.result), Some(ResyncResult::Stale), "another worker's request");
    rig.take_request(&a, instance, 1);
    assert_eq!(rig.record(&a).last_resync.map(|r| r.result), Some(ResyncResult::Uncertain), "runtime 2 faulted: no evidence");
    // A fresh runtime, nothing published: stopped, trustworthy.
    let (_third, lanes) = fan_out(3);
    rig.out.sync_bind(lanes.sender, book());
    rig.clock.settle();
    rig.take_request(&a, instance, 1);
    assert_eq!(rig.record(&a).last_resync.map(|r| r.result), Some(ResyncResult::Recovered));
    assert!(!rig.record(&a).unresolved, "recovered: resolved");
    rig.take_request(&a, instance, 1);
    assert_eq!(rig.record(&a).last_resync.map(|r| r.result), Some(ResyncResult::Stale), "a fault already recovered");
    assert_eq!(rig.record(&b).last_resync, None);
}

/// A real-time render's admission cancels an admitted, untaken request: the worker publishes it
/// stale and sends nothing.
#[test]
fn render_admission_cancels_untaken_resync_requests_and_the_worker_publishes_them_stale() {
    let mut rig = Rig::new();
    let a = rig.fake.add_output("A");
    rig.serve(vec![on(&a)]);
    rig.acknowledge();
    rig.publish(AppliedKind::Start, true, 48_000);
    rig.clock.step_to(host(48_000));
    rig.publisher.fault_test();
    rig.clock.step_to(host(48_000) + 1);
    let instance = rig.out.sync_instance();
    rig.out.shared.stall.store(true, Ordering::Release);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !rig.out.shared.stalled.load(Ordering::Acquire) {
        assert!(Instant::now() < deadline, "the worker was not held");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(rig.out.sync_resync(port_of(&a), instance, 1), sync_host::ResyncAdmission::Admitted);
    assert_eq!(rig.out.sync_cancel_resyncs(), 1);
    rig.out.shared.stall.store(false, Ordering::Release);
    rig.clock.settle();
    assert_eq!(rig.record(&a).last_resync.map(|r| (r.worker, r.count, r.result)), Some((instance, 1, ResyncResult::Stale)));
    assert!(rig.record(&a).unresolved, "nothing recovered");
    assert_eq!(rig.sent(&a), [START, STOP], "nothing sent");
}

/// A publication loss reported before the worker takes a request (between the admission checks and
/// the comparison, in the same pass): the loss observed inside the Resync call faults the port
/// again (a new count), the request for the older count is stale, causes no further generation
/// change and sends nothing, and the newer fault stays unresolved.
#[test]
fn a_loss_observed_before_the_comparison_makes_the_request_stale_and_leaves_the_newer_fault() {
    let mut rig = Rig::new();
    let a = rig.fake.add_output("A");
    rig.serve(vec![on(&a)]);
    rig.acknowledge();
    rig.publish(AppliedKind::Start, true, 48_000);
    rig.clock.step_to(host(48_000));
    // A first loss: an overflow while the worker is held.
    let overflow = |rig: &mut Rig, from: u64| {
        rig.out.shared.stall.store(true, Ordering::Release);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !rig.out.shared.stalled.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "the worker was not held");
            std::thread::sleep(Duration::from_millis(1));
        }
        for i in 0..=crate::player::applied::CAPACITY as u64 {
            rig.publisher.publish_test(AppliedKind::Basis, 0, true, from + 3 * i, host(from + 3 * i));
        }
    };
    overflow(&mut rig, 48_000);
    rig.out.shared.stall.store(false, Ordering::Release);
    rig.clock.step_to(host(60_000));
    let first = rig.record(&a);
    assert!(first.unresolved && first.faults == 1, "{first:?}");
    let wire = rig.sent(&a);
    // A second loss reported, then the request for the first fault, taken in one pass.
    overflow(&mut rig, 300_000);
    rig.out.shared.mail.lock().unwrap().resync.push(ResyncRequest { port: port_of(&a), worker: rig.out.sync_instance(), count: 1 });
    rig.out.shared.mail_pending.store(true, Ordering::Release);
    rig.out.shared.stall.store(false, Ordering::Release);
    rig.clock.settle();
    let after = rig.record(&a);
    assert_eq!(after.faults, 2, "the loss observed inside the Resync call is a new fault");
    assert!(after.unresolved, "the newer fault is left unresolved");
    assert_eq!(after.last_resync.map(|r| (r.count, r.result)), Some((1, ResyncResult::Stale)));
    assert_eq!(rig.sent(&a), wire, "no recovery message");
}
