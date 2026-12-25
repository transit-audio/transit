//! A meter change corrected on open (#877) reaches the status line, whatever else the open says.

use serde_json::{Value, json};
use transit_engine::Engine;
use transit_model::Session;
use transit_ui_studio::{Services, StudioApp};

const SAID: &str = "Meter change moved to a bar line: 3/4 from bar 2, beat 2 to the start of bar 2. \
                    A meter change starts on a bar line, and each bar line holds one.";

/// `session` (a session file's text) with 3/4 at beat 2 of bar 2.
fn off_bar(session: &str) -> String {
    let mut v: Value = serde_json::from_str(session).unwrap();
    v["tempo"]["meters"] = json!([{"tick": 0, "numerator": 4, "denominator": 4}, {"tick": 4800, "numerator": 3, "denominator": 4}]);
    v.to_string()
}

fn app() -> StudioApp {
    StudioApp::new(Engine::default(), None, Services::default())
}

#[test]
fn opening_and_reverting_say_the_corrected_change_in_the_status_line() {
    let dir = transit_test_support::TestDir::new("off-bar-meters-ui");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Song.transit").to_string_lossy().into_owned();
    std::fs::write(&path, off_bar(&Session::default().to_json().unwrap())).unwrap();
    let mut app = app();
    app.run("session.open", json!({"path": path})).unwrap();
    assert_eq!(app.status.shown(), SAID);
    app.status.set("Something else");
    app.run("session.revert", json!({})).unwrap();
    assert_eq!(app.status.shown(), SAID, "the file still holds the change, so it is corrected again");
    // Saved, it is on its bar line in the file, and opening says nothing of it.
    app.run("session.save", json!({})).unwrap();
    app.status.set("Something else");
    app.run("session.open", json!({"path": path})).unwrap();
    assert_eq!(app.status.shown(), "Something else");
}

/// The takes migration has its own line: neither hides the other.
#[test]
fn the_correction_and_the_takes_migration_are_both_said() {
    let dir = transit_test_support::TestDir::new("off-bar-meters-takes");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Song.transit").to_string_lossy().into_owned();
    let old = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../model/tests/corpus/v0.5.1-pre-take-lanes.transit");
    std::fs::write(&path, off_bar(&std::fs::read_to_string(old).unwrap())).unwrap();
    let mut app = app();
    app.run("session.open", json!({"path": path})).unwrap();
    assert_eq!(app.status.shown(), format!("{SAID} 2 tracks recorded with an earlier build now show their laps as takes"));
}

#[test]
fn a_recovery_says_the_corrected_change_after_its_own_line() {
    let dir = transit_test_support::TestDir::new("off-bar-meters-recovery-ui");
    let root = dir.join("Autosave");
    let mut made = Engine::default();
    made.execute("track.new", &json!({"kind": "audio"})).unwrap();
    let writer = transit_engine::autosave::Autosaver::new(root.clone());
    writer.write(made.session_arc(), None, None);
    drop(writer);
    let left = transit_engine::autosave::leftovers(&root).remove(0);
    let file = std::fs::read_dir(&left.dir).unwrap().flatten().map(|f| f.path()).find(|p| p.extension().is_some_and(|x| x == "transit")).unwrap();
    std::fs::write(&file, off_bar(&made.session().to_json().unwrap())).unwrap();
    let mut app = app();
    app.recover(&left);
    assert_eq!(app.status.shown(), format!("Recovered “{}”. Save it to keep the changes. {SAID}", left.name));
}
