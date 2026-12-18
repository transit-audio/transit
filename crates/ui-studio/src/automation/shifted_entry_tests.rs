//! Every operation that begins writing automation, refused during a recording beside a take that
//! may be shifted, before it changes anything (ADR 0073 Part 4 as amended for v0.8.0). The entry
//! points, read from the code (each the function the interface calls; all reach the write pass
//! through `gesture_lane`, `auto.touches` or a Write-mode track):
//!
//! - the mixer's drag start (`mixer::controls::begin_drag`: fader, pan, send level and send pan);
//! - a drag step of a held mixer control (`set_value_merged`; a value that is no touch, a wheel
//!   notch, a typed value, a reset or a MIDI Learn mixer move, is made and writes nothing, below);
//! - the track header's volume drag start (`arrange::tracks::begin_header_volume`);
//! - a built-in plug-in panel's control (`set_builtin_param`);
//! - the device editors' controls (`instrument_editor::set_together` and `set_many`);
//! - a preset recall (`apply_preset`);
//! - (a hosted plug-in editor's edits, `apply_edits`, are taken without writing: ruling 2, below);
//! - a MIDI Learn mapping of a plug-in parameter (`mapped_param_move`);
//! - (a change to Write by any route is made and writes nothing: the write pass refuses it, below).
//!
//! Not entry points on this path: a rack macro move and a mute click are not touches, so the pass
//! does not write them; drawing points is editing, not writing.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::Services;
use crate::fine::Target;
use crate::host::lifecycle::TransportPhase;
use transit_engine::shifted_writing::{ShiftOutlook, ShiftedTake};

const SHIFTED: ShiftedTake = ShiftedTake { outlook: ShiftOutlook::Possible, press_lead: 0 };

fn step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
}

fn recording(app: &StudioApp) -> bool {
    matches!(app.lifecycle.phase, TransportPhase::Recording { .. })
}

/// A recording on the device-free Player: a record-enabled MIDI track `t` in `mode` with a
/// compressor in slot 0, whose take the seam's double says is `take`, and an unrecorded MIDI track
/// in the same mode.
fn recording_app(mode: AutomationMode, take: ShiftedTake) -> (StudioApp, TrackId, TrackId) {
    let engine = transit_engine::Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    app.ui.count_in = false;
    let new = |app: &mut StudioApp| TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    let t = new(&mut app);
    let other = new(&mut app);
    for x in [t, other] {
        app.run("mix.insert", json!({"track": x.0, "slot": 0, "plugin": "compressor"})).unwrap();
        app.set_automation_mode(x, mode).unwrap();
    }
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    app.set_shifted_take(t, take);
    app.set_shifted_take(other, SHIFTED);
    for _ in 0..3 {
        step(&mut app);
    }
    app.run("transport.record", json!({})).unwrap();
    for _ in 0..400 {
        if recording(&app) {
            break;
        }
        step(&mut app);
    }
    assert!(recording(&app), "recording: {}", app.status);
    app.status.clear();
    (app, t, other)
}

type Entry = fn(&mut StudioApp, TrackId);

fn dev_of(app: &StudioApp, t: TrackId) -> (transit_model::Insert, &'static transit_dsp::PluginInfo) {
    let ins = app.engine.session().track(t).unwrap().mixer.inserts[0].clone().unwrap();
    (ins, transit_dsp::plugin_info("compressor").unwrap())
}

/// Each entry point, as the interface calls it, and the lane it would write.
fn entries() -> Vec<(&'static str, Entry, Lane)> {
    let threshold = || Lane::Plugin { slot: 0, param: "threshold".into() };
    vec![
        ("mixer fader drag start", |a, t| assert!(!crate::mixer::begin_drag(a, Target::Fader(t), 100.0)), Lane::Volume),
        ("mixer pan drag start", |a, t| assert!(!crate::mixer::begin_drag(a, Target::Pan(t), 100.0)), Lane::Pan),
        (
            "mixer fader drag step of a held control",
            |a, t| {
                a.mixer.gesture = Some(crate::mixer::MixGesture { target: Target::Fader(t), raw: 0.5, height: 100.0 });
                assert!(a.set_value_merged(Target::Fader(t), -20.0, None).is_err());
                a.mixer.gesture = None;
            },
            Lane::Volume,
        ),
        ("track header volume drag start", |a, t| assert!(!crate::arrange::begin_header_volume(a, t, 0.0)), Lane::Volume),
        ("built-in panel control", |a, t| a.set_builtin_param((t, 0), "threshold", -30.0), threshold()),
        (
            "device editor control",
            |a, t| {
                let (ins, info) = dev_of(a, t);
                crate::instrument_editor::set_together(
                    a,
                    crate::instrument_editor::Dev { key: (t, 0), ins: &ins, info },
                    &[("threshold", -30.0)],
                    "k",
                );
            },
            threshold(),
        ),
        (
            "device editor route",
            |a, t| {
                let (ins, info) = dev_of(a, t);
                crate::instrument_editor::set_many(a, crate::instrument_editor::Dev { key: (t, 0), ins: &ins, info }, &[("threshold", -30.0)]);
            },
            threshold(),
        ),
        (
            "preset recall",
            |a, t| {
                let info = transit_dsp::plugin_info("compressor").unwrap();
                let preset = crate::presets::Preset {
                    plugin: "compressor".into(),
                    version: 1,
                    params: [("threshold".to_string(), -30.0)].into_iter().collect(),
                };
                a.apply_preset((t, 0), info, "Test", &preset);
            },
            threshold(),
        ),
        ("MIDI Learn plug-in mapping", |a, t| a.mapped_param_move(t, 0, "threshold", 0.2, "k"), threshold()),
    ]
}

/// Every entry point is refused on a recorded Touch track whose take may be shifted, before any
/// value, gesture, mode, touch, undo step or document change; the notice names the lane and the
/// track; the recording keeps running and nothing is written after.
#[test]
fn every_entry_point_that_begins_writing_is_refused_before_it_changes_anything() {
    for (what, entry, lane) in entries() {
        let (mut app, t, _) = recording_app(AutomationMode::Touch, SHIFTED);
        let doc = app.engine.session_arc();
        let undo = app.engine.undo_history().len();
        entry(&mut app, t);
        let _ = lane;
        let name = app.engine.session().track(t).unwrap().name.clone();
        // The one musician-facing text (ruling 3 of 2026-12-14), said once for the event.
        let want = transit_engine::shifted_writing::writing_unavailable(&[name]);
        assert_eq!(app.status.to_string(), want, "{what}");
        assert_eq!(app.auto.shift_notices, [want], "{what}: said once");
        assert!(std::sync::Arc::ptr_eq(&doc, &app.engine.session_arc()), "{what}: the document is untouched");
        assert_eq!(app.engine.undo_history().len(), undo, "{what}: no undo step");
        assert!(app.auto.touches.is_empty(), "{what}: no touch");
        assert!(app.mixer.gesture.is_none() && app.arrange.gesture.is_none() && !app.builtin_editor.gesture, "{what}: no gesture");
        for _ in 0..6 {
            step(&mut app);
        }
        assert!(recording(&app), "{what}: the recording keeps running");
        let track = app.engine.session().track(t).unwrap();
        assert_eq!(track.mixer.automation_mode, AutomationMode::Touch, "{what}: the mode is kept");
        assert!(track.automation.iter().all(|l| l.points.is_empty()), "{what}: nothing is written");
    }
}

/// The maintainer's ruling 2 (2026-12-14): an edit from a hosted plug-in's own editor on a writing
/// track (Touch, Latch, Write) during such a recording is taken into the session as Read mode takes
/// it (the stored value follows the plug-in, so a save stores matching state), with no touch, no
/// lane point and no run; the musician is told; a keep-alive or echo of the value it already has
/// says nothing.
#[test]
fn a_hosted_editor_edit_is_taken_into_the_session_without_writing_automation() {
    for mode in [AutomationMode::Touch, AutomationMode::Latch, AutomationMode::Write] {
        let (mut app, t, _) = recording_app(mode, SHIFTED);
        let said = app.auto.shift_notices.len();
        let threshold = |a: &StudioApp| a.engine.session().track(t).unwrap().mixer.inserts[0].as_ref().unwrap().params.get("threshold").copied();
        app.apply_edits(vec![(t, 0, "threshold".into(), -30.0)]);
        assert_eq!(threshold(&app), Some(-30.0), "{mode:?}: the session follows the plug-in");
        assert!(app.auto.touches.is_empty(), "{mode:?}: no touch");
        let name = app.engine.session().track(t).unwrap().name.clone();
        let want = transit_engine::shifted_writing::writing_unavailable(&[name]);
        assert_eq!(app.status.to_string(), want, "{mode:?}: told");
        for _ in 0..6 {
            step(&mut app);
        }
        assert!(recording(&app), "{mode:?}: the recording keeps running");
        let track = app.engine.session().track(t).unwrap();
        assert!(track.automation.iter().all(|l| l.points.is_empty()), "{mode:?}: nothing is written");
        assert!(track.mixer.touched.is_empty(), "{mode:?}: the mix is told of no hold (the lane reads as in Read)");
        assert_eq!(track.mixer.automation_mode, mode, "{mode:?}: the mode is kept");
        assert_eq!(threshold(&app), Some(-30.0));
        assert_eq!(
            app.auto.shift_notices.len(),
            said + usize::from(mode != AutomationMode::Write),
            "{mode:?}: said once (Write was told at the start)"
        );
        // The plug-in re-reports the value it has: nothing is said.
        app.status.clear();
        app.apply_edits(vec![(t, 0, "threshold".into(), -30.0)]);
        assert!(app.status.message().is_none(), "{mode:?}: an echo says nothing: {}", app.status);
    }
}

/// The refusal follows the takes the pass records, taken when it was prepared, not the live R
/// buttons: a track disarmed during the take is still recording its take and still refused; a track
/// armed during the take records nothing in this pass and is not refused.
#[test]
fn the_refusal_follows_the_takes_the_pass_records_not_the_live_r_buttons() {
    let (mut app, t, other) = recording_app(AutomationMode::Touch, SHIFTED);
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": false})).unwrap();
    app.run("mix.record_arm", json!({"tracks": [other.0], "value": true})).unwrap();
    step(&mut app);
    assert!(recording(&app), "{}", app.status);
    assert!(!crate::mixer::begin_drag(&mut app, Target::Fader(t), 100.0), "disarmed during the take: still refused");
    app.mixer.gesture = None;
    assert!(crate::mixer::begin_drag(&mut app, Target::Fader(other), 100.0), "armed during the take: not in this pass");
}

/// Review task line 5: a mixer value that is no touch (a wheel notch, a typed value, a reset, a MIDI
/// Learn Volume, Pan or Send move) is not written by the pass in Touch or Latch, so it is not
/// refused: the control moves as it does today, nothing is written and nothing is said.
#[test]
fn a_mixer_value_that_is_no_touch_moves_the_control_and_writes_nothing() {
    for mode in [AutomationMode::Touch, AutomationMode::Latch] {
        let (mut app, t, _) = recording_app(mode, SHIFTED);
        app.set_value_merged(Target::Fader(t), -20.0, None).unwrap();
        app.set_value(Target::Pan(t), 0.5).unwrap();
        app.reset_control(Target::Fader(t));
        app.set_value_merged(Target::Fader(t), -24.0, Some("wheel")).unwrap();
        assert_eq!(app.engine.session().track(t).unwrap().mixer.volume_db, -24.0, "{mode:?}");
        for _ in 0..6 {
            step(&mut app);
        }
        assert!(recording(&app));
        let track = app.engine.session().track(t).unwrap();
        assert!(track.automation.iter().all(|l| l.points.is_empty()), "{mode:?}: nothing is written");
        assert!(app.auto.touches.is_empty() && app.mixer.gesture.is_none(), "{mode:?}: no touch");
        assert!(app.auto.shift_notices.is_empty(), "{mode:?}: nothing is said: {:?}", app.auto.shift_notices);
    }
}

/// Review task line 1, decided by ruling 1 of 2026-12-14: a change to Write during such a recording
/// is the musician's own and writes nothing by itself, so it is made, by every route (the mode
/// menu; the command with numeric tracks, track names, a single track, or the selection); nothing
/// is written on the track (the write pass refuses it) and the musician is told once.
#[test]
fn a_change_to_write_by_any_route_is_made_writes_nothing_and_is_told_once() {
    for form in ["menu", "tracks by id", "tracks by name", "track", "selection"] {
        let (mut app, t, _) = recording_app(AutomationMode::Touch, SHIFTED);
        let name = app.engine.session().track(t).unwrap().name.clone();
        let r = match form {
            "menu" => app.set_automation_mode(t, AutomationMode::Write),
            "tracks by id" => app.run("mix.automation_mode", json!({"tracks": [t.0], "mode": "write"})),
            "tracks by name" => app.run("mix.automation_mode", json!({"tracks": [name.clone()], "mode": "write"})),
            "track" => app.run("mix.automation_mode", json!({"track": t.0, "mode": "write"})),
            _ => {
                app.run("edit.select", json!({"tracks": [t.0], "exact": true})).unwrap();
                app.run("mix.automation_mode", json!({"mode": "write"}))
            }
        };
        assert!(r.is_ok(), "{form}: {r:?}");
        assert_eq!(app.engine.session().track(t).unwrap().mixer.automation_mode, AutomationMode::Write, "{form}: the mode is made");
        for _ in 0..12 {
            app.set_value_merged(Target::Pan(t), 0.25, None).unwrap();
            step(&mut app);
        }
        assert!(recording(&app), "{form}: the recording keeps running");
        let track = app.engine.session().track(t).unwrap();
        assert!(track.automation.iter().all(|l| l.points.is_empty()), "{form}: nothing is written");
        let want = transit_engine::shifted_writing::writing_unavailable(&[name]);
        assert_eq!(app.auto.shift_notices, [want], "{form}: told once");
    }
}

/// What stays available during the same recording: an idle mode change, a Read-mode track, an
/// unrecorded track, and a recorded track whose shift is known to be zero.
#[test]
fn idle_modes_unaffected_tracks_and_known_zero_shifts_stay_available() {
    // An idle mode: Latch and Touch Latch are admitted on the refused track.
    let (mut app, t, _) = recording_app(AutomationMode::Touch, SHIFTED);
    for mode in [AutomationMode::Latch, AutomationMode::TouchLatch, AutomationMode::Read] {
        app.set_automation_mode(t, mode).unwrap();
        assert_eq!(app.engine.session().track(t).unwrap().mixer.automation_mode, mode);
    }
    // A Read-mode control moves (nothing is written in Read).
    app.set_value_merged(Target::Fader(t), -20.0, None).unwrap();
    assert_eq!(app.engine.session().track(t).unwrap().mixer.volume_db, -20.0);
    // The unrecorded track writes.
    let (mut app, _, other) = recording_app(AutomationMode::Touch, SHIFTED);
    assert!(crate::mixer::begin_drag(&mut app, Target::Fader(other), 100.0));
    app.set_value_merged(Target::Fader(other), -20.0, None).unwrap();
    assert!(app.set_automation_mode(other, AutomationMode::Write).is_ok());
    // A known zero shift writes.
    let (mut app, t, _) = recording_app(AutomationMode::Touch, ShiftedTake::default());
    assert!(crate::mixer::begin_drag(&mut app, Target::Fader(t), 100.0));
    app.set_value_merged(Target::Fader(t), -20.0, None).unwrap();
    app.set_builtin_param((t, 0), "threshold", -30.0);
    assert!(app.set_automation_mode(t, AutomationMode::Write).is_ok());
    assert!(!app.status.to_string().contains("unavailable"), "{}", app.status);
}
