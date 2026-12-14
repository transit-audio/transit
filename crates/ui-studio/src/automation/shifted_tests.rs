//! No automation writing beside a take that may be shifted, through the host on the device-free
//! Player (ADR 0073 Part 4 as amended for v0.8.0). The seam's double says which take may be shifted;
//! in production it says none is until activation (S6).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::Services;
use crate::fine::Target;
use crate::host::lifecycle::TransportPhase;
use transit_engine::shifted_writing::{ShiftOutlook, ShiftedTake};

fn app() -> StudioApp {
    let engine = transit_engine::Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    for _ in 0..3 {
        step(&mut app);
    }
    app.status.clear();
    app
}

/// One audio block, then the host step (no pointer down).
fn step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
}

fn until(app: &mut StudioApp, limit: usize, done: impl Fn(&StudioApp) -> bool) {
    for _ in 0..limit {
        if done(app) {
            break;
        }
        step(app);
    }
    assert!(done(app), "not reached in {limit} steps: {}", app.status);
}

/// A MIDI track, record-enabled when `armed`; no count-in.
fn track(app: &mut StudioApp, armed: bool) -> TrackId {
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    if armed {
        app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    }
    app.ui.count_in = false;
    for _ in 0..3 {
        step(app);
    }
    t
}

fn name(app: &StudioApp, t: TrackId) -> String {
    app.engine.session().track(t).unwrap().name.clone()
}

fn engaged(app: &StudioApp) -> bool {
    matches!(
        app.lifecycle.phase,
        TransportPhase::RecordPending { .. }
            | TransportPhase::CountIn { .. }
            | TransportPhase::WaitingForClock { .. }
            | TransportPhase::Recording { .. }
    )
}

fn play(app: &mut StudioApp) {
    app.run("transport.play", json!({})).unwrap();
    until(app, 200, StudioApp::is_playing);
}

fn volume_points(app: &StudioApp, t: TrackId) -> usize {
    app.engine.session().track(t).unwrap().lane(&AutoParam::Volume).map_or(0, |l| l.points.len())
}

/// Record, then a few steps for the admission to settle either way.
fn record(app: &mut StudioApp) {
    app.status.clear();
    let _ = app.run("transport.record", json!({}));
    for _ in 0..6 {
        step(app);
    }
}

/// A compressor in slot 0 of `t` (a plug-in lane to hold).
fn compressor(app: &mut StudioApp, t: TrackId) -> Lane {
    app.run("mix.insert", json!({"track": t.0, "slot": 0, "plugin": "compressor"})).unwrap();
    step(app);
    Lane::Plugin { slot: 0, param: "threshold".into() }
}

fn param_points(app: &StudioApp, t: TrackId) -> usize {
    app.engine.session().track(t).unwrap().lane(&AutoParam::Plugin { slot: 0, param: "threshold".into() }).map_or(0, |l| l.points.len())
}

/// The fader of `t` moved for a few write steps (a Write-mode lane holding still writes no point).
fn ride_fader(app: &mut StudioApp, t: TrackId) {
    for i in 0..12 {
        app.set_value_merged(Target::Fader(t), -12.0 - i as f32, None).unwrap();
        step(app);
    }
}

/// Every lane of `t`, as the document holds it (points included).
fn lanes(app: &StudioApp, t: TrackId) -> String {
    format!("{:?}", app.engine.session().track(t).unwrap().automation)
}

/// The maintainer's ruling 1 (2026-12-14): Record and punch-in PROCEED on a recorded track whose
/// take may be shifted, whatever it writes; automation writing on it is refused for the take. For
/// every case the old branch refused at Record (Write mode from stopped, a running Write ride, a
/// held plug-in control, a continuing latch, a ride released inside the press lead): the recording
/// runs; the document's lanes stay exactly as they were at the press (what was written before
/// stays, nothing after is written, though the ride goes on moving the control); no undo step is
/// added; the mode is kept; the notice is said once, at the start (none when nothing conflicts).
#[test]
fn record_proceeds_and_automation_writing_is_refused_for_the_take() {
    use AutomationMode as M;
    // (case, mode, play first, ride before the press, keep holding at the press, press lead, said)
    let rows = [
        ("Write mode from stopped", M::Write, false, 0, true, 0, true),
        ("a running Write ride (punch-in)", M::Write, true, 6, true, 0, true),
        ("a held plug-in control in Touch (punch-in)", M::Touch, true, 6, true, 0, true),
        ("a continuing latch (punch-in)", M::Latch, true, 6, false, 0, true),
        ("a ride released inside the press lead", M::Touch, true, 6, false, 10 * 48_000, true),
        ("a ride released outside a zero press lead", M::Touch, true, 6, false, 0, false),
    ];
    for (case, mode, playing, rides, held, lead, said) in rows {
        let mut app = app();
        let t = track(&mut app, true);
        app.set_shifted_take(t, ShiftedTake { outlook: ShiftOutlook::Possible, press_lead: lead });
        compressor(&mut app, t);
        app.set_automation_mode(t, mode).unwrap();
        if playing {
            play(&mut app);
            for i in 0..rides {
                app.touch_param(t, 0, "threshold", true);
                let v = -10.0 - i as f32;
                app.execute_ui_merged("mix.insert_param", &json!({"track": t.0, "slot": 0, "param": "threshold", "value": v}), "ride").unwrap();
                step(&mut app);
            }
            if !held {
                app.auto.touches.clear();
                for _ in 0..6 {
                    step(&mut app);
                }
            }
            assert!(param_points(&app, t) >= 1 || mode == M::Write, "{case}: the ride wrote");
        }
        app.status.clear();
        let notices = app.auto.shift_notices.len();
        app.run("transport.record", json!({})).unwrap();
        let at_press = lanes(&app, t);
        let undo = app.engine.undo_history().len();
        let want = transit_engine::shifted_writing::writing_unavailable(&[name(&app, t)]);
        let at_start = app.auto.shift_notices[notices..].to_vec();
        if said {
            assert_eq!(at_start, std::slice::from_ref(&want), "{case}: said at the start");
            assert_eq!(app.status.to_string(), want, "{case}: on the status line");
        } else {
            assert!(at_start.is_empty(), "{case}: nothing to say at the start: {at_start:?}");
        }
        until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
        for _ in 0..6 {
            step(&mut app);
        }
        // No automation step: the undo history is as it was at the press (the ride below stores
        // its moved parameter values, which are undo steps of their own and no automation).
        assert_eq!(app.engine.undo_history().len(), undo, "{case}: no undo step");
        assert_eq!(lanes(&app, t), at_press, "{case}: the lanes are as they were at the press");
        // The ride goes on during the take: the control moves, nothing is written.
        for i in 0..8 {
            app.touch_param(t, 0, "threshold", true);
            let v = -30.0 - i as f32;
            app.execute_ui_merged("mix.insert_param", &json!({"track": t.0, "slot": 0, "param": "threshold", "value": v}), "ride").unwrap();
            step(&mut app);
        }
        assert!(matches!(app.lifecycle.phase, TransportPhase::Recording { .. }), "{case}: the recording runs: {}", app.status);
        assert_eq!(lanes(&app, t), at_press, "{case}: the lanes are as they were at the press");
        assert_eq!(app.engine.session().track(t).unwrap().mixer.automation_mode, mode, "{case}: the mode is kept");
        // Said once in the take: at the start, or when the refusal first takes effect.
        assert_eq!(app.auto.shift_notices[notices..], [want], "{case}: said once");
        if case == "Write mode from stopped" {
            // After the take the mode is still Write, and Write writes again.
            app.run("transport.stop", json!({})).unwrap();
            until(&mut app, 400, |a| !a.record_engaged() && !a.is_playing());
            let before = volume_points(&app, t);
            play(&mut app);
            ride_fader(&mut app, t);
            assert!(volume_points(&app, t) > before, "{case}: Write writes again after the take");
        }
    }
}

/// In production the seam says no take is shifted before activation: nothing is refused.
#[test]
fn before_activation_the_seam_shifts_nothing() {
    let mut app = app();
    let t = track(&mut app, true);
    assert_eq!(app.shifted_take(t), ShiftedTake { outlook: ShiftOutlook::KnownZero, press_lead: 0 });
    app.set_automation_mode(t, AutomationMode::Write).unwrap();
    let notices = app.auto.shift_notices.len();
    record(&mut app);
    assert!(engaged(&app), "{}", app.status);
    // Nothing changes for a musician: Write writes during the take, and nothing is said.
    until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    let before = volume_points(&app, t);
    ride_fader(&mut app, t);
    assert!(volume_points(&app, t) > before, "Write writes the fader during the take");
    assert_eq!(app.auto.shift_notices.len(), notices, "nothing is said");
}
