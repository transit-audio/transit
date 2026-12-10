//! The track header's automation mode chip, its width and its long names (#516), driven like a
//! user: raw pointer and key events, one frame at a time, at 1.0 and 1.5 pixels per point. The
//! geometry is the decided design's, in points from the header's edges: A at W - 114, the word chip
//! 44 wide 3 left of A, the letter chip 19 wide, the dot on A's top-right corner, the name ending 6
//! before the next control.

use super::*;
use crate::tokens::track_header as th;
use egui::epaint::{ClippedShape, RectShape};
use egui::{Event, Key, PointerButton, Shape};
use transit_model::TrackHeight;

const WIDTHS: [f32; 3] = [236.0, 358.0, 480.0];

struct Rig {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    shapes: Vec<ClippedShape>,
    cursor: CursorIcon,
    /// Every output event since the rig started (focus and click events carry widget info).
    events: Vec<egui::output::OutputEvent>,
}

impl Rig {
    fn new(zoom: f32, width: f32) -> Rig {
        let mut app = crate::tests::app();
        app.ui.show_mixer = false;
        app.ui.show_devices = false;
        app.ui.ui_zoom = zoom;
        app.ui.header_width = width;
        Rig { app, ctx: egui::Context::default(), time: 0.0, shapes: Vec::new(), cursor: CursorIcon::Default, events: Vec::new() }
    }

    fn track(&mut self, kind: &str, name: &str) -> TrackId {
        let v = self.app.run("track.new", json!({"kind": kind, "name": name})).unwrap();
        TrackId(v["tracks"][0].as_u64().unwrap())
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        self.app.raw_input_hook(&mut raw);
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        self.shapes = out.shapes;
        self.cursor = out.platform_output.cursor_icon;
        self.events.extend(out.platform_output.events);
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame(Vec::new());
        }
    }

    fn row(&self, id: TrackId) -> TrackRow {
        self.app.arrange.layout.tracks.iter().find(|r| r.id == id.0).cloned().unwrap_or_else(|| panic!("row {id:?} is shown"))
    }

    fn mode(&mut self, id: TrackId, mode: AutomationMode) {
        self.app.engine.session_mut().track_mut(id).unwrap().mixer.automation_mode = mode;
    }

    fn mode_of(&self, id: TrackId) -> AutomationMode {
        self.app.engine.session().track(id).unwrap().mixer.automation_mode
    }

    fn button(&mut self, at: Pos2, button: PointerButton) {
        self.frame(vec![Event::PointerMoved(at)]);
        self.frame(vec![Event::PointerButton { pos: at, button, pressed: true, modifiers: Default::default() }]);
        self.frame(vec![Event::PointerButton { pos: at, button, pressed: false, modifiers: Default::default() }]);
        self.frames(2);
    }

    fn click(&mut self, at: Pos2) {
        self.button(at, PointerButton::Primary);
    }

    fn key(&mut self, key: Key) {
        self.key_with(key, Default::default());
    }

    /// A key pressed and released with `modifiers` held, as a backend reports it: the modifiers
    /// change first and come back after the release (the shortcut table matches the held modifiers
    /// exactly).
    fn key_with(&mut self, key: Key, modifiers: egui::Modifiers) {
        self.frame(vec![Event::ModifiersChanged(modifiers), Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]);
        self.frame(vec![
            Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers },
            Event::ModifiersChanged(egui::Modifiers::NONE),
        ]);
        self.frames(2);
    }

    /// The circles painted inside `r`.
    fn circles_in(&self, r: Rect) -> Vec<egui::epaint::CircleShape> {
        let mut out = Vec::new();
        fn walk(r: Rect, s: &Shape, out: &mut Vec<egui::epaint::CircleShape>) {
            match s {
                Shape::Vec(v) => v.iter().for_each(|s| walk(r, s, out)),
                Shape::Circle(c) if r.contains(c.center) => out.push(*c),
                _ => {}
            }
        }
        self.shapes.iter().for_each(|c| walk(r, &c.shape, &mut out));
        out
    }

    /// A press at `from`, a move to `to` in steps with the button held, and the release there.
    fn drag(&mut self, from: Pos2, to: Pos2) {
        self.frame(vec![Event::PointerMoved(from)]);
        self.frame(vec![Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
        for k in 1..=8 {
            self.frame(vec![Event::PointerMoved(from + (to - from) * (k as f32 / 8.0))]);
        }
        self.frame(vec![Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
        self.frames(2);
    }

    /// A menu row as last drawn, by its label.
    fn menu_item(&self, label: &str) -> Rect {
        let item = self.app.arrange.menu.iter().rev().find(|m| m.label == label).unwrap_or_else(|| panic!("no {label}: {:?}", self.app.arrange.menu));
        rect(item.rect)
    }

    fn undo_len(&self) -> usize {
        self.app.engine.undo_history().len()
    }

    /// The painted texts, each with its galley's elision flag and its painted bounds.
    fn texts(&self) -> Vec<(String, bool, Rect)> {
        let mut out = Vec::new();
        fn walk(clip: Rect, s: &Shape, out: &mut Vec<(String, bool, Rect)>) {
            match s {
                Shape::Vec(v) => v.iter().for_each(|s| walk(clip, s, out)),
                Shape::Text(t) => out.push((t.galley.text().to_string(), t.galley.elided, s.visual_bounding_rect().intersect(clip))),
                _ => {}
            }
        }
        self.shapes.iter().for_each(|c| walk(c.clip_rect, &c.shape, &mut out));
        out
    }

    /// The filled rectangles painted exactly at `r`.
    fn fills_at(&self, r: Rect) -> Vec<RectShape> {
        let mut out = Vec::new();
        fn walk(r: Rect, s: &Shape, out: &mut Vec<RectShape>) {
            match s {
                Shape::Vec(v) => v.iter().for_each(|s| walk(r, s, out)),
                Shape::Rect(x) if (x.rect.min - r.min).length() < 0.01 && (x.rect.max - r.max).length() < 0.01 => out.push(x.clone()),
                _ => {}
            }
        }
        self.shapes.iter().for_each(|c| walk(r, &c.shape, &mut out));
        out
    }
}

fn rect(r: R4) -> Rect {
    Rect::from_min_max(pos2(r[0], r[1]), pos2(r[2], r[3]))
}

fn center(r: R4) -> Pos2 {
    rect(r).center()
}

/// Audio tracks at group depths 0, 1, 2 and 4 under a chain of four groups:
/// `[A0, G1, A1, G2, A2, G3, G4, A4]`. Returns (rig, the audio tracks by depth, the groups).
fn depths(zoom: f32, width: f32) -> (Rig, [TrackId; 4], [TrackId; 4]) {
    let mut r = Rig::new(zoom, width);
    let names = ["A0", "G1", "A1", "G2", "A2", "G3", "G4", "A4"];
    let ids: Vec<TrackId> = names.iter().map(|n| r.track("audio", n)).collect();
    let id = |n: &str| ids[names.iter().position(|x| *x == n).unwrap()];
    let mut s = r.app.engine.session().clone();
    for (child, parent) in [("A1", "G1"), ("G2", "G1"), ("A2", "G2"), ("G3", "G2"), ("G4", "G3"), ("A4", "G4")] {
        s.track_mut(id(child)).unwrap().folder = Some(id(parent));
    }
    for g in ["G1", "G2", "G3", "G4"] {
        s.track_mut(id(g)).unwrap().kind = TrackKind::Folder;
    }
    r.app.engine.replace_session(s);
    r.frames(3);
    let tracks = [id("A0"), id("A1"), id("A2"), id("A4")];
    for (d, t) in [0, 1, 2, 4].into_iter().zip(tracks) {
        assert_eq!(r.row(t).depth, d, "the rig's depths");
    }
    (r, tracks, [id("G1"), id("G2"), id("G3"), id("G4")])
}

/// The decided rule as the mockup computes it: the word while the name keeps 40 points (W at least
/// x0 + 207), then the letter (W at least x0 + 182), then the dot; Off and Read have no narrow form
/// and show only with the lanes open.
#[test]
fn the_chip_form_follows_the_names_room() {
    use AutomationMode as M;
    let f = |mode, open, w: f32, x0: f32| form(mode, open, w - 114.0, x0);
    // Two group levels deep (x0 40): the word from 247, the letter from 222.
    assert_eq!(f(M::Latch, false, 247.0, 40.0), ChipForm::Word);
    assert_eq!(f(M::Latch, false, 246.0, 40.0), ChipForm::Letter);
    assert_eq!(f(M::Latch, false, 222.0, 40.0), ChipForm::Letter);
    assert_eq!(f(M::Latch, false, 221.0, 40.0), ChipForm::Dot);
    // At 236: depths 0, 1 the word, 2 and 3 the letter, 4 the dot.
    let at236: Vec<ChipForm> = [12.0, 26.0, 40.0, 54.0, 68.0].iter().map(|x0| f(M::Write, false, 236.0, *x0)).collect();
    assert_eq!(at236, [ChipForm::Word, ChipForm::Word, ChipForm::Letter, ChipForm::Letter, ChipForm::Dot]);
    // Off and Read: only with the lanes open, and only as the word.
    for m in [M::Off, M::Read] {
        assert_eq!(f(m, false, 480.0, 12.0), ChipForm::None, "{m:?}, lanes closed");
        assert_eq!(f(m, true, 480.0, 12.0), ChipForm::Word, "{m:?}, lanes open");
        assert_eq!(f(m, true, 236.0, 40.0), ChipForm::None, "{m:?}: no narrow form");
    }
    for m in [M::Touch, M::Latch, M::TouchLatch, M::Write] {
        assert_eq!(f(m, false, 236.0, 12.0), ChipForm::Word, "{m:?} shows with the lanes closed");
    }
}

/// At 236, a middle width and 480, at both scales, and at depths 0, 1, 2 and 4: the chip's form and
/// place, the name's room, and A M S R I in the same columns on every row.
#[test]
fn the_chip_and_the_name_take_their_places_at_every_width_depth_and_scale() {
    for zoom in crate::layout_gate::SCALES {
        for w in WIDTHS {
            let (mut r, tracks, _) = depths(zoom, w);
            for t in tracks {
                r.mode(t, AutomationMode::Latch);
            }
            r.frames(3);
            assert_eq!(r.app.arrange.layout.track_list[2] - r.app.arrange.layout.track_list[0], w, "{zoom}x {w}: the column");
            let expected = if w == 236.0 { [ChipForm::Word, ChipForm::Word, ChipForm::Letter, ChipForm::Dot] } else { [ChipForm::Word; 4] };
            let first = r.row(tracks[0]);
            for (k, t) in tracks.into_iter().enumerate() {
                let row = r.row(t);
                let what = format!("{zoom}x {w} depth {}", row.depth);
                let h = row.header;
                assert_eq!(row.mode_form, expected[k], "{what}: the form");
                assert_eq!(row.mode_text, "Latch", "{what}");
                let a = row.automation;
                assert_eq!(a, [h[2] - 114.0, h[1] + 5.0, h[2] - 95.0, h[1] + 21.0], "{what}: A");
                for (x, y) in [
                    (row.automation, first.automation),
                    (row.mute, first.mute),
                    (row.solo, first.solo),
                    (row.arm, first.arm),
                    (row.monitor, first.monitor),
                ] {
                    assert_eq!((x[0], x[2]), (y[0], y[2]), "{what}: the toggles keep their columns");
                }
                let chip = row.mode_chip;
                match row.mode_form {
                    ChipForm::Word => {
                        assert_eq!(chip, [a[0] - 3.0 - 44.0, h[1] + 5.0, a[0] - 3.0, h[1] + 21.0], "{what}: the word chip");
                        assert_eq!(row.name_rect[2], chip[0] - 6.0, "{what}: the name ends 6 before the chip");
                    }
                    ChipForm::Letter => {
                        assert_eq!(chip, [a[0] - 3.0 - 19.0, h[1] + 5.0, a[0] - 3.0, h[1] + 21.0], "{what}: the letter chip");
                        assert_eq!(row.name_rect[2], chip[0] - 6.0, "{what}: the name ends 6 before the chip");
                    }
                    ChipForm::Dot => {
                        assert_eq!(rect(chip).center(), pos2(a[2] - 1.5, a[1] + 0.5), "{what}: the dot on A's top-right corner");
                        assert_eq!(rect(chip).size(), vec2(7.0, 7.0), "{what}: the dot");
                        assert_eq!(row.name_rect[2], a[0] - 6.0, "{what}: the name ends 6 before A");
                    }
                    ChipForm::None => panic!("{what}: a writing mode always shows"),
                    ChipForm::Mini => panic!("{what}: the mini tile is a compact header's"),
                }
                // The name keeps the floor wherever the chip has a form that leaves it.
                let name_left = h[0] + row.depth as f32 * 14.0 + 12.0;
                if row.mode_form != ChipForm::Dot {
                    assert!(row.name_rect[2] - name_left >= th::NAME_FLOOR, "{what}: the name keeps {} points", th::NAME_FLOOR);
                }
            }
        }
    }
}

/// Every mode with the lanes open and closed: Touch, Latch and Write always show, filled with the
/// Record arm color and never edged; Off and Read only with the lanes open, in the off-toggle look.
/// The hazard: a track left in Write with its lanes closed shows it.
#[test]
fn every_mode_shows_or_hides_the_chip_with_the_lanes_open_and_closed() {
    use AutomationMode as M;
    for zoom in crate::layout_gate::SCALES {
        let mut r = Rig::new(zoom, 236.0);
        let t = r.track("audio", "Vox");
        r.frames(3);
        for open in [false, true] {
            if open != r.app.ui.auto_shown.contains(&t) {
                r.app.toggle_automation(t);
            }
            for m in [M::Off, M::Read, M::Touch, M::Latch, M::Write] {
                r.mode(t, m);
                r.frames(3);
                let row = r.row(t);
                let what = format!("{zoom}x {m:?} lanes {}", if open { "open" } else { "closed" });
                let writes = matches!(m, M::Touch | M::Latch | M::Write);
                if !(writes || open) {
                    assert_eq!((row.mode_form, row.mode_chip), (ChipForm::None, [0.0; 4]), "{what}: hidden");
                    // Without the chip the name runs to 6 before A.
                    assert_eq!(row.name_rect[2], row.automation[0] - 6.0, "{what}");
                    continue;
                }
                assert_eq!(row.mode_form, ChipForm::Word, "{what}: shown");
                let fills = r.fills_at(rect(row.mode_chip));
                assert_eq!(fills.len(), 1, "{what}: one face {fills:?}");
                let face = &fills[0];
                let want = if writes { TOKENS.record } else { TOKENS.button };
                assert_eq!(face.fill, want, "{what}: the fill");
                assert_eq!(face.stroke.width, 0.0, "{what}: never an edge");
                let word = crate::automation::mode_label(m);
                let on_chip: Vec<String> =
                    r.texts().into_iter().filter(|(_, _, b)| b.is_positive() && b.intersects(rect(row.mode_chip))).map(|(s, _, _)| s).collect();
                assert_eq!(on_chip, [word], "{what}: the word on the chip");
            }
        }
    }
}

/// A long name ends in an ellipsis inside its room (never cut mid-letter) and shows in full in the
/// tooltip after the delay; at 480 it is painted in full.
#[test]
fn a_long_name_ends_in_an_ellipsis_and_shows_in_full_in_a_tooltip() {
    let name = "01 MOOLOO-108 bpm a";
    for zoom in crate::layout_gate::SCALES {
        let mut r = Rig::new(zoom, 236.0);
        let t = r.track("audio", name);
        r.mode(t, AutomationMode::Latch);
        r.frames(3);
        let row = r.row(t);
        assert!(row.name_elided, "{zoom}x: cut at 236 beside the chip");
        let painted: Vec<(String, bool, Rect)> = r.texts().into_iter().filter(|(s, _, _)| s == name).collect();
        assert_eq!(painted.len(), 1, "{zoom}x: the name painted once before hovering");
        let (_, elided, bounds) = &painted[0];
        assert!(*elided, "{zoom}x: the painted name carries the ellipsis");
        assert!(bounds.max.x <= row.name_rect[2] + 0.5, "{zoom}x: inside its room {bounds:?} {:?}", row.name_rect);
        // Hover the name and wait past the tooltip delay: the full name, not cut.
        r.frame(vec![Event::PointerMoved(pos2(row.name_rect[0] + 20.0, (row.name_rect[1] + row.name_rect[3]) / 2.0))]);
        r.frames(45);
        assert!(r.texts().iter().any(|(s, elided, _)| s == name && !elided), "{zoom}x: the tooltip gives the full name");
        // At the widest column it fits.
        r.app.ui.header_width = 480.0;
        r.frame(vec![Event::PointerMoved(pos2(5.0, 5.0))]);
        r.frames(3);
        assert!(!r.row(t).name_elided, "{zoom}x: in full at 480");
        assert!(r.texts().iter().any(|(s, elided, _)| s == name && !elided), "{zoom}x: painted in full");
    }
}

/// The edge: a signal line and the resize cursor on hover, none at rest; a drag reflows the column
/// live within 236 to 480; a double-click resets to 236.
#[test]
fn the_edge_resizes_the_column_within_its_range_and_a_double_click_resets_it() {
    for zoom in crate::layout_gate::SCALES {
        let mut r = Rig::new(zoom, 236.0);
        let t = r.track("audio", "Vox");
        r.frames(3);
        let steps = r.undo_len();
        let band = rect(r.app.arrange.layout.header_edge);
        assert_eq!(band.width(), 6.0, "{zoom}x: the hit band");
        assert_eq!(band.max.x, r.app.arrange.layout.track_list[2], "{zoom}x: on the headers' side of the edge");
        let edge = band.max.x;
        assert_eq!(band.min.y, r.app.arrange.layout.ruler[1], "{zoom}x: from the ruler's top");
        assert_eq!(band.max.y, r.app.arrange.layout.track_list[3], "{zoom}x: to the bottom");
        assert!(r.app.arrange.layout.header_edge_line.is_none(), "{zoom}x: no mark at rest");
        let y = (r.row(t).header[1] + r.row(t).header[3]) / 2.0;
        // The line where the column meets the timeline, and the timeline's first points, are the
        // timeline's (a clip's start-trim zone lies there).
        for x in [edge, edge + 1.0] {
            r.frame(vec![Event::PointerMoved(pos2(x, y))]);
            r.frames(2);
            assert!(r.app.arrange.layout.header_edge_line.is_none(), "{zoom}x: {x} is the timeline's");
        }
        r.frame(vec![Event::PointerMoved(pos2(band.center().x, y))]);
        r.frames(2);
        let line = r.app.arrange.layout.header_edge_line.map(rect).expect("hovered: the line");
        assert_eq!((line.width(), line.center().x), (2.0, edge), "{zoom}x: a 2-point line on the edge");
        assert_eq!(r.cursor, CursorIcon::ResizeHorizontal, "{zoom}x: the resize cursor");
        assert_eq!(r.fills_at(line).first().map(|f| f.fill), Some(TOKENS.accent), "{zoom}x: in signal");
        // Live: mid-drag the column already follows.
        let x = band.center().x;
        r.frame(vec![Event::PointerButton { pos: pos2(x, y), button: PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
        r.frame(vec![Event::PointerMoved(pos2(x + 30.0, y))]);
        r.frame(vec![Event::PointerMoved(pos2(x + 60.0, y))]);
        r.frames(1);
        assert_eq!(r.app.ui.header_width, 296.0, "{zoom}x: mid-drag");
        assert_eq!(r.row(t).automation[0], 296.0 - 114.0, "{zoom}x: A rides the edge mid-drag");
        r.frame(vec![Event::PointerButton { pos: pos2(x + 60.0, y), button: PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
        r.frames(2);
        assert_eq!(r.app.arrange.layout.track_list[2] - r.app.arrange.layout.track_list[0], 296.0, "{zoom}x: kept");
        for (dx, want) in [(-300.0, 236.0), (1000.0, 480.0), (-44.0, 436.0)] {
            let x = r.app.arrange.layout.track_list[2] - 3.0;
            r.drag(pos2(x, y), pos2(x + dx, y));
            assert_eq!(r.app.ui.header_width, want, "{zoom}x: a drag by {dx}");
            assert_eq!(r.app.arrange.layout.track_list[2] - r.app.arrange.layout.track_list[0], want, "{zoom}x: drawn");
        }
        // Double-click: the default.
        let at = pos2(r.app.arrange.layout.track_list[2] - 3.0, y);
        r.frame(vec![Event::PointerMoved(at)]);
        for _ in 0..2 {
            r.frame(vec![Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Default::default() }]);
            r.frame(vec![Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
        }
        r.frames(2);
        assert_eq!(r.app.ui.header_width, 236.0, "{zoom}x: reset");
        assert_eq!(r.undo_len(), steps, "{zoom}x: view state, no undo step");
    }
}

/// The width is per machine view state: it survives a save and reload of `ui.json`, a stored width
/// below the minimum (160, the old floor) loads as 236 and one above the maximum as 480; the session
/// never holds it.
#[test]
fn the_width_survives_a_view_state_save_and_reload_and_a_stored_160_loads_as_236() {
    let mut r = Rig::new(1.0, 236.0);
    let t = r.track("audio", "Vox");
    r.frames(3);
    let x = r.app.arrange.layout.track_list[2] - 3.0;
    let y = center(r.row(t).header).y;
    r.drag(pos2(x, y), pos2(x + 64.0, y));
    assert_eq!(r.app.ui.header_width, 300.0);
    let saved = serde_json::to_value(&r.app.ui).unwrap();
    assert_eq!(saved["header_width"], json!(300.0));
    let back = crate::prefs_merge::decode_ui(saved).unwrap();
    assert_eq!(back.header_width, 300.0, "reloaded");
    for (stored, loads) in [(json!(160), 236.0), (json!(0), 236.0), (json!(9999), 480.0), (json!(240.5), 240.5), (json!("wide"), 236.0)] {
        let ui = crate::prefs_merge::decode_ui(json!({ "header_width": stored })).unwrap();
        assert_eq!(ui.header_width, loads, "stored {stored}");
    }
    // A stored 160 draws at 236.
    let mut r = Rig::new(1.0, 236.0);
    r.app.ui = crate::prefs_merge::decode_ui(json!({"header_width": 160, "show_mixer": false, "show_devices": false})).unwrap();
    r.frames(3);
    assert_eq!(r.app.arrange.layout.track_list[2] - r.app.arrange.layout.track_list[0], 236.0);
    // Never in the session.
    let doc = serde_json::to_string(r.app.engine.session()).unwrap();
    assert!(!doc.contains("header_width"), "the session holds no header width");
}

/// The chip's menu: the five words, the current one checked, the note line; a pick is one undo
/// step; the current mode again is none. A's right-click menu and the track menu's Automation Mode
/// submenu carry the same list.
#[test]
fn a_pick_from_the_chip_a_or_the_track_menu_sets_the_mode_in_one_undo_step() {
    for zoom in crate::layout_gate::SCALES {
        let mut r = Rig::new(zoom, 236.0);
        let t = r.track("audio", "Vox");
        r.mode(t, AutomationMode::Write);
        r.frames(3);
        // The chip.
        r.click(center(r.row(t).mode_chip));
        let labels: Vec<String> = r.app.arrange.menu.iter().map(|m| m.label.clone()).collect();
        assert_eq!(labels, ["Off", "Read", "Touch", "Latch", "Write", th::MENU_NOTE], "{zoom}x: the chip's menu");
        let note = r.menu_item(th::MENU_NOTE);
        assert!(note.min.y > r.menu_item("Write").max.y, "{zoom}x: the note under the words");
        assert!(r.menu_item("Off").min.y > r.row(t).mode_chip[3], "{zoom}x: the menu opens under the chip");
        let before = r.undo_len();
        r.click(r.menu_item("Write").center());
        assert_eq!((r.mode_of(t), r.undo_len()), (AutomationMode::Write, before), "{zoom}x: the current mode is no change");
        r.click(center(r.row(t).mode_chip));
        r.click(r.menu_item("Touch").center());
        assert_eq!((r.mode_of(t), r.undo_len()), (AutomationMode::Touch, before + 1), "{zoom}x: one undo step");
        assert!(!egui::Popup::is_any_open(&r.ctx), "{zoom}x: the pick closes the menu");
        // A's right-click.
        r.button(center(r.row(t).automation), PointerButton::Secondary);
        assert!(!r.app.ui.auto_shown.contains(&t), "{zoom}x: a right-click on A does not toggle the lanes");
        r.click(r.menu_item("Latch").center());
        assert_eq!((r.mode_of(t), r.undo_len()), (AutomationMode::Latch, before + 2), "{zoom}x: from A's menu");
        // The track menu's submenu.
        let name = r.row(t).name_rect;
        r.button(pos2(name[0] + 10.0, (name[1] + name[3]) / 2.0), PointerButton::Secondary);
        let sub = r.menu_item("Automation Mode");
        r.frame(vec![Event::PointerMoved(sub.center())]);
        r.frames(8);
        r.click(r.menu_item("Read").center());
        assert_eq!((r.mode_of(t), r.undo_len()), (AutomationMode::Read, before + 3), "{zoom}x: from the track menu");
        assert!(r.app.engine.undo());
        assert_eq!(r.mode_of(t), AutomationMode::Latch, "{zoom}x: undone in one step");
    }
}

/// Keyboard: the chip takes focus with the focus ring around it; Enter or Space opens its menu and
/// Escape closes it.
#[test]
fn the_chip_takes_keyboard_focus_and_enter_opens_its_menu() {
    for zoom in crate::layout_gate::SCALES {
        let mut r = Rig::new(zoom, 236.0);
        let t = r.track("audio", "Vox");
        r.mode(t, AutomationMode::Latch);
        r.frames(3);
        let id = r.row(t).mode_chip_id.expect("the chip's widget");
        r.ctx.memory_mut(|m| m.request_focus(id));
        r.frames(2);
        assert_eq!(r.ctx.memory(|m| m.focused()), Some(id), "{zoom}x: focused");
        let chip = rect(r.row(t).mode_chip);
        let ring = chip.expand(c_ring());
        let mut found = false;
        fn walk(s: &Shape, ring: Rect, found: &mut bool) {
            match s {
                Shape::Vec(v) => v.iter().for_each(|s| walk(s, ring, found)),
                Shape::Rect(x) if x.stroke.color == TOKENS.focus_ring && (x.rect.min - ring.min).length() < 0.01 => *found = true,
                _ => {}
            }
        }
        r.shapes.iter().for_each(|c| walk(&c.shape, ring, &mut found));
        assert!(found, "{zoom}x: the focus ring around the chip");
        r.key(Key::Enter);
        assert!(egui::Popup::is_any_open(&r.ctx), "{zoom}x: Enter opens the menu");
        assert!(r.app.arrange.menu.iter().any(|m| m.label == "Write"), "{zoom}x: its rows");
        r.key(Key::Escape);
        assert!(!egui::Popup::is_any_open(&r.ctx), "{zoom}x: Escape closes it");
        assert_eq!(r.mode_of(t), AutomationMode::Latch, "{zoom}x: nothing picked");
        // Space, the global Play/Stop, opens the focused chip's menu as Enter does.
        r.ctx.memory_mut(|m| m.request_focus(id));
        r.frames(2);
        r.key(Key::Space);
        assert!(egui::Popup::is_any_open(&r.ctx), "{zoom}x: Space opens the menu");
        assert!(!r.app.is_playing(), "{zoom}x: and does not start the transport");
        r.key(Key::Escape);
    }
}

fn c_ring() -> f32 {
    crate::tokens::chrome::FOCUS_RING_OFFSET + crate::tokens::chrome::FOCUS_RING_WIDTH / 2.0
}

/// A compact header (under 46 points, no A): a writing mode is the letter chip left of the leftmost
/// toggle and its name's hover text says the mode; Off and Read show nothing.
#[test]
fn a_compact_header_shows_the_letter_chip_for_a_writing_mode_only() {
    for zoom in crate::layout_gate::SCALES {
        let mut r = Rig::new(zoom, 236.0);
        let t = r.track("audio", "Vox");
        r.app.engine.session_mut().track_mut(t).unwrap().height = TrackHeight::Mini;
        r.mode(t, AutomationMode::Read);
        r.frames(3);
        let row = r.row(t);
        assert_eq!(row.height, 24.0, "{zoom}x: compact");
        assert_eq!((row.mode_form, row.mode_chip), (ChipForm::None, [0.0; 4]), "{zoom}x: Read shows nothing");
        r.mode(t, AutomationMode::Latch);
        r.frames(3);
        let row = r.row(t);
        assert_eq!(row.mode_form, ChipForm::Letter, "{zoom}x: Latch");
        let m = row.mute;
        assert_eq!(row.mode_chip, [m[0] - 3.0 - 19.0, m[1], m[0] - 3.0, m[3]], "{zoom}x: left of the leftmost toggle (M)");
        let on_chip: Vec<String> =
            r.texts().into_iter().filter(|(_, _, b)| b.is_positive() && b.intersects(rect(row.mode_chip))).map(|(s, _, _)| s).collect();
        assert_eq!(on_chip, ["L"], "{zoom}x: the letter");
        assert!(row.name_rect[2] <= row.mode_chip[0], "{zoom}x: the name ends before the chip");
        r.frame(vec![Event::PointerMoved(pos2(row.name_rect[0] + 10.0, (row.name_rect[1] + row.name_rect[3]) / 2.0))]);
        r.frames(45);
        assert!(r.texts().iter().any(|(s, _, _)| s.contains("Vox") && s.contains("Automation: Latch")), "{zoom}x: the name's hover text");
        // A click on the letter opens the menu.
        r.click(center(row.mode_chip));
        r.click(r.menu_item("Write").center());
        assert_eq!(r.mode_of(t), AutomationMode::Write, "{zoom}x: picked from the compact chip");
    }
}

/// No two click targets of a header overlap, the column edge's band included, at any tested width,
/// depth or scale, with every track and group in a writing mode (the chip in each of its forms) and
/// the lanes open on some; on full headers and on compact ones (Mini, 24 points, with the letter
/// chip; Micro, 16 points, with the mini letter tile, a click target too).
#[test]
fn no_two_click_targets_of_a_header_overlap() {
    for zoom in crate::layout_gate::SCALES {
        for w in WIDTHS {
            for height in [None, Some(TrackHeight::Mini), Some(TrackHeight::Micro)] {
                let (mut r, tracks, groups) = depths(zoom, w);
                for (k, t) in tracks.iter().chain(&groups).enumerate() {
                    r.mode(*t, [AutomationMode::Touch, AutomationMode::Latch, AutomationMode::Write, AutomationMode::Read][k % 4]);
                    if k % 2 == 0 {
                        r.app.toggle_automation(*t);
                    }
                    if let Some(h) = height {
                        r.app.engine.session_mut().track_mut(*t).unwrap().height = h;
                    }
                }
                r.frames(3);
                for t in tracks.iter().chain(&groups) {
                    let row = r.row(*t);
                    let what = format!("{zoom}x {w} {height:?} {} depth {}", row.name, row.depth);
                    if let Some(h) = height {
                        assert_eq!(row.height, h.points(), "{what}: the row's height");
                    }
                    let chip = if matches!(row.mode_form, ChipForm::Word | ChipForm::Letter | ChipForm::Mini) { row.mode_chip } else { [0.0; 4] };
                    let targets = [
                        ("disclosure", row.disclosure),
                        ("name", row.name_rect),
                        ("mode", chip),
                        ("A", row.automation),
                        ("M", row.mute),
                        ("S", row.solo),
                        ("R", row.arm),
                        ("I", row.monitor),
                        ("volume", row.volume),
                        ("freeze", row.freeze_button),
                        ("takes", row.takes),
                        ("edge", [r.app.arrange.layout.header_edge[0], row.header[1], r.app.arrange.layout.header_edge[2], row.header[3]]),
                    ];
                    let drawn: Vec<(&str, Rect)> = targets.iter().filter(|(_, x)| x[2] > x[0]).map(|(n, x)| (*n, rect(*x))).collect();
                    // Full: name, A, M, S, volume, edge and more; Mini: name, M, S, edge; Micro: name,
                    // edge, and the mini tile on a writing track.
                    let least = match height {
                        None => 7,
                        Some(TrackHeight::Mini) => 4,
                        _ => 2 + usize::from(writing(r.mode_of(*t))),
                    };
                    assert!(drawn.len() >= least, "{what}: the header's controls are drawn {drawn:?}");
                    for (i, (an, a)) in drawn.iter().enumerate() {
                        assert!(a.max.x <= row.header[2] + 0.01 && a.min.x >= row.header[0] - 0.01, "{what}: {an} inside the header");
                        for (bn, b) in &drawn[i + 1..] {
                            assert!(!a.intersect(*b).is_positive(), "{what}: {an} {a:?} overlaps {bn} {b:?}");
                        }
                    }
                }
            }
        }
    }
}

/// Below 24 points (Micro at 16, Custom heights from 16 to 23) a compact header has no toggles and
/// no room for the letter chip: Touch, Latch and Write show the mini letter tile right of the name,
/// a filled Record tile with the letter (no red edge: that is the error look), so a track that will
/// write never looks like a Read track. The status dot (armed, or monitoring) stays its own mark 3
/// to the tile's right; the two never nest and never overlap. Off and Read show nothing. The tile is
/// the chip: its tooltip names the mode, a click opens the mode menu and a pick sets the mode, and
/// a long name still ends in an ellipsis before it.
#[test]
fn under_24_points_a_writing_mode_shows_the_mini_letter_tile() {
    use AutomationMode as M;
    for zoom in crate::layout_gate::SCALES {
        for height in [TrackHeight::Micro, TrackHeight::Custom(23)] {
            let mut r = Rig::new(zoom, 236.0);
            let t = r.track("audio", "Vox");
            r.app.engine.session_mut().track_mut(t).unwrap().height = height;
            for (armed, monitor) in [(false, false), (true, false), (false, true)] {
                let mixer = &mut r.app.engine.session_mut().track_mut(t).unwrap().mixer;
                (mixer.record_arm, mixer.input_monitor) = (armed, monitor);
                for m in [M::Off, M::Read, M::Touch, M::Latch, M::Write] {
                    r.mode(t, m);
                    r.frames(3);
                    let row = r.row(t);
                    let what = format!("{zoom}x {height:?} {m:?} armed {armed} monitor {monitor}");
                    assert_eq!(row.height, height.points(), "{what}: the height");
                    assert_eq!(row.mute, [0.0; 4], "{what}: no toggles under 24 points");
                    let header = rect(row.header);
                    let content = Rect::from_min_max(header.min, pos2(header.max.x, header.max.y - super::super::track_height::HANDLE_H));
                    let circles = r.circles_in(header);
                    assert!(!circles.iter().any(|c| c.stroke.width > 0.0 && c.stroke.color == TOKENS.record), "{what}: no red ring {circles:?}");
                    let dots: Vec<_> = circles.iter().filter(|c| c.fill == TOKENS.record || c.fill == TOKENS.solo).collect();
                    assert_eq!(dots.len(), usize::from(armed || monitor), "{what}: the status dot {circles:?}");
                    if let Some(d) = dots.first() {
                        assert_eq!(d.fill, if armed { TOKENS.record } else { TOKENS.solo }, "{what}: the dot's color");
                    }
                    if matches!(m, M::Touch | M::Latch | M::Write) {
                        assert_eq!(row.mode_form, ChipForm::Mini, "{what}: the mini tile form");
                        assert_eq!(row.mode_text, crate::automation::mode_label(m), "{what}");
                        assert!(row.mode_chip_id.is_some(), "{what}: the tile is a widget");
                        let tile = rect(row.mode_chip);
                        assert_eq!(tile.size(), vec2(th::MINI_WIDTH, th::MINI_HEIGHT), "{what}: 12 by 11");
                        assert_eq!(tile.center().y, content.center().y, "{what}: centered on the content");
                        assert!(content.contains_rect(tile), "{what}: inside the content {tile:?} {content:?}");
                        let fills = r.fills_at(tile);
                        assert_eq!(fills.len(), 1, "{what}: one tile {fills:?}");
                        assert_eq!(fills[0].fill, TOKENS.record, "{what}: the Record fill");
                        assert!(fills[0].stroke.width == 0.0 || fills[0].stroke.color == Color32::TRANSPARENT, "{what}: no edge");
                        assert_eq!(fills[0].corner_radius, egui::CornerRadius::same(th::MINI_RADIUS as u8), "{what}: radius 2");
                        let on_tile: Vec<(String, Rect)> =
                            r.texts().into_iter().filter(|(_, _, b)| b.is_positive() && b.intersects(tile)).map(|(s, _, b)| (s, b)).collect();
                        let letter = &crate::automation::mode_label(m)[..1];
                        assert_eq!(on_tile.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(), [letter], "{what}: the letter");
                        assert!(tile.contains_rect(on_tile[0].1), "{what}: the letter inside the tile {:?} {tile:?}", on_tile[0].1);
                        assert!(row.name_rect[2] <= tile.min.x - th::MINI_GAP, "{what}: the name ends 3 before the tile");
                        if let Some(d) = dots.first() {
                            let dot = Rect::from_center_size(d.center, vec2(2.0 * d.radius, 2.0 * d.radius));
                            assert_eq!(dot.min.x - tile.max.x, th::MINI_GAP, "{what}: the dot 3 right of the tile");
                            assert!(content.contains_rect(dot), "{what}: the dot inside the content");
                        }
                    } else {
                        assert_eq!((row.mode_form, row.mode_chip), (ChipForm::None, [0.0; 4]), "{what}: nothing");
                        assert!(r.fills_at(header).iter().all(|f| f.fill != TOKENS.record), "{what}: no tile");
                    }
                }
            }
            // The tile is the chip: its tooltip, a click opens the menu, a pick sets the mode.
            let mixer = &mut r.app.engine.session_mut().track_mut(t).unwrap().mixer;
            (mixer.record_arm, mixer.input_monitor) = (true, false);
            r.mode(t, M::Write);
            r.frames(3);
            let tile = rect(r.row(t).mode_chip);
            r.frame(vec![Event::PointerMoved(tile.center())]);
            r.frames(45);
            assert!(r.texts().iter().any(|(s, _, _)| s.contains("Automation mode: Write")), "{zoom}x {height:?}: the tile's tooltip");
            r.click(tile.center());
            assert!(egui::Popup::is_any_open(&r.ctx), "{zoom}x {height:?}: a click opens the menu");
            r.click(r.menu_item("Latch").center());
            assert_eq!(r.mode_of(t), M::Latch, "{zoom}x {height:?}: picked from the mini tile");
            // A long name ends in an ellipsis before the tile and the dot.
            r.app.engine.session_mut().track_mut(t).unwrap().name = "Lead vocal double, the long take from Tuesday night".into();
            r.frames(3);
            let row = r.row(t);
            assert!(row.name_elided, "{zoom}x {height:?}: the long name is elided");
            let painted: Vec<Rect> = r.texts().into_iter().filter(|(s, e, _)| *e && s.starts_with("Lead")).map(|(_, _, b)| b).collect();
            assert_eq!(painted.len(), 1, "{zoom}x {height:?}: the name painted once");
            assert!(painted[0].max.x <= rect(row.mode_chip).min.x, "{zoom}x {height:?}: the ellipsis ends before the tile");
        }
    }
}

/// The dot form (a member four or more group levels deep at 236): A carries the mode in its
/// accessible name and its tooltip, as the letter chip does, and Shift+F10 (the context menu key's
/// gesture) on the focused A opens the mode menu under A, whose rows the keyboard reaches.
#[test]
fn in_the_dot_form_a_names_the_mode_and_the_keyboard_opens_its_menu() {
    for zoom in crate::layout_gate::SCALES {
        let (mut r, tracks, _) = depths(zoom, 236.0);
        let t = tracks[3];
        r.mode(t, AutomationMode::Latch);
        r.frames(3);
        let row = r.row(t);
        assert_eq!(row.mode_form, ChipForm::Dot, "{zoom}x: the rig's form");
        let id = row.automation_id.expect("A's widget");
        // Reach A from the keyboard (a focus moved between frames gains no focus event): back one
        // widget with Shift+Tab and forward to A with Tab.
        r.ctx.memory_mut(|m| m.request_focus(id));
        r.frames(2);
        r.key_with(Key::Tab, egui::Modifiers::SHIFT);
        assert_ne!(r.ctx.memory(|m| m.focused()), Some(id), "{zoom}x: Shift+Tab leaves A");
        r.events.clear();
        r.key(Key::Tab);
        assert_eq!(r.ctx.memory(|m| m.focused()), Some(id), "{zoom}x: Tab comes back to A");
        let named: Vec<String> = r
            .events
            .iter()
            .filter_map(|e| match e {
                egui::output::OutputEvent::FocusGained(info) => info.label.clone(),
                _ => None,
            })
            .collect();
        assert_eq!(named, ["Show automation. Automation mode: Latch"], "{zoom}x: A's accessible name in the dot form");
        // The tooltip names the mode too.
        r.frame(vec![Event::PointerMoved(center(row.automation))]);
        r.frames(45);
        assert!(r.texts().iter().any(|(s, _, _)| s.contains("Automation mode: Latch")), "{zoom}x: A's tooltip");
        r.frame(vec![Event::PointerMoved(pos2(5.0, 5.0))]);
        r.frames(2);
        // Shift+F10 on the focused A: the mode menu, under A.
        r.ctx.memory_mut(|m| m.request_focus(id));
        r.frames(2);
        r.key_with(Key::F10, egui::Modifiers::SHIFT);
        assert!(egui::Popup::is_any_open(&r.ctx), "{zoom}x: Shift+F10 opens the menu");
        assert!(!r.app.ui.auto_shown.contains(&t), "{zoom}x: and does not toggle the lanes");
        let off = r.menu_item("Off");
        assert!(off.min.y >= row.automation[3] - 0.5, "{zoom}x: the menu opens under A {off:?} {:?}", row.automation);
        // The keyboard reaches the rows: Tab to Write and press Enter.
        let write = r.menu_item("Write");
        let mut reached = false;
        for _ in 0..12 {
            r.key(Key::Tab);
            let focused = r.ctx.memory(|m| m.focused()).and_then(|f| r.ctx.read_response(f)).map(|resp| resp.rect);
            // The row's own button (the menu's area is focusable too and holds every row).
            if focused.is_some_and(|f| (f.center() - write.center()).length() < 1.0 && (f.height() - write.height()).abs() < 1.0) {
                reached = true;
                break;
            }
        }
        assert!(reached, "{zoom}x: Tab reaches the Write row");
        r.key(Key::Enter);
        assert_eq!(r.mode_of(t), AutomationMode::Write, "{zoom}x: picked from the keyboard");
        assert!(!egui::Popup::is_any_open(&r.ctx), "{zoom}x: the pick closes the menu");
    }
}
