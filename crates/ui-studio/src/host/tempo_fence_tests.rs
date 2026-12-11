//! ADR 0066 section 5, the admission fence before a start, step 1: Play, Record (with or without a
//! count-in, a punch-in on the fly included) and Locate take their positions from the document, so
//! a tempo-map change made earlier in the same interface step is requested before the command and
//! becomes its plan prerequisite: the command applies under the edited map, and nothing re-anchors
//! a take once it is latched. Through commands on the device-free Player (each step one audio block
//! of 512 frames, then the host step), the default session at 120 BPM, the edit to 60 BPM from bar
//! 1, so the same beat lies at twice the sample.
//!
//! What a broken fence shows: a Play or Locate applied under the old plan is re-anchored when the
//! edited plan is adopted while playing, so the playhead lands at twice its position; a take or a
//! count-in started under the old plan meets the edited plan while it holds the transport, which the
//! callback leaves on its linear clock and counts as a fence breach (the defect path, step 3).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::host::lifecycle::TransportPhase;
use crate::{Services, StudioApp};
use serde_json::json;
use transit_engine::Engine;
use transit_playback::Player;

/// Frames per `Player::step_device_free`.
const BLOCK: i64 = 512;

/// The device-free host over the default session, a few blocks in.
fn app() -> StudioApp {
    let engine = Engine::default();
    let player = Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    steps(&mut app, 3);
    app
}

/// The device-free host with one armed MIDI track; its scratch folder stays alive with it.
fn armed() -> (StudioApp, transit_test_support::TestDir) {
    let dir = transit_test_support::TestDir::new("tempo-fence");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
    app.run("mix.record_arm", json!({"tracks": [t], "value": true})).unwrap();
    (app, dir)
}

/// One audio block, then the host step.
fn step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
}

fn steps(app: &mut StudioApp, n: usize) {
    for _ in 0..n {
        step(app);
    }
}

/// Steps until `done`. // timing: a stall bound on device-free blocks that only ends a hung wait;
/// success requires the named state.
fn until(app: &mut StudioApp, limit: usize, done: impl Fn(&StudioApp) -> bool) {
    for _ in 0..limit {
        if done(app) {
            return;
        }
        step(app);
    }
    assert!(done(app), "not reached in {limit} steps: {}", app.status);
}

/// The session's samples per second.
fn rate(app: &StudioApp) -> i64 {
    i64::from(app.engine.session().sample_rate.hz())
}

fn position(app: &StudioApp) -> i64 {
    app.player.as_ref().unwrap().position()
}

/// The take's latch position, once latched.
fn latch(app: &StudioApp) -> Option<i64> {
    match app.lifecycle.phase {
        TransportPhase::Recording { latch, .. } => Some(latch.position.sample),
        _ => None,
    }
}

/// The tempo becomes 60 BPM from bar 1 (the default session is at 120 BPM).
fn halve_the_tempo(app: &mut StudioApp) {
    app.run("event.tempo", json!({"bpm": 60.0, "at": 0})).unwrap();
}

/// After `n` more blocks the playhead has moved on exactly that far from `from`: no re-anchor
/// after the command moved it.
fn assert_plays_on_from(app: &mut StudioApp, from: i64, what: &str) {
    let at = position(app);
    assert!(at >= from && at < from + 64 * BLOCK, "{what}: the playhead at {at}, not near {from} (twice it is a re-anchor under the edited map)");
    for _ in 0..20 {
        let before = position(app);
        step(app);
        assert_eq!(position(app), before + BLOCK, "{what}: one block on, no jump");
    }
}

/// A tempo edit and Play in the same interface step: the Play starts on the beat the edit moved the
/// cursor to (bar 2 beat 1: 2 s at 120 BPM, 4 s at 60), under the edited map, and plays on from
/// there with no re-anchor (negative control: `start_preconditions` without its session request).
/// And a playing Locate in the same step as a tempo edit lands where the document puts it under the
/// edited map (negative control: the fence condition in `PlayerPort::submit`'s Locate path removed).
#[test]
fn a_tempo_edit_and_play_in_the_same_interface_step_start_on_the_edited_beat() {
    let mut app = app();
    let sr = rate(&app);
    app.set_cursor(2 * sr, None);
    halve_the_tempo(&mut app);
    let (from, _, _) = app.cursor_start();
    assert_eq!(from, 4 * sr, "the retime kept the cursor on its beat");
    let breaches = Player::fence_breaches_for_test();
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 40, StudioApp::is_playing);
    assert_plays_on_from(&mut app, from, "Play");
    assert_eq!(Player::fence_breaches_for_test(), breaches, "no plan adopted against the fence");

    // Locate while playing, in the same step as a tempo edit back to 120 BPM.
    app.run("event.tempo", json!({"bpm": 120.0, "at": 0})).unwrap();
    app.run("transport.locate", json!({"at": 3 * sr})).unwrap();
    until(&mut app, 40, |a| (3 * sr..3 * sr + 8 * BLOCK).contains(&position(a)));
    assert_plays_on_from(&mut app, 3 * sr, "Locate");
}

/// A tempo edit and Record in the same interface step, without and with a count-in: the take
/// latches at the beat the edit moved the cursor to, the count-in is the edited map's bar (4 s at
/// 60 BPM), and no plan with another map is adopted while the count-in or the take holds the
/// transport (negative control: `record_preconditions_typed` without its session request). A
/// punch-in on the fly in the same step as a tempo edit: the edit is adopted (and re-anchors) before
/// the latch, never after it.
#[test]
fn a_tempo_edit_and_record_in_the_same_interface_step_record_under_the_edited_map() {
    for count_in in [false, true] {
        let what = if count_in { "Record with a count-in" } else { "Record" };
        let (mut app, _dir) = armed();
        let sr = rate(&app);
        app.ui.count_in = count_in;
        app.ui.count_in_bars = 1;
        app.set_cursor(2 * sr, None);
        halve_the_tempo(&mut app);
        let (from, _, _) = app.cursor_start();
        assert_eq!(from, 4 * sr, "{what}: the retime kept the cursor on its beat");
        let breaches = Player::fence_breaches_for_test();
        app.run("transport.record", json!({})).unwrap();
        if count_in {
            until(&mut app, 40, |a| a.count_in_state().is_some());
            assert_eq!(app.count_in_state().map(|(_, total)| total), Some(4 * sr), "{what}: one bar of the edited map");
        }
        until(&mut app, 1200, |a| latch(a).is_some() && a.is_playing());
        assert_eq!(latch(&app), Some(from), "{what}: latched on the edited beat");
        assert_plays_on_from(&mut app, from, what);
        assert_eq!(Player::fence_breaches_for_test(), breaches, "{what}: no plan adopted against the fence");
    }

    let (mut app, _dir) = armed();
    let sr = rate(&app);
    app.set_cursor(0, None);
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 40, StudioApp::is_playing);
    steps(&mut app, 20);
    let breaches = Player::fence_breaches_for_test();
    halve_the_tempo(&mut app);
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| latch(a).is_some());
    let at = latch(&app).unwrap();
    assert!(at >= 2 * 20 * BLOCK, "punch-in: latched after the re-anchor ({at}, the playhead's beat at 60 BPM), sample rate {sr}");
    let here = position(&app);
    assert_plays_on_from(&mut app, here, "punch-in");
    assert_eq!(Player::fence_breaches_for_test(), breaches, "punch-in: no plan adopted against the fence");
}

/// The real path while stopped: a click on the ruler at bar 2 (2 s at 120 BPM), host steps, then a
/// tempo edit from bar 1 to 60 BPM in a later step. The edit cursor stays on bar 2 (ADR 0066 rule
/// 1.9: the stopped playhead keeps its beat), at 4 s; the Bars|Beats readout does not change; undo
/// puts the cursor back on its sample; and Play after redo starts on bar 2, where the cursor says (a
/// stopped click does not locate the Player: Play takes its start from the cursor) (negative
/// control: `cursor` reads `ui.cursor` without `kept_on_its_beat`).
#[test]
fn a_tempo_edit_while_stopped_keeps_the_clicked_cursor_on_its_beat_and_play_starts_there() {
    let mut app = app();
    let sr = rate(&app);
    app.click_ruler(2 * sr);
    steps(&mut app, 3);
    assert_eq!(app.cursor(), 2 * sr, "the click put the cursor at bar 2");
    let readout = crate::transport::bars_beats(&app, app.position());
    halve_the_tempo(&mut app);
    steps(&mut app, 3);
    assert_eq!(app.cursor(), 4 * sr, "the cursor kept its beat");
    assert_eq!(crate::transport::bars_beats(&app, app.position()), readout, "the readout still shows bar 2");
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(app.cursor(), 2 * sr, "undo puts the cursor back on its sample");
    app.run("edit.redo", json!({})).unwrap();
    steps(&mut app, 3);
    let breaches = Player::fence_breaches_for_test();
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 40, StudioApp::is_playing);
    assert_plays_on_from(&mut app, 4 * sr, "Play");
    assert_eq!(Player::fence_breaches_for_test(), breaches, "no plan adopted against the fence");
}

/// A tempo plan published in an earlier step (requested, not yet adopted) before Record with a
/// count-in: Record's plan prerequisite is that plan, so the callback adopts it before the count-in
/// parks, and the count-in and the take run under the edited map (negative control: the action
/// lane applies a positioned command without waiting for its prerequisite plan).
#[test]
fn a_tempo_plan_published_before_record_is_adopted_before_the_count_in_parks() {
    let (mut app, _dir) = armed();
    let sr = rate(&app);
    app.ui.count_in = true;
    app.ui.count_in_bars = 1;
    app.set_cursor(2 * sr, None);
    halve_the_tempo(&mut app);
    assert!(app.sync_player_session(), "the edited session requested");
    // A host step with no audio block: the plan is published, not adopted.
    app.step_host_receipts();
    app.handle_transport(0.0);
    let (from, _, _) = app.cursor_start();
    let breaches = Player::fence_breaches_for_test();
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 40, |a| a.count_in_state().is_some());
    assert_eq!(app.count_in_state().map(|(_, total)| total), Some(4 * sr), "one bar of the edited map");
    until(&mut app, 1200, |a| latch(a).is_some() && a.is_playing());
    assert_eq!(latch(&app), Some(from), "latched on the edited beat");
    assert_eq!(Player::fence_breaches_for_test(), breaches, "no plan adopted against the fence");
}
