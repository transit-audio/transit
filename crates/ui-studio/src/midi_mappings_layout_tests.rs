#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The MIDI Mappings window's layout (#142, the maintainer's check at 150 percent): every control
//! lies inside the body's content rectangle (the frame's edge and `chrome.toolBody.padding` in from
//! the window on every side) and is not cut by its cell, a button's focus ring stays inside the
//! window, and no button or face label is cut. Checked at 1x and at 1.5 pixels per point (Windows
//! at 150 percent: the native scale, as the operating system reports it), with the app's bundled
//! fonts, for the empty window, one row, several rows in their button states, a scrolling list at
//! the window's minimum size and after a resize, and a screen narrower than the table.
use super::*;
use crate::midi_learn::{self, Action, Conflict, RowId};
use crate::tokens::chrome as c;
use egui::{Rect, pos2};
use transit_model::{Control, ControlTarget, MidiSource, Scope, SourceKind, Strip};

/// Floating-point and pixel-snapping room.
const TOL: f32 = 0.5;
const ROW: f32 = 24.0;

struct Rig {
    app: StudioApp,
    ctx: egui::Context,
    ppp: f32,
    /// The screen in points.
    screen: (f32, f32),
    time: f64,
    /// The text shapes the window painted in the last frame as (text, rect, clip rect).
    texts: Vec<(String, Rect, Rect)>,
    window_texts: Texts,
    tracks: Vec<TrackId>,
    /// The screen is narrower than the table: the table scrolls sideways inside the content.
    sideways: bool,
}

/// A text shape as (its text, rect, clip). A galley egui truncated keeps its whole text in its job
/// while it draws the cut text and an ellipsis, so an elided one is recorded with the ellipsis.
fn collect(shape: &egui::epaint::Shape, clip: Rect, out: &mut Vec<(String, Rect, Rect)>) {
    match shape {
        egui::epaint::Shape::Text(t) => {
            let text = if t.galley.elided { format!("{}\u{2026}", t.galley.text()) } else { t.galley.text().to_string() };
            out.push((text, t.visual_bounding_rect(), clip));
        }
        egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| collect(s, clip, out)),
        _ => {}
    }
}

type Texts = std::sync::Arc<std::sync::Mutex<Vec<(String, Rect, Rect)>>>;

/// Reads the text the window's own layer painted at the end of each pass (what lies under the
/// window on other layers is not the window's).
struct WindowTexts(Texts);

impl egui::Plugin for WindowTexts {
    fn debug_name(&self) -> &'static str {
        "midi_mappings_layout_texts"
    }

    fn on_end_pass(&mut self, ui: &mut egui::Ui) {
        let layer = crate::layout_gate::window("MIDI Mappings");
        let mut found = Vec::new();
        ui.ctx().graphics(|g| {
            if let Some(list) = g.get(layer) {
                for e in list.all_entries() {
                    collect(&e.shape, e.clip_rect, &mut found);
                }
            }
        });
        *self.0.lock().unwrap() = found;
    }
}

impl Rig {
    /// A 1920 x 1080 pixel screen at `ppp` (or `screen` points), the bundled fonts.
    fn new(ppp: f32, screen: Option<(f32, f32)>) -> Self {
        let app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::fonts::bundled_for_tests());
        let window_texts = Texts::default();
        ctx.add_plugin(WindowTexts(window_texts.clone()));
        let sideways = screen.is_some();
        let screen = screen.unwrap_or((1920.0 / ppp, 1080.0 / ppp));
        let mut r = Rig { app, ctx, ppp, screen, time: 1.0, texts: Vec::new(), window_texts, tracks: Vec::new(), sideways };
        r.frames(3);
        r
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        self.time += 1.0 / 60.0;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(self.screen.0, self.screen.1))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(self.ppp);
        self.app.raw_input_hook(&mut raw);
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        self.texts = self.window_texts.lock().unwrap().clone();
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame(Vec::new());
        }
    }

    /// `n` session mappings, each on its own track's volume.
    fn rows(&mut self, n: u8) {
        for cc in 0..n {
            let r = self.app.run("track.new", json!({"kind": "audio", "format": "stereo", "name": format!("Track {cc}")})).unwrap();
            let t = TrackId(r["tracks"][0].as_u64().unwrap());
            self.tracks.push(t);
            self.map(&format!("track:{}:volume", t.0), cc, Scope::Session);
        }
    }

    fn map(&mut self, target: &str, cc: u8, scope: Scope) {
        let source = json!({"port": "Keyboard Controller", "channel": 1, "kind": "cc", "number": cc});
        self.app.run("midi.map", json!({"source": source, "target": target, "scope": scope})).unwrap();
    }

    /// Opens the window and drags its corner past its minimum size (a window opens taller than its
    /// minimum while the list takes the room it is offered in the window's first pass).
    fn open(&mut self) {
        self.app.ui.midi_mappings.size = [0.0, 0.0];
        self.app.run("window.midi_mappings", json!({"value": true})).unwrap();
        self.frames(8);
        let corner = self.window().right_bottom() - egui::vec2(3.0, 3.0);
        self.drag(corner, corner - egui::vec2(600.0, 600.0));
    }

    fn window(&self) -> Rect {
        self.ctx.memory(|m| m.area_rect(crate::layout_gate::window("MIDI Mappings").id)).expect("the window is drawn")
    }

    fn drag(&mut self, from: egui::Pos2, to: egui::Pos2) {
        let b = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        self.frame(vec![egui::Event::PointerMoved(from)]);
        self.frame(vec![b(from, true)]);
        for i in 1..=8u8 {
            self.frame(vec![egui::Event::PointerMoved(from + (to - from) * (f32::from(i) / 8.0))]);
        }
        self.frame(vec![b(to, false)]);
        self.frames(6);
    }

    /// Several rows in their button states: the first waits for Replace (Replace, Cancel), the
    /// second listens (Listening...), with `overridden` the third is a session mapping over a
    /// controller one (a fourth row, so the list scrolls), and the draft row is open under them
    /// (Learn, Discard).
    fn states(&mut self, overridden: bool) {
        self.rows(3);
        let t = self.tracks.clone();
        if overridden {
            self.map(&format!("track:{}:volume", t[2].0), 40, Scope::Profile);
        }
        let target = ControlTarget { strip: Strip::Track(t[0]), control: Control::Volume };
        let conflict = Conflict {
            source: MidiSource { port: "Keyboard Controller".into(), channel: Some(0), kind: SourceKind::Cc, number: 1 },
            text: "CC 1 already moves Track 1: Volume.".into(),
            target: target.clone(),
            scope: Scope::Session,
        };
        self.app.midi_learn.edit.row_conflict = Some((RowId::new(Scope::Session, &target, ""), conflict));
        let rows = midi_learn::rows(&self.app);
        let second = rows.iter().find(|r| r.target_id == format!("track:{}:volume", t[1].0)).unwrap().clone();
        self.app.mapping_row_action(&second, Action::Learn).unwrap();
        self.app.midi_learn.edit.draft = Some(midi_learn::Draft::new());
        self.frames(4);
    }
}

/// The window as one pass drew it.
struct Shot {
    win: Rect,
    /// Where the window paints: inside its 1 px edge, under its title bar, on the screen.
    visible: Rect,
    /// The frame's edge and `chrome.toolBody.padding` in from the window, under the title bar.
    content: Rect,
    /// Every widget that takes a click in the body (buttons, fields, cells, labels, the list's
    /// scroll bar) as (rect, its visible part, is a button).
    controls: Vec<(Rect, Rect, bool)>,
    /// The list's viewport (its scroll bar's height across the content), while the list scrolls.
    viewport: Option<Rect>,
    sideways: bool,
    texts: Vec<(String, Rect, Rect)>,
}

fn shot(r: &Rig) -> Shot {
    let layer = crate::layout_gate::window("MIDI Mappings");
    let win = r.window();
    let edge = 1.0;
    let widgets: Vec<egui::WidgetRect> = r.ctx.viewport(|v| v.prev_pass.widgets.get_layer(layer).copied().collect());
    // The title bar's drag area starts at the window's corner; the body is under it.
    let title = widgets
        .iter()
        .find(|w| w.sense.senses_click() && w.sense.senses_drag() && (w.rect.min - win.min).length() < 1.0 && w.rect.height() < 40.0)
        .map(|w| w.rect.max.y)
        .expect("the title bar");
    let [pad_y, pad_x] = c::TOOL_BODY_PADDING;
    let content = Rect::from_min_max(pos2(win.min.x + edge + pad_x, title + pad_y), pos2(win.max.x - edge - pad_x, win.max.y - edge - pad_y));
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(r.screen.0, r.screen.1));
    let body = Rect::from_min_max(pos2(win.min.x + edge, title), win.max - egui::vec2(edge, edge));
    // The window's drag and resize areas and the scroll areas' drag areas take drags only.
    let controls: Vec<(Rect, Rect, bool)> = widgets
        .iter()
        .filter(|w| w.sense.senses_click() && body.contains(w.rect.center()))
        .map(|w| (w.rect, w.interact_rect, !w.sense.senses_drag()))
        .collect();
    let viewport = controls
        .iter()
        .find(|(rect, _, button)| !button && rect.width() <= 2.0 * c::SCROLL_HOVER && rect.height() > 2.0 * ROW)
        .map(|(rect, ..)| Rect::from_x_y_ranges(content.x_range(), rect.y_range()));
    let texts = r.texts.iter().filter(|(_, rect, _)| body.contains(rect.center())).cloned().collect();
    Shot { win, visible: body.intersect(screen), content, controls, viewport, sideways: r.sideways, texts }
}

/// Clipped by a scroll area, as it is meant to be: a row scrolled wholly or partly out of the list's
/// viewport, or (on a narrow screen) a cell scrolled sideways past the content's edge (`shown` is
/// what of it is visible: nothing, or a part inside the viewport).
fn scrolled(s: &Shot, rect: Rect, shown: Rect) -> bool {
    let list = s.viewport.is_some_and(|v| !shown.is_positive() || (v.expand(TOL).contains_rect(shown) && !v.expand(TOL).contains_rect(rect)));
    let x = |r: Rect| s.content.x_range().expand(TOL).contains(r.min.x) && s.content.x_range().expand(TOL).contains(r.max.x);
    let side = s.sideways && (!shown.is_positive() || (x(shown) && !x(rect)));
    list || side
}

/// Every finding of the window's layout, by kind; `labels` must each be drawn whole.
fn findings(r: &Rig, labels: &[&str]) -> Vec<String> {
    let s = shot(r);
    let mut out = Vec::new();
    let near = |a: f32, b: f32| (a - b).abs() <= TOL;
    let shown: Vec<&(Rect, Rect, bool)> = s.controls.iter().filter(|c| !scrolled(&s, c.0, c.1)).collect();
    // The content rectangle is the padding in from the frame: the first line starts at its top
    // left corner, and at its minimum size the window ends the padding under the last row.
    let top = shown.iter().map(|c| c.0.min.y).fold(f32::INFINITY, f32::min);
    let left = shown.iter().map(|c| c.0.min.x).fold(f32::INFINITY, f32::min);
    let bottom = shown.iter().map(|c| c.0.max.y).fold(f32::NEG_INFINITY, f32::max);
    // On a narrow screen the sideways scroll bar takes its room under the pinned row.
    let bottom_ok = if s.sideways { bottom <= s.content.max.y + TOL } else { near(bottom, s.content.max.y) };
    if !near(top, s.content.min.y) || !near(left, s.content.min.x) || !bottom_ok {
        out.push(format!("inset: the content runs from ({left}, {top}) down to {bottom}; the padding gives {:?}", s.content));
    }
    for &&(rect, visible, button) in &shown {
        if !s.content.expand(TOL).contains_rect(rect) {
            out.push(format!("outside: control {rect:?} leaves the content {:?}", s.content));
        }
        if !visible.expand(TOL).contains_rect(rect) {
            out.push(format!("cut: control {rect:?} is cut to {visible:?}"));
        }
        // A button's keyboard ring: `chrome.focusRing.width` at `chrome.focusRing.offset` outside it.
        let ring = rect.expand(c::FOCUS_RING_OFFSET + c::FOCUS_RING_WIDTH);
        if button && !s.visible.expand(TOL).contains_rect(ring) {
            out.push(format!("ring: the focus ring {ring:?} of {rect:?} leaves the window's visible {:?}", s.visible));
        }
    }
    // The list's scroll bar (its hover width and outer inset) covers no row button.
    if let Some(bar) = s.controls.iter().find(|(rect, _, button)| !button && rect.width() <= 2.0 * c::SCROLL_HOVER && rect.height() > 2.0 * ROW) {
        for &&(rect, _, button) in &shown {
            if button && rect.shrink(TOL).intersects(bar.0) {
                out.push(format!("bar: the list's scroll bar {:?} covers the button {rect:?}", bar.0));
            }
        }
    }
    for (text, rect, clip) in &s.texts {
        if text.trim().is_empty() || scrolled(&s, *rect, rect.intersect(*clip)) {
            continue;
        }
        if !clip.expand(TOL).contains_rect(*rect) || !s.content.expand(TOL).contains_rect(*rect) {
            out.push(format!("label: {text:?} {rect:?} is cut (its clip {clip:?}, the content {:?})", s.content));
        }
        if text.contains('\u{2026}') {
            out.push(format!("label: {text:?} is truncated"));
        }
    }
    for want in labels {
        if !s.texts.iter().any(|(t, ..)| t == want) {
            out.push(format!("label: {want:?} is not drawn whole in {:?}", s.texts.iter().map(|t| t.0.as_str()).collect::<Vec<_>>()));
        }
    }
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(r.screen.0, r.screen.1));
    if !screen.expand(TOL).contains_rect(s.win) {
        out.push(format!("screen: the window {:?} leaves the screen {screen:?}", s.win));
    }
    out
}

#[track_caller]
fn assert_clean(r: &Rig, case: &str, labels: &[&str]) {
    let f = findings(r, labels);
    assert!(f.is_empty(), "{case} at {} ppp: {} finding(s):\n{}", r.ctx.pixels_per_point(), f.len(), f.join("\n"));
}

const EMPTY: [&str; 6] = ["Port", "Source", "Choose target", "Session", "Learn", "Discard"];

#[test]
fn the_empty_window_keeps_its_draft_row_inside_the_padding() {
    for ppp in [1.0, 1.5] {
        let mut r = Rig::new(ppp, None);
        r.open();
        assert_eq!(r.ctx.pixels_per_point(), ppp);
        assert!(r.app.midi_learn.edit.draft.is_some(), "the empty window opens on a draft row");
        assert_clean(&r, "empty", &EMPTY);
    }
}

#[test]
fn one_row_and_add_mapping_stay_inside_the_padding() {
    for ppp in [1.0, 1.5] {
        let mut r = Rig::new(ppp, None);
        r.rows(1);
        r.open();
        assert_clean(&r, "one row", &["Learn", "Delete", "Add mapping", "Session"]);
    }
}

#[test]
fn three_rows_show_whole_at_the_minimum() {
    for ppp in [1.0, 1.5] {
        let mut r = Rig::new(ppp, None);
        r.rows(3);
        r.open();
        assert!(shot(&r).viewport.is_none(), "three rows fit the list at its least height at {ppp}");
        assert_clean(&r, "three rows", &["Learn", "Delete", "Add mapping"]);
    }
}

#[test]
fn every_button_state_shows_its_whole_label() {
    for ppp in [1.0, 1.5] {
        let mut r = Rig::new(ppp, None);
        r.open();
        r.states(true);
        // Taller, so the fourth row (the overridden one) shows too.
        let corner = r.window().right_bottom() - egui::vec2(3.0, 3.0);
        r.drag(corner, corner + egui::vec2(0.0, 120.0));
        assert!(shot(&r).viewport.is_none(), "all four rows show at {ppp}");
        let labels = ["Replace", "Cancel", "Listening...", "Delete", "Controller (overridden)", "Learn", "Discard", "Choose target"];
        assert_clean(&r, "several rows", &labels);
    }
}

#[test]
fn a_scrolling_list_keeps_its_rows_and_scroll_bar_clear_at_the_minimum_and_after_a_resize() {
    for ppp in [1.0, 1.5] {
        let mut r = Rig::new(ppp, None);
        r.rows(12);
        r.open();
        assert!(shot(&r).viewport.is_some(), "the list scrolls at {ppp}");
        assert_clean(&r, "scrolling, minimum", &["Delete", "Add mapping"]);
        // Taller and wider, then dragged back past the minimum.
        let w = r.window();
        let corner = w.right_bottom() - egui::vec2(3.0, 3.0);
        r.drag(corner, corner + egui::vec2(120.0, 160.0));
        let grown = r.window();
        assert!(grown.height() > w.height() + 100.0, "the resize took at {ppp}: {w:?} to {grown:?}");
        let s = shot(&r);
        let v = s.viewport.expect("still scrolling");
        assert!(v.height() > 3.0 * ROW + 100.0, "the list takes the room at {ppp}: {v:?}");
        let corner = grown.right_bottom() - egui::vec2(3.0, 3.0);
        r.drag(corner, corner - egui::vec2(600.0, 600.0));
        assert_clean(&r, "scrolling, shrunk to the minimum", &["Delete", "Add mapping"]);
    }
}

#[test]
fn a_screen_narrower_than_the_table_keeps_the_window_on_it() {
    // A transit window 1500 pixels wide at 150 percent: 1000 points, less than the table's width.
    let mut r = Rig::new(1.5, Some((1000.0, 680.0)));
    r.open();
    // The empty table is wider than this screen, so its last two columns (Learn, Discard) start
    // scrolled out of the content and are not drawn until it scrolls; the scrolled-to-the-end
    // check below shows Discard whole.
    assert_clean(&r, "narrow, empty", &["Port", "Source", "Choose target", "Session"]);
    r.states(false);
    assert_clean(&r, "narrow, several rows", &["Replace", "Listening...", "Learn"]);
    // Scrolled to its right end, the last column shows whole inside the content.
    let w = r.window();
    let at = pos2(w.center().x, w.max.y - 40.0);
    r.frame(vec![egui::Event::PointerMoved(at)]);
    let wheel = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(-4000.0, 0.0),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
    };
    r.frame(vec![wheel]);
    r.frames(4);
    let s = shot(&r);
    let discard = r.texts.iter().filter(|(t, ..)| t == "Discard").map(|t| (t.1, t.2)).next().expect("Discard is drawn");
    assert!(
        discard.1.expand(TOL).contains_rect(discard.0) && s.content.expand(TOL).contains_rect(discard.0),
        "scrolled to the end, Discard {:?} shows whole in {:?} (clip {:?})",
        discard.0,
        s.content,
        discard.1
    );
}

/// What does not move between the window with no mapping and with one: the window, the header
/// row (the Port header's left edge to the Scope header's right edge) and the pinned row under
/// the list, as rects in points.
struct Frame {
    win: Rect,
    header: Rect,
    pinned: Rect,
}

fn frame_of(r: &Rig) -> Frame {
    let find = |name: &str| r.texts.iter().filter(|(t, ..)| t == name).map(|t| t.1).reduce(|a, b| if b.min.y < a.min.y { b } else { a });
    let (port, scope) = (find("Port").expect("the Port header"), find("Scope").expect("the Scope header"));
    let edit = &r.app.midi_learn.edit;
    let pinned = edit.hit("add", "row").or_else(|| edit.hit("draft", "row")).expect("a pinned row is drawn");
    Frame { win: r.window(), header: port.union(scope), pinned: Rect::from_min_max(pos2(pinned[0], pinned[1]), pos2(pinned[2], pinned[3])) }
}

/// The window opened at the size it opens at (not dragged to its minimum).
fn open_default(r: &mut Rig) {
    r.app.ui.midi_mappings.size = [0.0, 0.0];
    r.app.run("window.midi_mappings", json!({"value": true})).unwrap();
    r.frames(8);
}

fn same(a: Rect, b: Rect) -> bool {
    (a.min - b.min).abs().max_elem() <= TOL && (a.max - b.max).abs().max_elem() <= TOL
}

/// With the draft dismissed, so the pinned row is the Add mapping row in both states.
fn show_add_row(r: &mut Rig) {
    r.app.midi_learn.edit.dismissed = true;
    r.app.midi_learn.edit.draft = None;
    r.frames(4);
}

#[test]
fn the_window_header_and_add_row_stay_put_between_no_mapping_and_one() {
    for ppp in [1.0, 1.5, 2.0] {
        for dragged in [false, true] {
            let mut empty = Rig::new(ppp, None);
            if dragged {
                empty.open();
            } else {
                open_default(&mut empty);
            }
            show_add_row(&mut empty);
            let mut one = Rig::new(ppp, None);
            one.rows(1);
            if dragged {
                one.open();
            } else {
                open_default(&mut one);
            }
            show_add_row(&mut one);
            let (e, o) = (frame_of(&empty), frame_of(&one));
            let case = format!("at {ppp} ppp, dragged to the minimum: {dragged}");
            assert!(same(e.win, o.win), "the window differs {case}: {:?} with none, {:?} with one", e.win, o.win);
            assert!(same(e.header, o.header), "the header differs {case}: {:?} with none, {:?} with one", e.header, o.header);
            assert!(same(e.pinned, o.pinned), "the Add mapping row differs {case}: {:?} with none, {:?} with one", e.pinned, o.pinned);
        }
    }
}

#[test]
fn adding_the_first_mapping_and_deleting_the_last_do_not_move_the_window() {
    for ppp in [1.0, 1.5, 2.0] {
        let mut r = Rig::new(ppp, None);
        open_default(&mut r);
        show_add_row(&mut r);
        let before = frame_of(&r);
        r.rows(1);
        r.frames(6);
        let with_one = frame_of(&r);
        let row = midi_learn::rows(&r.app).pop().expect("the mapping");
        r.app.mapping_row_action(&row, Action::Delete).unwrap();
        r.frames(6);
        let after = frame_of(&r);
        for (what, f) in [("adding the first mapping", &with_one), ("deleting the last", &after)] {
            assert!(same(before.win, f.win), "the window moved by {what} at {ppp} ppp: {:?} to {:?}", before.win, f.win);
            assert!(same(before.header, f.header), "the header moved by {what} at {ppp} ppp: {:?} to {:?}", before.header, f.header);
            assert!(same(before.pinned, f.pinned), "the Add mapping row moved by {what} at {ppp} ppp: {:?} to {:?}", before.pinned, f.pinned);
        }
    }
}

#[test]
fn the_draft_row_sits_where_it_does_with_one_mapping() {
    for ppp in [1.0, 1.5, 2.0] {
        let mut empty = Rig::new(ppp, None);
        open_default(&mut empty);
        let mut one = Rig::new(ppp, None);
        one.rows(1);
        open_default(&mut one);
        one.app.midi_learn.edit.draft = Some(midi_learn::Draft::new());
        one.frames(4);
        let (e, o) = (frame_of(&empty), frame_of(&one));
        assert!(same(e.win, o.win), "the window differs at {ppp} ppp: {:?} with none, {:?} with one", e.win, o.win);
        assert!(same(e.pinned, o.pinned), "the draft row differs at {ppp} ppp: {:?} with none, {:?} with one", e.pinned, o.pinned);
    }
}

#[test]
fn the_empty_text_lies_in_the_row_area_and_the_padding() {
    for ppp in [1.0, 1.5, 2.0] {
        let mut r = Rig::new(ppp, None);
        open_default(&mut r);
        show_add_row(&mut r);
        let s = shot(&r);
        let area = r.app.midi_learn.edit.hit("list", "viewport").expect("the row area");
        let area = Rect::from_min_max(pos2(area[0], area[1]), pos2(area[2], area[3]));
        let header = frame_of(&r).header;
        let words = midi_learn::EMPTY_TEXT.split_whitespace().next().unwrap();
        let text: Vec<Rect> = s.texts.iter().filter(|(t, ..)| t.starts_with(words)).map(|t| t.1).collect();
        assert!(!text.is_empty(), "the empty text is drawn at {ppp} ppp: {:?}", s.texts.iter().map(|t| &t.0).collect::<Vec<_>>());
        for t in text {
            assert!(area.expand(TOL).contains_rect(t), "the empty text {t:?} leaves the row area {area:?} at {ppp} ppp");
            assert!(s.content.expand(TOL).contains_rect(t), "the empty text {t:?} leaves the padding {:?} at {ppp} ppp", s.content);
            assert!(t.min.y >= header.max.y - TOL, "the empty text {t:?} lies above the header {header:?} at {ppp} ppp");
        }
    }
}

#[test]
fn choose_target_is_whole_with_no_mapping_and_the_columns_match_one_mapping() {
    for ppp in [1.0, 1.5, 2.0] {
        let mut empty = Rig::new(ppp, None);
        open_default(&mut empty);
        let text = empty.texts.iter().find(|(t, ..)| t.starts_with("Choose t")).cloned().expect("the target hint is drawn");
        assert_eq!(text.0, "Choose target", "the hint is cut at {ppp} ppp");
        assert!(text.2.expand(TOL).contains_rect(text.1), "the hint {:?} is cut by its clip {:?} at {ppp} ppp", text.1, text.2);
        let mut one = Rig::new(ppp, None);
        one.rows(1);
        open_default(&mut one);
        let x = |r: &Rig, name: &str| r.texts.iter().filter(|(t, ..)| t == name).map(|t| t.1.min.x).fold(f32::INFINITY, f32::min);
        for header in ["Port", "Source", "Target", "Range", "Scope"] {
            assert!((x(&empty, header) - x(&one, header)).abs() <= TOL, "the {header} column starts elsewhere at {ppp} ppp");
        }
    }
}

#[test]
fn the_empty_window_stays_inside_the_padding_at_its_smallest_size() {
    // At 2 pixels per point the 1920 pixel screen is 960 points, narrower than the table: the
    // table scrolls sideways and its last two columns start scrolled out.
    for (ppp, screen) in [(1.0, None), (1.5, None), (2.0, Some((960.0, 540.0)))] {
        let mut r = Rig::new(ppp, screen);
        r.open();
        let labels: &[&str] = if screen.is_some() { &["Port", "Source", "Choose target", "Session"] } else { &EMPTY };
        assert_clean(&r, "empty, draft row", labels);
        show_add_row(&mut r);
        assert_clean(&r, "empty, Add mapping row", &["Add mapping", "Port"]);
        let area = r.app.midi_learn.edit.hit("list", "viewport").expect("the row area");
        assert!(area[3] - area[1] >= 3.0 * ROW - TOL, "the row area keeps three rows of room at {ppp} ppp: {area:?}");
    }
}

/// A draft row that already stays on a device (its chip) with the parameter not chosen yet, on a
/// track with a long name; with `mapped` one stored mapping on another track.
fn chip_rig(ppp: f32, mapped: bool) -> Rig {
    let mut r = Rig::new(ppp, None);
    if mapped {
        r.rows(1);
    }
    let made = r.app.run("track.new", json!({"kind": "audio", "format": "stereo", "name": "Instrument Rack Lead Pad 1"})).unwrap();
    let t = TrackId(made["tracks"][0].as_u64().unwrap());
    open_default(&mut r);
    r.app.midi_learn.edit.draft =
        Some(midi_learn::Draft { device: Some((t, transit_model::AutoParam::INSTRUMENT_SLOT)), ..midi_learn::Draft::new() });
    r.frames(6);
    r
}

#[test]
fn choose_target_is_whole_beside_the_device_chip_with_no_mapping() {
    for ppp in [1.0, 1.5, 2.0] {
        let r = chip_rig(ppp, false);
        assert!(r.texts.iter().any(|(t, ..)| t.starts_with("Instrument Rack")), "the chip is drawn at {ppp} ppp");
        let hint = r.texts.iter().find(|(t, ..)| t.starts_with("Choose t")).cloned().expect("the hint is drawn");
        assert_eq!(hint.0, "Choose target", "the hint is cut beside the chip at {ppp} ppp");
        assert!(hint.2.expand(TOL).contains_rect(hint.1), "the hint {:?} is cut by its clip {:?} at {ppp} ppp", hint.1, hint.2);
    }
}

#[test]
fn the_columns_match_with_the_device_chip_and_no_mapping_or_one() {
    for ppp in [1.0, 1.5, 2.0] {
        let (empty, one) = (chip_rig(ppp, false), chip_rig(ppp, true));
        let x = |r: &Rig, name: &str| r.texts.iter().filter(|(t, ..)| t == name).map(|t| t.1.min.x).fold(f32::INFINITY, f32::min);
        for header in ["Port", "Source", "Target", "Range", "Scope"] {
            assert!((x(&empty, header) - x(&one, header)).abs() <= TOL, "the {header} column starts elsewhere beside the chip at {ppp} ppp");
        }
        assert!(same(frame_of(&empty).win, frame_of(&one).win), "the window differs beside the chip at {ppp} ppp");
    }
}
