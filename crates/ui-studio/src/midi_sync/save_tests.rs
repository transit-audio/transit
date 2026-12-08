#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! A successful sync change is saved at once (ADR 0043 amendment 2026-12-07 (2), item 4: "a
//! successful change saves `ui.json`"; review r1, must-fix 1). Every assertion reads the settings
//! FILE, never the serialized state: the change is in the file when the command returns, so an
//! abrupt end before the preference checkpoint cannot revert it; unknown fields inside
//! `midi_sync` and its entries survive (the checkpoint's merge rules, shared); the last known key
//! cleared removes it; other writers of the file interleave without losing either write; and a
//! failed save is the command's error, with nothing changed.
use super::tests::{port, world};
use super::*;
use crate::Services;

/// A settings folder holding `ui_json` as its `ui.json`, and an app restored from it (as the host
/// loads it) whose settings folder it is. No Player: the commands run on the stored entries.
fn restored(ui_json: &Value) -> (StudioApp, transit_test_support::TestDir) {
    let dir = transit_test_support::TestDir::created("sync-save");
    std::fs::write(dir.join("ui.json"), serde_json::to_vec_pretty(ui_json).unwrap()).unwrap();
    let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
    app.ui = reload(&dir);
    app.autosave_dir = Some(dir.join("Autosave"));
    app.midi_sync.world = Some(world(&["Drum", "Pads"], Read::NoPlayer));
    (app, dir)
}

/// The settings file as the next launch reads it.
fn reload(dir: &transit_test_support::TestDir) -> crate::UiState {
    crate::prefs_merge::decode_ui(file(dir)).unwrap()
}

fn file(dir: &transit_test_support::TestDir) -> Value {
    serde_json::from_slice(&std::fs::read(dir.join("ui.json")).unwrap()).unwrap()
}

fn drum() -> Value {
    json!({"backend": "fake", "name": "Drum"})
}

/// The review's reproduction: Transport saved on, switched off through the command, then the
/// process ends abruptly (the app dropped, no checkpoint, no shutdown save). The next launch reads
/// Transport off.
#[test]
fn a_switch_off_survives_an_abrupt_end_before_the_checkpoint() {
    let (mut app, dir) = restored(&json!({"midi_sync": {"outputs": [{"port": drum(), "transport": true}]}}));
    assert!(app.ui.midi_sync.output(&port("Drum")).is_some_and(|o| o.transport), "restored on");
    app.run("midi.sync_output", json!({"port": drum(), "transport": false})).unwrap();
    drop(app);
    let next = reload(&dir);
    assert!(next.midi_sync.output(&port("Drum")).is_none_or(|o| !o.transport), "the next launch reads Transport off: {:?}", next.midi_sync);
}

/// A successful change is in the file when the command returns: the entry as the transaction left
/// it, every other key untouched.
#[test]
fn a_successful_change_is_in_the_file_when_the_command_returns() {
    let (mut app, dir) = restored(&json!({"middle_c": "c4", "midi_sync": {"outputs": [{"port": drum(), "transport": true}]}}));
    let before = file(&dir);
    app.run("midi.sync_output", json!({"port": {"backend": "fake", "name": "Pads"}, "transport": true, "delay_ms": 12.5})).unwrap();
    let after = file(&dir);
    let outputs = after["midi_sync"]["outputs"].as_array().unwrap();
    assert_eq!(outputs.len(), 2, "{after}");
    assert_eq!(
        (outputs[1]["port"]["name"].clone(), outputs[1]["transport"].clone(), outputs[1]["output_delay_ms"].clone()),
        (json!("Pads"), json!(true), json!(12.5))
    );
    // The other entry reads back as it was (written in full, as the checkpoint writes an entry).
    assert_eq!((outputs[0]["port"].clone(), outputs[0]["transport"].clone()), (before["midi_sync"]["outputs"][0]["port"].clone(), json!(true)));
    assert_eq!(reload(&dir).midi_sync.outputs[0], app.ui.midi_sync.outputs[0]);
    let mut rest = after.clone();
    rest.as_object_mut().unwrap().remove("midi_sync");
    let mut was = before;
    was.as_object_mut().unwrap().remove("midi_sync");
    assert_eq!(rest, was, "no other key changed");
}

/// Unknown fields inside `midi_sync` and inside its entries survive a sync change (a newer
/// build's fields, installment 1b ruling 7), and so does an explicit `null` following.
#[test]
fn unknown_nested_fields_survive_a_sync_change() {
    let (mut app, dir) = restored(&json!({"midi_sync": {
        "outputs": [{"port": {"backend": "fake", "name": "Drum", "future_port_field": 1}, "transport": true, "future_entry_field": "x"}],
        "following": null,
        "future_setting": {"nested": [1, 2]},
    }}));
    app.run("midi.sync_output", json!({"port": drum(), "delay_ms": -3.0})).unwrap();
    let saved = file(&dir)["midi_sync"].clone();
    assert_eq!(saved["future_setting"], json!({"nested": [1, 2]}), "{saved}");
    assert_eq!(saved["outputs"][0]["future_entry_field"], json!("x"), "{saved}");
    assert_eq!(saved["outputs"][0]["port"]["future_port_field"], json!(1), "{saved}");
    assert_eq!(saved["outputs"][0]["output_delay_ms"], json!(-3.0));
    assert!(saved.as_object().unwrap().contains_key("following") && saved["following"].is_null(), "an explicit null following is kept: {saved}");
}

/// Clearing: the last known value back at its default removes its key (the omitted-when-default
/// rule), keeping what this build does not know; with nothing left the container goes.
#[test]
fn clearing_the_last_known_value_removes_its_key_and_keeps_unknown_fields() {
    let (mut app, dir) = restored(&json!({"midi_sync": {"outputs": [{"port": drum(), "transport": true}], "future_setting": 7}}));
    app.run("midi.sync_output", json!({"port": drum(), "transport": false})).unwrap();
    assert_eq!(file(&dir)["midi_sync"], json!({"future_setting": 7}), "known keys go, the unknown sibling stays");
    let (mut app, dir) = restored(&json!({"middle_c": "c4", "midi_sync": {"outputs": [{"port": drum(), "transport": true}]}}));
    app.run("midi.sync_output", json!({"port": drum(), "transport": false})).unwrap();
    let saved = file(&dir);
    assert!(saved.get("midi_sync").is_none(), "an emptied container goes: {saved}");
    assert_eq!(saved["middle_c"], json!("c4"));
    // A stored request cleared with `mode: "off"` takes its following with it.
    let (mut app, dir) =
        restored(&json!({"midi_sync": {"inputs": [{"port": {"backend": "fake", "name": "Keys"}, "mode": "transport"}], "following": "transport"}}));
    app.run("midi.sync_input", json!({"port": {"backend": "fake", "name": "Keys"}, "mode": "off"})).unwrap();
    assert!(file(&dir).get("midi_sync").is_none(), "{}", file(&dir));
}

/// Other writers of the file interleave with sync saves and neither loses the other's write: an
/// immediate writer of another key (Middle C's), and a value another process changed on disk.
#[test]
fn interleaved_settings_writes_keep_each_other() {
    let (mut app, dir) = restored(&json!({"middle_c": "c3", "recent_files": []}));
    app.run("midi.sync_output", json!({"port": drum(), "transport": true})).unwrap();
    app.ui.middle_c = transit_midi::MiddleC::C4;
    crate::prefs_file::merge_keys(&dir.join("ui.json"), &app.ui, "middle_c", vec![("middle_c", json!(app.ui.middle_c))]).unwrap();
    // Another process wrote a key this app holds an older value of.
    let mut raw = file(&dir);
    raw["recent_files"] = json!([{"path": "elsewhere.transit"}]);
    std::fs::write(dir.join("ui.json"), serde_json::to_vec_pretty(&raw).unwrap()).unwrap();
    app.run("midi.sync_output", json!({"port": {"backend": "fake", "name": "Pads"}, "transport": true})).unwrap();
    let saved = file(&dir);
    assert_eq!(saved["middle_c"], json!(app.ui.middle_c), "the other writer's key is kept");
    assert_eq!(saved["recent_files"], json!([{"path": "elsewhere.transit"}]), "a key this save does not own is never written back from memory");
    let names: Vec<_> = saved["midi_sync"]["outputs"].as_array().unwrap().iter().map(|o| o["port"]["name"].clone()).collect();
    assert_eq!(names, [json!("Drum"), json!("Pads")], "both sync changes are in the file");
}

/// A failed save: the command's error says nothing was changed, the change is rolled back in
/// memory (so nothing reaches the output worker or a later checkpoint), and the row shows the
/// command's words in its error line.
#[test]
fn a_failed_save_is_the_commands_error_and_changes_nothing() {
    let (mut app, dir) = restored(&json!({"midi_sync": {"outputs": [{"port": drum(), "transport": true}]}}));
    let stored = app.ui.midi_sync.clone();
    // The file cannot be replaced: a folder stands where `ui.json` is.
    std::fs::remove_file(dir.join("ui.json")).unwrap();
    std::fs::create_dir(dir.join("ui.json")).unwrap();
    let error = app.run("midi.sync_output", json!({"port": drum(), "transport": false})).unwrap_err();
    assert!(error.starts_with(SAVE_FAILED), "{error}");
    assert_eq!(app.ui.midi_sync, stored, "rolled back: Transport stays on, as the file says");
    assert!(app.served_sync_outputs(&app.sync_world()).unwrap().iter().any(|o| o.port.name == "Drum"), "the worker keeps serving it");
    assert!(app.midi_sync.error.is_none(), "the command alone sets no row error");
    crate::midi_sync::rows::run_output_change(&mut app, json!({"port": drum(), "transport": false}));
    assert_eq!(app.midi_sync.error.as_deref(), Some(error.as_str()), "the row's error line, in the command's words");
}

/// Settings padded by a preserved unknown string so that a delay change to 500 ms writes
/// `after_len` bytes (the entry's `1.0` grows to `500.0`; the padding does not change what the
/// change adds). Returns the app, its folder and the file's length before the change.
fn padded_to(after_len: usize) -> (StudioApp, transit_test_support::TestDir, usize) {
    let body = |pad: usize| json!({"pad": "x".repeat(pad), "midi_sync": {"outputs": [{"port": drum(), "transport": true, "output_delay_ms": 1.0}]}});
    let change = json!({"port": drum(), "delay_ms": 500.0});
    let (mut probe, dir) = restored(&body(0));
    let before = std::fs::metadata(dir.join("ui.json")).unwrap().len() as usize;
    probe.run("midi.sync_output", change).unwrap();
    let growth = std::fs::metadata(dir.join("ui.json")).unwrap().len() as usize - before;
    assert!(growth >= 1, "the change must lengthen the file");
    let (app, dir) = restored(&body(after_len - before - growth));
    let len = std::fs::metadata(dir.join("ui.json")).unwrap().len() as usize;
    (app, dir, len)
}

/// Review r2, must-fix: a save whose output the app would refuse to read (over the reader's 4 MiB
/// limit) is the command's error, like any failed save: the file stays byte for byte as it was
/// (still loadable), memory is unchanged, and no temporary file is left.
#[test]
fn a_save_that_crosses_the_size_limit_fails_and_leaves_the_file_alone() {
    let limit = crate::prefs_merge::MAX_UI_BYTES as usize;
    let (mut app, dir, len) = padded_to(limit + 1);
    assert!(len <= limit, "the stored file is loadable: {len}");
    let bytes = std::fs::read(dir.join("ui.json")).unwrap();
    let stored = app.ui.midi_sync.clone();
    let error = app.run("midi.sync_output", json!({"port": drum(), "delay_ms": 500.0})).unwrap_err();
    assert_eq!(error, format!("{SAVE_FAILED}: Settings file exceeds the 4 MiB limit"));
    assert_eq!(std::fs::read(dir.join("ui.json")).unwrap(), bytes, "the file is byte for byte as it was");
    assert_eq!(app.ui.midi_sync, stored, "memory is unchanged");
    let names: Vec<_> = std::fs::read_dir(&*dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert!(names.iter().all(|n| !n.to_string_lossy().ends_with(".tmp")), "no temporary file is left: {names:?}");
}

/// The limit is inclusive, as the reader's is: a save writing exactly 4 MiB succeeds.
#[test]
fn a_save_that_writes_exactly_the_limit_succeeds() {
    let limit = crate::prefs_merge::MAX_UI_BYTES as usize;
    let (mut app, dir, _) = padded_to(limit);
    app.run("midi.sync_output", json!({"port": drum(), "delay_ms": 500.0})).unwrap();
    assert_eq!(std::fs::metadata(dir.join("ui.json")).unwrap().len() as usize, limit);
}
