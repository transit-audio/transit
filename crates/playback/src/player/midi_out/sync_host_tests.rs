#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The transport sender hosted on the output worker (ADR 0043 section 5, installment 1d), on the
//! fake backend with the stepped clock: the guard gates the first send, sync ports open with no
//! track, a dropped Stop and a runtime fault reach the wire through the real fan-out lane, a queued
//! pre-fault Start never goes out, Resync after a fault restarts nothing, runtime replacement,
//! deactivation with a positive output delay draining across two ports (and off-to-on during the
//! drain), each relinquished port moving the guard revision. No hardware MIDI is opened.
use super::super::stepped::{MidiClock, install};
use super::*;
use crate::player::applied::{self, AppliedKind, CAPACITY, Lanes, Publisher, fan_out};
use crate::player::midi_out::sync::Status;
use transit_midi_io::fake::Fake;

const T0: u64 = 1_000_000_000;
/// The preparation lead at 120 BPM: one tick period, rounded up.
const LEAD: u64 = 20_833_334;
const START: u8 = 0xfa;
const STOP: u8 = 0xfc;

/// The host time presenting output frame `frame` at 48 kHz (a multiple of 3, so it is exact).
fn host(frame: u64) -> u64 {
    T0 + frame / 3 * 62_500
}

fn until(what: &str, mut ready: impl FnMut() -> bool) {
    // timing: stall-bound ten seconds catches a stuck output thread; success always requires the named state
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "MIDI output thread did not reach: {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn port_of(key: &PortKey) -> MidiOutPort {
    MidiOutPort { backend: key.backend.as_str().into(), name: key.name.clone(), ordinal: key.ordinal, id: key.id.clone() }
}

/// A map book holding the default map for the empty plan, as the plan bridge writes it.
fn book() -> Arc<crate::plan_bridge::MapBook> {
    let book = Arc::new(crate::plan_bridge::MapBook::default());
    book.issue(transit_mix::PlanGeneration::EMPTY, Arc::new(transit_time::TempoMap::default()), transit_mix::PlanGeneration::EMPTY);
    book
}

fn transport(delay_ms: f64) -> sync::PortConfig {
    sync::PortConfig { transport: true, output_delay_ms: delay_ms, ..sync::PortConfig::default() }
}

struct Rig {
    fake: Fake,
    keys: Vec<PortKey>,
    clock: MidiClock,
    out: Out,
    publisher: Publisher,
    ledger: applied::Consumer,
}

impl Rig {
    /// The output thread with no track destination, the sync outputs `delays` (one fake port each,
    /// Transport on), bound to runtime 1's sender lane, with the default map for the empty plan.
    fn new(delays: &[f64]) -> Self {
        let fake = Fake::default();
        let keys: Vec<PortKey> = (0..delays.len()).map(|i| fake.add_output(&format!("Sync OUT {i}"))).collect();
        let clock = MidiClock::new(T0);
        let (mut out, _playback, _echo) = Out::new();
        {
            let _stepped = install(&clock);
            out.start(fake.io(), HostOrigin::default()).unwrap();
        }
        let (publisher, Lanes { ledger, sender }) = fan_out(1);
        out.sync_bind(sender, book());
        out.sync_outputs(
            keys.iter().zip(delays).map(|(key, &delay)| sync_host::SyncOutput { port: port_of(key), config: transport(delay) }).collect(),
        );
        let rig = Self { fake, keys, clock, out, publisher, ledger };
        rig.clock.settle();
        rig
    }

    fn status(&self) -> sync_host::SyncStatus {
        self.clock.settle();
        self.out.sync_status()
    }

    /// Acknowledge the guard request the worker published, as control does after the Player's
    /// acknowledged guard-and-cutoff update.
    fn acknowledge(&mut self) -> u64 {
        let (revision, sending) = self.status().guard.unwrap();
        assert_eq!(sending.len(), sending.iter().filter(|p| self.keys.iter().any(|k| port_of(k) == **p)).count());
        let instance = self.out.sync_instance();
        assert!(self.out.sync_guard(instance, revision, MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() }));
        self.clock.settle();
        revision
    }

    /// An explicit Resync of port `port` for its current fault identity, as control requests it.
    fn resync(&mut self, port: usize) -> sync_host::ResyncAdmission {
        let status = self.status();
        let key = port_of(&self.keys[port]);
        let count = status.record(&key).map_or(0, |r| r.faults);
        let admission = self.out.sync_resync(key, status.instance, count);
        self.clock.settle();
        admission
    }

    fn statuses(&self) -> Vec<Status> {
        self.status().ports.iter().map(|p| p.status).collect()
    }

    fn sent(&self, port: usize) -> Vec<u8> {
        self.fake.sent(&self.keys[port]).iter().map(|m| m[0]).collect()
    }

    fn publish(&mut self, kind: AppliedKind, playing: bool, frame: u64) {
        self.publisher.publish_test(kind, 0, playing, frame, host(frame));
        self.clock.settle();
    }
}

/// Sync ports open with no track; nothing is sent while the guard is pending, even when a start is
/// applied; once acknowledged, the next applied start goes out at its deadline, not before.
#[test]
fn the_first_send_follows_the_acknowledged_guard_on_a_port_opened_for_sync_alone() {
    let mut rig = Rig::new(&[0.0]);
    assert_eq!(rig.statuses(), [Status::GuardPending]);
    rig.publish(AppliedKind::Start, true, 48_000);
    rig.clock.step_to(host(48_000) + 1);
    assert!(rig.sent(0).is_empty(), "nothing before the guard is acknowledged");
    rig.acknowledge();
    rig.publish(AppliedKind::Start, true, 96_000);
    rig.clock.step_to(host(96_000) - LEAD - 1);
    assert!(rig.sent(0).is_empty(), "not before its deadline");
    rig.clock.step_to(host(96_000) - LEAD);
    assert_eq!(rig.sent(0), [START], "sent on the port the worker opened for sync alone");
    assert_eq!(rig.statuses(), [Status::Running]);
}

/// The sender lane overflows while the worker is held away from it, dropping the Stop that ended
/// playback: the worker faults the port at its next pass and sends the owed Stop; the records that
/// may predate the drop are not trusted; a Resync from them restarts nothing; the record after the
/// gap is trusted and a fresh start runs the receiver again. The ledger lane is independent.
#[test]
fn a_stop_dropped_by_the_sender_lane_still_reaches_the_wire_and_resync_restarts_nothing() {
    let mut rig = Rig::new(&[0.0]);
    rig.acknowledge();
    rig.publish(AppliedKind::Start, true, 48_000);
    rig.clock.step_to(host(48_000));
    assert_eq!(rig.sent(0), [START]);
    rig.out.shared.stall.store(true, Ordering::Release);
    until("the worker is held", || rig.out.shared.stalled.load(Ordering::Acquire));
    let mut ledger = Vec::new();
    for i in 0..CAPACITY as u64 {
        rig.publisher.publish_test(AppliedKind::Basis, 0, true, 48_000 + 3 * i, host(48_000 + 3 * i));
        if i % 1000 == 999 {
            rig.ledger.drain(&mut ledger);
        }
    }
    rig.publisher.publish_test(AppliedKind::Stop, 0, false, 96_000, host(96_000));
    assert!(!rig.ledger.drain(&mut ledger), "the ledger lane lost nothing");
    rig.out.shared.stall.store(false, Ordering::Release);
    rig.clock.step_to(host(96_000));
    assert_eq!(rig.sent(0), [START, STOP], "the dropped Stop's owed Stop");
    let status = rig.status();
    assert_eq!((status.ports[0].status, status.untrusted), (Status::Fault, CAPACITY as u64));
    rig.resync(0);
    rig.clock.step_to(host(192_000));
    assert_eq!(rig.sent(0), [START, STOP], "no Resync from records that may predate the drop");
    rig.publish(AppliedKind::Locate, false, 192_000);
    rig.publish(AppliedKind::Start, true, 240_000);
    rig.clock.step_to(host(240_000));
    assert_eq!(rig.sent(0), [START, STOP, START]);
}

/// A Start queued for a later deadline, then the runtime faults: the queued Start never goes out
/// (nor a Stop: the receiver was never started, ADR 0043 amendment 2026-12-10, point 10), Resync
/// restarts nothing, later records of that runtime are not trusted;
/// a replacement runtime bound with its own lane is followed, its start runs the receiver.
#[test]
fn a_runtime_fault_cancels_a_queued_start_and_only_a_replacement_runtime_restarts() {
    let mut rig = Rig::new(&[0.0]);
    rig.acknowledge();
    rig.publish(AppliedKind::Start, true, 48_000);
    assert_eq!(rig.statuses(), [Status::Starting]);
    rig.publisher.fault_test();
    rig.clock.step_to(host(48_000));
    assert!(rig.sent(0).is_empty(), "the queued pre-fault Start never went out, and no Stop");
    rig.resync(0);
    rig.publish(AppliedKind::Start, true, 96_000);
    rig.clock.step_to(host(96_000));
    assert!(rig.sent(0).is_empty(), "nothing restarts from the faulted runtime");
    let (mut next, lanes) = fan_out(2);
    rig.out.sync_bind(lanes.sender, book());
    rig.clock.settle();
    next.publish_test(AppliedKind::Start, 0, true, 144_000, host(144_000));
    rig.clock.step_to(host(144_000));
    assert_eq!(rig.sent(0), [START]);
    assert_eq!(rig.status().runtime, Some(2));
}

/// Two running ports, one with +500 ms output delay; a local Stop applies; both are switched off
/// before their Stops are due. Each keeps its place in the guard request until its own Stop went
/// (the delayed one 500 ms later), each relinquishment moves the guard revision; a port switched
/// back on while draining stays active under the guard it never left.
#[test]
fn deactivation_drains_each_ports_owed_stop_before_its_guard_is_relinquished() {
    let mut rig = Rig::new(&[500.0, 0.0, 0.0]);
    let revision = rig.acknowledge();
    rig.publish(AppliedKind::Start, true, 48_000);
    rig.clock.step_to(host(48_000) + 500_000_000);
    assert_eq!((rig.sent(0), rig.sent(1), rig.sent(2)), (vec![START], vec![START], vec![START]));
    rig.publish(AppliedKind::Stop, false, 96_000);
    let ports: Vec<MidiOutPort> = rig.keys.iter().map(port_of).collect();
    let off =
        |port: &MidiOutPort, on: bool| sync_host::SyncOutput { port: port.clone(), config: sync::PortConfig { transport: on, ..transport(0.0) } };
    // All three off; the third back on while it drains.
    rig.out.sync_outputs(vec![off(&ports[0], false), off(&ports[1], false), off(&ports[2], false)]);
    rig.clock.settle();
    rig.out.sync_outputs(vec![off(&ports[0], false), off(&ports[1], false), off(&ports[2], true)]);
    let (same, sending) = rig.status().guard.unwrap();
    assert_eq!((same, sending.len()), (revision, 3), "nothing relinquished before the Stops went");
    rig.clock.step_to(host(96_000));
    assert_eq!((rig.sent(0), rig.sent(1), rig.sent(2)), (vec![START], vec![START, STOP], vec![START, STOP]));
    let (after_one, sending) = rig.status().guard.unwrap();
    assert_eq!((after_one, sending), (revision + 1, vec![ports[0].clone(), ports[2].clone()]), "the undelayed port relinquished");
    rig.clock.step_to(host(96_000) + 500_000_000 - 1);
    assert_eq!(rig.sent(0), [START], "the delayed Stop is not early");
    rig.clock.step_to(host(96_000) + 500_000_000);
    assert_eq!(rig.sent(0), [START, STOP]);
    let (after_two, sending) = rig.status().guard.unwrap();
    assert_eq!((after_two, sending), (revision + 2, vec![ports[2].clone()]), "the third stayed active");
    assert_eq!(rig.statuses(), [Status::Stopped], "the relinquished ports freed their slots (ADR 0043 amendment 2026-12-07 (2))");
}

/// An output thread on `fake` reading `clock`, following runtime `runtime`'s sender lane with the
/// default map, with `key` as its one sync output (Transport on).
fn worker(fake: &Fake, clock: &MidiClock, key: &PortKey, runtime: u64) -> (Out, Publisher) {
    let (mut out, _playback, _echo) = Out::new();
    {
        let _stepped = install(clock);
        out.start(fake.io(), HostOrigin::default()).unwrap();
    }
    let (publisher, Lanes { sender, .. }) = fan_out(runtime);
    out.sync_bind(sender, book());
    out.sync_outputs(vec![sync_host::SyncOutput { port: port_of(key), config: transport(0.0) }]);
    clock.settle();
    (out, publisher)
}

/// Acknowledge the guard request `out`'s worker published.
fn acknowledge(out: &mut Out, clock: &MidiClock) {
    clock.settle();
    let (revision, _) = out.sync_status().guard.unwrap();
    assert!(out.sync_guard(out.sync_instance(), revision, MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() }));
    clock.settle();
}

/// The part 1 review's finding 5, with two actual worker instances on one fake device: the old
/// worker started the receiver, then stalls (as in a driver) past its drop timeout and is retired;
/// its successor on the same output inherits the running receiver with the port's lease and stops
/// it before its own Start; when the old worker resumes and exits, its exit Stop does not go out
/// after the successor's Start (nor anything else: a transport byte names no channel).
#[test]
fn a_retired_workers_exit_stop_never_follows_its_successors_start() {
    let fake = Fake::default();
    let key = fake.add_output("Sync OUT");
    retire_then_replace(&fake, &key, &key, &key);
}

/// Round 2 review finding 1: the lease is the endpoint the opened handle resolved to, not the key
/// a worker requested. The old worker names the endpoint by its id with a stale name, its successor
/// by a legacy id-less key that resolves to the same identified endpoint: one lease, so the
/// successor inherits and stops the running receiver, and the old worker's exit Stop never follows
/// the successor's Start (negative control: leases keyed by the requested identity gave each worker
/// its own lease, and the wire ended Start, Start, Stop).
#[test]
fn one_endpoint_requested_by_a_stale_name_and_by_a_legacy_key_is_one_lease() {
    let fake = Fake::default();
    let endpoint = fake.add_output_with_id("New", "usb-x");
    let stale = PortKey { name: "Old".into(), ..endpoint.clone() };
    let legacy = PortKey { id: String::new(), ..endpoint.clone() };
    retire_then_replace(&fake, &stale, &legacy, &endpoint);
}

/// Round 2 review finding 1, the inverse: an identified endpoint and an anonymous endpoint with the
/// same name and ordinal are two devices, so two live workers each hold their own lease and each
/// starts its receiver (negative control: matched by name and ordinal whenever either id was
/// empty, they shared one lease and the second worker stayed pending, sending nothing).
#[test]
fn an_identified_and_an_anonymous_endpoint_with_one_name_are_two_leases() {
    let fake = Fake::default();
    let identified = fake.add_output("Keys");
    let anonymous = fake.add_output_anonymous("Keys");
    assert!(anonymous.id.is_empty() && anonymous.name == identified.name && anonymous.ordinal == identified.ordinal);
    let first_clock = MidiClock::new(T0);
    let (mut first, mut first_publisher) = worker(&fake, &first_clock, &identified, 1);
    acknowledge(&mut first, &first_clock);
    let second_clock = MidiClock::new(T0);
    let (mut second, mut second_publisher) = worker(&fake, &second_clock, &anonymous, 2);
    acknowledge(&mut second, &second_clock);
    first_publisher.publish_test(AppliedKind::Start, 0, true, 48_000, host(48_000));
    first_clock.step_to(host(48_000));
    second_publisher.publish_test(AppliedKind::Start, 0, true, 48_000, host(48_000));
    second_clock.step_to(host(48_000));
    let sent = |key: &PortKey| fake.sent(key).iter().map(|m| m[0]).collect::<Vec<u8>>();
    assert_eq!((sent(&identified), sent(&anonymous)), (vec![START], vec![START]), "each endpoint started by its own worker");
    assert_eq!(second.sync_status().ports[0].status, Status::Running);
    assert_eq!(first.sync_status().ports[0].status, Status::Running);
}

/// Round 2 review item 0d: a worker stuck inside a driver send holds its lease. A successor's
/// claim does not wait and does not take it: the successor stays pending and sends nothing (fail
/// closed). Once the send returns, the retired worker's exit Stop goes out under the lease it still
/// holds and releases it; the successor then claims it (the receiver known stopped: no inherited
/// Stop) and starts the receiver (negative control: a claim that ignored a lease locked by a send
/// let the successor start while the old Start was still inside the driver).
#[test]
fn a_successor_never_claims_a_lease_held_by_a_send_inside_the_driver() {
    let fake = Fake::default();
    let key = fake.add_output("Sync OUT");
    let sent = || fake.sent(&key).iter().map(|m| m[0]).collect::<Vec<u8>>();
    let old_clock = MidiClock::new(T0);
    let (mut old, mut old_publisher) = worker(&fake, &old_clock, &key, 1);
    acknowledge(&mut old, &old_clock);
    fake.hold_sends(true);
    old_publisher.publish_test(AppliedKind::Start, 0, true, 48_000, host(48_000));
    // No settle: the pass that sends the Start is stuck inside the driver.
    old_clock.set(host(48_000));
    until("the old worker is inside its Start send", || fake.sends_waiting() == 1);
    let old_shared = Arc::clone(&old.shared);
    drop(old);
    assert!(!old_shared.finished.load(Ordering::Acquire), "the old worker is still inside the driver past the drop timeout");

    let new_clock = MidiClock::new(host(48_000));
    let (mut new, mut new_publisher) = worker(&fake, &new_clock, &key, 2);
    acknowledge(&mut new, &new_clock);
    new_clock.settle();
    assert_eq!(new.sync_status().ports[0].status, Status::GuardPending, "the lease is held by the send: pending");
    assert!(sent().is_empty() && fake.sends_waiting() == 1, "nothing from the successor");

    fake.hold_sends(false);
    until("the old worker exits", || old_shared.finished.load(Ordering::Acquire));
    assert_eq!(sent(), [START, STOP], "the held Start, then the retired worker's exit Stop under its lease");
    new_clock.settle();
    assert_eq!(new.sync_status().ports[0].status, Status::Stopped, "claimed after the release, nothing inherited");
    new_publisher.publish_test(AppliedKind::Start, 0, true, 96_000, host(96_000));
    new_clock.step_to(host(96_000));
    assert_eq!(sent(), [START, STOP, START]);
}

/// The two-worker sequence: the old worker (requesting `old_key`) starts the receiver, stalls
/// outside a send past its drop timeout and is retired; its successor (requesting `new_key`)
/// inherits the running receiver, stops it before its own Start; the old worker resumes and exits
/// with nothing more on the wire (read through `wire`).
fn retire_then_replace(fake: &Fake, old_key: &PortKey, new_key: &PortKey, wire: &PortKey) {
    let key = wire;
    let sent = || fake.sent(key).iter().map(|m| m[0]).collect::<Vec<u8>>();
    let old_clock = MidiClock::new(T0);
    let (mut old, mut old_publisher) = worker(fake, &old_clock, old_key, 1);
    acknowledge(&mut old, &old_clock);
    old_publisher.publish_test(AppliedKind::Start, 0, true, 48_000, host(48_000));
    old_clock.step_to(host(48_000));
    assert_eq!(sent(), [START]);

    let old_shared = Arc::clone(&old.shared);
    old_shared.stall.store(true, Ordering::Release);
    until("the old worker is held", || old_shared.stalled.load(Ordering::Acquire));
    // Retired: the drop waits its bound, then lets the stuck thread go.
    drop(old);
    assert!(!old_shared.finished.load(Ordering::Acquire), "the old worker is still stuck past the drop timeout");

    let new_clock = MidiClock::new(host(48_000));
    let (mut new, mut new_publisher) = worker(fake, &new_clock, new_key, 2);
    acknowledge(&mut new, &new_clock);
    assert_eq!(sent(), [START, STOP], "the successor inherited the running receiver: its Stop first");
    new_publisher.publish_test(AppliedKind::Start, 0, true, 96_000, host(96_000));
    new_clock.step_to(host(96_000));
    assert_eq!(sent(), [START, STOP, START]);

    old_shared.stall.store(false, Ordering::Release);
    until("the old worker exits", || old_shared.finished.load(Ordering::Acquire));
    new_clock.settle();
    assert_eq!(sent(), [START, STOP, START], "no exit Stop of the retired worker after the successor's Start");
    assert_eq!(new.sync_status().ports[0].status, Status::Running);
}

/// The part 1 review's finding 6: with the control queue full (the worker held away from it), the
/// guard outcome and a binding are still delivered: retained, taken at the worker's next pass. The
/// port activates and the next applied start goes out.
#[test]
fn guard_outcomes_and_bindings_are_never_lost_to_a_full_control_queue() {
    let mut rig = Rig::new(&[0.0]);
    let (revision, _) = rig.status().guard.unwrap();
    rig.out.shared.stall.store(true, Ordering::Release);
    until("the worker is held", || rig.out.shared.stalled.load(Ordering::Acquire));
    let mut queued = 0;
    while rig.out.control.try_send(Control::Panic).is_ok() {
        queued += 1;
    }
    assert!(queued > 0 && rig.out.control.try_send(Control::Panic).is_err(), "the control queue is full");
    let instance = rig.out.sync_instance();
    assert!(rig.out.sync_guard(instance, revision, MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() }));
    let (mut next, lanes) = fan_out(2);
    rig.out.sync_bind(lanes.sender, book());
    rig.out.shared.stall.store(false, Ordering::Release);
    rig.clock.settle();
    let status = rig.status();
    assert_eq!((status.ports[0].status, status.runtime), (Status::Stopped, Some(2)), "acknowledged and bound");
    next.publish_test(AppliedKind::Start, 0, true, 48_000, host(48_000));
    rig.clock.step_to(host(48_000));
    assert_eq!(rig.sent(0), [START]);
}

/// The part 1 review's finding 7: the book keeps the still-active plan's map while eight newer plans
/// are issued (none adopted), so a record of that plan, arriving with no control message at all,
/// is scheduled with its own map (a 90 BPM sixteenth here, not the default 120 BPM); a plan the book
/// no longer keeps fails closed.
#[test]
fn a_still_active_plans_map_survives_eight_newer_plans_and_an_evicted_one_fails_closed() {
    use transit_mix::PlanGeneration;
    let fake = Fake::default();
    let key = fake.add_output("Sync OUT");
    let clock = MidiClock::new(T0);
    let (mut out, _playback, _echo) = Out::new();
    {
        let _stepped = install(&clock);
        out.start(fake.io(), HostOrigin::default()).unwrap();
    }
    let book = Arc::new(crate::plan_bridge::MapBook::default());
    let active = PlanGeneration::from_raw(1);
    let slow = transit_time::TempoMap::new(90.0, 4, 4).unwrap();
    book.issue(PlanGeneration::from_raw(0), Arc::new(transit_time::TempoMap::default()), PlanGeneration::from_raw(0));
    book.issue(active, Arc::new(slow), active);
    for g in 2..=9 {
        book.issue(PlanGeneration::from_raw(g), Arc::new(transit_time::TempoMap::default()), active);
    }
    assert!(book.get(active).is_some() && book.get(PlanGeneration::from_raw(0)).is_none(), "the active plan kept, an older one evicted");
    let (mut publisher, Lanes { sender, .. }) = fan_out(1);
    out.sync_bind(sender, Arc::clone(&book));
    out.sync_outputs(vec![sync_host::SyncOutput { port: port_of(&key), config: transport(0.0) }]);
    acknowledge(&mut out, &clock);
    publisher.set_plan_test(active);
    // Sixteenth 1 at 90 BPM: 8000 samples; the anchor presents it at output frame 48 000.
    publisher.publish_test(AppliedKind::Start, 8_000, true, 48_000, host(48_000));
    clock.settle();
    clock.step_to(host(48_000));
    assert_eq!(fake.sent(&key), [vec![0xf2, 1, 0], vec![0xfb]], "SPP 1 and Continue: the active plan's own map");
    assert_eq!(out.sync_status().ports[0].status, Status::Running);

    publisher.publish_test(AppliedKind::Stop, 8_000, false, 96_000, host(96_000));
    clock.step_to(host(96_000));
    publisher.set_plan_test(PlanGeneration::from_raw(0));
    publisher.publish_test(AppliedKind::Start, 0, true, 144_000, host(144_000));
    clock.step_to(host(144_000));
    assert_eq!(out.sync_status().ports[0].status, Status::Fault, "no map for an evicted plan: faulted, nothing scheduled");
    assert_eq!(fake.sent(&key).iter().map(|m| m[0]).collect::<Vec<_>>(), [0xf2, 0xfb, STOP], "nothing started without its map");
}

/// Round 2 review item 0c: the Resync mailbox is bounded whatever control asks for: only a port
/// of the configuration the worker accepted is left, one entry per port, at most `SYNC_PORTS`
/// (negative control: with every request kept, the held worker's mailbox grew past the bound).
#[test]
fn the_resync_mailbox_keeps_only_configured_ports_and_at_most_one_workers_ports() {
    let mut rig = Rig::new(&[0.0]);
    rig.out.shared.stall.store(true, Ordering::Release);
    until("the worker is held", || rig.out.shared.stalled.load(Ordering::Acquire));
    let port = |i: usize| MidiOutPort { backend: "fake".into(), name: format!("Many {i}"), ordinal: 0, id: String::new() };
    let many: Vec<_> = (0..sync_host::SYNC_PORTS + 4).map(|i| sync_host::SyncOutput { port: port(i), config: sync::PortConfig::default() }).collect();
    rig.out.sync_outputs(many);
    let admitted = sync_host::ResyncAdmission::Admitted;
    let instance = rig.out.sync_instance();
    assert_eq!(
        rig.out.sync_resync(port_of(&rig.keys[0]), instance, 1),
        sync_host::ResyncAdmission::NotServed,
        "a port the configuration no longer names"
    );
    assert_eq!(rig.out.sync_resync(port(999), instance, 1), sync_host::ResyncAdmission::NotServed, "an unknown port");
    let left = (0..sync_host::SYNC_PORTS + 4).filter(|&i| rig.out.sync_resync(port(i), instance, 1) == admitted).count();
    assert_eq!(left, sync_host::SYNC_PORTS);
    assert_eq!(rig.out.sync_resync(port(sync_host::SYNC_PORTS), instance, 1), sync_host::ResyncAdmission::MailboxFull);
    assert_eq!(rig.out.sync_resync(port(0), instance, 2), admitted, "a port already waiting is still left (once, the newest identity)");
    assert_eq!(rig.out.shared.mail.lock().unwrap().resync.len(), sync_host::SYNC_PORTS);
    rig.out.shared.stall.store(false, Ordering::Release);
    rig.clock.settle();
    assert!(rig.out.shared.mail.lock().unwrap().resync.is_empty(), "the worker took them");
}

/// Stopped SPP through the worker (ADR 0043 section 5, installment 1d part 3): the host's stopped
/// position reaches the worker through its mailbox and goes out at once on a confirmed stopped
/// receiver; a revision already handed over is not handed over again; once the receiver runs, a
/// later stopped publication sends nothing (negative control: with nothing left in the mailbox,
/// no SPP reached the wire).
#[test]
fn the_hosts_stopped_position_reaches_the_wire_only_while_the_receiver_is_stopped() {
    use super::sync::StoppedLocate;
    let mut rig = Rig::new(&[0.0]);
    rig.acknowledge();
    rig.out.sync_stopped(StoppedLocate { reset_generation: 1, revision: 4, song_position: Some(8) });
    rig.clock.settle();
    assert_eq!(rig.fake.sent(&rig.keys[0]), [vec![0xf2, 8, 0]], "SPP 8, at once");
    rig.out.sync_stopped(StoppedLocate { reset_generation: 1, revision: 4, song_position: Some(8) });
    rig.clock.settle();
    assert_eq!(rig.sent(0), [0xf2], "the same revision is not handed over again");

    rig.publish(AppliedKind::Start, true, 48_000);
    rig.clock.step_to(host(48_000));
    assert_eq!(rig.sent(0), [0xf2, START]);
    rig.out.sync_stopped(StoppedLocate { reset_generation: 1, revision: 5, song_position: Some(16) });
    rig.clock.settle();
    assert_eq!(rig.sent(0), [0xf2, START], "playing: no stopped SPP");
}

/// The reset fence through the worker (round 3 review finding 3): a stopped publication queues
/// SPP on two ports and the worker is held inside the driver sending the first; the host admits a
/// reset (the fence) before the worker resumes. The SPP already inside the driver (past its fence
/// read) completes: the in-flight exception, the fence is the logical cutoff and not proof of wire
/// delivery. The one still queued is canceled at its read; an old session's publication handed
/// over after the reset sends nothing; the new session's (a new reset generation with a lower
/// revision) goes out on both.
#[test]
fn a_stopped_spp_queued_before_a_reset_is_canceled_unless_already_inside_the_driver() {
    use super::sync::StoppedLocate;
    let mut rig = Rig::new(&[0.0, 0.0]);
    rig.acknowledge();
    rig.out.sync_fence(1);
    rig.fake.hold_sends(true);
    rig.out.sync_stopped(StoppedLocate { reset_generation: 1, revision: 4, song_position: Some(8) });
    until("the worker is inside the first SPP send", || rig.fake.sends_waiting() == 1);
    rig.out.sync_fence(2);
    rig.fake.hold_sends(false);
    rig.clock.settle();
    assert_eq!((rig.sent(0), rig.sent(1)), (vec![0xf2], vec![]), "only the SPP already inside the driver");
    assert_eq!(rig.status().ports[1].counts.canceled, 1, "the queued one canceled");
    rig.out.sync_stopped(StoppedLocate { reset_generation: 1, revision: 5, song_position: Some(4) });
    rig.clock.settle();
    assert_eq!((rig.sent(0), rig.sent(1)), (vec![0xf2], vec![]), "an old session's publication after the reset");
    rig.out.sync_stopped(StoppedLocate { reset_generation: 2, revision: 0, song_position: Some(4) });
    rig.clock.settle();
    assert_eq!((rig.sent(0), rig.sent(1)), (vec![0xf2, 0xf2], vec![0xf2]), "the new session's");
}

/// Replacement-worker ownership of stopped SPP (round 4 review): an old worker holds a stopped
/// publication it has not yet taken (stalled at its loop) when its Player retires; the successor on
/// the same endpoint takes the lease (no inherited Stop: the receiver never ran) and sends the new
/// session's stopped SPP. When the old worker resumes it takes its stale publication and dispatches
/// it under a lease that is no longer its own: nothing of it reaches the wire, before or after the
/// old worker's exit. (Each Player's worker has its own fence; the lease is what separates them.)
#[test]
fn a_retired_workers_stopped_spp_never_reaches_an_endpoint_its_successor_owns() {
    use super::sync::StoppedLocate;
    let fake = Fake::default();
    let key = fake.add_output("Sync OUT");
    let old_clock = MidiClock::new(T0);
    let (mut old, _old_publisher) = worker(&fake, &old_clock, &key, 1);
    acknowledge(&mut old, &old_clock);
    old.sync_fence(1);
    let old_shared = Arc::clone(&old.shared);
    old_shared.stall.store(true, Ordering::Release);
    until("the old worker is held", || old_shared.stalled.load(Ordering::Acquire));
    old.sync_stopped(StoppedLocate { reset_generation: 1, revision: 7, song_position: Some(8) });
    drop(old);
    assert!(fake.sent(&key).is_empty(), "the old worker took nothing yet");

    let new_clock = MidiClock::new(T0);
    let (mut new, _new_publisher) = worker(&fake, &new_clock, &key, 2);
    acknowledge(&mut new, &new_clock);
    assert!(fake.sent(&key).is_empty(), "the receiver never ran: no inherited Stop");
    assert_eq!(new.sync_status().ports[0].status, Status::Stopped);
    new.sync_fence(2);
    new.sync_stopped(StoppedLocate { reset_generation: 2, revision: 0, song_position: Some(4) });
    new_clock.settle();
    assert_eq!(fake.sent(&key), [vec![0xf2, 4, 0]], "the successor's own stopped SPP");

    old_shared.stall.store(false, Ordering::Release);
    until("the old worker exits", || old_shared.finished.load(Ordering::Acquire));
    new_clock.settle();
    assert_eq!(fake.sent(&key), [vec![0xf2, 4, 0]], "the retired worker's stale SPP never went out");
}
