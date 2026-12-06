//! The hero row's shared controls (README, XY pad, Model picker): the two-parameter pad and the
//! model picker, first built for the Macro Oscillator (326-M, 326-N) and moved here unchanged.

use super::{Dev, MacroLayout, finish};
use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::theme::TOKENS;
use crate::tokens::{self, alpha, radius};
use crate::widgets::{self, display_well, r4};
use egui::{Align2, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use transit_dsp::plugins::macro_osc::MODELS;
use transit_dsp::plugins::macro_osc::matrix::dst;
use transit_dsp::plugins::macro_osc::models::model_info;

/// The pad's side and the gap above its readouts.
pub const PAD: f32 = 212.0;
pub(crate) const PAD_READOUT: f32 = 15.0;
/// A model button's height, the grid's gaps, and the group label column.
pub const MODEL_H: f32 = 30.0;
pub(crate) const MODEL_GAP: f32 = tokens::SPACE[0];
pub(crate) const GROUP_GAP: f32 = tokens::SPACE[1];
const GROUP_W: f32 = 92.0;
const PER_ROW: usize = 8;
/// The pad point's dot, rim and halo radii.
const DOT: f32 = 7.0;
const HALO: f32 = 16.0;
/// A picker button's inner padding left of its number and right of its short name (the clip
/// is 2 px in), and the gap between the number and the name.
pub const BUTTON_PAD: [f32; 2] = [5.0, 3.0];
const NUMBER_GAP: f32 = 4.0;
/// Models from here on are the Noise · Perc group.
pub const NOISE_FROM: usize = 16;

/// The picker buttons' width in a hero panel whose inner (padded) width is `inner_w`.
pub fn button_width(inner_w: f32) -> f32 {
    (inner_w - GROUP_W - 10.0 - MODEL_GAP * (PER_ROW - 1) as f32) / PER_ROW as f32
}

/// The room a button leaves for the short name after its number (`number_w` wide).
pub fn name_slot(button_w: f32, number_w: f32) -> f32 {
    button_w - BUTTON_PAD[0] - BUTTON_PAD[1] - number_w - NUMBER_GAP
}

/// The model after an arrow key: left and right step one, up and down a row, within the list.
pub fn model_step(model: usize, key: egui::Key) -> Option<usize> {
    let n = MODELS.len();
    let next = match key {
        egui::Key::ArrowLeft => model.checked_sub(1)?,
        egui::Key::ArrowRight => model + 1,
        egui::Key::ArrowUp => model.checked_sub(PER_ROW)?,
        egui::Key::ArrowDown => model + PER_ROW,
        _ => return None,
    };
    (next < n).then_some(next)
}

/// The pad's normalized position after a drag: absolute (the pointer's place in the pad) or,
/// with Shift, the previous position plus a tenth of the pointer's travel.
pub fn pad_drag(prev: [f32; 2], at: [f32; 2], delta: [f32; 2], fine: bool) -> [f32; 2] {
    if fine { [(prev[0] + delta[0] / 10.0).clamp(0.0, 1.0), (prev[1] + delta[1] / 10.0).clamp(0.0, 1.0)] } else { at }
}

/// The Timbre/Morph pad and its readouts.
pub(crate) fn pad(app: &mut StudioApp, ui: &mut Ui, dev: Dev, rect: Rect, out: &mut MacroLayout) {
    let t = &TOKENS;
    let (Some(tp), Some(mp)) = (dev.param("timbre"), dev.param("morph")) else { return };
    let norm = [tp.to_normalized(dev.value(app, "timbre")), mp.to_normalized(dev.value(app, "morph"))];
    let p = ui.painter().clone();
    p.rect(rect, radius::DISPLAY, t.surface_inset, Stroke::new(1.0, t.line_inset), StrokeKind::Inside);
    let plot = rect.shrink(1.0);
    for f in [0.25, 0.5, 0.75] {
        let x = plot.min.x + plot.width() * f;
        let y = plot.min.y + plot.height() * f;
        p.line_segment([pos2(x, plot.min.y), pos2(x, plot.max.y)], Stroke::new(1.0, t.grid));
        p.line_segment([pos2(plot.min.x, y), pos2(plot.max.x, y)], Stroke::new(1.0, t.grid));
    }
    let resp = ui.interact(rect, egui::Id::new(("macro_osc_pad", dev.uid())), Sense::click_and_drag());
    crate::help::hover(ui, &resp, crate::help::Id::MacroOscTimbre);
    let mut new = None;
    if resp.dragged() || resp.drag_started() {
        let fine = ui.input(|i| i.modifiers.shift);
        let d = ui.input(|i| i.pointer.delta());
        if let Some(at) = resp.interact_pointer_pos() {
            let n = display_well::to_norm(plot, at);
            new = Some(pad_drag(norm, n, [d.x / plot.width(), -d.y / plot.height()], fine));
        }
    }
    if crate::widgets::reset_click(&resp) {
        new = Some([tp.to_normalized(tp.default), mp.to_normalized(mp.default)]);
    }
    if let Some([x, y]) = new {
        super::set_together(app, dev, &[("timbre", super::value_at(tp, x)), ("morph", super::value_at(mp, y))], "macro_osc_pad");
    }
    let shown = new.unwrap_or(norm);
    let c = display_well::to_screen(plot, shown);
    // Route trails: the reach of the rows that modulate Timbre (across) and Morph (up).
    let mut trails = Vec::new();
    for (d, axis) in [(dst::TIMBRE, 0usize), (dst::MORPH, 1)] {
        if let Some(depth) = super::ring_depth(app, dev, d) {
            let mut end = shown;
            end[axis] = (end[axis] + depth).clamp(0.0, 1.0);
            let e = display_well::to_screen(plot, end);
            p.extend(Shape::dashed_line(&[c, e], Stroke::new(3.0, t.modulation), 1.0, 5.0));
            if axis == 0 {
                p.circle_stroke(e, 4.0, Stroke::new(1.5, t.modulation));
            }
            trails.push([c.x, c.y, e.x, e.y]);
        }
    }
    p.circle_filled(c, HALO, t.signal.gamma_multiply(alpha::PAD_HALO));
    p.circle(c, DOT, t.signal, Stroke::new(2.0, t.text));
    let lbl = |text: &str, anchor: Align2, at: Pos2| widgets::role_text(&p, &tokens::READOUT_DISPLAY, text, t.text_faint, anchor, at);
    // The axes carry the model's names for the two controls.
    let info = model_info(dev.index(app, "model"));
    out.hero.pad_labels = [format!("{} →", info.timbre.to_uppercase()), format!("↑ {}", info.morph.to_uppercase())];
    lbl(&out.hero.pad_labels[0], Align2::LEFT_BOTTOM, pos2(rect.min.x + 8.0, rect.max.y - 6.0));
    lbl(&out.hero.pad_labels[1], Align2::LEFT_TOP, pos2(rect.min.x + 8.0, rect.min.y + 6.0));
    let ry = rect.max.y + 6.0 + PAD_READOUT / 2.0;
    out.hero.timbre_text = crate::middle_c::param_text(tp, super::value_at(tp, shown[0]), app.ui.middle_c);
    out.hero.morph_text = crate::middle_c::param_text(mp, super::value_at(mp, shown[1]), app.ui.middle_c);
    for (letter, text, anchor, x) in
        [("T", &out.hero.timbre_text, Align2::LEFT_CENTER, rect.min.x), ("M", &out.hero.morph_text, Align2::RIGHT_CENTER, rect.max.x)]
    {
        let w = widgets::role_size(&p, &tokens::VALUE, text).x;
        let lw = widgets::role_size(&p, &tokens::VALUE, letter).x + 4.0;
        let x0 = if anchor == Align2::LEFT_CENTER { x } else { x - w - lw };
        widgets::role_text(&p, &tokens::VALUE, letter, t.text_faint, Align2::LEFT_CENTER, pos2(x0, ry));
        widgets::role_text(&p, &tokens::VALUE, text, t.text, Align2::LEFT_CENTER, pos2(x0 + lw, ry));
    }
    out.hero.pad = r4(rect);
    out.hero.pad_point = [c.x, c.y];
    out.hero.pad_trails = trails;
}

/// The model picker.
#[allow(clippy::too_many_arguments)]
pub(crate) fn picker(app: &mut StudioApp, ui: &mut Ui, dev: Dev, rect: Rect, model: usize, lay: &mut EditorLayout, out: &mut MacroLayout) {
    let t = &TOKENS;
    let focus_id = egui::Id::new(("macro_osc_picker", dev.uid()));
    let area = ui.interact(rect, focus_id, Sense::hover());
    let mut new = None;
    // The picker holds the arrow keys from a click on a model until a press lands elsewhere.
    let pressed_elsewhere = ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !rect.contains(p)));
    if pressed_elsewhere && app.builtin_editor.devices.picker == Some(dev.uid()) {
        app.builtin_editor.devices.picker = None;
    }
    let focused = app.builtin_editor.devices.picker == Some(dev.uid());
    if focused && !ui.ctx().egui_wants_keyboard_input() && !crate::modal::up(ui.ctx()) {
        for key in [egui::Key::ArrowLeft, egui::Key::ArrowRight, egui::Key::ArrowUp, egui::Key::ArrowDown] {
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key))
                && let Some(m) = model_step(new.unwrap_or(model), key)
            {
                new = Some(m);
            }
        }
    }
    let p = ui.painter().clone();
    let grid_x = rect.min.x + GROUP_W + 10.0;
    let col_w = button_width(rect.width());
    for (g, (name, first, rows)) in [("Pitched", 0usize, 2usize), ("Noise · Perc", NOISE_FROM, 1)].into_iter().enumerate() {
        let gy = rect.min.y + g as f32 * (2.0 * MODEL_H + MODEL_GAP + GROUP_GAP);
        let lr = widgets::role_text(&p, &tokens::LABEL_SECTION, name, t.text_faint, Align2::LEFT_CENTER, pos2(rect.min.x, gy + MODEL_H / 2.0));
        out.hero.groups.push((name.to_string(), r4(lr)));
        for i in 0..rows * PER_ROW {
            let m = first + i;
            if m >= MODELS.len() {
                break;
            }
            let (row, col) = (i / PER_ROW, i % PER_ROW);
            let r =
                Rect::from_min_size(pos2(grid_x + col as f32 * (col_w + MODEL_GAP), gy + row as f32 * (MODEL_H + MODEL_GAP)), vec2(col_w, MODEL_H));
            let resp = ui.interact(r, focus_id.with(m), Sense::click());
            crate::help::hover(ui, &resp, crate::help::Id::MacroOscModel);
            let info = model_info(m);
            let resp = resp.on_hover_text(info.name);
            if resp.clicked() {
                new = Some(m);
                app.builtin_editor.devices.picker = Some(dev.uid());
            }
            let sel = new.unwrap_or(model) == m;
            let (fill, border, ink, num) = if sel {
                (t.toggle_option_fill, t.signal, t.text, t.signal)
            } else {
                (if resp.hovered() { t.button_hover } else { t.surface_raised }, t.line, t.text_muted, t.text_faint)
            };
            p.rect(r, radius::CONTROL, fill, Stroke::new(1.0, border), StrokeKind::Inside);
            let clip = p.with_clip_rect(r.shrink(2.0).intersect(p.clip_rect()));
            let number = format!("{:02}", m + 1);
            let nw = widgets::role_size(&clip, &tokens::TAG, &number).x;
            let name_w = widgets::role_size(&clip, &tokens::chrome::BUTTON_FONT, info.short_name).x;
            // Centered when the name fits its slot; a longer one starts at the left pad and clips.
            let x0 = if name_w <= name_slot(r.width(), nw) {
                (r.center().x - (nw + NUMBER_GAP + name_w) / 2.0).max(r.min.x + BUTTON_PAD[0])
            } else {
                r.min.x + BUTTON_PAD[0]
            };
            widgets::role_text(&clip, &tokens::TAG, &number, num, Align2::LEFT_CENTER, pos2(x0, r.center().y));
            let nr = widgets::role_text(
                &clip,
                &tokens::chrome::BUTTON_FONT,
                info.short_name,
                ink,
                Align2::LEFT_CENTER,
                pos2(x0 + nw + NUMBER_GAP, r.center().y),
            );
            out.hero.picker.push((m, r4(r), sel));
            out.hero.picker_names.push((info.short_name.to_string(), r4(nr)));
        }
    }
    if app.builtin_editor.devices.picker == Some(dev.uid()) {
        // The keyboard focus ring (Application chrome, Buttons): the arrows move the model.
        use crate::tokens::chrome as c;
        let ring = rect.expand(c::FOCUS_RING_OFFSET + c::FOCUS_RING_WIDTH / 2.0);
        p.rect_stroke(ring, c::RADIUS_CONTROL + c::FOCUS_RING_OFFSET, Stroke::new(c::FOCUS_RING_WIDTH, t.focus_ring), StrokeKind::Middle);
    }
    finish(app, ui, dev, "model", &area, new.map(|m| m as f32), lay);
}
