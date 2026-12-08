//! The hero row's shared controls (README, XY pad, Model picker): the two-parameter pad and the
//! model picker, first built for the Macro Oscillator (326-M, 326-N) and shared by the family since
//! #778. Each instrument says what they show ([`PadSpec`], [`PickerSpec`]).
//!
//! - **Pad:** a 212 px display well; x is the first parameter, y the second. Drag sets both (the
//!   point follows the pointer, retaining the grab offset on the dot), Shift drags fine (a tenth of the pointer's travel), double-click
//!   resets both, one undo step per gesture. A press anywhere on the pad or on the point's dot takes
//!   the drag: at an edge the dot sits half outside the pad, and its outer half grabs it too. The
//!   point is a 7 px `signal` dot with a 2 px `text` rim over a 16 px halo; a route to either draws its reach as a dashed `mod` trail. The values print
//!   below in `value` after their letters in `text.faint`.
//! - **Model picker:** the models numbered in the firmware's order, as many columns as models up
//!   to eight ([`columns`]); a picker with more than one group labels them in a 92 px column on the
//!   left, each group starting a row and running to the next group's first model. A button prints
//!   the model's short name and its tooltip the full one. The current model is outlined in `signal`
//!   on the option fill; a click selects, and with the picker focused the arrow keys move (left and
//!   right one, up and down a row: to the model in the same column).

use super::{Dev, InstrumentLayout, finish};
use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::theme::TOKENS;
use crate::tokens::{self, alpha, radius};
use crate::widgets::caps_pair::{pair_baselines, role_text_at_baseline};
use crate::widgets::{self, display_well, r4};
use egui::{Align2, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2};

/// The pad's side and the gap above its readouts.
pub const PAD: f32 = 212.0;
pub(crate) const PAD_READOUT: f32 = 15.0;
/// A model button's height, the grid's gaps, and the group label column.
pub const MODEL_H: f32 = 30.0;
pub(crate) const MODEL_GAP: f32 = tokens::SPACE[0];
pub(crate) const GROUP_GAP: f32 = tokens::SPACE[1];
const GROUP_W: f32 = 92.0;
/// The most columns a picker has (the Macro Oscillator's eight).
pub const MAX_COLUMNS: usize = 8;
/// The pad point's dot, rim and halo radii.
const DOT: f32 = 7.0;
const HALO: f32 = 16.0;
/// How far from the point a press grabs it: the dot and its rim.
pub(crate) const GRAB: f32 = DOT + 2.0;
/// A picker button's inner padding left of its number and right of its short name (the clip
/// is 2 px in), and the gap between the number and the name.
pub const BUTTON_PAD: [f32; 2] = [5.0, 3.0];
pub(crate) const NUMBER_GAP: f32 = 4.0;
/// The Macro Oscillator's models from here on are the Noise · Perc group.
pub const NOISE_FROM: usize = 16;

/// What a pad shows: its two parameters (across, up), the matrix destinations their trails read,
/// the axis names as printed (moved into the panel's record, not copied), the readouts' letters,
/// its help entry and its id (also the merge key of its gesture).
pub(crate) struct PadSpec<'a> {
    pub params: [&'a str; 2],
    pub dests: [usize; 2],
    pub labels: [String; 2],
    pub letters: [&'a str; 2],
    pub help: crate::help::Id,
    pub salt: &'a str,
}

/// What a picker lists: how many models and each one's (short, full) name from the instrument's
/// static table (no list is built per frame), its groups (label, first model, rows; at most one
/// group draws no label column), its help entry and its id.
pub(crate) struct PickerSpec<'a> {
    pub count: usize,
    pub names: fn(usize) -> (&'static str, &'static str),
    pub groups: &'a [(&'a str, usize, usize)],
    pub help: crate::help::Id,
    pub salt: &'a str,
}

/// A picker's columns for `count` models: one each, at most [`MAX_COLUMNS`].
pub fn columns(count: usize) -> usize {
    count.clamp(1, MAX_COLUMNS)
}

/// The height of a one-group picker of `count` models.
pub fn picker_height(count: usize) -> f32 {
    let rows = count.div_ceil(columns(count)).max(1);
    rows as f32 * MODEL_H + (rows - 1) as f32 * MODEL_GAP
}

/// A picker's button width at `inner_w` with `columns` columns, beside a group column or not.
pub fn button_width_for(inner_w: f32, columns: usize, grouped: bool) -> f32 {
    let label = if grouped { GROUP_W + 10.0 } else { 0.0 };
    (inner_w - label - MODEL_GAP * (columns.max(1) - 1) as f32) / columns.max(1) as f32
}

/// The room a button leaves for the short name after its number (`number_w` wide).
pub fn name_slot(button_w: f32, number_w: f32) -> f32 {
    button_w - BUTTON_PAD[0] - BUTTON_PAD[1] - number_w - NUMBER_GAP
}

/// The Macro Oscillator's model after an arrow key (its 24 models, eight to a row).
#[cfg(test)]
pub fn model_step(model: usize, key: egui::Key) -> Option<usize> {
    model_step_in(model, key, transit_dsp::plugins::macro_osc::MODELS.len(), MAX_COLUMNS)
}

/// The model after an arrow key in a list of `count` laid out `per_row` to a row: left and right
/// step one, up and down a row, within the list.
pub fn model_step_in(model: usize, key: egui::Key, count: usize, per_row: usize) -> Option<usize> {
    let next = match key {
        egui::Key::ArrowLeft => model.checked_sub(1)?,
        egui::Key::ArrowRight => model + 1,
        egui::Key::ArrowUp => model.checked_sub(per_row)?,
        egui::Key::ArrowDown => model + per_row,
        _ => return None,
    };
    (next < count).then_some(next)
}

/// The model after an arrow key in a picker whose `groups` (label, first model, rows) stack as rows
/// of `per_row`: left and right step one, up and down move to the model in the same column of the
/// row above or below, across a group's edge (a group's last row may be short). Without groups it
/// is [`model_step_in`].
pub fn grouped_step(model: usize, key: egui::Key, count: usize, per_row: usize, groups: &[(&str, usize, usize)]) -> Option<usize> {
    if groups.len() <= 1 || !matches!(key, egui::Key::ArrowUp | egui::Key::ArrowDown) {
        return model_step_in(model, key, count, per_row);
    }
    let per_row = per_row.max(1);
    // Each model's (row, column) in the stacked grid.
    let mut slots = Vec::with_capacity(count);
    let mut row0 = 0;
    for (g, (_, first, rows)) in groups.iter().enumerate() {
        let end = groups.get(g + 1).map_or(count, |n| n.1).min(count);
        for m in *first..end {
            slots.push((m, row0 + (m - first) / per_row, (m - first) % per_row));
        }
        row0 += rows;
    }
    let (_, row, col) = *slots.iter().find(|s| s.0 == model)?;
    let target = if key == egui::Key::ArrowUp { row.checked_sub(1)? } else { row + 1 };
    slots.iter().find(|s| s.1 == target && s.2 == col).map(|s| s.0)
}

/// The pad's normalized position after a drag: absolute (the pointer's place in the pad) or,
/// with Shift, the previous position plus a tenth of the pointer's travel.
pub fn pad_drag(prev: [f32; 2], at: [f32; 2], delta: [f32; 2], fine: bool) -> [f32; 2] {
    if fine { [(prev[0] + delta[0] / 10.0).clamp(0.0, 1.0), (prev[1] + delta[1] / 10.0).clamp(0.0, 1.0)] } else { at }
}

#[derive(Clone, Copy)]
enum PadGrab {
    Rejected,
    Absolute,
    Dot(egui::Vec2),
}

/// Classify the press, not the current pointer: the bounding rectangle is only for egui.
fn pad_grab(rect: Rect, center: Pos2, press: Pos2) -> PadGrab {
    let offset = press - center;
    if offset.length_sq() <= GRAB * GRAB {
        PadGrab::Dot(offset)
    } else if rect.contains(press) {
        PadGrab::Absolute
    } else {
        PadGrab::Rejected
    }
}

/// Pure mapping shared by normal and fine gestures. Subtract the grab offset before clamping,
/// so an outer-half press starts moving the center as soon as the pointer moves inward.
fn pad_grab_drag(norm: [f32; 2], plot: Rect, at: Pos2, travel: egui::Vec2, fine: bool, grab: PadGrab) -> Option<[f32; 2]> {
    let at = match grab {
        PadGrab::Rejected => return None,
        PadGrab::Absolute => at,
        PadGrab::Dot(offset) => at - offset,
    };
    Some(pad_drag(norm, display_well::to_norm(plot, at), [travel.x / plot.width(), -travel.y / plot.height()], fine))
}

fn pad_input(ui: &mut Ui, rect: Rect, id: egui::Id, norm: [f32; 2]) -> (egui::Response, Option<[f32; 2]>, bool) {
    let plot = rect.shrink(1.0);
    let center = display_well::to_screen(plot, norm);
    let grab_rect = Rect::from_center_size(center, egui::Vec2::splat(2.0 * GRAB));
    let resp = ui.interact(rect.union(grab_rect), id, Sense::click_and_drag());
    let state_id = id.with("pad_grab");
    // Retain the press classification even before the drag threshold and after leaving the dot.
    if ui.input(|i| i.pointer.any_pressed()) {
        let grab = ui.input(|i| i.pointer.press_origin()).map_or(PadGrab::Rejected, |press| pad_grab(rect, center, press));
        ui.data_mut(|d| d.insert_temp(state_id, grab));
    }
    let grab = ui.data(|d| d.get_temp::<PadGrab>(state_id)).unwrap_or(PadGrab::Rejected);
    let mut new = None;
    if (resp.dragged() || resp.drag_started())
        && let Some(at) = resp.interact_pointer_pos()
    {
        let (fine, travel) = ui.input(|i| {
            let travel = if resp.drag_started() { i.pointer.press_origin().map_or(egui::Vec2::ZERO, |press| at - press) } else { i.pointer.delta() };
            (i.modifiers.shift, travel)
        });
        new = pad_grab_drag(norm, plot, at, travel, fine, grab);
    }
    let accepted = !matches!(grab, PadGrab::Rejected);
    if !ui.input(|i| i.pointer.any_down()) {
        ui.data_mut(|d| d.remove::<PadGrab>(state_id));
    }
    (resp, new, accepted)
}

#[cfg(test)]
#[path = "hero_pad_tests.rs"]
mod pad_tests;

/// The pad and its readouts.
pub(crate) fn pad(app: &mut StudioApp, ui: &mut Ui, dev: Dev, rect: Rect, spec: PadSpec, out: &mut InstrumentLayout) {
    let t = &TOKENS;
    let [xid, yid] = spec.params;
    let (Some(tp), Some(mp)) = (dev.param(xid), dev.param(yid)) else { return };
    let norm = [tp.to_normalized(dev.value(app, xid)), mp.to_normalized(dev.value(app, yid))];
    let p = ui.painter().clone();
    p.rect(rect, radius::DISPLAY, t.surface_inset, Stroke::new(1.0, t.line_inset), StrokeKind::Inside);
    let plot = rect.shrink(1.0);
    for f in [0.25, 0.5, 0.75] {
        let x = plot.min.x + plot.width() * f;
        let y = plot.min.y + plot.height() * f;
        p.line_segment([pos2(x, plot.min.y), pos2(x, plot.max.y)], Stroke::new(1.0, t.grid));
        p.line_segment([pos2(plot.min.x, y), pos2(plot.max.x, y)], Stroke::new(1.0, t.grid));
    }
    let (resp, mut new, accepted) = pad_input(ui, rect, egui::Id::new((spec.salt, dev.uid())), norm);
    crate::help::hover(ui, &resp, spec.help);
    if accepted && crate::widgets::reset_click(&resp) {
        new = Some([tp.to_normalized(tp.default), mp.to_normalized(mp.default)]);
    }
    if let Some([x, y]) = new {
        super::set_together(app, dev, &[(xid, super::value_at(tp, x)), (yid, super::value_at(mp, y))], spec.salt);
    }
    let shown = new.unwrap_or(norm);
    let c = display_well::to_screen(plot, shown);
    // Route trails: the reach of the rows that modulate the first parameter (across) and the
    // second (up).
    let mut trails = Vec::new();
    for (d, axis) in [(spec.dests[0], 0usize), (spec.dests[1], 1)] {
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
    out.hero.pad_labels = spec.labels;
    lbl(&out.hero.pad_labels[0], Align2::LEFT_BOTTOM, pos2(rect.min.x + 8.0, rect.max.y - 6.0));
    lbl(&out.hero.pad_labels[1], Align2::LEFT_TOP, pos2(rect.min.x + 8.0, rect.min.y + 6.0));
    let ry = rect.max.y + 6.0 + PAD_READOUT / 2.0;
    out.hero.timbre_text = crate::middle_c::param_text(tp, super::value_at(tp, shown[0]), app.ui.middle_c);
    out.hero.morph_text = crate::middle_c::param_text(mp, super::value_at(mp, shown[1]), app.ui.middle_c);
    for (letter, text, anchor, x) in [
        (spec.letters[0], &out.hero.timbre_text, Align2::LEFT_CENTER, rect.min.x),
        (spec.letters[1], &out.hero.morph_text, Align2::RIGHT_CENTER, rect.max.x),
    ] {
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
pub(crate) fn picker(
    app: &mut StudioApp,
    ui: &mut Ui,
    dev: Dev,
    rect: Rect,
    model: usize,
    spec: &PickerSpec,
    lay: &mut EditorLayout,
    out: &mut InstrumentLayout,
) {
    let t = &TOKENS;
    let count = spec.count;
    let per_row = columns(count);
    let grouped = spec.groups.len() > 1;
    let focus_id = egui::Id::new((spec.salt, dev.uid()));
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
                && let Some(m) = grouped_step(new.unwrap_or(model), key, count, per_row, spec.groups)
            {
                new = Some(m);
            }
        }
    }
    let p = ui.painter().clone();
    let grid_x = if grouped { rect.min.x + GROUP_W + 10.0 } else { rect.min.x };
    let col_w = button_width_for(rect.width(), per_row, grouped);
    let whole = [("", 0usize, count.div_ceil(per_row))];
    let groups = if spec.groups.is_empty() { &whole[..] } else { spec.groups };
    let mut gy = rect.min.y;
    for (g, (name, first, rows)) in groups.iter().copied().enumerate() {
        // A group runs to the next group's first model (its last row may be short).
        let end = groups.get(g + 1).map_or(count, |n| n.1).min(count);
        if grouped {
            let lr = widgets::role_text(&p, &tokens::LABEL_SECTION, name, t.text_faint, Align2::LEFT_CENTER, pos2(rect.min.x, gy + MODEL_H / 2.0));
            out.hero.groups.push((name.to_string(), r4(lr)));
        }
        for i in 0..rows * per_row {
            let m = first + i;
            if m >= end {
                break;
            }
            let (row, col) = (i / per_row, i % per_row);
            let r = Rect::from_min_size(
                pos2(grid_x + col as f32 * (col_w + MODEL_GAP), gy + row as f32 * (MODEL_H + MODEL_GAP)),
                egui::vec2(col_w, MODEL_H),
            );
            let resp = ui.interact(r, focus_id.with(m), Sense::click());
            crate::help::hover(ui, &resp, spec.help);
            let (short, full) = (spec.names)(m);
            let resp = resp.on_hover_text(full);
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
            let name_w = widgets::role_size(&clip, &tokens::chrome::BUTTON_FONT, short).x;
            // Centered when the name fits its slot; a longer one starts at the left pad and clips.
            let x0 = if name_w <= name_slot(r.width(), nw) {
                (r.center().x - (nw + NUMBER_GAP + name_w) / 2.0).max(r.min.x + BUTTON_PAD[0])
            } else {
                r.min.x + BUTTON_PAD[0]
            };
            // The number and the name sit by their caps on the button's center, not by their
            // line boxes (`widgets::caps_pair`).
            let (nbase, tbase) = pair_baselines(clip.ctx().pixels_per_point(), r.center().y, &tokens::TAG, &tokens::chrome::BUTTON_FONT);
            role_text_at_baseline(&clip, &tokens::TAG, &number, num, x0, nbase);
            let nr = role_text_at_baseline(&clip, &tokens::chrome::BUTTON_FONT, short, ink, x0 + nw + NUMBER_GAP, tbase);
            out.hero.picker.push((m, r4(r), sel));
            out.hero.picker_names.push((short.to_string(), r4(nr)));
        }
        gy += rows as f32 * MODEL_H + rows.saturating_sub(1) as f32 * MODEL_GAP + GROUP_GAP;
    }
    if app.builtin_editor.devices.picker == Some(dev.uid()) {
        // The keyboard focus ring (Application chrome, Buttons): the arrows move the model.
        use crate::tokens::chrome as c;
        let ring = rect.expand(c::FOCUS_RING_OFFSET + c::FOCUS_RING_WIDTH / 2.0);
        p.rect_stroke(ring, c::RADIUS_CONTROL + c::FOCUS_RING_OFFSET, Stroke::new(c::FOCUS_RING_WIDTH, t.focus_ring), StrokeKind::Middle);
    }
    finish(app, ui, dev, "model", &area, new.map(|m| m as f32), lay);
}
