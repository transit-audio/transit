//! Mapping table presentation.

use super::*;
use super::{cells, table};
use crate::tokens::chrome as c;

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
/// The stretch columns' least widths, in characters of the table's font, so an empty list and one
/// with a typical port, source and target share one set of columns (the window does not change
/// size or move its header and pinned row when the first mapping is added).
const MIN_PORT_CHARS: usize = 20;
const MIN_TARGET_CHARS: usize = 20;
/// Room for the source editor: the CC or Note combo, the number field and the gap.
const MIN_SOURCE: f32 = cells::KIND_W + 4.0 + cells::NUMBER_W + 4.0;
/// The widest the content-sized columns grow to fit a long name.
const MAX_PORT: f32 = 220.0;
const MAX_SOURCE: f32 = 170.0;
const MAX_TARGET: f32 = 360.0;
const COLUMN_GAP: f32 = 8.0;
/// The table's columns: the nine named ones and the scroll bar's room after them.
const COLUMNS: f32 = 10.0;
/// The last column holds nothing: with the gap before it, it keeps the list's floating scroll bar
/// at its widest (on hover, with its insets: `chrome.scroll.hover` and two `chrome.scroll.inset`)
/// clear of the row buttons under it.
const SCROLL_ROOM: f32 = c::SCROLL_HOVER + 2.0 * c::SCROLL_INSET - COLUMN_GAP;
pub(super) const ROW_H: f32 = 24.0;
const HEADER_H: f32 = 20.0;
/// The labels each button column shows in its states: a row's Learn, Listening... and Replace, and
/// its Delete, Discard and Cancel. The columns are as wide as their widest label's button.
/// Each with whether it takes the option look.
const LEARN_LABELS: [(&str, bool); 3] = [("Learn", false), ("Listening...", true), ("Replace", true)];
const LAST_LABELS: [(&str, bool); 3] = [("Delete", false), ("Discard", false), ("Cancel", false)];
/// Every Scope cell's face: the column is as wide as the widest.
const SCOPE_LABELS: [&str; 4] = ["Session", "Session (overridden)", "Controller", "Controller (overridden)"];

/// What the window measured of itself in its last pass: what its frame adds around the body's
/// content rectangle (the title bar, the 1 px edge and `chrome.toolBody.padding` on every side),
/// and the height of the lines above the table. Its size limits are built from these, so the
/// limits are the room the content takes, whatever its fonts and text wrapping.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measured {
    pub chrome: egui::Vec2,
    pub top: f32,
}

impl Default for Measured {
    /// Before the first pass: the tokens' frame (the title bar, the edge and the body padding) and
    /// no lines above the table; the window grows to its content in that invisible pass.
    fn default() -> Self {
        let edge = 1.0;
        Measured {
            chrome: egui::vec2(2.0 * (c::TOOL_BODY_PADDING[1] + edge), c::TITLE_BAR_HEIGHT + 2.0 * (c::TOOL_BODY_PADDING[0] + edge)),
            top: 0.0,
        }
    }
}

/// The window's size limits (outer rectangle, in points) on a screen whose content area is
/// `content`: the table's natural width up to 1.5 times it; from the lines above the table, the
/// header, three rows (the same room with none stored: the empty list keeps its place) and the
/// pinned row under them, inside the frame and the body padding, up to the content height under
/// the transport bar.
pub fn window_bounds(content: egui::Vec2, cols: StretchWidths, m: Measured) -> (egui::Vec2, egui::Vec2) {
    let natural = table_width(cols) + m.chrome.x;
    let gap = crate::theme::SPACE / 2.0;
    let list = least_list(gap);
    let hbar = if natural > content.x { HSCROLL_BAR } else { 0.0 };
    let min = egui::vec2(natural.min(content.x), m.chrome.y + m.top + HEADER_H + gap + list + gap + ROW_H + hbar);
    let max = egui::vec2((natural * 1.5).min(content.x).max(min.x), (content.y - crate::theme::TRANSPORT_H).max(min.y));
    (min, max)
}

/// The least the list shows: three whole rows, each with the gap the table leaves under a row.
fn least_list(gap: f32) -> f32 {
    3.0 * (ROW_H + gap)
}

/// The room a horizontal scroll bar takes under the table when the screen is narrower than the
/// table (its width and its two insets; not floating, so it never covers the pinned row).
const HSCROLL_BAR: f32 = c::SCROLL_HOVER + 2.0 * c::SCROLL_INSET;

/// The table at its natural width: every column at its width and the gaps between them.
fn table_width(cols: StretchWidths) -> f32 {
    cols.port
        + COL_CH
        + cols.source
        + cols.target
        + COL_RANGE
        + COL_THRU
        + cols.scope
        + cols.learn
        + cols.last
        + SCROLL_ROOM
        + COLUMN_GAP * (COLUMNS - 1.0)
}

/// The stored size clamped to `bounds`; the default (natural width, ten rows) when it is unusable.
fn window_size(stored: [f32; 2], bounds: (egui::Vec2, egui::Vec2)) -> egui::Vec2 {
    let (min, max) = bounds;
    let size = if stored.iter().all(|v| v.is_finite() && *v > 0.0) { egui::vec2(stored[0], stored[1]) } else { min };
    size.clamp(min, max)
}

/// The widths of the stretch columns at which the longest port, source and target among the rows
/// show whole (within the caps; the floors for a short or empty list), and of the Scope and button
/// columns at which every face and label they can show is whole.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StretchWidths {
    pub port: f32,
    pub source: f32,
    pub target: f32,
    pub scope: f32,
    pub learn: f32,
    pub last: f32,
}

/// The columns' natural widths for `rows`, measured in the fonts they draw with: the cells' text
/// in the table's font, the Scope faces as [`crate::chrome_pick::Combo`] sizes them, and the row
/// buttons as egui sizes a button (its label and `chrome.button.padding` a side), so no label is
/// cut at any scale or with any font.
pub fn stretch_widths(ctx: &egui::Context, rows: &[Row]) -> StretchWidths {
    stretch_widths_for(ctx, rows, 0.0)
}

/// [`stretch_widths`] with the least Target width the draft row asks for (its chip and the whole
/// hint; 0 when it has no chip).
pub fn stretch_widths_for(ctx: &egui::Context, rows: &[Row], draft_target: f32) -> StretchWidths {
    let font = crate::theme::mono(ctx, 12.0);
    let chars = |n: usize| ctx.fonts_mut(|fonts| fonts.layout_no_wrap("0".repeat(n), font.clone(), Color32::WHITE).size().x) + 4.0;
    let longest = |f: &dyn Fn(&Row) -> &str, lo: f32, hi: f32| {
        let w = rows
            .iter()
            .map(|r| ctx.fonts_mut(|fonts| fonts.layout_no_wrap(f(r).to_string(), font.clone(), Color32::WHITE).size().x))
            .fold(0.0, f32::max);
        (w + 4.0).clamp(lo, hi)
    };
    let widest = |widths: &mut dyn Iterator<Item = f32>| widths.fold(0.0, f32::max).ceil();
    StretchWidths {
        // The first column's text starts at the rows' left inset.
        port: longest(&|r| r.port.as_str(), chars(MIN_PORT_CHARS), MAX_PORT) + cells::ROW_INSET,
        source: longest(&|r| r.source.as_str(), MIN_SOURCE, MAX_SOURCE),
        target: longest(&|r| r.target.as_str(), chars(MIN_TARGET_CHARS).max(draft_target.min(MAX_TARGET)), MAX_TARGET),
        scope: widest(&mut SCOPE_LABELS.iter().map(|l| crate::chrome_pick::face_width(ctx, l))),
        learn: widest(&mut LEARN_LABELS.iter().map(|&(l, go)| cells::button_width(ctx, l, go))),
        last: widest(&mut LAST_LABELS.iter().map(|&(l, go)| cells::button_width(ctx, l, go))),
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

/// The table's columns, shared by the list and the pinned row under it so their cells line up:
/// every column at its natural width, the stretch columns each with a third of the `extra` room a
/// wider window gives. Each width is set here rather than left to egui's remainder columns, whose
/// sharing out does not honor their least widths (the table overflowed the content by the
/// difference).
fn columns(tb: egui_extras::TableBuilder<'_>, cols: StretchWidths, extra: f32) -> egui_extras::TableBuilder<'_> {
    let more = extra.max(0.0) / 3.0;
    tb.column(egui_extras::Column::exact(cols.port + more).clip(true))
        .column(egui_extras::Column::exact(COL_CH))
        .column(egui_extras::Column::exact(cols.source + more).clip(true))
        .column(egui_extras::Column::exact(cols.target + more).clip(true))
        .column(egui_extras::Column::exact(COL_RANGE))
        .column(egui_extras::Column::exact(COL_THRU))
        .column(egui_extras::Column::exact(cols.scope))
        .column(egui_extras::Column::exact(cols.learn))
        .column(egui_extras::Column::exact(cols.last))
        .column(egui_extras::Column::exact(SCROLL_ROOM))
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

/// The list (the header and the stored rows, scrolling, its rows at most `list_h` high) and the
/// row pinned under it (the draft row, or Add mapping), on one set of columns.
fn tables(app: &mut StudioApp, ui: &mut egui::Ui, rows: &[Row], cols: StretchWidths, list_h: f32, cx: &mut table::Ctx) {
    let mono = cx.mono.clone();
    let least = least_list(ui.spacing().item_spacing.y);
    let extra = ui.available_width() - table_width(cols);
    let mut tb = egui_extras::TableBuilder::new(ui)
        .id_salt("midi_mappings")
        .striped(true)
        .resizable(false)
        .vscroll(true)
        .auto_shrink([false, false])
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .min_scrolled_height(least)
        .max_scroll_height(list_h);
    let e = &mut app.midi_learn.edit;
    if e.scroll_to
        && let Some(i) = e.selected.as_ref().and_then(|k| rows.iter().position(|r| r.key == *k))
    {
        tb = tb.scroll_to_row(i, Some(egui::Align::Center));
        e.scroll_to = false;
    }
    let list = columns(tb, cols, extra)
        .header(HEADER_H, |mut h| {
            for (k, name) in ["Port", "Ch", "Source", "Target", "Range", "Pass through", "Scope"].into_iter().enumerate() {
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
                table::stored_row(app, &mut tr, &rows[i], cx);
            });
        });
    app.midi_learn.edit.push("list", "viewport", list.inner_rect);
    if rows.is_empty() {
        empty_text(ui, list.inner_rect);
    }
    if app.midi_learn.edit.draft.is_some() {
        columns(
            egui_extras::TableBuilder::new(ui)
                .id_salt("midi_mappings_draft")
                .resizable(false)
                .vscroll(false)
                .auto_shrink([false, true])
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center)),
            cols,
            extra,
        )
        .body(|mut body| body.row(ROW_H, |mut tr| table::draft_row(app, &mut tr, cx)));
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
}

/// The empty list's line, centered in the row area (the design language's empty state).
fn empty_text(ui: &egui::Ui, area: Rect) {
    let width = (area.width() - 2.0 * cells::ROW_INSET).max(0.0);
    let galley = ui.painter().layout(EMPTY_TEXT.to_string(), egui::FontId::proportional(12.0), TOKENS.text_dim, width);
    let pos = pos2(area.center().x - galley.size().x / 2.0, area.center().y - galley.size().y / 2.0);
    ui.painter().with_clip_rect(area).galley(pos, galley, TOKENS.text_dim);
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
    let draft_chip = app.midi_learn.edit.draft.clone().and_then(|d| table::chip_text(app, &d));
    let cols = stretch_widths_for(ctx, &rows, draft_chip.map_or(0.0, |c| table::draft_target_floor(ctx, &c)));
    let measured = app.midi_learn.window_measured;
    let screen = ctx.content_rect().size();
    let bounds = window_bounds(screen, cols, measured);
    let size = window_size(app.ui.midi_mappings.size, bounds);
    // A screen narrower than the table: the window stays on it and the table scrolls sideways.
    let narrow = table_width(cols) + measured.chrome.x > screen.x;
    let takeover_w =
        [MapMode::Scaled, MapMode::Jump, MapMode::Pickup].iter().map(|m| crate::chrome_pick::face_width(ctx, m.label())).fold(0.0, f32::max).ceil();
    let mut content = Rect::NOTHING;
    let mut top = measured.top;
    let dropped = app.midi_learn.dropped;
    let mut takeover = app.ui.midi_takeover;
    let ports = app.mapping_ports();
    let mut cx = table::Ctx { mono: crate::theme::mono(ctx, 12.0), ports: &ports, evs: Vec::new(), range_fields: Vec::new() };
    let r = crate::theme::window(ctx, "MIDI Mappings")
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        // egui takes a window's size limits as its outer size (the frame and title bar included).
        .min_size(bounds.0)
        .max_size(bounds.1)
        .default_size(size)
        .default_pos(egui::pos2(ctx.content_rect().center().x - size.x / 2.0, crate::theme::TRANSPORT_H + 80.0))
        .show(ctx, |ui| {
            // The body's content rectangle: the frame's edge and the body padding around it.
            content = ui.max_rect();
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
                    crate::chrome_pick::Combo::new("mm_takeover", takeover.label()).width(takeover_w).show(ui, |ui| {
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
            top = ui.cursor().min.y - content.min.y;
            // The list scrolls; the pinned row under it (the draft or Add mapping) stays in view.
            let gap = ui.spacing().item_spacing.y;
            let hbar = if narrow { HSCROLL_BAR } else { 0.0 };
            let list_h = (ui.available_height() - HEADER_H - gap - gap - ROW_H - hbar).max(least_list(gap));
            if narrow {
                ui.scope(|ui| {
                    // The sideways bar takes its own room under the pinned row; the list's own bar
                    // floats as everywhere (so the list and the pinned row keep one set of columns).
                    ui.spacing_mut().scroll.floating = false;
                    egui::ScrollArea::horizontal().id_salt("mm_sideways").auto_shrink([false, true]).show(ui, |ui| {
                        ui.spacing_mut().scroll.floating = true;
                        ui.set_width(table_width(cols));
                        tables(app, ui, &rows, cols, list_h, &mut cx);
                    });
                });
            } else {
                tables(app, ui, &rows, cols, list_h, &mut cx);
            }
        });
    if let Some(r) = r {
        let rect = r.response.rect;
        app.midi_learn.window = mixer::r4(rect);
        app.ui.midi_mappings.size = window_size([rect.width(), rect.height()], bounds).into();
        if content.is_positive() {
            app.midi_learn.window_measured = Measured { chrome: rect.size() - content.size(), top };
            app.midi_learn.edit.push("window", "content", content);
        }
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
