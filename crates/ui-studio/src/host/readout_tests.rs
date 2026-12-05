//! The readouts and the positions (ADR 0062 B9 and B11, slice S2g): while the published pair says
//! playing, every public and interface readout of playing and position reads that pair, which the
//! admission's refresh and the step's readback sample from the Player; while it says stopped,
//! `position()` and `ui.inspect` report the working cursor and `transport.status` the published
//! transport position (pinned in `readout_consumer_tests`). The host owns the retained position,
//! and a cursor move from the interface reaches it; a tracked Locate keeps its target (section 14,
//! requirement 3). Commands, the device-free Player and its seams only.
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

/// One audio block, then the host step.
fn step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
}

fn playing() -> StudioApp {
    let mut app = app();
    app.run("transport.play", json!({})).unwrap();
    for _ in 0..40 {
        if app.lifecycle.phase == TransportPhase::Playing {
            break;
        }
        step(&mut app);
    }
    assert_eq!(app.lifecycle.phase, TransportPhase::Playing);
    for _ in 0..3 {
        step(&mut app);
    }
    app
}

/// What each readout reports: `is_playing()` and `position()`, `ui.inspect`'s pair,
/// `transport.status`'s pair and the MIDI monitor's transport time.
fn readouts(app: &mut StudioApp) -> [(bool, i64); 3] {
    let inspected = app.inspect(&egui::Context::default());
    let status = app.run("transport.status", json!({})).unwrap();
    [
        (app.is_playing(), app.position()),
        (inspected["playing"].as_bool().unwrap(), inspected["position"].as_i64().unwrap()),
        (status["playing"].as_bool().unwrap(), status["position"].as_i64().unwrap()),
    ]
}

/// B9, while playing: an audio block runs with no host step after it, so the Player has moved on
/// and nothing was published: every playing readout still reports the published pair, the MIDI
/// monitor's time included, none the Player's position. The next host step publishes the new pair
/// to all of them. Before S2g `is_playing()`, `position()`, `ui.inspect` and the MIDI monitor read
/// the Player directly.
#[test]
fn every_playing_readout_reads_the_published_pair_between_publications() {
    let mut app = playing();
    let published = (app.engine.transport.playing, app.engine.transport.position);
    assert!(published.0);
    app.player.as_ref().unwrap().step_device_free();
    let moved = app.player.as_ref().unwrap().position();
    assert_ne!(moved, published.1, "the Player moved on");
    assert_eq!(readouts(&mut app), [published; 3]);
    let sr = f64::from(app.engine.session().sample_rate.hz());
    assert_eq!(app.monitor_transport_seconds(), Some(published.1 as f64 / sr));
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
    assert_eq!(app.engine.transport.position, moved);
    assert_eq!(readouts(&mut app), [(true, moved); 3]);
    assert_eq!(app.monitor_transport_seconds(), Some(moved as f64 / sr));
}

/// B9: Stop is applied by an audio block and no host step has run since: the readouts still say
/// playing, at the published position; the host step that observes the Stop publishes stopped to
/// all of them (the position readouts then read the cursor and the stopped position).
#[test]
fn a_stop_reaches_every_readout_at_the_next_publication() {
    let mut app = playing();
    app.run("transport.stop", json!({})).unwrap();
    let published = (app.engine.transport.playing, app.engine.transport.position);
    app.player.as_ref().unwrap().step_device_free();
    assert!(!app.player.as_ref().unwrap().is_playing(), "the audio block applied the Stop");
    assert_eq!(readouts(&mut app), [published; 3]);
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
    let [direct, inspected, status] = readouts(&mut app);
    assert_eq!((direct, inspected), ((false, app.cursor()), (false, app.cursor())));
    assert_eq!(status, (false, app.engine.transport.position));
    assert_eq!(app.monitor_transport_seconds(), None);
}

/// B11: a cursor move from the interface reaches the host, which publishes the cursor as the
/// transport position while playback is not observed and leaves the published playhead while it
/// is. The same moments as before S2g.
#[test]
fn a_cursor_move_publishes_the_position_only_while_not_playing() {
    let mut app = app();
    app.set_cursor(24_000, None);
    assert_eq!(app.engine.transport.position, 24_000);
    assert_eq!(app.run("transport.status", json!({})).unwrap()["position"], 24_000);
    let mut app = playing();
    let playhead = app.engine.transport.position;
    app.set_cursor(96_000, None);
    assert_eq!((app.cursor(), app.engine.transport.position), (96_000, playhead));
}

/// Section 14, requirement 3: a Locate while playing is tracked with its sequence and its target,
/// in submission order, until its receipt retires it.
#[test]
fn a_tracked_locate_keeps_its_target() {
    let mut app = playing();
    app.run("transport.locate", json!({"at": 48_000})).unwrap();
    app.run("transport.locate", json!({"at": 96_000})).unwrap();
    let targets: Vec<i64> = app.lifecycle.requests.locates().iter().map(|(_, at)| *at).collect();
    assert_eq!(targets, vec![48_000, 96_000]);
    for _ in 0..5 {
        step(&mut app);
    }
    assert!(app.lifecycle.requests.locates().is_empty(), "their receipts retired them");
}
