//! The hero row's Model panel (README, Device anatomy B): the model card, the strike well with its
//! partials, the Brightness/Damping pad, the model picker and the two lines on strums and rate.
//!
//! - **Model card:** `MODEL`, the model's name and its one-line description ([`super::models`]).
//! - **Strike well** (the family's strike well, `instrument_editor::strike_well`): one strike at
//!   C3, rendered from the current parameters by an instrument of its own off the audio thread
//!   ([`super::strike`]), never the played output. Readouts `STRIKE · <model>` (with the chord's
//!   name on Chord Strings) on the left, the note and the window on the right.
//! - **Pad:** the family's XY pad on Brightness (across) and Damping (up), the same parameters as
//!   their knobs, with the routes to them as trails; B and D print below.
//! - **Model picker:** the six models in one row (the columns follow the model count, no group
//!   column), numbered in the firmware's order, the short names from [`super::models`] and the full
//!   name as the tooltip.
//! - **Lines:** how strums work and the rate, in `label.control` and `text.faint`, each with its
//!   help entry.

use super::models::{self, model_text};
use super::strike;
use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::help::Id;
use crate::instrument_editor::hero::{self as shared, PAD, PAD_READOUT, PadSpec, PickerSpec};
use crate::instrument_editor::{Dev, InstrumentLayout, panel, section_label, strike_well};
use crate::theme::TOKENS;
use crate::tokens::{self, layout as space};
use crate::widgets::{self, r4};
use egui::{Align2, Rect, Sense, Ui, pos2, vec2};
use transit_dsp::plugins::macro_osc::matrix::dst;

const HEADER_H: f32 = 26.0;
/// A line under the picker, and the gap between the two.
const LINE_H: f32 = 16.0;
const LINE_GAP: f32 = 2.0;

/// The display row: the strike well (the pad's column is shorter, centered beside it).
pub fn display_h() -> f32 {
    strike_well::height().max(PAD + 6.0 + PAD_READOUT)
}

/// The Model panel's height.
pub fn height() -> f32 {
    space::PANEL_PADDING[0]
        + HEADER_H
        + space::PANEL_GAP
        + display_h()
        + space::PANEL_GAP
        + shared::picker_height(models::MODEL_TEXT.len())
        + space::PANEL_GAP
        + 2.0 * LINE_H
        + LINE_GAP
        + space::PANEL_PADDING[0]
}

pub(crate) fn show(app: &mut StudioApp, ui: &mut Ui, dev: Dev, rect: Rect, lay: &mut EditorLayout, out: &mut InstrumentLayout) {
    let t = &TOKENS;
    let inner = panel(ui, rect, "model", out);
    out.hero.panel = r4(rect);
    let label = section_label(ui, Rect::from_min_size(inner.min + vec2(0.0, 6.0), vec2(inner.width(), HEADER_H)), "Model");
    let model = dev.index(app, "model").min(models::MODEL_TEXT.len() - 1);
    let text = model_text(model);
    out.hero.model_name = text.name.to_string();
    let r = widgets::role_text(ui.painter(), &tokens::LABEL_HERO, text.name, t.text, Align2::LEFT_CENTER, pos2(label.max.x + 10.0, label.center().y));
    out.hero.model_rect = r4(r);
    out.hero.model_desc = text.description.to_string();
    let dx = r.max.x + 14.0;
    let clip =
        ui.painter().with_clip_rect(Rect::from_min_max(pos2(dx, label.min.y), pos2(inner.max.x, label.max.y)).intersect(ui.painter().clip_rect()));
    let d = widgets::role_text(&clip, &tokens::LABEL_CONTROL, text.description, t.text_muted, Align2::LEFT_CENTER, pos2(dx, label.center().y));
    out.hero.model_desc_rect = r4(d);
    let y = inner.min.y + HEADER_H + space::PANEL_GAP;
    let dh = display_h();
    let pad_x = inner.max.x - PAD;
    well(app, ui, dev, Rect::from_min_max(pos2(inner.min.x, y), pos2(pad_x - space::PANEL_GAP, y + dh)), model, out);
    let pad_y = y + (dh - (PAD + 6.0 + PAD_READOUT)) / 2.0;
    let spec = PadSpec {
        params: ["brightness", "damping"],
        dests: [dst::TIMBRE, dst::MORPH],
        labels: ["BRIGHTNESS →".to_string(), "↑ DAMPING".to_string()],
        letters: ["B", "D"],
        help: Id::ResonatorPad,
        salt: "resonator_pad",
    };
    shared::pad(app, ui, dev, Rect::from_min_size(pos2(pad_x, pad_y), vec2(PAD, PAD)), spec, out);
    let py = y + dh + space::PANEL_GAP;
    let picker =
        PickerSpec { count: models::MODEL_TEXT.len(), names: models::picker_name, groups: &[], help: Id::ResonatorModel, salt: "resonator_picker" };
    let ph = shared::picker_height(models::MODEL_TEXT.len());
    shared::picker(app, ui, dev, Rect::from_min_max(pos2(inner.min.x, py), pos2(inner.max.x, py + ph)), model, &picker, lay, out);
    // The lines on strums and rate.
    let mut ly = py + ph + space::PANEL_GAP;
    for (line, id) in [(super::STRUMS, Id::ResonatorStrums), (super::RATE, Id::ResonatorRate)] {
        let r =
            widgets::role_text(ui.painter(), &tokens::LABEL_CONTROL, line, t.text_faint, Align2::LEFT_CENTER, pos2(inner.min.x, ly + LINE_H / 2.0));
        let resp = ui.interact(r, egui::Id::new(("resonator_line", dev.uid(), line)), Sense::hover());
        crate::help::hover(ui, &resp, id);
        out.notes.push((line.to_string(), r4(r)));
        ly += LINE_H + LINE_GAP;
    }
}

/// The strike well: the last render of the current parameters, its readouts.
fn well(app: &mut StudioApp, ui: &mut Ui, dev: Dev, rect: Rect, model: usize, out: &mut InstrumentLayout) {
    let req = strike::request(app, dev);
    let shown = app.builtin_editor.devices.strike.show(ui.ctx(), dev.uid(), req).cloned();
    let readout = strike::readout(app, dev, model);
    let right = strike::right_readout(app, shown.as_ref());
    let empty = transit_dsp::plugins::resonator::preview::Strike {
        window_s: 1,
        ring_s: None,
        peak: 0.0,
        columns: Vec::new(),
        partials: Vec::new(),
        complete: false,
    };
    let s = shown.as_ref().unwrap_or(&empty);
    let w = strike_well::StrikeWell {
        readout: &readout,
        right: &right,
        window_s: s.window_s,
        columns: &s.columns,
        peak: s.peak,
        partials: &s.partials,
        help: Id::ResonatorStrikeWell,
    };
    strike_well::show(ui, egui::Id::new(("resonator_strike", dev.uid())), rect, &w, out);
    out.hero.readout = readout;
    out.hero.scope = r4(rect);
}
