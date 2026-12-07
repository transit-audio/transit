//! The admission boundary (ADR 0062 section 7, slice S2c) on the device-free Player: a command's
//! transport requests are admitted before it returns, with today's meanings, and it answers with
//! what happened (B13).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Services, StudioApp};
use serde_json::json;
use transit_engine::Engine;
use transit_model::TrackId;
use transit_time::Range;

/// The device-free host over the default session, a few blocks in.
fn app() -> StudioApp {
    let engine = Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    for _ in 0..3 {
        step(&mut app);
    }
    app
}

/// The device-free host with one armed MIDI track; its scratch folder stays alive with it.
fn armed() -> (StudioApp, transit_test_support::TestDir) {
    let dir = transit_test_support::TestDir::new("admission");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    (app, dir)
}

/// One audio block, then the host step.
fn step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
}

/// Steps until `done`, at most `limit`.
fn until(app: &mut StudioApp, limit: usize, done: impl Fn(&StudioApp) -> bool) {
    for _ in 0..limit {
        if done(app) {
            return;
        }
        step(app);
    }
    assert!(done(app), "not reached in {limit} steps: {}", app.status);
}

/// The attempts to reopen the device ran out: every start is refused until the user reconnects.
fn reopen_gave_up(app: &mut StudioApp) {
    use transit_playback::reopen::ReopenCause;
    for _ in 0..10 {
        if app.reopen.gave_up() {
            return;
        }
        if !app.reopen.pending() {
            app.reopen.trouble(ReopenCause::DriverReset, 0.0);
        }
        app.reopen.attempted(false, 0.0);
    }
    assert!(app.reopen.gave_up());
}

#[test]
fn admission_is_synchronous_with_todays_meanings() {
    let mut app = app();
    // Play: the Player's start is submitted and tracked when the command returns.
    let reply = app.run("transport.play", json!({})).unwrap();
    assert_eq!(reply["transport"], "submitted");
    assert!(app.play_pending(), "the Play is tracked at once");
    assert_eq!(app.status, "Play pending");
    assert!(app.engine.transport_requests.is_empty(), "nothing waits for a frame");
    until(&mut app, 20, StudioApp::is_playing);
    // Play while playing changes nothing, as before.
    assert_eq!(app.run("transport.play", json!({})).unwrap()["transport"], "no_effect");
    // Stop: pending when the command returns.
    assert_eq!(app.run("transport.stop", json!({})).unwrap()["transport"], "submitted");
    assert!(app.midi_stop_pending());
    assert_eq!(app.status, "Stop pending");
    until(&mut app, 20, |a| !a.is_playing() && !a.midi_stop_pending());
    // A command that moves no transport answers as before, with no transport field.
    let reply = app.run("track.new", json!({"kind": "midi"})).unwrap();
    assert!(reply.get("transport").is_none(), "{reply}");
}

/// B13: a refused transport command fails at once with the reason (it used to answer `Ok` and
/// say the reason on the status line a frame later).
#[test]
fn a_refused_transport_command_fails_at_once_with_its_reason() {
    let mut app = app();
    app.run("track.new", json!({"kind": "midi"})).unwrap();
    let refused = app.run("transport.record", json!({})).unwrap_err();
    assert_eq!(refused, "No track is record-enabled: click the R button on the track to record.");
    assert_eq!(app.status, refused, "the status line still says it");
    assert!(app.take_plan.is_none() && crate::host::testing::nothing_records(&app));
    // A start refused while the device waits to be reconnected.
    reopen_gave_up(&mut app);
    let refused = app.run("transport.play", json!({})).unwrap_err();
    assert_eq!(refused, "The audio device did not reopen after the driver reset. Use Audio › Reconnect Device.");
    assert!(!app.play_pending());
}

#[test]
fn locate_then_play_keeps_the_locate_when_play_is_refused() {
    let mut app = app();
    app.engine.session_mut().edit.selection = Range::new(48_000, 96_000);
    reopen_gave_up(&mut app);
    // `edit.play_timeline` queues a Locate, then a Play: the Play is refused, the Locate stays.
    let refused = app.run("edit.play_timeline", json!({})).unwrap_err();
    assert!(refused.starts_with("The audio device did not reopen"), "{refused}");
    assert_eq!(app.cursor(), 48_000, "the Locate stays applied");
    assert_eq!(app.retained(), 48_000);
    assert!(!app.play_pending() && !app.is_playing());
}

/// B13: a transport command made while a take-safe locate waits to resume the pass is deferred,
/// and says so.
#[test]
fn a_command_during_a_take_safe_locate_is_deferred() {
    let (mut app, _dir) = armed();
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| a.engine.transport.recording && a.is_playing());
    assert_eq!(app.run("transport.locate", json!({"at": 96_000})).unwrap()["transport"], "submitted");
    assert_eq!(crate::host::testing::resume_target(&app), Some(96_000));
    // A Play waits for the resumed pass (a Locate retargets the pending Resume instead, D10).
    let reply = app.run("transport.play", json!({})).unwrap();
    assert_eq!(reply["transport"], "deferred");
    assert_eq!(crate::host::testing::deferred(&app), [transit_engine::TransportRequest::Play]);
}

#[test]
fn recovery_admits_its_reset() {
    let dir = transit_test_support::TestDir::new("admission-recovery");
    let root = dir.join("Autosave");
    let mut first = StudioApp::new(Engine::default(), None, Services::default());
    first.autosave_dir = Some(root.clone());
    first.run("track.new", json!({"name": "Vocal"})).unwrap();
    first.close_autosave();
    drop(first);
    let mut app = app();
    app.autosave_dir = Some(root.clone());
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 20, StudioApp::is_playing);
    let left = transit_engine::autosave::leftovers(&root);
    assert_eq!(left.len(), 1);
    let generation = app.admission.reset_generation;
    app.recover(&left[0]);
    // The recovered session's reset is admitted before `recover` returns: nothing waits for a
    // frame, and the old playback's Stop is pending as a reset's.
    assert!(app.engine.session().track_by_name("Vocal").is_some());
    assert!(app.engine.transport_requests.is_empty());
    assert_eq!(app.admission.reset_generation, generation + 1);
    assert!(app.midi_stop_pending());
    assert!(matches!(app.transport_phase(), crate::host::lifecycle::TransportPhase::StopPending { then: crate::host::lifecycle::AfterStop::Reset }));
}

/// A real-time render running (its job faked: only the interlock is read here).
fn rendering(app: &mut StudioApp) {
    app.finish.realtime.running = Some(crate::finish::Rendering {
        path: std::path::PathBuf::from("render.wav"),
        stems: Vec::new(),
        range: Range::new(0, 96_000),
        tracks: Vec::new(),
        uncompensated: Vec::new(),
        sample_rate: transit_time::SampleRate::default(),
    });
    // Since S2e the render with a Player is the Rendering phase.
    crate::host::testing::set_rendering(app);
}

#[test]
fn admission_refreshes_playing_before_deciding() {
    let mut app = app();
    app.engine.session_mut().edit.selection = Range::new(0, 48_000);
    app.run("transport.play_selection", json!({})).unwrap();
    until(&mut app, 40, |a| a.engine.transport.playing);
    // The playback ends by itself between two host steps: the published flag still says playing.
    for _ in 0..200 {
        if !app.player.as_ref().unwrap().is_playing() {
            break;
        }
        app.player.as_ref().unwrap().step_device_free();
    }
    assert!(!app.player.as_ref().unwrap().is_playing() && app.engine.transport.playing, "stale before the admission");
    // Toggle is decided on the refreshed transport: it starts playback, it does not send a Stop.
    assert_eq!(app.run("transport.toggle", json!({})).unwrap()["transport"], "submitted");
    assert!(!app.engine.transport.playing, "refreshed before deciding");
    assert!(app.play_pending() && !app.midi_stop_pending());
}

#[test]
fn ruler_locate_admits_synchronously() {
    let mut app = app();
    app.click_ruler(48_000);
    assert_eq!((app.cursor(), app.engine.transport.position), (48_000, 48_000), "stopped: cursor and position");
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 20, StudioApp::is_playing);
    app.click_ruler(96_000);
    assert!(crate::host::testing::locate_tracked(&app), "the playhead's Locate is tracked when the click returns");
    assert_eq!(app.cursor(), 96_000);
    until(&mut app, 20, |a| !crate::host::testing::locate_tracked(a));
    assert!(app.player.as_ref().unwrap().position() >= 96_000);
}

/// B14: a ruler or empty-space click outside a pass updates the retained position, as a Locate
/// does (it used to move only the cursor and the playhead).
#[test]
fn a_ruler_click_outside_a_pass_updates_the_retained_position() {
    let mut app = app();
    app.click_ruler(48_000);
    assert_eq!(app.retained(), 48_000, "stopped");
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 20, StudioApp::is_playing);
    app.click_empty(None, 96_000);
    assert_eq!(app.retained(), 96_000, "playing, empty space below the lanes");
}

/// B14: a click while a start is pending moves the cursor and sends the Player no Locate, so the
/// pending start is not moved.
#[test]
fn a_ruler_click_while_start_pending_sends_no_player_locate() {
    let mut app = app();
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 20, |a| a.is_playing() && !a.play_pending());
    app.run("transport.play", json!({"from": 48_000})).unwrap();
    assert!(app.play_pending() && app.is_playing(), "a start pending over playback");
    app.click_ruler(144_000);
    assert!(!crate::host::testing::locate_tracked(&app), "no Player Locate");
    assert!(app.play_pending(), "the start stays pending");
    assert_eq!(app.cursor(), 144_000);
}

/// B14: a click while a real-time render runs is refused with the render's text; the cursor stays.
#[test]
fn a_ruler_click_during_a_render_is_refused() {
    let mut app = app();
    app.set_cursor(24_000, None);
    rendering(&mut app);
    app.click_ruler(96_000);
    assert_eq!(app.status, crate::finish::REALTIME_REFUSED_TRANSPORT);
    assert_eq!(app.cursor(), 24_000, "the cursor stays");
    assert!(!crate::host::testing::locate_tracked(&app));
    app.click_empty(None, 72_000);
    assert_eq!(app.cursor(), 24_000);
}

/// B14: a click during a pass is a take-safe locate: the pass is finalized and resumed at the
/// click (it used to locate the recording playhead under the take).
#[test]
fn a_ruler_click_during_a_pass_is_take_safe() {
    let (mut app, _dir) = armed();
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| a.engine.transport.recording && a.is_playing());
    app.click_ruler(96_000);
    assert_eq!(app.cursor(), 96_000, "the cursor moves with the click");
    assert_eq!(crate::host::testing::resume_target(&app), Some(96_000), "the pass resumes at the click");
    // A click while the resume waits retargets it directly (D10), the cursor moves at once.
    app.click_ruler(120_000);
    assert_eq!(app.cursor(), 120_000);
    assert_eq!(crate::host::testing::resume_target(&app), Some(120_000));
    assert!(crate::host::testing::deferred(&app).is_empty(), "nothing waits: the Resume itself moved");
    app.click_empty(None, 132_000);
    assert_eq!(app.cursor(), 132_000, "the empty-space click agrees");
    assert!(app.take_plan.is_none(), "the pass is finalized at once");
    assert!(!crate::host::testing::locate_tracked(&app), "no Locate under the take");
    // The waiting Locates follow the resume: the pass resumes at the last click.
    until(&mut app, 800, |a| a.take_plan.as_ref().is_some_and(|p| p.start == 132_000) && a.engine.transport.recording);
}

/// An armed session saved to a scratch file, recording until it latched.
fn recording_with_a_saved_session() -> (StudioApp, transit_test_support::TestDir, String) {
    let (mut app, dir) = armed();
    let path = dir.join("Armed.transit").to_string_lossy().into_owned();
    // The save waits until the audio side has applied the document.
    let mut saved = Err(String::new());
    for _ in 0..20 {
        step(&mut app);
        saved = app.run("session.save_as", json!({"path": path}));
        if saved.is_ok() {
            break;
        }
    }
    saved.unwrap();
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| a.engine.transport.recording && a.is_playing());
    (app, dir, path)
}

/// D3, the synchronous supersession: a session replaced while a take-safe locate waits to resume
/// the pass disables the resume in the replacement's own admission, before any receipt or step
/// can release it.
#[test]
fn a_reset_disables_a_resume_restart() {
    let (mut app, _dir, path) = recording_with_a_saved_session();
    let before = app.record_start;
    app.run("transport.locate", json!({"at": 96_000})).unwrap();
    assert_eq!(crate::host::testing::resume_target(&app), Some(96_000));
    // Blocks and receipts only, until the Stop and the record-off retired: the resume is due.
    for _ in 0..40 {
        if crate::host::testing::resume_due(&app) {
            break;
        }
        app.player.as_ref().unwrap().step_device_free();
        app.poll_player();
    }
    assert!(crate::host::testing::resume_due(&app), "{}", app.status);
    app.run("session.open", json!({"path": path})).unwrap();
    assert_eq!(crate::host::testing::resume_target(&app), None, "the resume is disabled at once");
    for _ in 0..40 {
        step(&mut app);
    }
    assert_eq!(crate::host::testing::resume_target(&app), None);
    assert!(app.take_plan.is_none() && crate::host::testing::nothing_records(&app), "nothing records on the new document");
    assert_eq!(app.record_start, before, "no resumed pass was ever planned");
    assert!(!app.is_playing());
}

/// D3, defensive-state coverage for the test owed to S2c: a Locate during a reset's pending Stop
/// is not a take-safe locate even when the recording flag still reads raised, because the pass
/// belongs to the replaced document (the reset generation). The flag is set by hand: in this
/// sequence no real receipt raises it (the reset's record-off replaced the tracked Record, and
/// only the tracked request's receipt moves the flag), so this pins the generation rule, not a
/// reachable interleaving. The reachable D3 evidence is the next test.
#[test]
fn a_stale_recording_flag_after_a_reset_is_never_a_pass_to_resume() {
    let (mut app, _dir) = armed();
    let path = _dir.join("Armed.transit").to_string_lossy().into_owned();
    let mut saved = Err(String::new());
    for _ in 0..20 {
        step(&mut app);
        saved = app.run("session.save_as", json!({"path": path}));
        if saved.is_ok() {
            break;
        }
    }
    saved.unwrap();
    // Record pending: the engine allows a replacement until the recording flag is raised.
    app.run("transport.record", json!({})).unwrap();
    app.handle_transport(0.0);
    assert!(app.take_plan.is_some() && !app.engine.transport.recording);
    let before = app.record_start;
    app.run("session.open", json!({"path": path})).unwrap();
    app.handle_transport(0.0);
    assert!(app.midi_stop_pending(), "the reset's Stop is pending");
    // A stale raw recording flag (never a pass: the phase decides).
    app.engine.transport.recording = true;
    app.run("transport.locate", json!({"at": 48_000})).unwrap();
    app.handle_transport(0.0);
    assert_eq!(crate::host::testing::resume_target(&app), None, "not take-safe: the pass belonged to the old document");
    for _ in 0..60 {
        step(&mut app);
    }
    assert_eq!(crate::host::testing::resume_target(&app), None);
    assert!(app.take_plan.is_none(), "nothing records on the new session");
    assert_eq!(app.record_start, before);
}

/// D7: a MIDI Locate received in the frame a cycle recording reaches its lap limit is applied
/// first, right after the control drain and before the step, as a take-safe locate: the lap limit
/// then finds no pass to stop, and the pass resumes at the locate. (Buttons used to run in the
/// drawing pass, after the lap limit had already stopped the transport.)
#[test]
fn a_midi_locate_before_a_lap_limit_resumes_the_pass() {
    const LOOP: i64 = 38_400;
    let (mut app, _dir) = armed();
    app.run("transport.loop", json!({"start": LOOP, "end": 2 * LOOP})).unwrap();
    app.run("options.loop_playback", json!({"value": true})).unwrap();
    app.test_lap_limit = Some(2);
    app.ui.midi_transport.entry("Controller".into()).or_default().transport_buttons = true;
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| a.record_clock.is_some() && a.engine.transport.recording);
    // One lap and a little more with a step after each block, then the second lap's end goes by
    // between two steps.
    until(&mut app, 400, |a| a.record_clock.is_some_and(|c| c.reach - c.start >= LOOP + 512));
    for _ in 0..80 {
        app.player.as_ref().unwrap().step_device_free();
    }
    // Song Position Pointer to 1920 ticks: 48,000 samples at 120 bpm.
    let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: 3, host_arrival_ns: 1, seq: 1 };
    raw.bytes[..3].copy_from_slice(&[0xf2, 8, 0]);
    app.test_midi_buttons.push(transit_playback::ButtonEvent { device: "Controller".into(), generation: 1, raw });
    step(&mut app);
    assert_eq!(crate::host::testing::resume_target(&app), Some(48_000), "the Locate was applied before the lap limit");
    assert!(!app.status.contains("ended at its limit"), "the lap limit found no pass to stop: {}", app.status);
    until(&mut app, 400, |a| a.take_plan.as_ref().is_some_and(|p| p.start == 48_000) && a.engine.transport.recording);
}

/// The reset generation: copies made after a session replacement belong to the new document, so
/// the first paste does not forget them (it used to, while the replacement waited for a frame).
#[test]
fn copies_made_after_a_reset_survive_the_first_paste() {
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    app.run("session.new", json!({})).unwrap();
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("midi.new_clip", json!({"tracks": [t.0], "start": 0, "end": 96_000})).unwrap();
    let id = app.engine.session().track(t).unwrap().clips()[0].id.0;
    app.run("edit.select", json!({"clips": [id]})).unwrap();
    app.copy_selected(false).unwrap();
    assert!(!app.copied.is_empty());
    app.set_cursor(0, Some(t));
    let refused = app.paste_at_cursor().unwrap_err();
    assert!(refused.starts_with("Paste would land on the copied clip"), "{refused}");
}

/// The reset generation: what the old document's plug-in editors still report after a session
/// replacement is drained and dropped once; edits after that are the new document's.
#[test]
fn old_editor_edits_are_dropped_after_a_reset() {
    let dir = transit_test_support::TestDir::new("admission-editor-edits");
    let path = dir.join("Eq.transit").to_string_lossy().into_owned();
    let mut app = app();
    let t = TrackId(app.run("track.new", json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.add_device(t, "eq_7band").unwrap();
    let mut saved = Err(String::new());
    for _ in 0..20 {
        step(&mut app);
        saved = app.run("session.save_as", json!({"path": path}));
        if saved.is_ok() {
            break;
        }
    }
    saved.unwrap();
    let gain =
        |app: &StudioApp| app.engine.session().track(t).and_then(|tr| tr.mixer.inserts[0].as_ref()).and_then(|i| i.params.get("mid_gain").copied());
    let before = gain(&app);
    app.run("session.open", json!({"path": path})).unwrap();
    // An edit the old editor made before the replacement, reported after it.
    app.test_editor_edits.push((t, 0, "mid_gain".into(), 6.0));
    app.apply_editor_edits();
    assert_eq!(gain(&app), before, "the old document's edit is dropped");
    // The replacement session is published once the reset's Stop retired (section 7, S2d).
    until(&mut app, 20, |a| !a.restore_pending);
    // The barrier is passed: the new document's edits are taken.
    app.test_editor_edits.push((t, 0, "mid_gain".into(), 6.0));
    app.apply_editor_edits();
    assert_eq!(gain(&app), Some(6.0));
}

/// A session replacement whose publication needs the device reopened (another sample rate)
/// retires the old Player inside the reset's admission: none of the old Player's requests (the
/// reset's Stop and record-off, the Record before them) stays tracked against the new Player,
/// whose sequences start again.
#[test]
fn a_replacement_that_reopens_the_player_forgets_the_old_players_requests() {
    let dir = transit_test_support::TestDir::new("admission-reopen");
    let path = dir.join("Rate.transit").to_string_lossy().into_owned();
    let mut other = Engine::default();
    other.session_mut().sample_rate = transit_time::SampleRate::new(44_100).unwrap();
    other.execute("session.save_as", &json!({"path": path})).unwrap();
    let (mut app, _dir) = armed();
    app.reopen_with = Some(Box::new(|session, _| transit_playback::Player::prepare_device_free(session).unwrap()));
    // A Record pending (tracked) when the session is replaced.
    app.run("transport.record", json!({})).unwrap();
    assert!(crate::host::testing::record_tracked(&app));
    app.run("session.open", json!({"path": path})).unwrap();
    // The replacement session (and with it the reopen) waits for the reset's Stop (section 7, S2d).
    until(&mut app, 20, |a| a.player.as_ref().is_some_and(|p| p.device_rate == 44_100));
    assert_eq!(app.player.as_ref().unwrap().device_rate, 44_100, "the Player was replaced at the new rate");
    assert!(!app.midi_stop_pending(), "the old Player's Stop is not tracked");
    assert!(!crate::host::testing::record_tracked(&app) && !crate::host::testing::play_tracked(&app));
    // The reset's Locate to the new session's start went to the new Player; its receipt retires it.
    for _ in 0..10 {
        step(&mut app);
    }
    assert!(!crate::host::testing::locate_tracked(&app) && crate::host::testing::requests_idle(&app), "the new Player's requests retire");
    assert!(app.take_plan.is_none() && !app.is_playing(), "{}", app.status);
}

/// Section 7's order: a Stop frontier classified in the drain (step 2) acts after the refresh
/// (step 3): the park completion keeps the position the refresh read, not the one published
/// before the admission.
#[test]
fn a_receipt_classified_before_the_refresh_acts_on_the_refreshed_position() {
    let mut app = app();
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 40, |a| a.is_playing() && a.player.as_ref().unwrap().position() > 4_096);
    app.run("transport.stop", json!({})).unwrap();
    // The audio side applies the Stop and reaches its frontier with no host step between.
    for _ in 0..20 {
        app.player.as_ref().unwrap().step_device_free();
    }
    let stopped_at = app.player.as_ref().unwrap().position();
    assert!(!app.player.as_ref().unwrap().is_playing() && app.midi_stop_pending() && stopped_at > 0);
    // What was published before this admission is stale.
    app.engine.transport.position = 0;
    app.run("event.all_notes_off", json!({})).unwrap();
    assert!(!app.midi_stop_pending(), "the frontier was classified");
    assert_eq!(app.retained(), stopped_at, "the park completion read the refreshed position");
}

/// B13: a session replacement whose Stop the Player refuses still replaces the session, and the
/// command answers the refusal.
#[test]
fn a_reset_whose_stop_is_refused_answers_the_refusal() {
    let mut app = app();
    app.run("track.new", json!({"kind": "midi", "name": "Old"})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, 20, StudioApp::is_playing);
    app.player.as_ref().unwrap().fault_runtime();
    let refused = app.run("session.new", json!({})).unwrap_err();
    assert!(!refused.is_empty());
    assert!(app.engine.session().track_by_name("Old").is_none(), "the session is replaced all the same");
}

/// B13: Play and Record refused because the audio side has not taken the session yet (a reset
/// whose Stop could not be submitted) answer the refusal; Record's cleanup does not make it a
/// success.
#[test]
fn starts_refused_while_the_session_updates_answer_the_refusal() {
    let (mut app, _dir) = armed();
    app.admission.reset_preparation_pending = true;
    assert_eq!(app.run("transport.play", json!({})).unwrap_err(), crate::host::plugin_state::STILL_UPDATING);
    assert!(!app.play_pending());
    assert_eq!(app.run("transport.record", json!({})).unwrap_err(), crate::host::plugin_state::STILL_UPDATING);
    assert!(app.take_plan.is_none());
}

/// B13: Record while a take-safe locate waits to resume goes through the admission: the resume
/// is disabled, the Record is consumed, and the command answers with its disposition.
#[test]
fn record_during_a_take_safe_locate_is_admitted_and_answers() {
    let (mut app, _dir) = armed();
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| a.engine.transport.recording && a.is_playing());
    app.run("transport.locate", json!({"at": 96_000})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    assert_eq!(crate::host::testing::deferred(&app).len(), 1);
    let reply = app.run("transport.record", json!({})).unwrap();
    // From S2d the consumed Record submits the Stop its cell requires (tables A C7 in StopPending
    // Resume, D-1), and that is the command's result (section 7).
    assert_eq!(reply["transport"], "submitted");
    assert_eq!(crate::host::testing::resume_target(&app), None, "the resume is disabled");
    assert!(crate::host::testing::deferred(&app).is_empty(), "its deferred commands are discarded");
    for _ in 0..40 {
        step(&mut app);
    }
    assert!(app.take_plan.is_none() && !app.is_playing(), "nothing restarts: {}", app.status);
}

/// D3, reachable: a session opened while a take-safe locate waits to resume, after its Stop and
/// record-off retired, used to attempt the resume on the new document in the next frame's step
/// (the new document has no armed track, so the attempt said "No track is record-enabled" on the
/// status line and set the Record hint). Now the replacement disables the resume first.
#[test]
fn a_reset_during_a_take_safe_locate_never_attempts_the_resume_on_the_new_document() {
    let (mut app, _dir, path) = recording_with_a_saved_session();
    app.run("transport.locate", json!({"at": 96_000})).unwrap();
    app.handle_transport(0.0);
    assert_eq!(crate::host::testing::resume_target(&app), Some(96_000));
    for _ in 0..40 {
        if crate::host::testing::resume_due(&app) {
            break;
        }
        app.player.as_ref().unwrap().step_device_free();
        app.poll_player();
    }
    assert!(crate::host::testing::resume_due(&app), "{}", app.status);
    app.record_hint = None;
    app.run("session.open", json!({"path": path})).unwrap();
    // The frame's transport step.
    app.handle_transport(0.0);
    for _ in 0..10 {
        step(&mut app);
    }
    assert_eq!(crate::host::testing::resume_target(&app), None);
    assert!(app.record_hint.is_none(), "no Record was attempted on the new document: {}", app.status);
    assert!(!app.status.contains("record-enabled"), "{}", app.status);
}

/// The supported fallback: requests queued outside an entry (engine code that queues without a
/// command, a test that pushes them) are admitted by the next step, in the old loop's place.
#[test]
fn requests_queued_outside_an_entry_are_admitted_by_the_step() {
    let mut app = app();
    app.engine.transport_requests.push(transit_engine::TransportRequest::Play);
    assert!(!app.play_pending(), "nothing is admitted without an entry");
    step(&mut app);
    assert!(app.engine.transport_requests.is_empty());
    assert!(app.play_pending() || app.is_playing());
    // A session replacement executed on the engine directly is a reset the next step admits.
    let generation = app.admission.reset_generation;
    app.engine.execute("session.new", &json!({})).unwrap();
    step(&mut app);
    assert_eq!(app.admission.reset_generation, generation + 1);
}

/// B13: a Stop that is submitted, followed by a record-off the faulted runtime refuses, answers
/// the refusal; the Stop's effects stay (the take is finalized).
#[test]
fn a_stop_whose_record_off_is_refused_answers_the_refusal() {
    let (mut app, _dir) = armed();
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| a.engine.transport.recording && a.is_playing());
    app.test_fault_before_record_off = true;
    let refused = app.run("transport.stop", json!({})).unwrap_err();
    assert!(!refused.is_empty());
    assert!(app.take_plan.is_none(), "the pass is finalized all the same");
    assert!(!app.test_fault_before_record_off, "the record-off was reached after the Stop");
}

/// B13: a refused input and output table while a real-time render starts is the command's
/// refusal; the render that then starts (a later request that succeeds) neither hides nor
/// replaces it, and stays started.
#[test]
fn a_refused_io_table_during_a_render_start_answers_the_refusal() {
    let dir = transit_test_support::TestDir::new("admission-render-io");
    std::fs::create_dir_all(&dir).unwrap();
    // A Player on a fake JACK-like backend: not the silent runtime, so the table goes to it.
    use transit_audio_backend as ab;
    let client = ab::fake::FakeBackend::new(ab::Format::new(48_000, 2, ab::SampleFormat::F32)).named("JACK", "Headset").with_capture(2, true);
    let cfg = transit_playback::AudioConfig { system: Some("JACK".into()), output: Some("Headset".into()), ..Default::default() };
    let engine = Engine::default();
    let player = transit_playback::Player::open_fake_native_jack(engine.session_arc(), &cfg, &client).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    assert!(!app.player.as_ref().unwrap().silent);
    app.engine.set_io_map(transit_model::IoMap::for_device("ASIO", "Focusrite USB ASIO", 2, 2));
    let t = TrackId(app.run("track.new", json!({"kind": "instrument", "name": "Model D"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("instrument.external", json!({"track": t.0, "port": {"backend": "winmm", "name": "MODEL D"}, "return": "In 1", "manual_ms": 20.0}))
        .unwrap();
    app.run("midi.new_clip", json!({"tracks": [t.0], "start": 0, "end": 192_000})).unwrap();
    app.finish.realtime.fake = Some(crate::finish::FakeRender::default());
    // The table changed since it was last passed on, and the runtime refuses it (with `Busy`, the
    // seam's refusal). Since S2e the test fake submits the render's Play on the Player, so the
    // refusal is the table's own (a faulted runtime, used before, refuses the Play too).
    app.engine.set_io_map(transit_model::IoMap::for_device("ASIO", "Focusrite USB ASIO", 2, 4));
    app.player.as_ref().unwrap().refuse_for_test(transit_playback::player::TestRefusal::SetIo, true);
    let path = dir.join("mix.wav").to_string_lossy().into_owned();
    let refused = app.run("file.bounce_mix", json!({"path": path, "mode": "realtime"})).unwrap_err();
    assert!(refused.starts_with("The audio engine did not take the input and output table"), "{refused}");
    assert!(app.finish.realtime.running.is_some(), "the render that started stays started");
    assert_eq!(app.finish.realtime.fake.as_ref().unwrap().started.len(), 1);
}

/// Record refuses a frozen armed track by name (#25), here one frozen after it was armed beside
/// another armed track: nothing records, and no track is left out of the pass in silence.
#[test]
fn record_refuses_a_frozen_armed_track_by_name_and_records_nothing() {
    let (mut app, _dir) = armed();
    let t = TrackId(app.run("track.new", json!({"kind": "midi", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    let frozen = transit_model::Frozen { source: transit_model::SourceId(999), start: 0, length: 10, hash: 0, revision: 0, latency: 0 };
    app.engine.session_mut().track_mut(t).unwrap().freeze = Some(frozen);
    let refused = app.run("transport.record", json!({})).unwrap_err();
    assert_eq!(refused, "Cannot record: track `Keys` cannot record: it is frozen (unfreeze it first)");
    assert_eq!(app.status, refused, "the status line says it");
    assert!(app.take_plan.is_none() && crate::host::testing::nothing_records(&app));
}
