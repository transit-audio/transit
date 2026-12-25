//! The MIDI Mappings table's rows (#142): a stored mapping's row with its editable Target, Port,
//! Ch, Source and Scope, and the draft row pinned under the list.

use super::cells::{self, Lit, ROW_INSET, Typed};
use super::edit::{Origin, PickerFor};
use super::*;

/// What a row asked for this frame, applied after the table is drawn.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Ev {
    Row(usize, Action),
    /// Open a stored row's source editors (focus the number field).
    OpenSource(RowId, SourceEdit, bool),
    /// What is typed on a row; commit it when the flag is set.
    Source(Origin, SourceEdit, bool),
    CloseSource,
    Replace(Origin),
    CancelConflict(Origin),
    RowScope(RowId, Scope),
    DraftScope(Scope),
    DraftEditing,
    DraftLearn,
    StopListening,
    Discard,
    ClearDevice,
}

/// What the rows share this frame.
pub(super) struct Ctx<'a> {
    pub mono: egui::FontId,
    pub ports: &'a [(String, String)],
    pub evs: Vec<Ev>,
    pub range_fields: Vec<[f32; 4]>,
}

/// A plain cell's text, cut in the middle to fit, the whole text on hover.
pub(super) fn cell(ui: &mut egui::Ui, mono: &egui::FontId, text: &str, ink: Color32) -> egui::Response {
    let shown = middle_fit(ui, text, mono, ui.available_width());
    let l = ui.add(egui::Label::new(egui::RichText::new(&shown).font(mono.clone()).color(ink)).truncate());
    if shown != text { l.on_hover_text(text) } else { l }
}

/// Reserve the row's tint under its cells (call first in the first cell).
fn reserve(ui: &egui::Ui) -> (egui::layers::ShapeIdx, egui::LayerId, Rect) {
    (ui.painter().add(egui::Shape::Noop), ui.layer_id(), ui.clip_rect())
}

fn scope_text(scope: Scope, overridden: bool) -> &'static str {
    match (scope, overridden) {
        (Scope::Session, true) => "Session (overridden)",
        (Scope::Session, false) => "Session",
        (Scope::Profile, true) => "Controller (overridden)",
        (Scope::Profile, false) => "Controller",
    }
}

/// The Scope cell: a combo of Session and Controller, or (a transport target) Controller locked.
fn scope_cell(ui: &mut egui::Ui, salt: impl std::hash::Hash + std::fmt::Debug, text: &str, scope: Scope, transport: bool) -> Option<Scope> {
    let w = ui.available_width();
    if transport {
        let r = ui.add_enabled_ui(false, |ui| crate::chrome_pick::Combo::new(salt, "Controller").width(w).row(cells::EDITOR_H).show(ui, |_| ()));
        r.inner.response.on_disabled_hover_text(TRANSPORT_SCOPE_TIP);
        return None;
    }
    let mut chosen = scope;
    crate::chrome_pick::Combo::new(salt, text).width(w).row(cells::EDITOR_H).show(ui, |ui| {
        crate::chrome_pick::choice_value(ui, &mut chosen, Scope::Session, "Session");
        crate::chrome_pick::choice_value(ui, &mut chosen, Scope::Profile, "Controller");
    });
    (chosen != scope).then_some(chosen)
}

/// "Waiting for a control..." across the Port, Ch and Source cells of a listening row.
/// The text spans three cells, so it is clipped to the span as far as it shows (from the Port
/// cell's visible left edge `left` to the Source cell's visible right edge, within the visible
/// rows), not to the Source cell it is drawn from: a cell's painter only narrows its own clip.
fn waiting(ui: &egui::Ui, from_x: f32, left: f32, cell: Rect, mono: &egui::FontId) {
    let span = Rect::from_min_max(pos2(from_x, cell.min.y), cell.max);
    let shown = ui.clip_rect();
    let clip = span.intersect(Rect::from_min_max(pos2(left, shown.min.y), shown.max));
    egui::Painter::new(ui.ctx().clone(), ui.layer_id(), clip).text(
        pos2(from_x, cell.center().y),
        egui::Align2::LEFT_CENTER,
        "Waiting for a control...",
        mono.clone(),
        TOKENS.ink_ghost,
    );
}

/// The source cell of a row whose source waits for Replace: the warning glyph and the source,
/// the hover saying what Replace does.
fn conflict_source(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    source: &transit_model::MidiSource,
    text: &str,
    middle_c: transit_midi::MiddleC,
) {
    let shown = match source.kind {
        SourceKind::Cc => format!("CC {}", source.number),
        SourceKind::Note => format!("Note {} ({})", transit_midi::note_name(source.number, middle_c), source.number),
    };
    cells::editable(ui, salt, &shown, TOKENS.text, Some(crate::icons::Icon::Warning)).on_hover_text(text);
}

fn channel_text(c: Option<u8>) -> String {
    c.map_or_else(|| "any".into(), |c| (c + 1).to_string())
}

/// One stored mapping's row.
pub(super) fn stored_row(app: &mut StudioApp, tr: &mut egui_extras::TableRow, row: &Row, cx: &mut Ctx) {
    let i = tr.index();
    let rid = i.to_string();
    let key = row.key.clone();
    let e = &app.midi_learn.edit;
    let mut editing = e.row_source.as_ref().filter(|(k, _)| *k == key).map(|(_, s)| s.clone());
    let focus_number = editing.is_some() && std::mem::take(&mut app.midi_learn.edit.source_focus);
    let e = &app.midi_learn.edit;
    let conflict = e.row_conflict.as_ref().filter(|(k, _)| *k == key).map(|(_, c)| c.clone());
    let note = e.note.as_ref().filter(|(k, _)| *k == key).map(|(_, t)| t.clone());
    let picker_open = e.picker == Some(PickerFor::Row(key.clone()));
    let lit = if row.learning || conflict.is_some() {
        Lit::Live
    } else if e.selected.as_ref() == Some(&key) || editing.is_some() {
        Lit::Selected
    } else {
        Lit::None
    };
    let ink = kind_color(row.overridden || !row.live || !row.assigned);
    let transport = row.target_id.starts_with("transport:");
    let middle_c = app.ui.middle_c;
    let mut reserved = None;
    let mut port_x = 0.0;
    let mut port_left = 0.0;
    let mut edited = false;
    let (port_rect, _) = tr.col(|ui| {
        reserved = Some(reserve(ui));
        ui.add_space(ROW_INSET);
        port_x = ui.cursor().min.x;
        port_left = ui.clip_rect().min.x;
        if let Some(c) = &conflict {
            cell(ui, &cx.mono, &c.source.port, TOKENS.text);
        } else if let Some(ed) = editing.as_mut() {
            if cells::port_editor(ui, ("port", &key), ed, cx.ports) {
                cx.evs.push(Ev::Source(Origin::Row(key.clone()), ed.clone(), true));
            }
            edited = true;
        } else if cells::editable(ui, ("port", &key), &row.port, ink, None).clicked()
            && let Some(m) = app.mapping_at(&key)
        {
            cx.evs.push(Ev::OpenSource(key.clone(), SourceEdit::of(&m.source), false));
        }
    });
    tr.col(|ui| {
        if let Some(c) = &conflict {
            cell(ui, &cx.mono, &channel_text(c.source.channel), TOKENS.text);
        } else if let Some(ed) = editing.as_mut() {
            if cells::channel_editor(ui, ("ch", &key), ed) {
                cx.evs.push(Ev::Source(Origin::Row(key.clone()), ed.clone(), true));
            }
        } else if cells::editable(ui, ("ch", &key), &row.channel, ink, None).clicked()
            && let Some(m) = app.mapping_at(&key)
        {
            cx.evs.push(Ev::OpenSource(key.clone(), SourceEdit::of(&m.source), false));
        }
    });
    tr.col(|ui| {
        if let Some(c) = &conflict {
            conflict_source(ui, ("src", &key), &c.source, &c.text, middle_c);
        } else if let Some(ed) = editing.as_mut() {
            match cells::line(ui, |ui| cells::source_editor(ui, ("src", i), ed, focus_number)).inner {
                Typed::Commit => cx.evs.push(Ev::Source(Origin::Row(key.clone()), ed.clone(), true)),
                Typed::Revert => cx.evs.push(Ev::CloseSource),
                Typed::Nothing => {}
            }
        } else if row.learning {
            waiting(ui, port_x, port_left, ui.max_rect(), &cx.mono);
        } else if cells::editable(ui, ("src", &key), &row.source, ink, None).clicked()
            && let Some(m) = app.mapping_at(&key)
        {
            cx.evs.push(Ev::OpenSource(key.clone(), SourceEdit::of(&m.source), true));
        }
    });
    if edited && let Some(ed) = editing.clone() {
        app.midi_learn.edit.row_source = Some((key.clone(), ed));
    }
    tr.col(|ui| {
        let glyph = (!row.assigned).then_some(crate::icons::Icon::Unlink);
        let resp = cells::editable(ui, ("target", &key), &row.target, ink, glyph);
        app.midi_learn.edit.push(&rid, "target", resp.rect);
        let resp = resp.on_hover_text(if row.assigned { TARGET_TIP } else { UNASSIGNED_TIP });
        let open_now = resp.clicked();
        if open_now {
            let e = &mut app.midi_learn.edit;
            e.picker = Some(PickerFor::Row(key.clone()));
            e.query.clear();
            e.picker_focus = true;
            e.note = None;
        }
        if open_now || picker_open {
            app.mapping_picker(ui, &resp, PickerFor::Row(key.clone()), open_now);
        }
        if let Some(text) = &note {
            egui::Tooltip::always_open(ui.ctx().clone(), ui.layer_id(), resp.id.with("mm_note"), resp.rect).show(|ui| ui.label(text.as_str()));
        }
    });
    tr.col(|ui| {
        if transport {
            cell(ui, &cx.mono, "Momentary", ink);
            return;
        }
        if let Some(r) = range_fields(ui, row, &mut cx.range_fields) {
            cx.evs.push(Ev::Row(i, r));
        }
    });
    tr.col(|ui| {
        if transport {
            cell(ui, &cx.mono, "Consumed", ink);
            return;
        }
        let mut thru = row.pass_through;
        let check = crate::chrome::checkbox(ui, &mut thru, "")
            .on_hover_text("Also send the mapped message to the track (its instrument, a recording). Off: only the control hears it.");
        crate::help::hover(ui, &check, crate::help::Id::MidiMappingsPassThrough);
        if check.changed() {
            cx.evs.push(Ev::Row(i, Action::PassThrough(thru)));
        }
    });
    tr.col(|ui| {
        if let Some(s) = scope_cell(ui, ("mm_scope", &key), scope_text(row.scope, row.overridden), row.scope, transport) {
            cx.evs.push(Ev::RowScope(key.clone(), s));
        }
    });
    let (learn_rect, _) = tr.col(|ui| {
        if conflict.is_some() {
            if cells::button(ui, "Replace", true).clicked() {
                cx.evs.push(Ev::Replace(Origin::Row(key.clone())));
            }
            return;
        }
        let learn = cells::button(ui, if row.learning { "Listening..." } else { "Learn" }, row.learning)
            .on_hover_text("Press a key or move a knob: it replaces this row's source.");
        crate::help::hover(ui, &learn, crate::help::Id::MidiMappingsLearn);
        if learn.clicked() {
            cx.evs.push(Ev::Row(i, if row.learning { Action::Cancel } else { Action::Learn }));
        }
    });
    tr.col(|ui| {
        if conflict.is_some() {
            if cells::button(ui, "Cancel", false).clicked() {
                cx.evs.push(Ev::CancelConflict(Origin::Row(key.clone())));
            }
        } else if cells::button(ui, "Delete", false).clicked() {
            cx.evs.push(Ev::Row(i, Action::Delete));
        }
    });
    let row_rect = Rect::from_min_max(pos2(port_rect.min.x, port_rect.min.y), pos2(tr.response().rect.max.x.max(learn_rect.max.x), port_rect.max.y));
    if let Some((slot, layer, visible)) = reserved
        && let Some(bar) = cells::light(&tr.response().ctx, layer, slot, row_rect, visible, lit)
    {
        app.midi_learn.edit.push(&rid, "bar", bar);
    }
    app.midi_learn.edit.push(&rid, "row", row_rect);
    app.midi_learn.edit.push(&rid, "text", Rect::from_min_size(pos2(port_x, port_rect.min.y), egui::vec2(0.0, port_rect.height())));
}

/// The Range cell's two fields: a drag adds to the value it held a frame ago, so an edit lives in
/// the row's edit state until it commits.
fn range_fields(ui: &mut egui::Ui, row: &Row, out: &mut Vec<[f32; 4]>) -> Option<Action> {
    let edit_id = egui::Id::new(("mm_range_edit", &row.target_id, matches!(row.scope, Scope::Session)));
    let held: Option<[f32; 2]> = ui.data(|d| d.get_temp(edit_id));
    let [mut lo, mut hi] = held.unwrap_or(row.range).map(|v| v * 100.0);
    // A table cell lays out top down: the pair needs a row of its own, as tall as the table's row
    // so the fields center in it.
    ui.spacing_mut().interact_size.y = ROW_H;
    // One width for every field, the widest value's (#496): a drag value's least size and its
    // typing field's width are both `interact_size.x`.
    ui.spacing_mut().interact_size.x = RANGE_FIELD_W;
    ui.spacing_mut().item_spacing.x = RANGE_GAP;
    let (a, b) = ui
        .horizontal(|ui| {
            editor_faces(ui);
            let a = crate::chrome::field(ui, |ui| ui.add(egui::DragValue::new(&mut lo).range(0.0..=100.0).suffix("%").speed(0.5)));
            let b = crate::chrome::field(ui, |ui| ui.add(egui::DragValue::new(&mut hi).range(0.0..=100.0).suffix("%").speed(0.5)));
            (a, b)
        })
        .inner;
    out.extend([mixer::r4(a.rect), mixer::r4(b.rect)]);
    let now = [lo / 100.0, hi / 100.0];
    let moved = (now[0] - row.range[0]).abs() > 1e-4 || (now[1] - row.range[1]).abs() > 1e-4;
    if a.drag_stopped() || a.lost_focus() || b.drag_stopped() || b.lost_focus() {
        ui.data_mut(|d| d.remove_temp::<[f32; 2]>(edit_id));
        if moved {
            return Some(Action::Range(now[0], now[1]));
        }
    } else if moved {
        ui.data_mut(|d| d.insert_temp(edit_id, now));
    } else {
        ui.data_mut(|d| d.remove_temp::<[f32; 2]>(edit_id));
    }
    None
}

/// The Range fields' faces: a cell editor's height ([`cells::EDITOR_H`], inside the row), the value
/// centered in it; the line around them stays the row's height so they center on it.
fn editor_faces(ui: &mut egui::Ui) {
    ui.spacing_mut().interact_size.y = cells::EDITOR_H;
    ui.spacing_mut().button_padding.y = 0.0;
}

/// The Range and Pass through of a draft row: shown, not yet editable (nothing is stored).
fn draft_range(ui: &mut egui::Ui) {
    ui.spacing_mut().interact_size.y = ROW_H;
    ui.spacing_mut().interact_size.x = RANGE_FIELD_W;
    ui.spacing_mut().item_spacing.x = RANGE_GAP;
    ui.add_enabled_ui(false, |ui| {
        ui.horizontal(|ui| {
            editor_faces(ui);
            let (mut lo, mut hi) = (0.0f32, 100.0f32);
            crate::chrome::field(ui, |ui| ui.add(egui::DragValue::new(&mut lo).suffix("%").speed(0.5)));
            crate::chrome::field(ui, |ui| ui.add(egui::DragValue::new(&mut hi).suffix("%").speed(0.5)));
        });
    });
}

/// The stay-on-this-device chip: the device's name and an x that lets go of it.
fn chip(ui: &mut egui::Ui, text: &str) -> bool {
    let font = egui::FontId::proportional(11.0);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, TOKENS.text);
    let x = 9.0;
    let w = (galley.size().x + CHIP_FRAME).min(ui.available_width() * CHIP_MAX);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 18.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 9.0, TOKENS.surface_raised);
    p.rect_stroke(rect, 9.0, Stroke::new(1.0, TOKENS.line_strong), egui::StrokeKind::Inside);
    let text_clip = Rect::from_min_max(rect.min, pos2(rect.max.x - 6.0 - x - 4.0, rect.max.y));
    p.with_clip_rect(text_clip).galley(pos2(rect.min.x + 6.0, rect.center().y - galley.size().y / 2.0), galley, TOKENS.text);
    let xr = Rect::from_center_size(pos2(rect.max.x - 6.0 - x / 2.0, rect.center().y), egui::vec2(x + 4.0, x + 4.0));
    let resp = ui.interact(xr, ui.id().with("mm_chip_x"), egui::Sense::click());
    crate::icons::paint(p, xr.center(), crate::icons::Icon::Remove, x, if resp.hovered() { TOKENS.text } else { TOKENS.text_muted });
    resp.clicked()
}

/// The words of the draft row's device chip (the track and the device it stays on), when it has one.
pub(super) fn chip_text(app: &mut StudioApp, d: &Draft) -> Option<String> {
    let (t, slot) = d.device?;
    let name = app.engine.session().track(t).map(|tr| tr.name.clone()).unwrap_or_default();
    let plugin = app.plugin_device(t, slot).map(|i| i.plugin.clone()).unwrap_or_default();
    let dev = app.plugin_name(&plugin, slot == transit_model::AutoParam::INSTRUMENT_SLOT);
    Some(format!("{name}: {dev}"))
}

/// The least width of the Target column in which the draft row shows its chip and the whole
/// "Choose target" hint: the chip is as wide as its text and its frame, up to 0.6 of the cell (the
/// longer name is elided), the field gets the rest less the gap, and it needs the hint and its
/// padding on both sides, twice (the width the row asks for is the room less the same padding).
pub(super) fn draft_target_floor(ctx: &egui::Context, chip: &str) -> f32 {
    let body = ctx.global_style().text_styles[&egui::TextStyle::Body].clone();
    let hint = ctx.fonts_mut(|f| f.layout_no_wrap(HINT.to_string(), body, Color32::WHITE).size().x);
    let field = hint + 4.0 * crate::tokens::chrome::FIELD_PADDING[1];
    let chip = ctx.fonts_mut(|f| f.layout_no_wrap(chip.to_string(), egui::FontId::proportional(11.0), Color32::WHITE).size().x) + CHIP_FRAME;
    (chip + CHIP_GAP + field).min((CHIP_GAP + field) / (1.0 - CHIP_MAX))
}

const HINT: &str = "Choose target";
/// What a chip adds around its text: the margins, the gap and the remove glyph.
const CHIP_FRAME: f32 = 6.0 + 4.0 + 9.0 + 6.0;
/// The gap between the chip and the field, and the chip's widest share of the cell.
const CHIP_GAP: f32 = 4.0;
const CHIP_MAX: f32 = 0.6;

/// The draft row, pinned under the list.
pub(super) fn draft_row(app: &mut StudioApp, tr: &mut egui_extras::TableRow, cx: &mut Ctx) {
    let Some(mut d) = app.midi_learn.edit.draft.clone() else { return };
    let listening = app.midi_learn.edit.learning == Some(Origin::Draft) && app.engine.learn().is_some();
    let transport = d.target.as_ref().is_some_and(|t| matches!(t.control, Control::Transport(_)));
    let lit = if listening || d.conflict.is_some() { Lit::Live } else { Lit::Selected };
    let middle_c = app.ui.middle_c;
    let mut reserved = None;
    let mut port_x = 0.0;
    let mut port_left = 0.0;
    let mut changed = false;
    let (port_rect, _) = tr.col(|ui| {
        reserved = Some(reserve(ui));
        ui.add_space(ROW_INSET);
        port_x = ui.cursor().min.x;
        port_left = ui.clip_rect().min.x;
        if listening {
        } else if let Some(c) = &d.conflict {
            cell(ui, &cx.mono, &c.source.port, TOKENS.text);
        } else if d.editing {
            if cells::port_editor(ui, ("port", "draft"), &mut d.source, cx.ports) {
                cx.evs.push(Ev::Source(Origin::Draft, d.source.clone(), true));
            }
            changed = true;
        } else if cells::ghost(ui, ("port", "draft"), "Port").clicked() {
            cx.evs.push(Ev::DraftEditing);
        }
    });
    tr.col(|ui| {
        if listening {
        } else if let Some(c) = &d.conflict {
            cell(ui, &cx.mono, &channel_text(c.source.channel), TOKENS.text);
        } else if d.editing {
            if cells::channel_editor(ui, ("ch", "draft"), &mut d.source) {
                cx.evs.push(Ev::Source(Origin::Draft, d.source.clone(), true));
            }
            changed = true;
        } else if cells::ghost(ui, ("ch", "draft"), "any").clicked() {
            cx.evs.push(Ev::DraftEditing);
        }
    });
    tr.col(|ui| {
        if listening {
            waiting(ui, port_x, port_left, ui.max_rect(), &cx.mono);
        } else if let Some(c) = &d.conflict {
            conflict_source(ui, ("src", "draft"), &c.source, &c.text, middle_c);
        } else if d.editing {
            let focus = std::mem::take(&mut app.midi_learn.edit.source_focus);
            let typed = cells::line(ui, |ui| cells::source_editor(ui, ("src", "draft"), &mut d.source, focus));
            app.midi_learn.edit.push(
                "draft",
                "number",
                Rect::from_min_max(pos2(typed.response.rect.max.x - cells::NUMBER_W, typed.response.rect.min.y), typed.response.rect.max),
            );
            match typed.inner {
                Typed::Commit => cx.evs.push(Ev::Source(Origin::Draft, d.source.clone(), true)),
                Typed::Revert => {}
                Typed::Nothing => {}
            }
            changed = true;
        } else if cells::ghost(ui, ("src", "draft"), "Source").clicked() {
            cx.evs.push(Ev::DraftEditing);
        }
    });
    if changed && let Some(stored) = app.midi_learn.edit.draft.as_mut() {
        stored.source = d.source.clone();
    }
    tr.col(|ui| {
        let mut open_now = false;
        let anchor = match &d.target {
            None => {
                let mut typed = String::new();
                let inner = cells::line(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = CHIP_GAP;
                    ui.spacing_mut().interact_size.y = cells::EDITOR_H;
                    if let Some(text) = chip_text(app, &d) {
                        let before = ui.cursor().min;
                        if chip(ui, &text) {
                            cx.evs.push(Ev::ClearDevice);
                        }
                        app.midi_learn.edit.push("draft", "chip", Rect::from_min_size(before, egui::vec2(ui.cursor().min.x - before.x, 18.0)));
                    }
                    cells::text_field(
                        ui,
                        egui::TextEdit::singleline(&mut typed)
                            .id(ui.id().with("mm_draft_target"))
                            .hint_text(HINT)
                            .desired_width(ui.available_width() - 2.0 * crate::tokens::chrome::FIELD_PADDING[1]),
                    )
                });
                let te = inner.inner;
                // Asked until the field has it (a window's first pass is invisible and takes none).
                if let Some(stored) = app.midi_learn.edit.draft.as_mut()
                    && stored.focus
                {
                    if crate::widgets::value_typing::holds_keyboard(&te) {
                        stored.focus = false;
                    } else {
                        te.request_focus();
                    }
                }
                let enter = te.lost_focus() && ui.input(|i| crate::shortcuts::hit_raw(i, crate::shortcuts::Action::MappingApply));
                // Read from the frame's raw events, as a typed value does: a handler that ran
                // earlier may have consumed the key after egui took the field's focus for it.
                let escape = te.lost_focus() && ui.input(|i| crate::shortcuts::hit_raw(i, crate::shortcuts::Action::MappingCancel));
                if escape && d.is_empty() {
                    cx.evs.push(Ev::Discard);
                }
                if !typed.is_empty() || te.clicked() || enter {
                    open_now = true;
                    let e = &mut app.midi_learn.edit;
                    e.query = typed;
                    e.picker_focus = true;
                    e.picker = Some(PickerFor::Draft);
                }
                te
            }
            Some(t) => {
                let text = app.draft_target_text(t, d.scope);
                let resp = cells::editable(ui, ("target", "draft"), &text, TOKENS.text, None).on_hover_text(TARGET_TIP);
                if resp.clicked() {
                    open_now = true;
                    let e = &mut app.midi_learn.edit;
                    e.query.clear();
                    e.picker_focus = true;
                    e.picker = Some(PickerFor::Draft);
                }
                resp
            }
        };
        app.midi_learn.edit.push("draft", "target", anchor.rect);
        if open_now || app.midi_learn.edit.picker == Some(PickerFor::Draft) {
            app.mapping_picker(ui, &anchor, PickerFor::Draft, open_now);
        }
    });
    tr.col(|ui| {
        if transport {
            cell(ui, &cx.mono, "Momentary", TOKENS.text);
        } else {
            draft_range(ui);
        }
    });
    tr.col(|ui| {
        if transport {
            cell(ui, &cx.mono, "Consumed", TOKENS.text);
        } else {
            ui.add_enabled_ui(false, |ui| crate::chrome::checkbox(ui, &mut false, ""));
        }
    });
    tr.col(|ui| {
        if let Some(s) = scope_cell(ui, ("mm_scope", "draft"), scope_text(d.scope, false), d.scope, transport) {
            cx.evs.push(Ev::DraftScope(s));
        }
    });
    let (learn_rect, _) = tr.col(|ui| {
        if d.conflict.is_some() {
            if cells::button(ui, "Replace", true).clicked() {
                cx.evs.push(Ev::Replace(Origin::Draft));
            }
        } else if listening {
            if cells::button(ui, "Listening...", true).clicked() {
                cx.evs.push(Ev::StopListening);
            }
        } else if cells::button_enabled(ui, "Learn", false, d.target.is_some()).clicked() {
            cx.evs.push(Ev::DraftLearn);
        }
    });
    tr.col(|ui| {
        if d.conflict.is_some() {
            if cells::button(ui, "Cancel", false).clicked() {
                cx.evs.push(Ev::CancelConflict(Origin::Draft));
            }
        } else if cells::button(ui, "Discard", false).clicked() {
            cx.evs.push(Ev::Discard);
        }
    });
    let row_rect = Rect::from_min_max(port_rect.min, pos2(tr.response().rect.max.x.max(learn_rect.max.x), port_rect.max.y));
    if let Some((slot, layer, visible)) = reserved
        && let Some(bar) = cells::light(&tr.response().ctx, layer, slot, row_rect, visible, lit)
    {
        app.midi_learn.edit.push("draft", "bar", bar);
    }
    app.midi_learn.edit.push("draft", "row", row_rect);
    app.midi_learn.edit.push("draft", "text", Rect::from_min_size(pos2(port_x, port_rect.min.y), egui::vec2(0.0, port_rect.height())));
}

impl StudioApp {
    /// Apply what the rows asked for this frame.
    pub(super) fn mapping_events(&mut self, rows: &[Row], evs: Vec<Ev>) {
        for ev in evs {
            let r = match ev {
                Ev::Row(i, action) => rows.get(i).map_or(Ok(()), |row| self.mapping_row_action(row, action).map(|_| ())),
                Ev::OpenSource(key, edit, focus) => {
                    let e = &mut self.midi_learn.edit;
                    e.row_source = Some((key, edit));
                    e.source_focus = focus;
                    Ok(())
                }
                Ev::Source(origin, edit, commit) => {
                    match &origin {
                        Origin::Draft => {
                            if let Some(d) = self.midi_learn.edit.draft.as_mut() {
                                d.source = edit.clone();
                            }
                        }
                        Origin::Row(k) => self.midi_learn.edit.row_source = Some((k.clone(), edit.clone())),
                    }
                    let has_target = match &origin {
                        Origin::Draft => self.midi_learn.edit.draft.as_ref().is_some_and(|d| d.target.is_some()),
                        Origin::Row(_) => true,
                    };
                    if !commit || !has_target {
                        Ok(())
                    } else if edit.parse(self.ui.middle_c).is_none() {
                        // A port is chosen but the number is not one yet: nothing changes.
                        if !edit.number.trim().is_empty() {
                            self.status.set("CC or note number must be 0 to 127");
                        }
                        Ok(())
                    } else {
                        self.typed_source(&origin, &edit)
                    }
                }
                Ev::CloseSource => {
                    self.midi_learn.edit.row_source = None;
                    Ok(())
                }
                Ev::Replace(origin) => self.conflict_replace(&origin),
                Ev::CancelConflict(origin) => {
                    self.conflict_cancel(&origin);
                    Ok(())
                }
                Ev::RowScope(key, scope) => self.row_scope(&key, scope),
                Ev::DraftScope(scope) => {
                    self.draft_scope(scope);
                    Ok(())
                }
                Ev::DraftEditing => {
                    if let Some(d) = self.midi_learn.edit.draft.as_mut() {
                        d.editing = true;
                    }
                    Ok(())
                }
                Ev::DraftLearn => {
                    let d = self.midi_learn.edit.draft.clone();
                    match d.and_then(|d| Some((d.target?, d.scope))) {
                        Some((t, scope)) => self.window_learn(Origin::Draft, &t, scope).map(|_| ()),
                        None => Ok(()),
                    }
                }
                Ev::StopListening => {
                    self.cancel_window_learn();
                    Ok(())
                }
                Ev::Discard => {
                    self.draft_discard();
                    Ok(())
                }
                Ev::ClearDevice => {
                    if let Some(d) = self.midi_learn.edit.draft.as_mut() {
                        d.device = None;
                        d.focus = true;
                    }
                    Ok(())
                }
            };
            if let Err(e) = r {
                self.status.set(e);
            }
        }
    }
}
