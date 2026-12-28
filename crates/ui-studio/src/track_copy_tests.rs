//! Duplicate Track from a header's menu, the Track menu and the keyboard, driven as a user drives
//! them: clicks and keys through the control channel's input queue, one frame at a time.

use crate::StudioApp;
use crate::tests::{app, click, click_with, frames, mid, right_click, send_control, undo_len};
use serde_json::{Value, json};
use transit_model::{TrackId, TrackKind};

struct T {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
}

impl T {
    /// Three instrument tracks "A", "B" and "C", each with a clip, nothing selected.
    fn new() -> T {
        let mut app = app();
        for name in ["A", "B", "C"] {
            let r = app.run("track.new", json!({"kind": "instrument", "name": name})).unwrap();
            app.run("midi.new_clip", json!({"tracks": r["tracks"], "start": 0, "end": 0})).unwrap();
        }
        app.run("edit.select_none", json!({})).unwrap();
        app.ui.show_mixer = false;
        let mut t = T { app, ctx: egui::Context::default(), time: 0.0 };
        t.frames(4);
        t
    }

    fn frames(&mut self, n: usize) {
        frames(&mut self.app, &self.ctx, n, &mut self.time);
    }

    fn id(&self, name: &str) -> TrackId {
        self.app.engine.session().track_by_name(name).unwrap_or_else(|| panic!("no track {name}")).id
    }

    fn header(&self, name: &str) -> (f32, f32) {
        let id = self.id(name).0;
        let h = self.app.arrange.layout.tracks.iter().find(|r| r.id == id).unwrap_or_else(|| panic!("no row {name}")).header;
        (h[0] + 60.0, (h[1] + h[3]) / 2.0)
    }

    /// Select these headers, the first with a click and the others with Ctrl.
    fn select(&mut self, names: &[&str]) {
        for (i, name) in names.iter().enumerate() {
            let at = self.header(name);
            click_with(&mut self.app, at, json!({"cmd": i > 0}));
            self.frames(30);
        }
    }

    /// Right-click the header of `name` and choose `label`.
    fn header_menu(&mut self, name: &str, label: &str) {
        let at = self.header(name);
        right_click(&mut self.app, at);
        self.frames(6);
        let rect = self.app.arrange.menu.iter().rfind(|m| m.label == label).unwrap_or_else(|| panic!("no {label} in the menu of {name}")).rect;
        click(&mut self.app, mid(rect));
        self.frames(6);
    }

    /// Open the Track menu and choose `label`.
    fn track_menu(&mut self, label: &str) {
        for label in ["Track", label] {
            let rect = self.app.arrange.bar_menu.iter().rfind(|m| m.label == label).unwrap_or_else(|| panic!("no {label}")).rect;
            click(&mut self.app, mid(rect));
            self.frames(6);
        }
    }

    fn key(&mut self, p: Value) {
        send_control(&mut self.app, "ui.key", p);
        self.frames(6);
    }

    fn names(&self) -> Vec<&str> {
        self.app.engine.session().tracks.iter().filter(|t| t.kind != TrackKind::Master).map(|t| t.name.as_str()).collect()
    }

    fn selected(&self) -> Vec<&str> {
        let s = self.app.engine.session();
        s.edit.selected_tracks.iter().map(|t| s.track(*t).unwrap().name.as_str()).collect()
    }
}

#[test]
fn a_headers_menu_duplicates_that_track_in_one_undo_step() {
    let mut t = T::new();
    let steps = undo_len(&mut t.app);
    t.header_menu("B", "Duplicate Track");
    assert_eq!(t.names(), ["A", "B", "B.dup", "C"]);
    assert_eq!(t.app.engine.session().track_by_name("B.dup").unwrap().clips().len(), 1, "with its clip");
    assert_eq!(undo_len(&mut t.app), steps + 1);
    assert_eq!(t.selected(), ["B.dup"], "the copy is selected");
    assert_eq!(t.app.focus_track(), Some(t.id("B.dup")));
    assert_eq!(t.app.status, "Duplicated as B.dup");
    t.app.run("edit.undo", json!({})).unwrap();
    assert_eq!(t.names(), ["A", "B", "C"]);
}

#[test]
fn a_selected_headers_menu_duplicates_the_whole_selection_and_another_headers_its_own_track() {
    let mut t = T::new();
    t.select(&["A", "C"]);
    let steps = undo_len(&mut t.app);
    t.header_menu("C", "Duplicate Track");
    assert_eq!(t.names(), ["A", "A.dup", "B", "C", "C.dup"]);
    assert_eq!(undo_len(&mut t.app), steps + 1, "one undo step for both");
    assert_eq!(t.app.status, "Duplicated 2 tracks");
    t.app.run("edit.undo", json!({})).unwrap();
    t.frames(4);
    t.select(&["A", "C"]);
    t.header_menu("B", "Duplicate Track");
    assert_eq!(t.names(), ["A", "B", "B.dup", "C"], "B is not selected: it alone");
}

#[test]
fn the_track_menu_and_its_shortcut_duplicate_the_selected_tracks() {
    let mut t = T::new();
    t.select(&["A", "B"]);
    t.track_menu("Duplicate Track");
    assert_eq!(t.names(), ["A", "A.dup", "B", "B.dup", "C"]);
    t.app.run("edit.undo", json!({})).unwrap();
    t.frames(4);
    t.select(&["C"]);
    // The shortcut the engine's catalog and the menu row show.
    let spec = transit_engine::command_specs().iter().find(|c| c.id == "track.duplicate").unwrap();
    assert_eq!(spec.shortcut, Some("Alt+Shift+D"));
    assert_eq!(crate::shortcuts::label(crate::shortcuts::Action::DuplicateTrack), "Alt+Shift+D");
    t.key(json!({"key": "D", "alt": true, "shift": true}));
    assert_eq!(t.names(), ["A", "B", "C", "C.dup"]);
}

#[test]
fn ctrl_d_still_duplicates_clips_not_tracks() {
    let mut t = T::new();
    let a = t.id("A");
    let clip = t.app.engine.session().track(a).unwrap().clips()[0].id;
    t.app.click_clip(clip, false);
    t.frames(2);
    t.key(json!({"key": "D", "cmd": true}));
    assert_eq!(t.names(), ["A", "B", "C"]);
    assert_eq!(t.app.engine.session().track(a).unwrap().clips().len(), 2);
}

#[test]
fn copy_track_and_paste_track_place_the_selection_below_the_clicked_header() {
    let mut t = T::new();
    t.select(&["A", "B"]);
    let steps = undo_len(&mut t.app);
    t.header_menu("A", "Copy Track");
    assert_eq!(t.app.status, "Copied 2 tracks");
    assert_eq!(undo_len(&mut t.app), steps, "a copy is not an undo step");
    t.header_menu("C", "Paste Track");
    assert_eq!(t.names(), ["A", "B", "C", "A 1", "B 1"]);
    assert_eq!(undo_len(&mut t.app), steps + 1, "one undo step for both");
    assert_eq!(t.app.engine.session().track_by_name("A 1").unwrap().clips().len(), 1, "with its clip");
    assert_eq!(t.selected(), ["A 1", "B 1"]);
    t.app.run("edit.undo", json!({})).unwrap();
    assert_eq!(t.names(), ["A", "B", "C"]);
}

#[test]
fn copy_track_on_an_unselected_header_takes_it_alone_and_paste_track_is_gray_before() {
    let mut t = T::new();
    t.select(&["A", "C"]);
    t.header_menu("B", "Paste Track");
    assert_eq!(t.names(), ["A", "B", "C"], "nothing to paste yet");
    let refusal = "no track has been copied";
    assert!(!t.app.status.last_text().contains(refusal), "the gray entry runs nothing, so no refusal is said");
    // Control: the command does say it.
    let b = t.id("B");
    t.app.paste_tracks(b).unwrap_err();
    assert!(t.app.status.last_text().contains(refusal), "{}", t.app.status);
    send_control(&mut t.app, "ui.key", json!({"key": "Escape"}));
    t.frames(6);
    t.select(&["A", "C"]);
    t.header_menu("B", "Copy Track");
    t.header_menu("A", "Paste Track");
    assert_eq!(t.names(), ["A", "B 1", "B", "C"]);
    assert_eq!(t.app.status, "Pasted as B 1");
}

#[test]
fn the_master_is_never_a_track_to_copy() {
    let mut t = T::new();
    let master = match t.app.engine.session().master() {
        Some(m) => m.id,
        None => t.app.engine.session_mut().add_track(TrackKind::Master, transit_model::ChannelFormat::Stereo, None),
    };
    assert!(t.app.tracks_to_copy(Some(master)).is_empty());
    let a = t.id("A");
    t.app.run("edit.select", json!({"tracks": [master, a]})).unwrap();
    assert_eq!(t.app.tracks_to_copy(None), [a]);
}
