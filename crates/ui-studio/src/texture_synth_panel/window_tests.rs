//! The Texture Synth's window (#778): the device window with its own title bar and footer (the
//! credit, the notes and rate lines, the load), the old generic panel gone, every parameter
//! reachable from the editor and nothing else, every control with a help entry, the Shaper and
//! Modulation sections the family's (this instrument's collapse keys, destination groups and
//! formula), and a session with a Texture Synth unchanged by opening it.

use super::test_rig::{T, info, mid};
use super::window::window_size;
use egui::{Rect, pos2};
use serde_json::json;

#[test]
fn closing_the_editor_drops_the_displays_kept_data() {
    let (mut t, tr) = T::open();
    let uid = t.window(tr).uid;
    assert!(super::wells::kept(&t.ctx, uid), "an open editor keeps the data its displays drew");
    t.frames(2);
    assert!(super::wells::kept(&t.ctx, uid), "it stays while the editor is open");
    t.run("window.close_editors", json!({}));
    t.frames(2);
    assert!(t.app.builtin_editor.windows.is_empty(), "the editor closed");
    assert!(!super::wells::kept(&t.ctx, uid), "its data went with it");
    // Reopening draws it afresh.
    t.open_card(0);
    assert!(super::wells::kept(&t.ctx, uid));
}

#[test]
fn the_window_is_the_device_window_with_its_own_bar_and_footer() {
    let (t, tr) = T::open();
    let w = t.window(tr);
    assert!(w.macro_osc.is_none() && w.resonator.is_none() && w.texture_synth.is_some(), "the Texture Synth's own record");
    assert!(w.addition.is_empty(), "the older panel's addition line is gone");
    let p = t.panel(tr);
    let win = p.base.window;
    assert_eq!((p.base.title.bar[0], p.base.title.bar[1], p.base.title.bar[2]), (win[0] + 1.0, win[1] + 1.0, win[2] - 1.0));
    assert_eq!(w.title.rsplit(" · ").next(), Some("Texture Synth"));
    // The credit line is today's, exactly, and carries the original module's author.
    assert_eq!(p.base.credit, "A port of the synth in Émilie Gillet's open-source texture synthesizer (MIT)");
    assert_eq!(w.credit, super::CREDIT);
    assert!(p.base.credit_rect[3] <= win[3] && p.base.credit_rect[1] >= win[3] - super::FOOTER_H, "the credit is in the footer");
    assert!(p.base.load.starts_with("Audio load "));
    // The notes and rate lines are today's, in the footer, after the credit.
    let lines: Vec<&str> = p.footer_lines.iter().map(|l| l.0.as_str()).collect();
    assert_eq!(lines, [super::NOTES, super::RATE]);
    assert_eq!(super::NOTES, "One pitch at a time: a key holds the seed gate, grains play out after it ·");
    assert_eq!(super::RATE, "Runs at 48 kHz in 12-frame blocks, converted at other session rates");
    for (_, r) in &p.footer_lines {
        assert!(r[1] >= win[3] - super::FOOTER_H && r[3] <= win[3], "{r:?} in the footer");
        assert!(r[0] > p.base.credit_rect[2], "after the credit");
    }
    assert!(win[2] - win[0] >= super::MIN_WIDTH, "{win:?}");
    assert!(!p.base.title.bypass_available, "an instrument has no bypass");
}

#[test]
fn the_editor_edits_exactly_the_instruments_parameters() {
    let (mut t, tr) = T::open();
    t.expand(tr);
    for _ in 0..16 {
        let add = t.in_view(tr, |p| p.base.add_route.unwrap());
        t.click(mid(add), 1);
    }
    let mut got: Vec<String> = t.window(tr).rows.iter().map(|r| r.param.clone()).collect();
    for n in [1, 2] {
        let id = format!("lfo{n}_sync");
        let sync = t.in_view(tr, |p| p.base.toggles.iter().find(|x| x.param == id).unwrap().toggle.rect);
        t.click(mid(sync), 1);
    }
    got.extend(t.window(tr).rows.iter().map(|r| r.param.clone()));
    got.sort();
    got.dedup();
    let mut want: Vec<String> = info().params.iter().map(|p| p.id.to_string()).collect();
    want.sort();
    // None missing, none extra: the editor's set is the instrument's parameter list.
    assert_eq!(got, want);
    assert_eq!(want.len(), 131);
    for p in info().params {
        assert!(super::help(p.id).is_some(), "{}: a help entry", p.id);
    }
    assert!(super::help("harmonics").is_none(), "negative control: not a Texture Synth parameter");
}

#[test]
fn the_old_generic_panel_is_not_reachable() {
    assert!(crate::panel::layout(super::TEXTURE_SYNTH).is_none(), "no generic layout");
    assert!(crate::device_editor::window::handles(super::TEXTURE_SYNTH));
    assert!(!crate::macro_osc_panel::handles(super::TEXTURE_SYNTH) && !crate::resonator_panel::handles(super::TEXTURE_SYNTH));
}

#[test]
fn opening_the_editor_leaves_the_session_and_the_sound_alone() {
    let mut t = T::new();
    let tr = t.instrument_track();
    // A fresh instance keeps every default (Bank's, bank 3's center, among them) through opening the
    // editor.
    let fresh = t.app.engine.session().track(tr).unwrap().instrument.clone().unwrap().params;
    let undo = t.undo_len();
    t.open_card(0);
    t.frames(6);
    t.expand(tr);
    assert_eq!(t.app.engine.session().track(tr).unwrap().instrument.clone().unwrap().params, fresh, "opening and drawing writes nothing");
    assert_eq!(t.undo_len(), undo);
    assert_eq!(t.param(tr, "feedback"), super::text::bank_center(2), "Bank's default is unchanged");
    assert_eq!(info().param("feedback").unwrap().default, super::text::bank_center(2));
    // A session's values (a preset's worth) are left alone too.
    for (id, v) in [("feedback", 54.0), ("density", 70.0), ("seed_latch", 1.0), ("freeze", 1.0), ("mod1_source", 1.0), ("mod1_dest", 15.0)] {
        t.set(tr, id, v);
    }
    let before = t.app.engine.session().track(tr).unwrap().instrument.clone().unwrap().params;
    let undo = t.undo_len();
    t.frames(6);
    assert_eq!(t.app.engine.session().track(tr).unwrap().instrument.clone().unwrap().params, before);
    assert_eq!(t.undo_len(), undo);
}

#[test]
fn the_shaper_and_modulation_are_the_familys_with_the_texture_synths_keys_groups_and_formula() {
    let (mut t, tr) = T::open();
    let p = t.panel(tr);
    assert!(p.base.shaper_bar.is_some() && p.base.shaper_body.is_none(), "the Shaper is off: collapsed");
    assert!(p.base.modulation_bar.is_some() && p.base.modulation_body.is_none(), "no route: collapsed");
    // A route to Density opens Modulation, names its group Play and rings the knob.
    t.set(tr, "mod1_source", 10.0);
    t.set(tr, "mod1_dest", 5.0);
    t.set(tr, "mod1_amount", 40.0);
    let p = t.panel(tr);
    assert!(p.base.modulation_body.is_some(), "a route in use opens the section");
    let row = p.base.routes.iter().find(|r| r.row == 0).expect("the route's row");
    assert_eq!((row.texts[0].as_str(), row.texts[1].as_str()), ("Play", "Density"));
    assert_eq!(p.base.formula, "out = amount × curve(source) × via");
    assert!(p.base.knob("density").unwrap().knob.mod_deg.is_some(), "the routed knob draws its ring");
    assert!(p.base.knob("time").unwrap().knob.mod_deg.is_none());
    // Collapsing writes the Texture Synth's own key, not the Macro Oscillator's.
    let b = t.in_view(tr, |p| p.base.shaper_bar.as_ref().unwrap().button);
    t.click(mid(b), 1);
    assert_eq!(t.app.ui.device_sections.get("texture_synth/shaper"), Some(&false));
    assert!(!t.app.ui.device_sections.contains_key("macro_oscillator/shaper"));
    // Every destination's group, as the mockup notes group them.
    let groups: Vec<&str> = (1..18).map(|d| super::group_of(d).0).collect();
    assert_eq!(
        groups,
        [
            "Grains", "Grains", "Grains", "Grains", "Play", "Output", "Filter", "Filter", "Filter", "LFO 1", "LFO 2", "LFO 1", "LFO 2", "Output",
            "Cloud", "Output", "Output"
        ]
    );
    // The controls' destinations are the instrument's: each slot carries its control's name.
    for (param, name) in [
        ("pitch", "Pitch"),
        ("time", "Time"),
        ("size", "Size"),
        ("shape", "Shape"),
        ("density", "Density"),
        ("level", "Level"),
        ("feedback", "Bank"),
        ("dry_wet", "Dry/Wet"),
        ("reverb", "Reverb"),
    ] {
        let d = super::destination_of(param).unwrap();
        assert_eq!(transit_dsp::plugins::texture_synth::DESTINATIONS[d], name, "{param}");
    }
    assert!(super::destination_of("velocity").is_none(), "negative control: no destination moves Velocity");
}

#[test]
fn the_window_is_content_sized_and_a_section_grows_it() {
    let (mut t, tr) = T::open();
    t.screen = egui::vec2(1600.0, 2400.0);
    t.frames(2);
    let closed = t.panel(tr).base.window;
    t.set(tr, "shaper", 1.0);
    t.frames(2);
    let open = t.panel(tr).base.window;
    let row = crate::instrument_editor::shaper::row_h() + crate::tokens::layout::PANEL_GAP;
    assert!(((open[3] - open[1]) - (closed[3] - closed[1]) - row).abs() < 0.6, "{closed:?} -> {open:?}");
    let s = window_size(Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(1920.0, 1080.0)), 500.0);
    assert_eq!(s.x, super::DESIGN_WIDTH);
}

/// Every factory preset sounds on a fresh instance (recalled before the first block, a phrase of
/// held notes played), the frozen cloud included (kept from the older panel's tests).
#[test]
fn every_factory_preset_sounds_on_a_fresh_instance() {
    let info = info();
    let factory = crate::presets::factory_for("texture_synth");
    let names: Vec<&str> = factory.iter().map(|(n, _)| *n).collect();
    assert_eq!(names, ["Grain Pad", "Grain Pulse", "Frozen Cloud", "Tape Keys"]);
    assert_eq!(factory[2].1.params.get("freeze"), Some(&1.0), "the frozen cloud starts frozen");
    for (name, preset) in factory {
        let mut p = transit_dsp::create("texture_synth").unwrap();
        let sr = 48_000usize;
        p.prepare(sr as f32, 512, 2);
        for (id, v) in crate::presets::recall_values(info, &preset) {
            assert!(p.set_param(&id, v), "{name}: {id}");
        }
        let mut io = vec![vec![0.0f32; 512]; 2];
        let mut sum = 0.0f64;
        let mut count = 0usize;
        for b in 0..(sr / 512) {
            match b {
                0 => p.note_on(0, 57, 100),
                30 => p.note_on(10, 64, 100),
                60 => {
                    p.note_off(0, 64);
                    p.note_off(0, 57);
                }
                70 => p.note_on(0, 60, 100),
                _ => {}
            }
            p.process(&mut io, 512);
            sum += io.iter().flatten().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>();
            count += 1024;
        }
        let rms = (sum / count as f64).sqrt();
        assert!(rms > 0.005, "{name} is silent on a fresh instance (RMS {rms})");
        assert!(io.iter().flatten().all(|v| v.is_finite()));
    }
}

#[test]
fn the_texture_synth_is_an_instrument_beside_the_resonator() {
    // Kept from the older panel's tests: the picker order and the default instrument.
    let mut t = T::new();
    let picker = t.app.builtin_plugins();
    let at = |id: &str| picker.iter().position(|p| p.id == id);
    assert!(picker.iter().any(|p| p.id == "texture_synth" && p.name == "Texture Synth" && p.instrument), "an instrument in the picker");
    assert_eq!(at("texture_synth"), at("resonator").map(|i| i + 1), "listed after the Resonator");
    assert_eq!(transit_model::DEFAULT_INSTRUMENT, "macro_oscillator", "the Macro Oscillator stays the default");
}
