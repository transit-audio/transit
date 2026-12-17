//! Browser (slice 4) tests. Every gesture is driven the way a user drives it: synthetic clicks,
//! drags, wheel, keys and text through the control channel's input queue, one frame at a time.
//! Files live in a temp folder each test makes; no player, no plug-ins, no scan.

#[cfg(test)]
#[path = "browser/header_tests.rs"]
mod header_tests;
#[cfg(test)]
#[path = "browser/plugins_tests.rs"]
mod plugins_tests;
#[cfg(test)]
#[path = "browser/preview_tests.rs"]
mod preview_tests;

use crate::browser::{Kind, Tab, parse_header};
use crate::{Services, StudioApp};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use transit_model::{ClipContent, TrackId, TrackKind};
use transit_rt::testing::stall;
use transit_time::{BarBeat, Samples};

/// A 16-bit PCM WAV.
fn wav(channels: u16, rate: u32, frames: u32) -> Vec<u8> {
    let data = frames * u32::from(channels) * 2;
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&channels.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
    b.extend_from_slice(&(channels * 2).to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for i in 0..frames * u32::from(channels) {
        let v = ((i % 64) as i16 - 32) * 300;
        b.extend_from_slice(&v.to_le_bytes());
    }
    b
}

/// A folder of its own under the temp dir, removed when dropped.
struct Dir(transit_test_support::TestDir);

impl Dir {
    fn new(tag: &str) -> Dir {
        let p = transit_test_support::TestDir::new(&format!("browser-{tag}"));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Dir(p)
    }
    fn file(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, bytes).unwrap();
        p
    }
    fn s(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

struct T {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    rate: u32,
    dir: Dir,
}

impl T {
    /// An audio track and an instrument track, the browser shown, a sample folder with
    /// `Kicks/` (two WAVs), `Snares/` (one), a stereo loop, a Kontakt file and a text file.
    fn new() -> T {
        let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"kind": "audio", "format": "stereo"})).unwrap();
        app.run("track.new", json!({"kind": "instrument"})).unwrap();
        app.ui.show_mixer = false;
        app.ui.show_devices = false;
        app.ui.browser.show = true;
        let rate = app.engine.session().sample_rate.hz();
        let dir = Dir::new("t");
        dir.file("Kicks/Kick 01.wav", &wav(1, rate, rate / 2));
        dir.file("Kicks/Kick 02.wav", &wav(1, rate, rate / 4));
        dir.file("Snares/Snare 01.wav", &wav(1, rate, rate / 4));
        dir.file("loop 90.wav", &wav(2, rate, rate * 2));
        dir.file("Kit.nki", b"not a wav");
        dir.file("readme.txt", b"hello");
        let mut t = T { app, ctx: egui::Context::default(), time: 0.0, rate, dir };
        t.frames(3);
        t
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.time += 1.0 / 60.0;
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 800.0))),
                time: Some(self.time),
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
    }

    /// Frames until the background threads have answered: every pending listing is in and every
    /// audio row on screen shows its header. Only their answers end the wait; the shared stall
    /// bound (`transit_rt::testing::stall`, minutes) is a deadlock guard, never a deadline a slow
    /// disk or a starved reader can run out.
    fn settle(&mut self) {
        stall::until("the browser's listing and header readers answer", || {
            self.frames(2);
            let b = &self.app.browser.layout;
            b.pending == 0 && !b.rows.iter().any(|r| r.kind == Some(Kind::Audio) && r.rect.is_some() && r.info.is_none())
        });
        self.frames(2);
    }

    /// Frames until every import has been committed or dropped: the engine's import workers finish
    /// and the queue places or drops each file. Bounded only by the shared stall bound, as
    /// [`T::settle`].
    fn settle_imports(&mut self) {
        stall::until("the import workers finish and every queued import is placed or dropped", || {
            if !self.app.imports.active() {
                return true;
            }
            self.frames(6);
            false
        });
        self.frames(2);
    }

    fn input(&mut self, method: &str, p: Value) {
        let (req, _rx) = crate::ControlRequest::new(method, p);
        let ctx = egui::Context::default();
        let _ = crate::control::handle_for_test(&mut self.app, &ctx, &req);
        self.frames(30);
    }

    /// A double-click after a pause (egui counts a third click within 0.6 s as a triple click).
    fn double_click(&mut self, at: (f32, f32)) {
        self.frames(40);
        self.click_n(at, 2, json!({}));
    }

    fn click_n(&mut self, at: (f32, f32), count: u64, mods: Value) {
        self.input("ui.click", merged(json!({"x": at.0, "y": at.1, "count": count}), mods));
    }

    fn click(&mut self, at: (f32, f32)) {
        self.click_n(at, 1, json!({}));
    }

    fn drag(&mut self, from: (f32, f32), to: (f32, f32), mods: Value) {
        self.input("ui.drag", merged(json!({"x": from.0, "y": from.1, "to_x": to.0, "to_y": to.1}), mods));
    }

    fn key(&mut self, key: &str, mods: Value) {
        self.input("ui.key", merged(json!({"key": key}), mods));
    }

    fn text(&mut self, s: &str) {
        self.input("ui.text", json!({"text": s}));
    }

    /// Add the sample folder through "+", the path field and Enter, then expand it.
    fn add_and_expand(&mut self) {
        let plus = self.app.browser.layout.add_folder;
        self.click(mid(plus));
        let field = self.app.browser.layout.add_field;
        self.click(mid(field));
        let s = self.dir.s();
        self.text(&s);
        self.key("enter", json!({}));
        assert_eq!(self.app.ui.browser.locations, vec![s.clone()], "{}", self.app.status);
        self.click(mid(self.row(&s).rect.unwrap()));
        self.settle();
    }

    fn row(&self, path: &str) -> crate::browser::RowLayout {
        self.app.browser.layout.rows.iter().find(|r| r.path == path).cloned().unwrap_or_else(|| panic!("no row {path}: {:?}", self.names()))
    }

    fn row_named(&self, name: &str) -> crate::browser::RowLayout {
        self.app.browser.layout.rows.iter().find(|r| r.name == name).cloned().unwrap_or_else(|| panic!("no row {name}: {:?}", self.names()))
    }

    fn names(&self) -> Vec<String> {
        self.app.browser.layout.rows.iter().map(|r| r.name.clone()).collect()
    }

    fn path(&self, rel: &str) -> String {
        self.dir.0.join(rel).to_string_lossy().into_owned()
    }

    fn undo_len(&self) -> usize {
        self.app.engine.undo_history().len()
    }

    fn track(&self, kind: TrackKind) -> TrackId {
        self.app.engine.session().tracks.iter().find(|t| t.kind == kind).unwrap().id
    }

    fn lane(&self, t: TrackId) -> [f32; 4] {
        self.app.arrange.layout.tracks.iter().find(|r| r.id == t.0).unwrap().lane
    }

    /// The x of `at` on the timeline.
    fn x_of(&self, at: Samples) -> f32 {
        let l = &self.app.arrange.layout;
        l.timeline[0] + ((at - l.scroll) as f64 / l.samples_per_px) as f32
    }

    fn bar(&self, bar: i64) -> Samples {
        let s = self.app.engine.session();
        s.tempo.samples_at_bar_beat(BarBeat { bar, beat: 1, tick: 0 }, s.sample_rate)
    }

    /// (start, length, name) of the audio clips on `t`.
    fn clips(&self, t: TrackId) -> Vec<(Samples, Samples, String)> {
        let s = self.app.engine.session();
        s.track(t)
            .unwrap()
            .clips()
            .iter()
            .filter(|c| matches!(c.content, ClipContent::Audio { .. }))
            .map(|c| (c.start, c.end() - c.start, c.name.clone()))
            .collect()
    }

    fn plugin(&self, name: &str) -> crate::browser::PluginRowLayout {
        self.app.browser.layout.plugins.iter().find(|p| p.row == "plugin" && p.name == name).cloned().unwrap_or_else(|| panic!("no plug-in {name}"))
    }
}

fn merged(mut a: Value, b: Value) -> Value {
    if let (Some(o), Some(m)) = (a.as_object_mut(), b.as_object()) {
        o.extend(m.clone());
    }
    a
}

fn mid(r: [f32; 4]) -> (f32, f32) {
    ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0)
}

#[test]
fn ctrl_alt_b_and_the_view_menu_show_and_hide_the_browser_and_never_dirty_the_document() {
    let mut t = T::new();
    let u0 = t.undo_len();
    let dirty = t.app.engine.is_dirty();
    assert!(t.app.browser.layout.visible);
    let list_x = t.app.arrange.layout.track_list[0];
    assert!(list_x >= t.app.browser.layout.panel[2] - 1.0, "the arrangement sits right of the browser");
    t.key("B", json!({"cmd": true, "alt": true}));
    assert!(!t.app.ui.browser.show && !t.app.browser.layout.visible);
    assert!(t.app.arrange.layout.track_list[0] < 1.0, "the arrangement takes the room back");
    // View › Browser.
    let view = t.app.arrange.bar_menu.iter().find(|m| m.label == "View").cloned().expect("the View menu");
    t.click(mid(view.rect));
    let item = t.app.arrange.bar_menu.iter().find(|m| m.label == "Browser").cloned().expect("Browser in the View menu");
    t.click(mid(item.rect));
    assert!(t.app.ui.browser.show && t.app.browser.layout.visible);
    assert_eq!((t.undo_len(), t.app.engine.is_dirty()), (u0, dirty));
}

#[test]
fn tabs_switch_between_files_and_plugins() {
    let mut t = T::new();
    assert_eq!(t.app.ui.browser.tab, Tab::Files);
    t.click(mid(t.app.browser.layout.tab_plugins));
    assert_eq!(t.app.ui.browser.tab, Tab::Plugins);
    assert!(t.app.browser.layout.plugins.iter().any(|p| p.row == "heading" && p.name == "Instruments"));
    assert!(t.app.browser.layout.scan.contains("not scanned"), "the scan state shows: {}", t.app.browser.layout.scan);
    t.click(mid(t.app.browser.layout.tab_files));
    assert_eq!(t.app.ui.browser.tab, Tab::Files);
}

#[test]
fn the_right_edge_drags_the_width_kept_in_ui_state_and_clamped() {
    let mut t = T::new();
    let u0 = t.undo_len();
    let at = mid(t.app.browser.layout.handle);
    t.drag(at, (at.0 + 60.0, at.1), json!({}));
    assert!((t.app.ui.browser.width - 340.0).abs() < 8.0, "{}", t.app.ui.browser.width);
    assert!((t.app.browser.layout.panel[2] - t.app.ui.browser.width).abs() < 2.0);
    let at = mid(t.app.browser.layout.handle);
    t.drag(at, (at.0 - 400.0, at.1), json!({}));
    assert_eq!(t.app.ui.browser.width, 200.0, "never narrower than 200");
    assert_eq!(t.undo_len(), u0);
    let saved = serde_json::to_value(&t.app.ui).unwrap();
    assert_eq!(saved["browser"]["width"], json!(200.0), "kept with the preferences");
}

#[test]
fn add_folder_by_typing_a_path_then_x_removes_the_location() {
    let mut t = T::new();
    let u0 = t.undo_len();
    let dirty = t.app.engine.is_dirty();
    t.add_and_expand();
    assert!(t.app.status.contains("Added"), "{}", t.app.status);
    // The same folder again is refused.
    t.click(mid(t.app.browser.layout.add_folder));
    t.click(mid(t.app.browser.layout.add_field));
    let s = t.dir.s();
    t.text(&s);
    t.click(mid(t.app.browser.layout.add_ok));
    assert!(t.app.status.contains("already"), "{}", t.app.status);
    assert_eq!(t.app.ui.browser.locations.len(), 1);
    // Escape closes the field.
    t.click(mid(t.app.browser.layout.add_field));
    t.key("escape", json!({}));
    assert!(t.app.browser.adding.is_none());
    // Hover the location, then its ×.
    let root = t.row(&s);
    let c = mid(root.rect.unwrap());
    t.input("ui.move", json!({"x": c.0, "y": c.1}));
    t.click(mid(root.remove.unwrap()));
    assert!(t.app.ui.browser.locations.is_empty());
    assert!(t.app.browser.layout.rows.is_empty());
    assert_eq!((t.undo_len(), t.app.engine.is_dirty()), (u0, dirty));
}

#[test]
fn browse_adds_the_folder_the_dialog_picks() {
    let mut t = T::new();
    let picked = t.dir.s();
    t.app.services.pick_open = Some(Box::new(move |purpose: &str, _: Option<&std::path::Path>| (purpose == "folder").then(|| picked.clone())));
    t.click(mid(t.app.browser.layout.add_folder));
    let browse = t.app.browser.layout.add_browse;
    assert!(browse[2] > browse[0], "Browse… shows when the app has a dialog");
    t.click(mid(browse));
    assert_eq!(t.app.ui.browser.locations, vec![t.dir.s()]);
    assert!(t.app.browser.adding.is_none(), "the field closes");
}

#[test]
fn expanding_lists_folders_first_in_the_background_and_reads_no_subfolder() {
    let mut t = T::new();
    let u0 = t.undo_len();
    let dirty = t.app.engine.is_dirty();
    t.add_and_expand();
    let root = t.dir.s();
    let names: Vec<String> = t.app.browser.layout.rows.iter().filter(|r| r.depth == 1).map(|r| r.name.clone()).collect();
    assert_eq!(names, vec!["Kicks", "Snares", "Kit.nki", "loop 90.wav"], "folders first, then by name; the text file is left out");
    let l = &t.app.browser.layout.listings[&root];
    assert_eq!((l.state, l.entries, l.raw, l.folders, l.other), ("ready", 4, 5, 2, 1));
    assert_eq!(t.app.browser.layout.dirs_read, 1, "Kicks and Snares were not read");
    assert!(!t.app.browser.layout.listings.contains_key(&t.path("Kicks")));
    let nki = t.row_named("Kit.nki");
    assert_eq!(nki.kind, Some(Kind::Closed), "Kontakt files are listed greyed");
    // Expand Kicks: one more directory read; collapse it again.
    t.click(mid(t.row(&t.path("Kicks")).rect.unwrap()));
    t.settle();
    assert_eq!(t.app.browser.layout.dirs_read, 2);
    assert!(t.row(&t.path("Kicks")).expanded);
    assert!(t.names().contains(&"Kick 02.wav".to_string()));
    t.click(mid(t.row(&t.path("Kicks")).rect.unwrap()));
    assert!(!t.names().contains(&"Kick 02.wav".to_string()), "collapsed");
    assert!(!t.app.browser.layout.listings.contains_key(&t.path("Kicks")), "forgotten, so the next expand reads it fresh");
    // Collapse the location itself.
    t.click(mid(t.row(&root).rect.unwrap()));
    assert_eq!(t.app.browser.layout.rows.len(), 1);
    assert_eq!((t.undo_len(), t.app.engine.is_dirty()), (u0, dirty), "expanding and collapsing are view state");
}

#[test]
fn the_filter_shows_matches_and_the_folders_that_hold_them() {
    let mut t = T::new();
    t.add_and_expand();
    t.click(mid(t.row(&t.path("Kicks")).rect.unwrap()));
    t.settle();
    let u0 = t.undo_len();
    t.click(mid(t.app.browser.layout.filter));
    t.text("02");
    let names = t.names();
    assert!(names.contains(&"Kick 02.wav".to_string()) && names.contains(&"Kicks".to_string()), "{names:?}");
    assert!(!names.contains(&"Kick 01.wav".to_string()) && !names.contains(&"Snares".to_string()), "{names:?}");
    // A folder that matches shows what is expanded under it.
    t.app.browser.filter.clear();
    t.click(mid(t.app.browser.layout.filter));
    t.text("kicks");
    let names = t.names();
    assert!(names.contains(&"Kick 01.wav".to_string()) && !names.contains(&"loop 90.wav".to_string()), "{names:?}");
    assert_eq!(t.undo_len(), u0);
}

#[test]
fn click_selects_ctrl_click_adds_and_shift_click_ranges() {
    let mut t = T::new();
    t.add_and_expand();
    t.click(mid(t.row(&t.path("Kicks")).rect.unwrap()));
    t.settle();
    let k1 = t.row_named("Kick 01.wav").rect.unwrap();
    let k2 = t.row_named("Kick 02.wav").rect.unwrap();
    let lp = t.row_named("loop 90.wav").rect.unwrap();
    t.click(mid(k1));
    assert_eq!(t.app.browser.selected, vec![PathBuf::from(t.path("Kicks/Kick 01.wav"))]);
    t.click_n(mid(lp), 1, json!({"ctrl": true}));
    assert_eq!(t.app.browser.selected.len(), 2);
    t.click_n(mid(lp), 1, json!({"ctrl": true}));
    assert_eq!(t.app.browser.selected.len(), 1, "Ctrl-click again takes it out");
    t.click(mid(k1));
    t.click_n(mid(lp), 1, json!({"shift": true}));
    let sel: Vec<String> = t.app.browser.selected.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(sel, vec!["Kick 01.wav", "Kick 02.wav", "Kit.nki", "loop 90.wav"], "the files between, in display order");
    t.click(mid(k2));
    assert!(t.row_named("Kick 02.wav").selected && !t.row_named("Kick 01.wav").selected);
}

#[test]
fn dragging_a_wav_onto_an_audio_lane_at_bar_2_imports_it_there_in_one_undo_step() {
    let mut t = T::new();
    t.add_and_expand();
    let audio = t.track(TrackKind::Audio);
    let u0 = t.undo_len();
    let from = mid(t.row_named("loop 90.wav").rect.unwrap());
    let lane = t.lane(audio);
    // A little after bar 2: snapped to the beat.
    let to = (t.x_of(t.bar(2)) + 2.0, (lane[1] + lane[3]) / 2.0);
    t.drag(from, to, json!({}));
    t.settle_imports();
    let clips = t.clips(audio);
    assert_eq!(clips, vec![(t.bar(2), Samples::from(t.rate * 2), "loop 90".to_string())], "{}", t.app.status);
    assert_eq!(t.undo_len(), u0 + 1, "one undo step");
    assert!(t.app.status.contains("Imported loop 90.wav to") && t.app.status.ends_with("at 2.1.1"), "{}", t.app.status);
    assert!(t.app.browser.drag.is_none());
    t.app.run("edit.undo", json!({})).unwrap();
    assert!(t.clips(audio).is_empty(), "undo takes the whole drop back");
}

#[test]
fn shift_turns_the_beat_snap_off() {
    let mut t = T::new();
    t.add_and_expand();
    let audio = t.track(TrackKind::Audio);
    let from = mid(t.row_named("loop 90.wav").rect.unwrap());
    let lane = t.lane(audio);
    let to = (t.x_of(t.bar(2)) + 9.0, (lane[1] + lane[3]) / 2.0);
    t.drag(from, to, json!({"shift": true}));
    t.settle_imports();
    let start = t.clips(audio)[0].0;
    assert!(start > t.bar(2), "unsnapped: {start}");
}

#[test]
fn dragging_below_the_tracks_makes_a_new_audio_track() {
    let mut t = T::new();
    t.add_and_expand();
    let n = t.app.engine.session().tracks.len();
    let u0 = t.undo_len();
    let from = mid(t.row_named("loop 90.wav").rect.unwrap());
    let last = t.app.arrange.layout.tracks.last().unwrap().lane;
    t.drag(from, (t.x_of(t.bar(3)), last[3] + 30.0), json!({}));
    t.settle_imports();
    let s = t.app.engine.session();
    assert_eq!(s.tracks.len(), n + 1, "{}", t.app.status);
    let new = s.tracks.iter().find(|tr| tr.name.starts_with("loop 90")).expect("the new track");
    assert_eq!(new.kind, TrackKind::Audio);
    assert_eq!(new.clips()[0].start, t.bar(3));
    assert_eq!(t.undo_len(), u0 + 1);
}

#[test]
fn three_selected_files_go_one_after_another_on_one_track_one_undo_step_each() {
    let mut t = T::new();
    t.add_and_expand();
    t.click(mid(t.row(&t.path("Kicks")).rect.unwrap()));
    t.settle();
    t.click(mid(t.row(&t.path("Snares")).rect.unwrap()));
    t.settle();
    let k1 = t.row_named("Kick 01.wav").rect.unwrap();
    let k2 = t.row_named("Kick 02.wav").rect.unwrap();
    let s1 = t.row_named("Snare 01.wav").rect.unwrap();
    t.click(mid(k1));
    t.click_n(mid(k2), 1, json!({"ctrl": true}));
    t.click_n(mid(s1), 1, json!({"ctrl": true}));
    let audio = t.track(TrackKind::Audio);
    let u0 = t.undo_len();
    let lane = t.lane(audio);
    t.drag(mid(k2), (t.x_of(t.bar(1)) + 1.0, (lane[1] + lane[3]) / 2.0), json!({}));
    t.settle_imports();
    let half = Samples::from(t.rate / 2);
    let q = Samples::from(t.rate / 4);
    let clips = t.clips(audio);
    assert_eq!(
        clips,
        vec![(0, half, "Kick 01".to_string()), (half, q, "Kick 02".to_string()), (half + q, q, "Snare 01".to_string())],
        "{}",
        t.app.status
    );
    assert_eq!(t.undo_len(), u0 + 3, "one undo step per file");
    assert!(t.app.status.starts_with("Imported 3 files"), "{}", t.app.status);
}

#[test]
fn a_double_click_imports_at_the_cursor_on_the_selected_track() {
    let mut t = T::new();
    t.add_and_expand();
    let audio = t.track(TrackKind::Audio);
    // Click the audio lane at bar 3: the cursor and the selected track.
    let lane = t.lane(audio);
    t.click((t.x_of(t.bar(3)), (lane[1] + lane[3]) / 2.0));
    let cursor = t.app.cursor();
    let u0 = t.undo_len();
    t.double_click(mid(t.row_named("loop 90.wav").rect.unwrap()));
    t.settle_imports();
    assert_eq!(t.clips(audio), vec![(cursor, Samples::from(t.rate * 2), "loop 90".to_string())], "{}", t.app.status);
    assert_eq!(t.undo_len(), u0 + 1);
}

#[test]
fn a_kontakt_file_is_refused_with_a_status_and_no_change() {
    let mut t = T::new();
    t.add_and_expand();
    let audio = t.track(TrackKind::Audio);
    let u0 = t.undo_len();
    let lane = t.lane(audio);
    t.drag(mid(t.row_named("Kit.nki").rect.unwrap()), (t.x_of(t.bar(2)), (lane[1] + lane[3]) / 2.0), json!({}));
    assert!(t.app.status.contains("not supported"), "{}", t.app.status);
    assert_eq!(t.undo_len(), u0);
    assert!(t.clips(audio).is_empty());
}

#[test]
fn audio_dropped_on_an_instrument_track_is_refused() {
    let mut t = T::new();
    t.add_and_expand();
    let inst = t.track(TrackKind::Instrument);
    let u0 = t.undo_len();
    let lane = t.lane(inst);
    t.drag(mid(t.row_named("loop 90.wav").rect.unwrap()), (t.x_of(t.bar(2)), (lane[1] + lane[3]) / 2.0), json!({}));
    assert!(t.app.status.contains("not an audio track"), "{}", t.app.status);
    assert_eq!(t.undo_len(), u0);
}

#[test]
fn a_drag_released_over_the_browser_does_nothing() {
    let mut t = T::new();
    t.add_and_expand();
    let u0 = t.undo_len();
    let from = mid(t.row_named("loop 90.wav").rect.unwrap());
    t.drag(from, (from.0, from.1 + 60.0), json!({}));
    assert_eq!(t.undo_len(), u0);
    assert!(t.app.browser.drag.is_none());
}

#[test]
fn the_wheel_scrolls_the_tree() {
    let mut t = T::new();
    for i in 0..60 {
        t.dir.file(&format!("many/s{i:02}.wav"), &wav(1, t.rate, 10));
    }
    t.add_and_expand();
    t.click(mid(t.row(&t.path("many")).rect.unwrap()));
    t.settle();
    let first = t.row_named("s00.wav").rect.unwrap()[1];
    let list = t.app.browser.layout.list;
    t.input("ui.scroll", json!({"x": (list[0] + list[2]) / 2.0, "y": (list[1] + list[3]) / 2.0, "dy": -200.0}));
    let after = t.row_named("s00.wav").rect.map_or(f32::NEG_INFINITY, |r| r[1]);
    assert!(after < first - 100.0, "{first} -> {after}");
}

#[test]
fn the_session_audio_files_folder_is_a_location_once_saved() {
    let mut t = T::new();
    assert!(!t.names().iter().any(|n| n.starts_with("Audio Files")));
    let path = t.dir.0.join("Song.transit");
    t.app.run("session.save_as", json!({"path": path.to_string_lossy(), "replace": true})).unwrap();
    t.frames(3);
    let row = t.row_named("Audio Files (this session)");
    assert!(row.root && row.remove.is_none(), "not removable");
    assert_eq!(Path::new(&row.path), t.dir.0.join("Audio Files"));
}

#[test]
fn a_pending_listing_dies_with_its_location_and_never_spins_the_frame_loop() {
    let mut t = T::new();
    t.add_and_expand();
    let root = t.dir.s();
    // A listing that never answers (a dead network share).
    let dead = t.dir.0.join("Dead");
    t.app.browser.listings.insert(dead.clone(), crate::browser::Listing::Pending { since: std::time::Instant::now() });
    t.app.browser.expanded.insert(dead);
    t.frames(3);
    let l = &t.app.browser.layout;
    assert_eq!(l.pending, 1);
    assert!(!l.per_frame_repaint, "polls, does not repaint every frame");
    assert_eq!(l.repaint_after_ms, Some(100));
    // Hide the panel: still no per-frame repaint.
    t.app.ui.browser.show = false;
    t.frames(3);
    assert!(!t.app.browser.layout.per_frame_repaint);
    t.app.ui.browser.show = true;
    t.frames(3);
    let c = mid(t.row(&root).rect.unwrap());
    t.input("ui.move", json!({"x": c.0, "y": c.1}));
    t.click(mid(t.row(&root).remove.unwrap()));
    assert_eq!(t.app.browser.layout.pending, 0);
    assert_eq!(t.app.browser.layout.repaint_after_ms, None);
    assert!(t.app.browser.listings.is_empty() && t.app.browser.expanded.is_empty());
}

#[test]
fn collapse_and_remove_forget_the_subtree_so_nothing_stale_shows_again() {
    let mut t = T::new();
    t.add_and_expand();
    let root = t.dir.s();
    t.click(mid(t.row(&t.path("Kicks")).rect.unwrap()));
    t.settle();
    assert!(t.names().contains(&"Kick 02.wav".to_string()));
    // Collapse the location: the nested Kicks listing and expansion go with it.
    t.click(mid(t.row(&root).rect.unwrap()));
    assert!(t.app.browser.listings.is_empty(), "{:?}", t.app.browser.listings.keys());
    assert!(t.app.browser.expanded.is_empty());
    // A file added meanwhile shows on the next expand (no stale listing).
    t.dir.file("Kicks/Kick 03.wav", &wav(1, t.rate, 100));
    t.click(mid(t.row(&root).rect.unwrap()));
    t.settle();
    t.click(mid(t.row(&t.path("Kicks")).rect.unwrap()));
    t.settle();
    assert!(t.names().contains(&"Kick 03.wav".to_string()), "{:?}", t.names());
    // Remove the location and add it back: a fresh read, not the old listing.
    let c = mid(t.row(&root).rect.unwrap());
    t.input("ui.move", json!({"x": c.0, "y": c.1}));
    t.click(mid(t.row(&root).remove.unwrap()));
    assert!(t.app.browser.listings.is_empty() && t.app.browser.expanded.is_empty());
    assert!(t.app.add_location(&root));
    t.frames(3);
    assert_eq!(t.app.browser.layout.rows.len(), 1, "collapsed, with nothing cached");
}

#[test]
fn a_drop_on_no_target_says_where_drops_go_and_escape_cancels_a_drag() {
    let mut t = T::new();
    t.add_and_expand();
    let u0 = t.undo_len();
    let from = mid(t.row_named("loop 90.wav").rect.unwrap());
    // Released over the transport: no target.
    t.drag(from, (700.0, 8.0), json!({}));
    assert_eq!(t.app.status, crate::browser::HINT_AUDIO);
    assert_eq!(crate::browser::HINT_AUDIO, "Drop onto a track lane, header, strip, the device chain or a Sampler pad");
    assert_eq!(t.undo_len(), u0);
    // Escape mid-drag: no action, no message.
    t.app.status.clear();
    let l = t.lane(t.track(TrackKind::Audio));
    let over = mid(l);
    let mut ev = |e| t.app.synthetic.push(e);
    ev(egui::Event::PointerMoved(egui::pos2(from.0, from.1)));
    ev(egui::Event::PointerButton {
        pos: egui::pos2(from.0, from.1),
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Default::default(),
    });
    for k in 1..=10 {
        let f = k as f32 / 10.0;
        ev(egui::Event::PointerMoved(egui::pos2(from.0 + (over.0 - from.0) * f, from.1 + (over.1 - from.1) * f)));
    }
    t.frames(5);
    assert!(t.app.browser.drag.is_some() && t.app.browser.layout.drop.is_some());
    t.key("escape", json!({}));
    assert!(t.app.browser.drag.is_none());
    let up = egui::pos2(over.0, over.1);
    t.app.synthetic.push(egui::Event::PointerButton { pos: up, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    t.frames(5);
    assert_eq!(t.undo_len(), u0, "nothing imported");
    assert!(t.app.status.is_empty(), "{}", t.app.status);
}

#[test]
fn a_long_name_is_elided_with_the_extension_kept() {
    let mut t = T::new();
    t.dir.file("Kick Automation Take Seven Final Mix.wav", &wav(1, t.rate, 100));
    t.add_and_expand();
    let long = t.row_named("Kick Automation Take Seven Final Mix.wav");
    assert!(long.shown.contains('…') && long.shown.ends_with(".wav") && long.shown.len() < long.name.len(), "{}", long.shown);
    assert!(long.shown.starts_with("Kick"), "{}", long.shown);
    let short = t.row_named("loop 90.wav");
    assert_eq!(short.shown, "loop 90.wav");
}

#[test]
fn importing_announces_itself_and_returns_before_the_file_is_placed() {
    let mut t = T::new();
    t.add_and_expand();
    let track = t.track(TrackKind::Audio);
    t.app.import_files(&[t.dir.0.join("loop 90.wav")], Some(track), 0).unwrap();
    assert_eq!(t.app.browser.import_notice, "Importing loop 90.wav…");
    assert!(t.clips(track).is_empty(), "the call only queues the file");
    t.settle_imports();
    assert!(t.app.status.starts_with("Imported loop 90.wav"), "{}", t.app.status);
    assert_eq!(t.clips(track).len(), 1);
}

#[test]
fn rows_show_their_type_icons_and_a_click_on_the_chevron_row_expands() {
    let mut t = T::new();
    t.add_and_expand();
    let kicks = t.row(&t.path("Kicks"));
    assert_eq!(kicks.icon, "folder");
    t.click(mid(kicks.rect.unwrap()));
    t.settle();
    assert_eq!(t.row(&t.path("Kicks")).icon, "folder-open", "an expanded folder shows the open folder");
    assert_eq!(t.row_named("Kick 01.wav").icon, "file-audio");
    assert_eq!(t.row_named("Kit.nki").icon, "file");
    // The name starts after the icon, still elided to fit.
    assert_eq!(t.row_named("loop 90.wav").shown, "loop 90.wav");
}

// ---- Asynchronous import (L30). `imports.pace` is the fake prepare: progress over N frames. ----

/// Drag `name` onto `track`'s lane a little after bar 2 (snapped to bar 2).
fn drop_on_lane(t: &mut T, name: &str, track: TrackId) {
    let from = mid(t.row_named(name).rect.unwrap());
    let lane = t.lane(track);
    let to = (t.x_of(t.bar(2)) + 2.0, (lane[1] + lane[3]) / 2.0);
    t.drag(from, to, json!({}));
}

#[test]
fn a_drop_shows_an_outline_and_progress_then_commits_at_the_drop_in_one_undo_step() {
    let mut t = T::new();
    t.add_and_expand();
    t.app.imports.pace = Some(120);
    let audio = t.track(TrackKind::Audio);
    let u0 = t.undo_len();
    drop_on_lane(&mut t, "loop 90.wav", audio);
    assert!(t.app.imports.active(), "{}", t.app.status);
    assert!(t.clips(audio).is_empty(), "nothing placed while preparing");
    assert_eq!(t.undo_len(), u0);
    let pct = t.app.status.strip_prefix("Importing loop 90.wav… ").and_then(|r| r.strip_suffix('%')).and_then(|n| n.parse::<u32>().ok());
    assert!(pct.is_some_and(|p| (1..100).contains(&p)), "{}", t.app.status);
    let item = t.app.imports.layout.items[0].clone();
    let (r, lane) = (item.rect.expect("an outline on screen"), t.lane(audio));
    assert_eq!(item.at, t.bar(2));
    assert!((r[0] - t.x_of(t.bar(2))).abs() < 1.5 && r[1] >= lane[1] && r[3] <= lane[3], "{r:?} on lane {lane:?}");
    assert!((r[2] - t.x_of(t.bar(2) + Samples::from(t.rate * 2))).abs() < 1.5, "as long as the header says: {r:?}");
    assert!(item.cancel.is_some());
    // The UI keeps running while the file is prepared.
    t.frames(12);
    assert!(t.app.imports.layout.max_step_ms < 40.0, "{}", t.app.imports.layout.max_step_ms);
    t.settle_imports();
    assert_eq!(t.clips(audio), vec![(t.bar(2), Samples::from(t.rate * 2), "loop 90".to_string())], "{}", t.app.status);
    assert_eq!(t.undo_len(), u0 + 1);
    assert_eq!(t.app.engine.undo_label(), Some("Import loop 90"));
    assert!(t.app.status.starts_with("Imported loop 90.wav to") && t.app.status.ends_with("at 2.1.1"), "{}", t.app.status);
    assert!(t.app.imports.layout.items.is_empty() && t.app.engine.imports.is_empty());
}

/// #771: a file dropped just before a dialog opens is prepared behind it but not placed until the
/// dialog closes; then it lands where it was dropped, nothing lost.
#[test]
fn a_ready_import_waits_while_a_dialog_is_up_and_lands_once_it_closes() {
    let mut t = T::new();
    t.add_and_expand();
    t.app.imports.pace = Some(1_000_000);
    let audio = t.track(TrackKind::Audio);
    let u0 = t.undo_len();
    drop_on_lane(&mut t, "loop 90.wav", audio);
    assert!(t.app.imports.active(), "{}", t.app.status);
    t.app.about.open = true;
    t.frames(3);
    t.app.imports.pace = None;
    stall::until("the import worker prepares the file behind the dialog", || {
        if t.app.imports.items.first().is_none_or(|i| i.state == "done") {
            return true;
        }
        t.frames(6);
        false
    });
    t.frames(30);
    assert_eq!(t.app.imports.items.first().map(|i| i.state.as_str()), Some("done"), "prepared behind the dialog: {}", t.app.status);
    assert!(t.clips(audio).is_empty(), "nothing is placed while About is up");
    assert_eq!(t.undo_len(), u0);
    t.app.about.open = false;
    t.settle_imports();
    assert_eq!(t.clips(audio), vec![(t.bar(2), Samples::from(t.rate * 2), "loop 90".to_string())], "{}", t.app.status);
    assert_eq!(t.undo_len(), u0 + 1);
}

#[test]
fn escape_cancels_the_imports_in_flight_and_changes_nothing() {
    let mut t = T::new();
    t.add_and_expand();
    t.app.imports.pace = Some(1_000_000);
    let audio = t.track(TrackKind::Audio);
    let (u0, rev) = (t.undo_len(), t.app.engine.revision);
    drop_on_lane(&mut t, "loop 90.wav", audio);
    assert!(t.app.imports.active());
    t.key("escape", json!({}));
    assert!(!t.app.imports.active());
    assert_eq!(t.app.status, "Canceled the import of loop 90.wav");
    assert!(t.app.engine.imports.is_empty(), "the staging item is dropped");
    assert!(t.clips(audio).is_empty());
    assert_eq!((t.undo_len(), t.app.engine.revision), (u0, rev));
    assert!(t.app.engine.session().sources.is_empty());
}

#[test]
fn the_x_on_an_outline_cancels_that_file() {
    let mut t = T::new();
    t.add_and_expand();
    t.app.imports.pace = Some(1_000_000);
    let audio = t.track(TrackKind::Audio);
    let u0 = t.undo_len();
    drop_on_lane(&mut t, "loop 90.wav", audio);
    let x = t.app.imports.layout.items[0].cancel.expect("an x");
    let cursor = t.app.cursor();
    t.click(mid(x));
    assert!(!t.app.imports.active(), "{}", t.app.status);
    assert_eq!(t.app.status, "Canceled the import of loop 90.wav");
    assert_eq!(t.app.cursor(), cursor, "the click went to the x, not the lane");
    assert!(t.clips(audio).is_empty() && t.app.engine.imports.is_empty());
    assert_eq!(t.undo_len(), u0);
}

#[test]
fn an_import_whose_track_was_deleted_meanwhile_is_refused() {
    let mut t = T::new();
    t.add_and_expand();
    t.app.imports.pace = Some(1_000_000);
    let audio = t.track(TrackKind::Audio);
    drop_on_lane(&mut t, "loop 90.wav", audio);
    t.app.run("track.delete", json!({"tracks": [audio.0]})).unwrap();
    let u0 = t.undo_len();
    t.app.imports.pace = None;
    t.settle_imports();
    assert_eq!(t.app.status, "Couldn't import loop 90.wav: its track was deleted");
    assert!(t.app.engine.imports.is_empty(), "the staging item is dropped");
    assert!(t.app.engine.session().sources.is_empty());
    assert_eq!(t.undo_len(), u0);
}

#[test]
fn a_new_session_while_importing_stops_the_import() {
    let mut t = T::new();
    t.add_and_expand();
    t.app.imports.pace = Some(1_000_000);
    let audio = t.track(TrackKind::Audio);
    drop_on_lane(&mut t, "loop 90.wav", audio);
    t.app.run("session.new", json!({})).unwrap();
    t.frames(12);
    assert!(!t.app.imports.active());
    assert_eq!(t.app.status, "The import of loop 90.wav stopped: the session changed");
}

#[test]
fn the_x_of_a_clip_longer_than_the_view_stays_inside_the_viewport() {
    let mut t = T::new();
    t.add_and_expand();
    t.app.imports.pace = Some(1_000_000);
    let audio = t.track(TrackKind::Audio);
    drop_on_lane(&mut t, "loop 90.wav", audio);
    let tl = t.app.arrange.layout.timeline;
    // A 19-minute file: the engine's own length report would replace this, so retry across a poll.
    let mut x = None;
    for _ in 0..8 {
        t.app.imports.items[0].frames = Samples::from(t.rate) * 60 * 19;
        t.frames(1);
        let item = &t.app.imports.layout.items[0];
        if item.rect.is_some_and(|r| r[2] > tl[2] + 1_000.0) {
            x = item.cancel;
            break;
        }
    }
    let x = x.expect("an x on a long outline");
    assert!(x[0] >= tl[0] && x[2] <= tl[2] && x[1] >= tl[1] && x[3] <= tl[3], "x {x:?} inside the timeline {tl:?}");
}

#[test]
fn pinned_keeps_the_label_and_x_on_the_visible_part() {
    let tl = egui::Rect::from_min_max(egui::pos2(100.0, 50.0), egui::pos2(900.0, 400.0));
    for r in [
        egui::Rect::from_min_max(egui::pos2(300.0, 60.0), egui::pos2(53_707.0, 100.0)),
        egui::Rect::from_min_max(egui::pos2(-5_000.0, 60.0), egui::pos2(53_707.0, 100.0)),
        egui::Rect::from_min_max(egui::pos2(300.0, 60.0), egui::pos2(324.0, 100.0)),
        egui::Rect::from_min_max(egui::pos2(-5_000.0, 60.0), egui::pos2(104.0, 100.0)),
        egui::Rect::from_min_max(egui::pos2(895.0, 40.0), egui::pos2(53_707.0, 100.0)),
    ] {
        let (text, x) = crate::import::pinned(r, tl);
        assert!(tl.contains_rect(x), "{x:?} in {tl:?}");
        assert!(text.x >= tl.min.x, "{text:?}");
    }
}

#[test]
fn files_the_engine_would_not_prepare_are_named_in_the_status() {
    let mut t = T::new();
    t.add_and_expand();
    let audio = t.track(TrackKind::Audio);
    let ok = t.dir.0.join("loop 90.wav");
    let outside = transit_test_support::TestDir::new("outside").join("elsewhere.wav");
    let roots = transit_engine::file_access::AutomationRoots::new(Some(&t.dir.0), None).unwrap();
    let files = vec![ok, outside];
    let app = &mut t.app;
    transit_engine::file_access::confine(roots.as_ref(), || app.queue_imports(&files, Some(audio), 0, 0)).unwrap();
    assert!(t.app.status.starts_with("1 of 2 could not be prepared: elsewhere.wav ("), "{}", t.app.status);
    t.settle_imports();
    assert!(
        t.app.status.starts_with("Imported loop 90.wav to") && t.app.status.contains("; 1 of 2 could not be prepared: elsewhere.wav ("),
        "{}",
        t.app.status
    );
}

#[test]
fn many_refused_files_show_three_names_the_first_reason_and_a_count() {
    let refused: Vec<(String, String)> = (1..=7).map(|i| (format!("f{i}.wav"), format!("why {i}"))).collect();
    assert_eq!(crate::import::not_prepared(&refused, 9), "7 of 9 could not be prepared: f1.wav (why 1), f2.wav, f3.wav and 4 more");
    assert_eq!(crate::import::not_prepared(&refused[..2], 2), "2 of 2 could not be prepared: f1.wav (why 1), f2.wav");
}

#[test]
fn imports_pace_is_bounded_and_a_rejected_ui_set_leaves_it_alone() {
    let mut t = T::new();
    assert!(t.app.set_ui(&json!({"imports_pace": 90})).is_ok());
    assert_eq!(t.app.imports.pace, Some(90));
    assert!(t.app.set_ui(&json!({"imports_pace": 601})).is_err());
    assert!(t.app.set_ui(&json!({"imports_pace": u32::MAX})).is_err());
    assert!(t.app.set_ui(&json!({"imports_pace": -1})).is_err());
    assert_eq!(t.app.imports.pace, Some(90), "a rejected value changes nothing");
    assert!(t.app.set_ui(&json!({"imports_pace": 5, "plugin_dirs": ["Z:/elsewhere"]})).is_err());
    assert_eq!(t.app.imports.pace, Some(90), "a rejected ui.set changes nothing");
    assert!(t.app.set_ui(&json!({"imports_pace": null})).is_ok());
    assert_eq!(t.app.imports.pace, None);
}

#[test]
fn an_import_the_engine_let_expire_says_so_and_is_removed() {
    let mut t = T::new();
    t.add_and_expand();
    t.app.imports.pace = Some(1_000_000);
    let audio = t.track(TrackKind::Audio);
    drop_on_lane(&mut t, "loop 90.wav", audio);
    t.app.engine.imports.set_limits(std::time::Duration::ZERO, 32, std::time::Duration::from_secs(30));
    // The staging clock stands still from here: every poll is within the engine's "away" gap of
    // the one before, so the first poll after the file is prepared expires it, however long the
    // test thread is descheduled between polls (on the wall clock a gap of more than 5 s read as
    // "away" and deferred the expiry).
    let frozen = std::time::Instant::now();
    t.app.engine.imports.set_clock_for_testing(std::sync::Arc::new(move || frozen));
    // The expiry waits on the background preparation: only the worker's completion and the
    // queue's drop end the wait (the shared stall bound is a deadlock guard).
    stall::until("the import worker prepares the file and the queue drops it as expired", || {
        if !t.app.imports.active() {
            return true;
        }
        t.frames(6);
        false
    });
    assert_eq!(t.app.status, "The import of loop 90.wav expired: re-import");
    assert!(t.app.engine.imports.is_empty(), "the staging entry is canceled");
}

impl T {
    fn right_click(&mut self, at: (f32, f32)) {
        self.input("ui.click", json!({"x": at.0, "y": at.1, "button": "right"}));
    }

    fn menu_item(&self, label: &str) -> crate::mixer::MenuItem {
        self.app
            .browser
            .menu
            .iter()
            .find(|m| m.label == label)
            .cloned()
            .unwrap_or_else(|| panic!("no menu item {label}: {:?}", self.app.browser.menu))
    }

    /// The first row at `path` that is not a location row (the tree row under its parent).
    fn tree_row(&self, path: &str) -> crate::browser::RowLayout {
        self.app.browser.layout.rows.iter().find(|r| r.path == path && !r.root).cloned().unwrap_or_else(|| panic!("no tree row {path}"))
    }

    fn roots(&self, path: &str) -> usize {
        self.app.browser.layout.rows.iter().filter(|r| r.path == path && r.root).count()
    }
}

#[test]
fn add_to_locations_from_a_folder_row_dedupes_like_add_folder_and_is_no_document_change() {
    let mut t = T::new();
    t.add_and_expand();
    let (root, kicks) = (t.dir.s(), t.path("Kicks"));
    let u0 = t.undo_len();
    t.right_click(mid(t.tree_row(&kicks).rect.unwrap()));
    let add = t.menu_item("Add to Locations");
    assert_eq!(add.value, "add");
    t.click(mid(add.rect));
    assert_eq!(t.app.ui.browser.locations, vec![root.clone(), kicks.clone()], "{}", t.app.status);
    assert_eq!(t.undo_len(), u0, "a view preference, not the session");
    // Once it is a location the entry is disabled and names it.
    t.right_click(mid(t.tree_row(&kicks).rect.unwrap()));
    assert_eq!(t.menu_item("Add to Locations").value, "disabled");
    t.key("escape", json!({}));
    // Case-insensitive, like Add Folder.
    assert!(!t.app.add_location_from_tree(Path::new(&kicks.to_uppercase())));
    assert_eq!(t.app.ui.browser.locations.len(), 2);
    assert!(t.app.status.contains("already in Locations"), "{}", t.app.status);
}

#[test]
fn a_location_inside_another_shows_once_at_the_top() {
    let mut t = T::new();
    t.add_and_expand();
    let kicks = t.path("Kicks");
    assert!(t.app.add_location(&kicks));
    t.frames(3);
    assert_eq!(t.roots(&kicks), 1);
    let top: Vec<_> = t.app.browser.layout.rows.iter().filter(|r| r.root).map(|r| r.path.clone()).collect();
    assert_eq!(top, vec![t.dir.s(), kicks]);
}

#[test]
fn remove_from_locations_on_a_location_row_leaves_the_folder_alone() {
    let mut t = T::new();
    t.add_and_expand();
    let (root, kicks) = (t.dir.s(), t.path("Kicks"));
    assert!(t.app.add_location(&kicks));
    t.frames(3);
    let r = t.app.browser.layout.rows.iter().find(|r| r.path == kicks && r.root).cloned().unwrap();
    t.right_click(mid(r.rect.unwrap()));
    assert!(t.app.browser.menu.iter().all(|m| m.label != "Add to Locations"), "{:?}", t.app.browser.menu);
    let rm = t.menu_item("Remove from Locations");
    t.click(mid(rm.rect));
    assert_eq!(t.app.ui.browser.locations, vec![root]);
    assert!(t.dir.0.join("Kicks/Kick 01.wav").exists(), "the folder is untouched");
    assert_eq!(t.roots(&kicks), 0);
    assert!(t.app.status.contains("Removed"), "{}", t.app.status);
}

#[test]
fn dragging_a_folder_row_onto_the_locations_header_adds_it() {
    let mut t = T::new();
    t.add_and_expand();
    let snares = t.path("Snares");
    let u0 = t.undo_len();
    let header = mid(t.app.browser.layout.locations_header);
    t.drag(mid(t.tree_row(&snares).rect.unwrap()), (header.0 - 40.0, header.1), json!({}));
    assert_eq!(t.app.ui.browser.locations, vec![t.dir.s(), snares], "{}", t.app.status);
    assert_eq!(t.undo_len(), u0);
    // A drag of the same folder again does not duplicate it.
    t.drag(mid(t.tree_row(&t.path("Snares")).rect.unwrap()), (header.0 - 40.0, header.1), json!({}));
    assert_eq!(t.app.ui.browser.locations.len(), 2);
}

// ---- Drops onto a Sampler's window: its pads. ----

impl T {
    /// The instrument track plays a Sampler (an empty kit, #454), its editor window open.
    fn sampler(&mut self) -> (TrackId, usize) {
        let tr = self.track(TrackKind::Instrument);
        self.app.run("mix.instrument", json!({"track": tr.0, "plugin": "sampler"})).unwrap();
        let key = (tr, transit_mix::INSTRUMENT_SLOT);
        self.app.toggle_editor(key);
        // The window sizes itself to its content over its first frames.
        self.frames(30);
        key
    }

    fn sampler_panel(&self, key: (TrackId, usize)) -> crate::sampler_panel::SamplerLayout {
        let w = self.app.builtin_editor.windows.iter().find(|w| w.key == key).expect("the Sampler's window");
        *w.sampler.clone().expect("the Sampler's panel")
    }

    fn pad_at(&self, key: (TrackId, usize), index: u8) -> (f32, f32) {
        mid(self.sampler_panel(key).pad(index).expect("the pad is shown").pad.rect)
    }

    fn patch(&self, key: (TrackId, usize)) -> transit_model::sampler_patch::PatchV1 {
        let s = self.app.engine.session();
        s.track(key.0).unwrap().instrument.as_ref().unwrap().sampler_patch.as_ref().unwrap().ready().unwrap().clone()
    }

    fn all_clips(&self) -> usize {
        self.app.engine.session().tracks.iter().map(|t| t.clips().len()).sum()
    }

    /// Presses on `from` and moves to `over`, holding the button (the drag in flight).
    fn hold_over(&mut self, from: (f32, f32), over: (f32, f32)) {
        let mut ev = |e| self.app.synthetic.push(e);
        ev(egui::Event::PointerMoved(egui::pos2(from.0, from.1)));
        ev(egui::Event::PointerButton {
            pos: egui::pos2(from.0, from.1),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        for k in 1..=10 {
            let f = k as f32 / 10.0;
            ev(egui::Event::PointerMoved(egui::pos2(from.0 + (over.0 - from.0) * f, from.1 + (over.1 - from.1) * f)));
        }
        self.drain();
    }

    /// Frames until the synthetic input is fed (one pointer event a frame), and a few more.
    fn drain(&mut self) {
        while !self.app.synthetic.is_empty() {
            self.frames(1);
        }
        self.frames(3);
    }

    fn release_at(&mut self, at: (f32, f32)) {
        let up = egui::pos2(at.0, at.1);
        self.app.synthetic.push(egui::Event::PointerButton {
            pos: up,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        self.drain();
    }
}

#[test]
fn an_audio_file_dragged_onto_pad_a2_binds_the_pad_in_one_step_and_imports_no_clip() {
    let mut t = T::new();
    t.add_and_expand();
    let key = t.sampler();
    let from = mid(t.row_named("loop 90.wav").rect.unwrap());
    let a2 = t.pad_at(key, 1);
    let (clips, u0) = (t.all_clips(), t.undo_len());
    // While held over the pad: the pad is the target, outlined on its own rect.
    t.hold_over(from, a2);
    assert_eq!(t.app.browser.layout.drop_target, Some(crate::browser::Target::Pad { dev: key, pad: 1 }));
    assert_eq!(t.app.browser.layout.drop, Some(t.sampler_panel(key).pad(1).unwrap().pad.rect));
    t.release_at(a2);
    assert_eq!(t.patch(key).pad(1).zone, Some(0), "pad A2 is bound: {}", t.app.status);
    assert_eq!(t.all_clips(), clips, "no clip");
    assert!(!t.app.imports.active(), "no import queued");
    assert_eq!(t.undo_len(), u0 + 1, "one undo step");
    // Negative control: with the pad target gone (the window closed), the same drag imports a clip.
    t.app.toggle_editor(key);
    t.frames(4);
    t.drag(from, a2, json!({}));
    t.settle_imports();
    assert_eq!(t.all_clips(), clips + 1, "the arrangement import the pad target kept out: {}", t.app.status);
}

#[test]
fn an_audio_file_released_on_the_pads_window_strip_does_nothing() {
    let mut t = T::new();
    t.add_and_expand();
    let key = t.sampler();
    let from = mid(t.row_named("loop 90.wav").rect.unwrap());
    let strip = mid(t.sampler_panel(key).strip.panel);
    let (clips, u0) = (t.all_clips(), t.undo_len());
    t.hold_over(from, strip);
    assert_eq!(t.app.browser.layout.drop_target, None, "the window swallows the drop");
    t.release_at(strip);
    assert_eq!(t.all_clips(), clips, "no clip");
    assert!(!t.app.imports.active(), "no import queued");
    assert!(t.patch(key).zones.is_empty(), "no pad");
    assert_eq!(t.undo_len(), u0);
    assert_eq!(t.app.status, crate::browser::HINT_AUDIO);
    // Negative control: the same release on a pad is taken.
    let a1 = t.pad_at(key, 0);
    t.drag(from, a1, json!({}));
    assert_eq!(t.patch(key).pad(0).zone, Some(0));
}

#[test]
fn a_plugin_dragged_over_a_pad_has_no_target() {
    let mut t = T::new();
    let key = t.sampler();
    let a4 = t.pad_at(key, 3);
    // Audio tracks until one's header or lane lies under pad A4: a plug-in target behind the window.
    let covered = |t: &T| {
        let l = &t.app.arrange.layout;
        l.tracks
            .iter()
            .find(|r| [r.lane, r.header].iter().any(|b| a4.0 >= b[0] && a4.0 <= b[2] && a4.1 >= b[1] && a4.1 <= b[3]))
            .map(|r| TrackId(r.id))
    };
    for _ in 0..30 {
        if covered(&t).is_some() {
            break;
        }
        t.app.run("track.new", json!({"kind": "audio", "format": "stereo"})).unwrap();
        t.frames(3);
    }
    let behind = covered(&t).expect("a track behind pad A4");
    let fx = t.app.builtin_plugins().into_iter().find(|p| !p.instrument).unwrap().name;
    t.click(mid(t.app.browser.layout.tab_plugins));
    let from = mid(t.plugin(&fx).rect.unwrap());
    let inserts = |t: &T| t.app.engine.session().track(behind).unwrap().mixer.inserts.iter().flatten().count();
    let u0 = t.undo_len();
    t.hold_over(from, a4);
    assert!(t.app.browser.drag.is_some(), "the plug-in drag is in flight");
    assert_eq!(t.app.browser.layout.drop_target, None, "a plug-in over a pad is no target");
    t.release_at(a4);
    assert_eq!(t.undo_len(), u0, "nothing changed");
    assert_eq!(inserts(&t), 0, "the track behind the window took nothing");
    assert!(t.patch(key).zones.is_empty());
    assert_eq!(t.app.status, crate::browser::HINT, "the plug-in hint names no pad");
    // Negative control: with the window closed, the same drag lands on the track behind it.
    t.app.toggle_editor(key);
    t.frames(4);
    t.drag(from, a4, json!({}));
    assert_eq!(inserts(&t), 1, "{}", t.app.status);
}

// ---- #464: a browser drag onto the Slices or Instrument view's empty well. ----

impl T {
    /// Shows `view` in the Sampler window `key`.
    fn show_view(&mut self, key: (TrackId, usize), view: crate::sampler_panel::View) {
        let uid = self.app.engine.session().track(key.0).unwrap().instrument.as_ref().unwrap().uid.get();
        self.app.builtin_editor.devices.sampler.views.entry(uid).or_default().view = view;
        self.frames(30);
    }

    /// The empty well the shown Slices or Instrument view draws.
    fn well(&self, key: (TrackId, usize)) -> Option<[f32; 4]> {
        let s = self.sampler_panel(key);
        s.slices.as_ref().and_then(|b| b.empty).or_else(|| s.instrument.as_ref().and_then(|i| i.key_map.empty)).map(|(w, _)| w)
    }
}

#[test]
fn an_audio_file_dragged_onto_the_empty_slices_bench_makes_the_slice_loop_in_one_step() {
    let mut t = T::new();
    t.add_and_expand();
    let key = t.sampler();
    t.show_view(key, crate::sampler_panel::View::Slices);
    let well = t.well(key).expect("the empty bench");
    let from = mid(t.row_named("loop 90.wav").rect.unwrap());
    let (clips, u0) = (t.all_clips(), t.undo_len());
    t.hold_over(from, mid(well));
    assert_eq!(t.app.browser.layout.drop_target, Some(crate::browser::Target::SamplerWell { dev: key }));
    assert_eq!(t.app.browser.layout.drop, Some(well), "the well is outlined");
    t.release_at(mid(well));
    assert!(t.patch(key).slicing.is_some(), "the file is the slice loop: {}", t.app.status);
    assert_eq!(t.undo_len(), u0 + 1, "one undo step");
    assert_eq!(t.all_clips(), clips, "no clip");
    assert!(!t.app.imports.active(), "no import queued");
    // The bench has its loop now: a second drag is not taken and changes nothing.
    let before = t.patch(key);
    let u1 = t.undo_len();
    assert!(t.well(key).is_none());
    t.hold_over(from, mid(well));
    assert_eq!(t.app.browser.layout.drop_target, None, "a bench with content takes no drag");
    t.release_at(mid(well));
    assert_eq!(t.patch(key), before);
    assert_eq!((t.undo_len(), t.all_clips()), (u1, clips));
}

#[test]
fn an_audio_file_dragged_onto_the_empty_instrument_map_makes_one_zone_in_one_step() {
    let mut t = T::new();
    t.add_and_expand();
    let key = t.sampler();
    t.show_view(key, crate::sampler_panel::View::Instrument);
    let well = t.well(key).expect("the empty key map");
    let from = mid(t.row_named("loop 90.wav").rect.unwrap());
    let (clips, u0) = (t.all_clips(), t.undo_len());
    t.hold_over(from, mid(well));
    assert_eq!(t.app.browser.layout.drop_target, Some(crate::browser::Target::SamplerWell { dev: key }));
    assert_eq!(t.app.browser.layout.drop, Some(well), "the well is outlined");
    t.release_at(mid(well));
    assert_eq!(t.patch(key).zones.len(), 1, "one zone: {}", t.app.status);
    assert_eq!(t.undo_len(), u0 + 1, "one undo step");
    assert_eq!(t.all_clips(), clips, "no clip");
    // The map has a zone now, over every key: a second drag is the key map's (#492), refused with
    // the reason, and changes nothing.
    let before = t.patch(key);
    let u1 = t.undo_len();
    assert!(t.well(key).is_none());
    t.hold_over(from, mid(well));
    assert!(matches!(t.app.browser.layout.drop_target, Some(crate::browser::Target::KeyMap { dev, .. }) if dev == key));
    let preview = t.sampler_panel(key).instrument.unwrap().key_map.drop_preview.expect("the map previews the drop");
    assert!(preview.refused.as_deref().is_some_and(|r| r.contains("already plays zone 1")), "{preview:?}");
    t.release_at(mid(well));
    assert_eq!(t.patch(key), before);
    assert_eq!((t.undo_len(), t.all_clips()), (u1, clips));
    let note = t.sampler_panel(key).instrument.unwrap().note.expect("the reason under the map").0;
    assert!(note.contains("already plays zone 1"), "{note}");
}

#[test]
fn a_file_dragged_over_free_keys_previews_the_zone_it_makes_and_lands_there_in_one_step() {
    let mut t = T::new();
    t.add_and_expand();
    let key = t.sampler();
    t.show_view(key, crate::sampler_panel::View::Instrument);
    let wav = t.path("loop 90.wav");
    t.app.run("mix.sampler_zone_source", json!({"track": key.0.0, "zone": 1, "path": wav, "playback": {"keys": [0, 47]}})).unwrap();
    t.frames(4);
    let km = t.sampler_panel(key).instrument.unwrap().key_map;
    let k60 = km.keys.iter().find(|k| k.note == 60).unwrap().rect;
    let over = ((k60[0] + k60[2]) / 2.0, (km.well[1] + km.well[3]) / 2.0);
    let from = mid(t.row_named("loop 90.wav").rect.unwrap());
    let u0 = t.undo_len();
    t.hold_over(from, over);
    let preview = t.sampler_panel(key).instrument.unwrap().key_map.drop_preview.expect("the preview");
    assert_eq!((preview.key, preview.keys, preview.refused), (60, [48, 127], None), "the free run, rooted under the pointer");
    t.release_at(over);
    let z = t.patch(key).zone(1).cloned().expect("zone 2 made");
    assert_eq!((z.keys, z.velocities, z.root), (preview.keys, [1, 127], preview.key), "the preview is the result");
    assert_eq!(t.undo_len(), u0 + 1, "one undo step");
}
