#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The independent review's findings on Log to File (#805): the OS name off the log's path, flush
//! and create errors reported, the file manager's failure shown, the same redaction on every
//! line, a fuller header, a deleted file never made a folder, a symlink left alone, and a footer
//! reason that cannot race.
use super::log_clear::scan;
use super::log_file::*;
use super::log_file_tests::{app_in, event, facts, read};
use super::{Dir, MonitorEvent};
use crate::chrome::Severity;
use crate::diagnostics::Redaction;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;
use std::sync::mpsc;
use transit_playback::player::monitor::{PortReport, PortState};
use transit_test_support::TestDir;

// ---- F1: the OS name is read where no log waits for it ----

static GATE: Mutex<Option<mpsc::Receiver<()>>> = Mutex::new(None);

/// A probe that does not answer until the test lets it.
fn gated_probe() -> String {
    let gate = GATE.lock().unwrap().take();
    if let Some(gate) = gate {
        let _ = gate.recv();
    }
    "Gated OS 9".to_owned()
}

#[test]
fn a_log_starts_and_closes_while_the_os_name_is_still_being_read() {
    let (release, gate) = mpsc::channel();
    *GATE.lock().unwrap() = Some(gate);
    let os = OsName::start(gated_probe);
    // Declared after the name, so a failing assertion lets the probe go before anything joins it.
    let release = release;
    assert!(!os.is_ready());
    let dir = TestDir::created("midi-log-os");
    let log = Logger::start(&dir, Facts { os: os.get(), ..facts() }, Options::default()).unwrap();
    let path = log.path().to_path_buf();
    // Closing returns while the probe is still waiting: it would hang here if it waited on it.
    log.finish("turned off");
    let text = read(&path);
    assert!(text.contains(&format!("OS: {} (version still being read) (", std::env::consts::OS)), "{text}");
    release.send(()).unwrap();
    os.wait();
    assert_eq!(os.get(), "Gated OS 9", "and it arrives for the next log");
}

#[test]
fn the_os_name_comes_from_files_and_the_writer_and_the_ui_start_no_helper_program() {
    assert_eq!(os_release_name("NAME=\"Ubuntu\"\nPRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\n").as_deref(), Some("Ubuntu 24.04.1 LTS"));
    assert_eq!(os_release_name("NAME=x\n"), None);
    let plist = "<dict><key>ProductName</key><string>macOS</string><key>ProductVersion</key>\n<string>15.1</string></dict>";
    assert_eq!(plist_os_name(plist).as_deref(), Some("macOS 15.1"));
    assert_eq!(plist_os_name("<dict></dict>"), None);
    // The writer's code (everything from `impl Writer` to the app glue) names no probe and no
    // child process: a probe there is what froze closing for seconds.
    let code = include_str!("log_file.rs");
    let writer = &code[code.find("impl Writer {").unwrap()..code.find("/// The system's name and version for the header").unwrap()];
    for forbidden in ["Machine", "Command", "probe"] {
        assert!(!writer.contains(forbidden), "the writer must not use {forbidden}");
    }
}

// ---- F2: a refused flush fails the log, in the window and on the status line ----

struct FailFlush;

impl Write for FailFlush {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Err(std::io::Error::other("disk full"))
    }
}

#[test]
fn a_flush_the_disk_refuses_fails_the_log_with_the_systems_reason() {
    let dir = TestDir::created("midi-log-flush");
    let log = Logger::start(&dir, facts(), Options { sink: Some(Box::new(FailFlush)), ..Options::default() }).unwrap();
    for i in 0..3 {
        log.line(format!("line {i}"));
    }
    let status = log.finish("turned off");
    assert_eq!(status.failed.as_deref(), Some("the log file could not be written: disk full"));
}

#[test]
fn a_failed_log_is_said_in_the_window_and_on_the_status_line() {
    let dir = TestDir::created("midi-log-flush-app");
    let mut app = app_in(&dir);
    app.midi_monitor.log_sink = Some(Box::new(FailFlush));
    app.start_monitor_log();
    app.midi_monitor.ingest(&event(Dir::In, 0x90, 60, 100), None, None, false);
    app.stop_monitor_log("turned off");
    let said = "the log file could not be written: disk full";
    let last = app.midi_monitor.log_last.clone().unwrap();
    assert_eq!(last.notice.as_deref(), Some(said));
    assert_eq!(notice(None, Some(&last)).map(|n| n.0).as_deref(), Some(said), "the window");
    assert_eq!(app.status.last_text(), said, "the status line");
}

// ---- F6: the system's reason when the file cannot be created ----

fn refused(_: &Path) -> std::io::Result<std::fs::File> {
    Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied by the test"))
}

/// Every name of the second is taken but the third.
fn third_only(path: &Path) -> std::io::Result<std::fs::File> {
    if path.to_string_lossy().ends_with("-3.log") {
        std::fs::OpenOptions::new().write(true).create_new(true).open(path)
    } else {
        Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists))
    }
}

#[test]
fn a_file_the_system_refuses_says_why_and_a_taken_name_only_moves_on() {
    let dir = TestDir::created("midi-log-create");
    let err = Logger::start(&dir, facts(), Options { create: refused, ..Options::default() }).err().expect("an error");
    assert_eq!(err, "the log file could not be created: denied by the test");
    let log = Logger::start(&dir, facts(), Options { create: third_only, ..Options::default() }).unwrap();
    assert!(log.path().to_string_lossy().ends_with("-3.log"), "{:?}", log.path());
    log.finish("turned off");
}

// ---- F3: a file manager that cannot start is shown ----

#[test]
fn a_file_manager_that_cannot_start_is_shown_to_the_musician() {
    let dir = TestDir::created("midi-log-reveal-fail");
    let mut app = app_in(&dir);
    app.midi_monitor.reveal_error = Some("no such program".into());
    app.reveal_monitor_log();
    assert_eq!(app.midi_monitor.log_note, Some(("The file manager could not be opened: no such program.".to_owned(), Some(Severity::Warning))));
    app.midi_monitor.reveal_error = None;
    app.reveal_monitor_log();
    assert_eq!(app.midi_monitor.log_note, None, "and a good open clears it");
}

// ---- F5: the same redaction on every line, the computer's name too ----

fn ports(names: [&str; 2]) -> [PortReport; 2] {
    let port =
        |dir, id, name: &str| PortReport { state: PortState::Open, tracks: Vec::new(), dir, id, name: name.into(), clock: None, sensing: false };
    [port(Dir::In, 1, names[0]), port(Dir::Out, 1, names[1])]
}

#[test]
fn the_user_and_computer_names_are_hidden_on_every_line_and_in_the_header() {
    use transit_model::midi_sync::SyncPort;
    let dir = TestDir::created("midi-log-redact");
    let mut app = app_in(&dir);
    let (input, output) = ("alice's keyboard", "STUDIOBOX-usb");
    app.midi_monitor.log_redaction = Some(Redaction { user: Some("alice".into()), host: Some("studiobox".into()), ..Redaction::default() });
    let port = |name: &str| SyncPort { backend: "test-backend".into(), name: name.into(), ordinal: 0, id: String::new() };
    app.midi_sync.world = Some(crate::midi_sync::World {
        backend: Some("test-backend".into()),
        inputs: vec![port(input)],
        outputs: Some(vec![port(output)]),
        inputs_known: true,
        ..Default::default()
    });
    app.midi_monitor.learn_ports(&ports([input, output]));
    app.start_monitor_log();
    let path = app.midi_monitor.log.as_ref().unwrap().path().to_path_buf();
    app.midi_monitor.ingest(&event(Dir::In, 0x90, 60, 100), None, None, false);
    app.midi_monitor.ingest(&MonitorEvent::message(Dir::Out, 1, 7, &[0xF8]), None, None, false);
    app.midi_monitor.log.as_ref().unwrap().settle();
    app.stop_monitor_log("turned off");
    let text = read(&path);
    assert!(text.contains("<user>'s keyboard") && text.contains("<computer>-usb"), "{text}");
    let lower = text.to_lowercase();
    assert!(!lower.contains("alice") && !lower.contains("studiobox"), "no name survives, in any line or the header: {text}");
    let lines: Vec<&str> = text.lines().filter(|l| l.contains("host_ns=")).collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].contains("<user>'s keyboard") && lines[1].contains("<computer>-usb"), "{lines:?}");
    // The window still lists the port as the system reports it.
    assert_eq!(app.midi_monitor.rows[0].port, input);
}

#[test]
fn redaction_replaces_the_host_name_but_not_a_short_one() {
    let r = Redaction { host: Some("Studiobox".into()), ..Redaction::default() };
    assert_eq!(r.apply("studiobox-usb STUDIOBOX"), "<computer>-usb <computer>");
    let short = Redaction { host: Some("pc".into()), ..Redaction::default() };
    assert_eq!(short.apply("pcie pc"), "pcie pc");
}

// ---- F4: what the header tells about the lines ----

#[test]
fn the_header_says_what_the_lines_are() {
    let dir = TestDir::created("midi-log-header-says");
    let mut app = app_in(&dir);
    app.ui.middle_c = transit_midi::MiddleC::C4;
    app.start_monitor_log();
    let path = app.midi_monitor.log.as_ref().unwrap().path().to_path_buf();
    app.stop_monitor_log("turned off");
    let text = read(&path);
    for wanted in [
        "The window's filters, Pause and Learn do not apply: every message the Monitor receives is listed, Clock pulses included.",
        "Time column: when the window took the event (the transport position while playing, the UTC time of day (Z) while stopped), at frame resolution.",
        "host_ns: the event's own time in nanoseconds on transit's host clock: when it arrived (In) or was sent (Out).",
        "Notes are named with Middle C = C4.",
        "SysEx rows give the total length and the first 64 bytes.",
        "Audio: no audio device is open in this run; session 48000 Hz",
    ] {
        assert!(text.contains(wanted), "the header says {wanted:?}: {text}");
    }
}

#[test]
fn the_header_names_the_audio_device_and_its_system() {
    let dir = TestDir::created("midi-log-header-device");
    let mut app = app_in(&dir);
    app.player = Some(transit_playback::Player::prepare_device_free(std::sync::Arc::new(app.engine.session().clone())).unwrap());
    let facts = app.monitor_log_facts();
    let p = app.player.as_ref().unwrap();
    let want = format!("{} via {}: ", p.device_name, crate::telemetry::host_name(p));
    assert!(facts.audio.starts_with(&want), "{} / {want}", facts.audio);
}

// ---- F7: a deleted log is never made a folder ----

#[test]
fn show_in_folder_never_makes_a_folder_where_the_log_file_was() {
    let dir = TestDir::created("midi-log-deleted");
    let mut app = app_in(&dir);
    app.start_monitor_log();
    let path = app.midi_monitor.log.as_ref().unwrap().path().to_path_buf();
    app.midi_monitor.log.as_ref().unwrap().settle();
    std::fs::remove_file(&path).unwrap();
    app.reveal_monitor_log();
    assert!(!path.is_dir(), "no folder named like the log file");
    assert_eq!(app.midi_monitor.revealed.as_deref(), Some(dir.join(DIR).as_path()), "the logs folder is shown instead");
    app.stop_monitor_log("turned off");
}

// ---- F8: a symlink named like a log is not a log ----

#[cfg(unix)]
fn make_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn make_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}

#[cfg(not(any(unix, windows)))]
fn make_symlink(_: &Path, _: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other("this platform has no symlinks"))
}

#[test]
fn a_symlink_named_like_a_log_survives_clear_and_so_does_its_target() {
    let dir = TestDir::created("midi-log-symlink");
    let logs = dir.join(DIR);
    std::fs::create_dir_all(&logs).unwrap();
    let outside = dir.join("outside.txt");
    std::fs::write(&outside, "precious").unwrap();
    let old = logs.join("midi-monitor-20200101-000000.log");
    std::fs::write(&old, "old").unwrap();
    let link = logs.join("midi-monitor-link.log");
    if let Err(e) = make_symlink(&outside, &link) {
        eprintln!("skipped: this machine does not let a test make a symlink ({e}); the Windows privilege or developer mode is missing");
        return;
    }
    let found = scan(&logs, None);
    assert_eq!(
        found.iter().map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>(),
        ["midi-monitor-20200101-000000.log"]
    );
    let out = super::log_clear::delete_with(&found, None, &|p| std::fs::remove_file(p));
    assert_eq!(out.deleted, 1);
    assert!(std::fs::symlink_metadata(&link).is_ok(), "the link stays");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "precious", "and so does what it points at");
    assert!(!old.exists());
}

// ---- F9: the footer's reason travels behind the lines ----

#[test]
fn the_footer_names_why_the_log_ended_whatever_the_writer_was_doing() {
    let dir = TestDir::created("midi-log-reason");
    let (release, hold) = mpsc::channel();
    let log = Logger::start(&dir, facts(), Options { queue: 4, hold: Some(hold), ..Options::default() }).unwrap();
    for i in 0..3 {
        log.line(format!("line {i}"));
    }
    let path = log.path().to_path_buf();
    // The writer is held with lines waiting; closing is asked first, and only then is it let go.
    let closing = std::thread::spawn(move || log.finish("the reason"));
    release.send(()).unwrap();
    let status = closing.join().unwrap();
    assert_eq!(status.lines, 3);
    let text = read(&path);
    assert!(text.contains("-- End of log (the reason). Lines written: 3."), "{text}");
}

/// The tests never depend on the machine's user or computer name: the default options redact nothing, and a test that
/// wants redaction says so (a machine whose user is `test`, `build` or `transit` would otherwise rewrite the text the
/// tests look for).
#[test]
fn the_default_options_in_tests_redact_nothing() {
    assert_eq!(Options::default().redaction, Redaction::default());
}

#[test]
fn redaction_also_replaces_the_computers_other_names() {
    let r = Redaction { host: Some("Studiobox".into()), aliases: vec!["Alice's Studio".into(), "pc".into()], ..Redaction::default() };
    assert_eq!(r.apply("studiobox, alice's studio, pc"), "<computer>, <computer>, pc");
}

/// The header's "Hidden names" line: the kinds of names hidden, never the names, and a warning when the computer's name
/// was not found, so a reader can check a log before sharing it.
fn hidden_names_line(redaction: Redaction) -> (String, String) {
    let dir = TestDir::created("midi-log-hidden");
    let log = Logger::start(&dir, facts(), Options { redaction, ..Options::default() }).unwrap();
    let path = log.path().to_path_buf();
    log.finish("turned off");
    let text = read(&path);
    let line = text.lines().find(|l| l.starts_with("Hidden names:")).unwrap_or_else(|| panic!("no Hidden names line: {text}")).to_owned();
    (line, text)
}

#[test]
fn the_header_lists_the_kinds_of_names_it_hid_and_never_the_names() {
    let all = Redaction::from_names(Some("/home/zqxuser".into()), Some("zqxuser".into()), vec!["Zqxfirst's Studio".into(), "zqx-studio".into()]);
    let (line, text) = hidden_names_line(all);
    assert_eq!(line, "Hidden names: user name, home folder, computer name, owner's name.");
    assert!(!text.to_lowercase().contains("zqx"), "no name in the header: {text}");
    // The computer's name was not found (macOS without the preferences file): the line says so.
    let (line, _) = hidden_names_line(Redaction::from_names(Some("/home/zqxuser".into()), Some("zqxuser".into()), Vec::new()));
    assert_eq!(
        line,
        "Hidden names: user name, home folder. The computer's name was not found: look through the port names for it before you share this log."
    );
    // Nothing set to hide (a test run): the line says that too.
    let (line, _) = hidden_names_line(Redaction::default());
    assert!(line.starts_with("Hidden names: none"), "{line}");
}
