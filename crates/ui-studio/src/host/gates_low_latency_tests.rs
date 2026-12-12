//! ADR 0073 rule 3.7 (step S0): `options.low_latency` is refused while a record operation is under
//! way (`record_engaged`: RecordPending, CountIn, WaitingForClock, Recording, StopPending Resume),
//! with the plain reason on the status line and as the command's error; it is accepted before the
//! pass and after it. The switch and its limit are one command and refused alike.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

/// The preference as the host holds it: the switch, the limit and the change counter that a
/// publication follows.
fn preference(app: &StudioApp) -> (bool, f64, u64) {
    (app.ui.low_latency, app.ui.low_latency_limit_ms, app.low_latency.revision)
}

#[test]
fn low_latency_is_refused_while_recording() {
    let (mut app, _dir) = armed();
    // Before the pass: accepted.
    assert_eq!(cmd(&mut app, "options.low_latency", json!({"value": true})).unwrap()["value"], true, "accepted before the pass");
    steps(&mut app, 5);

    // From the Record's admission (RecordPending) the pass is engaged and the command refused.
    cmd(&mut app, "transport.record", json!({})).unwrap();
    assert!(app.record_engaged(), "the Record is admitted");
    let held = preference(&app);
    let refusal = cmd(&mut app, "options.low_latency", json!({})).unwrap_err();
    assert_eq!(refusal, crate::low_latency::REFUSED_RECORDING, "refused while the Record is pending");
    assert_eq!(preference(&app), held, "a refused toggle changes nothing");

    // Recording: every form of the command is refused and nothing changes.
    until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    for params in [json!({}), json!({"value": false}), json!({"limit_ms": 5.0}), json!({"value": true})] {
        let refusal = cmd(&mut app, "options.low_latency", params.clone()).unwrap_err();
        assert_eq!(refusal, "Low Latency can't change during a take.", "{params} while recording");
        assert_eq!(preference(&app), held, "{params}: the preference is unchanged");
        assert_eq!(app.status, "Low Latency can't change during a take.", "{params}: the reason is on the status line");
        steps(&mut app, 2);
    }
    assert!(app.ui.low_latency, "the pass keeps the preference it started with");

    // After the pass: accepted again.
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 400, |a| !a.record_engaged() && !a.finalizing());
    assert_eq!(cmd(&mut app, "options.low_latency", json!({"value": false})).unwrap()["value"], false, "accepted after the pass");
    assert_ne!(preference(&app), held, "the change after the pass is taken");
}

/// The control channel's `ui.set` patches the UI state wholesale; Low Latency and its limit are
/// refused there too while a take records (the next session sync would publish them mid-take),
/// and accepted after the pass. Negative control: the `set_ui` guard removed, the patch lands.
#[test]
fn ui_set_cannot_change_low_latency_during_a_take() {
    let (mut app, _dir) = recording();
    let held = preference(&app);
    let flip = !app.ui.low_latency;
    for patch in [json!({"low_latency": flip}), json!({"low_latency_limit_ms": 7.0}), json!({"low_latency": flip, "low_latency_limit_ms": 7.0})] {
        assert_eq!(app.set_ui(&patch).unwrap_err(), crate::low_latency::REFUSED_RECORDING, "{patch}");
        assert_eq!((app.ui.low_latency, app.ui.low_latency_limit_ms), (held.0, held.1), "{patch}: unchanged");
    }
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 400, |a| !a.record_engaged() && !a.finalizing());
    app.set_ui(&json!({"low_latency_limit_ms": 7.0})).unwrap();
    assert_eq!(app.ui.low_latency_limit_ms, 7.0, "accepted after the pass");
}

/// The transport button while a take records, at 1x, 1.5x and 2x: drawn disabled (its look at the
/// disabled alpha, the disabled-with-reason pattern), the same size and place as when it is not,
/// and a click on it toggles nothing. Negative control: painting `look` unchanged while refused
/// fails the drawn colors.
#[test]
fn the_button_is_drawn_disabled_during_a_take_at_every_scale() {
    let (mut app, _dir) = recording();
    let held = preference(&app);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 800.0));
    for ppp in [1.0f32, 1.5, 2.0] {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(ppp);
        let frame = |app: &mut StudioApp, events: Vec<egui::Event>| {
            let raw = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            let mut out = ctx.run_ui(raw, |ui| app.low_latency_button(ui));
            out.textures_delta.clear();
            app.arrange.layout.transport["low_latency"]
        };
        frame(&mut app, Vec::new()); // the first frame sizes the fonts
        let rect = frame(&mut app, Vec::new());
        let (on, pending) = (app.ui.low_latency, app.low_latency.pending);
        let (fill, glyph) = crate::low_latency::look(on, pending, false);
        assert_eq!(
            app.low_latency.drawn,
            Some((fill.gamma_multiply(crate::theme::DISABLED_ALPHA), glyph.gamma_multiply(crate::theme::DISABLED_ALPHA), true)),
            "{ppp}x: drawn disabled"
        );
        let at = egui::pos2((rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0);
        let press = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        frame(&mut app, vec![egui::Event::PointerMoved(at), press(true)]);
        let after = frame(&mut app, vec![press(false)]);
        assert_eq!(after, rect, "{ppp}x: same place");
        assert_eq!(preference(&app), held, "{ppp}x: a click toggles nothing");
    }
}
