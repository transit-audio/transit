//! The mixer's typed value fields (#778): each opens on text that reads back to the stored value
//! (where the readout rounds), a commit of the opening text (Enter, a click elsewhere, Tab) or of a
//! value equal to the shown one writes nothing, and a typed new value commits once. Driven like a
//! user: synthetic clicks and keys, stepped frames.

use crate::fine::{self, Target};
use crate::tests::*;

/// A mixer app whose track has one send, at 0 dB, in the full mixer window (full-height strips).
fn send_app() -> (StudioApp, egui::Context, f64, TrackId) {
    let (mut app, ctx, mut time, t) = mixer_app();
    app.new_fx_channel(Some(t), 0.0).unwrap();
    full_mixer(&mut app, &ctx, &mut time);
    (app, ctx, time, t)
}

/// The device chain's row under the full mixer, for its send fields (`on`), or the full mixer
/// alone, whose strips show their send rows (with the row open they take the short variant).
fn with_devices(app: &mut StudioApp, ctx: &egui::Context, time: &mut f64, t: TrackId, on: bool) {
    app.focus(t);
    app.ui.show_devices = on;
    frames(app, ctx, 4, time);
}

/// What a commit must leave alone: the value's bits, the undo history, the document revision, the
/// automation touches and the drag gesture.
fn snap(app: &mut StudioApp, target: Target) -> (u32, usize, u64, usize, bool) {
    let bits = app.value_of(target).expect("the control exists").to_bits();
    (bits, undo_len(app), app.engine.revision, app.auto.touches.len(), app.mixer.gesture.is_none())
}

/// Open a readout's field with a double-click; returns the text it opened with.
fn open(app: &mut StudioApp, ctx: &egui::Context, time: &mut f64, at: (f32, f32)) -> String {
    // Let the last click go stale, or this one counts as a triple click.
    frames(app, ctx, 60, time);
    click_with(app, at, json!({"count": 2}));
    frames(app, ctx, 12, time);
    app.mixer.edit.as_ref().expect("double-click opens the field").text.clone()
}

/// The exact text an open field stands for: the text it opened on, or, when that did not fit and
/// the field opened on the readout's rounded text, its tooltip (the maintainer's decision,
/// 2026-12-10).
fn exact_of(app: &StudioApp, opened: &str) -> String {
    app.mixer.edit.as_ref().and_then(|e| e.exact.clone()).unwrap_or_else(|| opened.to_string())
}

/// End the typing with a key (`Enter`, `Tab`, `Escape`) or, for `click`, a click on `elsewhere`.
fn finish(app: &mut StudioApp, ctx: &egui::Context, time: &mut f64, how: &str, elsewhere: (f32, f32)) {
    if how == "click" {
        click_with(app, elsewhere, json!({}));
    } else {
        key(app, how);
    }
    frames(app, ctx, 8, time);
}

/// One kind of mixer value field: where its readout is, what it edits and the odd value it holds.
struct Kind {
    name: &'static str,
    target: Target,
    /// The value stored before the field opens, and the text the field must open with.
    value: f32,
    text: &'static str,
    /// A typed new value and what it reads as.
    typed: (&'static str, f32),
    devices: bool,
}

fn kinds(t: TrackId) -> [Kind; 5] {
    [
        Kind { name: "gain", target: Target::Fader(t), value: -12.34, text: "-12.34", typed: ("-6", -6.0), devices: false },
        Kind { name: "pan", target: Target::Pan(t), value: 0.46875, text: "R46.875", typed: ("L20", -0.2), devices: false },
        Kind { name: "send level", target: Target::Send(t, 0), value: -12.34, text: "-12.34", typed: ("-6", -6.0), devices: false },
        Kind { name: "chain send level", target: Target::Send(t, 0), value: -7.125, text: "-7.125", typed: ("-3", -3.0), devices: true },
        Kind { name: "chain send pan", target: Target::SendPan(t, 0), value: -0.3125, text: "L31.25", typed: ("R10", 0.1), devices: true },
    ]
}

fn store(app: &mut StudioApp, target: Target, v: f32) {
    match target {
        Target::Fader(t) => app.run("mix.volume", json!({"tracks": [t.0], "db": v})).map(drop),
        Target::Pan(t) => app.set_balance(t, v).map(drop),
        Target::Send(t, s) => app.run("mix.send_level", json!({"track": t.0, "slot": s, "db": v})).map(drop),
        Target::SendPan(t, s) => app.run("mix.send_level", json!({"track": t.0, "slot": s, "pan": v})).map(drop),
    }
    .unwrap();
    assert_eq!(app.value_of(target), Some(v), "stored as given");
}

fn readout_at(app: &StudioApp, k: &Kind, t: TrackId) -> (f32, f32) {
    let s = strip(app, t);
    let d = &app.mixer.devices;
    mid(match (k.target, k.devices) {
        (Target::Fader(_), _) => s.readout_rect,
        (Target::Pan(_), _) => s.pan_readout_rect,
        (Target::Send(..), false) => s.sends[0].readout_rect,
        (Target::Send(..), true) => d.sends[0].readout_rect,
        (Target::SendPan(..), _) => d.sends[0].pan,
    })
}

#[test]
fn every_mixer_field_opens_on_the_exact_value() {
    let (mut app, ctx, mut time, t) = send_app();
    for k in kinds(t) {
        with_devices(&mut app, &ctx, &mut time, t, k.devices);
        store(&mut app, k.target, k.value);
        frames(&mut app, &ctx, 3, &mut time);
        let at = readout_at(&app, &k, t);
        let opened = open(&mut app, &ctx, &mut time, at);
        assert_eq!(exact_of(&app, &opened), k.text, "{}: the field opens on the exact value, or on the readout with it as the tooltip", k.name);
        finish(&mut app, &ctx, &mut time, "Escape", (0.0, 0.0));
        assert!(app.mixer.edit.is_none(), "{}: Escape closes the field", k.name);
    }
}

#[test]
fn an_unchanged_enter_click_elsewhere_or_tab_writes_nothing_in_any_mixer_field() {
    let (mut app, ctx, mut time, t) = send_app();
    for k in kinds(t) {
        with_devices(&mut app, &ctx, &mut time, t, k.devices);
        store(&mut app, k.target, k.value);
        frames(&mut app, &ctx, 3, &mut time);
        for how in ["Enter", "click", "Tab"] {
            let at = readout_at(&app, &k, t);
            let elsewhere = mid(strip(&app, t).name_rect);
            let before = snap(&mut app, k.target);
            let opened = open(&mut app, &ctx, &mut time, at);
            assert_eq!(exact_of(&app, &opened), k.text, "{}", k.name);
            finish(&mut app, &ctx, &mut time, how, elsewhere);
            assert!(app.mixer.edit.is_none(), "{} / {how}: the field closed", k.name);
            assert_eq!(snap(&mut app, k.target), before, "{} / {how}: no value, undo step, revision, touch or gesture", k.name);
            assert_eq!(app.value_of(k.target), Some(k.value), "{} / {how}", k.name);
        }
    }
}

#[test]
fn a_typed_value_commits_once_with_one_undo_step_in_every_mixer_field() {
    let (mut app, ctx, mut time, t) = send_app();
    for k in kinds(t) {
        with_devices(&mut app, &ctx, &mut time, t, k.devices);
        store(&mut app, k.target, k.value);
        frames(&mut app, &ctx, 3, &mut time);
        let at = readout_at(&app, &k, t);
        let (undo, revision) = (undo_len(&mut app), app.engine.revision);
        open(&mut app, &ctx, &mut time, at);
        typed(&mut app, k.typed.0);
        frames(&mut app, &ctx, 3, &mut time);
        finish(&mut app, &ctx, &mut time, "Enter", (0.0, 0.0));
        let v = app.value_of(k.target).unwrap();
        assert!((v - k.typed.1).abs() < 1e-6, "{}: {:?} applies: {v}", k.name, k.typed.0);
        assert_eq!(undo_len(&mut app), undo + 1, "{}: one undo step", k.name);
        assert_ne!(app.engine.revision, revision, "{}: the document changed", k.name);
    }
}

/// Review counterexample (#778): the readout prints `R47`; the field used to open on that and
/// commit 0.47 on an unchanged Enter. `R46.875` does not fit the pan field: it opens on `R47` with
/// the exact value as its tooltip, and the unchanged Enter still keeps 0.46875 (2026-12-10).
#[test]
fn a_pan_of_0_46875_opens_as_its_readout_and_an_unchanged_enter_keeps_it() {
    let (mut app, ctx, mut time, t) = send_app();
    app.set_balance(t, 0.46875).unwrap();
    frames(&mut app, &ctx, 3, &mut time);
    assert_eq!(strip(&app, t).pan_text, "R47", "the readout rounds");
    let undo = undo_len(&mut app);
    let at = mid(strip(&app, t).pan_readout_rect);
    let opened = open(&mut app, &ctx, &mut time, at);
    let exact = exact_of(&app, &opened);
    key(&mut app, "Enter");
    frames(&mut app, &ctx, 8, &mut time);
    let b = crate::mixer::balance_of(&app.engine.session().track(t).unwrap().mixer.pan);
    assert_eq!(b.to_bits(), 0.46875f32.to_bits(), "the pan after an unchanged Enter: {b}");
    assert_eq!(undo_len(&mut app), undo, "no undo step");
    assert_eq!((opened.as_str(), exact.as_str()), ("R47", "R46.875"));
}

/// Review counterexample (#778): the send readout prints `-12.3 dB`; the field used to open on
/// `-12.3` and commit it. In the strip's narrow send cell `-12.34` does not fit: the field opens
/// on the readout's `−12` with the exact value as its tooltip, and an unchanged Enter keeps -12.34.
#[test]
fn a_send_level_of_minus_12_34_db_opens_as_its_readout_and_an_unchanged_enter_keeps_it() {
    let (mut app, ctx, mut time, t) = send_app();
    app.run("mix.send_level", json!({"track": t.0, "slot": 0, "db": -12.34})).unwrap();
    frames(&mut app, &ctx, 3, &mut time);
    let undo = undo_len(&mut app);
    let at = mid(strip(&app, t).sends[0].readout_rect);
    let opened = open(&mut app, &ctx, &mut time, at);
    let exact = exact_of(&app, &opened);
    key(&mut app, "Enter");
    frames(&mut app, &ctx, 8, &mut time);
    let db = app.engine.session().track(t).unwrap().mixer.sends[0].as_ref().unwrap().level_db;
    assert_eq!(db.to_bits(), (-12.34f32).to_bits(), "the send level after an unchanged Enter: {db}");
    assert_eq!(undo_len(&mut app), undo, "no undo step");
    assert_eq!((opened.as_str(), exact.as_str()), ("\u{2212}12", "-12.34"));
}

#[test]
fn the_fader_at_silence_round_trips() {
    let (mut app, ctx, mut time, t) = mixer_app();
    let me = Target::Fader(t);
    store(&mut app, me, fine::DB_MIN);
    frames(&mut app, &ctx, 3, &mut time);
    let at = mid(strip(&app, t).readout_rect);
    let before = snap(&mut app, me);
    assert_eq!(open(&mut app, &ctx, &mut time, at), "-inf", "silence opens as -inf");
    finish(&mut app, &ctx, &mut time, "Enter", (0.0, 0.0));
    assert_eq!(snap(&mut app, me), before, "an unchanged Enter at silence writes nothing");
    // The same value in another form the field takes: nothing either.
    open(&mut app, &ctx, &mut time, at);
    typed(&mut app, "-inf dB");
    frames(&mut app, &ctx, 3, &mut time);
    finish(&mut app, &ctx, &mut time, "Enter", (0.0, 0.0));
    assert_eq!(snap(&mut app, me), before, "silence typed again writes nothing");
    // Up and back down: one step each.
    for (text, want) in [("-6", -6.0), ("-inf", fine::DB_MIN)] {
        let undo = undo_len(&mut app);
        open(&mut app, &ctx, &mut time, at);
        typed(&mut app, text);
        frames(&mut app, &ctx, 3, &mut time);
        finish(&mut app, &ctx, &mut time, "Enter", (0.0, 0.0));
        assert_eq!(app.value_of(me), Some(want), "{text:?}");
        assert_eq!(undo_len(&mut app), undo + 1, "{text:?}: one undo step");
    }
}

#[test]
fn a_typed_value_equal_to_the_shown_one_writes_nothing() {
    let (mut app, ctx, mut time, t) = send_app();
    for (target, value, text, at) in [
        (Target::Fader(t), -12.34, "-12.340 dB", strip(&app, t).readout_rect),
        (Target::Pan(t), 0.46875, "46.875", strip(&app, t).pan_readout_rect),
        (Target::Send(t, 0), -12.34, "\u{2212}12.34", strip(&app, t).sends[0].readout_rect),
    ] {
        store(&mut app, target, value);
        frames(&mut app, &ctx, 3, &mut time);
        let before = snap(&mut app, target);
        open(&mut app, &ctx, &mut time, mid(at));
        typed(&mut app, text);
        frames(&mut app, &ctx, 3, &mut time);
        finish(&mut app, &ctx, &mut time, "Enter", (0.0, 0.0));
        assert_eq!(snap(&mut app, target), before, "{text:?} reads as the value already there");
    }
}

/// A level stored above the fader's top (+6 dB; an older session, the control channel) reads as it
/// is; the field used to pull it down to +6 on an unchanged commit.
#[test]
fn a_send_stored_above_the_faders_top_survives_an_unchanged_commit() {
    let (mut app, ctx, mut time, t) = send_app();
    let me = Target::Send(t, 0);
    store(&mut app, me, 10.0);
    frames(&mut app, &ctx, 3, &mut time);
    let at = mid(strip(&app, t).sends[0].readout_rect);
    let before = snap(&mut app, me);
    let opened = open(&mut app, &ctx, &mut time, at);
    assert_eq!(exact_of(&app, &opened), "10.0");
    finish(&mut app, &ctx, &mut time, "Enter", (0.0, 0.0));
    assert_eq!(snap(&mut app, me), before, "+10 dB stays");
}

/// The exact text is longer than the rounded readout; the field keeps the rect it had (it opens on
/// the readout's text where the exact one does not fit, 2026-12-10), and the strip keeps its width,
/// at 1.0 and 1.5 pixels per point.
#[test]
fn a_long_exact_text_keeps_each_fields_rect_and_the_strip_width() {
    let (mut app, ctx, mut time, t) = send_app();
    for ppp in [1.0f32, 1.5] {
        ctx.set_pixels_per_point(ppp);
        frames(&mut app, &ctx, 3, &mut time);
        let long = [
            (Target::Fader(t), false, -12.345_678),
            // Stereo balance is kept exactly in 0.5..1 (both panners move by whole steps there).
            (Target::Pan(t), false, 0.876_543_2),
            (Target::Send(t, 0), false, -100.031_25),
            (Target::Send(t, 0), true, -100.031_25),
            (Target::SendPan(t, 0), true, -0.123_456_79),
        ];
        for (target, devices, v) in long {
            with_devices(&mut app, &ctx, &mut time, t, devices);
            let strip_rect = strip(&app, t).rect;
            let k = Kind { name: "", target, value: 0.0, text: "", typed: ("", 0.0), devices };
            let mut rect_with = |app: &mut StudioApp, v: f32| {
                store(app, target, v);
                frames(app, &ctx, 3, &mut time);
                let at = readout_at(app, &k, t);
                let text = open(app, &ctx, &mut time, at);
                let exact = exact_of(app, &text);
                let r = app.mixer.edit_rect;
                finish(app, &ctx, &mut time, "Escape", (0.0, 0.0));
                (exact, r)
            };
            let (short_text, short) = rect_with(&mut app, 0.0);
            let (long_text, r) = rect_with(&mut app, v);
            assert!(long_text.len() > short_text.len() + 4, "{ppp} {target:?}: {long_text:?} is the long one (shown or the tooltip)");
            assert_eq!(r, short, "{ppp} {target:?}: the field keeps its rect with {long_text:?}");
            assert_eq!(strip(&app, t).rect, strip_rect, "{ppp} {target:?}: the strip keeps its width");
            if !devices {
                assert!(r[0] >= strip_rect[0] && r[2] <= strip_rect[2], "{ppp} {target:?}: the field {r:?} stays in the strip {strip_rect:?}");
            }
        }
    }
}

#[test]
fn the_exact_texts_keep_the_fields_syntax() {
    use fine::{edit_text_db, edit_text_pan};
    for (db, want) in [(-6.0, "-6.0"), (2.0, "2.0"), (0.0, "0.0"), (-12.34, "-12.34"), (-7.25, "-7.25"), (fine::DB_MIN, "-inf"), (-200.0, "-inf")] {
        assert_eq!(edit_text_db(db), want, "{db}");
    }
    for (b, want) in [(0.0, "C"), (0.47, "R47"), (-0.2, "L20"), (0.46875, "R46.875"), (1.0, "R100"), (-1.0, "L100"), (0.004, "R0.4")] {
        assert_eq!(edit_text_pan(b, 1), want, "{b}");
    }
}

#[test]
fn every_exact_text_reads_back_bit_for_bit() {
    use fine::{edit_text_db, edit_text_pan, parse_db, parse_pan};
    let mut levels: Vec<f32> = (0..=20_000).map(|i| fine::DB_MIN + (fine::DB_MAX - fine::DB_MIN) * i as f32 / 20_000.0).collect();
    // What the drags, the wheel and the taper produce.
    levels.extend((0..=4_000).map(|i| crate::mixer::k_to_db(i as f32 / 4_000.0)));
    levels.extend((-1_440..=120).map(|i| fine::nudge(0.0, i as f32, 0.1)));
    levels.extend([-0.0, f32::MIN_POSITIVE, -1e-30, 1e-7, fine::DB_MAX, -12.34, 5.999_999]);
    for db in levels.into_iter().filter(|db| *db > fine::DB_MIN) {
        let text = edit_text_db(db);
        assert_eq!(parse_db(&text).map(f32::to_bits), Some(db.to_bits()), "{db} as {text:?}");
    }
    let mut pans: Vec<f32> = (-20_000..=20_000).map(|i| i as f32 / 20_000.0).collect();
    pans.extend((-1_000..=1_000).map(|i| fine::nudge(0.0, i as f32, 0.001)));
    pans.extend([0.46875, -0.3125, 0.123_456_79, 1e-7, -1e-30, f32::MIN_POSITIVE, 0.999_999_9]);
    for b in pans.into_iter().filter(|b| *b != 0.0) {
        let text = edit_text_pan(b, 1);
        assert_eq!(parse_pan(&text).map(f32::to_bits), Some(b.to_bits()), "{b} as {text:?}");
        assert!(text.len() <= 16 || b.abs() < 1e-4, "{b}: {text:?} is the shortest form");
    }
}
