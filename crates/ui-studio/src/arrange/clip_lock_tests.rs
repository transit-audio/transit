//! Locking clips from the arrangement (#841), driven like a user: raw pointer and key events, one
//! frame at a time, at 1.0 and 1.5 pixels per point. The clip's right-click menu (and Shift+F10 on
//! the focused timeline) carries Lock/Unlock Position and Lock/Unlock Editing for the selected
//! clips, each one undo step through the engine's `clip.time_lock` and `clip.edit_lock`; a locked
//! clip shows the lock glyph before its name, which yields to the name on a narrow clip.

use super::*;
use crate::tokens::clip_lock as cl;
use egui::epaint::ClippedShape;
use egui::{Event, Key, PointerButton};

struct Rig {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    shapes: Vec<ClippedShape>,
    track: TrackId,
}

impl Rig {
    /// An instrument track at `zoom` with no clips yet.
    fn new(zoom: f32) -> Rig {
        let mut app = crate::tests::app();
        app.ui.show_mixer = false;
        app.ui.show_devices = false;
        app.ui.ui_zoom = zoom;
        let v = app.run("track.new", json!({"kind": "instrument", "name": "Keys"})).unwrap();
        let track = TrackId(v["tracks"][0].as_u64().unwrap());
        let mut r = Rig { app, ctx: egui::Context::default(), time: 0.0, shapes: Vec::new(), track };
        r.frames(3);
        r
    }

    /// A MIDI clip named `name` starting `at` points into the timeline, `width` points wide.
    fn clip(&mut self, name: &str, at: f32, width: f32) -> ClipId {
        let spp = self.app.arrange.layout.samples_per_px;
        // From the view's left edge, or the session start (where a new MIDI clip may begin) if later.
        let left = self.app.arrange.layout.scroll.max(self.app.engine.session().start());
        let start = left + (f64::from(at) * spp) as i64;
        let end = start + (f64::from(width) * spp) as i64;
        let v = self.app.run("midi.new_clip", json!({"tracks": [self.track.0], "start": start, "end": end})).unwrap();
        let id = ClipId(v["clip"].as_u64().unwrap());
        self.app.run("clip.rename", json!({"clips": [id.0], "name": name})).unwrap();
        self.app.run("edit.select_none", json!({})).unwrap();
        self.frames(3);
        id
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
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame(Vec::new());
        }
    }

    fn button(&mut self, at: Pos2, button: PointerButton) {
        self.frame(vec![Event::PointerMoved(at)]);
        self.frame(vec![Event::PointerButton { pos: at, button, pressed: true, modifiers: Default::default() }]);
        self.frame(vec![Event::PointerButton { pos: at, button, pressed: false, modifiers: Default::default() }]);
        self.frames(2);
    }

    fn key_with(&mut self, key: Key, modifiers: egui::Modifiers) {
        self.frame(vec![Event::ModifiersChanged(modifiers), Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]);
        self.frame(vec![
            Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers },
            Event::ModifiersChanged(egui::Modifiers::NONE),
        ]);
        self.frames(2);
    }

    fn rect_of(&self, clip: ClipId) -> Rect {
        rect(self.app.arrange.layout.clips.iter().find(|c| c.id == clip.0).unwrap_or_else(|| panic!("{clip:?} is drawn")).rect)
    }

    /// Right-clicks the middle of `clip`'s body.
    fn right_click(&mut self, clip: ClipId) {
        let at = self.rect_of(clip).center();
        self.button(at, PointerButton::Secondary);
    }

    /// The open menu's row `label` as last drawn, or `None` when the open menu has no such row.
    fn row(&self, label: &str) -> Option<Rect> {
        if !egui::Popup::is_any_open(&self.ctx) {
            return None;
        }
        self.app.arrange.menu.iter().rev().find(|m| m.label == label && m.visible).map(|m| rect(m.rect))
    }

    /// Clicks the open menu's row `label`.
    fn pick(&mut self, label: &str) {
        let row = self.row(label).unwrap_or_else(|| panic!("no open row {label:?}: {:?}", self.app.arrange.menu));
        self.button(row.center(), PointerButton::Primary);
    }

    fn select(&mut self, clips: &[ClipId]) {
        self.app.run("edit.select", json!({"clips": clips.iter().map(|c| c.0).collect::<Vec<_>>()})).unwrap();
        self.frames(2);
    }

    /// (time locked, edit locked) of `clip`.
    fn locks(&self, clip: ClipId) -> (bool, bool) {
        let c = self.app.engine.session().find_clip(clip).unwrap().1;
        (c.time_locked, c.edit_locked)
    }

    fn undo_len(&self) -> usize {
        self.app.engine.undo_history().len()
    }

    /// Every textured mesh painted (an icon), by its bounds.
    fn icons(&self) -> Vec<Rect> {
        let mut out = Vec::new();
        for c in &self.shapes {
            fn walk(s: &egui::Shape, out: &mut Vec<Rect>) {
                match s {
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                    egui::Shape::Mesh(m) if m.texture_id != egui::TextureId::default() => out.push(m.calc_bounds()),
                    _ => {}
                }
            }
            walk(&c.shape, &mut out);
        }
        out
    }

    /// Where the text `name` was painted: its left edge, or `None` when it was not painted.
    fn name_x(&self, name: &str) -> Option<f32> {
        let mut out = None;
        for c in &self.shapes {
            fn walk(s: &egui::Shape, name: &str, out: &mut Option<f32>) {
                match s {
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, name, out)),
                    egui::Shape::Text(t) if t.galley.text() == name => *out = Some(t.pos.x),
                    _ => {}
                }
            }
            walk(&c.shape, name, &mut out);
        }
        out
    }
}

fn rect(r: R4) -> Rect {
    Rect::from_min_max(pos2(r[0], r[1]), pos2(r[2], r[3]))
}

/// Mouse: a right-click on a selected clip opens the menu for the whole selection; Lock Position
/// and Lock Editing each set their own flag on every selected clip and nothing else, as one undo
/// step; the rows then read Unlock and unlock; undo restores the flag.
#[test]
fn the_clip_menu_locks_and_unlocks_the_selected_clips_one_undo_step_each() {
    for zoom in crate::layout_gate::SCALES {
        let mut r = Rig::new(zoom);
        let (a, b, c) = (r.clip("A", 20.0, 140.0), r.clip("B", 180.0, 140.0), r.clip("C", 340.0, 140.0));
        r.select(&[a, b]);
        r.right_click(a);
        assert_eq!(r.app.engine.session().edit.selected_clips, [a, b], "{zoom}x: a right-click inside the selection keeps it");
        assert!(r.row("Lock Position").is_some() && r.row("Lock Editing").is_some(), "{zoom}x: the lock rows: {:?}", r.app.arrange.menu);
        let undo = r.undo_len();
        r.pick("Lock Position");
        assert_eq!([r.locks(a), r.locks(b), r.locks(c)], [(true, false), (true, false), (false, false)], "{zoom}x: Lock Position");
        assert_eq!(r.undo_len(), undo + 1, "{zoom}x: one undo step");
        assert!(!egui::Popup::is_any_open(&r.ctx), "{zoom}x: the pick closes the menu");

        r.right_click(b);
        assert!(r.row("Unlock Position").is_some() && r.row("Lock Position").is_none(), "{zoom}x: the row reads Unlock");
        r.pick("Lock Editing");
        assert_eq!([r.locks(a), r.locks(b), r.locks(c)], [(true, true), (true, true), (false, false)], "{zoom}x: Lock Editing");
        assert_eq!(r.undo_len(), undo + 2, "{zoom}x: one undo step");

        r.right_click(a);
        assert!(r.row("Unlock Editing").is_some(), "{zoom}x: the editing row reads Unlock");
        r.pick("Unlock Position");
        assert_eq!([r.locks(a), r.locks(b)], [(false, true), (false, true)], "{zoom}x: Unlock Position leaves the edit lock");
        assert_eq!(r.undo_len(), undo + 3, "{zoom}x: one undo step");

        r.app.run("edit.undo", json!({})).unwrap();
        assert_eq!([r.locks(a), r.locks(b)], [(true, true), (true, true)], "{zoom}x: undo puts the position lock back");
    }
}

/// A right-click on a clip outside the selection selects it alone first (as the track menu, Ableton
/// and Logic do), and the rows act on it only.
#[test]
fn a_right_click_on_an_unselected_clip_selects_it_and_locks_only_it() {
    for zoom in crate::layout_gate::SCALES {
        let mut r = Rig::new(zoom);
        let (a, b) = (r.clip("A", 20.0, 140.0), r.clip("B", 180.0, 140.0));
        r.select(&[a]);
        r.right_click(b);
        assert_eq!(r.app.engine.session().edit.selected_clips, [b], "{zoom}x: the clicked clip alone");
        r.pick("Lock Editing");
        assert_eq!([r.locks(a), r.locks(b)], [(false, false), (false, true)], "{zoom}x");
    }
}

/// A mixed selection (one clip locked, one not) reads Lock, as the engine's toggle locks unless
/// every selected clip is locked; the row locks them all.
#[test]
fn a_mixed_selection_reads_lock_and_locks_every_selected_clip() {
    for zoom in crate::layout_gate::SCALES {
        let mut r = Rig::new(zoom);
        let (a, b) = (r.clip("A", 20.0, 140.0), r.clip("B", 180.0, 140.0));
        r.app.run("clip.time_lock", json!({"clips": [a.0]})).unwrap();
        r.select(&[a, b]);
        r.right_click(a);
        assert!(r.row("Lock Position").is_some() && r.row("Unlock Position").is_none(), "{zoom}x: mixed reads Lock");
        r.pick("Lock Position");
        assert_eq!([r.locks(a), r.locks(b)], [(true, false), (true, false)], "{zoom}x: both locked");
    }
}

/// Keyboard: Shift+F10 on the focused timeline opens the clip menu for the selection, under the
/// first selected clip, and its rows act on the selection.
#[test]
fn shift_f10_on_the_timeline_opens_the_clip_menu_for_the_selection() {
    for zoom in crate::layout_gate::SCALES {
        let mut r = Rig::new(zoom);
        let (a, b) = (r.clip("A", 20.0, 140.0), r.clip("B", 180.0, 140.0));
        r.select(&[b]);
        let id = r.app.arrange.layout.timeline_id.expect("the timeline's widget");
        r.ctx.memory_mut(|m| m.request_focus(id));
        r.frames(2);
        assert!(!egui::Popup::is_any_open(&r.ctx), "{zoom}x: no menu yet");
        r.key_with(Key::F10, egui::Modifiers::SHIFT);
        assert!(egui::Popup::is_any_open(&r.ctx), "{zoom}x: Shift+F10 opens the menu");
        assert_eq!(r.app.arrange.menu_target.map(|t| t.0), Some(b), "{zoom}x: the menu is the selected clip's");
        let row = r.row("Lock Position").unwrap_or_else(|| panic!("{zoom}x: the lock rows: {:?}", r.app.arrange.menu));
        let clip = r.rect_of(b);
        assert!(row.min.y >= clip.max.y - 0.5 && row.min.x >= clip.min.x - 0.5, "{zoom}x: the menu opens under B {row:?} {clip:?}");
        r.pick("Lock Position");
        assert_eq!([r.locks(a), r.locks(b)], [(false, false), (true, false)], "{zoom}x");
    }
}

/// The glyph: drawn exactly for the locked clips, in their name strips before the name, with a
/// hover text naming the lock; none on an unlocked clip.
#[test]
fn the_lock_glyph_is_drawn_exactly_for_locked_clips_and_names_the_lock() {
    for zoom in crate::layout_gate::SCALES {
        let mut r = Rig::new(zoom);
        let names = ["Free", "Placed", "Guarded", "Both"];
        let ids: Vec<ClipId> = names.iter().enumerate().map(|(i, n)| r.clip(n, 20.0 + 140.0 * i as f32, 120.0)).collect();
        r.app.run("clip.time_lock", json!({"clips": [ids[1].0, ids[3].0]})).unwrap();
        r.app.run("clip.edit_lock", json!({"clips": [ids[2].0, ids[3].0]})).unwrap();
        r.frames(3);
        let glyphs = r.app.arrange.layout.clip_locks.clone();
        let drawn: Vec<(u64, &str)> = glyphs.iter().map(|g| (g.clip, g.tip)).collect();
        assert_eq!(
            drawn,
            [(ids[1].0, "Position locked"), (ids[2].0, "Editing locked"), (ids[3].0, "Position and editing locked")],
            "{zoom}x: one glyph per locked clip"
        );
        let icons = r.icons();
        for (i, id) in ids.iter().enumerate() {
            let clip = r.rect_of(*id);
            let strip = Rect::from_min_max(clip.min, pos2(clip.max.x, clip.min.y + CLIP_NAME_H));
            let painted: Vec<&Rect> = icons.iter().filter(|m| strip.contains_rect(**m)).collect();
            let name = r.name_x(names[i]).unwrap_or_else(|| panic!("{zoom}x: {} is painted", names[i]));
            match glyphs.iter().find(|g| g.clip == id.0) {
                None => {
                    assert!(painted.is_empty(), "{zoom}x: no icon on {}: {painted:?}", names[i]);
                    assert!((name - (clip.min.x + 4.0)).abs() <= 1.0 / zoom, "{zoom}x: the free clip's name keeps its place");
                }
                Some(g) => {
                    let g = rect(g.rect);
                    assert_eq!(painted.len(), 1, "{zoom}x: one icon on {}", names[i]);
                    let px = 1.0 / zoom;
                    assert!(
                        (painted[0].center() - g.center()).length() <= px && (painted[0].width() - cl::SIZE).abs() <= px,
                        "{zoom}x: {painted:?} at {g:?}"
                    );
                    assert!(g.left() >= clip.min.x + 4.0 - 0.01 && name >= g.right() + cl::GAP - 1.0 / zoom, "{zoom}x: the glyph leads the name");
                }
            }
        }
        // Its hover text names the lock.
        let at = rect(glyphs[2].rect).center();
        r.frame(vec![Event::PointerMoved(at)]);
        r.frames(45);
        let tip = r.name_x("Position and editing locked").is_some();
        assert!(tip, "{zoom}x: the glyph's hover text");
    }
}

/// Narrow: the glyph shows only while the name keeps `clipLock.nameFloor` after it; on a
/// narrower clip the glyph goes and the name keeps the strip from its usual start.
#[test]
fn the_glyph_yields_to_the_name_on_a_narrow_clip() {
    for zoom in crate::layout_gate::SCALES {
        let mut r = Rig::new(zoom);
        // The narrowest width that keeps the glyph: the pad, the glyph, the gap and the floor.
        let keep = 4.0 + cl::SIZE + cl::GAP + cl::NAME_FLOOR;
        let wide = r.clip("Wide", 20.0, keep + 2.0);
        let narrow = r.clip("Narrow", 180.0, keep - 2.0);
        r.app.run("clip.edit_lock", json!({"clips": [wide.0, narrow.0]})).unwrap();
        r.frames(3);
        let shown: Vec<u64> = r.app.arrange.layout.clip_locks.iter().map(|g| g.clip).collect();
        assert_eq!(shown, [wide.0], "{zoom}x: the narrow clip's glyph yields");
        let n = r.rect_of(narrow);
        let strip = Rect::from_min_max(n.min, pos2(n.max.x, n.min.y + CLIP_NAME_H));
        assert!(r.icons().iter().all(|m| !strip.intersects(*m)), "{zoom}x: no icon on the narrow clip");
        let x = r.name_x("Narrow").expect("the narrow clip's name is painted");
        assert!((x - (n.min.x + 4.0)).abs() <= 1.0 / zoom, "{zoom}x: its name keeps its start: {x} on {n:?}");
    }
}

/// The rule in numbers, at its edge.
#[test]
fn glyph_rect_shows_at_the_floor_and_not_below() {
    let strip = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, CLIP_NAME_H));
    let x = 4.0;
    let edge = x + cl::SIZE + cl::GAP + cl::NAME_FLOOR;
    let r = super::clip_locks::glyph_rect(x, edge, strip).expect("at the floor");
    assert_eq!((r.min.x, r.width()), (x, cl::SIZE));
    assert!(super::clip_locks::glyph_rect(x, edge - 0.5, strip).is_none(), "below the floor");
}
