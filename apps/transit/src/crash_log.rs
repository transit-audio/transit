//! Crash records: what a crash of the app leaves behind for the next look, in the log folder.
//!
//! Two kinds, one JSON object per file in `<log dir>/crashes/`, named
//! `<UTC time as 20261224T164330Z>-<pid>-<kind>.json` so the names sort by time:
//!
//! - `panic`: a Rust panic on any thread but an audio thread, written by the panic hook
//!   ([`install_panic_hook`]) as it happens: the message, the location, the thread, a backtrace,
//!   and what the run was doing ([`Breadcrumb`]).
//! - `unclean-exit`: written at the next start for a run that ended without the app's own quit
//!   order: a fatal signal (a hosted plug-in's SIGSEGV takes the whole process), a forced quit,
//!   `kill -9`, a hang the user ended, power loss. No code of ours runs then, so each run keeps a
//!   marker, `<log dir>/running/<pid>.json`, holds a lock on it while it lives and removes it when it
//!   exits through the quit order ([`finish`]). The OS lets go of the lock of a process that died
//!   however it died, so the next start ([`start`]) tells a dead run's marker (its lock can be
//!   taken) from a live one's (another instance running), turns each dead one into a record with
//!   the tail of that run's log and, on macOS, the system crash reports written since it started,
//!   and removes it.
//!
//! The marker carries the breadcrumb the frame keeps current ([`observe`]): the session file, the
//! hosted plug-ins in it, their open editor windows and the last command. It is written when that
//! changes and on a heartbeat (`last_seen`), never more than once a second.
//!
//! Nothing here panics, and a folder that cannot be written only costs the records: every
//! failure is logged and the app goes on. Runs without preferences keep no records (as they keep no
//! log file).

use crate::logging;
use serde_json::{Value, json};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// The records' folder inside the log directory.
pub const CRASH_DIR: &str = "crashes";
/// The live runs' markers inside the log directory.
pub const RUNNING_DIR: &str = "running";
/// Lines of a dead run's log an `unclean-exit` record keeps.
pub const LOG_TAIL_LINES: usize = 60;
/// The marker is written at most this often.
const MIN_WRITE_GAP: Duration = Duration::from_secs(1);
/// And at least this often while the run lives (`last_seen`).
const HEARTBEAT: Duration = Duration::from_secs(30);

/// What the run is doing, as the marker and a `panic` record tell it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Breadcrumb {
    /// The open session's file; `None` while it was never saved.
    pub session: Option<String>,
    /// The hosted plug-ins in the session, `<name> (<format>)`, once each.
    pub plugins: Vec<String>,
    /// The plug-ins whose editor window is open.
    pub editors: Vec<String>,
    /// The last command the engine ran.
    pub last: Option<String>,
}

/// This run's identity, fixed at [`start`].
#[derive(Debug, Clone)]
pub struct RunInfo {
    pub version: String,
    pub build: String,
    pub pid: u32,
    pub started: SystemTime,
    /// This run's log file.
    pub log: Option<PathBuf>,
}

struct Run {
    info: RunInfo,
    crashes: PathBuf,
    marker_path: PathBuf,
    /// The marker, held locked while the run lives.
    marker: File,
    crumb: Breadcrumb,
    /// The breadcrumb as last written, and when.
    written: Option<(Breadcrumb, Instant)>,
}

static RUN: Mutex<Option<Run>> = Mutex::new(None);

/// The record a run's data makes, without the kind-specific fields.
fn base(info: &RunInfo, crumb: &Breadcrumb, kind: &str, now: SystemTime) -> serde_json::Map<String, Value> {
    let mut m = serde_json::Map::new();
    m.insert("kind".into(), json!(kind));
    m.insert("time".into(), json!(logging::timestamp(now)));
    m.insert("version".into(), json!(info.version));
    m.insert("build".into(), json!(info.build));
    m.insert("pid".into(), json!(info.pid));
    m.insert("started".into(), json!(logging::timestamp(info.started)));
    m.insert("session".into(), json!(crumb.session));
    m.insert("plugins".into(), json!(crumb.plugins));
    m.insert("editors".into(), json!(crumb.editors));
    m.insert("last".into(), json!(crumb.last));
    m.insert("log".into(), json!(info.log.as_ref().map(|p| p.display().to_string())));
    m
}

/// `20261224T164330Z` for a file name.
fn file_stamp(t: SystemTime) -> String {
    let ts = logging::timestamp(t);
    let seconds = ts.split('.').next().unwrap_or(&ts);
    let mut s: String = seconds.chars().filter(|c| *c != '-' && *c != ':').collect();
    s.push('Z');
    s
}

/// The path of a new record: the time, the pid and the kind; a numbered suffix if it exists.
fn record_path(dir: &Path, now: SystemTime, pid: u32, kind: &str) -> PathBuf {
    let stem = format!("{}-{pid}-{kind}", file_stamp(now));
    let mut path = dir.join(format!("{stem}.json"));
    let mut n = 1;
    while path.exists() && n < 100 {
        n += 1;
        path = dir.join(format!("{stem}-{n}.json"));
    }
    path
}

fn write_record(path: &Path, record: &Value) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(record).map_err(std::io::Error::other)?;
    std::fs::write(path, text + "\n")
}

/// The marker's JSON: the run's identity, the breadcrumb and when it was last seen alive.
fn marker_json(info: &RunInfo, crumb: &Breadcrumb, now: SystemTime) -> Value {
    let mut m = base(info, crumb, "running", now);
    m.remove("time");
    m.insert("last_seen".into(), json!(logging::timestamp(now)));
    Value::Object(m)
}

fn rewrite(file: &mut File, value: &Value) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(value).map_err(std::io::Error::other)?;
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(text.as_bytes())?;
    file.write_all(b"\n")
}

/// Where the OS writes its own crash reports for this app, if it has such a folder.
fn system_reports_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") { std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Logs/DiagnosticReports")) } else { None }
}

/// The OS crash reports of this app written at or after `since` (newest last).
fn system_reports(dir: &Path, since: SystemTime) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut found: Vec<(SystemTime, String)> = entries
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with("transit") && name.ends_with(".ips")
        })
        .filter_map(|e| {
            let modified = e.metadata().ok()?.modified().ok()?;
            (modified >= since).then(|| (modified, e.path().display().to_string()))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, p)| p).collect()
}

/// The log a dead run wrote: its own file, which this start's rotation moved one number up when
/// it was the current `transit.log` of `log_dir`.
fn dead_run_log(marker_log: Option<&str>, log_dir: &Path) -> Option<PathBuf> {
    let path = PathBuf::from(marker_log?);
    if path == log_dir.join(logging::LOG_FILE) { Some(log_dir.join("transit.1.log")) } else { Some(path) }
}

/// Turns the marker at `path` into an `unclean-exit` record when no live process holds it. Returns
/// the record written.
fn reap(path: &Path, log_dir: &Path, crashes: &Path, reports: Option<&Path>, now: SystemTime) -> Option<PathBuf> {
    let mut file = std::fs::OpenOptions::new().read(true).write(true).open(path).ok()?;
    if file.try_lock().is_err() {
        return None; // a live run (another instance) holds it
    }
    let mut text = String::new();
    let marker: Value = match file.read_to_string(&mut text) {
        Ok(_) => serde_json::from_str(&text).unwrap_or_else(|_| json!({})),
        Err(_) => json!({}),
    };
    let Value::Object(mut m) = marker else { return None };
    m.insert("kind".into(), json!("unclean-exit"));
    m.insert("time".into(), json!(logging::timestamp(now)));
    let log = dead_run_log(m.get("log").and_then(Value::as_str), log_dir);
    if let Some(log) = &log {
        m.insert("log".into(), json!(log.display().to_string()));
        m.insert("log_tail".into(), json!(transit_ui_studio::diagnostics::tail_log(log, LOG_TAIL_LINES)));
    }
    let started = m.get("started").and_then(Value::as_str).and_then(parse_timestamp);
    if let (Some(dir), Some(since)) = (reports, started) {
        m.insert("system_reports".into(), json!(system_reports(dir, since)));
    }
    let pid = m.get("pid").and_then(Value::as_u64).and_then(|p| u32::try_from(p).ok()).unwrap_or(0);
    let out = record_path(crashes, now, pid, "unclean-exit");
    match write_record(&out, &Value::Object(m)) {
        Ok(()) => {
            drop(file);
            if let Err(e) = std::fs::remove_file(path) {
                log::warn!("crash log: could not remove the marker {}: {e}", path.display());
            }
            Some(out)
        }
        Err(e) => {
            log::warn!("crash log: could not write {}: {e}", out.display());
            None
        }
    }
}

/// `2026-10-08T07:59:17.728Z` (what [`logging::timestamp`] writes) back to a time.
fn parse_timestamp(s: &str) -> Option<SystemTime> {
    let (date, time) = s.strip_suffix('Z')?.split_once('T')?;
    let mut d = date.split('-').map(str::parse::<i64>);
    let (y, mo, da) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    let (hms, ms) = time.split_once('.').unwrap_or((time, "0"));
    let mut t = hms.split(':').map(str::parse::<u64>);
    let (h, mi, se) = (t.next()?.ok()?, t.next()?.ok()?, t.next()?.ok()?);
    let ms: u64 = ms.parse().ok()?;
    // Howard Hinnant's days_from_civil.
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + da - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = u64::try_from(era * 146_097 + doe - 719_468).ok()?;
    let secs = days.checked_mul(86_400)?.checked_add(h * 3600 + mi * 60 + se)?;
    std::time::UNIX_EPOCH.checked_add(Duration::from_secs(secs) + Duration::from_millis(ms))
}

/// At start, with the log file attached: makes the folders, turns the markers of dead runs into
/// `unclean-exit` records (returned, oldest first) and starts this run's marker. Later calls do
/// nothing.
pub fn start(log_dir: &Path, info: RunInfo) -> Vec<PathBuf> {
    start_with(log_dir, info, system_reports_dir().as_deref())
}

fn start_with(log_dir: &Path, info: RunInfo, reports: Option<&Path>) -> Vec<PathBuf> {
    let mut run = RUN.lock().unwrap_or_else(PoisonError::into_inner);
    if run.is_some() {
        return Vec::new();
    }
    let (crashes, running) = (log_dir.join(CRASH_DIR), log_dir.join(RUNNING_DIR));
    for dir in [&crashes, &running] {
        if let Err(e) = std::fs::create_dir_all(dir) {
            log::warn!("crash log: no crash records this run: {}: {e}", dir.display());
            return Vec::new();
        }
    }
    let now = SystemTime::now();
    let mut markers: Vec<PathBuf> = std::fs::read_dir(&running)
        .map(|r| r.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect())
        .unwrap_or_default();
    markers.sort();
    let reaped: Vec<PathBuf> = markers.iter().filter_map(|m| reap(m, log_dir, &crashes, reports, now)).collect();
    let marker_path = running.join(format!("{}.json", info.pid));
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&marker_path);
    let mut marker = match file {
        Ok(f) => f,
        Err(e) => {
            log::warn!("crash log: no run marker this run: {}: {e}", marker_path.display());
            return reaped;
        }
    };
    if let Err(e) = marker.try_lock() {
        log::warn!("crash log: the run marker {} is held elsewhere: {e}", marker_path.display());
    }
    let crumb = Breadcrumb::default();
    if let Err(e) = rewrite(&mut marker, &marker_json(&info, &crumb, now)) {
        log::warn!("crash log: could not write {}: {e}", marker_path.display());
    }
    *run = Some(Run { info, crashes, marker_path, marker, crumb, written: None });
    reaped
}

/// The frame's breadcrumb: kept, and written to the marker when it changed (at most once a
/// second) or on the heartbeat.
pub fn observe(crumb: Breadcrumb) {
    let mut guard = RUN.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(run) = guard.as_mut() else { return };
    let now = Instant::now();
    let due = match &run.written {
        None => true,
        Some((last, at)) => {
            let gap = now.saturating_duration_since(*at);
            (gap >= MIN_WRITE_GAP && *last != crumb) || gap >= HEARTBEAT
        }
    };
    run.crumb = crumb;
    if !due {
        return;
    }
    let value = marker_json(&run.info, &run.crumb, SystemTime::now());
    if let Err(e) = rewrite(&mut run.marker, &value) {
        log::warn!("crash log: could not write {}: {e}", run.marker_path.display());
    }
    run.written = Some((run.crumb.clone(), now));
}

/// The run ends through the quit order: its marker goes, so the next start reports nothing.
pub fn finish() {
    let Some(run) = RUN.lock().unwrap_or_else(PoisonError::into_inner).take() else { return };
    drop(run.marker);
    if let Err(e) = std::fs::remove_file(&run.marker_path) {
        log::warn!("crash log: could not remove {}: {e}", run.marker_path.display());
    }
}

/// What a panic says, for its record.
pub struct PanicReport<'a> {
    pub thread: &'a str,
    pub message: String,
    pub location: Option<String>,
    pub backtrace: String,
}

/// Writes a `panic` record for this run; `None` without a run (no preferences, before [`start`])
/// or when the folder cannot be written. Never waits: a panic while the breadcrumb is being
/// written (on this thread or another) records the run without it.
pub fn record_panic(p: &PanicReport<'_>) -> Option<PathBuf> {
    let guard = match RUN.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(g)) => g.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return None,
    };
    let run = guard.as_ref()?;
    let now = SystemTime::now();
    let mut m = base(&run.info, &run.crumb, "panic", now);
    m.insert("thread".into(), json!(p.thread));
    m.insert("message".into(), json!(p.message));
    m.insert("location".into(), json!(p.location));
    m.insert("backtrace".into(), json!(p.backtrace));
    let path = record_path(&run.crashes, now, run.info.pid, "panic");
    write_record(&path, &Value::Object(m)).ok().map(|()| path)
}

/// Installs the hook that writes a `panic` record, then runs the hook it replaced (standard
/// error). Install it before the engine's: the engine's hook keeps audio-thread panics to itself
/// (it must not allocate there) and calls this one for every other panic.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "panic".into());
        let report = PanicReport {
            thread: thread.name().unwrap_or("unnamed"),
            message,
            location: info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())),
            backtrace: std::backtrace::Backtrace::force_capture().to_string(),
        };
        if let Some(path) = record_panic(&report) {
            log::error!("crash record written: {}", path.display());
        }
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use transit_test_support::TestDir;

    /// The tests share the process-wide run; each takes this first.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn info(pid: u32, log: Option<PathBuf>) -> RunInfo {
        RunInfo { version: "0.8.0".into(), build: "test".into(), pid, started: SystemTime::now(), log }
    }

    fn records(dir: &Path) -> Vec<Value> {
        let mut paths: Vec<PathBuf> = std::fs::read_dir(dir.join(CRASH_DIR)).unwrap().flatten().map(|e| e.path()).collect();
        paths.sort();
        paths.iter().map(|p| serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()).collect()
    }

    fn reset() {
        *RUN.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    #[test]
    fn a_dead_runs_marker_becomes_an_unclean_exit_record_and_a_live_ones_stays() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        reset();
        let dir = TestDir::created("crash-log-reap");
        let logs = dir.path();
        std::fs::create_dir_all(logs.join(RUNNING_DIR)).unwrap();
        // The dead run: its log (rotated to transit.1.log by this start) and its marker, unlocked.
        std::fs::write(logs.join("transit.1.log"), "line one\nplug-in editor opened: Keyscape\n").unwrap();
        let dead_info = info(4242, Some(logs.join(logging::LOG_FILE)));
        let crumb = Breadcrumb {
            session: Some("/x/song.transit".into()),
            plugins: vec!["Keyscape (VST3)".into()],
            editors: vec!["Keyscape".into()],
            last: Some("plugin.preset".into()),
        };
        std::fs::write(logs.join(RUNNING_DIR).join("4242.json"), marker_json(&dead_info, &crumb, SystemTime::now()).to_string()).unwrap();
        // A live run of another instance: its marker is held.
        let live = logs.join(RUNNING_DIR).join("4343.json");
        std::fs::write(&live, marker_json(&info(4343, None), &Breadcrumb::default(), SystemTime::now()).to_string()).unwrap();
        let held = File::open(&live).unwrap();
        held.lock().unwrap();
        // A system report written after the dead run started, and one before.
        let reports = TestDir::created("crash-log-reports");
        std::fs::write(reports.path().join("transit-2026-12-24-084849.ips"), "{}").unwrap();
        std::fs::write(reports.path().join("other-2026-12-24-084849.ips"), "{}").unwrap();

        let reaped = start_with(logs, info(5000, Some(logs.join(logging::LOG_FILE))), Some(reports.path()));

        assert_eq!(reaped.len(), 1, "only the dead run is reported: {reaped:?}");
        let all = records(logs);
        assert_eq!(all.len(), 1);
        let r = &all[0];
        assert_eq!(r["kind"], "unclean-exit");
        assert_eq!(r["pid"], 4242);
        assert_eq!(r["session"], "/x/song.transit");
        assert_eq!(r["plugins"][0], "Keyscape (VST3)");
        assert_eq!(r["last"], "plugin.preset");
        assert_eq!(r["log"], logs.join("transit.1.log").display().to_string());
        assert_eq!(r["log_tail"][1], "plug-in editor opened: Keyscape");
        let sys = r["system_reports"].as_array().unwrap();
        assert_eq!(sys.len(), 1, "{sys:?}");
        assert!(sys[0].as_str().unwrap().ends_with("transit-2026-12-24-084849.ips"));
        assert!(!logs.join(RUNNING_DIR).join("4242.json").exists(), "the dead marker is removed");
        assert!(live.exists(), "the live marker stays");
        assert!(logs.join(RUNNING_DIR).join("5000.json").exists(), "this run has its marker");

        // A clean exit removes this run's marker: the next start reports nothing for it.
        finish();
        assert!(!logs.join(RUNNING_DIR).join("5000.json").exists());
        drop(held);
        reset();
    }

    #[test]
    fn a_run_that_does_not_finish_is_reported_by_the_next_start_with_its_breadcrumb() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        reset();
        let dir = TestDir::created("crash-log-unfinished");
        let logs = dir.path();
        assert!(start_with(logs, info(6000, None), None).is_empty());
        let crumb = Breadcrumb { session: Some("/y/a.transit".into()), plugins: vec!["Surge XT (CLAP)".into()], ..Breadcrumb::default() };
        observe(crumb);
        // The process dies here: no `finish`. Its lock goes with it (the file is closed).
        reset();
        let reaped = start_with(logs, info(6001, None), None);
        assert_eq!(reaped.len(), 1);
        let r = &records(logs)[0];
        assert_eq!(r["kind"], "unclean-exit");
        assert_eq!(r["pid"], 6000);
        assert_eq!(r["session"], "/y/a.transit");
        assert_eq!(r["plugins"][0], "Surge XT (CLAP)");
        assert!(r["last_seen"].is_string());
        finish();
        reset();
    }

    #[test]
    fn a_panic_record_has_the_panic_and_the_breadcrumb() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        reset();
        let dir = TestDir::created("crash-log-panic");
        let logs = dir.path();
        start_with(logs, info(7000, None), None);
        observe(Breadcrumb { session: Some("/z/b.transit".into()), last: Some("track.add".into()), ..Breadcrumb::default() });
        let path = record_panic(&PanicReport {
            thread: "main",
            message: "index out of bounds".into(),
            location: Some("crates/x/src/lib.rs:10:5".into()),
            backtrace: "0: frame".into(),
        })
        .unwrap();
        assert!(path.file_name().unwrap().to_string_lossy().ends_with("-7000-panic.json"), "{}", path.display());
        let r = &records(logs)[0];
        assert_eq!(r["kind"], "panic");
        assert_eq!(r["thread"], "main");
        assert_eq!(r["message"], "index out of bounds");
        assert_eq!(r["location"], "crates/x/src/lib.rs:10:5");
        assert_eq!(r["session"], "/z/b.transit");
        assert_eq!(r["last"], "track.add");
        finish();
        reset();
    }

    #[test]
    fn times_round_trip_and_names_sort() {
        let t = std::time::UNIX_EPOCH + Duration::from_millis(1_798_130_610_123);
        assert_eq!(parse_timestamp(&logging::timestamp(t)), Some(t));
        assert_eq!(file_stamp(t), "20261224T164330Z");
        assert_eq!(parse_timestamp("nonsense"), None);
    }
}
