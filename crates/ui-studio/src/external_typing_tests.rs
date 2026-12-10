//! #778 sweep, the External Instrument card's Latency and Gain fields: a typed value is stored as
//! the field reads it, the field shows that value again (not a rounded form of it), and leaving the
//! field without typing keeps the stored value bit for bit. Driven like a user: synthetic clicks,
//! text and keys, stepped frames.

use crate::tests::*;
use transit_model::ExternalInstrument;

/// An instrument track with an External Instrument, its card in the Devices row.
fn card() -> (StudioApp, egui::Context, f64, TrackId) {
    let mut app = app();
    app.engine.set_io_map(transit_model::IoMap::for_device("test", "test", 2, 2));
    let r = app.run("track.new", json!({"kind": "instrument", "name": "Synth"})).unwrap();
    let t = TrackId(r["tracks"][0].as_u64().unwrap());
    app.run("instrument.external", json!({"track": t.0, "return": "In 1"})).unwrap();
    app.ui.show_devices = true;
    app.focus(t);
    let ctx = egui::Context::default();
    let mut time = 0.0;
    frames(&mut app, &ctx, 4, &mut time);
    (app, ctx, time, t)
}

fn external(app: &StudioApp, t: TrackId) -> ExternalInstrument {
    app.engine.session().track(t).unwrap().instrument.clone().unwrap().external.unwrap()
}

fn field(app: &StudioApp, gain: bool) -> (f32, f32) {
    let c = app.mixer.devices.cards.iter().find(|c| c.slot.is_none()).expect("the instrument card");
    mid(if gain { c.external_gain } else { c.external_latency })
}

/// Click the field, replace its text with `text` (none: leave it as it opened) and press Enter.
fn enter(app: &mut StudioApp, ctx: &egui::Context, time: &mut f64, gain: bool, text: Option<&str>) {
    // Let the last click go stale.
    frames(app, ctx, 60, time);
    click(app, field(app, gain));
    frames(app, ctx, 3, time);
    if let Some(text) = text {
        send_control(app, "ui.key", json!({"key": "A", "command": true}));
        send_control(app, "ui.text", json!({"text": text}));
        frames(app, ctx, 2, time);
    }
    send_control(app, "ui.key", json!({"key": "Enter"}));
    frames(app, ctx, 4, time);
}

#[test]
fn a_typed_latency_shows_again_as_typed_and_an_unchanged_enter_keeps_it() {
    let (mut app, ctx, mut time, t) = card();
    for (typed, stored, shown) in
        [("19.5", 19.5, "19.5"), ("12.34", 12.34, "12.34"), ("7", 7.0, "7.0"), ("0.25 ms", 0.25, "0.25"), ("123.456", 123.456, "123.456")]
    {
        enter(&mut app, &ctx, &mut time, false, Some(typed));
        let e = external(&app, t);
        assert_eq!(e.manual_ms().map(f32::to_bits), Some(f32::to_bits(stored)), "{typed:?} is stored as {:?} ({})", e.manual_ms(), app.status);
        assert_eq!(crate::external_instrument::manual_text(&e), shown, "{typed:?}: the field's text");
        let undo = undo_len(&mut app);
        enter(&mut app, &ctx, &mut time, false, None);
        assert_eq!(external(&app, t).manual_ms().map(f32::to_bits), Some(f32::to_bits(stored)), "{typed:?}: an unchanged Enter keeps it");
        assert_eq!(undo_len(&mut app), undo, "{typed:?}: no undo step");
    }
}

#[test]
fn a_typed_gain_shows_again_as_typed_and_an_unchanged_enter_keeps_it() {
    let (mut app, ctx, mut time, t) = card();
    for (typed, stored, shown) in
        [("-6", -6.0, "-6.0"), ("-12.34", -12.34, "-12.34"), ("3.25", 3.25, "3.25"), ("30", 24.0, "24.0"), ("-0.05", -0.05, "-0.05")]
    {
        enter(&mut app, &ctx, &mut time, true, Some(typed));
        assert_eq!(
            external(&app, t).gain_db().to_bits(),
            f32::to_bits(stored),
            "{typed:?} is stored as {} ({})",
            external(&app, t).gain_db(),
            app.status
        );
        assert_eq!(crate::external_instrument::gain_text(f64::from(stored)), shown, "{typed:?}: the field's text");
        let undo = undo_len(&mut app);
        enter(&mut app, &ctx, &mut time, true, None);
        assert_eq!(external(&app, t).gain_db().to_bits(), f32::to_bits(stored), "{typed:?}: an unchanged Enter keeps {stored}, not a rounded form");
        assert_eq!(undo_len(&mut app), undo, "{typed:?}: no undo step");
    }
}
