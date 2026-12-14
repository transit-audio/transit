//! The run boundary across a take that may be shifted (ADR 0073 Part 4 as amended for v0.8.0):
//! writing stops at the press; at the first write step after it every run on the track ends where it
//! last wrote, with no closing point and no later write spanning the refused interval; held
//! controls and latches are released; after a punch-out while playing, writing resumes with new
//! runs. Through the host on the device-free Player, with a held pointer where a drag is held.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::Services;
use crate::fine::Target;
use crate::host::lifecycle::TransportPhase;
use transit_engine::shifted_writing::{ShiftOutlook, ShiftedTake};

const SHIFTED: ShiftedTake = ShiftedTake { outlook: ShiftOutlook::Possible, press_lead: 0 };

/// One audio block, then the host step, with a pointer button down when `held`.
fn step_held(app: &mut StudioApp, held: bool) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host_pointer(held, 0.0, 0.0, std::time::Duration::ZERO);
}

fn step(app: &mut StudioApp) {
    step_held(app, false);
}

fn until(app: &mut StudioApp, limit: usize, done: impl Fn(&StudioApp) -> bool) {
    for _ in 0..limit {
        if done(app) {
            break;
        }
        step(app);
    }
    assert!(done(app), "not reached in {limit} steps: {:?} {}", app.lifecycle.phase, app.status);
}

/// A record-enabled MIDI track in `mode` with a compressor in slot 0, whose take may be shifted;
/// no count-in.
fn app_with(mode: AutomationMode) -> (StudioApp, TrackId) {
    let engine = transit_engine::Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    app.ui.count_in = false;
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.insert", json!({"track": t.0, "slot": 0, "plugin": "compressor"})).unwrap();
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    app.set_automation_mode(t, mode).unwrap();
    app.set_shifted_take(t, SHIFTED);
    for _ in 0..3 {
        step(&mut app);
    }
    (app, t)
}

fn play(app: &mut StudioApp) {
    app.run("transport.play", json!({})).unwrap();
    until(app, 200, |a| a.lifecycle.phase == TransportPhase::Playing);
}

fn press_record(app: &mut StudioApp) {
    app.run("transport.record", json!({})).unwrap();
    until(app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
}

/// Record again while recording and playing: the take is placed while playback continues.
fn punch_out(app: &mut StudioApp) {
    app.run("transport.record", json!({})).unwrap();
    until(app, 400, |a| a.lifecycle.phase == TransportPhase::Playing && !a.record_engaged());
}

/// The points of `param` on `t`, bit for bit.
fn points(app: &StudioApp, t: TrackId, param: &str) -> Vec<(i64, u32)> {
    let p = AutoParam::parse(param).unwrap();
    app.engine.session().track(t).unwrap().lane(&p).map_or(Vec::new(), |l| l.points.iter().map(|x| (x.at, x.value.to_bits())).collect())
}

fn within(v: &[(i64, u32)], a: i64, b: i64) -> Vec<(i64, u32)> {
    v.iter().copied().filter(|(at, _)| *at > a && *at < b).collect()
}

fn lanes(app: &StudioApp, t: TrackId) -> String {
    format!("{:?}", app.engine.session().track(t).unwrap().automation)
}

/// Existing Pan automation on `t` across the first ten seconds: a point every 50 ms, alternating.
fn pan_curve(app: &mut StudioApp, t: TrackId) {
    for i in 0..200i64 {
        let track = app.engine.session().track(t).unwrap().clone();
        let v = if i % 2 == 0 { 0.4 } else { -0.4 };
        for (cmd, p) in Lane::Pan.set_cmds(&track, i * 2_400, v, None) {
            app.run(cmd, p).unwrap();
        }
    }
    step(app);
}

/// The pan control of `t` grabbed and moved for `n` held steps, then let go.
fn pan_ride(app: &mut StudioApp, t: TrackId, n: usize, base: f32) {
    assert!(crate::mixer::begin_drag(app, Target::Pan(t), 100.0), "the pan grab is admitted: {}", app.status);
    for i in 0..n {
        app.set_value_merged(Target::Pan(t), base + 0.02 * i as f32, None).unwrap();
        step_held(app, true);
    }
    app.mixer.gesture = None;
    step(app);
}

/// The judge's finding on the amendment (2026-12-14): a previously written, released Pan lane on a
/// Write-mode track keeps its run across the take unless every run on the track ends; re-grabbing
/// Pan after a punch-out while playing must not clear the automation of the refused interval. Every
/// existing Pan point between the pre-press ride and the re-grab is still there, bit for bit, and
/// the new run starts at the re-grab.
#[test]
fn a_regrab_after_a_punch_out_starts_a_new_run_and_keeps_the_points_of_the_refused_interval() {
    let (mut app, t) = app_with(AutomationMode::Write);
    pan_curve(&mut app, t);
    play(&mut app);
    pan_ride(&mut app, t, 8, 0.1);
    for _ in 0..4 {
        step(&mut app);
    }
    let ride_end = app.auto.last.get(&(t, "pan".to_string())).copied().expect("the released Pan run's last point");
    let before = points(&app, t, "pan");
    let press = app.engine.transport.position;
    press_record(&mut app);
    for _ in 0..40 {
        step(&mut app);
    }
    let out = app.engine.transport.position;
    punch_out(&mut app);
    assert!(app.is_playing(), "the punch-out keeps playing");
    let refused: Vec<_> = within(&before, press, out);
    assert!(refused.len() >= 4, "existing Pan points inside the refused interval: {refused:?}");
    let regrab = app.engine.transport.position;
    pan_ride(&mut app, t, 8, -0.2);
    let after = points(&app, t, "pan");
    assert_eq!(within(&after, ride_end, regrab), within(&before, ride_end, regrab), "the existing Pan points between the ride and the re-grab");
    let first_new = after.iter().find(|p| !before.contains(p)).map(|p| p.0);
    assert!(first_new.is_some_and(|at| at >= regrab), "the new run starts at the re-grab ({regrab}), not at {ride_end}: {first_new:?}");
}

/// The judge's second observation: a header volume drag already held at the press. Nothing is
/// written after the press; the drag is released at the first write step after it. Until then the
/// interface's drag still stores the dragged volume (a value, as a drag in Read stores it), and on a
/// Touch track the mix holds Volume at that stored value, so it is heard for at most that one write
/// step; then the hold ends and the lane plays again.
#[test]
fn a_header_volume_drag_held_across_the_press_writes_nothing_after_it() {
    let (mut app, t) = app_with(AutomationMode::Touch);
    play(&mut app);
    assert!(crate::arrange::begin_header_volume(&mut app, t, 0.0));
    // The interface's drag step, as `arrange::tracks` runs it while the header gesture is held.
    let drag = |app: &mut StudioApp, db: f32| -> bool {
        let held = matches!(&app.arrange.gesture, Some(crate::arrange::Gesture::Volume { track, .. }) if *track == t);
        if held {
            let _ = app.execute_ui_merged("mix.volume", &json!({"tracks": [t.0], "db": db}), &crate::mixer::fader_key(t));
            crate::automation::note_pass_edit(app);
        }
        held
    };
    for i in 0..8 {
        drag(&mut app, -3.0 - i as f32);
        step_held(&mut app, true);
    }
    assert!(!points(&app, t, "volume").is_empty(), "the drag wrote before the press");
    assert_eq!(app.engine.session().track(t).unwrap().mixer.touched, [AutoParam::Volume], "held before the press");
    app.run("transport.record", json!({})).unwrap();
    let at_press = lanes(&app, t);
    let mut stores = 0;
    let mut steps = 0;
    while drag(&mut app, -20.0 - stores as f32) {
        stores += 1;
        step_held(&mut app, true);
        steps += 1;
        assert!(steps <= 3, "the drag is released at the first write step after the press");
    }
    assert!(stores >= 1, "a drag frame stored a value before the cleanup");
    for _ in 0..12 {
        drag(&mut app, -40.0);
        step_held(&mut app, true);
    }
    assert_eq!(lanes(&app, t), at_press, "nothing is written after the press");
    assert!(app.engine.session().track(t).unwrap().mixer.touched.is_empty(), "the hold ends: the lane plays again");
    assert!(app.record_engaged());
}

/// Review task line 1: the forced end releases. For a control held at the press on a Touch track
/// (a mixer fader drag, a header volume drag, a plug-in touch) and a continuing latch on a Latch
/// track: after the first write step past the press the mixer gesture, the header gesture, the
/// track's touches, its latches and its runs are gone, and the mix holds nothing for it. The latch
/// does not resume after a punch-out while playing.
#[test]
fn the_forced_end_releases_every_held_control_and_latch() {
    use AutomationMode as M;
    for row in ["mixer fader drag", "header volume drag", "plug-in touch", "latch"] {
        let mode = if row == "latch" { M::Latch } else { M::Touch };
        let (mut app, t) = app_with(mode);
        play(&mut app);
        match row {
            "mixer fader drag" | "latch" => assert!(crate::mixer::begin_drag(&mut app, Target::Fader(t), 100.0)),
            "header volume drag" => assert!(crate::arrange::begin_header_volume(&mut app, t, 0.0)),
            _ => {}
        }
        for i in 0..8 {
            let db = -3.0 - i as f32;
            match row {
                "plug-in touch" => {
                    app.touch_param(t, 0, "threshold", false);
                    app.execute_ui_merged("mix.insert_param", &json!({"track": t.0, "slot": 0, "param": "threshold", "value": db}), "ride").unwrap();
                }
                _ => app.execute_ui_merged("mix.volume", &json!({"tracks": [t.0], "db": db}), &crate::mixer::fader_key(t)).map(|_| ()).unwrap(),
            }
            step_held(&mut app, true);
        }
        if row == "latch" {
            app.mixer.gesture = None;
            for _ in 0..4 {
                step(&mut app);
            }
            assert!(!app.auto.latched.is_empty(), "{row}: latched before the press");
        } else {
            assert!(!app.engine.session().track(t).unwrap().mixer.touched.is_empty(), "{row}: held before the press");
        }
        app.run("transport.record", json!({})).unwrap();
        let at_press = lanes(&app, t);
        for _ in 0..4 {
            step_held(&mut app, row != "latch");
        }
        assert!(app.mixer.gesture.is_none(), "{row}: the mixer gesture is released");
        assert!(app.arrange.gesture.is_none(), "{row}: the header gesture is released");
        assert!(!app.auto.touches.iter().any(|x| x.track == t), "{row}: the touches are released");
        assert!(!app.auto.latched.iter().any(|k| k.0 == t), "{row}: the latch is let go");
        assert!(!app.auto.last.keys().any(|k| k.0 == t), "{row}: no run is open");
        assert!(app.engine.session().track(t).unwrap().mixer.touched.is_empty(), "{row}: the mix holds nothing");
        until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
        punch_out(&mut app);
        for _ in 0..12 {
            step(&mut app);
        }
        assert_eq!(lanes(&app, t), at_press, "{row}: nothing is written after the press, and nothing resumes after the punch-out");
        assert_eq!(app.engine.session().track(t).unwrap().mixer.automation_mode, mode, "{row}: the mode is kept");
    }
}

/// Review task line 2: a punch-out while playing on a Write track. Nothing is written inside the
/// take, record ending included; once the take is placed Write writes again in the same play pass, its first point at the
/// first write step after placement.
#[test]
fn write_resumes_after_a_punch_out_while_playing_and_nothing_is_written_inside_the_take() {
    let (mut app, t) = app_with(AutomationMode::Write);
    play(&mut app);
    for i in 0..12 {
        app.set_value_merged(Target::Fader(t), -6.0 - i as f32, None).unwrap();
        step(&mut app);
    }
    let before = points(&app, t, "volume");
    assert!(!before.is_empty(), "Write wrote before the press");
    let press = app.engine.transport.position;
    press_record(&mut app);
    for i in 0..30 {
        app.set_value_merged(Target::Fader(t), -20.0 - (i % 10) as f32, None).unwrap();
        step(&mut app);
    }
    app.run("transport.record", json!({})).unwrap();
    let mut resumed = None;
    let mut ending = false;
    for i in 0..400 {
        ending |= matches!(app.lifecycle.phase, TransportPhase::RecordEnding { .. });
        if resumed.is_none() && app.lifecycle.phase == TransportPhase::Playing && !app.record_engaged() {
            resumed = Some(app.engine.transport.position);
        }
        if resumed.is_some_and(|r| app.engine.transport.position > r + 4 * 2_400) {
            break;
        }
        app.set_value_merged(Target::Fader(t), -30.0 - (i % 10) as f32, None).unwrap();
        step(&mut app);
    }
    let resumed = resumed.expect("the take is placed while playing");
    assert!(ending, "the punch-out went through record ending (the take being placed)");
    assert!(app.is_playing());
    let after = points(&app, t, "volume");
    assert_eq!(within(&after, press, resumed), within(&before, press, resumed), "nothing is written inside the take");
    let first = after.iter().map(|p| p.0).find(|at| *at >= resumed);
    let step_s = app.engine.session().sample_rate.samples(WRITE_STEP_S);
    assert!(
        first.is_some_and(|at| at < resumed + step_s + 512),
        "Write writes again from the first write step after placement ({resumed}): {first:?}"
    );
}

/// With the seam at a known zero shift (production before activation) the run boundary changes
/// nothing: a Write track's released Pan run is kept across the press as today, and Write goes on
/// writing during the take.
#[test]
fn at_a_known_zero_shift_no_run_ends_at_the_press() {
    let (mut app, t) = app_with(AutomationMode::Write);
    app.set_shifted_take(t, ShiftedTake::default());
    play(&mut app);
    pan_ride(&mut app, t, 8, 0.1);
    let pan = (t, "pan".to_string());
    let kept = app.auto.last.get(&pan).copied();
    assert!(kept.is_some(), "the released Pan run");
    let before = points(&app, t, "volume").len();
    press_record(&mut app);
    for i in 0..12 {
        app.set_value_merged(Target::Fader(t), -6.0 - i as f32, None).unwrap();
        step(&mut app);
    }
    assert_eq!(app.auto.last.get(&pan).copied(), kept, "the Pan run is kept as today");
    assert!(points(&app, t, "volume").len() > before, "Write writes during the take");
    assert!(app.auto.shift_notices.is_empty(), "nothing is said");
}
