#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! ADR 0066 section 5, the admission fence, as amended (ruled 2026-12-12, D8): a transport command
//! pressed while the document or the runtime is being replaced, or after a failed publication, is
//! REFUSED with a message the user sees, never held and sent later: a delayed Play or Locate must
//! never act on a document or Player it was not pressed for. One test per refusing path of
//! `StudioApp::sync_player_session` that a device-free host can reach (plugin_state.rs: a reset in
//! progress, :19-23; Low Latency refused, :39-45; Monitor Armed Tracks refused, :46-51), each: the
//! command refused, its text on the status line, and nothing replayed once the cause has gone.
//! A driver reset (:26-28) is refused before it by the reopen guard (`refuse_for_reopen`), whose own
//! tests cover it. And an ordinary tempo drag never refuses a Play.
use crate::{Services, StudioApp};
use serde_json::json;
use transit_engine::Engine;
use transit_playback::player::TestRefusal;

fn app() -> StudioApp {
    let engine = Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    for _ in 0..3 {
        step(&mut app);
    }
    app
}

fn step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
}

/// After a refusal: the cause gone (`clear`), forty blocks later nothing the refused command asked
/// for has happened (the transport still stopped, at `at`).
fn nothing_replayed(app: &mut StudioApp, clear: impl FnOnce(&mut StudioApp), what: &str) {
    let at = app.engine.transport.position;
    clear(app);
    for _ in 0..40 {
        step(app);
    }
    assert!(!app.is_playing(), "{what}: the refused Play is never sent later");
    assert_eq!(app.engine.transport.position, at, "{what}: nothing moved the transport");
}

/// A refused command: its reply carries the reason, and the status line tells the user (the
/// reason, or "still updating" when the refusal's cause was a publication: the reply then names
/// the setting the Player refused).
fn refused(app: &mut StudioApp, id: &str, params: serde_json::Value, what: &str) -> String {
    let e = app.run(id, params).expect_err(what);
    assert!(!e.is_empty(), "{what}: a reason");
    let status = app.status.to_string();
    assert!(status.contains(&e) || status.contains(super::plugin_state::STILL_UPDATING), "{what}: on the status line: {status} (refused with {e})");
    e
}

/// :19-23, the old document's transport stopping (a reset's preparation pending): a Play, and a
/// playing Locate after a tempo edit (its position from a document the Player has not taken), are
/// refused "still updating". (A stopped Locate moves only the host's position: no effect is sent.)
#[test]
fn a_play_and_a_locate_while_a_reset_prepares_are_refused_and_never_replayed() {
    let mut app = app();
    app.admission.reset_preparation_pending = true;
    let e = refused(&mut app, "transport.play", json!({}), "Play while a reset prepares");
    assert_eq!(e, super::plugin_state::STILL_UPDATING);
    nothing_replayed(&mut app, |a| a.admission.reset_preparation_pending = false, "Play while a reset prepares");
    // A playing Locate whose position comes from a document the Player has not taken (a tempo
    // edit first): refused, and once the cause has gone the playhead never jumps to it.
    app.run("transport.play", json!({})).unwrap();
    for _ in 0..40 {
        if app.is_playing() {
            break;
        }
        step(&mut app);
    }
    assert!(app.is_playing());
    app.run("event.tempo", json!({"bpm": 90.0, "at": 0})).unwrap();
    app.admission.reset_preparation_pending = true;
    let e = refused(&mut app, "transport.locate", json!({"at": 960_000}), "a playing Locate while a reset prepares");
    assert_eq!(e, super::plugin_state::STILL_UPDATING);
    app.admission.reset_preparation_pending = false;
    for _ in 0..40 {
        step(&mut app);
        assert!(app.engine.transport.position < 480_000, "the refused Locate is never sent later: at {}", app.engine.transport.position);
    }
}

/// :39-45 and :46-51, a publication the Player refuses (Low Latency, Monitor Armed Tracks): the Play
/// is refused with the reason, and nothing is replayed when the Player takes the setting again.
#[test]
fn a_play_after_a_refused_publication_is_refused_and_never_replayed() {
    for call in [TestRefusal::LowLatency, TestRefusal::MonitorArmed] {
        let mut app = app();
        let what = format!("Play after {call:?} was refused");
        app.player.as_ref().unwrap().refuse_for_test(call, true);
        match call {
            TestRefusal::LowLatency => app.ui.low_latency = !app.ui.low_latency,
            _ => app.ui.monitor_armed = !app.ui.monitor_armed,
        }
        refused(&mut app, "transport.play", json!({}), &what);
        nothing_replayed(&mut app, |a| a.player.as_ref().unwrap().refuse_for_test(call, false), &what);
    }
}

/// The fence never refuses an ordinary edit's Play: a Play pressed in the middle of a tempo drag
/// (each step of the gesture a new tempo map the Player takes) goes.
#[test]
fn a_play_during_a_tempo_drag_is_never_refused() {
    let mut app = app();
    for (i, bpm) in (100..=140).step_by(4).enumerate() {
        app.set_tempo_at(0, f64::from(bpm), Some("tempo:drag:0"));
        if i == 5 {
            app.run("transport.play", json!({})).expect("a Play during a tempo drag goes");
        }
        step(&mut app);
    }
    app.engine.end_merge();
    for _ in 0..20 {
        if app.is_playing() {
            break;
        }
        step(&mut app);
    }
    assert!(app.is_playing(), "the Play went: {}", app.status);
}
