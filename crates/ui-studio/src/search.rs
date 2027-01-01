//! Search: the box at the right of the transport bar that finds commands, tracks and clips by
//! name (#972). The box is in the bar, so it is there with the full mixer window open too.
//!
//! - **Open:** a click in the box, Ctrl+F or Ctrl+K. The commands last run from it show under it,
//!   and once something is typed the results, in groups, the group with the best match first
//!   ([`results`]).
//! - **Take a result:** Up and Down choose, Enter or a click takes it: a command runs as its menu
//!   entry does ([`commands`]), a track or a clip is selected as a click on it does and scrolled
//!   into view. Escape or a click elsewhere closes the list.
//! - **Room:** the box takes what the bar has left, up to [`FIELD_MAX`]. Under [`FIELD_MIN`] it is
//!   an icon button and the field opens in the popup, so no other control moves.
//!
//! Nothing here changes the session until a result is taken.

pub(crate) mod commands;
pub(crate) mod results;

use crate::StudioApp;
use crate::shortcuts::{Action as A, label, pressed};
use crate::theme::{SPACE, TOKENS};
use crate::tokens::chrome as c;
use crate::widgets::value_typing::holds_keyboard;
use egui::{Rect, Sense, Ui, pos2, vec2};
use results::{Group, Hit, Target};
use serde_json::json;
use transit_model::{ClipId, TrackId};

/// The field's width in the bar, at least and at most (points).
pub(crate) const FIELD_MIN: f32 = 150.0;
pub(crate) const FIELD_MAX: f32 = 320.0;
/// The width of the icon button that stands for the field in a narrow bar.
const BUTTON_W: f32 = 28.0;
/// The result list's width.
const LIST_W: f32 = 440.0;
const GLYPH: f32 = 14.0;
/// The left margin of the field's text: the glyph's room.
const TEXT_INSET: i8 = 26;
/// The commands remembered for the list that shows before anything is typed.
pub(crate) const RECENT_MAX: usize = results::GROUP_MAX;
pub(crate) const HINT: &str = "Search everything…";

/// The search box's state: view state, not saved.
#[derive(Debug, Default)]
pub struct SearchState {
    pub(crate) query: String,
    /// The popup is wanted (the field was entered and nothing closed it).
    pub(crate) open: bool,
    /// Give the field the keyboard as soon as it is drawn.
    focus: bool,
    /// The field had the keyboard when it was last drawn. egui takes the focus away on Escape
    /// before the frame's keys are read, so this is what the keys go by.
    typing: bool,
    /// Typing that came while the box was opening, for the field once it has the keyboard.
    early: Vec<egui::Event>,
    /// The chosen result, by what it is and not by its row, so a list that changed under it never
    /// puts another result in its place. `None`: the first that can be taken.
    chosen: Option<Target>,
    /// Keys read this frame, applied once the results are known.
    step: i32,
    take: bool,
    /// An input method has text in the field that is not confirmed yet.
    composing: bool,
    /// The box's left edge ([`held_left`]).
    left: f32,
    pub(crate) layout: SearchLayout,
}

/// The box and its list as last drawn, for `ui.inspect` and tests.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct SearchLayout {
    /// The field in the bar, or the icon button.
    pub rect: [f32; 4],
    pub compact: bool,
    pub open: bool,
    pub query: String,
    pub popup: Option<[f32; 4]>,
    pub rows: Vec<SearchRow>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SearchRow {
    pub group: &'static str,
    pub name: String,
    pub detail: String,
    pub keys: String,
    pub enabled: bool,
    pub chosen: bool,
    pub rect: [f32; 4],
}

/// How far the box's left edge may be from where the bar's content ends and stay put.
const HOLD: f32 = 40.0;

/// The box's left edge for bar content that ends at `free`: the load readout beside it changes its
/// width with every figure (8%, 23%), and the box must not move with it, so the edge stays at the
/// rightmost place it needed until the content ends well before it.
pub(crate) fn held_left(held: f32, free: f32) -> f32 {
    if free > held || held - free > HOLD { free } else { held }
}

fn field_id() -> egui::Id {
    egui::Id::new("global_search_field")
}

/// The keys: Ctrl+F and Ctrl+K anywhere (not while another field has the keyboard), and while the
/// field has it, the list's own. They run before every other handler, so Escape does not also
/// deselect and Enter does not reach the text field.
pub(crate) fn keys(app: &mut StudioApp, ctx: &egui::Context) {
    if app.dialog.is_some() {
        return;
    }
    if !app.search.typing {
        if !ctx.egui_wants_keyboard_input() && pressed(ctx, A::Search) {
            app.search.open = true;
            app.search.focus = true;
        }
        if app.search.open || pressed_on_box(app, ctx) {
            // The field gets the keyboard when it is drawn, later in this frame or in the next one:
            // until then what is typed is held for it, and reaches no handler after this one.
            let typed = take_typing(ctx);
            app.search.early.extend(typed);
            ctx.request_repaint();
        } else {
            app.search.early.clear();
        }
        return;
    }
    let early = std::mem::take(&mut app.search.early);
    ctx.input_mut(|i| {
        i.events.splice(0..0, early);
    });
    // The popup may be open, which holds the global keys: take these here, or the text field would.
    if pressed(ctx, A::SearchClose) {
        // egui already took the focus away: what came with the Escape was still typed into the box.
        let _ = take_typing(ctx);
        close(app, ctx);
        return;
    }
    let s = &mut app.search;
    s.step += i32::from(pressed(ctx, A::SearchNext)) - i32::from(pressed(ctx, A::SearchPrevious));
    // An Enter that comes while an input method has text confirms that text. Only text counts: on
    // Wayland an empty preedit comes with nearly every key, also when nothing is composed.
    let mut confirms = s.composing;
    ctx.input(|i| {
        for e in &i.events {
            match e {
                egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => {
                    s.composing = !text.is_empty();
                    confirms |= s.composing;
                }
                egui::Event::Ime(egui::ImeEvent::Commit(text)) => {
                    s.composing = false;
                    confirms |= !text.is_empty();
                }
                _ => {}
            }
        }
    });
    s.take |= pressed(ctx, A::SearchTake) && !confirms;
}

/// Whether the mouse was pressed on the box in this frame, with nothing over it.
fn pressed_on_box(app: &StudioApp, ctx: &egui::Context) -> bool {
    let [x0, y0, x1, y1] = app.search.layout.rect;
    let rect = Rect::from_min_max(pos2(x0, y0), pos2(x1, y1));
    let at = ctx.input(|i| {
        i.events.iter().find_map(|e| match e {
            egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, .. } if rect.contains(*pos) => Some(*pos),
            _ => None,
        })
    });
    // A bar with no room for the icon has nothing to press there.
    rect.width() >= BUTTON_W && at.is_some_and(|at| !crate::modal::up(ctx) && ctx.layer_id_at(at).is_none_or(|l| l.order == egui::Order::Background))
}

/// Takes this frame's typing out of the input, so none of it reaches the handlers after the box's.
fn take_typing(ctx: &egui::Context) -> Vec<egui::Event> {
    use egui::Event as E;
    let typing = |e: &E| matches!(e, E::Text(_) | E::Key { pressed: true, .. } | E::Copy | E::Cut | E::Paste(_) | E::Ime(_));
    ctx.input_mut(|i| {
        let (typed, rest) = std::mem::take(&mut i.events).into_iter().partition(typing);
        i.events = rest;
        typed
    })
}

fn close(app: &mut StudioApp, ctx: &egui::Context) {
    app.search = SearchState { left: app.search.left, ..SearchState::default() };
    ctx.memory_mut(|m| m.surrender_focus(field_id()));
}

/// Draws the box in what is left of the transport bar (the caller has laid out both ends), and the
/// list under it.
pub(crate) fn show(app: &mut StudioApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    // A result taken here is scrolled to by the panes drawn after the bar in the same frame; a
    // pane that was not drawn then never scrolls to it later.
    app.arrange.reveal = None;
    app.mixer.reveal = None;
    let room = ui.available_rect_before_wrap();
    let left = held_left(app.search.left, room.min.x + SPACE);
    app.search.left = left;
    let width = (room.max.x - SPACE - left).min(FIELD_MAX);
    let compact = width < FIELD_MIN;
    let size = vec2(if compact { BUTTON_W.min(width.max(0.0)) } else { width }, c::CONTROL_HEIGHT);
    let rect = Rect::from_min_size(pos2(left.min(room.max.x), room.center().y - size.y / 2.0), size);
    let mut layout = SearchLayout { rect: crate::arrange::r4(rect), compact, ..SearchLayout::default() };
    let anchor = if compact { button(app, ui, rect) } else { ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| field(app, ui)).inner };
    // A dialog over the app takes the keyboard: the list goes.
    if app.search.open && crate::modal::up(&ctx) {
        close(app, &ctx);
    }
    let mut taken = None;
    let listed = |app: &StudioApp| !blank(app) || !results::find(app, "").is_empty();
    if app.search.open && (compact || listed(app)) {
        let popup = egui::Popup::from_response(&anchor)
            .id(egui::Id::new("global_search_popup"))
            .open(true)
            .close_behavior(egui::PopupCloseBehavior::IgnoreClicks)
            .style(crate::chrome::menu_style_plain as fn(&mut egui::Style))
            .gap(c::COMBO_POPUP_GAP)
            .show(|ui| {
                ui.set_width(LIST_W.min(ui.ctx().content_rect().width() - 4.0 * SPACE));
                if compact {
                    field(app, ui);
                }
                // After the field, so Enter takes from what this frame's typing finds.
                if listed(app) {
                    let groups = results::find(app, &app.search.query);
                    taken = choose(app, &groups);
                    taken = list(app, ui, &groups, &mut layout).or(taken);
                }
            });
        if let Some(p) = popup {
            layout.popup = Some(crate::arrange::r4(p.response.rect));
            let over = |r: Rect| ctx.input(|i| i.pointer.interact_pos().is_some_and(|at| r.contains(at)));
            let (press, release) = ctx.input(|i| (i.pointer.any_pressed(), i.pointer.any_released()));
            let inside = over(p.response.rect);
            // Where the icon has no room there is no box to press.
            let on_box = rect.width() >= BUTTON_W && over(rect);
            if press && !inside && !on_box {
                close(app, &ctx);
            } else if release || press && inside {
                // A press on the list (a disabled row, the scroll bar) keeps the typing. egui takes
                // the keyboard away at the release.
                app.search.focus = true;
            }
        }
    }
    (app.search.step, app.search.take) = (0, false);
    // Tab, or a press elsewhere while no list shows, leaves the field.
    if app.search.open && !app.search.typing && !app.search.focus && !ctx.input(|i| i.pointer.any_down()) {
        close(app, &ctx);
    }
    layout.open = app.search.open;
    layout.query.clone_from(&app.search.query);
    app.search.layout = layout;
    if let Some(target) = taken {
        close(app, &ctx);
        app.take_search_result(target, &ctx);
    }
}

fn blank(app: &StudioApp) -> bool {
    app.search.query.trim().is_empty()
}

/// The text field with its magnifier.
fn field(app: &mut StudioApp, ui: &mut Ui) -> egui::Response {
    let s = &mut app.search;
    let edit = egui::TextEdit::singleline(&mut s.query)
        .id(field_id())
        .hint_text(HINT)
        .margin(egui::Margin { left: TEXT_INSET, right: 6, top: 2, bottom: 2 })
        .desired_width(f32::INFINITY);
    let r = crate::chrome::text_field(ui, edit);
    if std::mem::take(&mut s.focus) && !holds_keyboard(&r) {
        r.request_focus();
        ui.ctx().request_repaint();
    }
    s.typing = holds_keyboard(&r);
    if r.gained_focus() || r.clicked() || r.changed() {
        s.open = true;
    }
    if r.changed() {
        s.chosen = None;
    }
    let ink = if s.typing { TOKENS.text_muted } else { TOKENS.text_faint };
    crate::icons::paint(ui.painter(), pos2(r.rect.min.x + 14.0, r.rect.center().y), crate::icons::Icon::Search, GLYPH, ink);
    crate::help::hover(ui, &r, crate::help::Id::TransportSearch);
    if s.open { r } else { r.on_hover_text(format!("Search commands, tracks and clips ({})", label(A::Search))) }
}

/// The icon button of a narrow bar; the field is in the popup. With no room even for the button
/// nothing is drawn or clickable, and the keys still open the popup there.
fn button(app: &mut StudioApp, ui: &mut Ui, rect: Rect) -> egui::Response {
    let fits = rect.width() >= BUTTON_W;
    let r = ui.interact(rect, egui::Id::new("global_search_button"), if fits { Sense::click() } else { Sense::empty() });
    if fits {
        let fill = if r.hovered() || app.search.open { TOKENS.button_hover } else { TOKENS.button };
        ui.painter().rect_filled(rect, crate::theme::RADIUS, fill);
        crate::icons::paint(ui.painter(), rect.center(), crate::icons::Icon::Search, GLYPH, TOKENS.text);
    }
    crate::help::hover(ui, &r, crate::help::Id::TransportSearch);
    if r.clicked() {
        app.search.open = true;
        app.search.focus = true;
    }
    if !app.search.open {
        app.search.typing = false;
    }
    r.on_hover_text(format!("Search commands, tracks and clips ({})", label(A::Search)))
}

/// Moves the choice by the frame's keys, over rows that cannot be taken, and returns what Enter
/// takes: nothing when the result that was chosen is no longer there.
fn choose(app: &mut StudioApp, groups: &[Group]) -> Option<Target> {
    let free: Vec<Target> = groups.iter().flat_map(|g| &g.hits).filter(|h| h.enabled).map(|h| h.target).collect();
    let s = &mut app.search;
    let (step, take) = (std::mem::take(&mut s.step), std::mem::take(&mut s.take));
    let held = s.chosen.and_then(|t| free.iter().position(|f| *f == t));
    let gone = s.chosen.is_some() && held.is_none();
    let at = held.unwrap_or(0).saturating_add_signed(step as isize).min(free.len().saturating_sub(1));
    s.chosen = free.get(at).copied();
    s.chosen.filter(|_| take && !gone)
}

/// The groups and their rows; returns a clicked one.
fn list(app: &mut StudioApp, ui: &mut Ui, groups: &[Group], layout: &mut SearchLayout) -> Option<Target> {
    let mut clicked = None;
    let note = |ui: &mut Ui, text: String| crate::chrome::menu_note(ui, egui::RichText::new(text).color(TOKENS.text_dim));
    if groups.is_empty() {
        note(ui, "Nothing matches.".into());
        return None;
    }
    let room = (ui.ctx().content_rect().max.y - ui.cursor().min.y - 3.0 * SPACE).max(4.0 * c::ROW_HEIGHT);
    let moved = ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO);
    let keyed = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { .. } | egui::Event::Text(_))));
    egui::ScrollArea::vertical().id_salt("global_search_list").max_height(room).min_scrolled_height(room).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for g in groups {
            note(ui, g.title.into());
            for h in &g.hits {
                let r = row(ui, h, app.search.chosen == Some(h.target));
                if h.enabled && r.hovered() && moved {
                    app.search.chosen = Some(h.target);
                }
                if app.search.chosen == Some(h.target) && keyed {
                    r.scroll_to_me(None);
                }
                if h.enabled && r.clicked() {
                    clicked = Some(h.target);
                }
                layout.rows.push(SearchRow {
                    group: g.title,
                    name: h.name.clone(),
                    detail: h.detail.clone(),
                    keys: h.keys.clone(),
                    enabled: h.enabled,
                    chosen: app.search.chosen == Some(h.target),
                    rect: crate::arrange::r4(r.rect),
                });
            }
            if g.more > 0 {
                note(ui, format!("{} more: keep typing to narrow", g.more));
            }
        }
    });
    clicked
}

/// One result: the name, then the detail and the shortcut at the right.
fn row(ui: &mut Ui, h: &Hit, chosen: bool) -> egui::Response {
    let sense = if h.enabled { Sense::click() } else { Sense::hover() };
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), c::ROW_HEIGHT), Sense::hover());
    // Known by its result, not its place: a click that began on a row which another result has
    // replaced since takes nothing.
    let resp = ui.interact(r, egui::Id::new(("search_result", h.target)), sense);
    if !ui.is_rect_visible(r) {
        return resp;
    }
    if chosen && h.enabled {
        ui.painter().rect_filled(r, crate::theme::RADIUS_SM, TOKENS.button_hover);
    }
    let text = |ui: &Ui, t: egui::RichText, w: f32| {
        egui::WidgetText::from(t).into_galley(ui, Some(egui::TextWrapMode::Truncate), w.max(0.0), egui::TextStyle::Body)
    };
    let put = |ui: &Ui, x: f32, g: std::sync::Arc<egui::Galley>| {
        ui.painter().galley(pos2(x, r.center().y - g.size().y / 2.0), g, TOKENS.text);
    };
    let (name_ink, faint) = if h.enabled { (TOKENS.text, TOKENS.text_dim) } else { (TOKENS.text_faint, TOKENS.text_faint) };
    let mut right = r.max.x - SPACE;
    if !h.keys.is_empty() {
        let g = text(ui, crate::chrome::shortcut(ui.ctx(), h.keys.clone()), r.width() / 3.0);
        right -= g.size().x;
        put(ui, right, g);
        right -= SPACE;
    }
    let x = r.min.x + SPACE;
    let detail = text(ui, egui::RichText::new(&h.detail).size(11.0).color(faint), (right - x) / 2.0);
    let name_w = right - detail.size().x - 2.0 * SPACE - x;
    put(ui, right - detail.size().x, detail);
    put(ui, x, text(ui, egui::RichText::new(&h.name).size(12.0).color(name_ink), name_w));
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, h.enabled, chosen, &h.name));
    if h.enabled { resp } else { resp.on_hover_text("Not available now") }
}

impl crate::UiState {
    /// Makes the command `name` the most recent one: once in the list, newest first, at most
    /// [`RECENT_MAX`].
    fn remember_command(&mut self, name: String) {
        self.recent_commands.retain(|n| *n != name);
        self.recent_commands.insert(0, name);
        self.recent_commands.truncate(RECENT_MAX);
    }
}

impl StudioApp {
    fn take_search_result(&mut self, target: Target, ctx: &egui::Context) {
        match target {
            Target::Command(i) => {
                // The list was drawn from this frame's state, but a command can refuse at any time.
                if let Some(c) = commands::COMMANDS.get(i).filter(|c| c.available(self)) {
                    self.ui.remember_command(c.saved_name());
                    (c.run)(self, ctx);
                }
            }
            Target::Track(t) => self.go_to_track(t),
            Target::Clip(c) => self.go_to_clip(c),
        }
    }

    /// Selects track `t` as a click on its header does and scrolls it into view, opening the
    /// collapsed groups around it. A hidden track cannot be shown so: the Hidden Tracks window opens.
    pub(crate) fn go_to_track(&mut self, t: TrackId) {
        if self.reveal_track(t) {
            self.click_header(t, false, false);
        }
    }

    /// Selects clip `clip` as a click on it does and scrolls the arrangement to it, leaving the
    /// full mixer window. The cursor and the playhead stay.
    pub(crate) fn go_to_clip(&mut self, clip: ClipId) {
        let s = self.engine.session();
        let Some((t, start, end)) = s.find_clip(clip).map(|(t, c)| (t, c.start, c.end())) else { return };
        if !self.reveal_track(t) {
            return;
        }
        self.ui.mixer_full = false;
        self.tracks_selected_by_header = false;
        self.click_clip(clip, false);
        let zoom = &self.engine.session().edit.zoom;
        let l = self.arrange.layout.timeline;
        let view = (f64::from(l[2] - l[0]) * zoom.samples_per_px) as i64;
        // In view: its start, or the middle of a clip longer than the view.
        let seen = zoom.scroll..zoom.scroll.saturating_add(view.max(1));
        if !seen.contains(&start) && !(start < seen.start && end >= seen.end) {
            let to = crate::at_or_after_start(self.engine.session(), start.saturating_sub(view / 8));
            let _ = self.execute_ui("view.scroll", &json!({"to": to}));
        }
    }

    /// Asks both views to scroll to track `t` and opens the groups that tuck it away. False when
    /// it is hidden (the Hidden Tracks window opens) or gone.
    fn reveal_track(&mut self, t: TrackId) -> bool {
        let s = self.engine.session();
        let Some(track) = s.track(t) else { return false };
        if track.hidden {
            self.open_hidden_tracks();
            return false;
        }
        let around: Vec<TrackId> = crate::groups::ancestors(s, track).iter().map(|g| g.id).collect();
        self.ui.collapsed.retain(|g| !around.contains(g));
        self.arrange.reveal = Some(t);
        self.mixer.reveal = Some(t);
        true
    }
}
