//! The Cloud panel's two pickers (README, Value picker): a labeled row of buttons, each writing one
//! value of a parameter.
//!
//! - **Bank:** twelve buttons, numbered `01` to `12` (number-only buttons). A click writes that
//!   bank's center ((k + 0.5) / 12 of the travel), so the synth's quantizer selects it from any
//!   direction; automation, MIDI Learn and the matrix still move the percent value underneath.
//!   The button of the bank the value selects is lit (the parameter's default is bank 3's center);
//!   on the line between two banks (25% is on the line between banks 3 and 4) the synth plays the
//!   one it came from (a fresh instance the lower), which the panel cannot know, so both are
//!   marked ([`ButtonState::Either`]).
//! - **Quality:** four buttons, each its resolution tag (`tag` type) and its name; a click writes
//!   the choice.
//!
//! A button is 30 high (the model picker's), the row's label sits in the model picker's 92 px
//! group column. Off: `surface.raised`, 1 px `line`, the text `text.muted` (the tag `text.faint`),
//! hover `button.hover`. Lit: the option fill with a `signal` edge, the text `text`, the tag
//! `signal`. Either: `surface.raised` with a dashed `signal` edge and `text`. The row takes the
//! parameter's help entry and MIDI Learn menu.

use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::instrument_editor::hero::{MODEL_GAP, MODEL_H};
use crate::instrument_editor::{Dev, finish};
use crate::theme::TOKENS;
use crate::tokens::{self, radius};
use crate::widgets::caps_pair::{pair_baselines, role_text_at_baseline};
use crate::widgets::{self, r4};
use egui::{Align2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};

/// The label column (the model picker's group column) and the gap after it.
pub const LABEL_W: f32 = 92.0;
pub const LABEL_GAP: f32 = 10.0;
/// The gap between a tag and a name.
const TAG_GAP: f32 = 6.0;

/// How a button shows the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ButtonState {
    #[default]
    Off,
    /// The value selects this one.
    On,
    /// The value is on the line between this one and its neighbor: the synth plays whichever it
    /// came from.
    Either,
}

/// A button as last drawn.
#[derive(Debug, Clone, Default)]
pub struct ButtonRecord {
    pub index: usize,
    pub rect: [f32; 4],
    pub state: ButtonState,
    /// The tag (empty without one) and the name, and where each was painted.
    pub tag: String,
    pub tag_rect: [f32; 4],
    pub name: String,
    pub name_rect: [f32; 4],
}

/// What a row shows: its label, its parameter, each button's (tag, name, tooltip) and state, the
/// value a click on each writes, its help entry and its id.
pub(crate) struct Row<'a> {
    pub label: &'a str,
    pub param: &'a str,
    pub buttons: &'a [(&'a str, &'a str, &'a str)],
    pub states: &'a [ButtonState],
    pub write: fn(usize) -> f32,
    pub help: crate::help::Id,
    pub salt: &'a str,
}

/// The height of a row.
pub fn height() -> f32 {
    MODEL_H
}

/// A button's width in a row `inner_w` wide with `count` buttons.
pub fn button_width(inner_w: f32, count: usize) -> f32 {
    (inner_w - LABEL_W - LABEL_GAP - MODEL_GAP * (count.max(1) - 1) as f32) / count.max(1) as f32
}

/// Draws a row in `rect` (its height [`height`]); returns the label's record and the buttons'.
pub(crate) fn row(
    app: &mut StudioApp,
    ui: &mut Ui,
    dev: Dev,
    rect: Rect,
    spec: &Row,
    lay: &mut EditorLayout,
) -> ((String, [f32; 4]), Vec<ButtonRecord>) {
    let t = &TOKENS;
    let p = ui.painter().clone();
    let id = egui::Id::new((spec.salt, dev.uid()));
    let area = ui.interact(rect, id, Sense::hover());
    let label = widgets::role_text(&p, &tokens::LABEL_SECTION, spec.label, t.text_faint, Align2::LEFT_CENTER, pos2(rect.min.x, rect.center().y));
    let count = spec.buttons.len();
    let bw = button_width(rect.width(), count);
    let x0 = rect.min.x + LABEL_W + LABEL_GAP;
    let mut new = None;
    let mut out = Vec::with_capacity(count);
    for (i, (tag, name, tip)) in spec.buttons.iter().enumerate() {
        let r = Rect::from_min_size(pos2(x0 + i as f32 * (bw + MODEL_GAP), rect.min.y), vec2(bw, MODEL_H));
        let resp = ui.interact(r, id.with(i), Sense::click());
        crate::help::hover(ui, &resp, spec.help);
        let resp = resp.on_hover_text(*tip);
        if resp.clicked() {
            new = Some((spec.write)(i));
        }
        let state = spec.states.get(i).copied().unwrap_or_default();
        let (fill, edge, ink, tag_ink) = match state {
            ButtonState::On => (t.toggle_option_fill, t.signal, t.text, t.signal),
            ButtonState::Either => (t.surface_raised, t.signal, t.text, t.signal),
            ButtonState::Off => (if resp.hovered() { t.button_hover } else { t.surface_raised }, t.line, t.text_muted, t.text_faint),
        };
        if state == ButtonState::Either {
            p.rect_filled(r, radius::CONTROL, fill);
            let e = r.shrink(0.5);
            let corners = [e.left_top(), e.right_top(), e.right_bottom(), e.left_bottom(), e.left_top()];
            p.extend(Shape::dashed_line(&corners, Stroke::new(1.0, edge), 3.0, 2.0));
        } else {
            p.rect(r, radius::CONTROL, fill, Stroke::new(1.0, edge), StrokeKind::Inside);
        }
        let clip = p.with_clip_rect(r.shrink(2.0).intersect(p.clip_rect()));
        let tw = if tag.is_empty() { 0.0 } else { widgets::role_size(&clip, &tokens::TAG, tag).x };
        let (name_role, name_ink) = if tag.is_empty() { (tokens::TAG, ink) } else { (tokens::chrome::BUTTON_FONT, ink) };
        let nw = widgets::role_size(&clip, &name_role, name).x;
        let gap = if tag.is_empty() { 0.0 } else { TAG_GAP };
        let start = (r.center().x - (tw + gap + nw) / 2.0).max(r.min.x + 5.0);
        // A tag and a name sit by their caps on the button's center, not by their line boxes
        // (`widgets::caps_pair`); a name alone is one role and stays centered by its box.
        let (tag_rect, name_rect) = if tag.is_empty() {
            (Rect::NOTHING, widgets::role_text(&clip, &name_role, name, name_ink, Align2::LEFT_CENTER, pos2(start, r.center().y)))
        } else {
            let (tbase, nbase) = pair_baselines(clip.ctx().pixels_per_point(), r.center().y, &tokens::TAG, &name_role);
            (
                role_text_at_baseline(&clip, &tokens::TAG, tag, tag_ink, start, tbase),
                role_text_at_baseline(&clip, &name_role, name, name_ink, start + tw + gap, nbase),
            )
        };
        out.push(ButtonRecord {
            index: i,
            rect: r4(r),
            state,
            tag: tag.to_string(),
            tag_rect: if tag.is_empty() { [0.0; 4] } else { r4(tag_rect) },
            name: name.to_string(),
            name_rect: r4(name_rect),
        });
    }
    finish(app, ui, dev, spec.param, &area, new, lay);
    ((spec.label.to_string(), r4(label)), out)
}
