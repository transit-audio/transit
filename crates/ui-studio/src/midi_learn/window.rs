//! Mapping table presentation.

use super::*;
use super::{cells, table};

pub(super) fn kind_color(over: bool) -> Color32 {
    if over { TOKENS.text_dim } else { TOKENS.text }
}

/// Natural widths of the table's fixed columns, then the least widths of its stretch columns.
/// Room for the channel editor's face (`any` and its chevron).
const COL_CH: f32 = 44.0;
/// Every Range field takes one width, room for the widest value it shows (`100.0%`, about 65
/// points in the drag value's font, measured), so the fields line up from row to row whatever
/// their values (#496); the column holds the two fields and the gap between them.
pub(super) const RANGE_FIELD_W: f32 = 68.0;
pub(super) const RANGE_GAP: f32 = 8.0;
const COL_RANGE: f32 = 2.0 * RANGE_FIELD_W + RANGE_GAP;
const COL_THRU: f32 = 90.0;
const COL_SCOPE: f32 = 176.0;
const COL_LEARN: f32 = 90.0;
const COL_DELETE: f32 = 64.0;
const MIN_PORT: f32 = 70.0;
/// Room for the source editor: the CC or Note combo, the number field and the gap.
const MIN_SOURCE: f32 = cells::KIND_W + 4.0 + cells::NUMBER_W + 4.0;
const MIN_TARGET: f32 = 130.0;
/// The widest the content-sized columns grow to fit a long name.
const MAX_PORT: f32 = 220.0;
const MAX_SOURCE: f32 = 170.0;
const MAX_TARGET: f32 = 360.0;
const COLUMN_GAP: f32 = 8.0;
const COLUMNS: f32 = 9.0;
pub(super) const ROW_H: f32 = 24.0;
const HEADER_H: f32 = 20.0;
/// The Takeover row: a combo box and its line of text.
const TAKEOVER_H: f32 = 28.0;
/// What the window adds to its size limits (measured): the title bar and frame heights; the width limits are the outer width.
const CHROME: egui::Vec2 = egui::vec2(0.0, 36.0);
/// Room the table keeps beside the window's content edge.
const SIDE_ROOM: f32 = 24.0;
/// The vertical scrollbar's room at the table's right edge.
const SCROLLBAR_W: f32 = 14.0;

/// The window's size limits (outer rectangle, in points) on a screen whose content area is
/// `content`: the table's natural width up to 1.5 times it, and from the Takeover row, the header,
/// three rows and the pinned row under them up to the content height under the transport bar.
pub fn window_bounds(content: egui::Vec2, cols: StretchWidths) -> (egui::Vec2, egui::Vec2) {
    let natural = natural_width(cols);
    let min = egui::vec2(natural.min(content.x), TAKEOVER_H + HEADER_H + 4.0 * ROW_H + CHROME.y);
    let max = egui::vec2((natural * 1.5).min(content.x).max(min.x), (content.y - crate::theme::TRANSPORT_H).max(min.y));
    (min, max)
}

/// The table at its natural width: every column at its width, the gaps, the scrollbar and the
/// window's margins.
fn natural_width(cols: StretchWidths) -> f32 {
    cols.port
        + COL_CH
        + cols.source
        + cols.target
        + COL_RANGE
        + COL_THRU
        + COL_SCOPE
        + COL_LEARN
        + COL_DELETE
        + COLUMN_GAP * COLUMNS
        + SCROLLBAR_W
        + SIDE_ROOM
}

/// The stored size clamped to `bounds`; the default (natural width, ten rows) when it is unusable.
fn window_size(stored: [f32; 2], bounds: (egui::Vec2, egui::Vec2)) -> egui::Vec2 {
    let (min, max) = bounds;
    let size = if stored.iter().all(|v| v.is_finite() && *v > 0.0) { egui::vec2(stored[0], stored[1]) } else { min };
    size.clamp(min, max)
}

/// The widths of the stretch columns at which the longest port, source and target among the rows
/// show whole (within the caps; the floors for a short or empty list).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StretchWidths {
    pub port: f32,
    pub source: f32,
    pub target: f32,
}

/// The stretch columns' natural widths for `rows`, measured in the table's font.
pub fn stretch_widths(ctx: &egui::Context, rows: &[Row]) -> StretchWidths {
    let font = crate::theme::mono(ctx, 12.0);
    let longest = |f: &dyn Fn(&Row) -> &str, lo: f32, hi: f32| {
        let w = rows
            .iter()
            .map(|r| ctx.fonts_mut(|fonts| fonts.layout_no_wrap(f(r).to_string(), font.clone(), Color32::WHITE).size().x))
            .fold(0.0, f32::max);
        (w + 4.0).clamp(lo, hi)
    };
    StretchWidths {
        // The first column's text starts at the rows' left inset.
        port: longest(&|r| r.port.as_str(), MIN_PORT, MAX_PORT) + cells::ROW_INSET,
        source: longest(&|r| r.source.as_str(), MIN_SOURCE, MAX_SOURCE),
        target: longest(&|r| r.target.as_str(), MIN_TARGET, MAX_TARGET),
    }
}

/// `text` with its middle replaced by an ellipsis until it fits `width`.
pub(super) fn middle_fit(ui: &egui::Ui, text: &str, font: &egui::FontId, width: f32) -> String {
    let wide = |t: &str| ui.painter().layout_no_wrap(t.to_string(), font.clone(), Color32::WHITE).size().x;
    if wide(text) <= width {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    for keep in (2..chars.len()).rev() {
        let head: String = chars[..keep.div_ceil(2)].iter().collect();
        let tail: String = chars[chars.len() - keep / 2..].iter().collect();
        let t = format!("{head}\u{2026}{tail}");
        if wide(&t) <= width {
            return t;
        }
    }
    "\u{2026}".to_string()
}

/// The table's columns, shared by the list and the pinned row under it so their cells line up.
fn columns(tb: egui_extras::TableBuilder<'_>, cols: StretchWidths) -> egui_extras::TableBuilder<'_> {
    tb.column(egui_extras::Column::remainder().at_least(cols.port).clip(true))
        .column(egui_extras::Column::exact(COL_CH))
        .column(egui_extras::Column::remainder().at_least(cols.source).clip(true))
        .column(egui_extras::Column::remainder().at_least(cols.target).clip(true))
        .column(egui_extras::Column::exact(COL_RANGE))
        .column(egui_extras::Column::exact(COL_THRU))
        .column(egui_extras::Column::exact(COL_SCOPE))
        .column(egui_extras::Column::exact(COL_LEARN))
        .column(egui_extras::Column::exact(COL_DELETE))
}

/// The window closed: the draft and the editors go, and a learn the window armed is canceled.
fn close_editing(app: &mut StudioApp) {
    let e = &app.midi_learn.edit;
    if e.learning.is_some() {
        app.cancel_window_learn();
    }
    let e = &mut app.midi_learn.edit;
    if e.draft.is_some() || e.dismissed || e.row_source.is_some() || e.row_conflict.is_some() || e.picker.is_some() || e.selected.is_some() {
        *e = super::edit::Edit { recent: std::mem::take(&mut e.recent), ..Default::default() };
    }
}

/// Editing state that names a row which is gone lets go of it.
fn prune(app: &mut StudioApp, rows: &[Row]) {
    let has = |k: &RowId| rows.iter().any(|r| r.key == *k);
    let e = &mut app.midi_learn.edit;
    if e.selected.as_ref().is_some_and(|k| !has(k)) {
        e.selected = None;
    }
    if e.row_source.as_ref().is_some_and(|(k, _)| !has(k)) {
        e.row_source = None;
    }
    if e.row_conflict.as_ref().is_some_and(|(k, _)| !has(k)) {
        e.row_conflict = None;
    }
    if e.note.as_ref().is_some_and(|(k, _)| !has(k)) {
        e.note = None;
    }
    if matches!(&e.picker, Some(PickerFor::Row(k)) if !has(k)) {
        e.picker = None;
    }
}

/// Window > MIDI Mappings.
pub fn window(app: &mut StudioApp, ctx: &egui::Context) {
    app.midi_learn.window = [0.0; 4];
    app.midi_learn.edit.hits.clear();
    app.midi_learn.edit.menu.clear();
    if !app.ui.midi_mappings.open {
        close_editing(app);
        return;
    }
    app.check_window_learn();
    // The note of a target that already had a mapping goes at the next press or key.
    if app.midi_learn.edit.note.is_some()
        && ctx.input(|i| {
            i.events.iter().any(|e| matches!(e, egui::Event::PointerButton { pressed: true, .. } | egui::Event::Key { pressed: true, .. }))
        })
    {
        app.midi_learn.edit.note = None;
    }
    let mut open = true;
    let rows = rows(app);
    prune(app, &rows);
    if rows.is_empty() && app.midi_learn.edit.draft.is_none() && !app.midi_learn.edit.dismissed {
        app.midi_learn.edit.draft = Some(Draft::new());
    }
    let cols = stretch_widths(ctx, &rows);
    let bounds = window_bounds(ctx.content_rect().size(), cols);
    let size = window_size(app.ui.midi_mappings.size, bounds);
    let dropped = app.midi_learn.dropped;
    let mut takeover = app.ui.midi_takeover;
    let ports = app.mapping_ports();
    let mut cx = table::Ctx { mono: crate::theme::mono(ctx, 12.0), ports: &ports, evs: Vec::new(), range_fields: Vec::new() };
    let r = crate::theme::window(ctx, "MIDI Mappings")
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .min_size(bounds.0 - CHROME)
        .max_size(bounds.1 - CHROME)
        .default_size(size - CHROME)
        .default_pos(egui::pos2(ctx.content_rect().center().x - size.x / 2.0, crate::theme::TRANSPORT_H + 80.0))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Hover a control for what it does.").color(TOKENS.text_dim).size(11.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    crate::help::header_button(app, ui, crate::help::Id::MidiMappingsWindow)
                });
            });
            if dropped > 0 {
                ui.label(
                    egui::RichText::new(format!(
                        "{dropped} controller button presses or learn messages were dropped (the UI was not draining fast enough)."
                    ))
                    .color(TOKENS.record),
                );
            }
            ui.horizontal(|ui| {
                ui.label("Takeover");
                crate::chrome::field(ui, |ui| {
                    crate::chrome_pick::Combo::new("mm_takeover", takeover.label()).width(90.0).show(ui, |ui| {
                        for m in [MapMode::Scaled, MapMode::Jump, MapMode::Pickup] {
                            crate::chrome_pick::choice_value(ui, &mut takeover, m, m.label());
                        }
                    })
                });
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(match takeover {
                            MapMode::Scaled => "A knob moves a control toward it and they meet at the end of the knob's travel.",
                            MapMode::Jump => "A control takes the knob's value at once.",
                            MapMode::Pickup => "A control waits until the knob passes through its value.",
                        })
                        .color(TOKENS.text_dim),
                    )
                    .truncate(),
                );
            });
            if rows.is_empty() {
                ui.add(egui::Label::new(egui::RichText::new(EMPTY_TEXT).color(TOKENS.text_dim)).wrap());
            }
            let mono = cx.mono.clone();
            // The list scrolls; the pinned row under it (the draft or Add mapping) stays in view.
            let pinned = ROW_H + ui.spacing().item_spacing.y;
            let scroll_h = (ui.available_height() - HEADER_H - 4.0 - pinned).max(3.0 * ROW_H);
            let mut tb = egui_extras::TableBuilder::new(ui)
                .id_salt("midi_mappings")
                .striped(true)
                .resizable(false)
                .vscroll(true)
                .auto_shrink([false, false])
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .min_scrolled_height(if rows.is_empty() { 0.0 } else { 3.0 * ROW_H })
                .max_scroll_height(if rows.is_empty() { 0.0 } else { scroll_h });
            let e = &mut app.midi_learn.edit;
            if e.scroll_to
                && let Some(i) = e.selected.as_ref().and_then(|k| rows.iter().position(|r| r.key == *k))
            {
                tb = tb.scroll_to_row(i, Some(egui::Align::Center));
                e.scroll_to = false;
            }
            columns(tb, cols)
                .header(HEADER_H, |mut h| {
                    for (k, name) in ["Port", "Ch", "Source", "Target", "Range", "Pass through", "Scope", "", ""].into_iter().enumerate() {
                        h.col(|ui| {
                            if k == 0 {
                                ui.add_space(cells::ROW_INSET);
                            }
                            ui.label(egui::RichText::new(name).font(mono.clone()).strong().color(TOKENS.text_dim));
                        });
                    }
                })
                .body(|body| {
                    body.rows(ROW_H, rows.len(), |mut tr| {
                        let i = tr.index();
                        table::stored_row(app, &mut tr, &rows[i], &mut cx);
                    });
                });
            if app.midi_learn.edit.draft.is_some() {
                columns(
                    egui_extras::TableBuilder::new(ui)
                        .id_salt("midi_mappings_draft")
                        .resizable(false)
                        .vscroll(false)
                        .auto_shrink([false, true])
                        .cell_layout(egui::Layout::left_to_right(egui::Align::Center)),
                    cols,
                )
                .body(|mut body| body.row(ROW_H, |mut tr| table::draft_row(app, &mut tr, &mut cx)));
            } else {
                let add = cells::add_row(ui);
                app.midi_learn.edit.push("add", "row", add.rect);
                app.midi_learn.edit.push(
                    "add",
                    "text",
                    Rect::from_min_size(pos2(add.rect.min.x + cells::ROW_INSET, add.rect.min.y), egui::vec2(0.0, add.rect.height())),
                );
                if add.clicked() {
                    app.midi_learn.edit.draft = Some(Draft::new());
                }
            }
        });
    if let Some(r) = r {
        let rect = r.response.rect;
        app.midi_learn.window = mixer::r4(rect);
        app.ui.midi_mappings.size = window_size([rect.width(), rect.height()], bounds).into();
    }
    let table::Ctx { evs, range_fields, .. } = cx;
    app.midi_learn.range_fields = range_fields;
    app.ui.midi_mappings.open = open;
    app.ui.midi_takeover = takeover;
    // Where the last press went: outside the window, a mapping completed later leaves the keyboard
    // where the user took it (the next draft row does not ask for it).
    let w = app.midi_learn.window;
    if let Some(p) = ctx.input(|i| if i.pointer.any_pressed() { i.pointer.interact_pos() } else { None })
        && !egui::Popup::is_any_open(ctx)
    {
        app.midi_learn.edit.away = !(w[0] <= p.x && p.x <= w[2] && w[1] <= p.y && p.y <= w[3]);
    }
    // A press outside the row being typed into ends its editors.
    let outside = app
        .midi_learn
        .edit
        .row_source
        .as_ref()
        .and_then(|(k, _)| rows.iter().position(|r| r.key == *k))
        .and_then(|i| app.midi_learn.edit.hit(&i.to_string(), "row"));
    if let Some(row) = outside
        && !egui::Popup::is_any_open(ctx)
        && ctx.input(|i| {
            i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !(row[0] <= p.x && p.x <= row[2] && row[1] <= p.y && p.y <= row[3]))
        })
    {
        app.midi_learn.edit.row_source = None;
    }
    app.mapping_events(&rows, evs);
}

/// What a row of the window can do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Learn,
    Cancel,
    Delete,
    Range(f32, f32),
    PassThrough(bool),
}

impl StudioApp {
    /// Does a window row's action through the engine commands.
    pub(crate) fn mapping_row_action(&mut self, row: &Row, action: Action) -> Result<Value, String> {
        let scope = row.scope;
        match action {
            Action::Learn => {
                let target: ControlTarget = row.target_id.parse()?;
                let target = self.session_form(&target).ok_or("no track at that position")?;
                self.window_learn(Origin::Row(row.key.clone()), &target, scope)
            }
            Action::Cancel => self.run("midi.learn_cancel", json!({})),
            // A transport row is one port's: the other ports' same button stays.
            Action::Delete if !row.key.port.is_empty() => {
                self.run("midi.unmap", json!({"target": row.target_id, "scope": scope, "port": row.key.port}))
            }
            Action::Delete => self.run("midi.unmap", json!({"target": row.target_id, "scope": scope})),
            Action::Range(..) | Action::PassThrough(_) => {
                let target: ControlTarget = row.target_id.parse()?;
                let set: &MappingSet = match scope {
                    Scope::Session => &self.engine.session().midi_mappings,
                    Scope::Profile => self.engine.midi_profile(),
                };
                let old = set.for_target(&target).cloned().ok_or("that mapping is gone")?;
                let (mode, lo, hi, pass_through) = match action {
                    Action::Range(lo, hi) => (old.mode, lo, hi, old.pass_through),
                    Action::PassThrough(p) => (old.mode, old.min, old.max, p),
                    _ => (old.mode, old.min, old.max, old.pass_through),
                };
                let channel = old.source.channel.map_or(json!("any"), |c| json!(c + 1));
                self.run(
                    "midi.map",
                    json!({
                        "source": {"port": old.source.port, "channel": channel, "kind": old.source.kind, "number": old.source.number},
                        "target": row.target_id,
                        "scope": scope,
                        "mode": mode,
                        "range": [lo, hi],
                        "toggle": old.toggle,
                        "pass_through": pass_through,
                    }),
                )
            }
        }
    }
}
