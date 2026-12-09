//! A local start prepared on the MIDI idle clock's grid, through the real callback (ADR 0043 section
//! 5: "Prepare local playback so its compensated Main q=0 reference is that crossing before per-port
//! delay; running spans then take over the same grid"; installment 2b). A Play carrying the grid
//! waits, parked, until the output frame that presents its first clock crossing on a grid crossing a
//! preparation lead ahead; meanwhile the readout shows it playing at its position; a Stop cancels
//! it, a Locate starts it at once. Through the real transport sender the receiver then sees one Clock
//! per grid crossing from idle into playback. Nothing opens a device; every time is injected.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::tests::{drained, fill};
use super::*;
use crate::device_clock::ClockMap;
use crate::player::MidiGuardUpdate;
use crate::player::audio::{Audio, Command};
use crate::player::midi_out::sync::{Message, Outcome, PortConfig, Sender, StartAlign, Wire, start_alignment};
use std::sync::atomic::Ordering;
use transit_model::Session;
use transit_time::TempoMap;

const H0: u64 = 1_000_000_000;
const FX: i128 = 1_000_000_000;

/// A song-position receiver (the record's compatibility contract): Start resets its position, so the
/// next Clock is position 0; Song Position while stopped sets it; Continue resumes; Stop stops; a
/// Clock while stopped is not counted. Every counted Clock: (position in clocks, deadline).
fn receive(wires: &[Wire]) -> Vec<(i64, u64)> {
    let (mut running, mut position) = (false, 0i64);
    let mut out = Vec::new();
    for w in wires {
        match w.message {
            Message::Start => {
                running = true;
                position = 0;
            }
            Message::Continue => running = true,
            Message::SongPosition(n) if !running => position = i64::from(n) * 6,
            Message::SongPosition(_) => {}
            Message::Stop => running = false,
            Message::Clock if running => {
                out.push((position, w.deadline_ns));
                position += 1;
            }
            Message::Clock => {}
        }
    }
    out
}

type Ctl = crate::player::Control<Command, crate::player::audio::ActionResult>;

/// The callback stopped on a device clock presenting frame 0 at `H0` and `ns_per_frame` ns per frame,
/// after its first block.
fn stopped(ns_per_frame: f64) -> (Ctl, Audio, Arc<crate::Shared>, Consumer, ClockMap) {
    let (mut control, mut audio, shared) = super::super::tests::fixture_session(48_000, Arc::new(Session::default()));
    let (publisher, consumer) = channel(1);
    audio.set_applied(publisher);
    let map = ClockMap::linear_ns_for_test(audio.transport.clock_key, H0, ns_per_frame);
    audio.transport.clock_map = Some(map);
    audio.transport.clock_now = Some(H0);
    fill(&mut audio, 64);
    control.service(&mut super::super::tests::make);
    (control, audio, shared, consumer, map)
}

/// A grid with a crossing at output frame 500 and a period of 1000 frames (120 BPM at 48 kHz), the
/// start on a crossing, the lead one period.
fn grid() -> StartAlign {
    StartAlign { runtime: 1, frame_fx: 500 * FX, period_fx: 1000 * FX, offset: 0.0, lead_fx: 1000 * FX }
}

/// Applied at output frame 64 (the next consumed), a Play from 5000 on the grid starts at frame 1500:
/// the first grid crossing at least the lead (1000 frames) after frame 64. Its Start record is
/// published when it is applied, naming frame 1500 and the Play's action, so a sender has the whole
/// lead; until that frame the transport renders stopped and the readout shows it playing at 5000;
/// at the frame it starts with no second record. Waiting, starting and publishing allocate nothing.
#[test]
fn a_play_on_the_grid_waits_parked_for_its_frame_and_shows_itself_playing() {
    let (mut control, mut audio, shared, mut consumer, map) = stopped(1e9 / 48_000.0);
    drained(&mut consumer);
    let play = control.send_action(Command::PlayAligned { from: 5_000, end: None, looped: None, align: grid() }, true).unwrap();
    let mut out = [0.0f32; 128];
    let ((), heap) = transit_rt::testing::measure(|| {
        for _ in 0..(1_472 - 64) / 64 {
            super::super::tests::fill(&mut audio, &mut out);
        }
    });
    assert!(heap.is_zero(), "{heap:?}");
    assert!(!audio.transport.playing, "parked until its frame");
    assert!(shared.playing.load(Ordering::Relaxed), "the readout shows it playing");
    assert_eq!(shared.position.load(Ordering::Relaxed), 5_000, "at its own position");
    let records = drained(&mut consumer);
    assert_eq!(records.iter().map(|e| (e.kind, e.playing)).collect::<Vec<_>>(), [(AppliedKind::Start, true)], "{records:?}");
    let start = records[0];
    assert_eq!((start.output_frame, start.position.sample, start.action), (1_500, 5_000, Some(play)));
    assert_eq!(start.host_ns, map.frame_to_host(map.key, 1_500, H0).ok(), "the frame's presentation");
    let ((), heap) = transit_rt::testing::measure(|| {
        for _ in 0..4 {
            super::super::tests::fill(&mut audio, &mut out);
        }
    });
    assert!(heap.is_zero(), "{heap:?}");
    assert!(drained(&mut consumer).is_empty(), "no second Start at its frame");
    assert_eq!(audio.transport.epoch, start.epoch, "the epoch its record named");
    assert!(audio.transport.playing);
    assert_eq!(shared.position.load(Ordering::Relaxed), 5_000 + 1_728 - 1_500, "playing from its frame");
    control.retire(audio.plans, audio.actions);
}

/// A Stop while the Play waits cancels it: after its Start record the Stop's, the readout stops,
/// nothing starts. A Locate while it waits starts it at once (off the grid, a Start record of its own
/// under a later epoch), then locates.
#[test]
fn a_stop_cancels_a_waiting_play_and_a_locate_starts_it_at_once() {
    let (mut control, mut audio, shared, mut consumer, _map) = stopped(1e9 / 48_000.0);
    drained(&mut consumer);
    control.send_action(Command::PlayAligned { from: 5_000, end: None, looped: None, align: grid() }, true).unwrap();
    fill(&mut audio, 64);
    control.send_action(Command::Locate(0), true).unwrap();
    fill(&mut audio, 64);
    control.stop().unwrap();
    for _ in 0..40 {
        fill(&mut audio, 64);
    }
    let records: Vec<AppliedEvent> = drained(&mut consumer).into_iter().filter(|e| e.kind != AppliedKind::Span).collect();
    let kinds: Vec<AppliedKind> = records.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [AppliedKind::Start, AppliedKind::Start, AppliedKind::Locate, AppliedKind::Stop], "the Locate started it at once");
    assert_eq!(records[0].output_frame, 1_500, "the published start");
    assert!(records[1].epoch > records[0].epoch && records[1].output_frame < 1_500, "the start at once supersedes it: {records:?}");

    let (mut control, mut audio, shared2, mut consumer, _map) = stopped(1e9 / 48_000.0);
    drained(&mut consumer);
    control.send_action(Command::PlayAligned { from: 5_000, end: None, looped: None, align: grid() }, true).unwrap();
    fill(&mut audio, 64);
    assert!(shared2.playing.load(Ordering::Relaxed));
    control.stop().unwrap();
    for _ in 0..40 {
        fill(&mut audio, 64);
    }
    let records: Vec<AppliedEvent> = drained(&mut consumer).into_iter().filter(|e| e.kind != AppliedKind::Span).collect();
    assert_eq!(records.iter().map(|e| e.kind).collect::<Vec<_>>(), [AppliedKind::Start, AppliedKind::Stop], "the Stop canceled it");
    assert!(records[1].epoch > records[0].epoch, "the Stop's epoch follows the published start's");
    assert!(!shared2.playing.load(Ordering::Relaxed) && !audio.transport.playing);
    drop(shared);
    control.retire(audio.plans, audio.actions);
}

/// A Play while already playing, or with a grid of another runtime, plays at once as Play.
#[test]
fn a_play_on_another_runtimes_grid_plays_at_once() {
    let (mut control, mut audio, _shared, mut consumer, _map) = stopped(1e9 / 48_000.0);
    drained(&mut consumer);
    let other = StartAlign { runtime: 9, ..grid() };
    control.send_action(Command::PlayAligned { from: 5_000, end: None, looped: None, align: other }, true).unwrap();
    fill(&mut audio, 64);
    let start = drained(&mut consumer).into_iter().find(|e| e.kind == AppliedKind::Start).unwrap();
    assert_eq!(start.output_frame, 64, "at once");
    control.retire(audio.plans, audio.actions);
}

/// End to end on a device clock 30 ppm slow: the transport sender's idle clock runs on the callback's
/// stopped observations; the start is prepared from the sender's own grid hint (as the Player does)
/// for a Play from song zero; the callback's records go back to the sender. The receiver sees one
/// Clock per grid crossing from idle into playback (every interval one period by the device clock,
/// within a nanosecond of rounding), Start right after an idle Clock, and the first running Clock as
/// q=0. (Idle ticks are timed through the latest stopped observation, running ones through the
/// start's own record: two roundings of the same device map, so an interval may differ by 2 ns.)
#[test]
fn idle_clock_runs_into_playback_on_one_grid_end_to_end() {
    let ns_per_frame = 1e9 / 48_000.0 * 1.000_03;
    let (mut control, mut audio, _shared, mut consumer, map) = stopped(ns_per_frame);
    let mut sender = Sender::new(1, 16);
    let port = sender.add_port().unwrap();
    sender.set_open(port, true);
    sender.configure(port, PortConfig { transport: true, clock: true, ..PortConfig::default() });
    let request = sender.guard_request();
    sender.guard_settled(request.revision, &MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
    sender.bind(consumer.runtime(), consumer.watch());
    let tempo = Arc::new(TempoMap::default());
    let host = |frame: u64| map.frame_to_host(map.key, frame, H0).unwrap();
    let mut wires: Vec<(u64, Wire)> = Vec::new();
    let mut now = H0;
    // The worker observes each record right after the callback published it, and dispatches what is
    // due up to the presentation of the callback's next consumed frame.
    let pass = |sender: &mut Sender, audio: &Audio, consumer: &mut Consumer, wires: &mut Vec<(u64, Wire)>, now: &mut u64| {
        for e in drained(consumer) {
            sender.observe(&e, &tempo, e.plan, *now);
        }
        let until = host(audio.transport.timeline.next_output());
        while let Some(due) = sender.next_deadline().filter(|&d| d <= until) {
            *now = (*now).max(due);
            let at = *now;
            sender.dispatch(at, &mut |w| {
                wires.push((at, *w));
                Outcome::Sent
            });
        }
        *now = (*now).max(until);
    };
    sender.set_idle_tempo(120.0, now);
    for _ in 0..200 {
        fill(&mut audio, 64);
        pass(&mut sender, &audio, &mut consumer, &mut wires, &mut now);
    }
    let hint = sender.grid_hint().expect("idle clock on the device's frames");
    let align = start_alignment(&hint, &tempo, 0).unwrap();
    control.send_action(Command::PlayAligned { from: 0, end: None, looped: None, align }, true).unwrap();
    for _ in 0..400 {
        fill(&mut audio, 64);
        pass(&mut sender, &audio, &mut consumer, &mut wires, &mut now);
    }
    assert!(wires.iter().all(|(sent, w)| !w.late && *sent == w.deadline_ns), "every message sent on its deadline: {wires:?}");
    let wires: Vec<Wire> = wires.into_iter().map(|(_, w)| w).collect();
    let ticks: Vec<u64> = wires.iter().filter(|w| w.message == Message::Clock).map(|w| w.deadline_ns).collect();
    assert!(ticks.len() > 30, "{} ticks", ticks.len());
    let period = 1000.0 * ns_per_frame;
    for pair in ticks.windows(2) {
        let interval = (pair[1] - pair[0]) as f64;
        assert!((interval - period).abs() <= 2.0, "{interval} ns between Clocks at {} and {}", pair[0], pair[1]);
    }
    let start = wires.iter().position(|w| w.message == Message::Start).unwrap();
    assert_eq!(wires[start - 1].message, Message::Clock, "Start right after an idle Clock");
    let counted = receive(&wires);
    assert_eq!(counted.first().map(|c| (c.0, c.1)), Some((0, wires[start + 1].deadline_ns)), "q=0 is the first Clock after Start");
    assert_eq!(sender.counts(0).faults, 0);
    control.retire(audio.plans, audio.actions);
}
