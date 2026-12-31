//! The real Player port (ADR 0062 S2d) on the device-free Player, attached: the app's own paths
//! (`transport.stop`, starts) run through the same port, so the tests that run a command and the
//! port side by side establish that both entries behave alike, not parity with the code before
//! S2d; parity with that code is pinned by values captured from it where a test says so.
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
/// take is finalized.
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
    let record_off = tracked(port.finish_pass(false, None, false).unwrap());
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
    assert_eq!(port.finish_pass(true, None, false), Some(Submitted::Faulted));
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
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: false,
        ticket: 0,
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

/// One MIDI pass with capture injected before the Stop, between the Stop's submission and the
/// finalization (with one device-free audio block processed there), and after the finalization,
/// ended either by the Stop command (`transport.stop`, with the same events and block run at the
/// same point through its test hook, after the Stop's submission and before the finalization) or
/// by calling the port directly (Stop submitted, the same events and block, then `finish_pass`).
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
    let between = move |app: &mut StudioApp| {
        let p = app.player.as_ref().unwrap();
        p.inject_midi_capture(on(latch + 3_000, t, 62));
        p.inject_midi_capture(off(latch + 3_500, t, 62));
        p.step_device_free();
    };
    if through_port {
        let mut port = PlayerPort::new(&mut app);
        tracked(port.submit(Submission::Stop));
        between(port.app);
        tracked(port.finish_pass(false, None, false).unwrap());
    } else {
        app.test_before_finish = Some(Box::new(between));
        app.run("transport.stop", json!({})).unwrap();
        assert!(app.test_before_finish.is_none(), "the hook ran in the Stop command's path");
    }
    app.player.as_ref().unwrap().inject_midi_capture(on(latch + 9_000, t, 64));
    app.player.as_ref().unwrap().inject_midi_capture(off(latch + 9_500, t, 64));
    placed_notes(&app)
}

/// The Stop command (which, attached, ends the pass through the port) and a direct call of the port
/// place the same notes, and those are the notes the code before S2d placed for the same script:
/// the note before the Stop and the one in the interval between the Stop's submission and the
/// finalization, never the one captured after the finalization. The pinned (pitch, start, length)
/// values were printed by this script on a `git archive` copy of that base built in a fresh target
/// (its Stop then ran `stop_play` and `finish_recording`, with the same hook and block). Injection
/// bypasses the audio thread's capture gate; real ingress is `player_port_ingress_tests.rs`.
#[test]
fn the_stop_command_and_the_port_place_the_notes_the_base_placed() {
    let command = midi_pass(false);
    let port = midi_pass(true);
    assert_eq!(command, vec![(60, 4, 76), (62, 120, 20)], "the base's notes, positions and lengths");
    assert_eq!(port, command, "the same notes through the port");
}

/// The command result the base answers when a session publication inside the Start preconditions is
/// refused without a fault (its first diagnostic, not the still-updating sentence the status line
/// shows last), captured on a `git archive` copy of the base in a fresh target by running this
/// test's setup and the base's `start_play`, then reading the command's noted refusal.
const BASE_PUBLICATION_REFUSAL: &str =
    "session request results must be collected before another update; session request results must be collected before another update";

/// A session publication refused without a fault inside the Start preconditions: the start the
/// command runs and the port called directly both answer the base's text for the same failure, and
/// since the D8 amendment (2026-12-12: the user is told why the Play did not start) the status line
/// ends on that cause too, no longer on the still-updating sentence.
#[test]
fn a_refused_publication_answers_the_bases_first_diagnostic() {
    // Session changes published without collecting their results until the Player's bounded
    // session-request queue refuses one (backpressure); one more change is then pending.
    let setup = || {
        let mut app = app();
        let mut refused = false;
        for _ in 0..200 {
            app.run("track.new", json!({"kind": "midi"})).unwrap();
            if !app.sync_player_session() {
                refused = true;
                break;
            }
        }
        assert!(refused, "the session-request queue refuses once full");
        app.run("track.new", json!({"kind": "midi"})).unwrap();
        app
    };
    // The command's start (through the lifecycle), run at the same point (no drain in between, as
    // the port is called): its result answers the first refusal noted, and the status line ends on
    // that same cause.
    let mut command = setup();
    command.admission.clear_accounting_for_test();
    let (from, end, looped) = command.cursor_start();
    command.start_play(from, end, looped);
    let command_text = command.admission.refusal_for_test().expect("the command's start was refused").to_owned();
    assert_eq!(command.status.last_text(), command_text, "the status line's last sentence is the cause");
    assert_eq!(command_text, BASE_PUBLICATION_REFUSAL, "the command answers the base's text");
    let mut app = setup();
    let mut port = PlayerPort::new(&mut app);
    let Submitted::Refused(port_text) = port.submit(Submission::Start(StartCommand::Play)) else { panic!("refused") };
    assert_eq!(port_text, BASE_PUBLICATION_REFUSAL, "the port answers the base's text");
}

/// The command result the base answers when a Play's nested reopen is refused by the recording
/// preflight, captured as [`BASE_PUBLICATION_REFUSAL`] was, with this test's setup.
const BASE_REOPEN_REFUSAL: &str = "Stop recording before changing the audio devices.";

/// The nested reopen's String error: a session whose sample rate changed needs a Player reopen
/// (`NeedsReopen`), and while a recording runs the nested replacement's preflight refuses it
/// (`REFUSED_RECORDING`) before anything is opened. The port called directly answers the base's
/// text for that failure, as a refusal, not Faulted. Since slice S2e the command's own start is
/// ignored while recording (D2), so it reaches no precondition and answers no refusal (on the base
/// it answered the same text as the port).
#[test]
fn a_nested_reopen_refused_by_the_recording_preflight_answers_the_bases_text() {
    let setup = || {
        let dir = transit_test_support::TestDir::new("port-reopen");
        let mut app = app();
        app.autosave_dir = Some(dir.join("Autosave"));
        let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
        app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
        app.run("transport.record", json!({})).unwrap();
        until(&mut app, 400, |a| a.engine.transport.recording && a.is_playing());
        app.engine.session_mut().sample_rate = transit_time::SampleRate::new(44_100).unwrap();
        (app, dir)
    };
    let (mut command, _command_dir) = setup();
    command.admission.clear_accounting_for_test();
    let (from, end, looped) = command.cursor_start();
    command.start_play(from, end, looped);
    assert_eq!(command.admission.refusal_for_test(), None, "D2: the command's start is ignored while recording");
    let (mut app, _dir) = setup();
    let mut port = PlayerPort::new(&mut app);
    let result = port.submit(Submission::Start(StartCommand::Play));
    assert_eq!(result, Submitted::Refused(BASE_REOPEN_REFUSAL.into()), "the port answers the base's text, not Faulted");
    assert!(BASE_REOPEN_REFUSAL.contains(crate::audio_devices::REFUSED_RECORDING));
}
