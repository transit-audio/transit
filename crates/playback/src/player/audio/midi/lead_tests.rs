//! ADR 0073 amendment A1 (S1-λ): every captured live MIDI event keeps its delivery stamp (the
//! mapped arrival plus the ingress lookahead, what the instrument is given) and the lookahead
//! itself, so its arrival stamp is their difference; recording the lookahead changes no live
//! scheduling path (the judge's replacement of A1.2), and the stamps are the event's own: an event
//! the engine admits late keeps the frames its arrival gives, never the admission's or the render's
//! (the maintainer, 2026-12-12: "Accept placement at the original intended delivery time when engine
//! scheduling causes lateness").
//!
//! Recorded MIDI under SENT does not exist (A1.3: SENT follows from an audio input's return path);
//! these tests cover the stamps HEARD and MONITORED place from.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::tests::{Rig, recording};
use super::*;
use crate::player::native::LOOKAHEAD;
use transit_mix::{EventOutcome, Message, NoteId};

/// Production's lookahead on every packet of these tests.
fn production(mut packet: Packet) -> Packet {
    packet.lookahead = LOOKAHEAD;
    packet
}

/// A captured event carries its delivery frame (arrival + 128) and the lookahead it was given, for
/// a mapped and for an unclocked (approximate) event. Base: `CapturedEvent` has no `lead`, and the
/// arrival cannot be recovered from the capture. Control: capturing `lead: 0` fails here.
#[test]
fn a_captured_event_keeps_its_delivery_frame_and_its_lookahead() {
    for device in [44_100u32, 48_000, 96_000] {
        let mut rig = Rig::new(device);
        recording(&mut rig);
        let on = production(rig.packet(100, 0, false));
        rig.lane.send_note(on, action_lane::NoteKind::On).unwrap();
        rig.render(512);
        rig.capture.poll();
        let got: Vec<_> = rig.capture.events().iter().map(|e| (e.frame, e.lead, e.approximate)).collect();
        assert_eq!(got, [(100 + u64::from(LOOKAHEAD), LOOKAHEAD, false)], "{device}: mapped");
        // Unclocked: the consumed ordinal at admission plus the same lookahead, flagged.
        let off = production(rig.packet(0, 1, true));
        let next = rig.audio.transport.timeline.next_output();
        rig.audio.transport.clock_map = None;
        rig.lane.send_note(off, action_lane::NoteKind::Off).unwrap();
        rig.render(512);
        rig.capture.poll();
        let e = rig.capture.events()[1];
        assert_eq!((e.frame, e.lead, e.approximate), (next + u64::from(LOOKAHEAD), LOOKAHEAD, true), "{device}: unclocked");
    }
}

/// What the instrument path did with one scripted sequence: per event, its arrival sequence, the
/// render frame it was due at and how it was queued.
fn delivered(rig: &Rig) -> Vec<(u64, Option<transit_mix::RenderFrame>, EventOutcome)> {
    rig.audio.plans.engine().event_tap().iter().map(|r| (r.arrival.sequence, r.due, r.outcome)).collect()
}

/// One scripted ingress sequence through the real callback at `block` frames: notes and a pedal
/// near block edges, a note-off, a late arrival (its mapped frame already rendered), then the same
/// with the clock map gone (fallback timing). `capture` records it as a pass would.
fn scripted(device: u32, block: usize, capture: bool) -> (Vec<(u64, Option<transit_mix::RenderFrame>, EventOutcome)>, Vec<(u64, u32)>) {
    let mut rig = Rig::new(device);
    if capture {
        recording(&mut rig);
    } else {
        rig.audio.transport.playing = true;
    }
    let edge = block as u64;
    let frames = [edge - 1, edge, edge + 1, 2 * edge + 7];
    for (seq, f) in frames.iter().enumerate() {
        let packet = production(rig.packet(*f, seq as u64, seq == 2));
        rig.lane.send_note(packet, if seq == 2 { action_lane::NoteKind::Off } else { action_lane::NoteKind::On }).unwrap();
    }
    let mut pedal = production(rig.packet(3 * edge, 4, false));
    pedal.message = Message::Control { cc: 64, value: 127 };
    pedal.raw.bytes = [0xb0, 64, 127];
    rig.lane.send_note(pedal, action_lane::NoteKind::On).unwrap();
    for _ in 0..8 {
        rig.render(block);
    }
    // Late: arrives at a frame rendered long ago.
    let late = production(rig.packet(1, 5, false));
    rig.lane.send_note(late, action_lane::NoteKind::On).unwrap();
    rig.render(block);
    // Fallback timing: no map; a note and its release.
    let mut on = production(rig.packet(0, 6, false));
    on.message = Message::NoteOn { key: 62, velocity: 90, id: NoteId::NONE };
    let off = production(rig.packet(0, 7, true));
    rig.audio.transport.clock_map = None;
    rig.lane.send_note(on, action_lane::NoteKind::On).unwrap();
    rig.lane.send_note(off, action_lane::NoteKind::Off).unwrap();
    for _ in 0..(LOOKAHEAD as usize / block + 3) {
        rig.render(block);
    }
    rig.capture.poll();
    (delivered(&rig), rig.capture.events().iter().map(|e| (e.frame, e.lead)).collect())
}

/// The judge's invariant (codex-judge-0073-accept.md 1.3): recording placement changes no live
/// scheduling path. The same scripted sequence (mapped and fallback timing, block edges, a pedal, a
/// note-off, a late arrival) is delivered identically with and without a recording capturing it,
/// at 32, 128 and 512-frame callbacks and at equal and converted rates; every mapped event is due
/// at its arrival plus the full 128 frames, and the late one is reported late, not moved. Control:
/// the delivery stamp without the lookahead (no event is due 128 frames after its arrival) fails.
#[test]
fn live_delivery_keeps_its_lead_and_is_the_same_with_or_without_a_capture() {
    for block in [32usize, 128, 512] {
        for device in [48_000u32, 44_100] {
            let (with, captured) = scripted(device, block, true);
            let (without, none) = scripted(device, block, false);
            assert_eq!(with, without, "{device} {block}: capturing changed delivery");
            assert!(none.is_empty(), "{device} {block}: nothing captured while only playing");
            assert_eq!(with.len(), 8, "{device} {block}: every event reaches the instrument: {with:?}");
            assert!(captured.iter().all(|&(_, lead)| lead == LOOKAHEAD), "{device} {block}: {captured:?}");
            if device == 48_000 {
                let edge = block as u64;
                for (seq, f) in [edge - 1, edge, edge + 1, 2 * edge + 7, 3 * edge].iter().enumerate() {
                    let due = with.iter().find(|d| d.0 == seq as u64).unwrap().1;
                    assert_eq!(due, Some(transit_mix::RenderFrame(f + u64::from(LOOKAHEAD))), "{block}: seq {seq} keeps its full lead");
                }
                let late = with.iter().find(|d| d.0 == 5).unwrap();
                assert!(matches!(late.2, EventOutcome::QueuedLate { .. }), "{block}: the late arrival is reported late: {late:?}");
            }
        }
    }
}

/// The maintainer's paired test at the capture (2026-12-12), one fixture: (i) performer-late: the
/// arrival is 816 frames (17 ms) after the beat and admitted on time: its arrival stamp is beat +
/// 816; (ii) engine-late: the arrival is on the beat but the callback admits it after it has
/// rendered past it (QueuedLate): its arrival stamp is the beat and its delivery stamp the beat +
/// 128, never the admission or render frame. Placement (S6) reads only these stamps. Control:
/// stamping the capture from the frame being rendered at admission fails (ii).
#[test]
fn an_event_the_engine_admits_late_keeps_its_own_stamps_and_a_late_performance_stays_late() {
    let beat = 2_400u64;
    // (i) admitted on time.
    let mut rig = Rig::new(48_000);
    recording(&mut rig);
    let late_player = production(rig.packet(beat + 816, 0, false));
    rig.lane.send_note(late_player, action_lane::NoteKind::On).unwrap();
    rig.render(128);
    // (ii) on the beat, admitted after the engine rendered past it.
    let mut rig2 = Rig::new(48_000);
    recording(&mut rig2);
    for _ in 0..40 {
        rig2.render(128);
    }
    assert!(rig2.audio.transport.timeline.next_output() > beat + 816 + u64::from(LOOKAHEAD), "rendered past the beat");
    let on_beat = production(rig2.packet(beat, 0, false));
    rig2.lane.send_note(on_beat, action_lane::NoteKind::On).unwrap();
    rig2.render(128);
    let outcome = rig2.audio.plans.engine().event_tap().last().unwrap().outcome;
    assert!(matches!(outcome, EventOutcome::QueuedLate { .. }), "the engine admitted it late: {outcome:?}");
    for (r, arrival, what) in [(&mut rig, beat + 816, "performer-late"), (&mut rig2, beat, "engine-late")] {
        r.capture.poll();
        let e = r.capture.events()[0];
        assert_eq!((e.frame - u64::from(e.lead), e.frame), (arrival, arrival + u64::from(LOOKAHEAD)), "{what}");
    }
}

/// The judge's round 3 (codex-judge-0073-accept-r3.md): an event with its own valid mapping that
/// live source ordering postpones behind an earlier unclocked event of the same port keeps its own
/// stamps (its mapped arrival plus 128) and says its own mapping was valid (`unmapped` false), while
/// `approximate` still says how it was scheduled; the earlier event, unclocked, says `unmapped`.
/// Controls: capturing the postponed deadline (the inbox's raised frame) fails the frame; deriving
/// `unmapped` from the scheduling result fails the flag.
#[test]
fn an_event_postponed_by_source_ordering_keeps_its_own_stamps_and_mapping_quality() {
    let mut rig = Rig::new(48_000);
    recording(&mut rig);
    for _ in 0..8 {
        rig.render(32);
    }
    let n0 = rig.audio.transport.timeline.next_output();
    let early = production(rig.packet(n0, 0, false));
    let mapped = production(rig.packet(n0 - 100, 1, true));
    let map = rig.audio.transport.clock_map;
    rig.audio.transport.clock_map = None;
    rig.lane.send_note(early, action_lane::NoteKind::On).unwrap();
    rig.render(32);
    rig.audio.transport.clock_map = map;
    rig.lane.send_note(mapped, action_lane::NoteKind::Off).unwrap();
    rig.render(32);
    let results: Vec<_> = std::iter::from_fn(|| rig.lane.reclaim()).map(|r| r.handler_result).collect();
    assert_eq!(results, [Some(ActionResult::MidiBufferedApproximate); 2], "unclocked, then postponed behind it");
    rig.capture.poll();
    let got: Vec<_> = rig.capture.events().iter().map(|e| (e.frame, e.lead, e.unmapped, e.approximate)).collect();
    let lead = u64::from(LOOKAHEAD);
    assert_eq!(got, [(n0 + lead, LOOKAHEAD, true, true), (n0 - 100 + lead, LOOKAHEAD, false, true)]);
}
