//! The Modal Voice's window (#778): the device window with its own title bar and footer (the credit
//! and the rate line), the old generic panel gone, every parameter reachable from the editor and
//! nothing else, every control with a help entry, the Shaper and Modulation sections the family's
//! (this instrument's collapse keys, destination groups and formula), a session unchanged by
//! opening it, its place in the instrument picker and its factory presets.

use super::test_rig::{T, info, mid};
use super::window::window_size;
use egui::{Rect, pos2};

#[test]
fn the_window_is_the_device_window_with_its_own_bar_and_footer() {
    let (t, tr) = T::open();
    let w = t.window(tr);
    assert!(w.macro_osc.is_none() && w.resonator.is_none() && w.modal_voice.is_some(), "the Modal Voice's own record");
    assert!(w.addition.is_empty(), "the older panel's addition line is gone");
    let p = t.panel(tr).ins;
    let win = p.window;
    // The A bar is the window's top, inside its 1 px edge.
    assert_eq!((p.title.bar[0], p.title.bar[1], p.title.bar[2]), (win[0] + 1.0, win[1] + 1.0, win[2] - 1.0));
    assert_eq!(w.title.rsplit(" · ").next(), Some("Modal Voice"));
    // The credit line is today's, exactly, with the original module's author.
    assert_eq!(p.credit, "A port of Émilie Gillet's open-source modal synthesizer (MIT)");
    assert_eq!(w.credit, super::CREDIT);
    assert!(p.credit_rect[3] <= win[3] && p.credit_rect[1] >= win[3] - super::FOOTER_H, "the credit is in the footer");
    // The rate line sits in the footer between the credit and the load readout.
    let rate = p.notes.iter().find(|n| n.0 == super::RATE).expect("the rate line").1;
    assert!(rate[1] >= win[3] - super::FOOTER_H && rate[0] > p.credit_rect[2], "{rate:?}");
    assert_eq!(t.painted(super::RATE).0, 1);
    assert!(p.load.starts_with("Audio load "));
    assert!(win[2] - win[0] >= super::MIN_WIDTH, "{win:?}");
    assert!(!p.title.bypass_available, "an instrument has no bypass");
}

#[test]
fn the_editor_edits_exactly_the_instruments_parameters() {
    let (mut t, tr) = T::open();
    t.expand(tr);
    for _ in 0..16 {
        let add = t.in_view(tr, |p| p.ins.add_route.unwrap());
        t.click(mid(add), 1);
    }
    let mut got: Vec<String> = t.window(tr).rows.iter().map(|r| r.param.clone()).collect();
    for n in [1, 2] {
        let id = format!("lfo{n}_sync");
        let sync = t.in_view(tr, |p| p.ins.toggles.iter().find(|x| x.param == id).unwrap().toggle.rect);
        t.click(mid(sync), 1);
    }
    got.extend(t.window(tr).rows.iter().map(|r| r.param.clone()));
    got.sort();
    got.dedup();
    let mut want: Vec<String> = info().params.iter().map(|p| p.id.to_string()).collect();
    want.sort();
    // None missing, none extra: the editor's set is the instrument's parameter list.
    assert_eq!(got, want);
    assert_eq!(want.len(), 130);
    for p in info().params {
        assert!(super::help(p.id).is_some(), "{}: a help entry", p.id);
    }
    assert!(super::help("structure").is_none(), "negative control: not a Modal Voice parameter");
}

#[test]
fn every_parameter_keeps_its_control_on_the_fm_pair() {
    // The FM Pair gives the knobs other roles; none disappears.
    let (mut t, tr) = T::open();
    t.set(tr, "model", super::models::FM_PAIR as f32);
    let rows: Vec<String> = t.window(tr).rows.iter().map(|r| r.param.clone()).collect();
    for id in ["contour", "bow_level", "bow_timbre", "blow_level", "flow", "blow_timbre", "strike_level", "mallet", "strike_timbre"] {
        assert!(rows.iter().any(|r| r == id), "{id} on the FM Pair");
    }
    for id in ["geometry", "brightness", "damping", "position", "space", "velocity", "level", "tune", "bend_range", "model"] {
        assert!(rows.iter().any(|r| r == id), "{id} on the FM Pair");
    }
}

#[test]
fn the_old_generic_panel_is_not_reachable() {
    assert!(crate::panel::layout(super::MODAL_VOICE).is_none(), "no generic layout");
    assert!(crate::device_editor::window::handles(super::MODAL_VOICE));
    assert!(!crate::macro_osc_panel::handles(super::MODAL_VOICE));
    assert!(!crate::resonator_panel::handles(super::MODAL_VOICE));
}

#[test]
fn opening_the_editor_leaves_the_session_and_the_sound_alone() {
    let mut t = T::new();
    let tr = t.instrument_track();
    for (id, v) in [("model", 2.0), ("geometry", 37.0), ("mallet", 70.0), ("mod1_source", 1.0), ("mod1_dest", 3.0), ("mod1_amount", 25.0)] {
        t.set(tr, id, v);
    }
    let before = t.app.engine.session().track(tr).unwrap().instrument.clone().unwrap().params;
    let undo = t.undo_len();
    t.open_card(0);
    t.frames(6);
    t.expand(tr);
    t.set(tr, "model", 3.0);
    t.set(tr, "model", 2.0);
    let undo_after = t.undo_len();
    let after = t.app.engine.session().track(tr).unwrap().instrument.clone().unwrap().params;
    assert_eq!(before, after, "opening and drawing (on every model) writes nothing");
    assert_eq!(undo_after, undo + 2, "only the two model changes the test made");
}

#[test]
fn the_shaper_and_modulation_are_the_familys_with_the_modal_voices_keys_groups_and_formula() {
    let (mut t, tr) = T::open();
    let p = t.panel(tr).ins;
    assert!(p.shaper_bar.is_some() && p.shaper_body.is_none(), "the Shaper is off: collapsed");
    assert!(p.modulation_bar.is_some() && p.modulation_body.is_none(), "no route: collapsed");
    // A route to Brightness opens Modulation, names its group Resonator and rings the knob.
    t.set(tr, "mod1_source", 10.0);
    t.set(tr, "mod1_dest", 3.0);
    t.set(tr, "mod1_amount", 40.0);
    let p = t.panel(tr).ins;
    assert!(p.modulation_body.is_some(), "a route in use opens the section");
    let row = p.routes.iter().find(|r| r.row == 0).expect("the route's row");
    assert_eq!((row.texts[0].as_str(), row.texts[1].as_str()), ("Resonator", "Brightness"));
    assert_eq!(p.formula, "out = amount × curve(source) × via · once for the whole instrument");
    assert!(p.knob("brightness").unwrap().knob.mod_deg.is_some(), "the routed knob draws its ring");
    assert!(p.knob("geometry").unwrap().knob.mod_deg.is_none());
    // A route to the bow rings Bow Level under Exciter.
    t.set(tr, "mod2_source", 10.0);
    t.set(tr, "mod2_dest", 16.0);
    t.set(tr, "mod2_amount", 30.0);
    let p = t.panel(tr).ins;
    let row = p.routes.iter().find(|r| r.row == 1).expect("the second route");
    assert_eq!((row.texts[0].as_str(), row.texts[1].as_str()), ("Exciter", "Bow"));
    assert!(p.knob("bow_level").unwrap().knob.mod_deg.is_some());
    assert!(p.knob("bow_timbre").unwrap().knob.mod_deg.is_none());
    // Collapsing writes the Modal Voice's own key.
    let b = t.in_view(tr, |p| p.ins.shaper_bar.as_ref().unwrap().button);
    t.click(mid(b), 1);
    assert_eq!(t.app.ui.device_sections.get("modal_voice/shaper"), Some(&false));
    assert!(!t.app.ui.device_sections.contains_key("macro_oscillator/shaper"));
    // Every destination's group: Pitch, the resonator's four, Output, Filter, LFOs, Exciter.
    let groups: Vec<&str> = (1..18).map(|d| super::group_of(d).0).collect();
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
            "Output",
            "Exciter",
            "Exciter",
            "Exciter"
        ]
    );
    // The knobs' destinations are the instrument's: each slot carries its knob's name.
    for (param, name) in [
        ("geometry", "Geometry"),
        ("brightness", "Brightness"),
        ("damping", "Damping"),
        ("position", "Position"),
        ("bow_level", "Bow"),
        ("blow_level", "Blow"),
        ("tune", "Pitch"),
        ("level", "Level"),
    ] {
        let d = super::destination_of(param).unwrap();
        assert_eq!(transit_dsp::plugins::modal_voice::DESTINATIONS[d], name, "{param}");
    }
    // The strength and the pan have no knob.
    assert!(super::destination_of("velocity").is_none() && super::destination_of("space").is_none());
}

#[test]
fn the_window_is_content_sized_and_a_section_grows_it() {
    let (mut t, tr) = T::open();
    t.screen = egui::vec2(1600.0, 2400.0);
    t.frames(2);
    let closed = t.panel(tr).ins.window;
    t.set(tr, "shaper", 1.0);
    t.frames(2);
    let open = t.panel(tr).ins.window;
    let row = crate::instrument_editor::shaper::row_h() + crate::tokens::layout::PANEL_GAP;
    assert!(((open[3] - open[1]) - (closed[3] - closed[1]) - row).abs() < 0.6, "{closed:?} -> {open:?}");
    let s = window_size(Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(1920.0, 1080.0)), 500.0);
    assert_eq!(s.x, super::DESIGN_WIDTH);
}

#[test]
fn the_modal_voice_is_an_instrument_after_the_texture_synth() {
    let mut t = T::new();
    let picker = t.app.builtin_plugins();
    let at = |id: &str| picker.iter().position(|p| p.id == id);
    assert!(picker.iter().any(|p| p.id == "modal_voice" && p.name == "Modal Voice" && p.instrument), "an instrument in the picker");
    assert_eq!(at("modal_voice"), at("texture_synth").map(|i| i + 1), "listed after the Texture Synth");
    assert_eq!(transit_model::DEFAULT_INSTRUMENT, "macro_oscillator", "the Macro Oscillator stays the default");
}

/// Every factory preset sounds on a fresh instance (recalled before the first block, a note held
/// for the second), and the presets cover the three resonator models (kept from the older panel's
/// tests).
#[test]
fn every_factory_preset_sounds_on_a_fresh_instance() {
    let info = info();
    let factory = crate::presets::factory_for("modal_voice");
    assert_eq!(factory.len(), 6);
    let mut models: Vec<u32> = factory.iter().map(|(_, p)| p.params.get("model").copied().unwrap_or(0.0) as u32).collect();
    models.sort_unstable();
    models.dedup();
    assert_eq!(models, [0, 1, 2], "the presets cover the modal, string and chord-string models");
    for (name, preset) in factory {
        let mut p = transit_dsp::create("modal_voice").unwrap();
        let sr = 48_000usize;
        p.prepare(sr as f32, 512, 2);
        for (id, v) in crate::presets::recall_values(info, &preset) {
            assert!(p.set_param(&id, v), "{name}: {id}");
        }
        p.note_on(0, 57, 100);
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
}
