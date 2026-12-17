//! Every route that can change Low Latency, under the merged rule of ADR 0062's ruling and ADR 0073
//! rule 3.7 (#739): while a record operation is under way (`record_engaged`) the change is refused
//! and nothing is recorded or published; outside it, while `sync_allowed()` does not hold, the
//! change is taken but waits, and the frame step publishes it once the pending request retires.
//!
//! The routes: the transport button, the Options menu item, the limit field (Audio window), the
//! command (`app.run`, which keyboard shortcuts, the command palette and mapped controls reach), the
//! control protocol's `options.low_latency` method, its generic `command` method, and `ui.set`.
//! Each table runs every route and reports every row that fails. Device-free Player, stepped
//! blocks, egui test contexts only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::lifecycle::TransportPhase;
use crate::{Services, StudioApp};
use serde_json::{Value, json};
use transit_engine::Engine;

const SUPERSEDED: &str = "The audio engine rejected that change because the session changed under it.";
const REFUSED: &str = crate::low_latency::REFUSED_RECORDING;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Route {
    TransportButton,
    OptionsItem,
    LimitField,
    Command,
    ControlMethod,
    ControlCommand,
    UiSet,
}

const ROUTES: [Route; 7] =
    [Route::TransportButton, Route::OptionsItem, Route::LimitField, Route::Command, Route::ControlMethod, Route::ControlCommand, Route::UiSet];

fn app() -> StudioApp {
    let engine = Engine::default();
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
    app.step_host(0.0, 0.0, app.host_now);
}

/// Steps until `done`. // timing: a stall bound on device-free blocks that only ends a hung wait;
/// success requires the named state.
fn until(app: &mut StudioApp, limit: usize, done: impl Fn(&StudioApp) -> bool) {
    for _ in 0..limit {
        if done(app) {
            return;
        }
        step(app);
    }
    assert!(done(app), "not reached in {limit} steps: {:?} {}", app.lifecycle.phase, app.status);
}

fn requested(app: &StudioApp) -> Option<f64> {
    app.player.as_ref().unwrap().requested_low_latency()
}

/// The switch, the limit and the change counter.
fn preference(app: &StudioApp) -> (bool, f64, u64) {
    (app.ui.low_latency, app.ui.low_latency_limit_ms, app.low_latency.revision)
}

fn screen() -> egui::Rect {
    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 800.0))
}

/// A control-protocol request as a client sends it; its reply as a result.
fn control(app: &mut StudioApp, method: &str, p: Value) -> Result<Value, String> {
    let (req, _rx) = crate::ControlRequest::new(method, p);
    let reply = crate::control::handle_for_test(app, &egui::Context::default(), &req).expect("a reply");
    if reply["ok"] == true { Ok(reply["result"].clone()) } else { Err(reply["error"].as_str().unwrap_or_default().to_string()) }
}

/// A click on the transport button, drawn on its own.
fn click_button(app: &mut StudioApp) {
    let ctx = egui::Context::default();
    let frame = |app: &mut StudioApp, events: Vec<egui::Event>| {
        let raw = egui::RawInput { screen_rect: Some(screen()), events, ..Default::default() };
        let mut out = ctx.run_ui(raw, |ui| app.low_latency_button(ui));
        out.textures_delta.clear();
        app.arrange.layout.transport["low_latency"]
    };
    frame(app, Vec::new());
    let r = frame(app, Vec::new());
    let at = egui::pos2((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
    let press = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    frame(app, vec![egui::Event::PointerMoved(at), press(true)]);
    frame(app, vec![press(false)]);
}

/// Options > Low Latency, clicked in full frames of the window.
fn click_options_item(app: &mut StudioApp) {
    let ctx = egui::Context::default();
    let mut t = 0.0;
    let item = |app: &StudioApp, label: &str| app.arrange.bar_menu.iter().find(|m| m.label == label).map(|m| m.rect);
    crate::tests::frames(app, &ctx, 3, &mut t);
    let options = item(app, "Options").expect("the Options menu");
    crate::tests::click(app, crate::tests::mid(options));
    crate::tests::frames(app, &ctx, 4, &mut t);
    let row = item(app, "Low Latency").expect("the Options menu is open with its Low Latency row");
    crate::tests::click(app, crate::tests::mid(row));
    crate::tests::frames(app, &ctx, 4, &mut t);
}

/// The limit field, drawn on its own: Tab gives it keyboard focus, Up raises it one step (0.1 ms).
fn raise_limit(app: &mut StudioApp) {
    let ctx = egui::Context::default();
    let key = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
    for events in [vec![], vec![key(egui::Key::Tab)], vec![], vec![key(egui::Key::ArrowUp)], vec![]] {
        let raw = egui::RawInput { screen_rect: Some(screen()), events, ..Default::default() };
        let mut out = ctx.run_ui(raw, |ui| app.low_latency_limit(ui));
        out.textures_delta.clear();
    }
}

/// Takes the route once. The reply where the route has one.
fn fire(app: &mut StudioApp, route: Route) -> Option<Result<Value, String>> {
    match route {
        Route::TransportButton => {
            click_button(app);
            None
        }
        Route::OptionsItem => {
            click_options_item(app);
            None
        }
        Route::LimitField => {
            raise_limit(app);
            None
        }
        Route::Command => Some(app.run("options.low_latency", json!({}))),
        Route::ControlMethod => Some(control(app, "options.low_latency", json!({}))),
        Route::ControlCommand => Some(control(app, "command", json!({"command": "options.low_latency"}))),
        Route::UiSet => {
            let flip = !app.ui.low_latency;
            Some(control(app, "ui.set", json!({"low_latency": flip})))
        }
    }
}

/// The preference the route leaves when it is taken from `(on, limit)`.
fn taken(route: Route, on: bool, limit: f64) -> (bool, f64) {
    if route == Route::LimitField { (on, limit + 0.1) } else { (!on, limit) }
}

/// Runs `row` for every route and fails with the list of the routes whose row panicked.
fn table(name: &str, row: impl Fn(Route)) {
    let failed: Vec<Route> = ROUTES.into_iter().filter(|r| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| row(*r))).is_err()).collect();
    assert!(failed.is_empty(), "{name}: rows failed: {failed:?}");
}

#[derive(Clone, Copy, Debug)]
enum Engaged {
    RecordPending,
    Recording,
}

/// An armed MIDI track and a Record in the phase given.
fn taking(phase: Engaged) -> (StudioApp, transit_test_support::TestDir) {
    let dir = transit_test_support::TestDir::new("low-latency-routes");
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
    app.run("mix.record_arm", json!({"tracks": [t], "value": true})).unwrap();
    assert_eq!(app.run("transport.record", json!({})).unwrap()["transport"], "submitted");
    if let Engaged::Recording = phase {
        until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    }
    assert!(app.record_engaged(), "{phase:?}: {:?}", app.lifecycle.phase);
    (app, dir)
}

/// During a take every route is refused: a route with a reply answers the reason, which is on the
/// status line; no route records, counts or publishes anything; the Record goes on and is not
/// superseded. (The UI routes are drawn disabled, so they run nothing; the command and `ui.set`
/// refuse.) Negative controls: the `ui.set` guard removed; the `ui.set` check placed after the
/// change; the command's check placed after the change; the command's guard removed; the Options
/// item left enabled during a take.
#[test]
fn every_route_is_refused_during_a_take() {
    for phase in [Engaged::RecordPending, Engaged::Recording] {
        table(&format!("{phase:?}"), |route| {
            let (mut app, _dir) = taking(phase);
            let held = (preference(&app), requested(&app));
            let reply = fire(&mut app, route);
            if let Some(reply) = reply {
                assert_eq!(reply.map(|_| ()), Err(REFUSED.to_string()), "{phase:?} {route:?}: the reply is the refusal");
                assert_eq!(app.status, REFUSED, "{phase:?} {route:?}: the reason is on the status line");
            } else {
                assert_ne!(app.status, REFUSED, "{phase:?} {route:?}: drawn disabled, the control runs no command");
            }
            assert_eq!((preference(&app), requested(&app)), held, "{phase:?} {route:?}: nothing changed");
            assert!(app.record_engaged(), "{phase:?} {route:?}: the take goes on");
            until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
            for _ in 0..3 {
                step(&mut app);
                assert_eq!((preference(&app), requested(&app)), held, "{phase:?} {route:?}: nothing published later");
            }
            assert_ne!(app.status, SUPERSEDED, "{phase:?} {route:?}: the Record was not superseded");
        });
    }
}

/// Outside a take, with a start pending (`sync_allowed()` false), every route takes the change and
/// publishes nothing while the start is pending; the Play plays (not superseded), and the frame
/// step publishes the change once `sync_allowed()` holds. Low Latency starts on, so a toggle (to
/// off) and a limit change (to 0.1 ms) are both visible as a change of the published limit.
/// Negative controls: the command publishing at once (its `sync_allowed()` gate removed); the frame
/// step's sync without its `sync_allowed()` gate.
#[test]
fn every_route_waits_for_a_pending_start() {
    table("StartPending", |route| {
        let mut app = app();
        app.run("options.low_latency", json!({"value": true})).unwrap();
        until(&mut app, 40, |a| !a.low_latency.pending);
        assert_eq!(requested(&app), Some(0.0));
        app.run("track.new", json!({"kind": "audio"})).unwrap();
        assert_eq!(app.run("transport.play", json!({})).unwrap()["transport"], "submitted");
        assert_eq!(app.lifecycle.phase, TransportPhase::StartPending);
        assert!(!app.sync_allowed());
        let want = taken(route, app.ui.low_latency, app.ui.low_latency_limit_ms);
        if let Some(reply) = fire(&mut app, route) {
            assert!(reply.is_ok(), "{route:?}: accepted: {reply:?}");
        }
        assert_eq!((app.ui.low_latency, app.ui.low_latency_limit_ms), want, "{route:?}: the route took the change");
        let published = want.0.then_some(want.1);
        for _ in 0..40 {
            if app.lifecycle.phase != TransportPhase::StartPending {
                break;
            }
            assert_eq!(requested(&app), Some(0.0), "{route:?}: not published while the start is pending");
            step(&mut app);
        }
        assert_eq!(app.lifecycle.phase, TransportPhase::Playing, "{route:?}: {}", app.status);
        assert_ne!(app.status, SUPERSEDED, "{route:?}: the Play was not superseded");
        until(&mut app, 40, |a| a.sync_allowed() && requested(a) == published);
        assert_eq!(app.lifecycle.phase, TransportPhase::Playing, "{route:?}: the publication does not stop playback");
    });
}
