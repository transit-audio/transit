//! The real Player port (ADR 0062 S2d staging (d)), unattached, on the device-free Player.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::Services;
use crate::host::lifecycle::{RecordStart, StartCommand, Submission, Submitted};
use serde_json::json;
use transit_engine::Engine;
use transit_model::TrackId;
use transit_playback::PlayerError;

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

fn until(app: &mut StudioApp, limit: usize, done: impl Fn(&StudioApp) -> bool) {
    for _ in 0..limit {
        if done(app) {
            return;
        }
        step(app);
    }
    assert!(done(app), "not reached in {limit} steps: {}", app.status);
}

fn tracked(s: Submitted<Sequence>) -> Sequence {
    match s {
        Submitted::Tracked(sequence) => sequence,
        other => panic!("not tracked: {other:?}"),
    }
}

/// The Stop-first order through the real Player: the Stop is submitted, an audio block runs in
/// between, then the pass is finalized with its own record-off, which takes a later sequence; the
/// take is finalized and the pass ends as the legacy Stop ends it.
#[test]
fn a_stop_is_submitted_before_the_finalization_and_its_record_off_with_a_block_between() {
    let dir = transit_test_support::TestDir::new("port");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| a.engine.transport.recording && a.is_playing());
    let clips_before = app.engine.session().tracks.iter().map(|t| t.clips().len()).sum::<usize>();
    let mut port = PlayerPort::new(&mut app);
    let stop = tracked(port.submit(Submission::Stop));
    // A callback between the two submissions.
    port.app.player.as_ref().unwrap().step_device_free();
    let record_off = tracked(port.finish_pass(false).unwrap());
    assert!(stop < record_off, "the Stop is submitted first");
    assert!(app.take_plan.is_none(), "the take is finalized");
    let clips_after = app.engine.session().tracks.iter().map(|t| t.clips().len()).sum::<usize>();
    assert!(clips_after >= clips_before);
}

fn give_up_reopen(app: &mut StudioApp) {
    for _ in 0..10 {
        if app.reopen.gave_up() {
            break;
        }
        if !app.reopen.pending() {
            app.reopen.trouble(transit_playback::reopen::ReopenCause::DriverReset, 0.0);
        }
        app.reopen.attempted(false, 0.0);
    }
}

/// On a faulted runtime the Stop-family submissions (Stop, Locate, Release, SetLoop, RecordOff)
/// and the finalization's record-off come back Faulted. Start and Record are not covered here:
/// Start's fault comes through its preconditions (the next test), and a Record start on a faulted
/// runtime needs a prepared pass, which a faulted runtime refuses to arm.
#[test]
fn the_stop_family_is_faulted_on_a_faulted_runtime() {
    let mut app = app();
    app.player.as_ref().unwrap().fault_runtime();
    app.player.as_ref().unwrap().step_device_free();
    let mut port = PlayerPort::new(&mut app);
    for submission in [Submission::Stop, Submission::Locate(48_000), Submission::Release, Submission::SetLoop, Submission::RecordOff] {
        assert_eq!(port.submit(submission), Submitted::Faulted, "{submission:?}");
    }
    assert_eq!(port.finish_pass(true), Some(Submitted::Faulted));
}

/// A session publication that refuses with `Faulted` inside the Start preconditions comes back
/// Faulted (so the attached driver requests R13), not as a refusal.
#[test]
fn a_faulted_publication_in_the_start_preconditions_is_faulted() {
    let mut app = app();
    // A change the Player has not taken yet: the next start publishes it.
    app.run("track.new", json!({"kind": "midi"})).unwrap();
    app.player.as_ref().unwrap().fault_runtime();
    app.player.as_ref().unwrap().step_device_free();
    let mut port = PlayerPort::new(&mut app);
    assert_eq!(port.submit(Submission::Start(StartCommand::Play)), Submitted::Faulted);
}

/// Refusals carry their own text: a Start refused by its preconditions carries the reopen's text;
/// a Record with nothing prepared is refused before any Player call, with the text of
/// `NoPreparedRecording`; a Locate refused because the action lane is full carries the lane's
/// error.
#[test]
fn refusals_carry_their_own_text() {
    let mut app = app();
    give_up_reopen(&mut app);
    let mut port = PlayerPort::new(&mut app);
    let Submitted::Refused(start) = port.submit(Submission::Start(StartCommand::Play)) else { panic!("refused") };
    assert_eq!(start, "The audio device did not reopen after the driver reset. Use Audio › Reconnect Device.");
    let record = RecordStart { ticket: ready_ticket(), from: Some(0), count_in: None };
    assert_eq!(port.submit(Submission::Record(record)), Submitted::Refused(PlayerError::NoPreparedRecording.to_string()));
    // The ordinary action lane holds a bounded number of actions until the audio thread takes
    // them: with no block processed, Locates fill it and the next is refused with its error.
    let mut app = self::app();
    let mut port = PlayerPort::new(&mut app);
    let refused = (0..2_000).find_map(|i| match port.submit(Submission::Locate(48 * i)) {
        Submitted::Refused(text) => Some(text),
        _ => None,
    });
    let text = refused.expect("the lane refuses once full");
    assert!(text.contains("not admitted"), "{text}");
}

fn ready_ticket() -> transit_playback::record::start::Ticket {
    let (mut control, _publisher) = transit_playback::record::start::pair(transit_mix::EngineEpoch::FIRST);
    control.prepare().unwrap().ticket()
}

/// With no render running, a cancel and a poll return no Stops; the render's own orchestration is
/// untouched (render ownership is S2e's).
#[test]
fn a_render_cancel_and_poll_without_a_render_return_no_stops() {
    let mut app = app();
    let mut port = PlayerPort::new(&mut app);
    let ledger = Ledger::default();
    assert!(port.host(Effect::CancelRender(crate::host::lifecycle::CancelReason::Dialog), &ledger).is_empty());
    assert!(port.host(Effect::TrackRenderObligations, &ledger).is_empty());
}

/// The held start is admitted nested, through the host's own admission: Play is submitted.
#[test]
fn a_held_start_is_admitted_nested() {
    let mut app = app();
    let mut port = PlayerPort::new(&mut app);
    port.admit_held(Held { start: StartCommand::Play, generation: 0 });
    assert!(app.play_pending(), "the held Play was submitted");
}

/// What is drained carries the current Player's runtime, which moves at the Player's retirement.
#[test]
fn the_port_stamps_with_the_current_players_runtime() {
    let mut app = app();
    let before = PlayerPort::new(&mut app).runtime();
    let new = transit_playback::Player::prepare_device_free(app.engine.session_arc()).unwrap();
    app.player = Some(new);
    let _ = app.admit(crate::host::Cause::OldPlayerRetired);
    assert_eq!(PlayerPort::new(&mut app).runtime(), before + 1);
}

fn on(frame: u64, track: TrackId, key: u8) -> transit_playback::midi_capture::CapturedEvent {
    transit_playback::midi_capture::CapturedEvent {
        frame,
        track,
        channel: 0,
        message: transit_mix::Message::NoteOn { key, velocity: 100, id: transit_mix::NoteId::NONE },
        approximate: false,
    }
}

fn off(frame: u64, track: TrackId, key: u8) -> transit_playback::midi_capture::CapturedEvent {
    transit_playback::midi_capture::CapturedEvent {
        message: transit_mix::Message::NoteOff { key, velocity: 0, id: transit_mix::NoteId::NONE },
        ..on(frame, track, key)
    }
}

/// Every MIDI note placed on the session's tracks: (pitch, start, length).
fn placed_notes(app: &StudioApp) -> Vec<(u8, i64, i64)> {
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

/// One MIDI pass with capture injected before the Stop, between the Stop and the finalization
/// (with an audio block processed in between) and after it, ended either by the legacy Stop
/// (`transport.stop`: Stop and finalization in one call) or by the port in the Stop-first order.
fn midi_pass(through_port: bool) -> Vec<(u8, i64, i64)> {
    let dir = transit_test_support::TestDir::new("port-midi");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| a.is_playing() && a.player.as_ref().unwrap().midi_recording_latch().is_some());
    let latch = app.player.as_ref().unwrap().midi_recording_latch().unwrap().output_frame;
    app.player.as_ref().unwrap().inject_midi_capture(on(latch + 100, t, 60));
    app.player.as_ref().unwrap().inject_midi_capture(off(latch + 2_000, t, 60));
    for _ in 0..8 {
        step(&mut app);
    }
    let between = |app: &StudioApp| {
        let p = app.player.as_ref().unwrap();
        p.inject_midi_capture(on(latch + 3_000, t, 62));
        p.inject_midi_capture(off(latch + 3_500, t, 62));
        p.step_device_free();
    };
    if through_port {
        let mut port = PlayerPort::new(&mut app);
        tracked(port.submit(Submission::Stop));
        between(port.app);
        tracked(port.finish_pass(false).unwrap());
    } else {
        app.run("transport.stop", json!({})).unwrap();
        between(&app);
    }
    app.player.as_ref().unwrap().inject_midi_capture(on(latch + 9_000, t, 64));
    app.player.as_ref().unwrap().inject_midi_capture(off(latch + 9_500, t, 64));
    placed_notes(&app)
}

/// What the Stop-first port retains compared with the legacy Stop, for capture before the Stop,
/// between the Stop's submission and the finalization (an audio block processed in between), and
/// after the finalization. Before: the same notes on both paths. After: neither keeps them. Between:
/// only the port has such an interval (the legacy Stop finalizes in the same call), and the port
/// keeps what was captured in it; the legacy path, with the same events injected right after its
/// call, does not. This pins the difference for a ruling (see the note); it does not claim the two
/// paths are equal. (Injection stands in for the audio thread's capture, which it bypasses; audio
/// content needs an input signal the device-free Player lacks and is owed at the activation's
/// gates.)
#[test]
fn the_stop_first_port_keeps_midi_captured_between_the_stop_and_the_finalization() {
    let legacy = midi_pass(false);
    let port = midi_pass(true);
    let pitches = |notes: &[(u8, i64, i64)]| notes.iter().map(|n| n.0).collect::<Vec<_>>();
    assert_eq!(pitches(&legacy), vec![60], "legacy: only the capture before its Stop");
    assert_eq!(pitches(&port), vec![60, 62], "port: before, and between the Stop and the finalization");
    assert_eq!(port.first(), legacy.first(), "the note before the Stop is placed identically");
}
