//! Options > Reopen Last Session on Launch: a launch that names no file opens the most recent
//! session; a named file wins; a missing file and work left to recover are said, and nothing
//! else opens.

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
    (app.ui.clone(), paths)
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
    assert!(ui.reopen_last, "on by default");
    let mut app = launch(ui.clone());
    app.open_at_launch(&[], true, None);
    assert_eq!(app.engine.path.as_deref(), Some(paths[1].as_str()), "the most recent one");
    assert_eq!(app.engine.session().name, "Bravo");
    assert_eq!(status(&app), "Reopened “Bravo”.");
    assert!(!app.engine.is_dirty());
    // Negative control: with the option off nothing opens.
    let mut off = launch(UiState { reopen_last: false, ..ui });
    off.open_at_launch(&[], true, None);
    assert_eq!(off.engine.path, None);
    assert_eq!(status(&off), "");
}

#[test]
fn a_file_named_on_the_command_line_wins_and_a_demo_run_keeps_its_own_session() {
    let d = dir();
    let (ui, paths) = earlier_run(&d, &["Alpha", "Bravo"]);
    let mut app = launch(ui.clone());
    app.open_at_launch(std::slice::from_ref(&paths[0]), true, None);
    assert_eq!(app.engine.path.as_deref(), Some(paths[0].as_str()));
    let mut demo = launch(ui);
    demo.open_at_launch(&[], false, None);
    assert_eq!(demo.engine.path, None, "--demo starts with the demo session");
}

#[test]
fn a_last_session_that_is_gone_is_said_and_stays_in_the_list() {
    let d = dir();
    let (ui, paths) = earlier_run(&d, &["Alpha", "Bravo"]);
    std::fs::remove_file(&paths[1]).unwrap();
    let mut app = launch(ui.clone());
    app.open_at_launch(&[], true, Some("The graphics fell back.".into()));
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
    assert_eq!(launch_open(&ui, &[], true, true, |_| true), LaunchOpen::HeldForRecovery(last.clone()));
    assert_eq!(launch_open(&ui, &[], true, false, |_| true), LaunchOpen::Session(last.clone()));
    assert_eq!(launch_open(&ui, &[], true, false, |_| false), LaunchOpen::Missing(last));
    assert_eq!(launch_open(&ui, &["x.wav".into()], true, true, |_| true), LaunchOpen::Nothing, "a named file wins");
    assert_eq!(launch_open(&UiState::default(), &[], true, false, |_| true), LaunchOpen::Nothing, "nothing opened before");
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
    app.open_at_launch(&[], true, None);
    assert_eq!(app.engine.path, None);
    assert_eq!(status(&app), "“Alpha” was not reopened: recover or discard the unsaved work first.");
}

#[test]
fn the_option_is_a_command_and_an_options_menu_row_and_reads_on_from_an_older_file() {
    let mut r = crate::middle_c_tests::Rig::new();
    assert_eq!(r.app.run("options.reopen_last", json!({})).unwrap(), json!({"value": false}), "without value it flips");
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
    assert!(older.reopen_last, "a file from before the option reads on");
}
