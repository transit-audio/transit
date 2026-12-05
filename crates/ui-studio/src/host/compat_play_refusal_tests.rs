//! A Play-family start submitted during a MIDI pass under S2d's compatibility rule
//! (`pass_guards=false`, until S2e) and refused by the audio side without a fault, as the base
//! presents it: a refusal of the newest such start (the Play slot's) ends the pass at once, its take
//! placed with what it captured, its record-off submitted, playback going on when it was going, the
//! refusal on the line; the user's later Stop stops playback and places nothing more. A refusal of
//! an older start, or one arriving after a Stop, leaves the pass to the Stop. Two refusals the host
//! can meet: Play Edit over an empty selection at the timeline's last position (the audio thread
//! refuses the range before it touches the transport) and a start whose session plan a Low Latency
//! change superseded before it was prepared (`options.low_latency` publishes at once).
//!
//! Commands, the delivery seam and the device-free Player only, so the same file builds on the base
//! the slice changes: every trace pinned here is what that base shows for the same script (run there
//! on a `git archive` copy in a fresh target). The clock-wait cases are in
//! `audio_devices/s2d_rig_tests.rs`, since only an audio pass waits for the device clock.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Services, StudioApp};
use serde_json::json;
use transit_model::TrackId;

/// The timeline's last position (`transit_time::MAX_POSITION`).
const LAST: i64 = 1 << 40;
const OUT_OF_RANGE: &str = "The audio engine can't go there: the position is out of range.";
const SUPERSEDED: &str = "The audio engine rejected that change because the session changed under it.";
const LOW_LATENCY: &str = "Low Latency on: 0 inserts bypassed, 0.0 ms saved";
const CANCELED: &str = "Recording was canceled before it could start.";
const ONE_NOTE: &str = "Recorded 1 MIDI clip (1 note) on MIDI 1";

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

/// An armed MIDI track, the session reaching the Player; `count_in` one bar.
fn armed(dir: &transit_test_support::TestDir, count_in: bool) -> (StudioApp, TrackId) {
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    if count_in {
        app.ui.count_in = true;
        app.ui.count_in_bars = 1;
    }
    for _ in 0..3 {
        step(&mut app);
    }
    (app, t)
}

fn note(frame: u64, track: TrackId, key: u8, on: bool) -> transit_playback::midi_capture::CapturedEvent {
    let message = if on {
        transit_mix::Message::NoteOn { key, velocity: 100, id: transit_mix::NoteId::NONE }
    } else {
        transit_mix::Message::NoteOff { key, velocity: 0, id: transit_mix::NoteId::NONE }
    };
    transit_playback::midi_capture::CapturedEvent { frame, track, channel: 0, message, approximate: false }
}

/// Where the pass is when the start is submitted.
#[derive(Clone, Copy, Debug)]
enum At {
    /// Recording from stopped, latched, one note captured after the latch.
    Recording,
    /// Right after Record, before the audio side took it.
    RecordPending,
    /// As `RecordPending`, with one host step and no audio block after the start command, so the
    /// refusal reaches the host before the audio side takes the Record.
    RecordPendingHostStep,
    /// During a one-bar count-in.
    CountIn,
}

/// How the start is refused.
#[derive(Clone, Copy, Debug)]
enum Refusal {
    /// Play Edit over an empty selection at the last position: refused by the audio thread.
    EmptySelectionAtTheEnd,
    /// A Play from a position whose session plan is still preparing, superseded by a Low Latency
    /// change before it is prepared.
    Superseded,
}

fn setup(app: &mut StudioApp, t: TrackId, at: At) {
    app.run("transport.record", json!({})).unwrap();
    match at {
        At::Recording => {
            for _ in 0..400 {
                if app.engine.transport.recording && app.status == "Recording" {
                    break;
                }
                step(app);
            }
            for _ in 0..5 {
                step(app);
            }
            let latch = app.player.as_ref().unwrap().midi_recording_latch().unwrap().output_frame;
            app.player.as_ref().unwrap().inject_midi_capture(note(latch + 100, t, 60, true));
            app.player.as_ref().unwrap().inject_midi_capture(note(latch + 2_000, t, 60, false));
            for _ in 0..8 {
                step(app);
            }
            assert!(app.engine.transport.recording, "{}", app.status);
        }
        At::RecordPending | At::RecordPendingHostStep => {}
        At::CountIn => {
            for _ in 0..3 {
                step(app);
            }
            assert_eq!(app.status, "Count-in");
        }
    }
}

fn refuse(app: &mut StudioApp, refusal: Refusal) {
    match refusal {
        Refusal::EmptySelectionAtTheEnd => {
            app.run("edit.select", json!({"start": LAST, "end": LAST})).unwrap();
            assert_eq!(app.run("transport.play_selection", json!({})).unwrap()["transport"], "submitted");
        }
        Refusal::Superseded => {
            // The session changes, the Play's precondition publishes it, and before the plan is
            // prepared Low Latency publishes a newer one.
            app.run("track.new", json!({"kind": "audio"})).unwrap();
            assert_eq!(app.run("transport.play", json!({"from": 96_000})).unwrap()["transport"], "submitted");
            app.run("options.low_latency", json!({"value": true})).unwrap();
        }
    }
}

/// What a user sees: the status line, a pending Play, playback, and the clips placed (start,
/// length).
type Seen = (String, bool, bool, Vec<(i64, i64)>);

fn seen(app: &StudioApp) -> Seen {
    let s = app.engine.session_arc();
    let clips = s.tracks.iter().flat_map(|t| t.clips().iter().map(|c| (c.start, c.length))).collect();
    (app.status.clone(), app.play_pending(), app.is_playing(), clips)
}

/// The trace, consecutive repeats dropped.
struct Trace(Vec<Seen>);

impl Trace {
    fn see(&mut self, app: &StudioApp) {
        let s = seen(app);
        if self.0.last() != Some(&s) {
            self.0.push(s);
        }
    }
}

fn x(status: &str, pending: bool, playing: bool, clips: &[(i64, i64)]) -> Seen {
    (status.to_string(), pending, playing, clips.to_vec())
}

/// Every MIDI note placed: (pitch, start, length).
fn notes(app: &StudioApp) -> Vec<(u8, i64, i64)> {
    let s = app.engine.session_arc();
    let mut notes: Vec<_> = s
        .tracks
        .iter()
        .flat_map(|t| t.clips().iter())
        .filter_map(|c| match &c.content {
            transit_model::ClipContent::Midi { sequence } => Some(sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect::<Vec<_>>()),
            _ => None,
        })
        .flatten()
        .collect();
    notes.sort_unstable();
    notes
}

/// The script: the pass where `at` puts it, the refused start, `blocks` steps, then the user's
/// Stop and six steps. The trace from the pass's state on, and the notes placed at the end.
fn trace(at: At, refusal: Refusal, blocks: usize) -> (Vec<Seen>, Vec<(u8, i64, i64)>) {
    let dir = transit_test_support::TestDir::new("compat-refusal");
    let (mut app, t) = armed(&dir, matches!(at, At::CountIn));
    setup(&mut app, t, at);
    let mut trace = Trace(Vec::new());
    trace.see(&app);
    refuse(&mut app, refusal);
    trace.see(&app);
    if matches!(at, At::RecordPendingHostStep) {
        app.step_host(0.0, 0.0, std::time::Duration::ZERO);
        trace.see(&app);
    }
    for _ in 0..blocks {
        step(&mut app);
        trace.see(&app);
    }
    assert_eq!(app.run("transport.stop", json!({})).unwrap()["transport"], "submitted");
    trace.see(&app);
    for _ in 0..6 {
        step(&mut app);
        trace.see(&app);
    }
    (trace.0, notes(&app))
}

/// While recording, the newest start's refusal ends the pass: the take is placed with its note at
/// the refusal (where the pass had got to), playback goes on, and the Stop then only stops it.
#[test]
fn the_newest_starts_refusal_while_recording_places_the_take_and_plays_on() {
    let take = [(0, 8192)];
    assert_eq!(
        trace(At::Recording, Refusal::EmptySelectionAtTheEnd, 10),
        (
            vec![
                x("Recording", false, true, &[]),
                x("Play pending", true, true, &[]),
                x(OUT_OF_RANGE, false, true, &take),
                x("Stop pending", false, true, &take),
                x("Stopped", false, false, &take),
            ],
            vec![(60, 4, 76)]
        )
    );
    let take = [(0, 7680)];
    assert_eq!(
        trace(At::Recording, Refusal::Superseded, 10),
        (
            vec![
                x("Recording", false, true, &[]),
                x("Play pending", true, true, &[]),
                x(SUPERSEDED, false, true, &take),
                x(LOW_LATENCY, false, true, &take),
                x("Stop pending", false, true, &take),
                x("Stopped", false, false, &take),
            ],
            vec![(60, 4, 76)]
        )
    );
}

/// Right after Record: the audio side takes the Record (playback starts) and then refuses the
/// start; the pass ends there with nothing captured, playback goes on, and the Stop stops it.
#[test]
fn the_newest_starts_refusal_right_after_record_ends_the_pass_and_plays_on() {
    assert_eq!(
        trace(At::RecordPending, Refusal::EmptySelectionAtTheEnd, 10),
        (
            vec![
                x("Record pending", true, false, &[]),
                x("Play pending", true, false, &[]),
                x("Play pending", true, true, &[]),
                x(OUT_OF_RANGE, false, true, &[]),
                x("Stop pending", false, true, &[]),
                x("Stopped", false, false, &[]),
            ],
            vec![]
        )
    );
    assert_eq!(
        trace(At::RecordPending, Refusal::Superseded, 10),
        (
            vec![
                x("Record pending", true, false, &[]),
                x("Play pending", true, false, &[]),
                x(SUPERSEDED, false, true, &[]),
                x(LOW_LATENCY, false, true, &[]),
                x("Stop pending", false, true, &[]),
                x("Stopped", false, false, &[]),
            ],
            vec![]
        )
    );
    assert_eq!(
        trace(At::RecordPendingHostStep, Refusal::EmptySelectionAtTheEnd, 10),
        (
            vec![
                x("Record pending", true, false, &[]),
                x("Play pending", true, false, &[]),
                x(OUT_OF_RANGE, false, true, &[]),
                x("Stop pending", false, true, &[]),
                x("Stopped", false, false, &[]),
            ],
            vec![]
        )
    );
}

/// The refusal reaches the host before the audio side takes the Record: the pass ends there, its
/// finalization cancels the record start, so the Record is refused too and nothing plays.
#[test]
fn the_newest_starts_refusal_before_the_record_is_taken_ends_the_pass_stopped() {
    assert_eq!(
        trace(At::RecordPendingHostStep, Refusal::Superseded, 10),
        (
            vec![
                x("Record pending", true, false, &[]),
                x("Play pending", true, false, &[]),
                x(SUPERSEDED, false, false, &[]),
                x(CANCELED, false, false, &[]),
                x("Stop pending", false, false, &[]),
                x("Stopped", false, false, &[]),
            ],
            vec![]
        )
    );
}

/// During a count-in (a Play from a position; Play Edit cancels the count-in by its own cell): the
/// pass ends at the refusal and the count-in never starts playback, past the bar's end.
#[test]
fn the_newest_starts_refusal_during_a_count_in_ends_the_pass() {
    assert_eq!(
        trace(At::CountIn, Refusal::Superseded, 200),
        (
            vec![
                x("Count-in", false, false, &[]),
                x("Play pending", true, false, &[]),
                x(SUPERSEDED, false, false, &[]),
                x(LOW_LATENCY, false, false, &[]),
                x("Stop pending", false, false, &[]),
                x("Stopped", false, false, &[]),
            ],
            vec![]
        )
    );
}

/// An older start's refusal (a newer start replaced it in the Play slot) leaves the pass recording:
/// the newer start plays and the Stop places the take, as the base does.
#[test]
fn an_older_starts_refusal_leaves_the_pass_to_the_stop() {
    let dir = transit_test_support::TestDir::new("compat-refusal-older");
    let (mut app, t) = armed(&dir, false);
    setup(&mut app, t, At::Recording);
    let mut trace = Trace(Vec::new());
    trace.see(&app);
    app.run("edit.select", json!({"start": LAST, "end": LAST})).unwrap();
    app.run("transport.play_selection", json!({})).unwrap();
    app.run("transport.play", json!({"from": 96_000})).unwrap();
    trace.see(&app);
    for _ in 0..10 {
        step(&mut app);
        trace.see(&app);
    }
    let recording = app.engine.transport.recording;
    app.run("transport.stop", json!({})).unwrap();
    trace.see(&app);
    for _ in 0..6 {
        step(&mut app);
        trace.see(&app);
    }
    assert!(recording, "the pass records on after the older start's refusal");
    let take = [(0, 12_288)];
    assert_eq!(
        (trace.0, notes(&app)),
        (
            vec![
                x("Recording", false, true, &[]),
                x("Play pending", true, true, &[]),
                x(OUT_OF_RANGE, false, true, &[]),
                x(ONE_NOTE, false, true, &take),
                x(ONE_NOTE, false, false, &take),
            ],
            vec![(60, 4, 76)]
        )
    );
}

/// The start's receipt held past the user's Stop: the Stop ends the pass and places the take once;
/// the late refusal is shown and ends nothing; a second Stop says "Stop pending", then "Stopped".
#[test]
fn a_refusal_after_the_stop_places_nothing_more() {
    let dir = transit_test_support::TestDir::new("compat-refusal-after-stop");
    let (mut app, t) = armed(&dir, false);
    setup(&mut app, t, At::Recording);
    let mut trace = Trace(Vec::new());
    trace.see(&app);
    app.run("edit.select", json!({"start": LAST, "end": LAST})).unwrap();
    app.player.as_ref().unwrap().hold_notices(true);
    app.run("transport.play_selection", json!({})).unwrap();
    for _ in 0..2 {
        step(&mut app);
        trace.see(&app);
    }
    assert_eq!(app.run("transport.stop", json!({})).unwrap()["transport"], "submitted");
    trace.see(&app);
    app.player.as_ref().unwrap().hold_notices(false);
    for _ in 0..10 {
        step(&mut app);
        trace.see(&app);
    }
    app.run("transport.stop", json!({})).unwrap();
    trace.see(&app);
    for _ in 0..6 {
        step(&mut app);
        trace.see(&app);
    }
    let take = [(0, 8192)];
    assert_eq!(
        (trace.0, notes(&app)),
        (
            vec![
                x("Recording", false, true, &[]),
                x("Play pending", true, true, &[]),
                x(ONE_NOTE, false, true, &take),
                x(OUT_OF_RANGE, false, false, &take),
                x("Stop pending", false, false, &take),
                x("Stopped", false, false, &take),
            ],
            vec![(60, 4, 76)]
        )
    );
}
