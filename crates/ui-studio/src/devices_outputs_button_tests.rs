//! The instrument card's Outputs button (ADR 0068 decision 7, issue #365): drawn only for a plug-in
//! that declares extra outputs, a menu button on its own row whose face says what is free, whose
//! list (New Track from Output) opens upward from the bottom pane, and whose pick is
//! `track.new_from_output`; the replace-instrument dropdown does not carry that entry. Every
//! interface case runs at 1.0, 1.5 and 2.0 pixels per point in the bundled fonts.

use crate::devices_outputs::NOTE;
use crate::tests::*;
use egui::epaint::ClippedShape;
use egui::{Event, Key, Pos2, Rect, Shape, pos2, vec2};
use transit_dsp::OutputDesc;
use transit_model::Insert;

const PLUGIN: &str = "clap:org.soundcraft.test.multi-out";
const SCALES: [f32; 3] = [1.0, 1.5, 2.0];
/// A desktop window at 100 percent, and the maintainer's 1920 × 1080 display at 150 percent.
const WINDOW_1X: [f32; 2] = [1366.0, 768.0];
const WINDOW_150: [f32; 2] = [1280.0, 720.0];

fn declared(n: u32) -> Vec<OutputDesc> {
    (1..=n).map(|index| OutputDesc { index, id: Some(index + 1), name: format!("Out {index}"), channels: 2 }).collect()
}

pub(crate) struct Rig {
    pub(crate) app: StudioApp,
    pub(crate) ctx: egui::Context,
    time: f64,
    pub(crate) t: TrackId,
    window: [f32; 2],
    shapes: Vec<ClippedShape>,
}

impl Rig {
    /// A focused instrument track whose (test) plug-in declares `n` extra outputs, drawn at `ppp`
    /// in a 1400 × 800 point window.
    pub(crate) fn new(ppp: f32, n: u32) -> Self {
        Self::sized(ppp, n, [1400.0, 800.0])
    }

    /// The same in a `window` (points) wide and high.
    pub(crate) fn sized(ppp: f32, n: u32, window: [f32; 2]) -> Self {
        let mut app = app();
        let t = new_track(&mut app, json!({"kind": "instrument", "name": "Drums"}));
        app.engine.session_mut().track_mut(t).unwrap().instrument = Some(Insert::new(PLUGIN));
        if n > 0 {
            app.engine.set_plugin_outputs(t, PLUGIN, "Multi Out", declared(n));
        }
        app.ui.show_devices = true;
        app.focus(t);
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::fonts::bundled_for_tests());
        let mut rig = Rig { app, ctx, time: 0.0, t, window, shapes: Vec::new() };
        // The first frames settle the app's own scale; the case's scale is set after them.
        rig.frames(3);
        rig.ctx.set_pixels_per_point(ppp);
        rig.frames(4);
        assert_eq!(rig.ctx.pixels_per_point(), ppp);
        rig
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(self.window[0], self.window[1]))),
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

    pub(crate) fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame(Vec::new());
        }
    }

    fn key(&mut self, key: Key) {
        let m = egui::Modifiers::NONE;
        self.frame(vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: m }]);
        self.frame(vec![Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: m }]);
        self.frames(2);
    }

    /// A key held down: one press, `repeats` OS key-repeat presses (one per frame), the release.
    fn held(&mut self, key: Key, repeats: usize) {
        let m = egui::Modifiers::NONE;
        let ev = |pressed, repeat| Event::Key { key, physical_key: None, pressed, repeat, modifiers: m };
        self.frame(vec![ev(true, false)]);
        for _ in 0..repeats {
            self.frame(vec![ev(true, true)]);
        }
        self.frame(vec![ev(false, false)]);
        self.frames(2);
    }

    pub(crate) fn card(&self) -> crate::mixer::DeviceCard {
        self.app.mixer.devices.cards.iter().find(|c| c.slot.is_none()).cloned().expect("the instrument card")
    }

    pub(crate) fn rows(&self) -> Vec<crate::mixer::MenuItem> {
        self.app.mixer.devices.menu.iter().filter(|m| m.value.starts_with("output:")).cloned().collect()
    }

    fn row(&self, n: u32) -> Rect {
        let m = self.rows().into_iter().find(|m| m.value == format!("output:{n}")).unwrap_or_else(|| panic!("the row of output {n}"));
        Rect::from_min_max(pos2(m.rect[0], m.rect[1]), pos2(m.rect[2], m.rect[3]))
    }

    pub(crate) fn open_list(&mut self) {
        let b = self.card().outputs_button;
        assert_ne!(b, [0.0; 4], "a button to click");
        click(&mut self.app, mid(b));
        self.frames(6);
    }

    fn tracks(&self) -> usize {
        self.app.engine.session().tracks.len()
    }

    /// The text shapes painted with exactly `text`: (rect, elided).
    fn texts(&self, text: &str) -> Vec<(Rect, bool)> {
        let mut out = Vec::new();
        fn walk(s: &Shape, text: &str, out: &mut Vec<(Rect, bool)>) {
            match s {
                Shape::Vec(v) => v.iter().for_each(|s| walk(s, text, out)),
                Shape::Text(t) if t.galley.text() == text => out.push((t.galley.rect.translate(t.pos.to_vec2()), t.galley.elided)),
                _ => {}
            }
        }
        self.shapes.iter().for_each(|c| walk(&c.shape, text, &mut out));
        out
    }

    fn focus_button(&mut self) {
        let id = self.card().outputs_id.expect("the button's widget");
        self.ctx.memory_mut(|m| m.request_focus(id));
        self.frames(2);
        assert!(self.focused(), "the button has the keyboard");
    }

    fn focused(&self) -> bool {
        self.card().outputs_id.is_some_and(|id| self.ctx.memory(|m| m.has_focus(id)))
    }

    fn open(&self) -> bool {
        self.card().outputs_list != [0.0; 4]
    }
}

/// The list's edge facing the button sits on the first whole pixel at least 4 from it (the popup
/// is drawn on whole pixels; a button on a half pixel must not narrow the gap).
fn gap_ok(gap: f32, ppp: f32) -> bool {
    (4.0 - 1e-3..4.0 + 1.0 / ppp).contains(&gap)
}

fn rect(r: [f32; 4]) -> Rect {
    Rect::from_min_max(pos2(r[0], r[1]), pos2(r[2], r[3]))
}

#[test]
fn the_button_reads_what_is_free() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 9);
        assert_eq!(r.card().outputs_text, "9 extra outputs", "at {ppp}");
        r.app.new_track_from_output(r.t, 2).unwrap();
        r.frames(3);
        assert_eq!(r.card().outputs_text, "8 of 9 outputs free", "at {ppp}");
        for n in 3..=10 {
            r.app.new_track_from_output(r.t, n).unwrap();
        }
        r.frames(3);
        assert_eq!(r.card().outputs_text, "All 9 outputs in use", "at {ppp}");
        assert!(r.card().outputs_available, "all taken still opens, at {ppp}");
        let one = Rig::new(ppp, 1);
        assert_eq!(one.card().outputs_text, "1 extra output", "at {ppp}");
        let hover = one.card().outputs_hover;
        assert!(hover.contains(" has 1 output besides its main one. Give it its own track: a new aux track after Drums takes it."), "{hover}");
    }
}

#[test]
fn a_single_output_instrument_has_no_button() {
    for ppp in SCALES {
        let r = Rig::new(ppp, 0);
        let c = r.card();
        assert_eq!((c.outputs_button, c.outputs_text.as_str()), ([0.0; 4], ""), "at {ppp}");
    }
}

/// The button's own row under the format line (x 8 to 160, y 46 to 68 on the 168 card), the same
/// rectangle whatever is taken, every face in one line without an ellipsis, clear of the format
/// line and Edit; the card's rectangle is as without the button.
#[test]
fn the_button_sits_on_its_row_and_never_moves() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 63);
        let card = r.card();
        let (b, c) = (rect(card.outputs_button), rect(card.rect));
        assert_eq!(b, Rect::from_min_size(c.min + vec2(8.0, 46.0), vec2(c.width() - 16.0, 22.0)), "at {ppp}");
        assert_eq!(c.width(), 168.0, "the card as built at {ppp}");
        assert!(b.min.y > rect(card.pick_button).max.y + 14.0, "under the format line at {ppp}");
        assert!(b.max.y < rect(card.editor_button).min.y, "clears Edit at {ppp}");
        let without = Rig::new(ppp, 0).card();
        assert_eq!(card.rect, without.rect, "the card's rectangle at {ppp}");
        let mut faces = vec![(card.outputs_text.clone(), b)];
        r.app.new_track_from_output(r.t, 2).unwrap();
        r.frames(3);
        faces.push((r.card().outputs_text.clone(), rect(r.card().outputs_button)));
        for n in 3..=64 {
            r.app.new_track_from_output(r.t, n).unwrap();
        }
        r.frames(3);
        faces.push((r.card().outputs_text.clone(), rect(r.card().outputs_button)));
        let texts: Vec<&str> = faces.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(texts, ["63 extra outputs", "62 of 63 outputs free", "All 63 outputs in use"], "at {ppp}");
        assert!(faces.iter().all(|(_, at)| *at == b), "the button does not move at {ppp}: {faces:?}");
        // Drawn in one line, whole, inside the text's room (152 - 8 - 6 - 12 - 5 = 121).
        for (text, _) in &faces {
            let mut s = Rig::new(ppp, 63);
            if text.starts_with("62") {
                s.app.new_track_from_output(s.t, 2).unwrap();
            } else if text.starts_with("All") {
                for n in 2..=64 {
                    s.app.new_track_from_output(s.t, n).unwrap();
                }
            }
            s.frames(3);
            let drawn = s.texts(text);
            assert_eq!(drawn.len(), 1, "{text:?} drawn once at {ppp}");
            let (at, elided) = drawn[0];
            assert!(!elided, "{text:?} not elided at {ppp}");
            assert!(at.min.x >= b.min.x + 8.0 - 0.5 && at.max.x <= b.max.x - 23.0 + 0.5, "{text:?} {at:?} in its room of {b:?} at {ppp}");
        }
    }
}

#[test]
fn a_click_opens_the_list_upward_and_a_row_makes_the_receiving_track() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 9);
        let tracks = r.tracks();
        r.open_list();
        let card = r.card();
        let (b, list) = (rect(card.outputs_button), rect(card.outputs_list));
        assert!(card.outputs_list_above, "upward at {ppp}");
        assert!(gap_ok(b.min.y - list.max.y, ppp), "{list:?} 4 above {b:?} at {ppp}");
        let rows = r.rows();
        assert_eq!(rows.len(), 9, "one row per output at {ppp}");
        // The note line heads the list, then the outputs in ascending order.
        let note = r.texts(NOTE);
        assert_eq!(note.len(), 1, "the note line at {ppp}");
        let tops: Vec<f32> = (2..=10).map(|n| r.row(n).min.y).collect();
        assert!(tops.windows(2).all(|w| w[0] < w[1]), "ascending from the top at {ppp}: {tops:?}");
        assert!(note[0].0.max.y <= tops[0], "the note above output 2 at {ppp}");
        // No check gutter: a row's text starts 12 inside the popup's edge.
        let text = r.texts("2 · Out 1 (stereo)");
        assert_eq!(text.len(), 1, "the first row's text at {ppp}");
        let inset = text[0].0.min.x - list.min.x;
        assert!((inset - 12.0 - 1.0).abs() < 0.75, "text {inset} inside the edge at {ppp}");
        let at = r.row(4).center();
        click(&mut r.app, (at.x, at.y));
        r.frames(6);
        assert_eq!(r.tracks(), tracks + 1, "at {ppp}");
        let taker = r.app.engine.session().tracks.last().cloned().unwrap();
        assert_eq!(taker.audio_from.expect("the new track is fed by the output").output.number(), 4, "at {ppp}");
        assert!(!r.open(), "the pick closes the list at {ppp}");
        assert_eq!(r.card().outputs_text, "8 of 9 outputs free", "at {ppp}");
        // The taken output is disabled: the same row does nothing; its track's name shows at its right.
        r.open_list();
        let name = taker.name.clone();
        let named = r.texts(&name);
        assert!(
            named.iter().any(|(at, _)| (rect(r.card().outputs_list).max.x - at.max.x - 12.0 - 1.0).abs() < 0.75),
            "{name:?} 12 inside the right edge at {ppp}: {named:?}"
        );
        let at = r.row(4).center();
        click(&mut r.app, (at.x, at.y));
        r.frames(6);
        assert_eq!(r.tracks(), tracks + 1, "a taken output makes no second track at {ppp}");
    }
}

/// The engine's undo history and the session's tracks: what a command leaves behind.
fn outcome(app: &mut StudioApp) -> (Value, Value) {
    let history = app.engine.execute("engine.history", &json!({})).unwrap();
    (history, serde_json::to_value(&app.engine.session().tracks).unwrap())
}

/// The control is a presentation of `track.new_from_output`: a pick leaves exactly what that
/// command run directly leaves (the same undo history and the same tracks), and opening the list
/// changes nothing until a row is picked.
#[test]
fn a_pick_from_the_list_is_track_new_from_output_and_opening_changes_nothing() {
    for ppp in SCALES {
        let mut picked = Rig::new(ppp, 9);
        let before = outcome(&mut picked.app);
        picked.open_list();
        assert_eq!(outcome(&mut picked.app), before, "opening the list changes nothing at {ppp}");
        let row = picked.rows().into_iter().find(|m| m.value == "output:5").expect("the row of output 5");
        click(&mut picked.app, mid(row.rect));
        picked.frames(6);
        let mut direct = Rig::new(ppp, 9);
        direct.app.run("track.new_from_output", json!({"track": direct.t.0, "output": 5})).unwrap();
        direct.frames(6);
        assert_ne!(outcome(&mut picked.app), before, "the pick made a track at {ppp}");
        assert_eq!(outcome(&mut picked.app), outcome(&mut direct.app), "the pick is the command at {ppp}");
    }
}

/// Enter opens the list from the focused button on its first free row, the arrows move over the
/// taken rows, Enter picks (the same command as a click), Escape closes and leaves the focus on
/// the button; opening and moving change nothing.
#[test]
fn the_keyboard_opens_moves_picks_and_closes() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 9);
        r.app.new_track_from_output(r.t, 3).unwrap();
        r.frames(3);
        let before = outcome(&mut r.app);
        r.focus_button();
        r.key(Key::Enter);
        assert!(r.open(), "Enter opens the list at {ppp}");
        assert_eq!(r.card().outputs_key_row, Some(2), "on the first free row at {ppp}");
        r.key(Key::ArrowDown);
        assert_eq!(r.card().outputs_key_row, Some(4), "over the taken 3 at {ppp}");
        r.key(Key::ArrowUp);
        r.key(Key::ArrowUp);
        assert_eq!(r.card().outputs_key_row, Some(2), "stops at the first at {ppp}");
        assert!(r.open() && r.focused(), "the arrows stay in the list at {ppp}");
        assert_eq!(outcome(&mut r.app), before, "opening and moving change nothing at {ppp}");
        r.key(Key::Escape);
        assert!(!r.open(), "Escape closes at {ppp}");
        assert!(r.focused(), "and leaves the focus on the button at {ppp}");
        assert_eq!(outcome(&mut r.app), before, "Escape changes nothing at {ppp}");
        // Space opens too; Down twice from output 2 skips the taken 3 to land on 5; Enter picks it.
        r.key(Key::Space);
        assert!(r.open(), "Space opens the list at {ppp}");
        r.key(Key::ArrowDown);
        r.key(Key::ArrowDown);
        assert_eq!(r.card().outputs_key_row, Some(5), "at {ppp}");
        r.key(Key::Enter);
        assert!(!r.open(), "the pick closes the list at {ppp}");
        let taker = r.app.engine.session().tracks.last().cloned().unwrap();
        assert_eq!(taker.audio_from.expect("a receiving track").output.number(), 5, "at {ppp}");
        let mut direct = Rig::new(ppp, 9);
        direct.app.new_track_from_output(direct.t, 3).unwrap();
        direct.app.run("track.new_from_output", json!({"track": direct.t.0, "output": 5})).unwrap();
        direct.frames(3);
        assert_eq!(outcome(&mut r.app), outcome(&mut direct.app), "the keyboard's pick is the command at {ppp}");
    }
}

/// A click outside closes the list and changes nothing.
#[test]
fn a_click_outside_closes_the_list() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 9);
        let before = outcome(&mut r.app);
        r.open_list();
        assert!(r.open(), "at {ppp}");
        click(&mut r.app, (5.0, 300.0));
        r.frames(6);
        assert!(!r.open(), "closed at {ppp}");
        assert_eq!(r.tracks(), before.1.as_array().unwrap().len(), "no track at {ppp}");
    }
}

/// A frozen source and a plug-in that is not loaded while tracks wait: the unavailable look, the
/// reason on hover, no list.
#[test]
fn frozen_and_not_loaded_are_unavailable_and_do_not_open() {
    for ppp in SCALES {
        let mut frozen = Rig::new(ppp, 9);
        let render = transit_model::Frozen { source: transit_model::SourceId(999), start: 0, length: 10, hash: 0, revision: 0, latency: 0 };
        frozen.app.engine.session_mut().track_mut(frozen.t).unwrap().freeze = Some(render);
        frozen.frames(3);
        let c = frozen.card();
        assert_eq!((c.outputs_text.as_str(), c.outputs_available), ("9 extra outputs", false), "at {ppp}");
        assert!(c.outputs_hover.starts_with("Drums is frozen: it plays its render and "), "{}", c.outputs_hover);
        frozen.open_list();
        assert!(!frozen.open(), "a frozen source's button does not open at {ppp}");
        let mut gone = Rig::new(ppp, 9);
        gone.app.new_track_from_output(gone.t, 2).unwrap();
        gone.app.new_track_from_output(gone.t, 3).unwrap();
        gone.app.engine.set_plugin_outputs(gone.t, PLUGIN, "", Vec::new());
        gone.frames(3);
        let c = gone.card();
        assert_eq!((c.outputs_text.as_str(), c.outputs_available), ("Feeds 2 tracks", false), "at {ppp}");
        assert!(c.outputs_hover.contains("is not loaded, so its outputs are silent."), "{}", c.outputs_hover);
        gone.open_list();
        assert!(!gone.open(), "a plug-in that is not loaded does not open at {ppp}");
    }
}

/// With 31 outputs the list shows 12 rows, opens at its top (output 2 first) and scrolls to the last.
#[test]
fn a_long_list_shows_twelve_rows_from_its_top_and_scrolls() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 31);
        r.open_list();
        let list = rect(r.card().outputs_list);
        assert_eq!(r.card().outputs_rows_shown, 12, "at {ppp}");
        let shown = |r: &Rig| (2..=32).filter(|n| list.contains_rect(r.row(*n).shrink(0.5))).collect::<Vec<u32>>();
        assert_eq!(shown(&r), (2..=13).collect::<Vec<u32>>(), "output 2 first at {ppp}");
        r.focus_button();
        for _ in 0..31 {
            r.key(Key::ArrowDown);
        }
        assert_eq!(r.card().outputs_key_row, Some(32), "the keyboard reached the last row at {ppp}");
        assert!(shown(&r).contains(&32), "scrolled to the last at {ppp}: {:?}", shown(&r));
    }
}

/// The list opens upward and stays inside the window: 9, 31 and 63 outputs, in a 1366 × 768 window
/// at 100 percent and a 1280 × 720 point window at 150 percent (1920 × 1080 pixels), and at 2.0.
#[test]
fn the_list_opens_upward_inside_the_window() {
    for (ppp, window) in [(1.0, WINDOW_1X), (1.5, WINDOW_150), (2.0, WINDOW_150)] {
        for n in [9, 31, 63] {
            let mut r = Rig::sized(ppp, n, window);
            r.open_list();
            let card = r.card();
            let (b, list) = (rect(card.outputs_button), rect(card.outputs_list));
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(window[0], window[1]));
            let px = 0.5 / ppp;
            assert!(card.outputs_list_above, "{n} at {ppp}: upward");
            assert!(gap_ok(b.min.y - list.max.y, ppp), "{n} at {ppp}: {list:?} its bottom 4 above {b:?}");
            assert!((list.min.x - b.min.x).abs() <= px, "{n} at {ppp}: left edges aligned");
            assert!(screen.contains_rect(list), "{n} at {ppp}: {list:?} inside {screen:?}");
            assert!(list.min.y >= 4.0, "{n} at {ppp}: the margin at the window's top");
            assert_eq!(card.outputs_rows_shown, (n as usize).min(12), "{n} at {ppp}");
        }
    }
}

/// A window short enough that fewer than 12 rows fit above: fewer rows, still above, inside the
/// window, at every height the app lays out (the card's top stays at 81 below a window of about
/// 200 points, so its button's top never comes above 127, where three rows still fit: the flip
/// below is the model's case, `a_short_room_above_shows_fewer_rows_and_flips_below_under_three`).
#[test]
fn a_short_window_shows_fewer_rows_and_stays_above() {
    for ppp in SCALES {
        let mut fewer = Vec::new();
        for h in (160..=520).rev().step_by(8) {
            let mut r = Rig::sized(ppp, 31, [1366.0, h as f32]);
            r.open_list();
            let card = r.card();
            let (b, list) = (rect(card.outputs_button), rect(card.outputs_list));
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(1366.0, h as f32));
            assert!(card.outputs_list_above, "h {h} at {ppp}: above");
            assert!(screen.contains_rect(list) && list.min.y >= 4.0, "h {h} at {ppp}: {list:?} inside {screen:?}");
            assert!(gap_ok(b.min.y - list.max.y, ppp), "h {h} at {ppp}");
            assert!(card.outputs_rows_shown >= 3, "h {h} at {ppp}");
            fewer.push(card.outputs_rows_shown);
        }
        assert!(fewer.contains(&12) && fewer.contains(&3), "from twelve rows down to three at {ppp}: {fewer:?}");
    }
}

#[test]
fn the_replace_instrument_dropdown_is_only_instruments() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 9);
        let pick = r.card().pick_button;
        click(&mut r.app, mid(pick));
        r.frames(6);
        let menu = r.app.mixer.devices.menu.clone();
        assert!(menu.iter().any(|m| m.value == "sampler"), "the dropdown opened and lists instruments at {ppp}: {menu:?}");
        assert!(menu.iter().all(|m| !m.value.starts_with("output:")), "no output rows at {ppp}: {menu:?}");
        assert!(menu.iter().all(|m| !m.label.contains("New Track from Output")), "no submenu at {ppp}: {menu:?}");
    }
}

/// Holding Enter or Space is one press: the OS key repeat opens nothing, picks nothing and reopens
/// nothing. A hold on the closed button opens the list once and leaves it open on its first free
/// row; a hold in the open list picks once and leaves it closed.
#[test]
fn a_held_key_acts_once() {
    for ppp in SCALES {
        for key in [Key::Enter, Key::Space] {
            let mut r = Rig::new(ppp, 9);
            let start = r.tracks();
            r.focus_button();
            r.held(key, 8);
            assert!(r.open(), "{key:?} held on the closed button opens the list, once, at {ppp}");
            assert_eq!(r.card().outputs_key_row, Some(2), "on the first free row at {ppp}");
            assert_eq!(r.tracks(), start, "a hold makes no track by itself at {ppp}");
            r.held(Key::Enter, 8);
            assert!(!r.open(), "Enter held in the open list picks once and closes at {ppp}");
            assert!(r.tracks() <= start + 1, "at most one track from one hold at {ppp}: {} from {start}", r.tracks());
            assert_eq!(r.tracks(), start + 1, "the pick made its track at {ppp}");
            assert!(r.focused(), "the focus stays on the button at {ppp}");
        }
    }
}

/// The keyboard's marked row is on screen whenever the mark is set or moves: 63 outputs with the
/// first 20 taken, so the first free row (output 22) lies below the twelve rows the list shows.
#[test]
fn the_marked_row_is_visible_when_it_is_set_and_when_it_moves() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 63);
        for n in 2..=21 {
            r.app.new_track_from_output(r.t, n).unwrap();
        }
        r.frames(3);
        r.focus_button();
        let visible = |r: &Rig, what: &str| {
            let marked = r.card().outputs_key_row.unwrap_or_else(|| panic!("a marked row {what} at {ppp}"));
            let (row, list) = (r.row(marked), rect(r.card().outputs_list));
            let top = r.texts(NOTE)[0].0.max.y;
            assert!(
                row.min.y >= top - 0.5 && row.max.y <= list.max.y + 0.5,
                "output {marked} {what} at {ppp}: row {row:?} must sit under the note (bottom {top}) and inside the list {list:?}"
            );
        };
        r.key(Key::Enter);
        assert!(r.open(), "at {ppp}");
        assert_eq!(r.card().outputs_key_row, Some(22), "the first free row at {ppp}");
        visible(&r, "after the keyboard open");
        for step in 1..=14 {
            r.key(Key::ArrowDown);
            visible(&r, &format!("after Down {step}"));
        }
        for step in 1..=16 {
            r.key(Key::ArrowUp);
            visible(&r, &format!("after Up {step}"));
        }
    }
}

/// A long output label and a long taker name never overlap: the taker's name ends in an ellipsis in
/// the room left after the label and a 6 point gap; the hover still gives the whole name.
#[test]
fn a_long_taker_name_is_elided_clear_of_the_label() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 3);
        let outs: Vec<OutputDesc> =
            (1..=3).map(|index| OutputDesc { index, id: Some(index + 1), name: format!("Overhead microphone pair {index}"), channels: 2 }).collect();
        r.app.engine.set_plugin_outputs(r.t, PLUGIN, "Multi Out", outs);
        r.frames(3);
        r.app.new_track_from_output(r.t, 2).unwrap();
        let taker = r.app.engine.session().tracks.last().unwrap().id;
        let long = "Overhead microphone pair left room ambience (close, compressed)";
        r.app.run("track.rename", json!({"track": taker.0, "name": long})).unwrap();
        r.frames(3);
        r.open_list();
        let list = rect(r.card().outputs_list);
        // The list's own texts (the track's header also draws its name).
        let in_list = |v: Vec<(Rect, bool)>| v.into_iter().filter(|(at, _)| list.contains(at.center())).collect::<Vec<_>>();
        let label = in_list(r.texts("2 · Overhead microphone pair 1 (stereo)"));
        let name = in_list(r.texts(long));
        assert_eq!((label.len(), name.len()), (1, 1), "both texts drawn once at {ppp}: {label:?} {name:?}");
        assert!(!label[0].1, "the output label is whole at {ppp}");
        assert!(name[0].1, "the taker's name is elided at {ppp}");
        assert!(!label[0].0.intersects(name[0].0), "the label {:?} and the name {:?} do not overlap at {ppp}", label[0].0, name[0].0);
        assert!(name[0].0.min.x - label[0].0.max.x >= 5.5, "6 clear between them at {ppp}: {:?} {:?}", label[0].0, name[0].0);
        assert!(name[0].0.max.x <= list.max.x - 12.0 + 0.5, "inside the list's right edge at {ppp}");
    }
}

/// A dialog over an open list holds every key: the arrows do not move the mark and Enter picks
/// nothing (#770: the list reads keys only while no modal is up). The list itself stays as it was,
/// and the dialog's own Enter does not reach the list either.
#[test]
fn a_dialog_over_the_open_list_ignores_the_keys() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 9);
        r.focus_button();
        r.key(Key::Enter);
        assert!(r.open(), "at {ppp}");
        assert_eq!(r.card().outputs_key_row, Some(2), "at {ppp}");
        let before = outcome(&mut r.app);
        r.app.dialog = Some(crate::Dialog::DeleteTake { track: r.t, take: 1 });
        r.frames(3);
        assert!(r.app.dialog.is_some(), "the dialog is open at {ppp}");
        r.key(Key::ArrowDown);
        r.key(Key::ArrowDown);
        assert_eq!(r.card().outputs_key_row, Some(2), "the arrows did not move the mark at {ppp}");
        r.key(Key::Enter);
        assert_eq!(outcome(&mut r.app), before, "no pick under a dialog at {ppp}");
        assert_eq!(r.card().outputs_key_row, Some(2), "the mark stayed at {ppp}");
        assert!(r.open(), "the list stays open under the dialog at {ppp}");
    }
}

/// The widest count face, "Feeds 12 tracks" (a plug-in that is not loaded while twelve tracks wait
/// for its outputs), is drawn whole in one line inside the button's text room.
#[test]
fn feeds_twelve_tracks_is_not_elided() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 13);
        for n in 2..=13 {
            r.app.new_track_from_output(r.t, n).unwrap();
        }
        r.app.engine.set_plugin_outputs(r.t, PLUGIN, "", Vec::new());
        r.frames(3);
        let card = r.card();
        assert_eq!((card.outputs_text.as_str(), card.outputs_available), ("Feeds 12 tracks", false), "at {ppp}");
        let b = rect(card.outputs_button);
        let drawn = r.texts("Feeds 12 tracks");
        assert_eq!(drawn.len(), 1, "drawn once at {ppp}");
        let (at, elided) = drawn[0];
        assert!(!elided, "not elided at {ppp}");
        assert!(at.min.x >= b.min.x + 8.0 - 0.5 && at.max.x <= b.max.x - 23.0 + 0.5, "{at:?} in its room of {b:?} at {ppp}");
    }
}
