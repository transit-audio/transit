//! A faulted runtime on the status line (ADR 0062 slice S2f, the #739 task line). The runtime's own
//! diagnostic until the host has looked at the output, then the device's line in its place (#846). The tests check
//! duplicate fault text within a frame, retention of a distinct error, and recovery of transport
//! operation after a new Player is installed. They do not assert that installing the Player clears
//! the status message. Asserted on what the line shows, not on how many calls were refused. The
//! device-free Player only, so the same file builds on the base the slice changes.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::host::lifecycle::TransportPhase;
use crate::{Services, StudioApp};
use serde_json::json;

fn app() -> StudioApp {
    let engine = transit_engine::Engine::default();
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

fn fault_text() -> String {
    transit_playback::PlayerError::Faulted.to_string()
}

/// How often `line` says the fault: as the runtime's diagnostic, or as the dead output's line.
fn said(line: &str) -> usize {
    line.matches(fault_text().as_str()).count() + line.matches("Audio output: ").count()
}

/// Faulted while playing (the runtime's failure published, then the user's Stop meets it and
/// returns `Faulted`, R13): every frame's line holds the fault's diagnostic exactly once, frame
/// after frame (host steps, which run no aging); a start refuses with it; a reconnect installs a
/// new Player, the runtime's fault flag is cleared, and a start is submitted and plays again.
#[test]
fn a_faulted_runtime_says_its_diagnostic_once_per_frame_until_a_new_player() {
    let mut app = app();
    app.run("transport.play", json!({})).unwrap();
    for _ in 0..40 {
        if app.is_playing() {
            break;
        }
        step(&mut app);
    }
    assert!(app.is_playing());
    app.player.as_ref().unwrap().fault_runtime();
    let fault = fault_text();
    assert_eq!(app.run("transport.stop", json!({})).unwrap_err(), fault);
    let mut lines = vec![app.status.to_string()];
    for _ in 0..6 {
        step(&mut app);
        lines.push(app.status.to_string());
    }
    assert!(app.lifecycle.faulted && app.lifecycle.phase == TransportPhase::Stopped, "R13");
    for (frame, line) in lines.iter().enumerate() {
        assert_eq!(said(line), 1, "frame {frame}: {line}");
        assert_eq!(line.contains("Reconnect Device"), frame > 0, "frame {frame}: {line}");
    }
    let refused = app.run("transport.play", json!({})).unwrap_err();
    assert_eq!(refused, app.status.last_text(), "a start refuses with the line's text");
    assert!(said(&refused) == 1 && refused.contains("Reconnect Device"), "the device and the remedy: {refused}");
    step(&mut app);
    let line = app.status.to_string();
    assert_eq!(said(&line), 1, "{line}");
    app.reopen_with = Some(Box::new(|session, _cfg| transit_playback::Player::prepare_device_free(session).unwrap()));
    app.reconnect_with_player(false).unwrap();
    for _ in 0..3 {
        step(&mut app);
    }
    assert!(!app.lifecycle.faulted, "a new Player clears the fault");
    assert_eq!(app.run("transport.play", json!({})).unwrap()["transport"], "submitted");
    for _ in 0..40 {
        if app.is_playing() {
            break;
        }
        step(&mut app);
    }
    assert!(app.is_playing(), "the new Player plays");
}

/// Stop while a take records on a runtime whose failure was published: the Stop and the pass's
/// record-off are both refused `Faulted` in that one transition (section 6: the record-off is
/// attempted, its result ignored); the line says the fault's diagnostic once, and the Stop's
/// reply is that diagnostic.
#[test]
fn a_stop_meeting_a_fault_during_a_take_says_the_fault_once() {
    let dir = transit_test_support::TestDir::new("fault-status-take");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
    app.run("mix.record_arm", json!({"tracks": [t], "value": true})).unwrap();
    app.run("transport.record", json!({})).unwrap();
    for _ in 0..400 {
        if matches!(app.lifecycle.phase, TransportPhase::Recording { .. }) {
            break;
        }
        step(&mut app);
    }
    assert!(matches!(app.lifecycle.phase, TransportPhase::Recording { .. }));
    app.player.as_ref().unwrap().fault_runtime();
    let fault = fault_text();
    assert_eq!(app.run("transport.stop", json!({})).unwrap_err(), fault);
    assert!(app.lifecycle.faulted, "R13");
    let line = app.status.to_string();
    assert_eq!(line.matches(fault.as_str()).count(), 1, "{line}");
    step(&mut app);
    let line = app.status.to_string();
    assert_eq!(said(&line), 1, "the frame's end: {line}");
    assert!(line.contains("Reconnect Device") && !line.contains(fault.as_str()), "the device by then: {line}");
}

/// Within one frame: the fault's diagnostic said again is not repeated, and a distinct error
/// between is kept, in order.
#[test]
fn a_distinct_error_beside_the_fault_is_kept_and_the_fault_said_once() {
    let mut app = app();
    let fault = fault_text();
    app.player_requests.fail(&mut app.status, fault.clone());
    app.player_requests.fail(&mut app.status, "Audio session 7 rejected: Superseded".into());
    app.player_requests.fail(&mut app.status, fault.clone());
    assert_eq!(app.status.to_string(), format!("{fault}; Audio session 7 rejected: Superseded"));
}
