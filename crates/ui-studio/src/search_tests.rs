//! The search box (#972), driven like a user: keys, typing and clicks through the synthetic input
//! queue. Assertions read what was drawn (`app.search.layout`) and what the app did.

use crate::search::commands::COMMANDS;
use crate::{Dialog, Services, StudioApp};
use egui::{Event, Key, Modifiers, vec2};
use serde_json::{Value, json};
use transit_model::{ClipId, TrackId};

struct T {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    size: egui::Vec2,
    held: Modifiers,
}

impl T {
    fn new() -> T {
        Self::sized(vec2(1600.0, 900.0))
    }

    fn sized(size: egui::Vec2) -> T {
        let app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
        let mut t = T { app, ctx: egui::Context::default(), time: 0.0, size, held: Modifiers::NONE };
        t.frames(3);
        t
    }

    fn frame(&mut self, mut events: Vec<Event>, modifiers: Modifiers) {
        // Only a change: the synthetic input (`ui.click`) sends its own.
        if modifiers != self.held {
            events.insert(0, Event::ModifiersChanged(modifiers));
            self.held = modifiers;
        }
        self.time += 1.0 / 60.0;
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)),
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
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame(Vec::new(), Modifiers::NONE);
        }
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        for pressed in [true, false] {
            self.frame(vec![Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }], modifiers);
        }
        self.frames(3);
    }

    fn type_text(&mut self, text: &str) {
        self.frame(vec![Event::Text(text.into())], Modifiers::NONE);
        self.frames(3);
    }

    /// Ctrl+F, then `text`.
    fn search(&mut self, text: &str) {
        self.key(Key::F, Modifiers::COMMAND);
        self.type_text(text);
    }

    fn click(&mut self, r: [f32; 4]) {
        let (req, _rx) = crate::ControlRequest::new("ui.click", json!({"x": (r[0] + r[2]) / 2.0, "y": (r[1] + r[3]) / 2.0}));
        crate::control::handle_for_test(&mut self.app, &self.ctx, &req).expect("ui.click replies");
        self.frames(8);
    }

    fn rows(&self) -> Vec<(&'static str, String)> {
        self.app.search.layout.rows.iter().map(|r| (r.group, r.name.clone())).collect()
    }

    fn chosen(&self) -> Option<String> {
        self.app.search.layout.rows.iter().find(|r| r.chosen).map(|r| r.name.clone())
    }

    fn track(&mut self, name: &str) -> TrackId {
        self.run("track.new", json!({"kind": "midi", "name": name}));
        self.app.engine.session().tracks.iter().find(|t| t.name == name).expect("the track is there").id
    }

    /// A MIDI clip on `track` named `name`, `len` samples from `start`.
    fn clip(&mut self, track: TrackId, name: &str, start: i64, len: i64) -> ClipId {
        self.run("midi.new_clip", json!({"tracks": [track.0], "start": start, "end": start + len}));
        let id = self.app.engine.session().track(track).and_then(|t| t.clips().iter().find(|c| c.start == start)).expect("the clip is there").id;
        self.run("clip.rename", json!({"clip": id.0, "name": name}));
        id
    }

    fn run(&mut self, id: &str, p: Value) {
        self.app.engine.execute(id, &p).unwrap_or_else(|e| panic!("{id}: {e}"));
        self.frames(1);
    }
}

#[test]
fn the_box_sits_right_of_the_load_readout_and_stays_with_the_full_mixer() {
    let mut t = T::new();
    let l = t.app.search.layout.clone();
    assert!(!l.compact, "{l:?}");
    assert!(l.rect[2] - l.rect[0] >= crate::search::FIELD_MIN, "{l:?}");
    let last = t.app.arrange.layout.transport.values().map(|r| r[2]).fold(0.0, f32::max);
    assert!(l.rect[0] > last && l.rect[2] <= 1600.0, "{l:?} after {last}");
    t.app.ui.mixer_full = true;
    t.frames(3);
    assert_eq!(t.app.search.layout.rect, l.rect);
    t.search("tempo");
    assert!(t.app.search.layout.open);
}

#[test]
fn ctrl_f_and_ctrl_k_open_it_and_escape_closes_it_without_deselecting() {
    let mut t = T::new();
    let track = t.track("Vox");
    t.app.focus_header(track, false);
    for key in [Key::F, Key::K] {
        t.key(key, Modifiers::COMMAND);
        assert!(t.app.search.layout.open, "{key:?}");
        t.type_text("vox");
        assert_eq!(t.rows(), [("Tracks", "Vox".to_string())]);
        t.key(Key::Escape, Modifiers::NONE);
        assert!(!t.app.search.layout.open, "{key:?}");
        assert_eq!(t.app.search.layout.query, "");
        assert!(!t.ctx.egui_wants_keyboard_input(), "the keyboard is given back");
        assert_eq!(t.app.engine.session().edit.selected_tracks, [track], "Escape in the box is not Select None");
    }
    // Escape with nothing typed closes the box only, too.
    t.key(Key::F, Modifiers::COMMAND);
    t.key(Key::Escape, Modifiers::NONE);
    assert_eq!(t.app.engine.session().edit.selected_tracks, [track]);
}

#[test]
fn typing_in_the_box_runs_no_shortcut_and_changes_no_document() {
    let mut t = T::new();
    t.track("Vox");
    let steps = t.app.engine.undo_history().len();
    let cycle = t.app.engine.session().edit.loop_playback;
    t.key(Key::F, Modifiers::COMMAND);
    for (key, text) in [(Key::C, "c"), (Key::R, "r"), (Key::Space, " "), (Key::Backspace, ""), (Key::Delete, "")] {
        let mut events = vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }];
        if !text.is_empty() {
            events.push(Event::Text(text.into()));
        }
        t.frame(events, Modifiers::NONE);
        t.frames(2);
    }
    assert_eq!(t.app.search.layout.query, "cr");
    assert_eq!(t.app.engine.session().edit.loop_playback, cycle);
    assert!(!t.app.is_playing());
    assert_eq!(t.app.engine.undo_history().len(), steps);
}

#[test]
fn a_clip_is_found_by_name_and_enter_selects_it_and_scrolls_to_it() {
    let mut t = T::new();
    let mut last = TrackId(0);
    for i in 0..40 {
        last = t.track(&format!("Part {i}"));
    }
    t.clip(last, "Chorus take 1", 0, 48_000);
    let far = t.clip(last, "Chorus take 2", 480_000_000, 48_000);
    t.frames(3);
    let cursor = t.app.cursor();
    t.search("chorus take 2");
    let row = &t.app.search.layout.rows[0];
    assert_eq!((row.group, row.name.as_str(), row.chosen), ("Clips", "Chorus take 2", true));
    assert!(row.detail.starts_with("Part 39 · bar "), "{}", row.detail);
    t.key(Key::Enter, Modifiers::NONE);
    assert!(!t.app.search.layout.open);
    assert_eq!(t.app.engine.session().edit.selected_clips, [far]);
    assert_eq!(t.app.cursor(), cursor, "the edit cursor stays");
    let l = &t.app.arrange.layout;
    let width = (f64::from(l.timeline[2] - l.timeline[0]) * l.samples_per_px) as i64;
    assert!((l.scroll..l.scroll + width).contains(&480_000_000), "scroll {} width {width}", l.scroll);
    let row = l.tracks.iter().find(|r| r.id == last.0).expect("the row is laid out");
    assert!(row.lane[1] >= l.timeline[1] - 0.5 && row.lane[3] <= l.timeline[3] + 0.5, "{:?} in {:?}", row.lane, l.timeline);
}

#[test]
fn a_track_in_a_collapsed_group_is_shown_and_a_hidden_one_opens_the_hidden_tracks_window() {
    let mut t = T::new();
    let (inside, hidden) = (t.track("Snare"), t.track("Old guide"));
    let group = t.app.group_tracks(&[inside]).expect("the group is made");
    t.app.toggle_group(group);
    t.run("track.hide", json!({"tracks": [hidden.0], "hidden": true}));
    assert!(t.app.collapsed(group));
    t.search("snare");
    assert!(t.app.search.layout.rows[0].detail.contains(" · in "), "{:?}", t.app.search.layout.rows[0]);
    t.key(Key::Enter, Modifiers::NONE);
    assert!(!t.app.collapsed(group));
    assert_eq!(t.app.engine.session().edit.selected_tracks, [inside]);
    t.search("old guide");
    assert!(t.app.search.layout.rows[0].detail.ends_with("hidden"));
    t.key(Key::Enter, Modifiers::NONE);
    assert!(matches!(t.app.dialog, Some(Dialog::HiddenTracks)));
    assert_eq!(t.app.engine.session().edit.selected_tracks, [inside], "nothing out of sight is selected");
}

#[test]
fn a_command_runs_by_click_and_shows_its_menu_and_key() {
    let mut t = T::new();
    let shown = t.app.ui.show_mixer;
    t.search("mixer");
    let row = t.app.search.layout.rows.iter().find(|r| r.name == "Mixer").expect("View > Mixer is listed").clone();
    assert_eq!(row.group, "Commands");
    assert!(row.detail.starts_with("View · "), "{}", row.detail);
    assert_eq!(row.keys, crate::shortcuts::label(crate::shortcuts::Action::ToggleMixer));
    t.click(row.rect);
    assert_eq!(t.app.ui.show_mixer, !shown);
    assert!(!t.app.search.layout.open);
}

#[test]
fn a_command_that_cannot_run_is_listed_passed_over_and_never_taken() {
    let mut t = T::new();
    t.search("clear loop");
    let row = t.app.search.layout.rows[0].clone();
    assert_eq!((row.name.as_str(), row.enabled, row.chosen), ("Clear Loop", false, false));
    t.key(Key::Enter, Modifiers::NONE);
    assert!(t.app.search.layout.open, "Enter with nothing to take keeps the list");
    t.click(row.rect);
    assert!(t.app.search.layout.open, "a click on it keeps the list");
    t.key(Key::Escape, Modifiers::NONE);
    // "loop" finds Cycle and Set Cycle to Selection around the disabled Clear Loop.
    t.search("loop");
    let rows = &t.app.search.layout.rows;
    assert_eq!(rows.last().map(|r| (r.name.as_str(), r.enabled)), Some(("Clear Loop", false)), "it comes after those that can run");
    let mut seen = vec![t.chosen().expect("a row is chosen")];
    for _ in 0..4 {
        t.key(Key::ArrowDown, Modifiers::NONE);
        seen.push(t.chosen().expect("a row is chosen"));
    }
    assert!(!seen.contains(&"Clear Loop".to_string()), "{seen:?}");
    assert!(seen.contains(&"Set Cycle to Selection".to_string()), "{seen:?}");
}

#[test]
fn the_list_is_as_tall_as_its_rows_when_there_is_room() {
    let mut t = T::new();
    for i in 0..6 {
        t.track(&format!("Mix {i}"));
    }
    t.search("mi");
    let l = &t.app.search.layout;
    let popup = l.popup.expect("the popup is drawn");
    assert!(l.rows.len() > 8, "{:?}", l.rows);
    for r in &l.rows {
        assert!(r.rect[1] >= popup[1] && r.rect[3] <= popup[3], "{} at {:?} is outside {popup:?}", r.name, r.rect);
    }
}

#[test]
fn the_box_holds_still_while_the_load_figure_changes_width() {
    use crate::search::held_left;
    let mut left = held_left(0.0, 1095.0);
    for free in [1088.0, 1095.0, 1081.0] {
        left = held_left(left, free);
        assert_eq!(left, 1095.0, "content ending at {free}");
    }
    assert_eq!(held_left(left, 1102.0), 1102.0, "never over the readout");
    assert_eq!(held_left(left, 700.0), 700.0, "a readout or hint that went leaves its room");
}

fn press(key: Key) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }
}

#[test]
fn keys_in_the_frame_that_opens_the_box_are_the_boxs() {
    let mut t = T::new();
    let track = t.track("Vox");
    let clip = t.clip(track, "Take", 0, 48_000);
    t.app.click_clip(clip, false);
    let open = Event::Key { key: Key::F, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND };
    t.frame(vec![open, Event::Cut, press(Key::Delete), Event::Text("vo".into())], Modifiers::COMMAND);
    t.frames(3);
    assert!(t.app.engine.session().find_clip(clip).is_some(), "neither Cut nor Delete reached the arrangement");
    assert_eq!(t.app.search.layout.query, "vo");
    t.type_text("x");
    assert_eq!(t.rows(), [("Tracks", "Vox".to_string()), ("Clips", "Take".to_string())]);
}

#[test]
fn paste_and_enter_in_the_frame_that_opens_the_box_work_there() {
    let mut t = T::new();
    let (_, b) = (t.track("Vox"), t.track("Drum"));
    let open = Event::Key { key: Key::F, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND };
    t.frame(vec![open, Event::Paste("drum".into()), press(Key::Enter)], Modifiers::COMMAND);
    t.frames(4);
    assert_eq!(t.app.engine.session().edit.selected_tracks, [b]);
    assert!(!t.app.search.layout.open);
}

#[test]
fn keys_in_the_frame_of_the_click_on_the_box_are_the_boxs() {
    for width in [1600.0, 900.0] {
        let mut t = T::sized(vec2(width, 800.0));
        let track = t.track("Vox");
        let clip = t.clip(track, "Take", 0, 48_000);
        t.app.click_clip(clip, false);
        let r = t.app.search.layout.rect;
        let pos = egui::pos2((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
        let button = |pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        t.frame(vec![Event::PointerMoved(pos)], Modifiers::NONE);
        t.frame(vec![button(true), button(false), press(Key::Backspace), Event::Text("vo".into())], Modifiers::NONE);
        t.frames(4);
        assert!(t.app.engine.session().find_clip(clip).is_some(), "Backspace did not delete the clip, at {width}");
        assert_eq!(t.app.search.layout.query, "vo", "at {width}");
    }
}

#[test]
fn keys_in_the_frame_that_closes_the_box_are_the_boxs() {
    let mut t = T::new();
    let track = t.track("Vox");
    let clip = t.clip(track, "Take", 0, 48_000);
    t.app.click_clip(clip, false);
    t.key(Key::F, Modifiers::COMMAND);
    t.frame(vec![press(Key::Backspace), press(Key::Space), press(Key::Escape)], Modifiers::NONE);
    t.frames(3);
    assert!(!t.app.search.layout.open);
    assert!(t.app.engine.session().find_clip(clip).is_some(), "Backspace did not delete the clip");
    assert!(!t.app.is_playing(), "Space did not start playback");
}

#[test]
fn a_shift_click_after_a_taken_track_ranges_from_it() {
    let mut t = T::new();
    let ids = ["Aa", "Bb", "Cc", "Dd"].map(|n| t.track(n));
    let name = |t: &T, id: TrackId| t.app.arrange.layout.tracks.iter().find(|r| r.id == id.0).expect("a row").name_rect;
    let at = name(&t, ids[0]);
    t.click(at);
    t.search("cc");
    t.key(Key::Enter, Modifiers::NONE);
    let r = name(&t, ids[3]);
    let p = json!({"x": (r[0] + r[2]) / 2.0, "y": (r[1] + r[3]) / 2.0, "shift": true});
    let (req, _rx) = crate::ControlRequest::new("ui.click", p);
    crate::control::handle_for_test(&mut t.app, &t.ctx, &req).expect("ui.click replies");
    t.frames(8);
    assert_eq!(t.app.engine.session().edit.selected_tracks, [ids[2], ids[3]]);
}

#[test]
fn enter_takes_from_what_was_typed_in_the_same_frame() {
    for width in [1600.0, 900.0] {
        let mut t = T::sized(vec2(width, 800.0));
        let (a, b) = (t.track("Vox"), t.track("Voxs double"));
        t.search("vox");
        assert_eq!(t.chosen().as_deref(), Some("Vox"));
        t.frame(vec![Event::Text("s".into()), press(Key::Enter)], Modifiers::NONE);
        t.frames(3);
        assert_eq!(t.app.engine.session().edit.selected_tracks, [b], "not {a:?}, at {width}");
    }
}

#[test]
fn enter_takes_nothing_when_the_chosen_result_has_gone() {
    let mut t = T::new();
    let track = t.track("Rec");
    t.search("rec");
    assert_eq!(t.chosen().as_deref(), Some("Rec"));
    let shown = t.app.ui.clone();
    t.app.engine.execute("track.delete", &json!({"tracks": [track.0]})).expect("the track is deleted");
    t.frame(vec![press(Key::Enter)], Modifiers::NONE);
    assert!(t.app.search.layout.open, "the list stays, with another choice");
    assert!(t.chosen().is_some_and(|c| c != "Rec"));
    assert!(!t.app.engine.transport.recording && !t.app.is_playing());
    assert_eq!(json!(t.app.ui), json!(shown));
}

#[test]
fn a_click_takes_nothing_when_another_result_replaced_the_pressed_row() {
    for replaced in [false, true] {
        let mut t = T::new();
        let a = t.track("Vox");
        t.track("Vox");
        t.search("vox");
        let r = t.app.search.layout.rows[0].rect;
        let pos = egui::pos2((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
        let button = |pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        t.frame(vec![Event::PointerMoved(pos)], Modifiers::NONE);
        t.frame(vec![button(true)], Modifiers::NONE);
        if replaced {
            t.run("track.delete", json!({"tracks": [a.0]}));
            assert_eq!(t.app.search.layout.rows[0].rect, r, "the second is in its place");
        }
        let selected = |t: &T| t.app.engine.session().edit.selected_tracks.clone();
        let before = selected(&t);
        t.frame(vec![button(false)], Modifiers::NONE);
        t.frames(3);
        assert_eq!(t.app.search.layout.open, replaced, "a plain click takes the row and closes the list");
        assert_eq!(selected(&t), if replaced { before } else { vec![a] });
    }
}

#[test]
fn a_click_on_a_command_that_cannot_run_keeps_the_typing() {
    let mut t = T::new();
    t.search("clear loop");
    let row = t.app.search.layout.rows[0].clone();
    assert!(!row.enabled && row.name == "Clear Loop", "{row:?}");
    t.click(row.rect);
    assert!(t.app.search.layout.open);
    t.type_text("x");
    assert_eq!(t.app.search.layout.query, "clear loopx");
}

/// A press and a release at `pos` in one frame, with `more` after them.
fn fast_click(t: &mut T, pos: egui::Pos2, more: Vec<Event>) {
    let button = |pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    t.frame(vec![Event::PointerMoved(pos)], Modifiers::NONE);
    let mut events = vec![button(true), button(false)];
    events.extend(more);
    t.frame(events, Modifiers::NONE);
    t.frames(3);
}

#[test]
fn a_fast_click_elsewhere_closes_the_list_and_gives_the_keyboard_back() {
    let mut t = T::new();
    t.search("mixer");
    let popup = t.app.search.layout.popup.expect("the list");
    fast_click(&mut t, egui::pos2(popup[2] + 60.0, popup[1] + 200.0), Vec::new());
    assert!(!t.app.search.layout.open);
    assert_eq!(t.ctx.memory(|m| m.focused()), None);
}

#[test]
fn a_press_where_the_icon_has_no_room_leaves_the_keys_alone() {
    // Some width leaves a gap that is too narrow for the icon, but not empty.
    let (mut t, r) = (400..900)
        .step_by(10)
        .map(|w| T::sized(vec2(w as f32, 600.0)))
        .find_map(|t| {
            let r = t.app.search.layout.rect;
            (4.0..28.0).contains(&(r[2] - r[0])).then_some((t, r))
        })
        .expect("a bar with a narrow gap");
    let track = t.track("Vox");
    let clip = t.clip(track, "Take", 0, 48_000);
    t.app.click_clip(clip, false);
    let pos = egui::pos2((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
    fast_click(&mut t, pos, vec![press(Key::Delete)]);
    assert!(t.app.engine.session().find_clip(clip).is_none(), "Delete reached the arrangement");
    // With the list open it is a press elsewhere.
    t.search("mixer");
    assert!(t.app.search.layout.open);
    fast_click(&mut t, pos, Vec::new());
    assert!(!t.app.search.layout.open);
    assert_eq!(t.ctx.memory(|m| m.focused()), None);
}

#[test]
fn enter_that_confirms_composed_text_takes_nothing() {
    let mut t = T::new();
    t.track("Vox");
    t.key(Key::F, Modifiers::COMMAND);
    t.frame(vec![Event::Ime(egui::ImeEvent::Preedit { text: "vo".into(), active_range_chars: None })], Modifiers::NONE);
    t.frame(vec![press(Key::Enter), Event::Ime(egui::ImeEvent::Commit("vox".into()))], Modifiers::NONE);
    t.frames(3);
    assert!(t.app.search.layout.open);
    assert_eq!(t.app.search.layout.query, "vox");
    t.key(Key::Enter, Modifiers::NONE);
    assert!(!t.app.search.layout.open, "the next Enter takes the result");
}

/// On Wayland an empty preedit comes with nearly every key while a field has the keyboard.
#[test]
fn enter_runs_the_command_when_an_empty_preedit_comes_with_it() {
    let empty = || Event::Ime(egui::ImeEvent::Preedit { text: String::new(), active_range_chars: None });
    let mut t = T::new();
    let shown = t.app.ui.show_mixer;
    t.search("mixer");
    assert_eq!(t.chosen().as_deref(), Some("Mixer"));
    t.frame(vec![empty(), press(Key::Enter), empty()], Modifiers::NONE);
    t.frames(3);
    assert!(!t.app.search.layout.open);
    assert_eq!(t.app.ui.show_mixer, !shown);
}

#[test]
fn enter_while_text_is_composed_takes_nothing_until_it_is_confirmed() {
    let mut t = T::new();
    t.search("mixer");
    t.frame(vec![Event::Ime(egui::ImeEvent::Preedit { text: "x".into(), active_range_chars: None })], Modifiers::NONE);
    t.key(Key::Enter, Modifiers::NONE);
    assert!(t.app.search.layout.open, "the text is still composed, with the Enter in a frame of its own");
    t.frame(vec![Event::Ime(egui::ImeEvent::Preedit { text: String::new(), active_range_chars: None })], Modifiers::NONE);
    t.key(Key::Enter, Modifiers::NONE);
    assert!(!t.app.search.layout.open);
}

#[test]
fn the_empty_box_lists_the_commands_last_run_from_it() {
    for width in [1600.0, 900.0] {
        let mut t = T::sized(vec2(width, 800.0));
        t.track("Mixer bus");
        t.key(Key::F, Modifiers::COMMAND);
        assert!(t.rows().is_empty(), "nothing was run yet, at {width}");
        t.key(Key::Escape, Modifiers::NONE);
        for name in ["Cycle", "Devices", "Cycle"] {
            t.search(name);
            assert_eq!(t.chosen().as_deref(), Some(name));
            t.key(Key::Enter, Modifiers::NONE);
        }
        // A track is not a command: taking one leaves the list as it is.
        t.search("mixer bus");
        t.key(Key::Enter, Modifiers::NONE);
        let recent = [("Recent", "Cycle".to_string()), ("Recent", "Devices".to_string())];
        let rect = t.app.search.layout.rect;
        t.click(rect);
        assert_eq!(t.rows(), recent, "a click on the box, at {width}");
        t.key(Key::Escape, Modifiers::NONE);
        let shown = t.app.ui.show_devices;
        t.key(Key::F, Modifiers::COMMAND);
        assert_eq!(t.rows(), recent, "the key, at {width}");
        t.key(Key::ArrowDown, Modifiers::NONE);
        t.key(Key::Enter, Modifiers::NONE);
        assert_eq!(t.app.ui.show_devices, !shown, "Enter runs the chosen one");
        t.key(Key::F, Modifiers::COMMAND);
        assert_eq!(t.chosen().as_deref(), Some("Devices"), "and it is the most recent now");
        t.type_text("mixer bus");
        assert!(t.rows().iter().all(|(group, _)| *group != "Recent"), "typing replaces the list");
    }
}

#[test]
fn recent_commands_are_bounded_and_an_unknown_one_is_kept_and_not_shown() {
    let mut t = T::new();
    t.app.ui.recent_commands = vec!["View/Of a later version".into(), "Transport/Clear Loop".into()];
    t.key(Key::F, Modifiers::COMMAND);
    let rows: Vec<_> = t.app.search.layout.rows.iter().map(|r| (r.name.as_str(), r.enabled)).collect();
    assert_eq!(rows, [("Clear Loop", false)], "one that cannot run now is listed, in gray");
    t.key(Key::Enter, Modifiers::NONE);
    assert!(t.app.search.layout.open, "and not taken");
    t.key(Key::Escape, Modifiers::NONE);
    t.search("devices");
    t.key(Key::Enter, Modifiers::NONE);
    assert_eq!(t.app.ui.recent_commands, ["View/Devices", "View/Of a later version", "Transport/Clear Loop"]);
    for c in COMMANDS.iter().filter(|c| c.label.starts_with("Interface Zoom") || c.label.starts_with("Middle C")) {
        t.search(c.label);
        t.key(Key::Enter, Modifiers::NONE);
    }
    t.search("count-in");
    t.key(Key::Enter, Modifiers::NONE);
    assert_eq!(t.app.ui.recent_commands.len(), crate::search::RECENT_MAX);
    assert_eq!(t.app.ui.recent_commands[0], "Transport/Count-in");
}

#[test]
fn every_command_has_a_saved_name_of_its_own() {
    let names: std::collections::BTreeSet<String> = COMMANDS.iter().map(|c| c.saved_name()).collect();
    assert_eq!(names.len(), COMMANDS.len());
}

#[test]
fn a_pane_that_was_not_shown_does_not_scroll_to_an_old_result() {
    let mut t = T::new();
    for i in 0..40 {
        t.track(&format!("Part {i}"));
    }
    t.app.ui.show_mixer = false;
    t.search("part 39");
    t.key(Key::Enter, Modifiers::NONE);
    t.app.ui.show_mixer = true;
    t.frames(3);
    assert_eq!(t.app.mixer.hscroll, 0.0);
    t.search("part 39");
    t.key(Key::Enter, Modifiers::NONE);
    assert!(t.app.mixer.hscroll > 0.0, "a pane that is shown does");
}

#[test]
fn without_room_for_the_icon_the_keys_still_open_it() {
    let mut t = T::sized(vec2(560.0, 600.0));
    t.track("Vox");
    let l = t.app.search.layout.clone();
    assert!(l.rect[2] - l.rect[0] < 28.0, "{l:?}");
    t.search("vox");
    assert_eq!(t.rows(), [("Tracks", "Vox".to_string())]);
    let p = t.app.search.layout.popup.expect("the popup is drawn");
    assert!(p[0] >= 0.0 && p[2] <= 560.0, "{p:?}");
}

#[test]
fn a_press_elsewhere_closes_the_list() {
    let mut t = T::new();
    t.search("mixer");
    assert!(t.app.search.layout.popup.is_some());
    t.click([20.0, 500.0, 22.0, 502.0]);
    assert!(!t.app.search.layout.open);
    assert!(!t.ctx.egui_wants_keyboard_input());
}

#[test]
fn long_results_are_cut_and_counted_and_the_best_match_leads() {
    let mut t = T::new();
    for i in 0..12 {
        t.track(&format!("Low guitar {i}"));
    }
    t.track("Guitar");
    t.search("guitar");
    let rows = t.rows();
    assert_eq!(rows.len(), crate::search::results::GROUP_MAX);
    assert_eq!(rows[0], ("Tracks", "Guitar".to_string()));
    let groups = crate::search::results::find(&t.app, "guitar");
    assert_eq!(groups[0].more, 13 - crate::search::results::GROUP_MAX);
    assert!(crate::search::results::find(&t.app, "  ").is_empty());
    assert!(crate::search::results::find(&t.app, "zzqx").is_empty());
}

#[test]
fn a_narrow_bar_shows_an_icon_and_the_field_opens_in_the_popup() {
    let mut t = T::sized(vec2(900.0, 700.0));
    let l = t.app.search.layout.clone();
    assert!(l.compact && l.rect[2] - l.rect[0] < crate::search::FIELD_MIN, "{l:?}");
    t.track("Vox");
    t.search("vox");
    assert_eq!(t.rows(), [("Tracks", "Vox".to_string())]);
    let p = t.app.search.layout.popup.expect("the popup is drawn");
    assert!(p[0] >= 0.0 && p[2] <= 900.0, "{p:?}");
    t.key(Key::Escape, Modifiers::NONE);
    assert!(!t.app.search.layout.open);
    assert!(t.app.search.layout.popup.is_none());
}

#[test]
fn a_dialog_closes_the_list() {
    let mut t = T::new();
    t.search("export audio");
    assert_eq!(t.chosen().as_deref(), Some("Export Audio…"));
    t.key(Key::Enter, Modifiers::NONE);
    assert!(t.app.dialog.is_some());
    assert!(!t.app.search.layout.open);
    t.key(Key::F, Modifiers::COMMAND);
    assert!(!t.app.search.layout.open, "the dialog has the keyboard");
}

/// Every entry of the menu bar's menus is a command here: a new menu entry without one fails.
#[test]
fn every_menu_entry_is_a_command() {
    // Spelled apart in the list: a menu's own context is missing there, or the text changes.
    let renamed = [
        ("Increase All", "Increase All Track Heights"),
        ("Decrease All", "Decrease All Track Heights"),
        ("Clear Menu", "Clear Recent Files"),
        ("Cycle Off", "Cycle"),
        ("Cycle On", "Cycle"),
    ];
    let menus = include_str!("menus.rs");
    // Entries whose text is not written at the row: each is covered by the lists above and below, or
    // named here. A new one fails until it is dealt with.
    let computed = ["format!(\"Remove unused buses ({unused})\")", "a.label()", "&name", "&name", "text", "name", "label", "label", "text"];
    let from = menus.find("pub fn menu_bar").expect("the menu bar");
    let to = from + menus[from..].find("pub(crate) fn open_session_settings").expect("the code after it");
    let mut found: Vec<&str> = menus[from..to]
        .match_indices("MenuRow::new(")
        .filter_map(|(i, m)| menus[i + from + m.len()..].split(").").next())
        .map(|arg| arg.split_once("))").map_or(arg, |(a, _)| a).trim_end_matches(')'))
        .filter(|arg| !arg.starts_with('"'))
        .collect();
    let mut known: Vec<&str> = computed.iter().map(|arg| arg.trim_end_matches(')')).collect();
    found.sort_unstable();
    known.sort_unstable();
    assert_eq!(found, known, "a menu entry with a computed text");
    // The entries made in a loop, from what the menus loop over.
    let presets = menus[from..to].split("for percent in [").nth(1).and_then(|m| m.split(']').next()).expect("the zoom presets");
    let mut looped: Vec<String> = presets.split(',').map(|p| format!("Interface Zoom {}%", p.trim())).collect();
    looped.extend(transit_midi::MiddleC::ALL.map(|m| format!("Middle C as {}", m.label())));
    looped.push("Remove Unused Buses".into());
    assert_eq!(looped.len(), 8, "{looped:?}");
    // View > Appearance has no command while there is nothing to choose there (ADR 0045).
    assert_eq!(crate::theme::Appearance::ALL.iter().filter(|a| a.available()).count(), 1);
    let mut labels: Vec<&str> = menus[from..to].split("let label = \"").skip(1).filter_map(|rest| rest.split('"').next()).collect();
    let parts = [include_str!("groups.rs"), include_str!("arrange/track_height.rs"), include_str!("session_settings.rs"), include_str!("recent.rs")];
    for src in std::iter::once(&menus[from..to]).chain(parts) {
        for open in ["MenuRow::new(\"", "\n                        (\"", "\n                        (if cycle { \"", "\n            (\""] {
            labels.extend(src.match_indices(open).filter_map(|(i, _)| src[i + open.len()..].split('"').next()));
        }
    }
    let mut entries: std::collections::BTreeSet<String> = looped.into_iter().collect();
    entries.extend(labels.iter().map(|l| renamed.iter().find(|(m, _)| m == l).map_or(*l, |(_, n)| n).to_string()));
    entries.extend(crate::edit_tools::Tool::ALL.iter().map(|t| t.label().to_string()));
    // Entries that a function shared with other menus draws, with one of two texts.
    for (one, other) in [("Undo", "Redo"), ("Make Active", "Make Inactive")] {
        for text in [one, other] {
            assert!(menus.contains(&format!("(\"{text}\", ")), "{text}");
            entries.insert(text.into());
        }
    }
    // Edit > Bounce in Place is for clips; Track has an entry with the same text.
    assert!(include_str!("bounce_in_place.rs").contains("MenuRow::new(\"Bounce in Place\")"));
    entries.insert("Bounce Clips in Place".into());
    // Commands with keys, or a submenu, but no entry of their own in the menus.
    entries.extend(["Open Most Recent", "Zoom Interface In", "Zoom Interface Out", "Reset Interface Zoom"].map(String::from));
    // Both ways: a command this scan does not find in the menus is one whose loss it would not see.
    let commands: std::collections::BTreeSet<String> = COMMANDS.iter().map(|c| c.label.to_string()).collect();
    let missing: Vec<_> = entries.difference(&commands).collect();
    let unseen: Vec<_> = commands.difference(&entries).collect();
    assert!(missing.is_empty() && unseen.is_empty(), "not in search/commands.rs: {missing:?}; not found in the menus: {unseen:?}");
    for t in crate::edit_tools::Tool::ALL {
        assert!(COMMANDS.iter().any(|c| c.label == t.label() && c.action == t.action()), "{t:?}");
    }
}
