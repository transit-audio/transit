//! The MIDI Mappings window's cell widgets (#142): the editable cell, the compact combo and the
//! number field of a typed source, the row decision buttons, the Add mapping row and the row's
//! signal edge.

use super::*;
use crate::tokens::chrome as c;

/// The signal edge of an active row (the draft, a selected, listening or waiting row).
pub const SIGNAL_EDGE: f32 = 2.0;
/// Every row's first cell starts its text this far in, so the text of a row with the signal edge
/// sits the field padding (`chrome.field.padding`, 8) clear of the edge and every row, the header
/// and the Add mapping row share one left edge.
pub const ROW_INSET: f32 = SIGNAL_EDGE + c::FIELD_PADDING[1];
/// A cell editor's face: two points under the row.
pub const EDITOR_H: f32 = ROW_H - 2.0;
/// The compact combo's padding and chevron (a table cell is narrower than a dialog's field).
const COMPACT_PAD: f32 = 4.0;
const COMPACT_CHEVRON: f32 = 9.0;
/// Lift of an editable cell's hover fill around its text.
const LIFT_PAD: f32 = 3.0;

/// How a row is lit: the draft or a selected or edited row takes `surface.selected`, a listening or
/// waiting row the option fill; both carry the signal edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lit {
    None,
    Selected,
    Live,
}

/// Paints a row's tint and signal edge into the place `slot` held (reserved before the cells
/// painted, so the tint lies under them), clipped to what of the row is visible.
pub fn light(ctx: &egui::Context, layer: egui::LayerId, slot: egui::layers::ShapeIdx, row: Rect, visible: Rect, lit: Lit) -> Option<Rect> {
    let fill = match lit {
        Lit::None => return None,
        Lit::Selected => TOKENS.surface_selected,
        Lit::Live => TOKENS.toggle_option_fill,
    };
    let clip = row.intersect(visible);
    let bar = Rect::from_min_max(row.min, pos2(row.min.x + SIGNAL_EDGE, row.max.y));
    let shapes = vec![egui::Shape::rect_filled(row, 0.0, fill), egui::Shape::rect_filled(bar, 0.0, TOKENS.signal)];
    ctx.layer_painter(layer).with_clip_rect(clip).set(slot, egui::Shape::Vec(shapes));
    Some(bar)
}

/// A cell's text at `width`, its middle cut to fit.
fn fit(ui: &egui::Ui, text: &str, font: &egui::FontId, width: f32) -> String {
    middle_fit(ui, text, font, width)
}

/// An editable cell: the value with a dotted underline at rest; on hover a lifted fill and a
/// `signal` underline. A glyph (with its own hover) may lead the text. Clicking it is the action
/// `tip` names. The whole cell senses the click.
pub fn editable(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    text: &str,
    ink: Color32,
    glyph: Option<crate::icons::Icon>,
) -> egui::Response {
    let font = crate::theme::mono(ui.ctx(), 12.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_H), egui::Sense::hover());
    let resp = ui.interact(rect, ui.id().with(("mm_editable", salt)), egui::Sense::click());
    let glyph_w = if glyph.is_some() { 17.0 } else { 0.0 };
    let shown = fit(ui, text, &font, (rect.width() - glyph_w).max(0.0));
    let galley = ui.painter().layout_no_wrap(shown.clone(), font, ink);
    let x0 = rect.min.x + glyph_w;
    let text_rect = Rect::from_min_size(pos2(x0, rect.center().y - galley.size().y / 2.0), galley.size());
    let p = ui.painter();
    let hot = resp.hovered() || crate::widgets::value_typing::holds_keyboard(&resp);
    if hot {
        p.rect_filled(text_rect.expand2(egui::vec2(LIFT_PAD, 1.0)), c::RADIUS_CHECKBOX, TOKENS.button_hover);
    }
    if let Some(g) = glyph {
        crate::icons::paint(
            p,
            pos2(rect.min.x + 6.5, rect.center().y),
            g,
            13.0,
            if g == crate::icons::Icon::Warning { TOKENS.text } else { TOKENS.text_muted },
        );
    }
    let y = text_rect.max.y + 1.0;
    let (a, b) = (pos2(text_rect.min.x, y), pos2(text_rect.max.x, y));
    if hot {
        p.line_segment([a, b], Stroke::new(1.0, TOKENS.signal));
    } else {
        p.extend(egui::Shape::dotted_line(&[a, b], TOKENS.ink_arrow, 2.0, 0.5));
    }
    p.galley(text_rect.min, galley, ink);
    if shown != text { resp.on_hover_text(text) } else { resp }
}

/// A placeholder cell of the draft row (`ink.ghost`), editable like any other cell.
pub fn ghost(ui: &mut egui::Ui, salt: impl std::hash::Hash + std::fmt::Debug, text: &str) -> egui::Response {
    editable(ui, salt, text, TOKENS.ink_ghost, None)
}

/// A compact combo for a table cell: the dropdown's face (`surface.inset`, 1 px `line`, `signal`
/// while open) with tighter padding, and its list as wide as `list_w`.
pub fn compact_combo<R>(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    text: &str,
    width: f32,
    list_w: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> (egui::Response, Option<R>) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, EDITOR_H), egui::Sense::hover());
    let id = ui.id().with(("mm_combo", salt));
    let resp = ui.interact(rect, id, if ui.is_enabled() { egui::Sense::click() } else { egui::Sense::hover() });
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let p = ui.painter();
    p.rect_filled(rect, c::RADIUS_ROW, TOKENS.surface_inset);
    let edge = if open {
        TOKENS.signal
    } else if resp.hovered() {
        TOKENS.line_strong
    } else {
        TOKENS.line
    };
    p.rect_stroke(rect, c::RADIUS_ROW, Stroke::new(1.0, edge), egui::StrokeKind::Inside);
    let font = crate::theme::mono(ui.ctx(), 12.0);
    let room = (rect.width() - 2.0 * COMPACT_PAD - COMPACT_CHEVRON - 2.0).max(0.0);
    let shown = fit(ui, text, &font, room);
    let ink = if ui.is_enabled() { TOKENS.text } else { TOKENS.ink_ghost };
    p.with_clip_rect(rect).text(pos2(rect.min.x + COMPACT_PAD, rect.center().y), egui::Align2::LEFT_CENTER, &shown, font, ink);
    crate::icons::paint(
        p,
        pos2(rect.max.x - COMPACT_PAD - COMPACT_CHEVRON / 2.0, rect.center().y),
        crate::icons::Icon::ChevronDown,
        COMPACT_CHEVRON,
        TOKENS.ink_arrow,
    );
    let inner = crate::chrome_pick::dropdown(&resp).width(list_w.max(width)).show(|ui| {
        ui.set_min_width(ui.available_width());
        ui.spacing_mut().icon_spacing = 0.0;
        ui.spacing_mut().button_padding = egui::vec2(c::POPUP_PADDING, 0.0);
        egui::ScrollArea::vertical().max_height(ui.spacing().combo_height).show(ui, |ui| add(ui)).inner
    });
    (resp, inner.map(|r| r.inner))
}

/// The Port editor: the known ports, a disconnected one marked. True when a port was picked.
pub fn port_editor(ui: &mut egui::Ui, salt: impl std::hash::Hash + std::fmt::Debug, edit: &mut SourceEdit, ports: &[(String, String)]) -> bool {
    let text = if edit.port.is_empty() { "Port".to_string() } else { edit.port.clone() };
    let mut picked = false;
    let w = ui.available_width();
    let (_, _) = compact_combo(ui, salt, &text, w, 260.0, |ui| {
        for (value, label) in ports {
            if crate::chrome_pick::choice_value(ui, &mut edit.port, value.clone(), label.as_str()).clicked() {
                picked = true;
            }
        }
    });
    picked
}

/// The Ch editor: any or 1 to 16. True when a channel was picked.
pub fn channel_editor(ui: &mut egui::Ui, salt: impl std::hash::Hash + std::fmt::Debug, edit: &mut SourceEdit) -> bool {
    let text = edit.channel.map_or_else(|| "any".to_string(), |c| (c + 1).to_string());
    let mut picked = false;
    let w = ui.available_width();
    compact_combo(ui, salt, &text, w, 72.0, |ui| {
        picked |= crate::chrome_pick::choice_value(ui, &mut edit.channel, None, "any").clicked();
        for ch in 0..16u8 {
            picked |= crate::chrome_pick::choice_value(ui, &mut edit.channel, Some(ch), (ch + 1).to_string()).clicked();
        }
    });
    picked
}

/// The Source editor's answer this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Typed {
    Nothing,
    /// CC or Note was picked, or the number was committed (Enter, or leaving the field).
    Commit,
    /// Escape in the number field: revert and close.
    Revert,
}

/// The kind combo (CC or Note) and the number field, which also takes a note name.
pub fn source_editor(ui: &mut egui::Ui, salt: impl std::hash::Hash + std::fmt::Debug + Copy, edit: &mut SourceEdit, focus: bool) -> Typed {
    let mut out = Typed::Nothing;
    ui.spacing_mut().item_spacing.x = 4.0;
    ui.spacing_mut().interact_size.y = EDITOR_H;
    let kind = if edit.kind == SourceKind::Cc { "CC" } else { "Note" };
    compact_combo(ui, (salt, "kind"), kind, KIND_W, KIND_W, |ui| {
        for (k, label) in [(SourceKind::Cc, "CC"), (SourceKind::Note, "Note")] {
            if crate::chrome_pick::choice_value(ui, &mut edit.kind, k, label).clicked() {
                out = Typed::Commit;
            }
        }
    });
    let te = text_field(
        ui,
        egui::TextEdit::singleline(&mut edit.number)
            .id(ui.id().with(("mm_number", salt)))
            .font(crate::theme::mono(ui.ctx(), 12.0))
            .horizontal_align(egui::Align::Max)
            .desired_width(NUMBER_W - 2.0 * c::FIELD_PADDING[1]),
    );
    if focus {
        te.request_focus();
    }
    if te.lost_focus() {
        out = if ui.input(|i| crate::shortcuts::hit_raw(i, crate::shortcuts::Action::MappingCancel)) { Typed::Revert } else { Typed::Commit };
    }
    out
}

/// The kind combo's and the number field's widths: the Source column holds both and the gap.
pub const KIND_W: f32 = 52.0;
pub const NUMBER_W: f32 = 56.0;

/// The edge of a row button's option look (Listening..., Replace).
const GO_EDGE: f32 = 1.0;

/// A row's decision or state button: `go` is the option look (the option fill, `signal` text and
/// edge) of Listening... and Replace; otherwise the standard button. Its face is a cell editor's
/// ([`EDITOR_H`], inside the row), as wide as its label and `chrome.button.padding` a side.
pub fn button(ui: &mut egui::Ui, label: &str, go: bool) -> egui::Response {
    button_enabled(ui, label, go, true)
}

/// [`button`], enabled or not.
pub fn button_enabled(ui: &mut egui::Ui, label: &str, go: bool, enabled: bool) -> egui::Response {
    ui.scope(|ui| {
        ui.spacing_mut().button_padding.y = 0.0;
        let b = if go {
            egui::Button::new(egui::RichText::new(label).color(TOKENS.signal))
                .fill(TOKENS.toggle_option_fill)
                .stroke(Stroke::new(GO_EDGE, TOKENS.signal))
        } else {
            egui::Button::new(label)
        };
        ui.add_enabled(enabled, b.min_size(egui::vec2(0.0, EDITOR_H)))
    })
    .inner
}

/// The width egui gives a row button labeled `label` (`go`: the option look of [`button`]): the
/// label in the font egui sets a button's text in (its widget style's, the Body style in egui
/// 0.36, not `TextStyle::Button`) and its frame's margins and edge, the widest of its states.
pub fn button_width(ctx: &egui::Context, label: &str, go: bool) -> f32 {
    use egui::widget_style::{Classes, WidgetState};
    let style = ctx.global_style();
    let classes = Classes::default();
    let font = style.widget_style(&classes, WidgetState::Inactive).text.font_id;
    let text = ctx.fonts_mut(|f| f.layout_no_wrap(label.to_string(), font, Color32::WHITE).size().x);
    [WidgetState::Inactive, WidgetState::Hovered, WidgetState::Active]
        .into_iter()
        .map(|state| {
            let frame = style.button_style(&classes, state).frame;
            let edge = if go { GO_EDGE } else { frame.stroke.width };
            text + frame.inner_margin.sum().x + frame.outer_margin.sum().x + 2.0 * edge
        })
        .fold(0.0, f32::max)
}

/// A line of editors across a cell, as tall as the row so the faces in it center on the row (a
/// horizontal line takes its height from the spacing in force when it starts, not from what is
/// set inside it).
pub fn line<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<R> {
    ui.spacing_mut().interact_size.y = ROW_H;
    ui.horizontal(add)
}

/// A text field in a cell (the draft row's Target, a source's number): the field's look on a cell
/// editor's face ([`EDITOR_H`]), so it lies inside its row as the compact combos do; the chrome's
/// own field is 26 high and a row is [`ROW_H`].
pub fn text_field(ui: &mut egui::Ui, edit: egui::TextEdit<'_>) -> egui::Response {
    let edit = edit.min_size(egui::vec2(0.0, EDITOR_H)).vertical_align(egui::Align::Center);
    crate::chrome::field(ui, |ui| ui.add(edit))
}

/// The Add mapping row: a full-width row with a dashed top edge, the plus glyph and the label at
/// the rows' left inset; it lifts on hover and takes the keyboard focus like a button.
pub fn add_row(ui: &mut egui::Ui) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_H), egui::Sense::hover());
    let resp = ui.interact(rect, ui.id().with("mm_add_row"), egui::Sense::click());
    let p = ui.painter();
    let hot = resp.hovered() || crate::widgets::value_typing::holds_keyboard(&resp);
    if hot {
        p.rect_filled(rect, 0.0, TOKENS.button_hover);
    }
    p.extend(egui::Shape::dashed_line(&[rect.left_top(), rect.right_top()], Stroke::new(1.0, TOKENS.line_strong), 4.0, 3.0));
    let ink = if hot { TOKENS.text } else { TOKENS.text_muted };
    let medium = crate::tokens::FAMILY_SANS_MEDIUM;
    let font = if crate::theme::has_family(ui.ctx(), medium) {
        egui::FontId::new(12.0, egui::FontFamily::Name(medium.into()))
    } else {
        egui::FontId::proportional(12.0)
    };
    let glyph = 12.0;
    crate::icons::paint(p, pos2(rect.min.x + ROW_INSET + glyph / 2.0, rect.center().y), crate::icons::Icon::Plus, glyph, ink);
    p.text(pos2(rect.min.x + ROW_INSET + glyph + 6.0, rect.center().y), egui::Align2::LEFT_CENTER, "Add mapping", font, ink);
    resp.on_hover_text(ADD_TIP)
}
