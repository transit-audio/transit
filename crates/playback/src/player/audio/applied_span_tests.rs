//! Running spans (ADR 0043 section 5, slice 2: "applied transport spans to output worker"; review
//! must-fix 1) through the real callback and the real transport sender: while playing with a valid
//! presentation mapping the callback republishes the progression every 4800 output frames (plus at
//! most one block), each record carrying the fitted map's host time per frame; the sender's MIDI
//! clock then follows a device clock 30 ppm slow against host time. Spans go to the sender lane
//! only. Nothing opens a device; every time is injected.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::tests::{drained, fill};
use super::*;
use crate::device_clock::ClockMap;
use crate::player::MidiGuardUpdate;
use crate::player::audio::Command;
use crate::player::midi_out::sync::{Message, Outcome, PortConfig, Sender, Wire};
use crate::timeline_map::Position;
use transit_model::Session;
use transit_time::TempoMap;

const H0: u64 = 1_000_000_000;

/// One second of playback from song zero at 48 kHz on a device clock whose frame takes
/// `1e9 / 48000 * 1.00003` ns (blocks of 64 frames): every record published, oldest first, and the
/// fitted map.
fn play_one_second() -> (Vec<AppliedEvent>, ClockMap, Consumer) {
    let (mut control, mut audio, _shared) = super::super::tests::fixture_session(48_000, Arc::new(Session::default()));
    let (publisher, mut consumer) = channel(1);
    audio.set_applied(publisher);
    let map = ClockMap::linear_ns_for_test(audio.transport.clock_key, H0, 1e9 / 48_000.0 * 1.000_03);
    audio.transport.clock_map = Some(map);
    audio.transport.clock_now = Some(H0);
    fill(&mut audio, 64);
    control.service(&mut super::super::tests::make);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    let mut records = Vec::new();
    for _ in 0..48_000 / 64 {
        fill(&mut audio, 64);
        records.extend(drained(&mut consumer));
    }
    control.retire(audio.plans, audio.actions);
    (records, map, consumer)
}

/// The callback republishes the running progression as a span once 4800 output frames went by since
/// its last record (at a block boundary, so within one block of that), with the fitted map's host
/// time and its host time per frame, and nothing else changed.
#[test]
fn the_callback_republishes_running_spans_with_the_fitted_time_per_frame() {
    let (records, map, _consumer) = play_one_second();
    let start = records.iter().position(|e| e.kind == AppliedKind::Start).unwrap();
    let running = &records[start..];
    let spans: Vec<&AppliedEvent> = running.iter().filter(|e| e.kind == AppliedKind::Span).collect();
    assert!(spans.len() >= 9, "{} spans in a second", spans.len());
    let fs = map.femtoseconds_per_frame();
    assert_eq!(fs, 20_833_958_333, "the fitted map's time per frame");
    for e in running {
        assert_eq!(e.span_frames, 4_800);
        assert_eq!(e.frame_fs, fs, "{e:?}");
        assert_eq!(e.host_ns, map.frame_to_host(map.key, e.output_frame, H0).ok(), "{e:?}");
    }
    for pair in running.windows(2) {
        let gap = pair[1].output_frame - pair[0].output_frame;
        if pair[1].kind == AppliedKind::Span {
            assert!((4_800..4_800 + 64).contains(&gap), "a span {gap} frames after the record before it");
            let first = running[0];
            assert_eq!(
                (pair[1].epoch, pair[1].plan, pair[1].compensation, pair[1].playing, pair[1].position.sample),
                (
                    first.epoch,
                    first.plan,
                    first.compensation,
                    true,
                    first.position.sample + i64::try_from(pair[1].output_frame - first.output_frame).unwrap()
                ),
                "the same progression"
            );
        }
    }
}

/// The callback's records through a Transport and Clock port: every Clock the receiver counts is
/// within 2 ns of the exact presentation instant (by the device clock) of the frame its crossing
/// rounds up to, for a second of playback; nothing faults.
#[test]
fn the_clock_follows_the_device_clock_through_the_callbacks_spans() {
    let (records, _map, consumer) = play_one_second();
    let start = *records.iter().find(|e| e.kind == AppliedKind::Start).unwrap();
    assert_eq!(start.compensation, 0);
    let mut sender = Sender::new(1, 16);
    let port = sender.add_port().unwrap();
    sender.set_open(port, true);
    sender.configure(port, PortConfig { transport: true, clock: true, ..PortConfig::default() });
    let request = sender.guard_request();
    sender.guard_settled(request.revision, &MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
    sender.bind(consumer.runtime(), consumer.watch());
    let tempo = Arc::new(TempoMap::default());
    let mut wires: Vec<Wire> = Vec::new();
    let mut now = H0;
    let run = |sender: &mut Sender, until: u64, now: &mut u64, wires: &mut Vec<Wire>| {
        while let Some(due) = sender.next_deadline().filter(|&d| d <= until) {
            *now = (*now).max(due);
            sender.dispatch(*now, &mut |w| {
                wires.push(*w);
                Outcome::Sent
            });
        }
    };
    for e in &records {
        // Observed one output latency (10 ms) before its frame is presented.
        let at = e.host_ns.unwrap_or(now).saturating_sub(10_000_000).max(now);
        run(&mut sender, at, &mut now, &mut wires);
        now = at;
        sender.observe(e, &tempo, e.plan, now);
    }
    let last = records.last().unwrap();
    run(&mut sender, last.host_ns.unwrap(), &mut now, &mut wires);
    let mut counted = Vec::new();
    let mut position = None;
    for w in &wires {
        match w.message {
            Message::Start => position = Some(0i64),
            Message::Clock => {
                if let Some(k) = position.as_mut() {
                    counted.push((*k, w.deadline_ns));
                    *k += 1;
                }
            }
            _ => {}
        }
    }
    assert!(counted.len() > 40, "{} clocks", counted.len());
    for (k, deadline) in counted {
        let frame = start.output_frame + 1000 * u64::try_from(k).unwrap();
        // The exact instant, in units of 1e-5 ns: H0 + frame * 1e9 / 48000 * 1.00003.
        let exact = i128::from(H0) * 100_000 + i128::from(frame) * 100_000_000_000_000 * 100_003 / (48_000 * 100_000);
        let error = i128::from(deadline) * 100_000 - exact;
        assert!(error.abs() <= 200_000, "clock {k} at {deadline}: {} ns from its device frame {frame}", error / 100_000);
    }
    assert_eq!(sender.counts(0).faults, 0);
}

/// Publishing running spans on the callback allocates nothing (the callback's whole fill measured,
/// across 0.2 s of blocks that publish spans).
#[test]
fn publishing_running_spans_on_the_callback_allocates_nothing() {
    let (mut control, mut audio, _shared) = super::super::tests::fixture_session(48_000, Arc::new(Session::default()));
    let (publisher, mut consumer) = channel(1);
    audio.set_applied(publisher);
    audio.transport.clock_map = Some(ClockMap::linear_ns_for_test(audio.transport.clock_key, H0, 1e9 / 48_000.0 * 1.000_03));
    audio.transport.clock_now = Some(H0);
    fill(&mut audio, 64);
    control.service(&mut super::super::tests::make);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    fill(&mut audio, 64);
    let mut out = [0.0f32; 128];
    let ((), heap) = transit_rt::testing::measure(|| {
        for _ in 0..150 {
            super::super::tests::fill(&mut audio, &mut out);
        }
    });
    assert!(heap.is_zero(), "{heap:?}");
    let spans = drained(&mut consumer).iter().filter(|e| e.kind == AppliedKind::Span).count();
    assert!(spans >= 1, "a span within 9600 frames: {spans}");
    control.retire(audio.plans, audio.actions);
}

/// A span goes to the sender lane only; every other record to both lanes.
#[test]
fn a_running_span_goes_to_the_sender_lane_only() {
    let (mut publisher, mut lanes) = fan_out(1);
    let draft = |kind: AppliedKind| Draft {
        action: None,
        kind,
        epoch: 1,
        position: Position { sample: 0, fraction: 0, denominator: 1 },
        playing: true,
        output_frame: 0,
        host_ns: Some(H0),
        frame_fs: 20_833_333_333,
        span_frames: 4_800,
        sample_rate: 48_000,
        device_rate: 48_000,
        speed: 1000,
        looped: None,
    };
    publisher.publish(draft(AppliedKind::Start));
    publisher.publish(draft(AppliedKind::Span));
    publisher.publish(draft(AppliedKind::Basis));
    let kinds = |lane: &mut Consumer| drained(lane).iter().map(|e| (e.kind, e.publication)).collect::<Vec<_>>();
    assert_eq!(kinds(&mut lanes.ledger), [(AppliedKind::Start, 0), (AppliedKind::Basis, 2)]);
    assert_eq!(kinds(&mut lanes.sender), [(AppliedKind::Start, 0), (AppliedKind::Span, 1), (AppliedKind::Basis, 2)]);
}
