//! No automation writing beside a take that may be shifted, through the host on the device-free
//! Player (ADR 0073 Part 4 as amended for v0.8.0). The seam's double says which take may be shifted;
//! in production it says none is until activation (S6).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::Services;
use crate::fine::Target;
use crate::host::lifecycle::TransportPhase;
use transit_engine::shifted_writing::{ShiftOutlook, ShiftedTake};

const SHIFTED: ShiftedTake = ShiftedTake { outlook: ShiftOutlook::Possible, press_lead: 0 };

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

fn record_text(lane: &str, track: &str) -> String {
    format!(
        "Can't start recording. {lane} automation is already being written on {track}. Stop writing automation on this track before recording a shifted take."
    )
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

/// The compressor's threshold of `t` moved from a hosted editor for `n` steps (held while it
/// moves), then let go.
fn ride(app: &mut StudioApp, t: TrackId, n: usize) {
    for i in 0..n {
        app.touch_param(t, 0, "threshold", true);
        let v = -10.0 - i as f32;
        app.execute_ui_merged("mix.insert_param", &json!({"track": t.0, "slot": 0, "param": "threshold", "value": v}), "ride").unwrap();
        step(app);
    }
    app.auto.touches.clear();
}

/// Punching in while a Write-mode ride runs on a track whose take may be shifted is refused before
/// anything changes: nothing is armed, the transport plays on, the ride keeps writing, the mode is
/// kept, and the status line says why. The same with a known zero shift is admitted.
#[test]
fn a_punch_in_beside_a_running_write_on_a_shifted_track_is_refused_and_the_ride_goes_on() {
    for shifted in [true, false] {
        let mut app = app();
        let t = track(&mut app, true);
        if shifted {
            app.set_shifted_take(t, SHIFTED);
        }
        app.set_automation_mode(t, AutomationMode::Write).unwrap();
        play(&mut app);
        until(&mut app, 200, |a| volume_points(a, t) >= 1);
        let undo = app.engine.undo_history().len();
        record(&mut app);
        if !shifted {
            assert!(engaged(&app), "a known zero shift records: {}", app.status);
            continue;
        }
        assert_eq!(app.status.to_string(), record_text("Volume", &name(&app, t)));
        assert!(!engaged(&app) && !app.record_engaged(), "nothing is armed: {:?}", app.lifecycle.phase);
        assert!(app.is_playing(), "playback goes on");
        assert_eq!(app.engine.session().track(t).unwrap().mixer.automation_mode, AutomationMode::Write, "the mode is kept");
        assert_eq!(app.engine.undo_history().len(), undo, "no undo step");
        let before = volume_points(&app, t);
        for i in 0..4 {
            app.set_value_merged(Target::Fader(t), -12.0 - i as f32, None).unwrap();
            step(&mut app);
        }
        assert!(volume_points(&app, t) > before, "the ride goes on");
        assert!(app.pass_on(t));
    }
}

/// From stopped: a Write-mode track would begin writing as Record starts the transport, so Record is
/// refused; an idle Touch or Latch mode is no conflict and records; a writing track that is not
/// recorded is no conflict either.
#[test]
fn record_from_stopped_is_refused_only_for_a_recorded_track_that_would_write() {
    use AutomationMode as M;
    // (mode of the recorded track, mode of an unrecorded track, refused)
    let rows =
        [(M::Write, M::Off, true), (M::Touch, M::Off, false), (M::Latch, M::Off, false), (M::TouchLatch, M::Off, false), (M::Read, M::Write, false)];
    for (mode, other_mode, refused) in rows {
        let mut app = app();
        let t = track(&mut app, true);
        let other = track(&mut app, false);
        app.set_shifted_take(t, SHIFTED);
        app.set_shifted_take(other, SHIFTED);
        app.set_automation_mode(t, mode).unwrap();
        app.set_automation_mode(other, other_mode).unwrap();
        record(&mut app);
        assert_eq!(!engaged(&app), refused, "{mode:?} beside {other_mode:?}: {} {:?}", app.status, app.lifecycle.phase);
        if refused {
            assert_eq!(app.status.to_string(), record_text("Volume", &name(&app, t)));
        }
        assert_eq!(app.engine.session().track(t).unwrap().mixer.automation_mode, mode, "the mode is kept");
    }
}

/// A Latch that has latched keeps writing after its release: Record is refused while it continues,
/// naming the lane.
#[test]
fn a_continuing_latch_refuses_record() {
    let mut app = app();
    let t = track(&mut app, true);
    app.set_shifted_take(t, SHIFTED);
    let lane = compressor(&mut app, t);
    app.set_automation_mode(t, AutomationMode::Latch).unwrap();
    play(&mut app);
    ride(&mut app, t, 6);
    assert!(param_points(&app, t) >= 1, "the latch wrote");
    record(&mut app);
    let label = app.names(t, &lane).0;
    assert_eq!(app.status.to_string(), record_text(&label, &name(&app, t)));
    assert!(!engaged(&app));
    assert!(app.is_playing());
}

/// The capture interval: a Touch ride released before the press still conflicts when the take can
/// retain input from before the press back to it (its press lead), and not when it cannot.
#[test]
fn a_ride_released_inside_the_press_lead_refuses_record() {
    for (lead, refused) in [(10 * 48_000, true), (0, false)] {
        let mut app = app();
        let t = track(&mut app, true);
        app.set_shifted_take(t, ShiftedTake { outlook: ShiftOutlook::Possible, press_lead: lead });
        let lane = compressor(&mut app, t);
        app.set_automation_mode(t, AutomationMode::Touch).unwrap();
        play(&mut app);
        ride(&mut app, t, 6);
        for _ in 0..6 {
            step(&mut app);
        }
        assert!(param_points(&app, t) >= 1, "the touch wrote");
        assert!(app.writing_lanes(t).is_empty(), "released: no write now");
        record(&mut app);
        assert_eq!(!engaged(&app), refused, "press lead {lead}: {}", app.status);
        if refused {
            let label = app.names(t, &lane).0;
            assert_eq!(app.status.to_string(), record_text(&label, &name(&app, t)));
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
    record(&mut app);
    assert!(engaged(&app), "{}", app.status);
}
