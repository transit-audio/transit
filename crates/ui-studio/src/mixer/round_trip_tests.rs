//! Typed values survive the round trip (#778, the maintainer's check on the dev build: a stereo
//! strip's pan at C, typed `R14` and Enter, reopened as `R13.9`): type a value into a mixer field,
//! press Enter, open the field again: it reads what was typed (in the field's own form), and what
//! was stored is what the typed text reads as once stored. Driven like a user: synthetic clicks and
//! keys, stepped frames.

use crate::fine::{self, Target};
use crate::tests::*;

/// Open a readout's field with a double-click; returns the text it opened with.
fn open(app: &mut StudioApp, ctx: &egui::Context, time: &mut f64, at: (f32, f32)) -> String {
    // Let the last click go stale, or this one counts as a triple click.
    frames(app, ctx, 60, time);
    click_with(app, at, json!({"count": 2}));
    frames(app, ctx, 12, time);
    app.mixer.edit.as_ref().expect("double-click opens the field").text.clone()
}

/// Type `text` over the field's selected text and press Enter.
fn type_enter(app: &mut StudioApp, ctx: &egui::Context, time: &mut f64, text: &str) {
    typed(app, text);
    frames(app, ctx, 3, time);
    key(app, "Enter");
    frames(app, ctx, 8, time);
    assert!(app.mixer.edit.is_none(), "Enter closes the field after {text:?}");
}

fn escape(app: &mut StudioApp, ctx: &egui::Context, time: &mut f64) {
    key(app, "Escape");
    frames(app, ctx, 8, time);
    assert!(app.mixer.edit.is_none(), "Escape closes the field");
}

/// A track of `format` ("mono", "stereo") with one send, in the full mixer window.
fn track(format: &str) -> (StudioApp, egui::Context, f64, TrackId) {
    let (mut app, ctx, mut time, _) = mixer_app();
    let r = app.run("track.new", json!({"kind": "audio", "format": format, "name": "Typed"})).unwrap();
    let t = TrackId(r["tracks"][0].as_u64().unwrap());
    app.new_fx_channel(Some(t), 0.0).unwrap();
    full_mixer(&mut app, &ctx, &mut time);
    (app, ctx, time, t)
}

fn panners(app: &StudioApp, t: TrackId) -> Vec<u32> {
    app.engine.session().track(t).unwrap().mixer.pan.iter().map(|p| p.to_bits()).collect()
}

/// The width the text needs in the strip's pan field font, against the room inside the field (its
/// rect less the 3-point margins `mixer::edit_field` gives it).
fn room(app: &StudioApp, ctx: &egui::Context, text: &str) -> (f32, f32) {
    let font = crate::tokens::VALUE.font_id(ctx);
    let need = ctx.fonts_mut(|f| f.layout_no_wrap(text.to_string(), font, egui::Color32::WHITE).size().x);
    let r = app.mixer.edit_rect;
    (need, r[2] - r[0] - 6.0)
}

#[test]
fn typing_r14_on_a_centered_pan_reopens_as_r14() {
    let want = fine::parse_pan("R14").unwrap();
    assert_eq!(want.to_bits(), 0.14f32.to_bits(), "R14 reads as 0.14");
    for format in ["mono", "stereo"] {
        let (mut app, ctx, mut time, t) = track(format);
        let at = mid(strip(&app, t).pan_readout_rect);
        assert_eq!(open(&mut app, &ctx, &mut time, at), "C", "{format}: the pan opens at center");
        type_enter(&mut app, &ctx, &mut time, "R14");
        let stored: Vec<u32> = crate::mixer::pans_for(want, panners(&app, t).len()).iter().map(|p| p.to_bits()).collect();
        assert_eq!(panners(&app, t), stored, "{format}: the panners hold what R14 sets");
        let b = app.value_of(Target::Pan(t)).unwrap();
        let reopened = open(&mut app, &ctx, &mut time, at);
        let (need, has) = room(&app, &ctx, &reopened);
        escape(&mut app, &ctx, &mut time);
        assert_eq!(reopened, "R14", "{format}: the field reopens on what was typed (the balance reads back as {b:?}, bits {:#x})", b.to_bits());
        assert!(need <= has, "{format}: {reopened:?} needs {need} of the field's {has} points");
    }
}

/// One field and what typing into it must give: the typed text, the value it is stored as, and
/// the text the field opens with afterwards.
struct Case {
    typed: &'static str,
    stored: f32,
    reopened: &'static str,
}

const fn c(typed: &'static str, stored: f32, reopened: &'static str) -> Case {
    Case { typed, stored, reopened }
}

/// Pans typed on the strip, on either side and in the forms the field takes.
const PANS: [Case; 13] = [
    c("R14", 0.14, "R14"),
    c("L14", -0.14, "L14"),
    c("R20", 0.2, "R20"),
    c("L20", -0.2, "L20"),
    c("R33.3", 0.333, "R33.3"),
    c("L33.3", -0.333, "L33.3"),
    c("R50", 0.5, "R50"),
    c("L50", -0.5, "L50"),
    c("R100", 1.0, "R100"),
    c("L100", -1.0, "L100"),
    c("C", 0.0, "C"),
    c("-7.5", -0.075, "L7.5"),
    c("r1", 0.01, "R1"),
];

/// Levels typed into the gain field and a send's level. `10` stops at the fader's top (+6 dB, #357).
const LEVELS: [Case; 8] = [
    c("-6", -6.0, "-6.0"),
    c("-12.34", -12.34, "-12.34"),
    c("3.5", 3.5, "3.5"),
    c("0", 0.0, "0.0"),
    c("-0.1", -0.1, "-0.1"),
    c("-100.03", -100.03, "-100.03"),
    c("-inf", fine::DB_MIN, "-inf"),
    c("10", 6.0, "6.0"),
];

/// Where a field's readout is: the strip's gain, pan or send level, or the device chain's send
/// level or pan.
fn at(app: &StudioApp, t: TrackId, target: Target, devices: bool) -> (f32, f32) {
    let s = strip(app, t);
    let d = &app.mixer.devices;
    mid(match (target, devices) {
        (Target::Fader(_), _) => s.readout_rect,
        (Target::Pan(_), _) => s.pan_readout_rect,
        (Target::Send(..), false) => s.sends[0].readout_rect,
        (Target::Send(..), true) => d.sends[0].readout_rect,
        (Target::SendPan(..), _) => d.sends[0].pan,
    })
}

/// Types every case into `target`'s field on a `format` track and checks the stored bits and the
/// reopened text.
fn sweep(format: &str, name: &str, target: impl Fn(TrackId) -> Target, devices: bool, cases: &[Case]) {
    let (mut app, ctx, mut time, t) = track(format);
    let target = target(t);
    app.focus(t);
    app.ui.show_devices = devices;
    frames(&mut app, &ctx, 4, &mut time);
    for k in cases {
        let here = at(&app, t, target, devices);
        open(&mut app, &ctx, &mut time, here);
        type_enter(&mut app, &ctx, &mut time, k.typed);
        let stored = app.value_of(target).unwrap();
        // What the field reads the text as (a gain or send level stops at the fader's top).
        let read =
            if target.is_pan() { fine::parse_pan(k.typed) } else { fine::parse_db(k.typed).map(|db| db.min(super::controls::FADER_TOP_DB)) }.unwrap();
        assert!((read - k.stored).abs() < 1e-6, "{format} {name}: {:?} reads as {read}", k.typed);
        let want = app.stored_as(target, read);
        if let Target::Pan(_) = target {
            let set: Vec<u32> = crate::mixer::pans_for(read, panners(&app, t).len()).iter().map(|p| p.to_bits()).collect();
            assert_eq!(panners(&app, t), set, "{format} {name}: {:?} sets the panners", k.typed);
        }
        assert_eq!(stored.to_bits(), want.to_bits(), "{format} {name}: {:?} is stored as {stored}, not {want}", k.typed);
        let here = at(&app, t, target, devices);
        let opened = open(&mut app, &ctx, &mut time, here);
        // The exact text where it fits the field, else the readout's text with the exact one as
        // the tooltip (the maintainer's decision, 2026-12-10).
        let reopened = app.mixer.edit.as_ref().and_then(|e| e.exact.clone()).unwrap_or(opened);
        escape(&mut app, &ctx, &mut time);
        assert_eq!(reopened, k.reopened, "{format} {name}: {:?} (stored {stored:?}) reopens as {reopened:?}", k.typed);
    }
}

#[test]
fn every_mixer_field_reopens_on_what_was_typed() {
    for format in ["mono", "stereo"] {
        sweep(format, "pan", Target::Pan, false, &PANS);
    }
    sweep("stereo", "gain", Target::Fader, false, &LEVELS);
    sweep("stereo", "send level", |t| Target::Send(t, 0), false, &LEVELS);
    sweep("stereo", "chain send level", |t| Target::Send(t, 0), true, &LEVELS);
    sweep("mono", "chain send pan", |t| Target::SendPan(t, 0), true, &PANS);
}

/// The same pan typed again in another form the field takes reads as 0.14, the stereo panners hold
/// 0.13999999: equal once stored, so nothing is written (#778, "a value equal to the one shown").
#[test]
fn a_stereo_pan_typed_again_in_any_form_writes_nothing() {
    let (mut app, ctx, mut time, t) = track("stereo");
    let me = Target::Pan(t);
    let here = mid(strip(&app, t).pan_readout_rect);
    open(&mut app, &ctx, &mut time, here);
    type_enter(&mut app, &ctx, &mut time, "R14");
    assert_ne!(app.value_of(me), Some(0.14), "the stereo panners do not hold 0.14 itself");
    for text in ["R14", "14", "r14.0", "+14%"] {
        let before = (panners(&app, t), undo_len(&mut app), app.engine.revision);
        open(&mut app, &ctx, &mut time, here);
        type_enter(&mut app, &ctx, &mut time, text);
        assert_eq!((panners(&app, t), undo_len(&mut app), app.engine.revision), before, "{text:?}: no write, no undo step");
    }
}

/// The field opens on the shortest text that stores the same panners, and that text sets them
/// again bit for bit, over the balances a stereo track can hold.
#[test]
fn every_stereo_balance_opens_on_text_that_stores_it_again() {
    use crate::mixer::{balance_of, pans_for, stored_balance};
    let mut checked = 0;
    let mut typed: Vec<f32> = (-1_000..=1_000).map(|i| i as f32 / 1_000.0).collect();
    typed.extend((-20_000..=20_000).map(|i| i as f32 / 20_000.0));
    typed.extend([0.333, -0.333, 0.123_456_79, 0.999_999_9, 1e-7]);
    for v in typed {
        let pans = pans_for(v, 2);
        let b = balance_of(&pans);
        let text = fine::edit_text_pan(b, 2);
        let back = fine::parse_pan(&text).unwrap_or_else(|| panic!("{text:?} reads"));
        assert_eq!(pans_for(back, 2), pans, "{v}: {text:?} sets the same panners");
        assert_eq!(stored_balance(back, 2).to_bits(), b.to_bits(), "{v}: {text:?}");
        assert!(text.len() <= fine::edit_text_pan(v, 1).len(), "{v}: {text:?} is no longer than the typed value's own text");
        checked += 1;
    }
    assert!(checked > 40_000);
    // Mono keeps the balance itself.
    assert_eq!((stored_balance(0.14, 1).to_bits(), fine::edit_text_pan(0.14, 1)), (0.14f32.to_bits(), "R14".to_string()));
}

/// The pan field's opening text is searched for when a field opens, not every frame for every strip
/// (review note on #778: the search ran on every frame for every pan readout).
#[test]
fn the_pan_fields_opening_text_is_built_only_when_a_field_opens() {
    let (mut app, ctx, mut time, t) = track("stereo");
    for _ in 0..3 {
        app.run("track.new", json!({"kind": "audio", "format": "stereo"})).unwrap();
    }
    app.set_balance(t, 0.123_456_79).unwrap();
    app.focus(t);
    app.ui.show_devices = true;
    frames(&mut app, &ctx, 4, &mut time);
    let count = || fine::PAN_TEXTS.with(std::cell::Cell::get);
    let before = count();
    frames(&mut app, &ctx, 30, &mut time);
    assert_eq!(count(), before, "no field open: no opening text built");
    let here = mid(strip(&app, t).pan_readout_rect);
    open(&mut app, &ctx, &mut time, here);
    let opened = count();
    assert!(opened > before, "opening the field builds its text");
    frames(&mut app, &ctx, 30, &mut time);
    assert_eq!(count(), opened, "an open field does not build it again");
    escape(&mut app, &ctx, &mut time);
}
