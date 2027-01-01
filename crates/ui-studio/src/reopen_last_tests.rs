//! Options > Reopen Last Session on Launch: a launch that names no file opens the most recent
//! session; a named file wins; a missing file, work left to recover, Shift held and a reopen the
//! previous launch did not finish are said, and nothing else opens.

use crate::recent::Reopen::{AsSet, Off, Skipped};
use crate::recent::{LaunchOpen, launch_open};
use crate::{Services, StudioApp, UiState};
use serde_json::json;
use std::path::Path;

fn dir() -> transit_test_support::TestDir {
    let d = transit_test_support::TestDir::new("reopen-last");
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Saves sessions named `names` in `dir`, in order, and returns the preferences that run leaves
/// (the last one first in Open Recent) with the paths.
fn earlier_run(dir: &Path, names: &[&str]) -> (UiState, Vec<String>) {
    let mut app = crate::tests::app();
    let mut paths = Vec::new();
    for name in names {
        app.run("session.new", json!({"name": name})).unwrap();
        let path = dir.join(format!("{name}.transit")).to_string_lossy().into_owned();
        app.run("session.save_as", json!({"path": path, "replace": true})).unwrap();
        paths.push(path);
    }
    (UiState { reopen_last: true, ..app.ui.clone() }, paths)
}

/// A new launch with the preferences `ui` left.
fn launch(ui: UiState) -> StudioApp {
    let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
    app.ui = ui;
    app
}

fn status(app: &StudioApp) -> String {
    app.status.message().map(|m| m.text.clone()).unwrap_or_default()
}

#[test]
fn a_launch_that_names_no_file_reopens_the_most_recent_session() {
    let d = dir();
    let (ui, paths) = earlier_run(&d, &["Alpha", "Bravo"]);
    let mut app = launch(ui.clone());
    app.open_at_launch(&[], AsSet, None, |_| {});
    assert_eq!(app.engine.path.as_deref(), Some(paths[1].as_str()), "the most recent one");
    assert_eq!(app.engine.session().name, "Bravo");
    assert_eq!(status(&app), "Reopened “Bravo”.");
    assert!(!app.engine.is_dirty());
    // Negative control: with the option off nothing opens.
    let mut off = launch(UiState { reopen_last: false, ..ui });
    off.open_at_launch(&[], AsSet, None, |_| {});
    assert_eq!(off.engine.path, None);
    assert_eq!(status(&off), "");
}

#[test]
fn a_file_named_on_the_command_line_wins_and_a_demo_run_keeps_its_own_session() {
    let d = dir();
    let (ui, paths) = earlier_run(&d, &["Alpha", "Bravo"]);
    let mut app = launch(ui.clone());
    app.open_at_launch(std::slice::from_ref(&paths[0]), AsSet, None, |_| {});
    assert_eq!(app.engine.path.as_deref(), Some(paths[0].as_str()));
    let mut demo = launch(ui);
    demo.open_at_launch(&[], Off, None, |_| {});
    assert_eq!(demo.engine.path, None, "--demo starts with the demo session");
}

#[test]
fn a_last_session_that_is_gone_is_said_and_stays_in_the_list() {
    let d = dir();
    let (ui, paths) = earlier_run(&d, &["Alpha", "Bravo"]);
    std::fs::remove_file(&paths[1]).unwrap();
    let mut app = launch(ui.clone());
    app.open_at_launch(&[], AsSet, Some("The graphics fell back.".into()), |_| {});
    assert_eq!(app.engine.path, None, "nothing else opens in its place");
    let said = status(&app);
    assert!(said.starts_with("The graphics fell back. The last session, “Bravo”, is not there: "), "{said}");
    assert!(said.ends_with("Bravo.transit"), "{said}");
    assert_eq!(app.ui.recent_files, ui.recent_files, "a drive that is not mounted comes back: the entry stays");
}

#[test]
fn work_an_earlier_run_left_to_recover_comes_first() {
    let d = dir();
    let (ui, paths) = earlier_run(&d, &["Alpha"]);
    let last = std::path::absolute(&paths[0]).unwrap();
    assert_eq!(launch_open(&ui, &[], AsSet, true, |_| true), LaunchOpen::HeldForRecovery(last.clone()));
    assert_eq!(launch_open(&ui, &[], AsSet, false, |_| true), LaunchOpen::Session(last.clone()));
    assert_eq!(launch_open(&ui, &[], AsSet, false, |_| false), LaunchOpen::Missing(last));
    assert_eq!(launch_open(&ui, &["x.wav".into()], AsSet, true, |_| true), LaunchOpen::Nothing, "a named file wins");
    assert_eq!(launch_open(&UiState::default(), &[], AsSet, false, |_| true), LaunchOpen::Nothing, "nothing opened before");
    let mut app = launch(ui);
    app.leftovers.push(transit_engine::autosave::Leftover {
        dir: d.join("left"),
        name: "Alpha".into(),
        origin: Some(paths[0].clone()),
        saved: std::time::SystemTime::now(),
        recording: false,
        midi_journal: None,
        midi_placed: false,
        pass_id: None,
    });
    app.open_at_launch(&[], AsSet, None, |_| {});
    assert_eq!(app.engine.path, None);
    assert_eq!(status(&app), "“Alpha” was not reopened: recover or discard the unsaved work first.");
}

#[test]
fn the_option_is_a_command_and_an_options_menu_row_and_is_off_until_it_is_turned_on() {
    let mut r = crate::middle_c_tests::Rig::new();
    assert!(!r.app.ui.reopen_last, "off for a new user");
    assert_eq!(r.app.run("options.reopen_last", json!({})).unwrap(), json!({"value": true}), "without value it flips");
    assert_eq!(r.app.run("options.reopen_last", json!({"value": true})).unwrap(), json!({"value": true}));
    assert!(r.app.run("options.reopen_last", json!({"value": "yes"})).is_err());
    assert!(r.app.ui.reopen_last, "a refused value changes nothing");
    assert!(!r.app.engine.is_dirty(), "never a session edit");
    assert!(r.app.engine.execute("options.reopen_last", &json!({})).is_err(), "the engine alone has no preferences");
    let item = |r: &crate::middle_c_tests::Rig, label: &str| r.app.arrange.bar_menu.iter().find(|m| m.label == label).map(|m| m.rect);
    let options = item(&r, "Options").unwrap();
    r.click(options);
    let row = item(&r, "Reopen Last Session on Launch").expect("the Options menu row");
    r.click(row);
    assert!(!r.app.ui.reopen_last, "the row runs the command");
    let older: UiState = serde_json::from_value(json!({"recent_files": []})).unwrap();
    assert!(!older.reopen_last, "and for one with preferences from before it");
}

/// The preferences as `flush` wrote them to disk, which is what the next launch reads when this
/// one dies opening the session.
fn launch_flushed(ui: UiState) -> (StudioApp, Option<UiState>) {
    let mut app = launch(ui);
    let mut written = None;
    app.open_at_launch(&[], AsSet, None, |ui| written = Some(ui.clone()));
    (app, written)
}

#[test]
fn a_launch_does_not_reopen_a_session_the_previous_launch_did_not_finish_opening() {
    let d = dir();
    let (ui, paths) = earlier_run(&d, &["Alpha", "Bravo"]);
    let (app, on_disk) = launch_flushed(ui.clone());
    assert_eq!(app.engine.path.as_deref(), Some(paths[1].as_str()));
    let on_disk = on_disk.expect("written before the open starts");
    assert_eq!(on_disk.reopening.as_deref(), Some(std::path::absolute(&paths[1]).unwrap().as_path()));
    // That launch died opening it (a plug-in that crashes while loading): the next one reads the
    // file as it was left and does not open it again.
    let (next, _) = launch_flushed(on_disk.clone());
    assert_eq!(next.engine.path, None, "not reopened");
    assert_eq!(status(&next), "“Bravo” was not reopened: the previous launch did not finish opening it. File > Open Recent opens it.");
    assert_eq!(next.ui.recent_files, ui.recent_files, "still listed");
    assert!(next.ui.reopening.is_some(), "and still held, until it has been open a while");
    // A guard for another file (the list moved on) does not hold this one.
    let moved_on = UiState { reopening: Some(d.join("Alpha.transit")), ..on_disk };
    assert_eq!(launch_flushed(moved_on).0.engine.path.as_deref(), Some(paths[1].as_str()));
}

#[test]
fn the_guard_clears_once_the_session_has_stayed_open_or_transit_quits() {
    let d = dir();
    let (ui, paths) = earlier_run(&d, &["Alpha"]);
    let mut r = crate::middle_c_tests::Rig::with(launch(ui.clone()));
    r.app.open_at_launch(&[], AsSet, None, |_| {});
    r.frames(3);
    assert!(r.app.ui.reopening.is_some(), "held while it settles");
    r.t += crate::recent::REOPEN_SETTLE_SECS;
    r.frames(2);
    assert_eq!(r.app.ui.reopening, None, "open long enough: the launch finished");
    assert_eq!(r.app.engine.path.as_deref(), Some(paths[0].as_str()));
    // A quit before that clears it too: the process did not die.
    let mut q = crate::middle_c_tests::Rig::with(launch(ui));
    q.app.open_at_launch(&[], AsSet, None, |_| {});
    q.frames(2);
    assert!(q.app.ui.reopening.is_some());
    q.app.quit_requested = true;
    q.frames(1);
    assert_eq!(q.app.ui.reopening, None);
}

#[test]
fn a_failed_reopen_says_why_and_not_that_it_reopened() {
    let d = dir();
    let (ui, paths) = earlier_run(&d, &["Alpha"]);
    std::fs::write(&paths[0], b"not a session").unwrap();
    let mut app = launch(ui);
    app.open_at_launch(&[], AsSet, None, |_| {});
    assert_eq!(app.engine.path, None);
    let said = status(&app);
    assert!(!said.contains("Reopened"), "{said}");
    assert!(!said.is_empty(), "the open's own reason is said");
    assert_eq!(app.ui.reopening, None, "it failed without taking the process down");
}

#[test]
fn shift_held_at_launch_skips_the_reopen_once() {
    let d = dir();
    let (ui, paths) = earlier_run(&d, &["Alpha"]);
    let last = std::path::absolute(&paths[0]).unwrap();
    assert_eq!(launch_open(&ui, &[], Skipped, false, |_| true), LaunchOpen::Skipped(last));
    let mut app = launch(ui.clone());
    app.open_at_launch(&[], Skipped, None, |_| {});
    assert_eq!(app.engine.path, None);
    assert_eq!(status(&app), "Shift was held at launch: “Alpha” was not reopened.");
    assert!(app.ui.reopen_last, "the option stays on");
    assert_eq!(app.ui.reopening, None);
}

/// Two running copies with one session would save over each other: the second starts empty.
#[test]
fn a_session_open_in_another_running_copy_is_not_reopened() {
    let d = dir();
    let (ui, paths) = earlier_run(&d, &["Alpha", "Bravo"]);
    let copy = |ui: &UiState| {
        let mut app = launch(ui.clone());
        app.autosave_dir = Some(d.join("settings").join("Autosave"));
        crate::middle_c_tests::Rig::with(app)
    };
    // Started at the same moment: neither has drawn a frame yet.
    let (mut first, mut second) = (copy(&ui), copy(&ui));
    first.app.open_at_launch(&[], AsSet, None, |_| {});
    second.app.open_at_launch(&[], AsSet, None, |_| {});
    assert_eq!(first.app.engine.path.as_deref(), Some(paths[1].as_str()));
    assert_eq!(second.app.engine.path, None, "it opens empty");
    assert_eq!(status(&second.app), "“Bravo” was not reopened: it is open in another transit window.");
    assert_eq!(second.app.ui.reopening, None);
    // One opened by hand counts too, once a frame has passed; and the one it replaced is free again.
    first.app.run("session.open", json!({"path": paths[0]})).unwrap();
    first.frames(2);
    let mut third = copy(&ui);
    third.app.open_at_launch(&[], AsSet, None, |_| {});
    assert_eq!(third.app.engine.path.as_deref(), Some(paths[1].as_str()));
    drop((first, third));
    let mut later = copy(&ui);
    later.app.open_at_launch(&[], AsSet, None, |_| {});
    assert_eq!(later.app.engine.path.as_deref(), Some(paths[1].as_str()), "nothing is left of a copy that is gone");
}

/// Reopened is opened: an External Instrument's return wants its input in both, and the menu says so.
#[test]
fn a_reopened_session_wants_the_input_that_opening_it_by_hand_wants() {
    let d = dir();
    let path = d.join("Synth.transit").to_string_lossy().into_owned();
    let mut app = crate::tests::app();
    let r = app.run("track.new", json!({"kind": "instrument", "name": "Hardware"})).unwrap();
    let id = transit_model::TrackId(r["tracks"][0].as_u64().unwrap());
    app.engine.session_mut().track_mut(id).unwrap().instrument = Some(transit_model::Insert::external("In 1"));
    app.run("session.save_as", json!({"path": path})).unwrap();
    let ui = UiState { reopen_last: true, ..app.ui.clone() };
    let mut by_hand = launch(ui.clone());
    by_hand.run("session.open", json!({"path": path})).unwrap();
    let mut reopened = launch(ui);
    reopened.open_at_launch(&[], AsSet, None, |_| {});
    assert_eq!(reopened.engine.path.as_deref(), Some(path.as_str()));
    assert!(by_hand.engine.session().needs_live_input());
    assert!(reopened.engine.session().needs_live_input());
    assert_eq!(reopened.engine.session().to_json().unwrap(), by_hand.engine.session().to_json().unwrap());
    let mut r = crate::middle_c_tests::Rig::new();
    let options = r.app.arrange.bar_menu.iter().find(|m| m.label == "Options").map(|m| m.rect).unwrap();
    r.click(options);
    let shapes = crate::tests::frame_shapes(&mut r.app, &r.ctx, &mut r.t);
    assert!(!crate::tests::text_inks(&shapes, crate::recent::REOPEN_NOTE).is_empty(), "right under the option");
}
