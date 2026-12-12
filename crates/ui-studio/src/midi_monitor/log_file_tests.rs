#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::log_file::*;
use transit_test_support::TestDir;

fn facts() -> Facts {
    Facts {
        version: "9.8.7".into(),
        build: "abc1234 2026-12-12".into(),
        os: Some("Test OS 1.2".into()),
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

fn read(path: &std::path::Path) -> String {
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
        "Clock pulses are always listed here",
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
    let header = header_text(&facts(), "Test OS 1.2").len() as u64;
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
