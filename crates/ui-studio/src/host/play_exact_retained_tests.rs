//! The retained position a PlayExact (`transport.play` with `from`, and MIDI Continue) leaves when
//! its start is refused locally: written before the start's preconditions and submission, as
//! before S2d, so a later MIDI Continue starts there (record section 9 while `pass_guards=false`).
//! A held PlayExact writes it when admitted; a no-effect cell (StopPending Reset) writes nothing.
//! Commands, the device-free Player and MIDI transport input only, so the same file builds on the
//! base the slice changes: every value pinned for a refusal is what that base shows for the same
//! script (run there on a `git archive` copy in a fresh target); the held and Reset cases have no
//! equal on the base (it neither held starts nor kept a Reset phase) and are marked so.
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

/// A MIDI Continue (0xFB) from a controller.
fn midi_continue(stamp: u64) -> transit_playback::ButtonEvent {
    let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: 1, host_arrival_ns: stamp, seq: stamp };
    raw.bytes[0] = 0xfb;
    transit_playback::ButtonEvent { device: "Controller".into(), generation: 1, raw }
}

/// Playing, a pending Play, the retained position, the cursor, the recording flag, the status.
type Seen = (bool, bool, i64, i64, bool, String);

fn seen(app: &StudioApp) -> Seen {
    (app.is_playing(), app.play_pending(), app.midi_transport.retained, app.cursor(), app.engine.transport.recording, app.status.clone())
}

fn x(playing: bool, pending: bool, retained: i64, status: &str) -> Seen {
    (playing, pending, retained, 0, false, status.to_string())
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

/// A MIDI Continue: (pending Play, retained), then the positions published while it plays.
fn continue_after(app: &mut StudioApp) -> ((bool, i64), Vec<i64>) {
    app.dispatch_midi_buttons(vec![midi_continue(1)]);
    let start = (app.play_pending(), app.midi_transport.retained);
    let mut positions = Vec::new();
    for _ in 0..3 {
        step(app);
        positions.push(app.engine.transport.position);
    }
    (start, positions)
}

const STILL_UPDATING: &str = "The audio session is still updating; try again after it applies";
const REOPEN_GAVE_UP: &str = "The audio device did not reopen after the driver reset. Use Audio › Reconnect Device.";
const FAULTED: &str = "audio runtime is faulted; reopen it before submitting work";

/// Stopped, retained 0; `transport.play {"from": 96000}` while the audio side has not taken the
/// session (a reset waiting for its Stop): the session publication in the start's preconditions
/// refuses it. Once publication may go on again, with no other command, MIDI Continue starts from
/// 96000, the refused start's position, as on the base.
#[test]
fn a_play_exact_refused_while_the_session_updates_keeps_its_position_for_continue() {
    let mut app = app();
    app.admission.reset_preparation_pending = true;
    assert_eq!(app.run("transport.play", json!({"from": 96_000})).unwrap_err(), STILL_UPDATING);
    assert_eq!(seen(&app), x(false, false, 96_000, STILL_UPDATING), "retained written before the refused precondition");
    app.admission.reset_preparation_pending = false;
    assert_eq!(trace(&mut app, 6), vec![x(false, false, 96_000, STILL_UPDATING)]);
    assert_eq!(continue_after(&mut app), ((true, 96_000), vec![96_512, 97_024, 97_536]), "Continue starts at the refused start's position");
}

/// The device reopen gave up (Tr): the start is refused, its position kept as retained, as on the
/// base.
#[test]
fn a_play_exact_refused_while_the_device_waits_to_reconnect_keeps_its_position() {
    use transit_playback::reopen::ReopenCause;
    let mut app = app();
    for _ in 0..10 {
        if app.reopen.gave_up() {
            break;
        }
        if !app.reopen.pending() {
            app.reopen.trouble(ReopenCause::DriverReset, 0.0);
        }
        app.reopen.attempted(false, 0.0);
    }
    assert!(app.reopen.gave_up());
    assert_eq!(app.run("transport.play", json!({"from": 96_000})).unwrap_err(), REOPEN_GAVE_UP);
    assert_eq!(seen(&app), x(false, false, 96_000, REOPEN_GAVE_UP));
}

/// A faulted runtime: the first start's submission comes back Faulted, the second is refused by the
/// fault already known; each keeps its position as retained, as on the base (96000, then 48000).
/// The fault sentence's repetitions on the status line are not compared (S2f's deduplication).
#[test]
fn a_play_exact_refused_by_a_faulted_runtime_keeps_its_position() {
    let mut app = app();
    app.player.as_ref().unwrap().fault_runtime();
    assert_eq!(app.run("transport.play", json!({"from": 96_000})).unwrap_err(), FAULTED);
    assert_eq!((app.play_pending(), app.midi_transport.retained), (false, 96_000));
    assert!(app.run("transport.play", json!({"from": 48_000})).unwrap_err().starts_with(FAULTED));
    assert_eq!((app.play_pending(), app.midi_transport.retained), (false, 48_000));
    step(&mut app);
    assert_eq!((app.is_playing(), app.midi_transport.retained), (false, 48_000));
}

/// A PlayExact held behind a Stop (StopPending Park) writes nothing while held and retained := at
/// when the Stop completes and admits it. The base had no held start (it wrote 96000 at once and
/// queued its Play behind the Stop); from the admission on, the values are the base's.
#[test]
fn a_held_play_exact_writes_retained_only_when_admitted() {
    let mut app = app();
    app.run("transport.play", json!({})).unwrap();
    for _ in 0..6 {
        step(&mut app);
    }
    assert_eq!(app.run("transport.stop", json!({})).unwrap()["transport"], "submitted");
    assert_eq!(app.run("transport.play", json!({"from": 96_000})).unwrap()["transport"], "held");
    assert_eq!(seen(&app), x(true, false, 0, "Stop pending"), "nothing written while held");
    let t = trace(&mut app, 6);
    assert_eq!(t[1..], [x(false, true, 96_000, "Play pending"), x(true, false, 96_000, "Playing")], "{t:?}");
}

/// A PlayExact while a session reset waits for its Stop (StopPending Reset, a no-effect cell)
/// writes nothing. The base wrote 96000 and started there (the recorded Reset difference).
#[test]
fn a_play_exact_in_a_no_effect_cell_writes_nothing() {
    let mut app = app();
    app.run("transport.play", json!({})).unwrap();
    for _ in 0..6 {
        step(&mut app);
    }
    app.run("session.new", json!({})).unwrap();
    assert_eq!(app.run("transport.play", json!({"from": 96_000})).unwrap()["transport"], "no_effect");
    assert_eq!(app.midi_transport.retained, 0);
    for _ in 0..6 {
        step(&mut app);
        assert_eq!(app.midi_transport.retained, 0);
    }
}
