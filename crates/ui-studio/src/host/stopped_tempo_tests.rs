//! ADR 0066 rule 1.9 for the host's other stopped positions (related defect (j) on #784, ruled
//! 2026-12-11): after a tempo edit while stopped, the retained position (where a MIDI Continue
//! starts) and the published stopped position (what a stopped Song Position names) keep their bar
//! and beat, by the conversion the edit cursor takes (`kept_on_its_beat`). Device-free Player,
//! stepped blocks, injected MIDI bytes: no device, no wall clock.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Services, StudioApp};
use serde_json::json;
use transit_engine::Engine;
use transit_playback::Player;

/// The device-free host over the default session (120 BPM), a few blocks in.
fn app() -> StudioApp {
    let engine = Engine::default();
    let player = Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    for _ in 0..3 {
        step(&mut app);
    }
    app
}

/// One audio block, then the host step; queued MIDI buttons handed back to the feed first (the
/// device-free Player has no MIDI input attached: see `continue_park_tests.rs`).
fn step(app: &mut StudioApp) {
    let queued = std::mem::take(&mut app.midi_transport.waiting);
    app.test_midi_buttons.splice(0..0, queued);
    app.player.as_ref().unwrap().step_device_free();
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
}

/// A MIDI Continue (0xFB) from a controller.
fn midi_continue(stamp: u64) -> transit_playback::ButtonEvent {
    let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: 1, host_arrival_ns: stamp, seq: stamp };
    raw.bytes[0] = 0xfb;
    transit_playback::ButtonEvent { device: "Controller".into(), generation: 1, raw }
}

/// Stopped at bar 2 (2 s at 120 BPM: a stopped Locate writes the retained position and publishes
/// it), the tempo halved from bar 1 in a later step: the retained position is 4 s (bar 2 under 60
/// BPM), the published stopped position too, with the same Song Position (sixteenth 16) and no new
/// revision; undo returns both to 2 s; and a MIDI Continue after redo starts the Player at 4 s, on the
/// beat it was stopped on. Base failure: both stay at 2 s, so the Continue starts on bar 1 beat 3
/// and the Song Position names sixteenth 8. Control: `retained` and `stopped_position` read their
/// positions without `kept_on_its_beat`.
#[test]
fn after_a_stopped_tempo_edit_continue_and_the_stopped_song_position_keep_their_beat() {
    let mut app = app();
    let sr = i64::from(app.engine.session().sample_rate.hz());
    app.run("transport.locate", json!({"at": 2 * sr})).unwrap();
    for _ in 0..3 {
        step(&mut app);
    }
    assert_eq!(app.retained(), 2 * sr, "the stopped Locate wrote the retained position");
    let before = app.stopped_sync_locate().expect("a stopped position published");
    assert_eq!(before.song_position, Some(16), "bar 2 is sixteenth 16");
    app.run("event.tempo", json!({"bpm": 60.0, "at": 0})).unwrap();
    for _ in 0..3 {
        step(&mut app);
    }
    assert_eq!(app.retained(), 4 * sr, "the retained position kept its beat");
    assert_eq!(app.stopped_position().map(|s| s.position), Some(4 * sr), "the stopped position kept its beat");
    let after = app.stopped_sync_locate().expect("still published");
    assert_eq!((after.song_position, after.revision), (Some(16), before.revision), "the same Song Position, nothing republished");
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(app.retained(), 2 * sr, "undo: back on its sample");
    app.run("edit.redo", json!({})).unwrap();
    for _ in 0..3 {
        step(&mut app);
    }
    app.test_midi_buttons.push(midi_continue(1));
    for _ in 0..40 {
        if app.player.as_ref().unwrap().is_playing() {
            break;
        }
        step(&mut app);
    }
    let p = app.player.as_ref().unwrap();
    assert!(p.is_playing(), "the Continue started playback: {}", app.status);
    let at = p.position();
    assert!((4 * sr..4 * sr + 64 * 512).contains(&at), "Continue resumed on bar 2 under the edited map: at {at}");
}
