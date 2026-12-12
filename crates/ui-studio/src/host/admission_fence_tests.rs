#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! ADR 0066 section 5, the admission fence, as amended (ruled 2026-12-12, D8): a transport command
//! pressed while the document or the runtime is being replaced, or after a failed publication, is
//! REFUSED with a message the user sees, never held and sent later: a delayed Play or Locate must
//! never act on a document or Player it was not pressed for. One test per refusing path of
//! `StudioApp::sync_player_session` that a device-free host can reach (plugin_state.rs: a reset in
//! progress, :19-23; a pending reopen, :26-28, refused first by the reopen guard; Low Latency
//! refused, :39-45; Monitor Armed Tracks refused, :46-51; the session's publication refused,
//! :75-78; a session that needs a reopen whose reconnect fails, :55-60, or whose reopened Player has
//! not taken the session, :66-71, both with a 44.1 kHz session against the 48 kHz device-free Player
//! and the reopen seam), each: the command refused, its reason on the status line, and nothing
//! replayed once the cause has gone. And an ordinary tempo drag never refuses a Play.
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

/// A refused command: its reply carries the reason, and the status line says the same reason (the
/// user pressed Play and it did not start: told why).
fn refused(app: &mut StudioApp, id: &str, params: serde_json::Value, what: &str) -> String {
    let e = app.run(id, params).expect_err(what);
    assert!(!e.is_empty(), "{what}: a reason");
    let status = app.status.to_string();
    assert!(status.contains(&e), "{what}: the reason on the status line: {status} (refused with {e})");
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
        let e = refused(&mut app, "transport.play", json!({}), &what);
        // The rendered text names the setting the Player refused, not only "still updating".
        let setting = if call == TestRefusal::LowLatency { "Low Latency" } else { "Monitor Armed Tracks" };
        assert!(e.contains(setting) && app.status.to_string().contains(setting), "{what}: the cause named: {}", app.status);
        nothing_replayed(&mut app, |a| a.player.as_ref().unwrap().refuse_for_test(call, false), &what);
    }
}

/// :75-78, the Player refuses the session's publication (a document edit just made): the Play is
/// refused with that reason on the status line, and nothing is replayed once the Player takes the
/// session again.
#[test]
fn a_play_after_a_refused_session_publication_is_refused_and_never_replayed() {
    let mut app = app();
    app.player.as_ref().unwrap().refuse_for_test(TestRefusal::UpdateSession, true);
    app.run("track.new", json!({"kind": "midi"})).unwrap();
    refused(&mut app, "transport.play", json!({}), "Play after the session's publication was refused");
    nothing_replayed(&mut app, |a| a.player.as_ref().unwrap().refuse_for_test(TestRefusal::UpdateSession, false), "Play after a refused publication");
}

/// :55-60, a session the Player can only take by reopening (its sample rate differs from the
/// device's: 44.1 kHz against the device-free Player's 48 kHz) whose reconnect fails (the old
/// Player refuses to close its editors, the first close of a replacement): the Play is refused with
/// the reconnect's error on the status line, and nothing is replayed once the Player closes again.
#[test]
fn a_play_whose_session_needs_a_reopen_that_fails_is_refused_and_never_replayed() {
    let mut app = app();
    app.reopen_with = Some(Box::new(|session, _cfg| transit_playback::Player::prepare_device_free(session).unwrap()));
    app.player.as_ref().unwrap().refuse_for_test(TestRefusal::CloseEditors, true);
    app.engine.session_mut().sample_rate = transit_time::SampleRate::new(44_100).unwrap();
    let e = refused(&mut app, "transport.play", json!({}), "Play whose reopen fails");
    assert_ne!(e, super::plugin_state::STILL_UPDATING, "the reconnect's own error, not the generic sentence");
    nothing_replayed(
        &mut app,
        |a| {
            if let Some(p) = a.player.as_ref() {
                p.refuse_for_test(TestRefusal::CloseEditors, false);
            }
        },
        "Play whose reopen failed",
    );
}

/// :66-71, a session that needs a reopen whose reconnect opens a Player that has not taken the
/// session (the reopen seam hands back a Player prepared with another document): the Play is
/// refused "still updating", on the status line, and the new Player starts nothing by itself.
#[test]
fn a_play_whose_reopened_player_has_not_taken_the_session_is_refused_and_never_replayed() {
    let mut app = app();
    app.reopen_with = Some(Box::new(|_session, _cfg| {
        transit_playback::Player::prepare_device_free(std::sync::Arc::new(transit_model::Session::default())).unwrap()
    }));
    app.engine.session_mut().sample_rate = transit_time::SampleRate::new(44_100).unwrap();
    let e = refused(&mut app, "transport.play", json!({}), "Play whose reopened Player lacks the session");
    assert_eq!(e, super::plugin_state::STILL_UPDATING);
    nothing_replayed(&mut app, |_| {}, "Play whose reopened Player lacked the session");
}

/// :26-28, a pending reopen (the driver asked for a reset; the Player is about to be replaced): a
/// Play is refused (by the reopen guard, before the session request), the reason on the status line,
/// and the replacement Player starts nothing by itself.
#[test]
fn a_play_while_a_reopen_is_pending_is_refused_and_never_replayed() {
    let mut app = app();
    app.player.as_mut().unwrap().silent = false;
    app.reopen_with = Some(Box::new(|session, _cfg| transit_playback::Player::prepare_device_free(session).unwrap()));
    app.player.as_ref().unwrap().request_reset_for_test();
    refused(&mut app, "transport.play", json!({}), "Play while a reopen is pending");
    nothing_replayed(&mut app, |_| {}, "Play while a reopen is pending");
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
