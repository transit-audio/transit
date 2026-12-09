#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! MIDI clock through the output worker (ADR 0043 section 5, slice 2), on the fake backend with the
//! stepped clock: nothing before the acknowledged guard (a Clock-only port and a Transport port
//! alike), idle ticks on the shared grid from the host's idle tempo with each port's delay, Start
//! then the first running Clock at q=0 with no idle tick between, Stop then idle again, every byte
//! on the output thread and none on the test's. No hardware MIDI is opened.
use super::super::stepped::{MidiClock, install};
use super::*;
use crate::player::applied::{self, AppliedKind, Lanes, Publisher, fan_out};
use crate::player::midi_out::sync::Status;
use transit_midi_io::fake::Fake;

const T0: u64 = 1_000_000_000;
const LEAD: u64 = 20_833_334;
const CLOCK: u8 = 0xf8;
const START: u8 = 0xfa;
const STOP: u8 = 0xfc;

/// The host time presenting output frame `frame` at 48 kHz, rounded up to a nanosecond.
fn at(frame: u64) -> u64 {
    T0 + (frame * 62_500).div_ceil(3)
}

/// Idle grid tick `j` at 120 BPM seeded at `T0`.
fn grid(j: u64) -> u64 {
    T0 + (j * 1_000_000_000).div_ceil(48)
}

fn port_of(key: &PortKey) -> MidiOutPort {
    MidiOutPort { backend: key.backend.as_str().into(), name: key.name.clone(), ordinal: key.ordinal, id: key.id.clone() }
}

struct Rig {
    fake: Fake,
    keys: Vec<PortKey>,
    clock: MidiClock,
    out: Out,
    publisher: Publisher,
    _ledger: applied::Consumer,
}

impl Rig {
    /// Port 0: Clock only, 5 ms later; port 1: Transport and Clock.
    fn new() -> Self {
        let fake = Fake::default();
        let keys = vec![fake.add_output("Clock OUT"), fake.add_output("Sync OUT")];
        let clock = MidiClock::new(T0);
        let (mut out, _playback, _echo) = Out::new();
        {
            let _stepped = install(&clock);
            out.start(fake.io(), HostOrigin::default()).unwrap();
        }
        let (publisher, Lanes { ledger, sender }) = fan_out(1);
        let book = Arc::new(crate::plan_bridge::MapBook::default());
        book.issue(transit_mix::PlanGeneration::EMPTY, Arc::new(transit_time::TempoMap::default()), transit_mix::PlanGeneration::EMPTY);
        out.sync_bind(sender, book);
        let clock_only = sync::PortConfig { clock: true, output_delay_ms: 5.0, ..sync::PortConfig::default() };
        let both = sync::PortConfig { clock: true, transport: true, ..sync::PortConfig::default() };
        out.sync_outputs(vec![
            sync_host::SyncOutput { port: port_of(&keys[0]), config: clock_only },
            sync_host::SyncOutput { port: port_of(&keys[1]), config: both },
        ]);
        out.sync_idle_tempo(120.0);
        let rig = Self { fake, keys, clock, out, publisher, _ledger: ledger };
        rig.clock.settle();
        rig
    }

    fn statuses(&self) -> Vec<Status> {
        self.clock.settle();
        self.out.sync_status().ports.iter().map(|p| p.status).collect()
    }

    fn acknowledge(&mut self) {
        self.clock.settle();
        let (revision, sending) = self.out.sync_status().guard.unwrap();
        assert_eq!(sending, [port_of(&self.keys[1])], "only the Transport port suppresses buttons");
        let instance = self.out.sync_instance();
        assert!(self.out.sync_guard(instance, revision, MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() }));
        self.clock.settle();
    }

    /// Every message the thread sent after `after`: (stepped instant, status byte).
    fn log(&self, after: u64) -> Vec<(u64, u8)> {
        self.clock.sent().into_iter().filter(|(t, _)| *t > after).map(|(t, m)| (t, m[0])).collect()
    }

    /// The status bytes port `port` received, in order.
    fn bytes(&self, port: usize) -> Vec<u8> {
        self.fake.sent(&self.keys[port]).iter().map(|m| m[0]).collect()
    }

    /// Step to every pending deadline up to `until`.
    fn step_until(&self, until: u64) {
        while let Some(due) = self.clock.next_due().filter(|&d| d <= until) {
            self.clock.step_to(due.max(self.clock.now_ns()));
        }
        self.clock.step_to(until.max(self.clock.now_ns()));
    }
}

/// Nothing reaches either port before the acknowledged guard; then idle ticks on the shared grid
/// (the Clock-only port 5 ms later), Start then the first running Clock at q=0 with no idle tick
/// between, Stop then idle again one period after the last running crossing; every byte on the
/// output thread.
#[test]
fn the_worker_sends_idle_and_running_clock_after_the_guard_in_wire_order() {
    let mut rig = Rig::new();
    assert_eq!(rig.statuses(), [Status::GuardPending, Status::GuardPending]);
    rig.clock.step_to(grid(3));
    assert!(rig.log(0).is_empty(), "nothing before the guard is acknowledged");
    rig.acknowledge();
    // The grid is seeded at the readout of the first pass after the acknowledgment (`grid(3)`):
    // port 1 on it, the Clock-only port 0 five milliseconds later.
    let d = 5_000_000;
    rig.step_until(grid(6) + d);
    let idle: Vec<(u64, u8)> = (4..=6).flat_map(|j| [(grid(j), CLOCK), (grid(j) + d, CLOCK)]).collect();
    assert_eq!(rig.log(0), idle);

    // Start at song zero presented at frame 12150: idle ticks end before Start (port 1) or one
    // running period before the first running tick (port 0); the first Clock after Start is q=0.
    rig.publisher.publish_test(AppliedKind::Start, 0, true, 12_150, at(12_150));
    rig.clock.settle();
    rig.step_until(at(14_150) + d);
    let mut expected: Vec<(u64, u8)> = (7..=11).flat_map(|j| [(grid(j), CLOCK), (grid(j) + d, CLOCK)]).collect();
    expected.push((at(12_150) - LEAD, START));
    expected.extend([12_150, 13_150, 14_150].into_iter().flat_map(|f| [(at(f), CLOCK), (at(f) + d, CLOCK)]));
    expected.sort_unstable();
    assert_eq!(rig.log(grid(6) + d), expected);

    // Stop between crossings: Stop at its boundary, then idle one period after the last crossing.
    rig.publisher.publish_test(AppliedKind::Stop, 2_550, false, 14_700, at(14_700));
    rig.clock.settle();
    rig.step_until(at(16_150) + d);
    let tail = [(at(14_700), STOP), (at(15_150), CLOCK), (at(15_150) + d, CLOCK), (at(16_150), CLOCK), (at(16_150) + d, CLOCK)];
    assert_eq!(rig.log(at(14_150) + d), tail);

    assert!(rig.bytes(0).iter().all(|b| *b == CLOCK), "no transport byte to the Clock-only port");
    assert_eq!(rig.bytes(1).iter().filter(|b| **b != CLOCK).copied().collect::<Vec<_>>(), [START, STOP]);
    assert_eq!(rig.bytes(0).len() + rig.bytes(1).len(), rig.log(0).len(), "every send on one of the two ports");
    assert_eq!(rig.out.status().audio_thread_sends, 0);
    for port in 0..2 {
        assert!(rig.fake.sends(&rig.keys[port]).iter().all(|s| s.thread != std::thread::current().id()));
    }
}

fn until(what: &str, mut ready: impl FnMut() -> bool) {
    // timing: stall-bound ten seconds catches a stuck output thread; success always requires the named state
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "MIDI output thread did not reach: {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// An output thread on `fake` reading `clock`, following runtime `runtime`'s sender lane with the
/// default map, serving `outputs`, with an idle tempo of 120 BPM.
fn worker(fake: &Fake, clock: &MidiClock, runtime: u64, outputs: Vec<sync_host::SyncOutput>) -> (Out, Publisher) {
    let (mut out, _playback, _echo) = Out::new();
    {
        let _stepped = install(clock);
        out.start(fake.io(), HostOrigin::default()).unwrap();
    }
    let (publisher, Lanes { sender, .. }) = fan_out(runtime);
    let book = Arc::new(crate::plan_bridge::MapBook::default());
    book.issue(transit_mix::PlanGeneration::EMPTY, Arc::new(transit_time::TempoMap::default()), transit_mix::PlanGeneration::EMPTY);
    out.sync_bind(sender, book);
    out.sync_outputs(outputs);
    out.sync_idle_tempo(120.0);
    clock.settle();
    (out, publisher)
}

/// Acknowledge the guard request `out`'s worker published, whatever it holds.
fn acknowledge_any(out: &mut Out, clock: &MidiClock) {
    clock.settle();
    let (revision, _) = out.sync_status().guard.unwrap();
    assert!(out.sync_guard(out.sync_instance(), revision, MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() }));
    clock.settle();
}

/// Step `clock` through every pending deadline up to `until`.
fn step_through(clock: &MidiClock, until: u64) {
    while let Some(due) = clock.next_due().filter(|&d| d <= until) {
        clock.step_to(due.max(clock.now_ns()));
    }
    clock.step_to(until.max(clock.now_ns()));
}

/// Review item 6: a Clock-only port is activated only once its worker holds the port's lease, like
/// a guarded port. While another worker holds the endpoint's lease (a device reopen's old worker),
/// the acknowledged Clock-only port stays pending and sends nothing, never faulting for want of a
/// lease; once the lease is released it is claimed and idle clock goes out.
#[test]
fn a_clock_only_port_waits_for_its_lease_and_never_faults_for_want_of_it() {
    let fake = Fake::default();
    let key = fake.add_output("Sync OUT");
    let first_clock = MidiClock::new(T0);
    let transport = sync::PortConfig { transport: true, ..sync::PortConfig::default() };
    let (mut first, _first_publisher) = worker(&fake, &first_clock, 1, vec![sync_host::SyncOutput { port: port_of(&key), config: transport }]);
    acknowledge_any(&mut first, &first_clock);
    assert_eq!(first.sync_status().ports[0].status, Status::Stopped, "the first worker holds the lease");

    let second_clock = MidiClock::new(T0);
    let clock_only = sync::PortConfig { clock: true, ..sync::PortConfig::default() };
    let (mut second, _second_publisher) = worker(&fake, &second_clock, 2, vec![sync_host::SyncOutput { port: port_of(&key), config: clock_only }]);
    acknowledge_any(&mut second, &second_clock);
    step_through(&second_clock, grid(10));
    let status = second.sync_status();
    assert_eq!(status.ports[0].status, Status::GuardPending, "no lease: pending");
    assert_eq!(status.ports[0].counts.faults, 0, "never a fault for want of a lease");
    assert!(fake.sent(&key).is_empty());

    drop(first);
    second_clock.settle();
    step_through(&second_clock, grid(20));
    let status = second.sync_status();
    assert_eq!(status.ports[0].status, Status::Stopped);
    assert_eq!(status.ports[0].counts.faults, 0);
    assert!(!fake.sent(&key).is_empty() && fake.sent(&key).iter().all(|m| m[0] == CLOCK), "idle clock once the lease is held");
}

/// A Clock-only output with idle clock whose device is unplugged while it is served (control drops
/// it from the served outputs and lists it absent), then, if `turned_off`, turned off while its
/// device is gone (no longer listed absent), plugged back in and served again: whether idle clock
/// goes out after it is served again.
fn idle_after_return(turned_off: bool) -> bool {
    let fake = Fake::default();
    let key = fake.add_output_with_id("Clock OUT", "usb-clock");
    let clock = MidiClock::new(T0);
    let clock_only = sync::PortConfig { clock: true, ..sync::PortConfig::default() };
    let served = || vec![sync_host::SyncOutput { port: port_of(&key), config: clock_only }];
    let (mut out, _publisher) = worker(&fake, &clock, 1, served());
    acknowledge_any(&mut out, &clock);
    step_through(&clock, grid(5));
    assert!(!fake.sent(&key).is_empty(), "idle clock while served");

    fake.remove_output(&key);
    until("the worker sees the device gone", || {
        clock.step_to(clock.now_ns() + 1_000_000);
        !out.status().ports.iter().any(|p| p.key.name == key.name)
    });
    out.sync_outputs_absent(Vec::new(), vec![port_of(&key)]);
    clock.settle();
    if turned_off {
        out.sync_outputs_absent(Vec::new(), Vec::new());
        clock.settle();
    }
    let back = fake.add_output_with_id("Clock OUT", "usb-clock");
    until("the worker sees the device back", || {
        clock.step_to(clock.now_ns() + 1_000_000);
        out.status().ports.iter().any(|p| p.key.name == back.name)
    });
    out.sync_outputs_absent(served(), Vec::new());
    acknowledge_any(&mut out, &clock);
    let now = clock.now_ns();
    step_through(&clock, now + 200_000_000);
    assert_eq!(out.sync_status().ports[0].counts.faults, 0);
    !fake.sent(&back).is_empty()
}

/// Review item 8: a port whose device went missing while it was served and that was then turned
/// off is not a reconnection when it is turned on after its device came back: its idle clock starts
/// at once (an initial open of an enabled port). A port served again on its device's return keeps
/// the reconnection hold (ADR 0043 section 6: silent until a fresh start).
#[test]
fn a_port_turned_off_while_missing_is_not_held_when_turned_on_after_its_return() {
    assert!(idle_after_return(true), "turned off while missing, on after its return: idle clock at once");
    assert!(!idle_after_return(false), "a reconnection: held until a fresh start");
}

/// Installment 2b, the audio-device handover (ADR 0043 section 5): an audio device reopen replaces
/// the output worker. The old worker sends idle clock on a grid anchored in its runtime's device
/// frames; at its end it converts the grid's next crossing into host time and leaves it with the
/// port's lease; the new worker (another runtime, no device clock observed yet) continues that grid
/// in host time. The reopen takes three and a half periods here, so the crossings that passed while
/// neither worker held the port are skipped, never caught up: the receiver sees one longer interval
/// (four periods), then Clocks on the old grid's phase, one period apart.
#[test]
fn an_audio_device_reopen_hands_the_idle_grid_to_the_next_worker() {
    let fake = Fake::default();
    let key = fake.add_output("Clock OUT");
    let clock_only = sync::PortConfig { clock: true, ..sync::PortConfig::default() };
    let served = || vec![sync_host::SyncOutput { port: port_of(&key), config: clock_only }];
    let old_clock = MidiClock::new(T0);
    let (mut old, mut old_publisher) = worker(&fake, &old_clock, 1, served());
    // The old runtime's stopped clock observation: frame 0 presented at `T0`.
    old_publisher.publish_test(AppliedKind::Span, 0, false, 0, T0);
    acknowledge_any(&mut old, &old_clock);
    step_through(&old_clock, grid(10) + 1_000_000);
    let old_ticks: Vec<u64> = old_clock.sent().into_iter().filter(|(_, m)| m[0] == CLOCK).map(|(t, _)| t).collect();
    assert_eq!(old_ticks, (1..=10).map(grid).collect::<Vec<_>>());
    // The grid a local start may be prepared on: in the old runtime's frames, 1000 a period.
    let hint = old.sync_grid_hint().expect("idle clock on the device's frames");
    assert_eq!((hint.runtime, hint.period_fx, hint.device_rate), (1, 1_000 * 1_000_000_000, 48_000));
    drop(old);

    let reopened = grid(13) + 10_416_667;
    let new_clock = MidiClock::new(reopened);
    let (mut new, _new_publisher) = worker(&fake, &new_clock, 2, served());
    acknowledge_any(&mut new, &new_clock);
    step_through(&new_clock, grid(17));
    let new_ticks: Vec<u64> = new_clock.sent().into_iter().filter(|(_, m)| m[0] == CLOCK).map(|(t, _)| t).collect();
    assert_eq!(new_ticks, (14..=17).map(grid).collect::<Vec<_>>(), "the old grid's crossings from the first at or after the reopen");
    assert!(new.sync_grid_hint().is_none(), "no device clock observed yet: no start is prepared on the grid");
    assert_eq!(new.sync_status().ports[0].counts.faults, 0);
    assert_eq!(fake.sent(&key).len(), 14, "every Clock once: ten from the old worker, four from the new");
}
