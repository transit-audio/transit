//! The module's own sections (README, Device anatomy C):
//!
//! - **Resonator** (the hero row's right column; the FM Pair's `Filter · Motion`): Geometry,
//!   Brightness, Damping and Position at size L, each with its per-model label and sub-label
//!   ([`super::models`]; Chord Strings names its chord) and its ring when a route moves it, the
//!   header hint `Labels follow the model`.
//! - **Play** (Velocity, Tune, Bend) and **Output** (Space with its region sub-label and a scale
//!   mark at 175%, where the reverb freezes; Level) side by side at size M.
//! - **The exciter row** (four equal panels under the hero row): **Contour** with its region
//!   sub-label and the gate line beside it; **Bow** (Level, Timbre), **Blow** (Level with its region,
//!   Flow, Timbre; the hint `reed from 67%`) and **Strike** (Level with its region, Mallet with its
//!   strike model, Timbre; the Mallet's range map under them). The row keeps a sub-label line under
//!   every knob so the values align. On the FM Pair the three take its titles (`Pair`, `Osc 1`,
//!   `Osc 2`, each with the controls they were as a hint), its labels, and the ratio knobs print the
//!   quantized ratio; the reed hint and the range map go.

use super::models::{self, FM_PAIR, model_text};
use super::{GATE, GATE_FM, ModalVoiceLayout};
use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::help::Id;
use crate::instrument_editor::{CaptionRecord, Dev, knob_at_shown, knob_row, knob_row_with, marks, panel, section_hint, section_label};
use crate::theme::TOKENS;
use crate::tokens::{self, layout as space};
use crate::widgets::{knob, r4};
use egui::{Rect, Sense, Ui, pos2, vec2};

/// The header row of a section (the dense height), the gap under it and a tight panel's side inset.
const HEADER_H: f32 = space::DENSE_CONTROL_HEIGHT;
const LABEL_GAP: f32 = 10.0;
const TIGHT: f32 = 12.0;
/// The Resonator panel's header hint.
pub const HINT: &str = "Labels follow the model";
/// The gap between Contour's knob and the gate line.
const GATE_GAP: f32 = 12.0;
/// The gap above the range map, and its inset from the panel's sides.
const MAP_GAP: f32 = 8.0;
const MAP_INSET: f32 = tokens::SPACE[1];

/// The Resonator panel's height (the header, the gap, an L knob with its sub-label).
fn resonator_h() -> f32 {
    2.0 * space::PANEL_PADDING[0] + HEADER_H + LABEL_GAP + knob::cell_with(knob::Size::L, true).y
}

/// Play and Output's least height (Space carries a sub-label).
fn halves_h() -> f32 {
    2.0 * space::PANEL_PADDING[0] + HEADER_H + 8.0 + knob::cell_with(knob::Size::M, true).y
}

/// The right column's least height.
pub fn column_h() -> f32 {
    resonator_h() + space::PANEL_GAP + halves_h()
}

/// The exciter row's height: a header, an M knob with its sub-label line, the range map.
pub fn exciter_h() -> f32 {
    2.0 * space::PANEL_PADDING[0]
        + HEADER_H
        + 8.0
        + knob::cell_with(knob::Size::M, true).y
        + MAP_GAP
        + tokens::range_map::HEIGHT
        + tokens::range_map::MARK_OVERHANG
}

/// A section's title and hint, recorded by panel.
#[allow(clippy::too_many_arguments)]
fn header(ui: &Ui, dev: Dev, inner: Rect, name: &str, title: &str, hint: &str, help: Id, out: &mut ModalVoiceLayout) -> Rect {
    let head = Rect::from_min_size(inner.min, vec2(inner.width(), HEADER_H));
    let label = section_label(ui, Rect::from_min_size(head.min + vec2(0.0, 5.0), head.size()), title);
    out.titles.push((name.to_string(), title.to_string(), r4(label)));
    if !hint.is_empty() {
        section_hint(ui, head, label, hint, name, help, dev, &mut out.ins);
    }
    head
}

/// The hero row's right column: Resonator over Play and Output.
pub(crate) fn column(app: &mut StudioApp, ui: &mut Ui, dev: Dev, rect: Rect, lay: &mut EditorLayout, out: &mut ModalVoiceLayout) {
    let model = dev.index(app, "model").min(models::MODEL_TEXT.len() - 1);
    let text = model_text(model);
    // Resonator.
    let res = Rect::from_min_size(rect.min, vec2(rect.width(), resonator_h()));
    let inner = panel(ui, res, "resonator", &mut out.ins);
    let head = header(ui, dev, inner, "resonator", models::section_titles(model)[0].0, HINT, Id::ModalVoiceModel, out);
    let row = Rect::from_min_max(pos2(inner.min.x, head.max.y + LABEL_GAP), inner.max);
    let geometry_sub = models::geometry_sub(model, dev.value(app, "geometry"));
    let items = [
        ("geometry", text.labels[0], geometry_sub.as_str()),
        ("brightness", text.labels[1], text.subs[1]),
        ("damping", text.labels[2], text.subs[2]),
        ("position", text.labels[3], text.subs[3]),
    ];
    knob_row_with(app, ui, dev, row, &items, knob::Size::L, lay, &mut out.ins);
    // Play and Output.
    let y = res.max.y + space::PANEL_GAP;
    let half = (rect.width() - space::PANEL_GAP) / 2.0;
    let h = rect.max.y - y;
    for i in 0..2 {
        let r = Rect::from_min_size(pos2(rect.min.x + i as f32 * (half + space::PANEL_GAP), y), vec2(half, h));
        let name = if i == 0 { "play" } else { "output" };
        let inner = panel(ui, r, name, &mut out.ins);
        let inner = Rect::from_min_max(pos2(r.min.x + TIGHT, inner.min.y), pos2(r.max.x - TIGHT, inner.max.y));
        let head = header(ui, dev, inner, name, if i == 0 { "Play" } else { "Output" }, "", Id::ModalVoiceModel, out);
        let row = Rect::from_min_max(pos2(inner.min.x, head.max.y + 8.0), inner.max);
        if i == 0 {
            knob_row(app, ui, dev, row, &[("velocity", "Velocity"), ("tune", "Tune"), ("bend_range", "Bend")], knob::Size::M, lay, &mut out.ins);
        } else {
            let space_sub = models::space_region(dev.value(app, "space"));
            knob_row_with(app, ui, dev, row, &[("space", "Space", space_sub), ("level", "Level", "")], knob::Size::M, lay, &mut out.ins);
            if let (Some(k), Some(p)) = (out.ins.knob("space"), dev.param("space")) {
                let dial = egui::Rect::from_min_max(pos2(k.knob.dial[0], k.knob.dial[1]), pos2(k.knob.dial[2], k.knob.dial[3]));
                out.space_mark = marks::knob_mark(ui.painter(), dial, p.to_normalized(models::SPACE_FREEZE));
            }
        }
    }
}

/// The exciter row in `rect`; returns its height.
pub(crate) fn exciters(app: &mut StudioApp, ui: &mut Ui, dev: Dev, rect: Rect, lay: &mut EditorLayout, out: &mut ModalVoiceLayout) -> f32 {
    let model = dev.index(app, "model").min(models::MODEL_TEXT.len() - 1);
    let fm = model == FM_PAIR;
    let titles = models::section_titles(model);
    let labels = models::exciter_labels(model);
    let w = (rect.width() - 3.0 * space::PANEL_GAP) / 4.0;
    let cell = |i: usize| Rect::from_min_size(pos2(rect.min.x + i as f32 * (w + space::PANEL_GAP), rect.min.y), vec2(w, rect.height()));
    let inside = |r: Rect, inner: Rect| Rect::from_min_max(pos2(r.min.x + TIGHT, inner.min.y), pos2(r.max.x - TIGHT, inner.max.y));
    // Contour and the gate line.
    let r = cell(0);
    let inner = inside(r, panel(ui, r, "contour", &mut out.ins));
    let head = header(ui, dev, inner, "contour", "Contour", "", Id::ModalVoiceContour, out);
    let top = head.max.y + 8.0;
    let sub = models::contour_region(dev.value(app, "contour"));
    let kc = knob::cell_with(knob::Size::M, true);
    knob_at_shown(app, ui, dev, ("contour", "Contour", Some(sub)), None, knob::Size::M, pos2(inner.min.x, top), lay, &mut out.ins);
    let gate = if fm { GATE_FM } else { GATE };
    let gx = inner.min.x + kc.x + GATE_GAP;
    out.gate = gate_line(ui, dev, Rect::from_min_max(pos2(gx, top), pos2(inner.max.x, top + kc.y)), gate);
    // Bow, Blow and Strike.
    let level = dev.value(app, "blow_level");
    let strike = dev.value(app, "strike_level");
    let mallet = dev.value(app, "mallet");
    let groups: [(&str, &[(&str, usize)], Id); 3] = [
        ("bow", &[("bow_level", 0), ("bow_timbre", 1)], Id::ModalVoiceBowLevel),
        ("blow", &[("blow_level", 2), ("flow", 3), ("blow_timbre", 4)], Id::ModalVoiceBlowLevel),
        ("strike", &[("strike_level", 5), ("mallet", 6), ("strike_timbre", 7)], Id::ModalVoiceStrikeLevel),
    ];
    for (g, (name, params, help)) in groups.into_iter().enumerate() {
        let r = cell(g + 1);
        let inner = inside(r, panel(ui, r, name, &mut out.ins));
        let (title, aside) = titles[g + 1];
        let hint = if fm {
            aside
        } else if name == "blow" {
            models::BLOW_HINT
        } else {
            ""
        };
        let head = header(ui, dev, inner, name, title, hint, if fm { Id::ModalVoiceModel } else { help }, out);
        let row = Rect::from_min_max(pos2(inner.min.x, head.max.y + 8.0), pos2(inner.max.x, head.max.y + 8.0 + kc.y));
        let slot = row.width() / params.len() as f32;
        for (i, (id, l)) in params.iter().enumerate() {
            let sub = match (fm, *id) {
                (true, "bow_level") => "Osc 2",
                (false, "blow_level") => models::blow_region(level),
                (false, "strike_level") => models::strike_region(strike),
                (false, "mallet") => models::mallet_region(mallet),
                _ => "",
            };
            let shown = (fm && matches!(*id, "flow" | "mallet")).then(|| models::ratio_text(dev.value(app, id)));
            let x = row.min.x + slot * i as f32 + (slot - kc.x) / 2.0;
            knob_at_shown(app, ui, dev, (id, labels[*l], Some(sub)), shown.as_deref(), knob::Size::M, pos2(x, row.min.y), lay, &mut out.ins);
        }
        if name == "strike" {
            out.range_map = (!fm).then(|| {
                // The map spans the panel less 8 a side (the mockup's tight padding), wider than the knobs' inset.
                let at =
                    Rect::from_min_size(pos2(r.min.x + MAP_INSET, row.max.y + MAP_GAP), vec2(r.width() - 2.0 * MAP_INSET, tokens::range_map::HEIGHT));
                let value = dev.param("mallet").map_or(0.0, |p| p.to_normalized(mallet));
                marks::range_map(ui, at, &models::MALLET_ZONES, value, Id::ModalVoiceMallet, egui::Id::new(("modal_voice_map", dev.uid())))
            });
        }
    }
    rect.height()
}

/// The gate line beside Contour: `label.control` in `text.faint`, wrapped to `rect`'s width, with
/// the gate's help entry.
fn gate_line(ui: &Ui, dev: Dev, rect: Rect, text: &str) -> CaptionRecord {
    let p = ui.painter();
    let mut job = tokens::LABEL_CONTROL.job(p.ctx(), text, TOKENS.text_faint);
    job.wrap.max_width = rect.width().max(1.0);
    let galley = p.layout_job(job);
    let r = Rect::from_min_size(rect.min + vec2(0.0, 2.0), galley.size());
    let lines: Vec<(String, [f32; 4])> = galley.rows.iter().map(|row| (row.text(), r4(row.rect().translate(r.min.to_vec2())))).collect();
    p.galley(r.min, galley, TOKENS.text_faint);
    let resp = ui.interact(r, egui::Id::new(("modal_voice_gate", dev.uid())), Sense::hover());
    crate::help::hover(ui, &resp, Id::ModalVoiceGate);
    CaptionRecord { owner: "gate".to_string(), text: text.to_string(), rect: r4(r), lines }
}
