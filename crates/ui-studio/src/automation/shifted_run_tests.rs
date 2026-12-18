//! The run boundary across a take that may be shifted (ADR 0073 Part 4 as amended for v0.8.0):
//! writing stops when refusal begins; every run on the track ends where it last wrote, with no
//! closing point and no later write spanning the refused interval, even when the refusal ends
//! before the next write step; held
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
/// written after the press; the drag is released when refusal begins, at the press, so no drag frame
/// stores a value after it; the hold ends and the lane plays again.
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
    let volume = app.engine.session().track(t).unwrap().mixer.volume_db;
    // Released when refusal begins (the press): no drag frame after it stores a value.
    assert!(!drag(&mut app, -20.0), "the drag is released at the press");
    step_held(&mut app, true);
    assert_eq!(app.engine.session().track(t).unwrap().mixer.volume_db.to_bits(), volume.to_bits(), "no drag frame stored a value after the press");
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
/// track: four device-free host steps past the press the mixer gesture, the header gesture, the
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

/// How a row's lane is being written when the refused interval begins.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Hand {
    /// Write mode writes Volume while the fader's value moves (no gesture).
    Mode,
    /// A ride with the lane's mixer control, let go before: the run the pass keeps.
    Released,
    /// The lane's mixer control (fader or pan) held across the boundary.
    Drag,
    /// The track header's volume drag held across the boundary.
    Header,
    /// A plug-in parameter touch held across the boundary.
    Touch,
    /// A mixer ride let go before, on a Latch track: the latch continues.
    Latch,
}

/// How a refused interval begins and ends between two write steps.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Gap {
    /// Record right after a write step; the shift latches at zero before the next one.
    ZeroAtPress,
    /// Record and a punch-out while playing, the take placed, all before the next write step.
    ShortPunch,
    /// During a take at a known zero shift, a possible shift appears right after a write step for
    /// one host step that is not a write step, then latches at zero.
    Appears,
}

/// Pan and Volume in Write, Touch and Latch, with every way a lane is being written: Write's own
/// Volume, a released run, a held mixer drag, a held header drag, a plug-in touch, a continuing latch.
const BOUNDARY_ROWS: [(AutomationMode, &str, Hand); 10] = [
    (AutomationMode::Write, "volume", Hand::Mode),
    (AutomationMode::Write, "volume", Hand::Header),
    (AutomationMode::Write, "pan", Hand::Released),
    (AutomationMode::Write, "pan", Hand::Drag),
    (AutomationMode::Touch, "volume", Hand::Drag),
    (AutomationMode::Touch, "volume", Hand::Header),
    (AutomationMode::Touch, "pan", Hand::Drag),
    (AutomationMode::Touch, "threshold", Hand::Touch),
    (AutomationMode::Latch, "volume", Hand::Latch),
    (AutomationMode::Latch, "pan", Hand::Latch),
];

/// The device block of the short punch: small enough that Record, the punch-out and the placement
/// all fit between two write steps.
const PUNCH_BLOCK: usize = 8;

fn row_lane(t: TrackId, name: &str) -> Lane {
    match name {
        "volume" => Lane::Volume,
        "pan" => Lane::Pan,
        _ => Lane::of_param(t, 0, name).unwrap().1,
    }
}

fn lane_points(app: &StudioApp, t: TrackId, lane: &Lane) -> Vec<(i64, u32)> {
    let track = app.engine.session().track(t).unwrap().clone();
    points(app, t, &lane.param_ids(&track)[0])
}

/// Existing automation on `lane` of `t`: a point every 160 samples over the first 1.5 seconds,
/// alternating, so every write step has existing points to lose.
fn dense_curve(app: &mut StudioApp, t: TrackId, lane: &Lane) {
    let (a, b) = match lane {
        Lane::Volume => (-10.0, -14.0),
        Lane::Pan => (0.4, -0.4),
        _ => (-30.0, -34.0),
    };
    for i in 0..450i64 {
        let track = app.engine.session().track(t).unwrap().clone();
        for (cmd, p) in lane.set_cmds(&track, i * 160, if i % 2 == 0 { a } else { b }, None) {
            app.run(cmd, p).unwrap();
        }
    }
    step(app);
}

/// Whether the interface still holds the row's control.
fn holding(app: &StudioApp, t: TrackId, hand: Hand) -> bool {
    match hand {
        Hand::Drag => app.mixer.gesture.is_some(),
        Hand::Header => matches!(&app.arrange.gesture, Some(crate::arrange::Gesture::Volume { track, .. }) if *track == t),
        Hand::Touch => app.auto.touches.iter().any(|x| x.track == t),
        _ => false,
    }
}

/// The row's control taken, as the interface takes it.
fn grab(app: &mut StudioApp, t: TrackId, lane: &Lane, hand: Hand) -> bool {
    match (lane, hand) {
        (_, Hand::Header) => crate::arrange::begin_header_volume(app, t, 0.0),
        (Lane::Volume, _) => crate::mixer::begin_drag(app, Target::Fader(t), 100.0),
        (Lane::Pan, _) => crate::mixer::begin_drag(app, Target::Pan(t), 100.0),
        _ => true,
    }
}

/// One frame of the row's motion, as the interface sends it (`i`: the frame; `again`: the re-grab's
/// values, apart from the first ride's).
fn nudge(app: &mut StudioApp, t: TrackId, lane: &Lane, hand: Hand, i: usize, again: bool) {
    let i = i as f32;
    match (lane, hand) {
        (_, Hand::Header) => {
            if holding(app, t, hand) {
                let db = if again { -40.0 - 0.5 * i } else { -6.0 - 0.5 * i };
                let _ = app.execute_ui_merged("mix.volume", &json!({"tracks": [t.0], "db": db}), &crate::mixer::fader_key(t));
                crate::automation::note_pass_edit(app);
            }
        }
        (Lane::Volume, _) => {
            let _ = app.set_value_merged(Target::Fader(t), if again { -40.0 - 0.5 * i } else { -6.0 - 0.5 * i }, None);
        }
        (Lane::Pan, _) => {
            let _ = app.set_value_merged(Target::Pan(t), if again { -0.3 - 0.01 * i } else { 0.1 + 0.01 * i }, None);
        }
        _ => {
            if !app.refuse_shifted_param(t, 0, "threshold") {
                app.touch_param(t, 0, "threshold", false);
                let v = if again { -40.0 - 0.5 * i } else { -10.0 - 0.5 * i };
                app.execute_ui_merged("mix.insert_param", &json!({"track": t.0, "slot": 0, "param": "threshold", "value": v}), "ride").unwrap();
            }
        }
    }
}

/// The existing points between the run's last written point `from` and the first point written
/// after it are kept bit for bit, and that point is not inside the refused interval (before `end`).
fn kept_across(row: &str, before: &[(i64, u32)], after: &[(i64, u32)], from: i64, end: i64) {
    let Some(first) = after.iter().find(|p| p.0 > from && !before.contains(p)).map(|p| p.0) else { return };
    let existing = within(before, from, first);
    assert!(!existing.is_empty(), "{row}: existing points between {from} and {first}");
    assert_eq!(
        within(after, from, first),
        existing,
        "{row}: the existing points between the run's last point ({from}) and the first new one ({first})"
    );
    // The writer opens every run with a guard one sample before its first point, holding the curve
    // that was there (the curve before a run stays as it was): a run resumed at the interval's end
    // puts that guard at `end - 1`, and the run's first point at `end`.
    let guard = first == end - 1 && after.iter().any(|p| p.0 == end && !before.contains(p));
    assert!(first >= end || guard, "{row}: no new point inside the refused interval (it ended at {end}): {first}");
}

/// The judgment of 2026-12-14 on the amendment: the run break and the held-control release happen
/// on entry to refusal, independent of the write cadence. For every row the refused interval of
/// `gap` begins and ends between two write steps; afterwards held controls are released, a latch is
/// let go and does not resume, the mix holds nothing, and neither a continuing control nor a
/// re-grab writes across the refused interval: the existing points after the run's last written
/// point stay.
fn boundary(gap: Gap) {
    // Every row runs, so a failure names each row it reaches, not only the first.
    let failed: Vec<String> = BOUNDARY_ROWS
        .into_iter()
        .filter(|&(mode, name, hand)| std::panic::catch_unwind(|| boundary_row(gap, mode, name, hand)).is_err())
        .map(|(mode, name, hand)| format!("{mode:?}, {name}, {hand:?}"))
        .collect();
    assert!(failed.is_empty(), "{gap:?}: {} of {} rows failed: {failed:?}", failed.len(), BOUNDARY_ROWS.len());
}

fn boundary_row(gap: Gap, mode: AutomationMode, name: &str, hand: Hand) {
    {
        let row = format!("{gap:?}, {mode:?}, {name}, {hand:?}");
        let (mut app, t) = app_with(mode);
        if gap == Gap::Appears {
            app.set_shifted_take(t, ShiftedTake::default());
        }
        let lane = row_lane(t, name);
        dense_curve(&mut app, t, &lane);
        play(&mut app);
        if gap == Gap::Appears {
            press_record(&mut app);
        }
        if hand != Hand::Mode {
            assert!(grab(&mut app, t, &lane, hand), "{row}: the control is taken: {}", app.status);
        }
        let mut i = 0;
        for _ in 0..8 {
            nudge(&mut app, t, &lane, hand, i, false);
            i += 1;
            step_held(&mut app, hand != Hand::Mode);
        }
        if matches!(hand, Hand::Released | Hand::Latch) {
            app.mixer.gesture = None;
            for _ in 0..4 {
                step(&mut app);
            }
        }
        if hand == Hand::Latch {
            assert!(app.auto.latched.iter().any(|k| k.0 == t), "{row}: latched");
        }
        let moving = |app: &StudioApp| hand == Hand::Mode || holding(app, t, hand);
        // Right after a write step.
        for _ in 0..4 {
            if app.auto.last_at == Some(app.engine.transport.position) {
                break;
            }
            if moving(&app) {
                nudge(&mut app, t, &lane, hand, i, false);
                i += 1;
            }
            let held = holding(&app, t, hand);
            step_held(&mut app, held);
        }
        assert_eq!(app.auto.last_at, Some(app.engine.transport.position), "{row}: a write step just ran");
        let write_step = app.auto.last_at;
        let from = app.auto.last.get(&(t, lane.id())).copied().unwrap_or_else(|| panic!("{row}: the lane's open run"));
        let before = lane_points(&app, t, &lane);
        let end = match gap {
            Gap::ZeroAtPress => {
                app.run("transport.record", json!({})).unwrap();
                app.set_shifted_take(t, ShiftedTake { outlook: ShiftOutlook::Latched(0), press_lead: 0 });
                app.engine.transport.position
            }
            Gap::ShortPunch => {
                app.run("transport.record", json!({})).unwrap();
                let mut punched = false;
                let mut placed = false;
                for _ in 0..120 {
                    if moving(&app) {
                        nudge(&mut app, t, &lane, hand, i, false);
                        i += 1;
                    }
                    let held = holding(&app, t, hand);
                    app.player.as_ref().unwrap().step_device_free_frames(PUNCH_BLOCK);
                    app.step_host_pointer(held, 0.0, 0.0, std::time::Duration::ZERO);
                    if !punched && matches!(app.lifecycle.phase, TransportPhase::Recording { .. }) {
                        app.run("transport.record", json!({})).unwrap();
                        punched = true;
                    } else if punched && app.lifecycle.phase == TransportPhase::Playing && !app.record_engaged() {
                        placed = true;
                        break;
                    }
                }
                assert!(placed, "{row}: the punch is placed while playing: {:?}", app.lifecycle.phase);
                app.engine.transport.position
            }
            Gap::Appears => {
                app.set_shifted_take(t, SHIFTED);
                let held = holding(&app, t, hand);
                step_held(&mut app, held);
                assert!(app.record_engaged(), "{row}: during the take");
                app.set_shifted_take(t, ShiftedTake { outlook: ShiftOutlook::Latched(0), press_lead: 0 });
                app.engine.transport.position
            }
        };
        assert_eq!(app.auto.last_at, write_step, "{row}: no write step inside the refused interval");
        for _ in 0..8 {
            if moving(&app) {
                nudge(&mut app, t, &lane, hand, i, false);
                i += 1;
            }
            let held = holding(&app, t, hand);
            step_held(&mut app, held);
        }
        kept_across(&row, &before, &lane_points(&app, t, &lane), from, end);
        // Taken now, asserted after the re-grab (which takes a control and a latch again), so that a
        // run kept across the interval shows first as the points it deletes.
        let resumed: Vec<(i64, u32)> = lane_points(&app, t, &lane).into_iter().filter(|p| !before.contains(p)).collect();
        let row = format!("{row} (new points since the refusal: {resumed:?}; run's last point {from}, refusal ended {end})");
        let released = [
            (app.mixer.gesture.is_none(), "the mixer gesture is released"),
            (app.arrange.gesture.is_none(), "the header gesture is released"),
            (!app.auto.touches.iter().any(|x| x.track == t), "the touches are released"),
            (!app.auto.latched.iter().any(|k| k.0 == t), "the latch is let go and does not resume"),
            (app.engine.session().track(t).unwrap().mixer.touched.is_empty(), "the mix holds nothing"),
            (
                (mode == AutomationMode::Write && lane == Lane::Volume) || lane_points(&app, t, &lane) == before,
                "nothing resumes writing the lane (Write's own Volume aside)",
            ),
        ];
        // The same control grabbed again: a new run, never one spanning the refused interval.
        let again = if hand == Hand::Mode { Hand::Drag } else { hand };
        assert!(grab(&mut app, t, &lane, again), "{row}: the re-grab is taken: {}", app.status);
        for k in 0..8 {
            nudge(&mut app, t, &lane, again, k, true);
            step_held(&mut app, true);
        }
        app.mixer.gesture = None;
        app.arrange.gesture = None;
        step(&mut app);
        let after = lane_points(&app, t, &lane);
        kept_across(&row, &before, &after, from, end);
        assert!(after.iter().any(|p| !before.contains(p)), "{row}: the re-grab wrote");
        for (ok, what) in released {
            assert!(ok, "{row}: {what}");
        }
    }
}

#[test]
fn a_shift_latched_at_zero_between_two_write_steps_breaks_every_run_and_releases_at_the_press() {
    boundary(Gap::ZeroAtPress);
}

#[test]
fn a_playing_punch_inside_one_write_step_breaks_every_run_and_releases() {
    boundary(Gap::ShortPunch);
}

#[test]
fn a_shift_that_appears_and_resolves_between_two_write_steps_breaks_every_run_and_releases() {
    boundary(Gap::Appears);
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
