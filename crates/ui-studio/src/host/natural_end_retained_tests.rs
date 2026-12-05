//! The retained position at a natural end: when playback ends by itself, the position the Player
//! came to rest at is kept as the retained position, the one MIDI Continue starts from, and the
//! working cursor stays where it was. Playing from stopped; a Play Edit started while recording
//! (the pass ends with the playback); and a start or a punch-in Record still waiting in the audio
//! side's lane when the playback before it ends (StartPending and RecordPending, which ends the
//! pass); a refusal drained in the same admission as the natural end, which ends the start group or
//! the pass first; and a user Stop, which is not a natural end. The clock-wait cases are in
//! `audio_devices/s2d_rig_tests.rs`. Commands, the device-free Player and MIDI transport input
//! only, so the same file builds on the base the slice changes: every value pinned here is what
//! that base shows for the same script (run there on a `git archive` copy in a fresh target).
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

/// A MIDI Continue (0xFB) from a controller.
fn midi_continue(stamp: u64) -> transit_playback::ButtonEvent {
    let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: 1, host_arrival_ns: stamp, seq: stamp };
    raw.bytes[0] = 0xfb;
    transit_playback::ButtonEvent { device: "Controller".into(), generation: 1, raw }
}

/// What the natural end and the Continue after it leave: (retained, cursor) once playback has
/// ended, the same three steps later, the start the Continue submits (pending Play, retained),
/// and the positions published while it plays (three steps).
type Seen = ((i64, i64), (i64, i64), (bool, i64), Vec<i64>);

/// Play Edit over 48000 to 50048 (its end ends the playback), then MIDI Continue.
fn natural_end_then_continue(app: &mut StudioApp) -> Seen {
    app.run("edit.select", json!({"start": 48_000, "end": 50_048})).unwrap();
    assert_eq!(app.run("transport.play_selection", json!({})).unwrap()["transport"], "submitted");
    let mut played = false;
    for _ in 0..20 {
        step(app);
        played |= app.is_playing();
        if played && !app.is_playing() {
            break;
        }
    }
    assert!(played && !app.is_playing(), "{}", app.status);
    let ended = (app.midi_transport.retained, app.cursor());
    for _ in 0..3 {
        step(app);
    }
    let later = (app.midi_transport.retained, app.cursor());
    app.dispatch_midi_buttons(vec![midi_continue(1)]);
    let start = (app.play_pending(), app.midi_transport.retained);
    let mut positions = Vec::new();
    for _ in 0..3 {
        step(app);
        positions.push(app.engine.transport.position);
    }
    (ended, later, start, positions)
}

/// The timeline's last position (`transit_time::MAX_POSITION`).
const LAST: i64 = 1 << 40;

/// What a user sees on each step after the request left pending: playing, a pending Play, the
/// retained position, the cursor, the recording flag and the status line (consecutive repeats
/// dropped).
type Step = (bool, bool, i64, i64, bool, String);

fn seen_step(app: &StudioApp) -> Step {
    (app.is_playing(), app.play_pending(), app.midi_transport.retained, app.cursor(), app.engine.transport.recording, app.status.clone())
}

/// Play Edit over 48000 to 50048 from stopped, stepped until it plays; then 32 Locates to 49792
/// (256 frames before the selection's end), which fill one audio callback's budget of ordinary
/// actions (`transit_playback::action_lane::CALLBACK_ACTIONS`): the request `last` submits next
/// waits in the lane while that callback plays out to the selection's end. The steps from there
/// (consecutive repeats dropped), then a MIDI Continue: (pending Play, retained) and the positions
/// published while it plays (three steps).
fn pending_behind_a_full_callback(app: &mut StudioApp, last: &dyn Fn(&mut StudioApp)) -> (Vec<Step>, (bool, i64), Vec<i64>) {
    behind_locates(app, transit_playback::action_lane::CALLBACK_ACTIONS, last)
}

/// As [`pending_behind_a_full_callback`] with `locates` Locates before the request `last` submits.
fn behind_locates(app: &mut StudioApp, locates: usize, last: &dyn Fn(&mut StudioApp)) -> (Vec<Step>, (bool, i64), Vec<i64>) {
    app.run("edit.select", json!({"start": 48_000, "end": 50_048})).unwrap();
    assert_eq!(app.run("transport.play_selection", json!({})).unwrap()["transport"], "submitted");
    for _ in 0..5 {
        if app.is_playing() {
            break;
        }
        step(app);
    }
    assert!(app.is_playing(), "{}", app.status);
    for _ in 0..locates {
        app.run("transport.locate", json!({"at": 49_792})).unwrap();
    }
    last(app);
    trace_then_continue(app)
}

/// The steps from here (consecutive repeats dropped), then a MIDI Continue: (pending Play,
/// retained) and the positions published while it plays (three steps).
fn trace_then_continue(app: &mut StudioApp) -> (Vec<Step>, (bool, i64), Vec<i64>) {
    let mut trace = vec![seen_step(app)];
    for _ in 0..6 {
        step(app);
        let s = seen_step(app);
        if trace.last() != Some(&s) {
            trace.push(s);
        }
    }
    app.dispatch_midi_buttons(vec![midi_continue(1)]);
    let start = (app.play_pending(), app.midi_transport.retained);
    let mut positions = Vec::new();
    for _ in 0..3 {
        step(app);
        positions.push(app.engine.transport.position);
    }
    (trace, start, positions)
}

fn x(playing: bool, pending: bool, retained: i64, cursor: i64, status: &str) -> Step {
    (playing, pending, retained, cursor, false, status.to_string())
}

/// StartPending: a Play Edit the audio side refuses (an empty selection at the timeline's last
/// position) waits behind the full callback while the playing selection ends by itself. The natural
/// end retains the endpoint (50048, not the Locates' 49792) with the start still pending; the
/// refusal follows one step later, and Continue starts at the endpoint. The cursor stays at the
/// Locates' target.
#[test]
fn a_natural_end_while_a_start_is_pending_retains_the_endpoint_for_continue() {
    let mut app = app();
    let seen = pending_behind_a_full_callback(&mut app, &|app| {
        app.run("edit.select", json!({"start": LAST, "end": LAST})).unwrap();
        assert_eq!(app.run("transport.play_selection", json!({})).unwrap()["transport"], "submitted");
    });
    let trace = vec![
        x(true, true, 49_792, 49_792, "Play pending"),
        x(false, true, 50_048, 49_792, "Play pending"),
        x(false, false, 50_048, 49_792, "The audio engine can't go there: the position is out of range."),
    ];
    assert_eq!(seen, (trace, (true, 50_048), vec![50_560, 51_072, 51_584]));
}

/// RecordPending: a punch-in Record of an armed MIDI track waits behind the full callback while
/// the playing selection ends by itself. The natural end retains the endpoint and ends the pass
/// ("Record pending" cleared, nothing recorded or placed); the audio side then refuses the punch
/// (the transport is not playing), and Continue starts at the endpoint.
#[test]
fn a_natural_end_while_a_punch_is_pending_retains_the_endpoint_and_ends_the_pass() {
    let dir = transit_test_support::TestDir::new("natural-end-pending-punch");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    for _ in 0..3 {
        step(&mut app);
    }
    let seen = pending_behind_a_full_callback(&mut app, &|app| {
        assert_eq!(app.run("transport.record", json!({})).unwrap()["transport"], "submitted");
    });
    let trace = vec![
        x(true, false, 49_792, 49_792, "Record pending"),
        x(false, false, 50_048, 49_792, ""),
        x(false, false, 50_048, 49_792, "Recording can't start: the transport is not playing."),
    ];
    assert_eq!(seen, (trace, (true, 50_048), vec![50_560, 51_072, 51_584]));
    assert!(app.engine.session().track(t).unwrap().clips().is_empty(), "nothing placed");
}

/// Playing from stopped: the natural end retains 50048, the cursor stays at 0, and Continue
/// starts there.
#[test]
fn a_natural_end_retains_the_endpoint_for_continue() {
    let mut app = app();
    assert_eq!(app.midi_transport.retained, 0);
    let seen = natural_end_then_continue(&mut app);
    assert_eq!(seen, ((50_048, 0), (50_048, 0), (true, 50_048), vec![50_560, 51_072, 51_584]));
}

/// A Play Edit started while recording a MIDI pass: its natural end ends the pass (as the base)
/// and retains the endpoint; Continue starts there.
#[test]
fn a_natural_end_while_recording_retains_the_endpoint_for_continue() {
    let dir = transit_test_support::TestDir::new("natural-end-retained");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    for _ in 0..3 {
        step(&mut app);
    }
    app.run("transport.record", json!({})).unwrap();
    for _ in 0..400 {
        if app.engine.transport.recording && app.status == "Recording" {
            break;
        }
        step(&mut app);
    }
    for _ in 0..5 {
        step(&mut app);
    }
    assert!(app.engine.transport.recording, "{}", app.status);
    assert_eq!(app.midi_transport.retained, 0);
    let seen = natural_end_then_continue(&mut app);
    assert_eq!(seen, ((50_048, 0), (50_048, 0), (true, 50_048), vec![50_560, 51_072, 51_584]));
}

/// StartPending as above with 31 Locates (one fewer than a full callback): the Play Edit's own
/// selection publishes a session first, so its start still reaches the audio side after the
/// callback that plays the selection out, and the steps are those of the full callback. The
/// endpoint is retained (50048, not the Locates' 49792) and Continue starts there; the cursor stays
/// at the Locates' target.
#[test]
fn one_locate_fewer_still_retains_the_endpoint_for_continue() {
    let mut app = app();
    let seen = behind_locates(&mut app, transit_playback::action_lane::CALLBACK_ACTIONS - 1, &|app| {
        app.run("edit.select", json!({"start": LAST, "end": LAST})).unwrap();
        assert_eq!(app.run("transport.play_selection", json!({})).unwrap()["transport"], "submitted");
    });
    let trace = vec![
        x(true, true, 49_792, 49_792, "Play pending"),
        x(false, true, 50_048, 49_792, "Play pending"),
        x(false, false, 50_048, 49_792, "The audio engine can't go there: the position is out of range."),
    ];
    assert_eq!(seen, (trace, (true, 50_048), vec![50_560, 51_072, 51_584]));
}

/// A start the audio side refuses because the session changed under it (the Play's precondition
/// publishes a new track, and before its plan is prepared Low Latency publishes a newer one):
/// submitted after the step that plays 49024 to 49536 of the selection 48000 to 50048, it is
/// serviced in the callback that plays the selection out to its end, so its refusal is drained in
/// the same admission as the natural end.
fn refused_in_the_ending_callback(app: &mut StudioApp) {
    app.run("edit.select", json!({"start": 48_000, "end": 50_048})).unwrap();
    assert_eq!(app.run("transport.play_selection", json!({})).unwrap()["transport"], "submitted");
    for _ in 0..10 {
        step(app);
        if app.engine.transport.position == 49_536 {
            break;
        }
    }
    assert!(app.is_playing() && app.engine.transport.position == 49_536, "{}", app.status);
    app.run("track.new", json!({"kind": "audio"})).unwrap();
    assert_eq!(app.run("transport.play", json!({"from": 96_000})).unwrap()["transport"], "submitted");
    app.run("options.low_latency", json!({"value": true})).unwrap();
}

/// StartPending: the only start of the group is refused in the callback that ends the playing
/// selection, so the group's refusal reaches Stopped before the natural end is delivered. The
/// endpoint is still retained, and Continue starts there.
#[test]
fn a_start_refused_with_the_natural_end_still_retains_the_endpoint() {
    let mut app = app();
    refused_in_the_ending_callback(&mut app);
    let seen = trace_then_continue(&mut app);
    let trace = vec![x(true, true, 96_000, 0, "Play pending"), x(false, false, 50_048, 0, SUPERSEDED), x(false, false, 50_048, 0, LOW_LATENCY)];
    assert_eq!(seen, (trace, (true, 50_048), vec![50_560, 51_072, 51_584]));
}

const SUPERSEDED: &str = "The audio engine rejected that change because the session changed under it.";
const LOW_LATENCY: &str = "Low Latency on: 0 inserts bypassed, 0.0 ms saved";

/// Recording a MIDI pass: the newest compatibility start's refusal ends the pass in the same
/// admission as the natural end of the Play Edit before it. The endpoint is still retained, the
/// pass ends once, and Continue starts at the endpoint.
#[test]
fn a_pass_ended_by_a_refusal_drained_with_the_natural_end_retains_the_endpoint() {
    let dir = transit_test_support::TestDir::new("natural-end-same-drain-pass");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    for _ in 0..3 {
        step(&mut app);
    }
    app.run("transport.record", json!({})).unwrap();
    for _ in 0..400 {
        if app.engine.transport.recording && app.status == "Recording" {
            break;
        }
        step(&mut app);
    }
    for _ in 0..5 {
        step(&mut app);
    }
    assert!(app.engine.transport.recording, "{}", app.status);
    refused_in_the_ending_callback(&mut app);
    let seen = trace_then_continue(&mut app);
    let trace = vec![
        (true, true, 96_000, 0, true, "Play pending".to_string()),
        x(false, false, 50_048, 0, SUPERSEDED),
        x(false, false, 50_048, 0, LOW_LATENCY),
    ];
    assert_eq!(seen, (trace, (true, 50_048), vec![50_560, 51_072, 51_584]));
    assert!(app.engine.session().track(t).unwrap().clips().is_empty(), "nothing captured, nothing placed");
}

/// Play from stopped, then Stop: the Stop's completion and the playback's end are read in the same
/// admission. A Stop is not a natural end: the retained position is the one the Stop leaves (where
/// playback stopped), the cursor stays, and Continue starts there. The trace starts after the step
/// that completes the Stop.
#[test]
fn a_stop_leaves_the_retained_position_continue_starts_from() {
    let mut app = app();
    assert_eq!(app.run("transport.play", json!({})).unwrap()["transport"], "submitted");
    for _ in 0..6 {
        step(&mut app);
    }
    assert!(app.is_playing(), "{}", app.status);
    assert_eq!(app.run("transport.stop", json!({})).unwrap()["transport"], "submitted");
    step(&mut app);
    let seen = trace_then_continue(&mut app);
    assert_eq!(seen, (vec![x(false, false, 3_072, 0, "Stopped")], (true, 3_072), vec![3_584, 4_096, 4_608]));
}

/// Play from stopped, then Stop and a Locate before the Stop completes: the Locate's target is the
/// retained position the Stop leaves, not where playback stopped, and Continue starts there. The
/// trace starts after the step that completes the Stop.
#[test]
fn a_stop_with_a_locate_leaves_the_locates_target_for_continue() {
    let mut app = app();
    assert_eq!(app.run("transport.play", json!({})).unwrap()["transport"], "submitted");
    for _ in 0..6 {
        step(&mut app);
    }
    assert!(app.is_playing(), "{}", app.status);
    assert_eq!(app.run("transport.stop", json!({})).unwrap()["transport"], "submitted");
    app.run("transport.locate", json!({"at": 12_345})).unwrap();
    step(&mut app);
    let seen = trace_then_continue(&mut app);
    assert_eq!(seen, (vec![x(false, false, 12_345, 12_345, "Stopped")], (true, 12_345), vec![12_857, 13_369, 13_881]));
}
