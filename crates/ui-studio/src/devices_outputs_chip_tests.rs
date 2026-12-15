//! The instrument card's outputs chip (ADR 0068 decision 7, issue #365): drawn only for a plug-in that
//! declares extra outputs, its text by how many are taken, a click opens the New Track from Output
//! list, and the replace-instrument dropdown no longer carries that entry. Every interface case runs
//! at 1.0, 1.5 and 2.0 pixels per point.

use crate::devices_outputs::outputs_chip_text;
use crate::tests::*;
use transit_dsp::OutputDesc;
use transit_model::Insert;

const PLUGIN: &str = "clap:org.soundcraft.test.multi-out";
const SCALES: [f32; 3] = [1.0, 1.5, 2.0];

fn declared(n: u32) -> Vec<OutputDesc> {
    (1..=n).map(|index| OutputDesc { index, id: Some(index + 1), name: format!("Out {index}"), channels: 2 }).collect()
}

struct Rig {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    t: TrackId,
}

impl Rig {
    /// A focused instrument track whose (test) plug-in declares `n` extra outputs, drawn at `ppp`.
    fn new(ppp: f32, n: u32) -> Self {
        let mut app = app();
        let t = new_track(&mut app, json!({"kind": "instrument", "name": "Drums"}));
        app.engine.session_mut().track_mut(t).unwrap().instrument = Some(Insert::new(PLUGIN));
        if n > 0 {
            app.engine.set_plugin_outputs(t, PLUGIN, declared(n));
        }
        app.ui.show_devices = true;
        app.focus(t);
        let ctx = egui::Context::default();
        let mut rig = Rig { app, ctx, time: 0.0, t };
        // The first frames settle the app's own scale; the case's scale is set after them.
        rig.frames(3);
        rig.ctx.set_pixels_per_point(ppp);
        rig.frames(4);
        assert_eq!(rig.ctx.pixels_per_point(), ppp);
        rig
    }

    fn frames(&mut self, n: usize) {
        frames(&mut self.app, &self.ctx, n, &mut self.time);
    }

    fn card(&self) -> crate::mixer::DeviceCard {
        self.app.mixer.devices.cards.iter().find(|c| c.slot.is_none()).cloned().expect("the instrument card")
    }

    fn rows(&self) -> Vec<crate::mixer::MenuItem> {
        self.app.mixer.devices.menu.iter().filter(|m| m.value.starts_with("output:")).cloned().collect()
    }

    fn open_list(&mut self) {
        let chip = self.card().outputs_chip;
        assert_ne!(chip, [0.0; 4], "a chip to click");
        click(&mut self.app, mid(chip));
        self.frames(6);
    }

    fn tracks(&self) -> usize {
        self.app.engine.session().tracks.len()
    }
}

#[test]
fn the_chip_text_by_state_and_number() {
    assert_eq!(outputs_chip_text(9, 0), "+9 outputs");
    assert_eq!(outputs_chip_text(1, 0), "+1 output");
    assert_eq!(outputs_chip_text(9, 3), "3 of 9 outputs");
    assert_eq!(outputs_chip_text(9, 1), "1 of 9 outputs");
    assert_eq!(outputs_chip_text(1, 1), "1 of 1 output");
}

#[test]
fn the_chip_reads_none_routed_then_how_many_are_taken() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 9);
        assert_eq!(r.card().outputs_text, "+9 outputs", "at {ppp}");
        r.app.new_track_from_output(r.t, 2).unwrap();
        r.frames(3);
        assert_eq!(r.card().outputs_text, "1 of 9 outputs", "at {ppp}");
        r.app.new_track_from_output(r.t, 3).unwrap();
        r.app.new_track_from_output(r.t, 4).unwrap();
        r.frames(3);
        assert_eq!(r.card().outputs_text, "3 of 9 outputs", "at {ppp}");
        let one = Rig::new(ppp, 1);
        assert_eq!(one.card().outputs_text, "+1 output", "at {ppp}");
    }
}

#[test]
fn a_single_output_instrument_has_no_chip() {
    for ppp in SCALES {
        let r = Rig::new(ppp, 0);
        let c = r.card();
        assert_eq!((c.outputs_chip, c.outputs_text.as_str()), ([0.0; 4], ""), "at {ppp}");
    }
}

#[test]
fn a_click_opens_the_list_and_a_row_makes_the_receiving_track() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 9);
        let tracks = r.tracks();
        r.open_list();
        let rows = r.rows();
        assert_eq!(rows.len(), 9, "one row per output at {ppp}");
        click(&mut r.app, mid(rows.iter().find(|m| m.value == "output:3").unwrap().rect));
        r.frames(6);
        assert_eq!(r.tracks(), tracks + 1, "at {ppp}");
        let taker = r.app.engine.session().tracks.last().cloned().unwrap();
        let from = taker.audio_from.expect("the new track is fed by the output");
        assert_eq!(from.output.number(), 3, "at {ppp}");
        assert_eq!(r.card().outputs_text, "1 of 9 outputs", "at {ppp}");
        // The taken output is disabled: the same row does nothing.
        r.open_list();
        let row = r.rows().into_iter().find(|m| m.value == "output:3").unwrap();
        click(&mut r.app, mid(row.rect));
        r.frames(6);
        assert_eq!(r.tracks(), tracks + 1, "a taken output makes no second track at {ppp}");
    }
}

/// The engine's undo history and the session's tracks: what a command leaves behind.
fn outcome(app: &mut StudioApp) -> (Value, Value) {
    let history = app.engine.execute("engine.history", &json!({})).unwrap();
    (history, serde_json::to_value(&app.engine.session().tracks).unwrap())
}

/// The control is a presentation of `track.new_from_output`: a pick leaves exactly what that
/// command run directly leaves (the same undo history and the same tracks), and opening the list
/// changes nothing until a row is picked.
#[test]
fn a_pick_from_the_list_is_track_new_from_output_and_opening_changes_nothing() {
    for ppp in SCALES {
        let mut picked = Rig::new(ppp, 9);
        let before = outcome(&mut picked.app);
        picked.open_list();
        assert_eq!(outcome(&mut picked.app), before, "opening the list changes nothing at {ppp}");
        let row = picked.rows().into_iter().find(|m| m.value == "output:5").expect("the row of output 5");
        click(&mut picked.app, mid(row.rect));
        picked.frames(6);
        let mut direct = Rig::new(ppp, 9);
        direct.app.run("track.new_from_output", json!({"track": direct.t.0, "output": 5})).unwrap();
        direct.frames(6);
        assert_ne!(outcome(&mut picked.app), before, "the pick made a track at {ppp}");
        assert_eq!(outcome(&mut picked.app), outcome(&mut direct.app), "the pick is the command at {ppp}");
    }
}

#[test]
fn the_replace_instrument_dropdown_is_only_instruments() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 9);
        let pick = r.card().pick_button;
        click(&mut r.app, mid(pick));
        r.frames(6);
        let menu = r.app.mixer.devices.menu.clone();
        assert!(menu.iter().any(|m| m.value == "sampler"), "the dropdown opened and lists instruments at {ppp}: {menu:?}");
        assert!(menu.iter().all(|m| !m.value.starts_with("output:")), "no output rows at {ppp}: {menu:?}");
        assert!(menu.iter().all(|m| !m.label.contains("New Track from Output")), "no submenu at {ppp}: {menu:?}");
    }
}

#[test]
fn the_chip_changes_nothing_about_the_card() {
    for ppp in SCALES {
        let with = Rig::new(ppp, 9).card();
        let without = Rig::new(ppp, 0).card();
        assert_eq!(with.rect, without.rect, "the card's rectangle at {ppp}");
        let (c, r) = (with.outputs_chip, with.rect);
        assert!(c[0] >= r[0] && c[2] <= r[2] && c[1] >= r[1] && c[3] <= r[3], "the chip {c:?} lies inside the card {r:?} at {ppp}");
        assert!(c[1] > with.pick_button[3], "the chip is under the name, at {ppp}");
        assert!(c[3] < r[3] - 26.0, "the chip clears the card's bottom row at {ppp}");
        assert!(c[1] > with.editor_button[3] || c[3] < with.editor_button[1], "the chip clears Open editor at {ppp}");
    }
}
