//! The status line at the end of a recording pass (ADR 0062 S2d): "Stop pending" is written when
//! the Stop is submitted, before the pass is finalized, so the take's placement summary and its
//! warnings replace it and stay after the Stop completes ("Stopped" replaces only "Stop pending");
//! the lap limit's note follows the placement summary; a Record refused by its receipt says why
//! where the base says it. Commands and the device-free Player only,
//! so the same file builds on the base the slice changes: the texts pinned here are what that base
//! shows for the same script (run there on a `git archive` copy in a fresh target).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Services, StudioApp};
use serde_json::json;
use transit_model::TrackId;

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

fn until(app: &mut StudioApp, limit: usize, done: impl Fn(&StudioApp) -> bool) {
    for _ in 0..limit {
        if done(app) {
            return;
        }
        step(app);
    }
    assert!(done(app), "not reached in {limit} steps: {}", app.status);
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

/// An armed MIDI track recording from stopped, latched, with one note captured.
fn midi_pass(dir: &transit_test_support::TestDir) -> StudioApp {
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| a.is_playing() && a.player.as_ref().unwrap().midi_recording_latch().is_some());
    let latch = app.player.as_ref().unwrap().midi_recording_latch().unwrap().output_frame;
    app.player.as_ref().unwrap().inject_midi_capture(note(latch + 100, t, 60, true));
    app.player.as_ref().unwrap().inject_midi_capture(note(latch + 2_000, t, 60, false));
    for _ in 0..8 {
        step(&mut app);
    }
    app
}

/// Stop ends a MIDI pass: the line says what was recorded, right after the Stop and after the Stop
/// completes.
#[test]
fn a_midi_take_ended_by_stop_keeps_its_summary_after_the_stop_completes() {
    let dir = transit_test_support::TestDir::new("status-order-midi");
    let mut app = midi_pass(&dir);
    app.run("transport.stop", json!({})).unwrap();
    assert_eq!(app.status, "Recorded 1 MIDI clip (1 note) on MIDI 1", "right after the Stop");
    until(&mut app, 50, |a| !a.is_playing());
    // The Stop's acknowledgment and its record-off's receipt are drained within these steps.
    for _ in 0..10 {
        step(&mut app);
    }
    assert_eq!(app.status, "Recorded 1 MIDI clip (1 note) on MIDI 1", "after the Stop completed");
}

/// Stop during a count-in: nothing is placed, so "Stop pending" (written before the finalization)
/// stays until the Stop completes, which says "Stopped".
#[test]
fn stop_during_a_count_in_says_stop_pending_then_stopped() {
    let dir = transit_test_support::TestDir::new("status-order-count-in");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    app.ui.count_in = true;
    app.ui.count_in_bars = 1;
    // This Player's missing live input is said in the first steps after the arm; said before the
    // Record and cleared, as a Note it would otherwise stay above the transport's state texts
    // for its span (record section 12, rule 1).
    for _ in 0..3 {
        step(&mut app);
    }
    app.status.clear();
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 50, |a| a.is_playing() || a.player.as_ref().unwrap().count_in().is_some());
    for _ in 0..3 {
        step(&mut app);
    }
    assert!(app.player.as_ref().unwrap().midi_recording_latch().is_none(), "still counting in: {}", app.status);
    app.run("transport.stop", json!({})).unwrap();
    assert_eq!(app.status, "Stop pending", "right after the Stop");
    for _ in 0..10 {
        step(&mut app);
    }
    assert_eq!(app.status, "Stopped", "after the Stop completed");
}

/// A session replaced by one at another sample rate, its reset's Stop acknowledged by the audio
/// side, then Play before a host step published the replacement: the Play's preconditions reopen
/// the device, and the Play starts on the new Player: "Play pending", then "Playing".
#[test]
fn a_play_that_reopens_the_device_says_play_pending_then_playing() {
    let mut app = app();
    app.reopen_with = Some(Box::new(|session, _| transit_playback::Player::prepare_device_free(session).unwrap()));
    app.run("session.new", json!({"sample_rate": 44_100})).unwrap();
    app.player.as_ref().unwrap().step_device_free();
    app.run("transport.play", json!({})).unwrap();
    assert_eq!(app.player.as_ref().unwrap().device_rate, 44_100, "reopened inside the Play");
    assert_eq!(app.status, "Play pending", "right after the Play");
    until(&mut app, 20, |a| a.is_playing());
    for _ in 0..3 {
        step(&mut app);
    }
    assert_eq!(app.status, "Playing");
}

/// A take-safe locate (a Locate while recording) finalizes the pass: the line says what was
/// recorded until the resumed pass says otherwise.
#[test]
fn a_take_safe_locate_shows_the_take_summary() {
    let dir = transit_test_support::TestDir::new("status-order-locate");
    let mut app = midi_pass(&dir);
    app.run("transport.locate", json!({"at": 96_000})).unwrap();
    assert_eq!(app.status, "Recorded 1 MIDI clip (1 note) on MIDI 1", "right after the Locate");
}

/// Cycle recording ended at its lap limit: the note follows the placement summary, and both stay
/// after the Stop completes.
#[test]
fn the_lap_limit_note_follows_the_take_summary() {
    let dir = transit_test_support::TestDir::new("status-order-laps");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    // A loop of 0.8 s at 48 kHz (75 blocks of 512 frames).
    app.run("transport.loop", json!({"start": 38_400, "end": 76_800})).unwrap();
    app.run("options.loop_playback", json!({"value": true})).unwrap();
    app.test_lap_limit = Some(2);
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 600, |a| a.status.contains("ended at its limit"));
    until(&mut app, 50, |a| !a.is_playing());
    // The Stop's acknowledgment and its record-off's receipt are drained within these steps.
    for _ in 0..10 {
        step(&mut app);
    }
    assert_eq!(app.status, "Recorded no MIDI notes. Cycle recording ended at its limit of 2 laps; press Record to continue.");
}

/// A Record refused by its receipt: the audio thread refuses the Record command itself, here
/// because its ticket had already ended (`fail_record_start_for_test` stands in for the audio
/// thread's own failure, which a real refusal publishes together with it: the hook runs after the
/// Record is in the lane and before the block that handles it), and the step after it drains that
/// refusal. From stopped and as a punch while playing: the line after the Record and after each
/// step, as the base shows them; the pass is not left open (no MIDI pass, no journal) and the
/// transport is where the base leaves it.
#[test]
fn a_record_refused_by_its_receipt_shows_the_base_texts_and_releases_the_take() {
    for punch in [false, true] {
        let dir = transit_test_support::TestDir::new("status-order-refused");
        let mut app = app();
        app.autosave_dir = Some(dir.join("Autosave"));
        let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
        app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
        if punch {
            app.run("transport.play", json!({})).unwrap();
            until(&mut app, 20, |a| a.is_playing());
        }
        // The session with the armed track reaches the Player (so the Record goes straight to the
        // audio thread, and its refusal and the ended ticket arrive together, as a real refusal's
        // do), and the missing live input of this Player has said so before the Record.
        for _ in 0..3 {
            step(&mut app);
        }
        // That Note would stay above the Record's state text for its span (record section 12,
        // rule 1); the texts compared here are the Record's.
        app.status.clear();
        app.run("transport.record", json!({})).unwrap();
        let mut texts = vec![app.status.clone()];
        let failure = transit_playback::record::start::StartFailure::Position;
        assert!(app.player.as_ref().unwrap().fail_record_start_for_test(failure), "punch {punch}: the ticket was live");
        for _ in 0..6 {
            step(&mut app);
            if texts.last() != Some(&app.status) {
                texts.push(app.status.clone());
            }
        }
        assert_eq!(texts, ["Record pending", "Recording was canceled before it could start."], "punch {punch}: the base's texts");
        let p = app.player.as_ref().unwrap();
        assert!(p.midi_recording_snapshot().is_none() && app.midi_journal.is_none(), "punch {punch}: no pass left open");
        assert_eq!(app.is_playing(), punch, "punch {punch}: the transport as the base leaves it");
    }
}
