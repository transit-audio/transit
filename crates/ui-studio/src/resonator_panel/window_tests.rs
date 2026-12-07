//! The Resonator's window (#778): the device window with its own title bar and footer, the old
//! generic panel gone, every parameter reachable from the editor and nothing else, every control
//! with a help entry, the Shaper and Modulation sections the family's (this instrument's collapse
//! keys, destination groups and formula), and a session with a Resonator unchanged by opening it.

use super::test_rig::{T, info, mid};
use super::window::window_size;
use egui::{Rect, pos2};
use serde_json::json;

#[test]
fn the_window_is_the_device_window_with_its_own_bar_and_footer() {
    let (t, tr) = T::open();
    let w = t.window(tr);
    assert!(w.macro_osc.is_none() && w.resonator.is_some(), "the Resonator's own record");
    assert!(w.addition.is_empty(), "the older panel's addition line is gone");
    let p = t.panel(tr);
    let win = p.window;
    // The A bar is the window's top, inside its 1 px edge.
    assert_eq!((p.title.bar[0], p.title.bar[1], p.title.bar[2]), (win[0] + 1.0, win[1] + 1.0, win[2] - 1.0));
    assert_eq!(w.title.rsplit(" · ").next(), Some("Resonator"));
    // The credit line is today's, exactly.
    assert_eq!(p.credit, "A port of Émilie Gillet's open-source resonator (MIT)");
    assert_eq!(w.credit, super::CREDIT);
    assert!(p.credit_rect[3] <= win[3] && p.credit_rect[1] >= win[3] - super::FOOTER_H, "the credit is in the footer");
    assert!(p.load.starts_with("Audio load "));
    assert!(win[2] - win[0] >= super::MIN_WIDTH, "{win:?}");
    // The title bar ghosts bypass on an instrument.
    assert!(!p.title.bypass_available, "an instrument has no bypass");
}

#[test]
fn the_editor_edits_exactly_the_instruments_parameters() {
    let (mut t, tr) = T::open();
    t.expand(tr);
    for _ in 0..16 {
        let add = t.in_view(tr, |p| p.add_route.unwrap());
        t.click(mid(add), 1);
    }
    let mut got: Vec<String> = t.window(tr).rows.iter().map(|r| r.param.clone()).collect();
    for n in [1, 2] {
        let id = format!("lfo{n}_sync");
        let sync = t.in_view(tr, |p| p.toggles.iter().find(|x| x.param == id).unwrap().toggle.rect);
        t.click(mid(sync), 1);
    }
    got.extend(t.window(tr).rows.iter().map(|r| r.param.clone()));
    got.sort();
    got.dedup();
    let mut want: Vec<String> = info().params.iter().map(|p| p.id.to_string()).collect();
    want.sort();
    // None missing, none extra: the editor's set is the instrument's parameter list.
    assert_eq!(got, want);
    assert_eq!(want.len(), 123);
    for p in info().params {
        assert!(super::help(p.id).is_some(), "{}: a help entry", p.id);
    }
    assert!(super::help("harmonics").is_none(), "negative control: not a Resonator parameter");
}

#[test]
fn the_old_generic_panel_is_not_reachable() {
    assert!(crate::panel::layout(super::RESONATOR).is_none(), "no generic layout");
    assert!(crate::device_editor::window::handles(super::RESONATOR));
    assert!(!crate::macro_osc_panel::handles(super::RESONATOR));
}

#[test]
fn opening_the_editor_leaves_the_session_and_the_sound_alone() {
    let mut t = T::new();
    let tr = t.instrument_track();
    // A session's values (a preset's worth) before the editor opens.
    for (id, v) in [("model", 4.0), ("structure", 37.0), ("polyphony", 1.0), ("mod1_source", 1.0), ("mod1_dest", 3.0), ("mod1_amount", 25.0)] {
        t.set(tr, id, v);
    }
    let before = t.app.engine.session().track(tr).unwrap().instrument.clone().unwrap().params;
    let undo = t.undo_len();
    t.open_card(0);
    t.frames(6);
    t.expand(tr);
    let after = t.app.engine.session().track(tr).unwrap().instrument.clone().unwrap().params;
    assert_eq!(before, after, "opening and drawing writes nothing");
    assert_eq!(t.undo_len(), undo);
}

#[test]
fn the_shaper_and_modulation_are_the_familys_with_the_resonators_keys_groups_and_formula() {
    let (mut t, tr) = T::open();
    let p = t.panel(tr);
    assert!(p.shaper_bar.is_some() && p.shaper_body.is_none(), "the Shaper is off: collapsed");
    assert!(p.modulation_bar.is_some() && p.modulation_body.is_none(), "no route: collapsed");
    // A route to Brightness opens Modulation, names its group Resonator and rings the knob.
    t.set(tr, "mod1_source", 10.0);
    t.set(tr, "mod1_dest", 3.0);
    t.set(tr, "mod1_amount", 40.0);
    let p = t.panel(tr);
    assert!(p.modulation_body.is_some(), "a route in use opens the section");
    let row = p.routes.iter().find(|r| r.row == 0).expect("the route's row");
    assert_eq!((row.texts[0].as_str(), row.texts[1].as_str()), ("Resonator", "Brightness"));
    assert_eq!(p.formula, "out = amount × curve(source) × via · per voice for the Shaper; once for the rest, Level and Pan included");
    assert!(p.knob("brightness").unwrap().knob.mod_deg.is_some(), "the routed knob draws its ring");
    assert!(p.knob("structure").unwrap().knob.mod_deg.is_none());
    // Collapsing writes the Resonator's own key, not the Macro Oscillator's.
    let b = t.in_view(tr, |p| p.shaper_bar.as_ref().unwrap().button);
    t.click(mid(b), 1);
    assert_eq!(t.app.ui.device_sections.get("resonator/shaper"), Some(&false));
    assert!(!t.app.ui.device_sections.contains_key("macro_oscillator/shaper"));
    // Every destination's group: Pitch, the four macros under Resonator, Output, Filter, LFOs.
    let groups: Vec<&str> = (1..15).map(|d| super::group_of(d).0).collect();
    assert_eq!(
        groups,
        [
            "Pitch",
            "Resonator",
            "Resonator",
            "Resonator",
            "Resonator",
            "Output",
            "Filter",
            "Filter",
            "Filter",
            "LFO 1",
            "LFO 2",
            "LFO 1",
            "LFO 2",
            "Output"
        ]
    );
    // The knobs' destinations are the instrument's: the macro slots carry the Resonator's names.
    for (param, name) in [("structure", "Structure"), ("brightness", "Brightness"), ("damping", "Damping"), ("position", "Position")] {
        let d = super::destination_of(param).unwrap();
        assert_eq!(transit_dsp::plugins::resonator::DESTINATIONS[d], name, "{param}");
    }
}

#[test]
fn the_window_is_content_sized_and_a_section_grows_it() {
    let (mut t, tr) = T::open();
    // A screen the open window fits on (on the rig's 900 the window stops at the screen and scrolls).
    t.screen = egui::vec2(1600.0, 2400.0);
    t.frames(2);
    let closed = t.panel(tr).window;
    t.set(tr, "shaper", 1.0);
    t.frames(2);
    let open = t.panel(tr).window;
    let row = crate::instrument_editor::shaper::row_h() + crate::tokens::layout::PANEL_GAP;
    assert!(((open[3] - open[1]) - (closed[3] - closed[1]) - row).abs() < 0.6, "{closed:?} -> {open:?}");
    // The size rule is the shared one with this panel's widths.
    let s = window_size(Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(1920.0, 1080.0)), 500.0);
    assert_eq!(s.x, super::DESIGN_WIDTH);
}

#[test]
fn every_factory_preset_sounds_on_a_fresh_instance() {
    let info = info();
    let factory = crate::presets::factory_for("resonator");
    assert_eq!(factory.len(), 6);
    let mut models: Vec<u32> = factory.iter().map(|(_, p)| p.params.get("model").copied().unwrap_or(-1.0) as u32).collect();
    models.sort_unstable();
    assert_eq!(models, [0, 1, 2, 3, 4, 5], "one preset per model");
    for (name, preset) in factory {
        let mut p = transit_dsp::create("resonator").unwrap();
        let sr = 48_000usize;
        p.prepare(sr as f32, 512, 2);
        for (id, v) in crate::presets::recall_values(info, &preset) {
            assert!(p.set_param(&id, v), "{name}: {id}");
        }
        for (i, key) in [48u8, 55, 60, 64].into_iter().enumerate() {
            p.note_on(i * 100, key, 100);
        }
        let mut io = vec![vec![0.0f32; 512]; 2];
        let mut sum = 0.0f64;
        for _ in 0..(sr / 512) {
            p.process(&mut io, 512);
            sum += io.iter().flatten().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>();
        }
        let rms = (sum / (sr / 512 * 1024) as f64).sqrt();
        assert!(rms > 0.005, "{name} is silent on a fresh instance (RMS {rms})");
        assert!(io.iter().flatten().all(|v| v.is_finite()));
    }
    let _ = json!({});
}
