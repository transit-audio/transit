//! A session opens with the view it was left with on this machine (`project_view`), saved or not:
//! the focused and selected tracks, the zoom, both scrolls and the collapsed groups; and the
//! tracks that were armed are offered again, never armed by the open (ADR 0011).

use crate::{Services, StudioApp, UiState};
use serde_json::json;
use transit_model::TrackId;

struct Run {
    app: StudioApp,
    ctx: egui::Context,
    t: f64,
}

impl Run {
    /// A launch with the preferences an earlier run left.
    fn launch(ui: UiState) -> Run {
        let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
        app.ui = ui;
        let mut r = Run { app, ctx: egui::Context::default(), t: 0.0 };
        r.frames(2);
        r
    }
    fn frames(&mut self, n: usize) {
        crate::tests::frames(&mut self.app, &self.ctx, n, &mut self.t);
    }
    fn open(&mut self, path: &str) {
        self.app.run("session.open", json!({"path": path})).unwrap();
        self.frames(2);
    }
    fn tracks(&self) -> Vec<TrackId> {
        self.app.engine.session().tracks.iter().map(|t| t.id).collect()
    }
    fn armed(&self) -> Vec<TrackId> {
        self.app.engine.session().tracks.iter().filter(|t| t.mixer.record_arm).map(|t| t.id).collect()
    }
    fn status(&self) -> String {
        self.app.status.message().map(|m| m.text.clone()).unwrap_or_default()
    }
}

fn dir() -> transit_test_support::TestDir {
    let d = transit_test_support::TestDir::new("project-view");
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A saved session of `n` audio tracks at `path`, open in a new run.
fn saved_session(path: &str, n: usize) -> Run {
    let mut r = Run::launch(UiState::default());
    r.app.run("track.new", json!({"kind": "audio", "count": n})).unwrap();
    r.app.run("session.save_as", json!({"path": path, "replace": true})).unwrap();
    r.frames(2);
    r
}

/// Selects, focuses, zooms and scrolls the way a user does, without saving.
fn leave_a_view(r: &mut Run) -> (TrackId, TrackId) {
    let ids = r.tracks();
    let (selected, focused) = (ids[3], ids[5]);
    r.app.run("edit.select", json!({"tracks": [selected.0], "exact": true})).unwrap();
    r.app.ui.focus_track = Some(focused);
    r.app.run("view.zoom_set", json!({"samples_per_px": 256.0})).unwrap();
    r.app.run("view.scroll", json!({"to": 96_000})).unwrap();
    r.app.arrange.vscroll = 120.0;
    r.frames(2);
    (selected, focused)
}

#[test]
fn a_session_opens_with_the_view_it_was_left_with_saved_or_not() {
    let d = dir();
    let path = d.join("View.transit").to_string_lossy().into_owned();
    let mut r = saved_session(&path, 30);
    let (selected, focused) = leave_a_view(&mut r);
    assert!(!r.app.engine.is_dirty(), "a view change is not a modification: a quit asks nothing");
    let ui = r.app.ui.clone();
    // The file itself still holds the view of its save.
    let mut next = Run::launch(ui.clone());
    next.open(&path);
    assert_eq!(next.app.ui.focus_track, Some(focused));
    assert_eq!(next.app.engine.session().edit.selected_tracks, [selected]);
    assert_eq!((next.app.engine.session().edit.zoom.samples_per_px, next.app.engine.session().edit.zoom.scroll), (256.0, 96_000));
    assert_eq!(next.app.arrange.vscroll, 120.0, "the track rows' scroll");
    assert!(!next.app.engine.is_dirty(), "the view is not an edit");
    assert!(next.app.engine.undo_history().is_empty(), "nor an undo step");
    // Negative control: a file written since (another machine, another program) opens with its own view.
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60)).unwrap();
    drop(file);
    let mut other = Run::launch(ui);
    other.open(&path);
    assert_eq!(other.app.ui.focus_track, None);
    assert_eq!(other.app.engine.session().edit.zoom.samples_per_px, transit_model::ZoomState::default().samples_per_px);
    assert_eq!(other.app.arrange.vscroll, 0.0);
}

#[test]
fn a_saved_view_follows_the_save_and_track_ids_that_are_gone_are_dropped() {
    let d = dir();
    let path = d.join("Saved.transit").to_string_lossy().into_owned();
    let mut r = saved_session(&path, 8);
    let (_, focused) = leave_a_view(&mut r);
    // A save after the view: the view still applies to the file it wrote.
    r.app.run("track.delete", json!({"tracks": [focused.0]})).unwrap();
    r.app.ui.focus_track = Some(focused);
    r.app.run("session.save", json!({})).unwrap();
    r.frames(2);
    let mut next = Run::launch(r.app.ui.clone());
    next.open(&path);
    assert_eq!(next.app.engine.session().edit.zoom.samples_per_px, 256.0, "the view survives the save");
    assert_eq!(next.app.ui.focus_track, None, "a track that is gone is not focused");
}

#[test]
fn opening_another_session_keeps_each_view_to_its_own_file() {
    let d = dir();
    let a = d.join("A.transit").to_string_lossy().into_owned();
    let b = d.join("B.transit").to_string_lossy().into_owned();
    let mut r = saved_session(&b, 30);
    let mut a_run = saved_session(&a, 30);
    leave_a_view(&mut a_run);
    r.app.ui.project_views = a_run.app.ui.project_views.clone();
    r.open(&a);
    assert_eq!(r.app.arrange.vscroll, 120.0);
    // B was never seen with a view: it opens at its top, not at A's scroll, and A's view is kept.
    r.open(&b);
    assert_eq!(r.app.arrange.vscroll, 0.0, "the last session's scroll does not carry over");
    assert_eq!(r.app.ui.focus_track, None);
    let kept = r.app.ui.project_view(std::path::Path::new(&a)).unwrap();
    assert_eq!((kept.vscroll, kept.samples_per_px), (120.0, 256.0), "B's open wrote nothing into A's view");
    assert_eq!(r.app.ui.project_view(std::path::Path::new(&b)).unwrap().vscroll, 0.0);
}

#[test]
fn collapsed_groups_are_remembered() {
    let d = dir();
    let path = d.join("Groups.transit").to_string_lossy().into_owned();
    let mut r = saved_session(&path, 3);
    let ids = r.tracks();
    let g = r.app.group_tracks(&ids[..2]).unwrap();
    r.app.run("session.save", json!({})).unwrap();
    r.app.toggle_group(g);
    r.frames(2);
    assert!(!r.app.engine.is_dirty());
    let mut next = Run::launch(r.app.ui.clone());
    next.open(&path);
    assert_eq!(next.app.ui.collapsed, [g]);
}

#[test]
fn armed_tracks_are_offered_again_and_never_armed_by_the_open() {
    let d = dir();
    let path = d.join("Armed.transit").to_string_lossy().into_owned();
    let mut r = saved_session(&path, 3);
    let ids = r.tracks();
    r.app.run("mix.record_arm", json!({"tracks": [ids[0].0, ids[2].0], "value": true})).unwrap();
    r.frames(2);
    assert!(!r.app.engine.is_dirty(), "arming is runtime state");
    let ui = r.app.ui.clone();
    let mut next = Run::launch(ui.clone());
    next.open(&path);
    assert!(next.armed().is_empty(), "ADR 0011: an open arms nothing");
    assert!(next.app.recorder.is_none(), "and opens no input");
    assert_eq!(next.status(), "2 tracks were record-armed when this session was last open: Track > Re-arm Tracks arms them again.");
    // Not re-armed and quit: the next open still offers them.
    let mut again = Run::launch(next.app.ui.clone());
    again.open(&path);
    assert_eq!(again.app.project_view.rearm, [ids[0], ids[2]]);
    // Track > Re-arm Tracks, the one explicit action.
    let track = again.app.arrange.bar_menu.iter().find(|m| m.label == "Track").map(|m| m.rect).unwrap();
    let (x, y) = crate::tests::mid(track);
    let (req, _rx) = crate::ControlRequest::new("ui.click", json!({"x": x, "y": y}));
    crate::control::handle_for_test(&mut again.app, &again.ctx, &req);
    again.frames(4);
    let row = again.app.arrange.bar_menu.iter().find(|m| m.label == "Re-arm Tracks").cloned().expect("the Track menu row");
    assert_eq!(row.value, "mix.rearm");
    let (x, y) = crate::tests::mid(row.rect);
    let (req, _rx) = crate::ControlRequest::new("ui.click", json!({"x": x, "y": y}));
    crate::control::handle_for_test(&mut again.app, &again.ctx, &req);
    again.frames(4);
    assert_eq!(again.armed(), [ids[0], ids[2]]);
    assert!(again.app.project_view.rearm.is_empty());
    assert!(again.app.run("mix.rearm", json!({})).is_err(), "nothing left to re-arm");
    // Negative control: a change of arm ends the offer, and what is armed then is remembered.
    let mut changed = Run::launch(ui);
    changed.open(&path);
    changed.app.run("mix.record_arm", json!({"tracks": [ids[1].0], "value": true})).unwrap();
    changed.frames(2);
    assert!(changed.app.project_view.rearm.is_empty());
    assert_eq!(changed.app.ui.project_view(std::path::Path::new(&path)).unwrap().armed, [ids[1]]);
}

#[test]
fn the_kept_views_are_bounded_newest_first() {
    let mut ui = UiState::default();
    for i in 0..(crate::project_view::MAX_VIEWS + 3) {
        ui.keep_project_view(crate::project_view::ProjectView { path: format!("/s/{i}.transit").into(), ..Default::default() });
    }
    assert_eq!(ui.project_views.len(), crate::project_view::MAX_VIEWS);
    assert_eq!(ui.project_views[0].path, std::path::PathBuf::from(format!("/s/{}.transit", crate::project_view::MAX_VIEWS + 2)));
    // Keeping one already there updates it and brings it first: the list runs from the last open.
    let older = ui.project_views[3].path.clone();
    ui.keep_project_view(crate::project_view::ProjectView { path: older.clone(), vscroll: 9.0, ..Default::default() });
    assert_eq!(ui.project_views.len(), crate::project_view::MAX_VIEWS);
    assert_eq!((&ui.project_views[0].path, ui.project_views[0].vscroll), (&older, 9.0));
    assert_eq!(ui.project_views.iter().filter(|v| v.path == older).count(), 1);
}

/// Work recovered after a crash replaces the open session: Re-arm Tracks no longer offers that one's tracks.
#[test]
fn recovered_work_is_not_offered_the_armed_tracks_of_the_session_before_it() {
    let d = dir();
    let (root, path) = (d.join("Autosave"), d.join("Band.transit").to_string_lossy().into_owned());
    let mut r = saved_session(&path, 8);
    let id = r.tracks()[1];
    r.app.run("mix.record_arm", json!({"tracks": [id.0], "value": true})).unwrap();
    r.frames(2);
    let ui = r.app.ui.clone();
    // Other work, never saved, that a crash left behind.
    let mut lost = Run::launch(UiState::default());
    lost.app.autosave_dir = Some(root.clone());
    lost.app.run("track.new", json!({"kind": "audio", "count": 8})).unwrap();
    lost.app.close_autosave();
    drop(lost);
    let left = transit_engine::autosave::leftovers(&root).pop().unwrap();
    let mut next = Run::launch(ui);
    next.app.autosave_dir = Some(root);
    next.open(&path);
    assert_eq!(next.app.project_view.rearm, [id], "offered in its own session");
    next.app.recover(&left);
    next.frames(2);
    assert_eq!(next.app.project_view.rearm, []);
    assert!(next.app.run("mix.rearm", json!({})).is_err());
    assert_eq!(next.armed(), [], "nothing is armed, so no input opens");
    assert_eq!(next.app.ui.project_view(std::path::Path::new(&path)).unwrap().armed, [id], "and its own session keeps them");
}
