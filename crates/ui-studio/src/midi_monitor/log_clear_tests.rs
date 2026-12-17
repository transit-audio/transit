#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Logs are kept until the user deletes them (#805): nothing prunes, Show in folder always works,
//! and Clear old logs deletes only the Monitor's own files, after a confirmation.
use super::log_clear::*;
use super::log_file::{DIR, size_text};
use super::log_file_tests::{app_in, frames, logs, read};
use super::tests::{centre, click};
use crate::StudioApp;
use serde_json::json;
use std::path::{Path, PathBuf};
use transit_test_support::TestDir;

const A: &str = "midi-monitor-20200101-000000.log";
const B: &str = "midi-monitor-20200102-000000.log";
const C: &str = "midi-monitor-20200102-000000-2.log";

/// Seeds the logs folder: three Monitor logs (10, 2048 and 1 MiB bytes) and things a clear must
/// never touch. Returns the folder.
fn seed(dir: &Path) -> PathBuf {
    let logs = dir.join(DIR);
    std::fs::create_dir_all(&logs).unwrap();
    for (name, size) in [(A, 10), (B, 2048), (C, 1 << 20)] {
        std::fs::write(logs.join(name), vec![b'm'; size]).unwrap();
    }
    for name in ["transit.log", "transit.1.log", "midi-monitor-.log", "midi-monitor-x.txt", "notes.log", "xmidi-monitor-y.log", "Midi-Monitor-z.txt"]
    {
        std::fs::write(logs.join(name), format!("keep {name}")).unwrap();
    }
    std::fs::create_dir(logs.join("midi-monitor-folder.log")).unwrap();
    logs
}

fn names(dir: &Path) -> Vec<String> {
    let mut n: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    n.sort();
    n
}

const KEPT: [&str; 8] = [
    "Midi-Monitor-z.txt",
    "midi-monitor-.log",
    "midi-monitor-folder.log",
    "midi-monitor-x.txt",
    "notes.log",
    "transit.1.log",
    "transit.log",
    "xmidi-monitor-y.log",
];

/// The Monitor open with the folder counted, ready to click.
fn open_monitor(app: &mut StudioApp, ctx: &egui::Context, from: f64) {
    app.ui.midi_monitor.open = true;
    frames(ctx, app, from);
}

fn press(app: &mut StudioApp, rect: [f32; 4]) {
    click(app, centre(rect));
}

fn modal(ctx: &egui::Context) -> crate::chrome::ModalLayout {
    crate::chrome::modal_layout(ctx, egui::Id::new("clear_monitor_logs")).expect("the question was drawn")
}

#[test]
fn the_pattern_takes_the_monitors_own_names_only() {
    for name in [A, B, C, "midi-monitor-x.log"] {
        assert!(is_monitor_log(name), "{name}");
    }
    for name in [
        "transit.log",
        "transit.1.log",
        "midi-monitor-.log",
        "midi-monitor-x.txt",
        "notes.log",
        "xmidi-monitor-y.log",
        "midi-monitor-log",
        "midi-monitor.log",
    ] {
        assert!(!is_monitor_log(name), "{name}");
    }
    assert_eq!(count_text(1, 1536), "1 file, 1.5 KB");
    assert_eq!(count_text(3, 1_050_634), "3 files, 1.0 MB");
}

#[test]
fn starting_a_log_never_deletes_or_truncates_an_existing_file() {
    let dir = TestDir::created("midi-log-keep");
    let folder = seed(&dir);
    let before: Vec<(String, Vec<u8>)> =
        names(&folder).into_iter().filter(|n| folder.join(n).is_file()).map(|n| (n.clone(), std::fs::read(folder.join(&n)).unwrap())).collect();
    let mut app = app_in(&dir);
    for _ in 0..2 {
        app.start_monitor_log();
        app.midi_monitor.ingest(&super::log_file_tests::event(super::Dir::In, 0x90, 60, 100), None, None, false);
        app.stop_monitor_log("turned off");
    }
    for (name, bytes) in &before {
        assert_eq!(&std::fs::read(folder.join(name)).unwrap_or_else(|e| panic!("{name} is gone: {e}")), bytes, "{name} is as it was");
    }
    assert!(folder.join("midi-monitor-folder.log").is_dir());
    assert_eq!(names(&folder).len(), before.len() + 1 + 2, "the old ones, the folder, and the two new logs");
}

#[test]
fn clear_deletes_only_the_monitors_own_logs_after_the_question_and_never_the_running_one() {
    let dir = TestDir::created("midi-log-clear");
    let folder = seed(&dir);
    let mut app = app_in(&dir);
    let ctx = egui::Context::default();
    app.start_monitor_log();
    let active = app.midi_monitor.log.as_ref().unwrap().path().to_path_buf();
    open_monitor(&mut app, &ctx, 1.0);
    // Before the click the button says what it would delete: the three old logs, not the running one.
    let clear = app.midi_monitor.log_buttons.clone().unwrap().clear;
    assert!(clear.enabled);
    assert_eq!(clear.label, "Clear old logs\u{2026} (3 files, 1.0 MB)");
    press(&mut app, clear.rect);
    frames(&ctx, &mut app, 2.0);
    assert_eq!(names(&folder).len(), KEPT.len() + 3 + 1, "asking deletes nothing");
    let q = modal(&ctx);
    assert_eq!(
        q.detail_text.as_deref(),
        Some("3 files, 1.0 MB will be deleted from the logs folder. This cannot be undone. The log being written and transit.log are not touched.")
    );
    assert_eq!(q.buttons.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Cancel", "Delete Logs"]);
    let delete = q.buttons[1].rect;
    press(&mut app, delete);
    frames(&ctx, &mut app, 3.0);
    let mut left = names(&folder);
    let active_name = active.file_name().unwrap().to_string_lossy().into_owned();
    assert!(left.contains(&active_name), "the running log survives");
    left.retain(|n| *n != active_name);
    assert_eq!(left, KEPT, "only the three old logs went");
    app.midi_monitor.log.as_ref().unwrap().settle();
    app.stop_monitor_log("turned off");
    assert!(read(&active).contains("-- End of log (turned off)."), "and it was still being written");
    let (text, severity) = app.midi_monitor.log_note.clone().unwrap();
    assert_eq!((text.as_str(), severity), ("Deleted 3 old MIDI Monitor logs (1.0 MB).", None));
    assert_eq!(app.status.last_text(), "Deleted 3 old MIDI Monitor logs (1.0 MB).");
}

#[test]
fn cancel_and_escape_delete_nothing() {
    let dir = TestDir::created("midi-log-cancel");
    let folder = seed(&dir);
    let all = names(&folder);
    let mut app = app_in(&dir);
    let ctx = egui::Context::default();
    open_monitor(&mut app, &ctx, 1.0);
    for round in 0..2 {
        let clear = app.midi_monitor.log_buttons.clone().unwrap().clear;
        press(&mut app, clear.rect);
        frames(&ctx, &mut app, 10.0 * f64::from(round) + 2.0);
        assert!(app.midi_monitor.clear_plan.is_some(), "the question is open");
        if round == 0 {
            let cancel = modal(&ctx).buttons[0].rect;
            press(&mut app, cancel);
        } else {
            let (req, _rx) = crate::ControlRequest::new("ui.key", json!({"key": "Escape"}));
            let _ = crate::control::handle_for_test(&mut app, &egui::Context::default(), &req);
        }
        frames(&ctx, &mut app, 10.0 * f64::from(round) + 5.0);
        assert!(app.midi_monitor.clear_plan.is_none(), "round {round}: the question closed");
        assert_eq!(names(&folder), all, "round {round}: nothing was deleted");
        assert!(app.midi_monitor.log_note.is_none());
    }
}

#[test]
fn a_file_that_cannot_be_deleted_is_reported_and_stays() {
    let dir = TestDir::created("midi-log-undeletable");
    let folder = seed(&dir);
    let mut app = app_in(&dir);
    app.midi_monitor.clear_fail = Some("20200102-000000.log".into());
    let ctx = egui::Context::default();
    open_monitor(&mut app, &ctx, 1.0);
    let clear = app.midi_monitor.log_buttons.clone().unwrap().clear;
    press(&mut app, clear.rect);
    frames(&ctx, &mut app, 2.0);
    let delete = modal(&ctx).buttons[1].rect;
    press(&mut app, delete);
    frames(&ctx, &mut app, 3.0);
    assert_eq!(
        names(&folder).iter().filter(|n| is_monitor_log(n) && folder.join(n).is_file()).collect::<Vec<_>>(),
        [B],
        "the one that could not go stays; the others went"
    );
    let (text, severity) = app.midi_monitor.log_note.clone().unwrap();
    assert_eq!(severity, Some(crate::chrome::Severity::Error));
    assert_eq!(text, format!("Deleted 2 of 3 old MIDI Monitor logs (1.0 MB). Could not delete: {B} (test: access denied)."));
    assert_eq!(app.status.last_text(), text);
}

#[test]
fn delete_with_checks_every_path_again_and_lists_each_failure() {
    let dir = TestDir::created("midi-log-delete-with");
    let folder = seed(&dir);
    let plan = vec![
        (folder.join(A), 10),
        (folder.join("transit.log"), 11), // handed in by mistake: never deleted
        (folder.join(B), 2048),           // the running one: never deleted
        (folder.join(C), 1 << 20),
    ];
    let out =
        delete_with(&plan, Some(&folder.join(B)), &|p| if p.ends_with(C) { Err(std::io::Error::other("busy")) } else { std::fs::remove_file(p) });
    assert_eq!((out.deleted, out.bytes), (1, 10));
    assert_eq!(out.failed, [(C.to_owned(), "busy".to_owned())]);
    assert!(folder.join("transit.log").is_file() && folder.join(B).is_file() && folder.join(C).is_file() && !folder.join(A).exists());
    assert_eq!(result_text(3, &Outcome::default()).0, "Deleted 0 old MIDI Monitor logs (0 B).");
}

#[test]
fn show_in_folder_and_clear_are_there_with_or_without_a_log_and_only_a_missing_settings_folder_disables_them() {
    let dir = TestDir::created("midi-log-buttons");
    let mut app = app_in(&dir);
    let ctx = egui::Context::default();
    open_monitor(&mut app, &ctx, 1.0);
    let b = app.midi_monitor.log_buttons.clone().unwrap();
    assert!(b.show.enabled, "no log has ever been made, and Show in folder works");
    assert!(app.midi_monitor.log.is_none() && !dir.join(DIR).exists(), "the folder does not exist yet");
    assert!(!b.clear.enabled && b.clear.label == "Clear old logs\u{2026}", "nothing to clear: {b:?}");
    press(&mut app, b.show.rect);
    frames(&ctx, &mut app, 2.0);
    assert_eq!(app.midi_monitor.revealed.as_deref(), Some(dir.join(DIR).as_path()), "it opens the logs folder");
    assert!(dir.join(DIR).is_dir(), "made when it was absent");
    // While a log runs it shows that file.
    app.start_monitor_log();
    let path = app.midi_monitor.log.as_ref().unwrap().path().to_path_buf();
    frames(&ctx, &mut app, 3.0);
    let b = app.midi_monitor.log_buttons.clone().unwrap();
    assert!(b.show.enabled);
    press(&mut app, b.show.rect);
    frames(&ctx, &mut app, 4.0);
    assert_eq!(app.midi_monitor.revealed.as_deref(), Some(path.as_path()));
    // No settings folder: both are off.
    let mut bare = StudioApp::new(transit_engine::Engine::default(), None, crate::Services::default());
    let ctx = egui::Context::default();
    open_monitor(&mut bare, &ctx, 1.0);
    let b = bare.midi_monitor.log_buttons.clone().unwrap();
    assert!(!b.show.enabled && !b.clear.enabled, "{b:?}");
}

/// The texts as rendered at 1x, 1.5x and 2x: the button with and without its count, the question
/// and the result (the longest, with a failure), and the window stays whole.
#[test]
fn the_clear_button_the_question_and_the_result_read_whole_at_every_scale() {
    let layer = crate::layout_gate::window("MIDI Monitor");
    for zoom in [1.0_f32, 1.5, 2.0] {
        let dir = TestDir::created("midi-log-scales");
        let folder = seed(&dir);
        let mut app = app_in(&dir);
        let ctx = egui::Context::default();
        crate::layout_gate::watch(&ctx, layer);
        app.ui.ui_zoom = zoom;
        app.ui.midi_monitor.size = [0.0, 0.0];
        app.midi_monitor.clear_fail = Some("20200102-000000-2.log".into());
        open_monitor(&mut app, &ctx, 1.0);
        assert_eq!(ctx.pixels_per_point(), zoom);
        let clear = app.midi_monitor.log_buttons.clone().unwrap().clear;
        assert_eq!(clear.label, "Clear old logs\u{2026} (3 files, 1.0 MB)", "at {zoom}");
        assert!(clear.rect[2] - clear.rect[0] > 100.0, "{clear:?}");
        press(&mut app, clear.rect);
        frames(&ctx, &mut app, 2.0);
        let q = modal(&ctx);
        assert!(q.rect[2] - q.rect[0] > 300.0, "the question is a dialog at {zoom}: {:?}", q.rect);
        assert!(q.buttons.iter().all(|b| b.rect[2] > b.rect[0]));
        press(&mut app, q.buttons[1].rect);
        frames(&ctx, &mut app, 3.0);
        let (text, severity) = app.midi_monitor.log_note.clone().unwrap();
        assert!(text.starts_with("Deleted 2 of 3 old MIDI Monitor logs (") && text.contains(&format!("{C} (test: access denied)")), "{text}");
        assert_eq!(severity, Some(crate::chrome::Severity::Error));
        crate::layout_gate::assert_clean(&ctx, layer);
        // One old log left: its own count, and singular.
        let clear = app.midi_monitor.log_buttons.clone().unwrap().clear;
        assert_eq!(clear.label, format!("Clear old logs\u{2026} (1 file, {})", size_text(1 << 20)), "at {zoom}");
        assert_eq!(names(&folder).len(), KEPT.len() + 1);
    }
}

#[test]
fn the_count_leaves_out_the_running_log_and_takes_it_in_once_it_is_over() {
    let dir = TestDir::created("midi-log-count");
    let mut app = app_in(&dir);
    app.start_monitor_log();
    let ctx = egui::Context::default();
    open_monitor(&mut app, &ctx, 1.0);
    assert_eq!(app.midi_monitor.old_logs, Some((0, 0)), "the running log is not an old log");
    app.stop_monitor_log("turned off");
    frames(&ctx, &mut app, 2.0);
    assert_eq!(app.midi_monitor.old_logs.map(|c| c.0), Some(1), "once it is over it is an old one");
    assert_eq!(logs(&dir).len(), 1);
}
