//! A start from idle clock, through the real callback and the real transport sender (ADR 0043
//! section 5; installment 2b, coordinator ruling A: Play is instant). While a MIDI output sends idle
//! clock on a grid in the device's frames (the callback's stopped observations), a Play applies in
//! the callback that takes it, exactly as without the clock: transit's start is never moved to the
//! grid. The device sees what amendment 2026-12-09 item 9 allows at the switch from idle to running:
//! one interval of at least half a period and at most max(lead, latency) plus one period (with
//! latency under one lead every Play is a late start and the interval can be shorter than a
//! period), and its first running Clock at least 5 ms after the Start. A Play or Record that
//! publishes nothing leaves the transport where its last record says, and a Record, a count-in, a
//! loop change or a speed change arriving while the start is still being prepared keeps the
//! device's byte order. Nothing opens a device; every time is injected.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::tests::{drained, fill, receipts};
use super::*;
use crate::device_clock::ClockMap;
use crate::player::MidiGuardUpdate;
use crate::player::audio::{ActionResult, Audio, Command};
use crate::player::midi_out::sync::{Message, Outcome, PortConfig, Sender, Wire};
use crate::record::start;
use std::sync::atomic::Ordering;
use transit_model::Session;
use transit_time::{MAX_POSITION, TempoMap};

const H0: u64 = 1_000_000_000;
/// One clock period at 120 BPM, nanoseconds, by a device clock at `ns_per_frame`: 1000 frames.
fn period(ns_per_frame: f64) -> f64 {
    1000.0 * ns_per_frame
}

type Ctl = crate::player::Control<Command, ActionResult>;

/// The callback on a device clock presenting frame 0 at `H0` with `ns_per_frame` ns per frame, its
/// records observed by a transport sender with one Clock and Transport port (idle clock on, 120
/// BPM). The worker observes each record right after the callback published it, `latency` before
/// the presentation of the callback's next consumed frame, and dispatches what is due up to then.
struct Rig {
    control: Ctl,
    audio: Audio,
    shared: Arc<crate::Shared>,
    consumer: Consumer,
    map: ClockMap,
    sender: Sender,
    tempo: Arc<TempoMap>,
    latency: u64,
    now: u64,
    /// Every message sent, with the readout it was sent at.
    wires: Vec<(u64, Wire)>,
    /// Every record the callback published, in order.
    records: Vec<AppliedEvent>,
}

impl Rig {
    fn new(ns_per_frame: f64, latency: u64) -> Self {
        let (mut control, mut audio, shared) = super::super::tests::fixture_session(48_000, Arc::new(Session::default()));
        let (publisher, consumer) = channel(1);
        audio.set_applied(publisher);
        let map = ClockMap::linear_ns_for_test(audio.transport.clock_key, H0, ns_per_frame);
        audio.transport.clock_map = Some(map);
        audio.transport.clock_now = Some(H0);
        fill(&mut audio, 64);
        control.service(&mut super::super::tests::make);
        let mut sender = Sender::new(1, 16);
        let port = sender.add_port().unwrap();
        sender.set_open(port, true);
        sender.configure(port, PortConfig { transport: true, clock: true, ..PortConfig::default() });
        let request = sender.guard_request();
        sender.guard_settled(request.revision, &MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
        sender.bind(consumer.runtime(), consumer.watch());
        let mut rig = Self {
            control,
            audio,
            shared,
            consumer,
            map,
            sender,
            tempo: Arc::new(TempoMap::default()),
            latency,
            now: H0,
            wires: Vec::new(),
            records: Vec::new(),
        };
        rig.sender.set_idle_tempo(120.0, rig.now);
        rig
    }

    fn host(&self, frame: u64) -> u64 {
        self.map.frame_to_host(self.map.key, frame, H0).unwrap()
    }

    /// One callback block of `frames`, then the worker's pass.
    fn block(&mut self, frames: usize) {
        fill(&mut self.audio, frames);
        let until = self.host(self.audio.transport.timeline.next_output()).saturating_sub(self.latency).max(self.now);
        for e in drained(&mut self.consumer) {
            self.records.push(e);
            self.sender.observe(&e, &self.tempo, e.plan, self.now);
        }
        while let Some(due) = self.sender.next_deadline().filter(|&d| d <= until) {
            self.now = self.now.max(due);
            let at = self.now;
            let wires = &mut self.wires;
            self.sender.dispatch(at, &mut |w| {
                wires.push((at, *w));
                Outcome::Sent
            });
        }
        self.now = self.now.max(until);
    }

    fn blocks(&mut self, n: usize) {
        for _ in 0..n {
            self.block(64);
        }
    }

    /// The transport records published (stopped observations and running spans left out).
    fn transport_records(&self) -> Vec<AppliedEvent> {
        self.records.iter().copied().filter(|e| e.kind != AppliedKind::Span).collect()
    }

    fn retire(self) {
        self.control.retire(self.audio.plans, self.audio.actions);
    }
}

/// The device's view of `wires` at a fixed `period` (ns): every Start or Continue follows a stopped
/// receiver (never a second start without a Stop between), the first Clock after one goes at least
/// 5 ms after it, and no two Clocks go closer than half a period by send time. Returns whether the
/// receiver runs at the end.
fn byte_order(wires: &[(u64, Wire)], period: f64) -> bool {
    let (mut running, mut started_at, mut last_clock) = (false, None::<u64>, None::<u64>);
    for (at, w) in wires {
        match w.message {
            Message::Start | Message::Continue => {
                assert!(!running, "a second start without a Stop: {wires:?}");
                running = true;
                started_at = Some(*at);
            }
            Message::Stop => running = false,
            Message::Clock => {
                if let Some(start) = started_at.take() {
                    assert!(*at >= start + 5_000_000, "the first Clock {at} less than 5 ms after the start {start}: {wires:?}");
                }
                if let Some(last) = last_clock {
                    assert!((at - last) as f64 >= period / 2.0 - 1.0, "two Clocks {last} and {at} closer than half a period");
                }
                last_clock = Some(*at);
            }
            Message::SongPosition(_) => {}
        }
    }
    running
}

/// Ruling A: with the idle clock running on the device's frames, a Play from song zero applies in
/// the callback that takes it: the transport plays after that one block, and its Start record names
/// the next consumed frame, as with no clock at all. For three phases of the start against the idle
/// grid, on a 30 ppm slow device clock, every Clock interval is one period by the device clock
/// (within 2 ns of rounding) except the one at the switch from idle to running, and that one is at
/// most two periods (the lead plus a period). With 25 ms of output latency (more than the lead) the
/// Start goes on its deadline and the switch interval is at least a period; with 10 ms the Start
/// goes late (amendment 2026-12-09 item 3) and it is at least half a period. The Start goes after an
/// idle Clock, the first running Clock is the start's own crossing 0 (presented on the Play's frame)
/// and goes at least 5 ms after the Start; nothing faults.
#[test]
fn a_play_with_idle_clock_running_starts_in_the_callback_that_applies_it() {
    let ns_per_frame = 1e9 / 48_000.0 * 1.000_03;
    let p = period(ns_per_frame);
    for (latency, stopped) in [(25_000_000, 200), (25_000_000, 203), (25_000_000, 207), (10_000_000, 200), (10_000_000, 203), (10_000_000, 207)] {
        let mut rig = Rig::new(ns_per_frame, latency);
        rig.blocks(stopped);
        let idle_ticks = rig.wires.len();
        assert!(idle_ticks > 10 && rig.wires.iter().all(|(_, w)| w.message == Message::Clock), "idle clock before Play");
        let next = rig.audio.transport.timeline.next_output();
        let play = rig.control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
        rig.block(64);
        assert!(rig.audio.transport.playing && rig.shared.playing.load(Ordering::Relaxed), "{stopped}: playing after the block that applied it");
        if latency > 20_833_334 {
            assert!(rig.wires[idle_ticks..].iter().all(|(_, w)| w.message == Message::Clock), "the Start waits for its deadline");
        }
        let start = rig.transport_records()[0];
        assert_eq!((start.kind, start.action, start.output_frame, start.position.sample), (AppliedKind::Start, Some(play), next, 0), "{stopped}");
        assert_eq!(start.epoch, rig.audio.transport.epoch);
        rig.blocks(400);
        let what = format!("{stopped} stopped blocks, latency {latency}");
        assert!(byte_order(&rig.wires, p), "{what}: the receiver runs");
        assert_eq!(rig.sender.counts(0).faults, 0, "{what}");
        let at = rig.wires.iter().position(|(_, w)| w.message == Message::Start).unwrap();
        assert_eq!(rig.wires[at - 1].1.message, Message::Clock, "{what}: Start after an idle Clock");
        let first = rig.wires[at + 1].1;
        assert_eq!(first.message, Message::Clock);
        assert!(
            first.deadline_ns.abs_diff(rig.host(next)) <= 1,
            "{what}: q=0 is presented on the Play's frame: {} vs {}",
            first.deadline_ns,
            rig.host(next)
        );
        let ticks: Vec<u64> = rig.wires.iter().filter(|(_, w)| w.message == Message::Clock).map(|(_, w)| w.deadline_ns).collect();
        let switch = at; // the idle ticks before the Start, then the running ones.
        for (n, pair) in ticks.windows(2).enumerate() {
            let interval = (pair[1] - pair[0]) as f64;
            if n + 1 == switch {
                let shortest = if latency > 20_833_334 { p - 2.0 } else { p / 2.0 };
                assert!(interval >= shortest && interval <= 2.0 * p + 2.0, "{what}: {interval} ns at the switch, period {p}");
            } else {
                assert!((interval - p).abs() <= 2.0, "{what}: {interval} ns between Clocks {n} and {}", n + 1);
            }
        }
        rig.retire();
    }
}

/// Review S1 (ruling B): with the parked Play gone, a published Start always names a transport that
/// started. A Play or a Record that is refused after a start was published publishes nothing, and
/// the transport stays where the last record says (playing, under that record's epoch); a refused
/// Play from stopped publishes nothing and starts nothing. The sender, observing those records,
/// keeps its receiver running with no Stop owed and no fault.
#[test]
fn a_refused_play_or_record_after_a_start_publishes_nothing_and_leaves_the_start_true() {
    let mut rig = Rig::new(1e9 / 48_000.0, 10_000_000);
    let (mut starts, publisher) = start::pair(transit_mix::EngineEpoch(1));
    rig.audio.transport.record_start = publisher;
    rig.blocks(20);
    let refused = rig.control.send_action(Command::Play { from: MAX_POSITION + 1, end: None, looped: None }, true).unwrap();
    rig.block(64);
    assert!(rig.transport_records().is_empty() && !rig.audio.transport.playing, "a refused Play from stopped starts nothing");
    assert!(receipts(&mut rig.control).contains(&(refused, Some(ActionResult::InvalidPosition))));
    rig.control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    rig.block(64);
    let play = rig.control.send_action(Command::Play { from: MAX_POSITION + 1, end: None, looped: None }, true).unwrap();
    rig.block(64);
    let reader = starts.prepare().unwrap();
    let record = rig
        .control
        .send_action(Command::Record { ticket: reader.ticket(), from: Some(MAX_POSITION + 1), end: None, looped: None, count_in: None }, true)
        .unwrap();
    rig.block(64);
    let results = receipts(&mut rig.control);
    assert!(results.contains(&(play, Some(ActionResult::InvalidPosition))), "{results:?}");
    assert!(results.contains(&(record, Some(ActionResult::InvalidPosition))), "{results:?}");
    rig.blocks(100);
    let records = rig.transport_records();
    assert_eq!(records.iter().map(|e| (e.kind, e.playing)).collect::<Vec<_>>(), [(AppliedKind::Start, true)], "{records:?}");
    assert!(rig.audio.transport.playing && records[0].epoch == rig.audio.transport.epoch, "the published start is the transport's");
    assert!(byte_order(&rig.wires, period(1e9 / 48_000.0)), "the receiver runs, as transit does");
    assert!(rig.wires.iter().all(|(_, w)| w.message != Message::Stop));
    assert_eq!(rig.sender.counts(0).faults, 0);
    starts.cancel();
    rig.retire();
}

/// Review S2 (ruling B): with the deferred start gone, a Play publishes exactly one Start, under
/// the epoch the transport then has, and nothing later republishes it (only running spans follow);
/// a second Play while playing publishes one Start of its own under a later epoch.
#[test]
fn a_play_publishes_one_start_under_its_epoch() {
    let mut rig = Rig::new(1e9 / 48_000.0, 10_000_000);
    rig.blocks(20);
    rig.control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    rig.blocks(200);
    let first = rig.audio.transport.epoch;
    rig.control.send_action(Command::Play { from: 96_000, end: None, looped: None }, true).unwrap();
    rig.blocks(200);
    let records = rig.transport_records();
    assert_eq!(records.iter().map(|e| e.kind).collect::<Vec<_>>(), [AppliedKind::Start, AppliedKind::Start], "{records:?}");
    assert_eq!(records[0].epoch, first);
    assert!(records[1].epoch > first && records[1].epoch == rig.audio.transport.epoch);
    let starts = rig.wires.iter().filter(|(_, w)| matches!(w.message, Message::Start | Message::Continue)).count();
    let stops = rig.wires.iter().filter(|(_, w)| w.message == Message::Stop).count();
    assert_eq!((starts, stops), (2, 1), "Start, then Stop, Song Position and Continue for the second Play (away from the top)");
    assert!(byte_order(&rig.wires, period(1e9 / 48_000.0)));
    assert_eq!(rig.sender.counts(0).faults, 0);
    rig.retire();
}

/// What may follow a Play in the very next block, while the device's Start is still being prepared
/// (40 ms of output latency, so the Start is still queued when the second record arrives).
#[derive(Clone, Copy, Debug)]
enum Then {
    /// A punch in (Record with no position).
    Punch,
    /// A Record with a count-in from another position (entered while playing it stops playback).
    CountIn,
    /// A loop set while the start is prepared.
    SetLoop,
    /// Half speed.
    HalfSpeed,
}

/// Ruling E: a Record, a count-in, a loop change or a speed change right after a Play from idle
/// clock, before the device's Start went out. Each is applied by the callback as without the clock
/// (the punch, the loop and the speed under the running transport, the count-in parking it and then
/// starting it), and the device's bytes stay ordered: never two starts without a Stop between, the
/// first Clock after each start at least 5 ms after it, no two Clocks closer than half a period, and
/// at the end the receiver runs exactly when transit plays; nothing faults.
#[test]
fn a_record_count_in_loop_or_speed_change_while_a_start_is_prepared_keeps_the_byte_order() {
    for then in [Then::Punch, Then::CountIn, Then::SetLoop, Then::HalfSpeed] {
        let mut rig = Rig::new(1e9 / 48_000.0, 40_000_000);
        let (mut starts, publisher) = start::pair(transit_mix::EngineEpoch(1));
        rig.audio.transport.record_start = publisher;
        rig.blocks(200);
        rig.control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
        rig.block(64);
        assert!(rig.wires.iter().all(|(_, w)| w.message == Message::Clock), "{then:?}: the Start is still queued");
        let reader = starts.prepare().unwrap();
        match then {
            Then::Punch => {
                rig.control
                    .send_action(Command::Record { ticket: reader.ticket(), from: None, end: None, looped: None, count_in: None }, true)
                    .unwrap();
            }
            Then::CountIn => {
                let plan = crate::player::CountIn { frames: 24_000, beat: 6_000, per_bar: 4 };
                rig.control
                    .send_action(Command::Record { ticket: reader.ticket(), from: Some(48_000), end: None, looped: None, count_in: Some(plan) }, true)
                    .unwrap();
            }
            Then::SetLoop => {
                rig.control
                    .send_action(Command::SetLoop(Some(transit_time::Range::new(0, 96_000)), crate::player::audio::next_loop_revision()), true)
                    .unwrap();
            }
            Then::HalfSpeed => rig.shared.speed.store(500, Ordering::Relaxed),
        }
        rig.blocks(600);
        let what = format!("{then:?}");
        let kinds: Vec<AppliedKind> = rig.transport_records().iter().map(|e| e.kind).collect();
        let expected: &[AppliedKind] = match then {
            Then::Punch => &[AppliedKind::Start],
            Then::CountIn => &[AppliedKind::Start, AppliedKind::CountIn, AppliedKind::Start],
            Then::SetLoop => &[AppliedKind::Start, AppliedKind::Loop],
            Then::HalfSpeed => &[AppliedKind::Start, AppliedKind::Rate],
        };
        assert_eq!(&kinds[..expected.len().min(kinds.len())], expected, "{what}: {kinds:?}");
        assert!(rig.audio.transport.playing, "{what}");
        if matches!(then, Then::Punch | Then::CountIn) {
            assert!(rig.audio.transport.recording, "{what}: recording");
        }
        // (At half speed the period doubles; half the normal one is the stricter bound.)
        assert!(byte_order(&rig.wires, period(1e9 / 48_000.0)), "{what}: the receiver runs as transit plays");
        assert_eq!(rig.sender.counts(0).faults, 0, "{what}");
        starts.cancel();
        rig.retire();
    }
}
