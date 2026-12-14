#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::log_file::*;
use transit_test_support::TestDir;

pub(super) fn facts() -> Facts {
    Facts {
        version: "9.8.7".into(),
        build: "abc1234 2026-12-12".into(),
        os: "Test OS 1.2".into(),
        middle_c: "C3".into(),
        midi_backend: "test-backend".into(),
        ports: vec![
            PortFact { name: "Test Keys".into(), input: true, sync: "Transport".into(), delay_ms: 12.5 },
            PortFact { name: "Test Synth".into(), input: false, sync: "Clock, Transport".into(), delay_ms: -3.0 },
        ],
        audio: "48000 Hz, 256-sample buffer".into(),
        tempo: "123.0 BPM".into(),
        loop_range: "on, 2|1 to 6|1".into(),
        started: 1_700_000_000,
    }
}

pub(super) fn read(path: &std::path::Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn lines_of(text: &str) -> Vec<&str> {
    text.lines().filter(|l| l.starts_with("line ")).collect()
}

#[test]
fn utc_stamps_are_exact() {
    assert_eq!(stamp(0), "19700101-000000");
    assert_eq!(stamp(1_700_000_000), "20231114-221320");
    assert_eq!(utc_text(1_700_000_000), "2023-11-14 22:13:20 UTC");
    assert_eq!(stamp(951_782_400), "20000229-000000", "a leap day");
    assert_eq!(size_text(812), "812 B");
    assert_eq!(size_text(1536), "1.5 KB");
    assert_eq!(size_text(MAX_BYTES), "64.0 MB");
}

#[test]
fn a_run_writes_the_header_then_the_lines_then_a_footer() {
    let dir = TestDir::created("midi-log-run");
    let log = Logger::start(&dir, facts(), Options::default()).unwrap();
    for i in 0..3 {
        log.line(format!("line {i}"));
    }
    let path = log.path().to_path_buf();
    let status = log.finish("turned off");
    assert_eq!((status.lines, status.lost_total(), status.capped), (3, 0, false));
    assert_eq!(status.bytes, std::fs::metadata(&path).unwrap().len(), "the size shown is what the file holds");
    let text = read(&path);
    assert!(text.starts_with("transit MIDI Monitor log\n"), "{text}");
    assert_eq!(lines_of(&text), ["line 0", "line 1", "line 2"]);
    assert!(text.trim_end().ends_with("Lines written: 3. Events lost: 0 not queued, 0 dropped by the input ring, 0 by the output ring."), "{text}");
    assert!(text.contains("-- End of log (turned off)."), "{text}");
    let header_end = text.find("line 0").unwrap();
    assert!(text.find("Ports (2):").unwrap() < header_end, "the header comes first");
}

#[test]
fn the_header_lists_what_a_troubleshooter_asks_for_and_nothing_that_names_the_person_or_machine() {
    let dir = TestDir::created("midi-log-header");
    let log = Logger::start(&dir, facts(), Options::default()).unwrap();
    let path = log.path().to_path_buf();
    log.finish("turned off");
    let text = read(&path);
    for wanted in [
        "transit: 9.8.7 (build abc1234 2026-12-12)",
        "OS: Test OS 1.2",
        "MIDI backend: test-backend",
        "Audio: 48000 Hz, 256-sample buffer",
        "Tempo when logging started: 123.0 BPM",
        "Loop when logging started: on, 2|1 to 6|1",
        "In  \u{b7} Test Keys \u{b7} sync: Transport \u{b7} delay 12.5 ms",
        "Out \u{b7} Test Synth \u{b7} sync: Clock, Transport \u{b7} delay -3 ms",
        "Started: 2023-11-14 22:13:20 UTC",
        "Size limit: 64.0 MB",
        "Clock pulses included",
    ] {
        assert!(text.contains(wanted), "the header says {wanted:?}: {text}");
    }
    // Nothing that identifies the person or the machine: not the log's own path, its folder, the
    // user's or the computer's name.
    let mut forbidden = vec![dir.path().to_string_lossy().into_owned(), path.to_string_lossy().into_owned()];
    for var in ["USERNAME", "USER", "LOGNAME", "COMPUTERNAME", "HOSTNAME", "USERDOMAIN", "USERPROFILE", "HOME"] {
        if let Ok(v) = std::env::var(var)
            && v.trim().len() >= 3
        {
            forbidden.push(v);
        }
    }
    assert!(forbidden.len() >= 2);
    let lower = text.to_lowercase();
    for f in forbidden {
        assert!(!lower.contains(&f.to_lowercase()), "the log must not contain {f:?}: {text}");
    }
    assert!(!text.contains(dir.file_name_text().as_str()), "not even the folder's name");
}

trait FileNameText {
    fn file_name_text(&self) -> String;
}
impl FileNameText for TestDir {
    fn file_name_text(&self) -> String {
        self.path().file_name().unwrap().to_string_lossy().into_owned()
    }
}

#[test]
fn each_run_makes_a_new_file_and_never_appends() {
    let dir = TestDir::created("midi-log-two");
    let first = Logger::start(&dir, facts(), Options::default()).unwrap();
    first.line("line first".into());
    let first_path = first.path().to_path_buf();
    first.finish("turned off");
    let before = read(&first_path);
    // The same second: the name does not repeat.
    let second = Logger::start(&dir, facts(), Options::default()).unwrap();
    second.line("line second".into());
    let second_path = second.path().to_path_buf();
    second.finish("turned off");
    assert_ne!(first_path, second_path);
    assert_eq!(read(&first_path), before, "the first file is untouched");
    assert_eq!(lines_of(&read(&second_path)), ["line second"]);
    assert_eq!(first_path.file_name().unwrap().to_string_lossy(), "midi-monitor-20231114-221320.log");
    assert_eq!(second_path.file_name().unwrap().to_string_lossy(), "midi-monitor-20231114-221320-2.log");
    assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), 2);
}

#[test]
fn the_size_cap_stops_logging_and_the_file_says_so() {
    let dir = TestDir::created("midi-log-cap");
    let header = full_header(&facts(), &crate::diagnostics::Redaction::default()).len() as u64;
    let line = "line 0123456789012345678901234567890123456789".to_owned(); // 46 bytes with the newline
    let cap = header + 5 * 46 + 10;
    let log = Logger::start(&dir, facts(), Options { cap, ..Options::default() }).unwrap();
    for _ in 0..20 {
        log.line(line.clone());
    }
    let path = log.path().to_path_buf();
    let status = log.finish("turned off");
    let text = read(&path);
    assert!(status.capped, "{status:?}");
    assert_eq!(lines_of(&text).len(), 5, "exactly the lines that fit under the cap: {text}");
    assert!(text.contains("-- Size limit of "), "{text}");
    let stop = text.find("-- Size limit of ").unwrap() as u64;
    assert!(stop <= cap, "everything before the note is under the cap: {stop} against {cap}");
    assert_eq!(stop, header + 1 + 5 * 46, "and it is the header plus the lines that fit");
    assert_eq!(status.lines, 5);
}

#[test]
fn events_the_queue_could_not_take_are_counted_and_written() {
    let dir = TestDir::created("midi-log-lost");
    let (release, hold) = std::sync::mpsc::channel();
    let log = Logger::start(&dir, facts(), Options { queue: 4, hold: Some(hold), ..Options::default() }).unwrap();
    // Declared after the log, so a failing assertion drops it first and the writer is let go
    // (the log's drop waits for the writer).
    let release = release;
    // The writer takes nothing until released, so exactly four fit.
    for i in 0..10 {
        log.line(format!("line {i}"));
    }
    log.note_ring_lost(3, 2);
    assert_eq!(log.status().lost, (6, 3, 2));
    release.send(()).unwrap();
    let path = log.path().to_path_buf();
    let status = log.finish("turned off");
    assert_eq!((status.lines, status.lost), (4, (6, 3, 2)));
    let text = read(&path);
    assert_eq!(lines_of(&text), ["line 0", "line 1", "line 2", "line 3"], "the first four were kept");
    assert!(text.contains("-- Events lost so far: 6 not queued (log queue full), 3 dropped by the input ring, 2 by the output ring"), "{text}");
    assert!(text.contains("Events lost: 6 not queued, 3 dropped by the input ring, 2 by the output ring."), "the footer repeats them: {text}");
}

#[test]
fn a_folder_that_cannot_be_made_is_an_error_not_a_panic() {
    let dir = TestDir::created("midi-log-blocked");
    let blocker = dir.join("not-a-folder");
    std::fs::write(&blocker, b"x").unwrap();
    let err = Logger::start(&blocker.join("logs"), facts(), Options::default()).err().expect("an error");
    assert!(err.contains("logs folder"), "{err}");
}

// ---- The app's wiring: the toggle's start and stop, the taps, the stop conditions. ----

use super::tests::frame;
use super::{Dir, MonitorEvent, report_row, tap_clock};
use crate::{Services, StudioApp};
use serde_json::json;
use std::path::Path;

pub(super) fn app_in(dir: &Path) -> StudioApp {
    let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
    app.services.config_dir = Some(dir.to_path_buf());
    app
}

pub(super) fn event(dir: Dir, status: u8, d1: u8, d2: u8) -> MonitorEvent {
    MonitorEvent::message(dir, 1, 5_000_000_000, &[status, d1, d2][..if status >= 0xF8 { 1 } else { 3 }])
}

pub(super) fn logs(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut files: Vec<_> = std::fs::read_dir(dir.join(DIR)).map(|d| d.map(|e| e.unwrap().path()).collect()).unwrap_or_default();
    files.sort();
    files
}

/// Everything after the header's blank line, up to the footer.
fn body(text: &str) -> Vec<&str> {
    text.split("\n\n").last().unwrap().lines().filter(|l| !l.starts_with("-- ")).collect()
}

/// The names a test gives the machine: it never reads the real environment, so a user or host called `test`, `build` or
/// `transit` cannot change what the tests look for.
const FAKE_USER: &str = "zqxuser";
const FAKE_HOST: &str = "zqxhost";
const FAKE_HOME: &str = "/zqx/home/zqxuser";

/// Redacts the fake names and lists a port that carries all three, so the header has them to hide.
fn name_the_machine(app: &mut StudioApp) {
    use transit_model::midi_sync::SyncPort;
    app.midi_monitor.log_redaction = Some(crate::diagnostics::Redaction {
        home: Some(FAKE_HOME.into()),
        user: Some(FAKE_USER.into()),
        host: Some(FAKE_HOST.into()),
        ..Default::default()
    });
    let name = format!("{FAKE_USER}'s keys on {FAKE_HOST} in {FAKE_HOME}");
    app.midi_sync.world = Some(crate::midi_sync::World {
        backend: Some("test-backend".into()),
        inputs: vec![SyncPort { backend: "test-backend".into(), name, ordinal: 0, id: String::new() }],
        inputs_known: true,
        ..Default::default()
    });
}

fn assert_nothing_identifying(text: &str, dir: &Path) {
    let lower = text.to_lowercase();
    for f in [dir.to_string_lossy().as_ref(), FAKE_USER, FAKE_HOST, FAKE_HOME] {
        assert!(!lower.contains(&f.to_lowercase()), "the log must not contain {f:?}: {text}");
    }
}

#[test]
fn logging_on_writes_the_header_and_every_line_clock_included_and_off_stops_and_closes() {
    let dir = TestDir::created("midi-log-app");
    let mut app = app_in(&dir);
    name_the_machine(&mut app);
    assert!(logs(&dir).is_empty(), "off by default: nothing is written");
    app.start_monitor_log();
    assert!(app.midi_monitor.log.is_some());
    let s = &mut app.midi_monitor;
    s.ingest(&event(Dir::In, 0x90, 60, 100), None, None, false);
    s.ingest(&event(Dir::In, 0xF8, 0, 0), None, None, false);
    s.ingest(&event(Dir::Out, 0xB0, 74, 20), None, None, false);
    assert_eq!(s.rows.len(), 2, "the window does not list the Clock: it is not a row");
    let clock_line = report_row(&s.make_row(&event(Dir::In, 0xF8, 0, 0), None, None, 0));
    let expected = [report_row(&s.rows[0]), clock_line, report_row(&s.rows[1])];
    s.log.as_ref().unwrap().settle();
    let files = logs(&dir);
    assert_eq!(files.len(), 1);
    let text = read(&files[0]);
    assert!(text.starts_with("transit MIDI Monitor log\n"), "{text}");
    assert_eq!(body(&text), expected.iter().map(String::as_str).collect::<Vec<_>>(), "the window's lines, Clock among them, in order");
    assert!(expected[1].contains("Clock") && expected[1].contains("host_ns=5000000000"), "{}", expected[1]);
    assert_nothing_identifying(&text, &dir);
    // Off: the file is closed with its footer and nothing more is written.
    app.stop_monitor_log("turned off");
    assert!(app.midi_monitor.log.is_none());
    let closed = read(&files[0]);
    assert!(closed.trim_end().ends_with("Events lost: 0 not queued, 0 dropped by the input ring, 0 by the output ring."), "{closed}");
    assert!(closed.contains("-- End of log (turned off)."), "{closed}");
    app.midi_monitor.ingest(&event(Dir::In, 0x90, 61, 100), None, None, false);
    assert_eq!(read(&files[0]), closed, "a stopped log writes nothing");
    assert_eq!(logs(&dir).len(), 1);
}

#[test]
fn the_header_of_an_app_log_reads_the_session_the_audio_and_the_ports() {
    use transit_model::midi_sync::{InputSync, OutputSync, SyncMode, SyncPort};
    let dir = TestDir::created("midi-log-facts");
    let mut app = app_in(&dir);
    let port = |name: &str| SyncPort { backend: "test-backend".into(), name: name.into(), ordinal: 0, id: String::new() };
    app.midi_sync.world = Some(crate::midi_sync::World {
        backend: Some("test-backend".into()),
        inputs: vec![port("Test Keys")],
        outputs: Some(vec![port("Test Synth")]),
        inputs_known: true,
        ..Default::default()
    });
    app.midi_monitor.log_redaction = Some(crate::diagnostics::Redaction {
        home: Some(FAKE_HOME.into()),
        user: Some(FAKE_USER.into()),
        host: Some(FAKE_HOST.into()),
        ..Default::default()
    });
    app.ui.midi_sync.inputs.push(InputSync { port: port("Test Keys"), mode: SyncMode::Transport, input_delay_ms: 12.5 });
    app.ui.midi_sync.outputs.push(OutputSync { port: port("Test Synth"), clock: true, output_delay_ms: -3.0, ..Default::default() });
    app.start_monitor_log();
    let path = app.midi_monitor.log.as_ref().unwrap().path().to_path_buf();
    app.stop_monitor_log("turned off");
    let text = read(&path);
    for wanted in [
        "OS: Test OS 1.0",
        "MIDI backend: test-backend",
        "no audio device is open in this run; session 48000 Hz",
        "Tempo when logging started: 120.00 BPM, 4/4 at the playhead",
        "Loop when logging started: cycle off, no loop region",
        "Ports (2):",
        "In  \u{b7} Test Keys \u{b7} sync: Transport \u{b7} delay 12.5 ms",
        "Out \u{b7} Test Synth \u{b7} sync: Clock on, Transport off, Song Position on, Idle clock on \u{b7} delay -3 ms",
    ] {
        assert!(text.contains(wanted), "the header says {wanted:?}: {text}");
    }
    assert!(text.contains("transit: ") && text.contains(env!("CARGO_PKG_VERSION")), "the version: {text}");
    assert_nothing_identifying(&text, &dir);
}

#[test]
fn a_second_run_is_a_second_file_and_the_first_is_never_appended_to() {
    let dir = TestDir::created("midi-log-app-two");
    let mut app = app_in(&dir);
    app.start_monitor_log();
    app.midi_monitor.ingest(&event(Dir::In, 0x90, 60, 100), None, None, false);
    app.stop_monitor_log("turned off");
    let first = logs(&dir);
    let before = read(&first[0]);
    app.start_monitor_log();
    app.midi_monitor.ingest(&event(Dir::In, 0x90, 62, 100), None, None, false);
    app.stop_monitor_log("turned off");
    let both = logs(&dir);
    assert_eq!(both.len(), 2, "{both:?}");
    assert_eq!(read(&first[0]), before, "the first file is as it was");
    let second = both.iter().find(|p| **p != first[0]).unwrap();
    assert!(read(second).contains("(62)"), "the second holds the second run: {}", read(second));
    assert!(!read(second).contains("(60)"));
}

#[test]
fn closing_the_window_and_quitting_stop_the_log() {
    let dir = TestDir::created("midi-log-app-stop");
    let mut app = app_in(&dir);
    app.run("window.midi_monitor", json!({"value": true})).unwrap();
    let ctx = egui::Context::default();
    app.start_monitor_log();
    frame(&ctx, &mut app, 1.0);
    frame(&ctx, &mut app, 1.1);
    assert!(app.midi_monitor.log.is_some(), "an open window keeps logging: {:?}", app.midi_monitor.log_last);
    app.run("window.midi_monitor", json!({"value": false})).unwrap();
    frame(&ctx, &mut app, 1.2);
    assert!(app.midi_monitor.log.is_none(), "closing the window stops it");
    let file = logs(&dir).remove(0);
    assert!(read(&file).contains("-- End of log (the MIDI Monitor was closed)."), "{}", read(&file));
    // Quitting: the close sequence stops it before anything else.
    app.run("window.midi_monitor", json!({"value": true})).unwrap();
    app.start_monitor_log();
    assert!(app.midi_monitor.log.is_some());
    app.begin_close();
    assert!(app.midi_monitor.log.is_none(), "quitting stops it");
    let second = logs(&dir).into_iter().find(|p| *p != file).unwrap();
    assert!(read(&second).contains("-- End of log (transit quit)."), "{}", read(&second));
}

#[test]
fn the_size_cap_ends_the_log_and_the_window_says_so() {
    let dir = TestDir::created("midi-log-app-cap");
    let mut app = app_in(&dir);
    app.midi_monitor.log_cap = Some(1500);
    app.run("window.midi_monitor", json!({"value": true})).unwrap();
    app.start_monitor_log();
    for i in 0..40u8 {
        app.midi_monitor.ingest(&event(Dir::In, 0x90, 40 + i, 100), None, None, false);
    }
    app.midi_monitor.log.as_ref().unwrap().settle();
    assert!(app.midi_monitor.log.as_ref().unwrap().status().capped);
    assert!(notice(app.midi_monitor.log.as_ref().map(Logger::status).as_ref(), None).is_none(), "nothing is lost, only capped");
    let ctx = egui::Context::default();
    frame(&ctx, &mut app, 1.0);
    assert!(app.midi_monitor.log.is_none(), "a log that hit its cap is over");
    let last = app.midi_monitor.log_last.clone().unwrap();
    assert_eq!(last.notice.as_deref(), Some("Logging stopped: the file reached its 1.5 KB size limit."));
    assert_eq!(notice(None, Some(&last)).map(|n| n.0).as_deref(), last.notice.as_deref());
    let text = read(&last.path);
    assert!(text.contains("-- Size limit of 1.5 KB reached: logging stopped."), "{text}");
    assert!(body(&text).len() < 40);
}

#[test]
fn the_rings_drops_since_the_log_started_are_counted_into_it() {
    let dir = TestDir::created("midi-log-app-ring");
    let mut app = app_in(&dir);
    app.midi_monitor.dropped = (5, 2);
    app.start_monitor_log();
    app.midi_monitor.dropped = (9, 3);
    app.midi_monitor.note_ring_drops();
    assert_eq!(app.midi_monitor.log.as_ref().unwrap().status().lost, (0, 4, 1), "only the drops since the log started");
    // A reconnect starts the Player's counts again.
    app.midi_monitor.dropped = (1, 0);
    app.midi_monitor.note_ring_drops();
    assert_eq!(app.midi_monitor.log.as_ref().unwrap().status().lost, (0, 0, 0));
    app.midi_monitor.dropped = (3, 0);
    app.midi_monitor.note_ring_drops();
    let path = app.midi_monitor.log.as_ref().unwrap().path().to_path_buf();
    let status = app.midi_monitor.log.as_ref().unwrap().status();
    assert_eq!(status.lost, (0, 2, 0));
    let warned = notice(Some(&status), None).unwrap();
    assert_eq!(warned.0, "2 events are missing from the file (0 not queued, 2 input ring, 0 output ring)");
    app.stop_monitor_log("turned off");
    assert!(read(&path).contains("Events lost: 0 not queued, 2 dropped by the input ring, 0 by the output ring."));
}

#[test]
fn the_taps_list_clock_while_a_log_runs_and_only_then_unless_the_window_lists_it() {
    assert!(!tap_clock(false, false));
    assert!(tap_clock(true, false), "the window lists it");
    assert!(tap_clock(false, true), "the log needs it");
    assert!(tap_clock(true, true));
}

#[test]
fn no_settings_folder_means_no_log_and_the_window_says_why() {
    let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
    app.start_monitor_log();
    assert!(app.midi_monitor.log.is_none());
    let said = app.midi_monitor.log_last.clone().unwrap().notice.unwrap();
    assert_eq!(said, "This run has no settings folder, so there is nowhere to write a log.");
    assert!(app.monitor_log_target().is_none());
}

#[test]
fn show_in_folder_names_the_file_and_each_system_opens_it_its_own_way() {
    let dir = TestDir::created("midi-log-app-reveal");
    let mut app = app_in(&dir);
    app.reveal_monitor_log();
    assert_eq!(app.midi_monitor.revealed.as_deref(), Some(dir.join(DIR).as_path()), "before any log it opens the logs folder");
    assert!(dir.join(DIR).is_dir(), "and makes it when it is absent");
    app.start_monitor_log();
    let path = app.midi_monitor.log.as_ref().unwrap().path().to_path_buf();
    app.reveal_monitor_log();
    assert_eq!(app.midi_monitor.revealed.as_deref(), Some(path.as_path()));
    app.stop_monitor_log("turned off");
    app.midi_monitor.revealed = None;
    app.reveal_monitor_log();
    assert_eq!(app.midi_monitor.revealed.as_deref(), Some(path.as_path()), "the last file after it stopped");
    let p = Path::new("/logs/midi-monitor-1.log");
    assert_eq!(reveal_command("windows", p), ("explorer", vec!["/select,/logs/midi-monitor-1.log".to_owned()]));
    assert_eq!(reveal_command("macos", p), ("open", vec!["-R".to_owned(), "/logs/midi-monitor-1.log".to_owned()]));
    assert_eq!(reveal_command("linux", p), ("xdg-open", vec!["/logs".to_owned()]));
}

// ---- The toggle as drawn. ----

use super::tests::{centre, click};

pub(super) fn frames(ctx: &egui::Context, app: &mut StudioApp, from: f64) {
    for i in 0..6 {
        frame(ctx, app, from + f64::from(i) / 60.0);
    }
}

/// The toggle's states as rendered at 1x, 1.5x and 2x: off, on with the file's size, and the
/// notices (events lost; the cap reached). The window keeps every control whole in each.
#[test]
fn the_log_toggle_reads_off_then_on_with_the_growing_size_at_every_scale() {
    let layer = crate::layout_gate::window("MIDI Monitor");
    for zoom in [1.0_f32, 1.5, 2.0] {
        let dir = TestDir::created("midi-log-toggle");
        let mut app = app_in(&dir);
        let ctx = egui::Context::default();
        crate::layout_gate::watch(&ctx, layer);
        app.ui.ui_zoom = zoom;
        app.ui.midi_monitor.open = true;
        app.ui.midi_monitor.size = [0.0, 0.0];
        frames(&ctx, &mut app, 1.0);
        assert_eq!(ctx.pixels_per_point(), zoom);
        let off = app.midi_monitor.log_toggle.clone().expect("the toggle was drawn");
        assert_eq!((off.label.as_str(), off.on), ("Log to File", false), "at {zoom}");
        assert!(off.rect[2] - off.rect[0] > 40.0 && off.rect[3] - off.rect[1] > 10.0, "{off:?}");
        assert!(logs(&dir).is_empty(), "drawing the toggle writes nothing");
        // A click turns it on: lit, with the size of the header so far.
        click(&mut app, centre(off.rect));
        frames(&ctx, &mut app, 2.0);
        assert!(app.midi_monitor.log.is_some(), "the click started the log at {zoom}");
        app.midi_monitor.log.as_ref().unwrap().settle();
        frames(&ctx, &mut app, 3.0);
        let on = app.midi_monitor.log_toggle.clone().unwrap();
        let size = app.midi_monitor.log.as_ref().unwrap().status().bytes;
        assert!(on.on && size > 500, "{on:?} {size}");
        assert_eq!(on.label, format!("Log to File \u{b7} {}", size_text(size)), "the size reads as it is");
        // It grows with the lines.
        for i in 0..200u8 {
            app.midi_monitor.ingest(&event(Dir::In, 0xB0, i % 100, 64), None, None, false);
        }
        app.midi_monitor.log.as_ref().unwrap().settle();
        frames(&ctx, &mut app, 4.0);
        let grown = app.midi_monitor.log.as_ref().unwrap().status().bytes;
        assert!(grown > size + 10_000, "{grown} against {size}");
        assert_eq!(app.midi_monitor.log_toggle.clone().unwrap().label, format!("Log to File \u{b7} {}", size_text(grown)));
        // A loss notice with every count at its widest, drawn under the toggle.
        app.midi_monitor.log.as_ref().unwrap().note_ring_lost(123_456_789, 987_654_321);
        frames(&ctx, &mut app, 5.0);
        crate::layout_gate::assert_clean(&ctx, layer);
        // A second click turns it off: the label is plain again and the cap notice, the longest, reads whole.
        let at = centre(app.midi_monitor.log_toggle.clone().unwrap().rect);
        click(&mut app, at);
        frames(&ctx, &mut app, 6.0);
        assert!(app.midi_monitor.log.is_none(), "the second click stopped it at {zoom}");
        assert_eq!(app.midi_monitor.log_toggle.clone().unwrap().label, "Log to File");
        app.midi_monitor.log_last.as_mut().unwrap().notice = Some("Logging stopped: the file reached its 64.0 MB size limit.".into());
        frames(&ctx, &mut app, 7.0);
        crate::layout_gate::assert_clean(&ctx, layer);
    }
}

#[test]
fn the_toggle_is_off_where_there_is_no_settings_folder_and_a_click_does_nothing() {
    let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
    app.ui.midi_monitor.open = true;
    let ctx = egui::Context::default();
    frames(&ctx, &mut app, 1.0);
    let toggle = app.midi_monitor.log_toggle.clone().unwrap();
    click(&mut app, centre(toggle.rect));
    frames(&ctx, &mut app, 2.0);
    assert!(app.midi_monitor.log.is_none() && app.midi_monitor.log_last.is_none());
}
