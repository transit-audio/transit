//! Option B (ADR 0073 release gate 2): a loss at the Record press caused by an audio-thread stall is
//! reported on the take, never silent; through the attached host on the device-free Player. The
//! audio thread's keyed checks (K1, K2) are stood in for by the reader's test mark, set where the
//! audio thread would set it: after the placement (review delta4 section 2: the mark follows Main's
//! drain, before the Stop's receipt) or before it on a pass started from stop (sections 3A and 3B).
//! And the ordinary order never marks: punches, punch-outs and immediate re-punches through the real
//! host frame loop, with the host's steps and the audio blocks interleaved at varying phase.
use super::*;
use transit_engine::recording_notice::{MIDI_PRESS_INTERRUPTED, MIDI_PRESS_LOST};
use transit_engine::take_placement::PRESS_INTERRUPTED_NOTE;
use transit_model::TrackId;

const SAID: &str = "the audio engine was interrupted while recording began";

fn note(frame: u64, track: TrackId, key: u8, on: bool) -> transit_playback::midi_capture::CapturedEvent {
    let message = if on {
        transit_mix::Message::NoteOn { key, velocity: 100, id: transit_mix::NoteId::NONE }
    } else {
        transit_mix::Message::NoteOff { key, velocity: 0, id: transit_mix::NoteId::NONE }
    };
    transit_playback::midi_capture::CapturedEvent {
        frame,
        track,
        channel: 0,
        message,
        approximate: false,
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: false,
        ticket: 0,
    }
}

/// The tracks an interruption notice (or, with `lost`, a ring-overflow notice) was said of since `from`.
fn noticed(app: &StudioApp, from: transit_engine::notice::EventId, lost: bool) -> Vec<String> {
    let id = if lost { MIDI_PRESS_LOST.id } else { MIDI_PRESS_INTERRUPTED.id };
    app.engine.notices().since(from).filter(|e| e.class.id == id).map(|e| e.subject.name().to_string()).collect()
}

fn latched(app: &mut StudioApp) -> transit_playback::record::start::Point {
    until(app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    player(app).midi_recording_latch().expect("latched")
}

/// B3 (i), review delta4 section 2: a punch is stopped and placed before the audio thread's look
/// marks it (the mark follows Main's drain); the Stop's receipt comes after the mark, and the host
/// says the interruption then, once, leading the report, on the pass's MIDI track.
#[test]
fn an_interruption_marked_after_the_placement_is_said_at_the_receipt_that_follows_it() {
    let (mut app, _dir) = armed();
    let t = app.engine.session().tracks[0].id;
    cmd(&mut app, "transport.play", json!({})).unwrap();
    until(&mut app, 200, |a| a.lifecycle.phase == TransportPhase::Playing);
    steps(&mut app, 3);
    let from = app.engine.notices().mark();
    cmd(&mut app, "transport.record", json!({})).unwrap();
    let reader = player(&app).midi_recording_reader().expect("prepared");
    let latch = latched(&mut app);
    player(&app).inject_midi_capture(note(latch.output_frame + 10, t, 60, true));
    steps(&mut app, 3);
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    assert!(app.take_plan.is_none(), "the pass is placed before the Stop's receipt");
    assert!(!app.pass_report.clone().unwrap_or_default().contains(SAID), "nothing marked yet");
    reader.mark_press_interrupted_for_test();
    until(&mut app, 200, |a| a.lifecycle.phase == TransportPhase::Stopped);
    let report = app.pass_report.clone().unwrap_or_default();
    assert_eq!(report.matches(SAID).count(), 1, "said once, at the receipt: {report}");
    assert!(report.starts_with(PRESS_INTERRUPTED_NOTE), "it leads the report: {report}");
    assert_eq!(app.status.to_string(), report, "the status line says it");
    let name = app.engine.session().track(t).unwrap().name.clone();
    assert_eq!(noticed(&app, from, false), vec![name], "one notice, on the pass's MIDI track");
    steps(&mut app, 5);
    assert_eq!(noticed(&app, from, false).len(), 1, "never said twice");
}

/// B3 (ii), review delta4 sections 3A and 3B with B a pass started from stop (no press): the mark is
/// read for every ticketed pass, not only a pressed one.
#[test]
fn an_interruption_of_a_pass_started_from_stop_is_said() {
    let (mut app, _dir) = armed();
    let t = app.engine.session().tracks[0].id;
    let from = app.engine.notices().mark();
    cmd(&mut app, "transport.record", json!({})).unwrap();
    let reader = player(&app).midi_recording_reader().expect("prepared");
    let latch = latched(&mut app);
    assert!(reader.press().is_none(), "a pass started from stop has no press");
    reader.mark_press_interrupted_for_test();
    player(&app).inject_midi_capture(note(latch.output_frame + 10, t, 60, true));
    steps(&mut app, 3);
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 200, |a| a.lifecycle.phase == TransportPhase::Stopped);
    let report = app.pass_report.clone().unwrap_or_default();
    assert_eq!(report.matches(SAID).count(), 1, "said once: {report}");
    assert_eq!(noticed(&app, from, false).len(), 1, "one notice");
}

const LOST: &str = "more arrived than could be held";

/// Qualifying review 2A: the ring overflow's mark set by a stalled callback AFTER a live journal
/// update froze the press into the plan with no loss, and before the Stop: the placement reads the
/// mark again and says it, once, on the pass's MIDI track; the frozen value never hides it.
#[test]
fn a_ring_overflow_marked_after_the_press_was_frozen_is_said_with_the_placement() {
    let (mut app, _dir) = armed();
    let t = app.engine.session().tracks[0].id;
    cmd(&mut app, "transport.play", json!({})).unwrap();
    until(&mut app, 200, |a| a.lifecycle.phase == TransportPhase::Playing);
    steps(&mut app, 3);
    let from = app.engine.notices().mark();
    cmd(&mut app, "transport.record", json!({})).unwrap();
    let reader = player(&app).midi_recording_reader().expect("prepared");
    assert!(reader.press().is_some(), "a punch in on the fly is pressed");
    let latch = latched(&mut app);
    player(&app).inject_midi_capture(note(latch.output_frame + 10, t, 60, true));
    steps(&mut app, 3);
    let frozen = app.take_plan.as_ref().and_then(|p| p.press.as_ref()).map(|p| p.press_lost);
    assert_eq!(frozen, Some(false), "a live journal update froze the press with no loss");
    reader.mark_press_lost_for_test();
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    assert!(app.take_plan.is_none(), "the pass is placed");
    let name = app.engine.session().track(t).unwrap().name.clone();
    assert_eq!(noticed(&app, from, true), vec![name], "said with the placement, on the pass's MIDI track");
    until(&mut app, 200, |a| a.lifecycle.phase == TransportPhase::Stopped);
    steps(&mut app, 5);
    assert_eq!(noticed(&app, from, true).len(), 1, "never said twice");
    let report = app.pass_report.clone().unwrap_or_default();
    assert_eq!(report.matches(LOST).count(), 1, "the report says it once: {report}");
}

/// Qualifying review 2A, the late case: the ring overflow's mark set after the placement (before the
/// Stop's receipt) is said at the receipt, once, leading the report, as a late interruption is.
#[test]
fn a_ring_overflow_marked_after_the_placement_is_said_at_the_receipt_that_follows_it() {
    let (mut app, _dir) = armed();
    let t = app.engine.session().tracks[0].id;
    cmd(&mut app, "transport.play", json!({})).unwrap();
    until(&mut app, 200, |a| a.lifecycle.phase == TransportPhase::Playing);
    steps(&mut app, 3);
    let from = app.engine.notices().mark();
    cmd(&mut app, "transport.record", json!({})).unwrap();
    let reader = player(&app).midi_recording_reader().expect("prepared");
    let latch = latched(&mut app);
    player(&app).inject_midi_capture(note(latch.output_frame + 10, t, 60, true));
    steps(&mut app, 3);
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    assert!(app.take_plan.is_none(), "the pass is placed before the Stop's receipt");
    assert!(noticed(&app, from, true).is_empty(), "nothing marked yet");
    reader.mark_press_lost_for_test();
    until(&mut app, 200, |a| a.lifecycle.phase == TransportPhase::Stopped);
    let report = app.pass_report.clone().unwrap_or_default();
    assert_eq!(report.matches(LOST).count(), 1, "said once, at the receipt: {report}");
    assert!(report.starts_with(transit_engine::take_placement::PRESS_LOST_NOTE), "it leads the report: {report}");
    assert_eq!(app.status.to_string(), report, "the status line says it");
    let name = app.engine.session().track(t).unwrap().name.clone();
    assert_eq!(noticed(&app, from, true), vec![name], "one notice, on the pass's MIDI track");
    steps(&mut app, 5);
    assert_eq!(noticed(&app, from, true).len(), 1, "never said twice");
}

/// No false positive in the Studio host's order (the assessment's claim, proved): 200 rounds of a
/// punch in on the fly, a punch out and an immediate re-punch, then a punch out, through the real
/// host frame loop on the device-free Player, with the host's frames and the audio blocks
/// interleaved at a phase that varies per round (host frames with no audio block between the
/// gestures). No pass is ever marked interrupted or said to have lost MIDI.
#[test]
fn ordinary_punches_and_immediate_re_punches_never_mark_an_interruption() {
    let (mut app, _dir) = armed();
    let t = app.engine.session().tracks[0].id;
    cmd(&mut app, "transport.play", json!({})).unwrap();
    until(&mut app, 200, |a| a.lifecycle.phase == TransportPhase::Playing);
    steps(&mut app, 3);
    let from = app.engine.notices().mark();
    let mut passes = 0;
    let mut readers = Vec::new();
    for round in 0..200usize {
        let (a, b, c) = (round % 4, (round / 4) % 4, (round / 16) % 3);
        cmd(&mut app, "transport.record", json!({})).unwrap();
        readers.push(player(&app).midi_recording_reader().expect("prepared"));
        for _ in 0..a {
            host_only(&mut app);
        }
        let latch = latched(&mut app);
        player(&app).inject_midi_capture(note(latch.output_frame + 5, t, 60, true));
        steps(&mut app, 1 + b);
        // Punch out and straight back in: the second tap waits for the first pass's placement.
        app.pass_report = None;
        cmd(&mut app, "transport.record", json!({})).unwrap();
        for _ in 0..c {
            host_only(&mut app);
        }
        cmd(&mut app, "transport.record", json!({})).unwrap();
        until(&mut app, 400, |a| a.pass_report.is_some() && matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
        let first = app.pass_report.take().unwrap_or_default();
        readers.push(player(&app).midi_recording_reader().expect("the re-punch is prepared"));
        let latch = player(&app).midi_recording_latch().expect("latched");
        player(&app).inject_midi_capture(note(latch.output_frame + 5, t, 62, true));
        steps(&mut app, 1 + a);
        cmd(&mut app, "transport.record", json!({})).unwrap();
        for _ in 0..b {
            host_only(&mut app);
        }
        until(&mut app, 400, |a| a.pass_report.is_some() && a.take_plan.is_none() && a.lifecycle.phase == TransportPhase::Playing);
        let second = app.pass_report.clone().unwrap_or_default();
        for report in [&first, &second] {
            assert!(!report.contains(SAID) && !report.contains("may be missing"), "round {round}: {report}");
        }
        assert!(readers.iter().rev().take(2).all(|r| !r.press_interrupted()), "round {round}: a pass marked");
        passes += 2;
    }
    assert_eq!(passes, 400);
    assert!(noticed(&app, from, false).is_empty() && noticed(&app, from, true).is_empty(), "no pass said a loss at its press");
}
