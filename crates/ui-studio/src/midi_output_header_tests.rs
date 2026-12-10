//! Issue #69, item 1: the arranger track header shows an external MIDI destination chip.

use crate::{Services, StudioApp};
use egui::{Pos2, Rect, vec2};
use serde_json::json;

fn rig(external: bool) -> (StudioApp, egui::Context) {
    let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
    let t = app.run("track.new", json!({"kind": "midi", "name": "Lead"})).unwrap()["tracks"][0].as_u64().unwrap();
    if external {
        app.run("midi.output", json!({"track": t, "port": {"backend": "fake", "name": "Synth OUT", "ordinal": 0, "id": ""}, "channel": 2})).unwrap();
    }
    (app, egui::Context::default())
}

fn texts(app: &mut StudioApp, ctx: &egui::Context, header_width: f32) -> Vec<String> {
    app.ui.header_width = header_width;
    run(app, ctx, 0, 3, Vec::new()).into_iter().map(|(t, _)| t).collect()
}

/// Runs `n` frames from frame number `from`; `events` go in the first. Returns the last frame's
/// text with its center.
fn run(app: &mut StudioApp, ctx: &egui::Context, from: u32, n: u32, events: Vec<egui::Event>) -> Vec<(String, Pos2)> {
    let mut last = Vec::new();
    for i in from..from + n {
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))),
            time: Some(f64::from(i) / 4.0),
            events: if i == from { events.clone() } else { Vec::new() },
            ..Default::default()
        };
        app.raw_input_hook(&mut raw);
        let mut out = ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        last = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos + t.galley.rect.center().to_vec2())),
                _ => None,
            })
            .collect();
    }
    last
}

#[test]
fn an_external_track_header_shows_port_and_channel_beside_its_name() {
    let (mut app, ctx) = rig(true);
    let shown = texts(&mut app, &ctx, 300.0);
    assert!(shown.iter().any(|t| t == "Synth OUT · Ch 2"), "{shown:?}");
    assert!(shown.iter().any(|t| t == "Lead"), "the name is still drawn: {shown:?}");
}

#[test]
fn an_internal_track_header_shows_no_destination() {
    let (mut app, ctx) = rig(false);
    let shown = texts(&mut app, &ctx, 300.0);
    assert!(!shown.iter().any(|t| t.contains("Ch ")), "{shown:?}");
}

#[test]
fn a_narrow_header_hides_the_label_and_keeps_the_dot() {
    // The narrowest header (236, #516) beside an instrument's subtitle leaves room for the dot only.
    let (mut app, ctx) = instrument_rig();
    let (texts, dots) = shapes(&mut app, &ctx, 236.0);
    assert!(!texts.iter().any(|(t, _)| t.contains("Synth OUT")), "{texts:?}");
    assert!(texts.iter().any(|(t, _)| t == "Keys"), "{texts:?}");
    assert_eq!(dots.len(), 1, "the dot stays");
}

#[test]
fn the_header_chip_opens_the_picker_and_sends_midi_output() {
    let (mut app, ctx) = rig(true);
    app.ui.header_width = 236.0;
    let shown = run(&mut app, &ctx, 0, 3, Vec::new());
    let chip = shown.iter().find(|(t, _)| t == "Synth OUT · Ch 2").expect("the chip").1;
    let click = |pos| {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
            egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
        ]
    };
    let shown = run(&mut app, &ctx, 3, 3, click(chip - vec2(20.0, 0.0)));
    let internal = shown.iter().find(|(t, _)| t == "Instrument (internal)").expect("the picker opened from the header").1;
    run(&mut app, &ctx, 6, 3, click(internal));
    let track = app.engine.session().tracks.iter().find(|t| t.name == "Lead").unwrap().id;
    assert!(app.engine.session().track(track).unwrap().midi_output.is_internal(), "the choice ran midi.output");
}

fn instrument_rig() -> (StudioApp, egui::Context) {
    let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
    let t = app.run("track.new", json!({"kind": "instrument", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap();
    app.run("midi.output", json!({"track": t, "port": {"backend": "fake", "name": "Synth OUT", "ordinal": 0, "id": ""}, "channel": 2})).unwrap();
    (app, egui::Context::default())
}

/// The last frame's text rects and chip dots (the dot is the only 4 px radius circle).
fn shapes(app: &mut StudioApp, ctx: &egui::Context, header_width: f32) -> (Vec<(String, Rect)>, Vec<Rect>) {
    app.ui.header_width = header_width;
    let mut last = (Vec::new(), Vec::new());
    for i in 0..3u32 {
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))),
            time: Some(f64::from(i) / 4.0),
            ..Default::default()
        };
        app.raw_input_hook(&mut raw);
        let mut out = ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        let mut texts = Vec::new();
        let mut dots = Vec::new();
        for s in &out.shapes {
            match &s.shape {
                egui::Shape::Text(t) => texts.push((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()))),
                egui::Shape::Circle(c) if c.radius == 4.0 => dots.push(Rect::from_center_size(c.center, vec2(8.0, 8.0))),
                _ => {}
            }
        }
        last = (texts, dots);
    }
    last
}

#[test]
fn the_chip_never_lands_on_the_subtitle() {
    for width in [236.0, 300.0, 358.0, 480.0] {
        let (mut app, ctx) = instrument_rig();
        let (texts, dots) = shapes(&mut app, &ctx, width);
        let subtitle = texts.iter().find(|(t, _)| t == "Macro Oscillator").unwrap_or_else(|| panic!("subtitle at {width}: {texts:?}")).1;
        for d in &dots {
            assert!(!d.intersects(subtitle), "dot {d:?} overlaps subtitle {subtitle:?} at {width}");
        }
        for (t, r) in texts.iter().filter(|(t, _)| t.contains("Synth OUT")) {
            assert!(!r.intersects(subtitle), "{t} {r:?} overlaps subtitle {subtitle:?} at {width}");
        }
        assert_eq!(dots.len(), 1, "the dot is drawn when it fits, at {width}");
    }
    // With no room even for the dot (the track three groups deep at the narrowest header, 236),
    // no chip shape is drawn at all.
    let (mut app, ctx) = instrument_rig();
    let keys = app.engine.session().tracks[0].id;
    let groups: Vec<transit_model::TrackId> = (0..3)
        .map(|k| {
            transit_model::TrackId(app.run("track.new", json!({"kind": "audio", "name": format!("G{k}")})).unwrap()["tracks"][0].as_u64().unwrap())
        })
        .collect();
    let mut s = app.engine.session().clone();
    for (k, g) in groups.iter().enumerate() {
        s.track_mut(*g).unwrap().kind = transit_model::TrackKind::Folder;
        s.track_mut(*g).unwrap().folder = k.checked_sub(1).map(|p| groups[p]);
    }
    s.track_mut(keys).unwrap().folder = Some(groups[2]);
    let moved = s.tracks.remove(s.track_index(keys).unwrap());
    s.tracks.push(moved);
    app.engine.replace_session(s);
    let (texts, dots) = shapes(&mut app, &ctx, 236.0);
    assert!(texts.iter().any(|(t, _)| t == "Macro Oscillator"), "the deep track is shown: {texts:?}");
    assert!(dots.is_empty(), "no room for the dot: {dots:?}");
}

#[test]
fn right_click_on_the_chip_opens_the_track_menu() {
    let (mut app, ctx) = rig(true);
    app.ui.header_width = 236.0;
    let shown = run(&mut app, &ctx, 0, 3, Vec::new());
    let chip = shown.iter().find(|(t, _)| t == "Synth OUT · Ch 2").expect("the chip").1 - vec2(20.0, 0.0);
    let right = vec![
        egui::Event::PointerMoved(chip),
        egui::Event::PointerButton { pos: chip, button: egui::PointerButton::Secondary, pressed: true, modifiers: egui::Modifiers::NONE },
        egui::Event::PointerButton { pos: chip, button: egui::PointerButton::Secondary, pressed: false, modifiers: egui::Modifiers::NONE },
    ];
    let shown = run(&mut app, &ctx, 3, 3, right);
    assert!(shown.iter().any(|(t, _)| t == "Delete Track"), "the track menu opened: {shown:?}");
    assert!(!shown.iter().any(|(t, _)| t == "Instrument (internal)"), "the picker did not open: {shown:?}");
}

#[test]
fn only_the_external_track_in_a_mixed_session_draws_a_chip() {
    let (mut app, ctx) = rig(true);
    app.run("track.new", json!({"kind": "midi", "name": "Pad"})).unwrap();
    app.ui.header_width = 300.0;
    let shown: Vec<String> = run(&mut app, &ctx, 0, 3, Vec::new()).into_iter().map(|(t, _)| t).collect();
    assert_eq!(shown.iter().filter(|t| t.contains("Synth OUT")).count(), 1, "{shown:?}");
    assert!(shown.iter().any(|t| t == "Pad"), "{shown:?}");
    let (_, dots) = shapes(&mut app, &ctx, 300.0);
    assert_eq!(dots.len(), 1, "the Internal header draws no dot");
}

#[test]
fn on_an_external_instrument_track_the_chip_popup_says_where_the_latency_is_set() {
    let (mut app, ctx) = instrument_rig();
    let t = app.engine.session().tracks.iter().find(|t| t.name == "Keys").unwrap().id;
    app.run(
        "instrument.external",
        json!({"track": t.0, "port": {"backend": "fake", "name": "Synth OUT", "ordinal": 0, "id": ""}, "channel": 2, "return": "In 1", "gain_db": 0.0}),
    )
    .unwrap();
    assert!(app.engine.session().track(t).unwrap().external_instrument().is_some());
    app.ui.header_width = 300.0;
    let shown = run(&mut app, &ctx, 0, 3, Vec::new());
    let chip = shown.iter().find(|(t, _)| t.contains("Synth OUT")).expect("the chip").1 - vec2(20.0, 0.0);
    let click = vec![
        egui::Event::PointerMoved(chip),
        egui::Event::PointerButton { pos: chip, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
        egui::Event::PointerButton { pos: chip, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
    ];
    let shown: Vec<String> = run(&mut app, &ctx, 3, 3, click).into_iter().map(|(t, _)| t).collect();
    assert!(shown.iter().any(|t| t == crate::midi_output::EXTERNAL_OFFSET), "{shown:?}");
    assert!(!shown.iter().any(|t| t.starts_with("Positive sends later")), "{shown:?}");
}
