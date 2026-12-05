//! A command's result is its own (record section 7): a session publication refused earlier,
//! outside any admission (by the Player's bounded session-request queue), is not answered by the
//! next transport command, which submits its start and answers `submitted`. Commands, the
//! device-free Player and steps only, so the same file builds on the base the slice changes:
//! every reply and value pinned here is what that base shows for the same script (run there on a
//! `git archive` copy in a fresh target). The supersession's own result (a Record that cancels a
//! pending Resume answers its Stop) is guarded by `gates_recording_tests.rs`
//! `record_cancelling_a_resume_answers_its_own_stop`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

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

/// Playing, a pending Play, the retained position, the cursor, the recording flag, the status.
type Seen = (bool, bool, i64, i64, bool, String);

fn seen(app: &StudioApp) -> Seen {
    (app.is_playing(), app.play_pending(), app.midi_transport.retained, app.cursor(), app.engine.transport.recording, app.status.to_string())
}

fn x(playing: bool, pending: bool, status: &str) -> Seen {
    (playing, pending, 96_000, 0, false, status.to_string())
}

/// What the user sees now and on each of `steps` steps (consecutive repeats dropped).
fn trace(app: &mut StudioApp, steps: usize) -> Vec<Seen> {
    let mut t = vec![seen(app)];
    for _ in 0..steps {
        step(app);
        let s = seen(app);
        if t.last() != Some(&s) {
            t.push(s);
        }
    }
    t
}

/// The positions published on the next three steps.
fn positions(app: &mut StudioApp) -> Vec<i64> {
    (0..3)
        .map(|_| {
            step(app);
            app.engine.transport.position
        })
        .collect()
}

const BACKPRESSURE: &str = "session request results must be collected before another update";
const LOW_LATENCY_ON: &str = "Low Latency on: 0 inserts bypassed, 0.0 ms saved";

/// `transport.play {"from": 96000}`: answers `submitted`, and the start is pending at 96000. The
/// line still shows `shown`, the Note said before the Play: a Note stays above a new state text
/// for its span (record section 12, rule 1; tables D 7), where the base wrote "Play pending".
fn play_answers_submitted(app: &mut StudioApp, shown: &str) {
    let reply = app.run("transport.play", json!({"from": 96_000}));
    assert_eq!(reply.map(|v| v["transport"].clone()), Ok(json!("submitted")), "the Play's own result, not the earlier refusal");
    assert_eq!(seen(app), x(false, true, shown));
    assert_eq!(app.status.state(), Some("Play pending"));
}

/// Session changes published without collecting their results (the existing `player_port_tests`
/// seam) until the queue refuses one, one more change pending, then a Play through the command:
/// its drain collects the queue, its start is submitted, and it answers `submitted`, then plays
/// from 96000, as on the base.
#[test]
fn a_play_after_a_refused_publication_answers_submitted() {
    let mut app = app();
    let mut refused = None;
    for i in 0..200 {
        app.run("track.new", json!({"kind": "midi"})).unwrap();
        if !app.sync_player_session() {
            refused = Some(i);
            break;
        }
    }
    assert_eq!(refused, Some(64), "the queue refuses the sixty-fifth publication");
    app.run("track.new", json!({"kind": "midi"})).unwrap();
    assert_eq!(app.status, BACKPRESSURE);
    play_answers_submitted(&mut app, BACKPRESSURE);
    // Playing, no outcome over the Note (rule 2).
    assert_eq!(trace(&mut app, 6)[1..], [x(true, false, BACKPRESSURE)]);
    assert_eq!(positions(&mut app), vec![99_072, 99_584, 100_096]);
}

/// Changes of `options.low_latency` with no frame between them, each publishing a session at once
/// without collecting results: the sixty-fifth is refused (no command reply says so; the status
/// line does). Returns the change count when the refusal is noted.
fn low_latency_burst(app: &mut StudioApp) -> usize {
    for i in 0..200 {
        let reply = app.run("options.low_latency", json!({"value": i % 2 == 0})).unwrap();
        assert_eq!(reply["value"], json!(i % 2 == 0));
        if app.status == BACKPRESSURE {
            return i;
        }
    }
    panic!("no publication refused");
}

/// A command-only route: the low-latency burst's refused publication, then a Play with no frame
/// between: `submitted`, and it plays from 96000, as on the base.
#[test]
fn a_play_after_a_refused_low_latency_burst_answers_submitted() {
    let mut app = app();
    assert_eq!(low_latency_burst(&mut app), 64);
    play_answers_submitted(&mut app, BACKPRESSURE);
    assert_eq!(trace(&mut app, 6)[1..], [x(true, false, LOW_LATENCY_ON)]);
    assert_eq!(positions(&mut app), vec![99_072, 99_584, 100_096]);
}

/// The same burst, then six frames (they empty the queue, and no admission runs in them), then the
/// Play: still `submitted`, as on the base.
#[test]
fn a_play_frames_after_a_refused_low_latency_burst_answers_submitted() {
    let mut app = app();
    assert_eq!(low_latency_burst(&mut app), 64);
    for _ in 0..6 {
        step(&mut app);
    }
    assert_eq!(seen(&app), (false, false, 0, 0, false, LOW_LATENCY_ON.to_string()));
    play_answers_submitted(&mut app, LOW_LATENCY_ON);
    // Playing, no outcome over the Note (rule 2).
    assert_eq!(trace(&mut app, 6)[1..], [x(true, false, LOW_LATENCY_ON)]);
    assert_eq!(positions(&mut app), vec![99_584, 100_096, 100_608]);
}
