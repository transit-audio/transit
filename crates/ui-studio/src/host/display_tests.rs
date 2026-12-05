//! The status line's display arbitration (ADR 0062 section 12, slice S2f): the twelve sequences
//! of tables D, each as its own test, and B5, B6 and the lap limit's note. Commands, the
//! device-free Player and its test seams only, so the same file builds on the base the slice
//! changes (the line is read as text, `to_string`), and each test was run there too (the hand-back
//! names which differ), except `plugin_browser_compares_the_message_revision`, which calls the
//! slice's comparison. A Note is the refusal of an unknown command, which `run` says.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::host::lifecycle::TransportPhase;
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
    app.status.clear();
    app
}

/// One audio block, then the host step.
fn step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
}

/// The host step alone: nothing the Player was sent is applied in it.
fn host_only(app: &mut StudioApp) {
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
}

/// The line as shown.
fn line(app: &StudioApp) -> String {
    app.status.to_string()
}

/// Steps until `done` (at most `limit`), then three more.
fn until(app: &mut StudioApp, limit: usize, done: impl Fn(&StudioApp) -> bool) {
    for _ in 0..limit {
        if done(app) {
            break;
        }
        step(app);
    }
    assert!(done(app), "not reached in {limit} steps: {}", line(app));
    for _ in 0..3 {
        step(app);
    }
}

/// A Note (N): an unknown command's refusal, said by `run`.
fn note(app: &mut StudioApp) -> String {
    assert!(app.run("transport.no_such_command", json!({})).is_err());
    let text = line(app);
    assert!(!text.is_empty());
    text
}

/// The message ages out: the line's aging clock, its span passed.
fn age_out(app: &mut StudioApp) {
    let mut age = crate::status::StatusAge::default();
    age.tick(&mut app.status, 0.0, 1);
    age.tick(&mut app.status, crate::status::STATUS_SECS + 1.0, 2);
}

fn playing() -> StudioApp {
    let mut app = app();
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 40, StudioApp::is_playing);
    app
}

/// An armed MIDI track and a one-bar count-in: Record from stopped counts in for 2 s.
fn counting_in(dir: &transit_test_support::TestDir) -> StudioApp {
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    app.ui.count_in = true;
    app.ui.count_in_bars = 1;
    // This Player's missing live input is said in the first steps after the arm.
    for _ in 0..3 {
        step(&mut app);
    }
    app.status.clear();
    app
}

fn in_count_in(app: &StudioApp) -> bool {
    matches!(app.lifecycle.phase, TransportPhase::CountIn { .. })
}

fn in_recording(app: &StudioApp) -> bool {
    matches!(app.lifecycle.phase, TransportPhase::Recording { .. })
}

/// D1: StartPending "Play pending"; a failure F (N): F; Play applied (the line showed a Note):
/// Playing, no outcome: F; F ages out: empty.
#[test]
fn play_pending_then_failure_then_applied_keeps_the_failure() {
    let mut app = app();
    app.run("transport.play", json!({})).unwrap();
    assert_eq!(line(&app), "Play pending");
    let f = note(&mut app);
    until(&mut app, 40, StudioApp::is_playing);
    assert_eq!(line(&app), f, "no \"Playing\" over the Note");
    age_out(&mut app);
    assert_eq!(line(&app), "");
}

/// D2: RecordPending with a count-in "Count-in"; F: F; stage CountingIn (the line showed a Note,
/// the state keeps its revision): F; F ages out: "Count-in"; stage Started (the line showed a
/// state, none live after): "Recording" (O).
#[test]
fn a_failure_survives_admission_into_the_count_in() {
    let dir = transit_test_support::TestDir::new("display-d2");
    let mut app = counting_in(&dir);
    app.run("transport.record", json!({})).unwrap();
    assert_eq!(line(&app), "Count-in");
    let f = note(&mut app);
    until(&mut app, 50, in_count_in);
    assert_eq!(line(&app), f);
    age_out(&mut app);
    assert_eq!(line(&app), "Count-in");
    until(&mut app, 400, in_recording);
    assert_eq!(line(&app), "Recording");
}

/// D3: CountIn "Count-in"; a message M (N): M; eight seconds of frame clock: "Count-in".
#[test]
fn a_message_during_a_long_count_in_ages_back_to_count_in() {
    let dir = transit_test_support::TestDir::new("display-d3");
    let mut app = counting_in(&dir);
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 50, in_count_in);
    assert_eq!(line(&app), "Count-in");
    let m = note(&mut app);
    assert_eq!(line(&app), m);
    age_out(&mut app);
    assert!(in_count_in(&app));
    assert_eq!(line(&app), "Count-in");
}

/// D4: StartPending "Play pending"; Play applied: "Playing" (O); Stop admitted (the line showed an
/// Outcome; a fresh revision): "Stop pending"; the frontier (a state shown, none live): "Stopped" (O).
#[test]
fn three_transitions_arbitrate_in_order() {
    let mut app = app();
    app.run("transport.play", json!({})).unwrap();
    assert_eq!(line(&app), "Play pending");
    until(&mut app, 40, StudioApp::is_playing);
    assert_eq!(line(&app), "Playing");
    app.run("transport.stop", json!({})).unwrap();
    assert_eq!(line(&app), "Stop pending");
    until(&mut app, 40, |a| !a.is_playing() && a.lifecycle.phase == TransportPhase::Stopped);
    assert_eq!(line(&app), "Stopped");
}

/// D5: StopPending "Stop pending"; F (N): F; the frontier (the line showed a Note): Stopped, no
/// outcome: F; F ages out: empty.
#[test]
fn a_refusal_during_stop_pending_stays_and_ages_to_empty() {
    let mut app = playing();
    app.run("transport.stop", json!({})).unwrap();
    assert_eq!(line(&app), "Stop pending");
    let f = note(&mut app);
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Stopped);
    assert_eq!(line(&app), f);
    age_out(&mut app);
    assert_eq!(line(&app), "");
}

/// D6: Playing, "Playing" (O); All Notes Off (the line showed an Outcome): "All MIDI notes off
/// pending"; the release frontier (a state shown, none live): "All MIDI notes off" (O).
#[test]
fn notes_off_pending_shows_over_an_old_outcome() {
    let mut app = playing();
    assert_eq!(line(&app), "Playing");
    app.run("event.all_notes_off", json!({})).unwrap();
    assert_eq!(line(&app), "All MIDI notes off pending");
    until(&mut app, 20, |a| !a.lifecycle.requests.tracked().release);
    assert_eq!(line(&app), "All MIDI notes off");
}

/// D7: Stopped, F (N): F; Play (the line showed a Note, no old state: revision 0): F; F ages
/// out: "Play pending"; Play applied: "Playing" (O).
#[test]
fn a_note_before_the_first_state_stays_on_top() {
    let mut app = app();
    let f = note(&mut app);
    app.run("transport.play", json!({})).unwrap();
    assert_eq!(line(&app), f, "the Note stays on top of the new state");
    age_out(&mut app);
    assert_eq!(line(&app), "Play pending");
    until(&mut app, 40, StudioApp::is_playing);
    assert_eq!(line(&app), "Playing");
}

/// D8: Playing; All Notes Off: "All MIDI notes off pending"; Stop (the phase's text outranks the
/// release): "Stop pending"; the release frontier (a state still live): "Stop pending", no
/// outcome; the Stop frontier (none live): "Stopped" (O). The frontiers are held while the audio
/// side applies the release, so the release's frontier is drained before the Stop is applied.
#[test]
fn release_completing_during_stop_pending_keeps_stop_pending() {
    let mut app = playing();
    let p = app.player.as_ref().unwrap();
    p.hold_frontiers(true).unwrap();
    app.run("event.all_notes_off", json!({})).unwrap();
    assert_eq!(line(&app), "All MIDI notes off pending");
    app.player.as_ref().unwrap().step_device_free();
    app.run("transport.stop", json!({})).unwrap();
    assert_eq!(line(&app), "Stop pending");
    app.player.as_ref().unwrap().hold_frontiers(false).unwrap();
    host_only(&mut app);
    assert!(!app.lifecycle.requests.tracked().release && app.lifecycle.requests.tracked().stops > 0, "the release's frontier alone");
    assert_eq!(line(&app), "Stop pending");
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Stopped);
    assert_eq!(line(&app), "Stopped");
}

/// D9: StopPending with a release tracked: "Stop pending"; the Stop frontier (the release still
/// live): "All MIDI notes off pending", no "Stopped"; the release frontier: "All MIDI notes off" (O).
#[test]
fn stop_completing_with_a_release_outstanding_keeps_the_release_state() {
    let mut app = playing();
    app.player.as_ref().unwrap().hold_frontiers(true).unwrap();
    app.run("transport.stop", json!({})).unwrap();
    app.player.as_ref().unwrap().step_device_free();
    app.run("event.all_notes_off", json!({})).unwrap();
    assert_eq!(line(&app), "Stop pending");
    app.player.as_ref().unwrap().hold_frontiers(false).unwrap();
    host_only(&mut app);
    assert!(app.lifecycle.requests.tracked().release && app.lifecycle.phase == TransportPhase::Stopped, "the Stop's frontier alone");
    assert_eq!(line(&app), "All MIDI notes off pending");
    until(&mut app, 20, |a| !a.lifecycle.requests.tracked().release);
    assert_eq!(line(&app), "All MIDI notes off");
}

/// D10: Playing, "Playing" (O); Stop admitted: "Stop pending"; `session.new` (StopPending Reset,
/// no state text, no outcome of its own: the Outcome is cleared): empty; the frontier: Stopped,
/// empty.
#[test]
fn a_reset_clears_an_old_outcome() {
    let mut app = playing();
    assert_eq!(line(&app), "Playing");
    app.player.as_ref().unwrap().hold_frontiers(true).unwrap();
    app.run("transport.stop", json!({})).unwrap();
    assert_eq!(line(&app), "Stop pending");
    app.run("session.new", json!({})).unwrap();
    assert!(matches!(app.lifecycle.phase, TransportPhase::StopPending { then: crate::host::lifecycle::AfterStop::Reset }));
    assert_eq!(line(&app), "");
    app.player.as_ref().unwrap().hold_frontiers(false).unwrap();
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Stopped);
    assert_eq!(line(&app), "");
}

/// D11: Stopped, F (N): F; All Notes Off (the line showed a Note; the state at revision 0): F;
/// the release frontier (the line showed a Note): no outcome: F; F ages out: empty.
#[test]
fn a_note_outlasts_a_release_round_trip() {
    let mut app = app();
    let f = note(&mut app);
    app.run("event.all_notes_off", json!({})).unwrap();
    assert_eq!(line(&app), f);
    until(&mut app, 20, |a| !a.lifecycle.requests.tracked().release);
    assert_eq!(line(&app), f);
    age_out(&mut app);
    assert_eq!(line(&app), "");
}

/// D12: CountIn "Count-in"; F (N): F; `session.new` (StopPending Reset, no state text): F; F ages
/// out: empty, never "Count-in".
#[test]
fn a_note_survives_a_reset_during_the_count_in() {
    let dir = transit_test_support::TestDir::new("display-d12");
    let mut app = counting_in(&dir);
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 50, in_count_in);
    let f = note(&mut app);
    app.run("session.new", json!({})).unwrap();
    assert_eq!(line(&app), f);
    age_out(&mut app);
    assert_eq!(line(&app), "");
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Stopped);
    assert_eq!(line(&app), "", "never \"Count-in\"");
}

/// B5 (and the feel-right item "Reconnect while playing leaves no Stop pending"): a Player
/// replacement while playing stops the old Player (StopPending) and retires it; the line is left
/// with no pending text.
#[test]
fn a_reconnect_while_playing_leaves_no_stop_pending() {
    let mut app = playing();
    app.reopen_with = Some(Box::new(|session, _cfg| transit_playback::Player::prepare_device_free(session).unwrap()));
    app.reconnect_with_player(false).unwrap();
    for _ in 0..5 {
        step(&mut app);
    }
    assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
    assert_eq!(line(&app), "");
}

/// B5: a driver reset (V3) while a Play is pending: the reopen's messages, and once they age out
/// no pending text is left.
#[test]
fn a_driver_reset_while_play_is_pending_leaves_no_pending_text() {
    let mut app = app();
    app.run("transport.play", json!({})).unwrap();
    assert_eq!(line(&app), "Play pending");
    app.player.as_mut().unwrap().silent = false;
    app.reopen_with = Some(Box::new(|session, _cfg| transit_playback::Player::prepare_device_free(session).unwrap()));
    app.player.as_ref().unwrap().request_reset_for_test();
    host_only(&mut app);
    for _ in 0..5 {
        step(&mut app);
    }
    assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
    age_out(&mut app);
    assert_eq!(line(&app), "");
}

/// `publish_transport` presents the derived state when a path changes the phase without a
/// transition: Shutdown retires the Player and sets Stopped directly while a Play is pending; the
/// line is left with no pending text.
#[test]
fn shutdown_with_a_play_pending_leaves_no_pending_text() {
    let mut app = app();
    app.run("transport.play", json!({})).unwrap();
    assert_eq!(line(&app), "Play pending");
    let _ = app.admit(crate::host::Cause::Shutdown);
    assert!(app.player.is_none());
    assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
    assert_eq!(line(&app), "");
}

/// B6: a Record start from stopped never shows as a pending Play: the Play button neither pulses
/// nor says "Play pending" through the count-in and the record start, whatever the Record's
/// receipt.
#[test]
fn a_record_start_from_stopped_never_pulses_play() {
    let dir = transit_test_support::TestDir::new("display-b6");
    let mut app = counting_in(&dir);
    app.run("transport.record", json!({})).unwrap();
    let mut pending = Vec::new();
    for _ in 0..400 {
        pending.push(app.play_pending() || app.transport_wait().is_some());
        if in_recording(&app) {
            break;
        }
        step(&mut app);
    }
    assert!(in_recording(&app));
    assert!(
        pending.iter().all(|p| !p),
        "Play pending at steps {:?}",
        pending.iter().enumerate().filter(|(_, p)| **p).map(|(i, _)| i).collect::<Vec<_>>()
    );
}

/// The Play of "Play A, then Record" (record section 4) is still a pending Play until its own
/// receipt: the Play button pulses for the Play, not for the Record.
#[test]
fn a_play_pending_when_record_is_admitted_pulses_until_its_receipt() {
    let dir = transit_test_support::TestDir::new("display-b6-play");
    let mut app = counting_in(&dir);
    app.ui.count_in = false;
    app.run("transport.play", json!({})).unwrap();
    app.run("transport.record", json!({})).unwrap();
    assert!(matches!(app.lifecycle.phase, TransportPhase::RecordPending { .. }));
    assert!(app.play_pending(), "the Play is still pending");
    until(&mut app, 40, |a| a.lifecycle.requests.tracked().starts == 0);
    assert!(!app.play_pending(), "its receipt arrived");
}

/// B3 and B10 (presentation): "Count-in" is the phase's text from the record start's admission;
/// steps that apply nothing on the audio side (no counter runs) leave it.
#[test]
fn the_count_in_text_comes_from_the_phase_before_the_counter_runs() {
    let dir = transit_test_support::TestDir::new("display-b3");
    let mut app = counting_in(&dir);
    app.run("transport.record", json!({})).unwrap();
    for _ in 0..5 {
        host_only(&mut app);
        assert!(app.player.as_ref().unwrap().count_in().is_none(), "no counter yet");
        assert_eq!(line(&app), "Count-in");
    }
}

/// Tables E: the lap limit's note follows the pass's own placement report, never the line's
/// text. Here the pass places nothing (its MIDI take is collected before the finalization), so
/// the note stands alone: "Stop pending", the state the line shows, is not copied into it.
#[test]
fn the_lap_limit_note_never_copies_a_state_text() {
    let dir = transit_test_support::TestDir::new("display-laps");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    // A loop of 0.8 s at 48 kHz.
    app.run("transport.loop", json!({"start": 38_400, "end": 76_800})).unwrap();
    app.run("options.loop_playback", json!({"value": true})).unwrap();
    app.test_lap_limit = Some(2);
    app.test_before_finish = Some(Box::new(|a: &mut StudioApp| {
        let _ = a.player.as_ref().unwrap().finish_midi_recording();
    }));
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 600, |a| a.status.contains("ended at its limit"));
    assert_eq!(line(&app), "Cycle recording ended at its limit of 2 laps; press Record to continue.");
}

/// Tables E: the comparison the plug-in browser runs around its call (`said_during`) is by the
/// message revision: a call that only changes the state (a Play admitted: "Play pending") said
/// nothing, so the browser says what it added; a call that writes a message said something.
#[test]
fn plugin_browser_compares_the_message_revision() {
    let mut app = app();
    assert_eq!(line(&app), "");
    let ((), said) = app.said_during(|a| {
        a.run("transport.play", json!({})).unwrap();
    });
    assert_eq!(line(&app), "Play pending", "the line changed, by a state alone");
    assert!(!said, "a state change is not something the call said");
    let ((), said) = app.said_during(|a| a.status.set("The last device slot is in use"));
    assert!(said, "a message written in the call");
}

/// Compatibility pin (equal on the base the slice changes): a plug-in dropped while a state text
/// is shown ("Play pending") says what it added, above the state.
#[test]
fn a_plugin_drop_while_play_is_pending_says_what_it_added() {
    let mut app = app();
    let t = TrackId(app.run("track.new", json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.status.clear();
    app.run("transport.play", json!({})).unwrap();
    assert_eq!(line(&app), "Play pending");
    app.drop_plugin("gain", "Gain", false, crate::browser::Target::Track { track: t, at: None }).unwrap();
    assert!(line(&app).starts_with("Added Gain to "), "{}", line(&app));
}
