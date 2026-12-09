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
