//! The module's own sections (README, Device anatomy C; the hero row's right column):
//!
//! - **Resonator:** the body that rings. Tonic in the header (the note the sympathetic strings drone
//!   on; it does not move the played pitch, so it is not under Pitch) as a mono dropdown, then the
//!   four macros at size L, each with its per-model sub-label ([`super::models`]) and its ring when
//!   a route moves it.
//! - **Strike** (Accent, with the header hint `Soft notes darker`) and **Pitch** (Tune, Bend)
//!   side by side at size M.
//! - **Output:** Spread and Level, the divider, then Voices as a segmented `1 2 4` and under it the
//!   caption that says what the count does to the two sides (derived from `polyphony`), wrapped to
//!   the column's width.

use super::models::model_text;
use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::device_editor::{Lead, dropdown};
use crate::instrument_editor::{self, Dev, InstrumentLayout, caption, finish, knob_row, knob_row_with, panel, section_hint, section_label, segments};
use crate::theme::TOKENS;
use crate::tokens::layout as space;
use crate::widgets::{knob, r4, segmented};
use egui::{Align2, Rect, Stroke, Ui, pos2, vec2};

/// The header row of a section with a control in it (the dense height).
const HEADER_H: f32 = space::DENSE_CONTROL_HEIGHT;
const LABEL_GAP: f32 = 10.0;
/// Tonic's dropdown.
pub const TONIC_W: f32 = 64.0;
/// The Voices segments.
pub const VOICES: [&str; 3] = ["1", "2", "4"];
/// The Strike section's hint.
pub const HINT: &str = "Soft notes darker";
/// The gap between a control and its caption.
const CAPTION_GAP: f32 = 6.0;

/// The Resonator panel's height (the header, the gap, an L knob with its sub-label).
fn resonator_h() -> f32 {
    2.0 * space::PANEL_PADDING[0] + HEADER_H + LABEL_GAP + knob::cell_with(knob::Size::L, true).y
}

/// Strike and Pitch's height.
fn mid_h() -> f32 {
    2.0 * space::PANEL_PADDING[0] + HEADER_H + 8.0 + knob::cell(knob::Size::M).y
}

/// The Output panel's least height: its knobs.
fn output_h() -> f32 {
    2.0 * space::PANEL_PADDING[0] + knob::cell(knob::Size::M).y
}

/// The column's least height.
pub fn height() -> f32 {
    resonator_h() + space::PANEL_GAP + mid_h() + space::PANEL_GAP + output_h()
}

/// The caption under Voices: what the count does to the two outputs (the part's: at 2 and 4 the
/// odd and even voices come out on the two sides; at 1 the two sides are its two sets of modes or
/// pickups).
pub fn voices_caption(polyphony: usize) -> &'static str {
    if polyphony == 0 { "Left and right: the two sets of modes or pickups" } else { "Odd voices left, even voices right" }
}

pub(crate) fn show(app: &mut StudioApp, ui: &mut Ui, dev: Dev, rect: Rect, lay: &mut EditorLayout, out: &mut InstrumentLayout) {
    let t = &TOKENS;
    // Resonator.
    let res = Rect::from_min_size(rect.min, vec2(rect.width(), resonator_h()));
    let inner = panel(ui, res, "resonator", out);
    let head = Rect::from_min_size(inner.min, vec2(inner.width(), HEADER_H));
    section_label(ui, Rect::from_min_size(head.min + vec2(0.0, 5.0), head.size()), "Resonator");
    tonic(app, ui, dev, head, lay, out);
    let row = Rect::from_min_max(pos2(inner.min.x, head.max.y + LABEL_GAP), inner.max);
    let text = model_text(dev.index(app, "model"));
    let items = [
        ("structure", "Structure", text.knobs[0]),
        ("brightness", "Brightness", text.knobs[1]),
        ("damping", "Damping", text.knobs[2]),
        ("position", "Position", text.knobs[3]),
    ];
    knob_row_with(app, ui, dev, row, &items, knob::Size::L, lay, out);
    // Strike and Pitch.
    let y = res.max.y + space::PANEL_GAP;
    let half = (rect.width() - space::PANEL_GAP) / 2.0;
    for (i, (name, title, items)) in
        [("strike", "Strike", &[("accent", "Accent")][..]), ("pitch", "Pitch", &[("tune", "Tune"), ("bend_range", "Bend")][..])]
            .into_iter()
            .enumerate()
    {
        let r = Rect::from_min_size(pos2(rect.min.x + i as f32 * (half + space::PANEL_GAP), y), vec2(half, mid_h()));
        let inner = panel(ui, r, name, out);
        let inner = Rect::from_min_max(pos2(r.min.x + 12.0, inner.min.y), pos2(r.max.x - 12.0, inner.max.y));
        let head = Rect::from_min_size(inner.min, vec2(inner.width(), HEADER_H));
        let label = section_label(ui, Rect::from_min_size(head.min + vec2(0.0, 5.0), head.size()), title);
        if name == "strike" {
            section_hint(ui, head, label, HINT, name, crate::help::Id::ResonatorAccent, dev, out);
        }
        let row = Rect::from_min_max(pos2(inner.min.x, head.max.y + 8.0), inner.max);
        knob_row(app, ui, dev, row, items, knob::Size::M, lay, out);
    }
    // Output: the rest of the column.
    let oy = y + mid_h() + space::PANEL_GAP;
    let outr = Rect::from_min_max(pos2(rect.min.x, oy), rect.max);
    let inner = panel(ui, outr, "output", out);
    let inner = Rect::from_min_max(pos2(outr.min.x + 12.0, inner.min.y), pos2(outr.max.x - 12.0, inner.max.y));
    let cell = knob::cell(knob::Size::M);
    let knobs_w = 2.0 * cell.x.max(64.0) + 8.0;
    let ky = inner.center().y - cell.y / 2.0;
    knob_row(
        app,
        ui,
        dev,
        Rect::from_min_size(pos2(inner.min.x, ky), vec2(knobs_w, cell.y)),
        &[("spread", "Spread"), ("level", "Level")],
        knob::Size::M,
        lay,
        out,
    );
    let cx = inner.min.x + knobs_w + 8.0;
    ui.painter().line_segment([pos2(cx, inner.min.y), pos2(cx, inner.max.y)], Stroke::new(1.0, t.line));
    let col = Rect::from_min_max(pos2(cx + 8.0, inner.min.y), inner.max);
    // Voices and its caption, centered in the column as one block (the caption wraps to the
    // column's width: the one-voice caption takes two lines at the minimum width).
    let text = voices_caption(dev.index(app, "polyphony"));
    let lines = instrument_editor::caption_lines(ui, text, col.width()).len().max(1);
    let block = segmented::HEIGHT + CAPTION_GAP + lines as f32 * instrument_editor::caption_line_h(ui);
    let vy = col.center().y - block / 2.0;
    crate::widgets::role_text(
        ui.painter(),
        &crate::tokens::LABEL_CONTROL,
        "Voices",
        t.text_muted,
        Align2::LEFT_CENTER,
        pos2(col.min.x, vy + segmented::HEIGHT / 2.0),
    );
    let sw = segmented_width(ui);
    segments(app, ui, dev, "polyphony", &VOICES, Rect::from_min_size(pos2(col.max.x - sw, vy), vec2(sw, segmented::HEIGHT)), None, lay, out);
    caption(ui, pos2(col.max.x, vy + segmented::HEIGHT + CAPTION_GAP), col.width(), text, "polyphony", crate::help::Id::ResonatorPolyphony, dev, out);
}

/// The Voices control's width: its segments at their text.
pub fn segmented_width(ui: &Ui) -> f32 {
    VOICES.iter().map(|s| crate::widgets::role_size(ui.painter(), &crate::tokens::VALUE, s).x + 2.0 * segmented::SEGMENT_PAD).sum::<f32>() + 4.0
}

/// Tonic, right-aligned in the Resonator panel's header: its label and a mono dropdown of the notes
/// in the Middle C setting.
fn tonic(app: &mut StudioApp, ui: &mut Ui, dev: Dev, head: Rect, lay: &mut EditorLayout, out: &mut InstrumentLayout) {
    let t = &TOKENS;
    let Some(p) = dev.param("tonic") else { return };
    let r = Rect::from_min_size(pos2(head.max.x - TONIC_W, head.min.y), vec2(TONIC_W, HEADER_H));
    crate::widgets::role_text(
        ui.painter(),
        &crate::tokens::LABEL_CONTROL,
        "Tonic",
        t.text_muted,
        Align2::RIGHT_CENTER,
        pos2(r.min.x - 8.0, r.center().y),
    );
    let sel = dev.index(app, "tonic");
    let text = dev.text(app, "tonic");
    let names = crate::middle_c::choice_texts(p, app.ui.middle_c);
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let (resp, pick) = dropdown(ui, egui::Id::new(("resonator_drop", dev.uid(), "tonic")), r, t.surface_inset, Lead::None, &text, true, &names, sel);
    finish(app, ui, dev, "tonic", &resp, pick.map(|i| i as f32), lay);
    out.dropdowns.push(("tonic".to_string(), r4(r), text));
}
