//! A value field never shows a clipped number (the maintainer's decision, 2026-12-10: "Pan: rounded
//! display, but preserve underlying precision and avoid changing the value merely by opening the
//! field"): it opens on the exact text when that fits its box, else on the rounded text the readout
//! shows, with the exact value as the field's tooltip; opening and leaving it unchanged never
//! writes. Driven like a user: synthetic clicks and keys, stepped frames, at 1.0 and 1.5 pixels per
//! point.

use crate::fine::{self, Target};
use crate::tests::*;

fn open(app: &mut StudioApp, ctx: &egui::Context, time: &mut f64, at: (f32, f32)) -> String {
    // Let the last click go stale, or this one counts as a triple click.
    frames(app, ctx, 60, time);
    click_with(app, at, json!({"count": 2}));
    frames(app, ctx, 12, time);
    app.mixer.edit.as_ref().expect("double-click opens the field").text.clone()
}

/// A `format` track with one send, in the full mixer window, at `ppp` pixels per point.
fn track(format: &str, ppp: f32) -> (StudioApp, egui::Context, f64, TrackId) {
    let (mut app, ctx, mut time, _) = mixer_app();
    ctx.set_pixels_per_point(ppp);
    let r = app.run("track.new", json!({"kind": "audio", "format": format, "name": "Long"})).unwrap();
    let t = TrackId(r["tracks"][0].as_u64().unwrap());
    app.new_fx_channel(Some(t), 0.0).unwrap();
    full_mixer(&mut app, &ctx, &mut time);
    (app, ctx, time, t)
}

/// The width `text` takes in `font`, and the open field's width (its margins give way to a text
/// that fits, `value_typing::margin`).
fn room(app: &StudioApp, ctx: &egui::Context, text: &str, font: egui::FontId) -> (f32, f32) {
    let need = ctx.fonts_mut(|f| f.layout_no_wrap(text.to_string(), font, egui::Color32::WHITE).size().x);
    let r = app.mixer.edit_rect;
    (need, r[2] - r[0])
}

/// What a commit must leave alone: the stored bits, the undo history and the document revision.
fn snap(app: &mut StudioApp, target: Target) -> (u32, usize, u64) {
    (app.value_of(target).unwrap().to_bits(), undo_len(app), app.engine.revision)
}

#[test]
fn a_dragged_pan_opens_on_the_readouts_text_unclipped_and_writes_nothing() {
    for ppp in [1.0f32, 1.5] {
        let (mut app, ctx, mut time, t) = track("mono", ppp);
        app.focus(t);
        let me = Target::Pan(t);
        // What a drag leaves (any value between the readout's whole percents).
        app.set_balance(t, 0.123_456_79).unwrap();
        frames(&mut app, &ctx, 3, &mut time);
        let shown = strip(&app, t).pan_text.clone();
        assert_eq!(shown, "R12", "the readout rounds");
        let here = mid(strip(&app, t).pan_readout_rect);
        for how in ["Enter", "click"] {
            let before = snap(&mut app, me);
            let opened = open(&mut app, &ctx, &mut time, here);
            let (need, has) = room(&app, &ctx, &opened, crate::tokens::VALUE.font_id(&ctx));
            assert_eq!(opened, shown, "{ppp} {how}: the exact R12.345679 does not fit, so the field opens on the readout's text");
            assert!(need <= has, "{ppp} {how}: {opened:?} needs {need} of {has} points");
            let exact = app.mixer.edit.as_ref().unwrap().exact.clone();
            assert_eq!(exact.as_deref(), Some("R12.345679"), "{ppp}: the exact value is the field's tooltip");
            if how == "Enter" {
                key(&mut app, "Enter");
            } else {
                let away = mid(strip(&app, t).name_rect);
                click_with(&mut app, away, json!({}));
            }
            frames(&mut app, &ctx, 8, &mut time);
            assert!(app.mixer.edit.is_none(), "{ppp} {how}: the field closed");
            assert_eq!(snap(&mut app, me), before, "{ppp} {how}: no value change, no undo step, no revision");
        }
        // Editing the text and committing stores what was typed, exactly.
        open(&mut app, &ctx, &mut time, here);
        typed(&mut app, "R12.5");
        frames(&mut app, &ctx, 3, &mut time);
        key(&mut app, "Enter");
        frames(&mut app, &ctx, 8, &mut time);
        assert_eq!(app.value_of(me).map(f32::to_bits), Some(0.125f32.to_bits()), "{ppp}: a typed value is stored exactly");
    }
}

#[test]
fn a_typed_r14_still_opens_as_r14_at_both_scales() {
    for ppp in [1.0f32, 1.5] {
        for format in ["mono", "stereo"] {
            let (mut app, ctx, mut time, t) = track(format, ppp);
            let here = mid(strip(&app, t).pan_readout_rect);
            open(&mut app, &ctx, &mut time, here);
            typed(&mut app, "R14");
            frames(&mut app, &ctx, 3, &mut time);
            key(&mut app, "Enter");
            frames(&mut app, &ctx, 8, &mut time);
            assert_eq!(open(&mut app, &ctx, &mut time, here), "R14", "{ppp} {format}");
            assert_eq!(app.mixer.edit.as_ref().unwrap().exact, None, "{ppp} {format}: no tooltip when the exact text shows");
        }
    }
}

/// Under Read the pan shows the lane's value at the playhead; its field opens on that value's
/// readout text and an unchanged commit writes nothing, to the panners or the lane.
#[test]
fn an_automated_pan_under_read_opens_rounded_and_an_unchanged_enter_writes_nothing() {
    let (mut app, ctx, mut time, t) = track("mono", 1.0);
    app.run("automation.set_point", json!({"track": t.0, "param": "pan", "at": 0, "value": -0.333_333_34})).unwrap();
    app.run("mix.automation_mode", json!({"tracks": [t.0], "mode": "read"})).unwrap();
    frames(&mut app, &ctx, 3, &mut time);
    assert_eq!(strip(&app, t).pan_text, "L33", "the strip follows the lane");
    let lane = |app: &StudioApp| format!("{:?}", app.engine.session().track(t).unwrap().mixer);
    let before = (lane(&app), undo_len(&mut app), app.engine.revision);
    let here = mid(strip(&app, t).pan_readout_rect);
    let opened = open(&mut app, &ctx, &mut time, here);
    assert_eq!(opened, "L33");
    let exact = fine::edit_text_pan(-0.333_333_34, 1);
    assert_eq!(app.mixer.edit.as_ref().unwrap().exact.as_deref(), Some(exact.as_str()), "the lane's exact value is the tooltip");
    key(&mut app, "Enter");
    frames(&mut app, &ctx, 8, &mut time);
    assert_eq!((lane(&app), undo_len(&mut app), app.engine.revision), before, "no write to the panners or the lane");
}

/// Every mixer field kind with a value whose exact text is long: the field opens on the exact
/// text where it fits its box and on the readout's text where it does not, never wider than the
/// box, and an unchanged Enter writes nothing.
#[test]
fn every_mixer_field_opens_unclipped_and_an_unchanged_enter_writes_nothing() {
    struct Kind {
        name: &'static str,
        devices: bool,
        value: f32,
    }
    let kinds = [
        Kind { name: "gain", devices: false, value: -12.345_678 },
        Kind { name: "pan", devices: false, value: -0.123_456_79 },
        // The strip's send cell is narrower than its own readout at -100 dB and below.
        Kind { name: "send level", devices: false, value: -60.031_25 },
        // The device chain's send cell is narrower than its own readout at -100 dB and below.
        Kind { name: "chain send level", devices: true, value: -12.345_67 },
        Kind { name: "chain send pan", devices: true, value: 0.987_654_3 },
    ];
    for ppp in [1.0f32, 1.5] {
        for k in &kinds {
            let (mut app, ctx, mut time, t) = track("mono", ppp);
            app.focus(t);
            app.ui.show_devices = k.devices;
            frames(&mut app, &ctx, 4, &mut time);
            let target = match k.name {
                "gain" => Target::Fader(t),
                "pan" => Target::Pan(t),
                "chain send pan" => Target::SendPan(t, 0),
                _ => Target::Send(t, 0),
            };
            let _ = app.set_value(target, k.value);
            frames(&mut app, &ctx, 3, &mut time);
            let (s, d) = (strip(&app, t), app.mixer.devices.clone());
            let (at, shown, font) = match (target, k.devices) {
                (Target::Fader(_), _) => (s.readout_rect, s.volume_text.clone(), super::channel::GAIN.font_id(&ctx)),
                (Target::Pan(_), _) => (s.pan_readout_rect, s.pan_text.clone(), crate::tokens::VALUE.font_id(&ctx)),
                (Target::Send(..), false) => (s.sends[0].readout_rect, s.sends[0].level_text.clone(), super::channel::SMALL_VALUE.font_id(&ctx)),
                (Target::Send(..), true) => (d.sends[0].readout_rect, d.sends[0].level_text.clone(), crate::theme::mono(&ctx, 10.0)),
                (Target::SendPan(..), _) => (d.sends[0].pan, d.sends[0].pan_text.clone(), crate::theme::mono(&ctx, 10.0)),
            };
            let exact = if target.is_pan() { fine::edit_text_pan(k.value, 1) } else { fine::edit_text_db(k.value) };
            let before = snap(&mut app, target);
            let opened = open(&mut app, &ctx, &mut time, mid(at));
            let (need_exact, has) = room(&app, &ctx, &exact, font.clone());
            let (need, _) = room(&app, &ctx, &opened, font);
            let want = if need_exact <= has - 2.0 { exact.clone() } else { shown.clone() };
            assert_eq!(opened, want, "{ppp} {}: exact {exact:?} needs {need_exact} of {has}; readout {shown:?}", k.name);
            assert!(need <= has, "{ppp} {}: {opened:?} needs {need} of {has} points", k.name);
            key(&mut app, "Enter");
            frames(&mut app, &ctx, 8, &mut time);
            assert_eq!(snap(&mut app, target), before, "{ppp} {}: an unchanged Enter writes nothing", k.name);
        }
    }
}
