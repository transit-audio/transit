//! A Play-family start submitted before a MIDI pass, whose receipt or playback is still
//! outstanding when the pass is under way (ADR 0062 section 4, "Play A, then Record"; slice S2e
//! keeps these reachable): its late refusal leaves the pass to the user's Stop and the take is
//! placed once; bounded playback started before a punch Record ends the pass at its natural end,
//! retaining the endpoint; a failed stage before the start's receipt finalizes the pass once.
//!
//! Commands, the delivery seams and the device-free Player only. All three scripts preserve main's
//! behavior and passed unchanged on 67c4935a; they cover reachable pre-pass starts, not the removed
//! compatibility starts admitted during a pass.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Services, StudioApp};
use serde_json::json;
use transit_model::TrackId;

/// The timeline's last position (`transit_time::MAX_POSITION`): Play Edit over an empty selection
/// there is refused by the audio thread before it touches the transport.
const LAST: i64 = 1 << 40;
const OUT_OF_RANGE: &str = "The audio engine can't go there: the position is out of range.";

fn app() -> StudioApp {
    let engine = transit_engine::Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    for _ in 0..3 {
        step(&mut app);
    }
    app
}

/// One audio block, then the host step.
fn step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
}

/// An armed MIDI track, the session reaching the Player.
fn armed(dir: &transit_test_support::TestDir) -> (StudioApp, TrackId) {
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    for _ in 0..3 {
        step(&mut app);
    }
    (app, t)
}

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

/// Step until the pass has latched (the transport reports recording), then capture one note after
/// the latch and step it into the take.
fn record_one_note(app: &mut StudioApp, t: TrackId) {
    for _ in 0..400 {
        if app.engine.transport.recording && app.player.as_ref().unwrap().midi_recording_latch().is_some() {
            break;
        }
        step(app);
    }
    assert!(app.engine.transport.recording, "the pass latched: {}", app.status);
    let latch = app.player.as_ref().unwrap().midi_recording_latch().unwrap().output_frame;
    app.player.as_ref().unwrap().inject_midi_capture(note(latch + 100, t, 60, true));
    app.player.as_ref().unwrap().inject_midi_capture(note(latch + 2_000, t, 60, false));
    for _ in 0..8 {
        step(app);
    }
}

/// The clips on `t`: (start, length).
fn clips(app: &StudioApp, t: TrackId) -> Vec<(i64, i64)> {
    app.engine.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.length)).collect()
}

/// A Play submitted while stopped, its refusal held; a Record admitted while it is pending (a pass
/// from stopped, which plays by itself); the Play's late refusal is shown and ends nothing: the
/// pass records on, the user's Stop places the take once, and a second Stop places nothing more.
#[test]
fn an_older_pre_pass_plays_late_refusal_leaves_the_pass_to_the_stop() {
    let dir = transit_test_support::TestDir::new("pre-pass-refusal");
    let (mut app, t) = armed(&dir);
    app.run("edit.select", json!({"start": LAST, "end": LAST})).unwrap();
    app.player.as_ref().unwrap().hold_notices(true);
    assert_eq!(app.run("transport.play_selection", json!({})).unwrap()["transport"], "submitted");
    app.run("transport.record", json!({})).unwrap();
    app.run("edit.select", json!({"start": 0, "end": 0})).unwrap();
    step(&mut app);
    app.player.as_ref().unwrap().hold_notices(false);
    let mut refused = false;
    for _ in 0..4 {
        step(&mut app);
        refused |= app.status == OUT_OF_RANGE;
    }
    assert!(refused, "the late refusal was shown");
    record_one_note(&mut app, t);
    assert!(app.engine.transport.recording, "the pass records on after the late refusal: {}", app.status);
    assert!(clips(&app, t).is_empty(), "nothing placed before the Stop");
    app.run("transport.stop", json!({})).unwrap();
    for _ in 0..6 {
        step(&mut app);
    }
    let placed = clips(&app, t);
    assert_eq!(placed.len(), 1, "the take placed once: {placed:?}");
    app.run("transport.stop", json!({})).unwrap();
    for _ in 0..6 {
        step(&mut app);
    }
    assert_eq!(clips(&app, t), placed, "a second Stop places nothing more");
    assert!(!app.engine.transport.recording && !app.is_playing());
}

/// Bounded playback (Play Selection over one second) started before a punch Record: the pass
/// latches while it plays, and the selection's natural end ends the pass (O6 in Recording): the
/// take is placed once, playback stops, and the endpoint is retained for MIDI Continue.
#[test]
fn bounded_playback_started_before_a_punch_record_ends_the_pass_at_its_natural_end() {
    let dir = transit_test_support::TestDir::new("pre-pass-natural-end");
    let (mut app, t) = armed(&dir);
    app.run("edit.select", json!({"start": 0, "end": 48_000})).unwrap();
    assert_eq!(app.run("transport.play_selection", json!({})).unwrap()["transport"], "submitted");
    for _ in 0..4 {
        step(&mut app);
    }
    assert!(app.is_playing());
    app.run("transport.record", json!({})).unwrap();
    record_one_note(&mut app, t);
    for _ in 0..200 {
        if !app.is_playing() {
            break;
        }
        step(&mut app);
    }
    for _ in 0..6 {
        step(&mut app);
    }
    assert!(!app.is_playing() && !app.engine.transport.recording, "{}", app.status);
    assert_eq!(clips(&app, t).len(), 1, "the take placed once");
    assert_eq!(app.retained(), 48_000, "the selection's endpoint is retained");
}

/// A Play submitted while stopped, its receipt held; Record admitted before any audio block, with a
/// count-in; the pass's start stage fails before the Play's receipt. O4 releases the prepared
/// resources, and the later Play refusal leaves the transport stopped with no tracked requests.
#[test]
fn a_failed_stage_before_an_older_plays_receipt_finalizes_once() {
    let dir = transit_test_support::TestDir::new("pre-pass-failed-stage");
    let (mut app, _t) = armed(&dir);
    app.ui.count_in = true;
    app.ui.count_in_bars = 1;
    app.run("edit.select", json!({"start": LAST, "end": LAST})).unwrap();
    app.player.as_ref().unwrap().hold_notices(true);
    assert_eq!(app.run("transport.play_selection", json!({})).unwrap()["transport"], "submitted");
    app.run("transport.record", json!({})).unwrap();
    for _ in 0..3 {
        step(&mut app);
    }
    assert!(app.player.as_ref().unwrap().fail_record_start_for_test(transit_playback::StartFailure::Clock), "{}", app.status);
    step(&mut app);
    assert!(!app.take_resources(), "finalized by the failed stage");
    let after_failure = app.status.clone();
    app.player.as_ref().unwrap().hold_notices(false);
    for _ in 0..4 {
        step(&mut app);
    }
    assert!(!app.take_resources() && !app.engine.transport.recording && !app.is_playing(), "after {after_failure:?}: {}", app.status);
    let t = app.lifecycle.requests.tracked();
    assert!(!t.record_off && t.none(), "no second record-off: {t:?}");
}
