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
//!   exits in good order ([`finish`]: it quit, or it closed because the graphics device was lost). A
//!   run that a panic ended leaves its marker too, saying so, however orderly the shutdown after it was. The OS lets go of the lock of a process that died
//!   however it died, so the next start ([`start`]) tells a dead run's marker (its lock can be
//!   taken) from a live one's (another instance running), turns each dead one into a record with
//!   the tail of that run's log and, on macOS, the system crash reports written since it started,
//!   and removes it.
//!
//! The marker carries the breadcrumb the frame keeps current ([`observe`]): the session file, the
//! hosted plug-ins in it, their open editor windows and the last command. It is written when that
//! changes and on a heartbeat (`last_seen`), never more than once a second. It is made under a
//! temporary name, locked, and only then given its name, so another instance starting at the same
//! moment never finds it unlocked; [`finish`] removes it before letting go of the lock.
//!
//! Bounds: a panic the app catches and goes on from can recur every frame, so a run writes one
//! record per panic location (counting the repeats in it) and at most [`MAX_PANIC_RECORDS`]; the
//! backtrace is only captured for a record that is written. A panic record does not know whether
//! the app went on: [`finish`] marks this run's records with how the run ended ([`Ending`]): `"run_ended":
//! "quit"`, `"panic"` or `"graphics device lost"`; a record without it belongs to a run that died (its
//! `unclean-exit` record has the same pid) or still runs. Each start
//! keeps the newest [`KEEP_RECORDS`] records.
//!
//! Privacy: people attach these files to bug reports, so every text in a record is redacted as `transit
//! --report` redacts its own (the home folder, the user's and the computer's names) when it is written, and
//! a panic's message is cut to [`MAX_MESSAGE`]. A marker keeps its paths as they are, because the next start
//! has to find the log by them; it is no record and goes away.
//!
//! Off by default: `main` starts any of this only when Help > Keep Crash Records was on
//! (`UiState::crash_records`) as the run began. Nothing here panics, and a folder that cannot be
//! written only costs the records: every failure is logged and the app goes on. Runs without
//! preferences keep no records (as they keep no log file).

use crate::logging;
use serde_json::{Value, json};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};
use transit_ui_studio::diagnostics::Redaction;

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
/// The most `panic` records one run writes (one per panic location).
pub const MAX_PANIC_RECORDS: usize = 20;
/// The characters of a panic's message a record keeps.
pub const MAX_MESSAGE: usize = 2_000;
/// The records a start keeps, the newest.
pub const KEEP_RECORDS: usize = 100;
/// A marker (or a marker being made) this young that cannot be read may be another start's at
/// work: left alone.
const YOUNG: Duration = Duration::from_secs(10);
/// The name a marker is made under before it is locked and named.
const MAKING: &str = "new";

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
    /// This run's panic records: (location, record, times it happened).
    panics: Vec<(String, PathBuf, u64)>,
    /// Panics past [`MAX_PANIC_RECORDS`] places, counted in the last record.
    unrecorded: u64,
}

static RUN: Mutex<Option<Run>> = Mutex::new(None);

/// How a run that got to its own shutdown ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// Through the quit order.
    Quit,
    /// The graphics device was lost and the app closed in good order: no crash.
    GraphicsLost,
    /// A panic nothing went on from: a crash, though the shutdown after it was orderly.
    Panic,
}

impl Ending {
    fn text(self) -> &'static str {
        match self {
            Ending::Quit => "quit",
            Ending::GraphicsLost => "graphics device lost",
            Ending::Panic => "panic",
        }
    }
}

/// `value` with every text in it redacted.
fn redacted(value: &Value, redaction: &Redaction) -> Value {
    match value {
        Value::String(s) => Value::String(redaction.apply(s)),
        Value::Array(a) => a.iter().map(|v| redacted(v, redaction)).collect(),
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), redacted(v, redaction))).collect()),
        other => other.clone(),
    }
}

/// The names to hide, read from the environment and the system once.
fn hidden_names() -> &'static Redaction {
    static NAMES: OnceLock<Redaction> = OnceLock::new();
    NAMES.get_or_init(Redaction::from_env)
}

/// At most [`MAX_MESSAGE`] characters of a panic's message, saying so when it is cut. Redacted first: a cut
/// through a name would leave a part of it standing.
fn cut(message: &str) -> String {
    let message = hidden_names().apply(message);
    match message.char_indices().nth(MAX_MESSAGE) {
        Some((at, _)) => format!("{} [cut]", message.get(..at).unwrap_or_default()),
        None => message,
    }
}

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

/// Every record is written here, so none leaves with a name in it.
fn write_record(path: &Path, record: &Value) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(&redacted(record, hidden_names())).map_err(std::io::Error::other)?;
    std::fs::write(path, text + "\n")
}

/// Rewrites the record at `path` with `change` applied; a record that cannot be read is left.
fn update_record(path: &Path, change: impl FnOnce(&mut serde_json::Map<String, Value>)) {
    let Some(Value::Object(mut m)) = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()) else { return };
    change(&mut m);
    if let Err(e) = write_record(path, &Value::Object(m)) {
        log::warn!("crash log: could not update {}: {e}", path.display());
    }
}

/// Removes the oldest records past [`KEEP_RECORDS`] (the names sort by time).
fn prune(crashes: &Path) {
    let mut names: Vec<PathBuf> = std::fs::read_dir(crashes)
        .map(|r| r.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect())
        .unwrap_or_default();
    if names.len() <= KEEP_RECORDS {
        return;
    }
    names.sort();
    for old in &names[..names.len() - KEEP_RECORDS] {
        if let Err(e) = std::fs::remove_file(old) {
            log::warn!("crash log: could not remove the old record {}: {e}", old.display());
        }
    }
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

/// The time on the first line of a log file (each run's log starts with a line stamped as it
/// opens).
fn log_opened(path: &Path) -> Option<SystemTime> {
    let mut head = [0u8; 64];
    let n = File::open(path).ok()?.read(&mut head).ok()?;
    let text = String::from_utf8_lossy(&head[..n]);
    parse_timestamp(text.split_whitespace().next()?)
}

/// Where a dead run's log is now. A run writes `transit.log`, and every later start (of this
/// instance or another) moves it one number up, so the file is found by its first line's time,
/// which is the run's start (within [`YOUNG`]). `Err` with the path the run wrote when no kept
/// log is that run's: rotated away.
fn dead_run_log(marker_log: &str, started: Option<SystemTime>, log_dir: &Path) -> Result<PathBuf, PathBuf> {
    let path = PathBuf::from(marker_log);
    if path != log_dir.join(logging::LOG_FILE) {
        return Ok(path);
    }
    let Some(started) = started else { return Err(path) };
    let gap = |t: SystemTime| t.duration_since(started).unwrap_or_else(|e| e.duration());
    (0..=logging::KEEP)
        .map(|n| if n == 0 { log_dir.join(logging::LOG_FILE) } else { log_dir.join(format!("transit.{n}.log")) })
        .filter_map(|p| log_opened(&p).map(|t| (gap(t), p)))
        .filter(|(g, _)| *g <= YOUNG)
        .min_by_key(|(g, _)| *g)
        .map(|(_, p)| p)
        .ok_or(path)
}

/// How old the file at `path` is (zero when unknown, so it counts as young).
fn age(path: &Path, now: SystemTime) -> Duration {
    std::fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|t| now.duration_since(t).ok()).unwrap_or_default()
}

/// Turns the marker at `path` into an `unclean-exit` record when no live process holds it. Returns
/// the record written.
fn reap(path: &Path, log_dir: &Path, crashes: &Path, reports: Option<&Path>, now: SystemTime) -> Option<PathBuf> {
    let file = std::fs::OpenOptions::new().read(true).write(true).open(path).ok()?;
    reap_open(file, path, log_dir, crashes, reports, now)
}

/// [`reap`] with the marker already open (a run may finish between the open and the lock).
fn reap_open(mut file: File, path: &Path, log_dir: &Path, crashes: &Path, reports: Option<&Path>, now: SystemTime) -> Option<PathBuf> {
    if file.try_lock().is_err() {
        return None; // a live run (another instance) holds it
    }
    // A run removes its marker before it lets go of the lock: a marker gone by now was a run that
    // finished between the open and the lock, not a dead one.
    if !path.exists() {
        return None;
    }
    let mut text = String::new();
    let marker = file.read_to_string(&mut text).ok().and_then(|_| serde_json::from_str::<Value>(&text).ok());
    let mut m = match marker {
        Some(Value::Object(m)) => m,
        // Unreadable and young: another start may be making it (a marker from before markers were
        // made under a temporary name). Unreadable and old: reported as such.
        _ if age(path, now) < YOUNG => return None,
        _ => {
            let mut m = serde_json::Map::new();
            let pid = path.file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse::<u32>().ok());
            m.insert("pid".into(), json!(pid));
            m.insert("note".into(), json!("the run's marker could not be read"));
            m
        }
    };
    m.insert("kind".into(), json!("unclean-exit"));
    m.insert("time".into(), json!(logging::timestamp(now)));
    let started = m.get("started").and_then(Value::as_str).and_then(parse_timestamp);
    match m.get("log").and_then(Value::as_str).map(|l| dead_run_log(l, started, log_dir)) {
        Some(Ok(log)) => {
            m.insert("log".into(), json!(log.display().to_string()));
            m.insert("log_tail".into(), json!(transit_ui_studio::diagnostics::tail_log(&log, LOG_TAIL_LINES)));
        }
        Some(Err(gone)) => {
            m.insert("log".into(), json!(gone.display().to_string()));
            m.insert("log_note".into(), json!("this run's log has rotated away (three are kept)"));
        }
        None => {}
    }
    if let (Some(dir), Some(since)) = (reports, started) {
        m.insert("system_reports".into(), json!(system_reports(dir, since)));
    }
    let pid = m.get("pid").and_then(Value::as_u64).and_then(|p| u32::try_from(p).ok()).unwrap_or(0);
    let out = record_path(crashes, now, pid, "unclean-exit");
    match write_record(&out, &Value::Object(m)) {
        Ok(()) => {
            if let Err(e) = std::fs::remove_file(path) {
                log::warn!("crash log: could not remove the marker {}: {e}", path.display());
            }
            drop(file);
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
    prune(&crashes);
    remove_abandoned(&running, now);
    let marker_path = running.join(format!("{}.json", info.pid));
    let crumb = Breadcrumb::default();
    let marker = match make_marker(&marker_path, &marker_json(&info, &crumb, now)) {
        Ok(f) => f,
        Err(e) => {
            log::warn!("crash log: no run marker this run: {}: {e}", marker_path.display());
            return reaped;
        }
    };
    *run = Some(Run { info, crashes, marker_path, marker, crumb, written: None, panics: Vec::new(), unrecorded: 0 });
    reaped
}

/// Makes the marker at `path`, locked and written before it has its name, and keeps it open.
fn make_marker(path: &Path, value: &Value) -> std::io::Result<File> {
    let making = path.with_extension(MAKING);
    let mut file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&making)?;
    file.try_lock().map_err(std::io::Error::other)?;
    rewrite(&mut file, value)?;
    std::fs::rename(&making, path)?;
    Ok(file)
}

/// Removes markers a start left half made (it died between making and naming one).
fn remove_abandoned(running: &Path, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(running) else { return };
    for p in entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == MAKING)) {
        let free = File::open(&p).is_ok_and(|f| f.try_lock().is_ok());
        if free && age(&p, now) >= YOUNG {
            let _ = std::fs::remove_file(&p);
        }
    }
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

/// The run ends, with its shutdown done or about to be. In good order its marker goes, so the next start
/// reports nothing; ended by a panic, the marker stays and says so, and the next start makes a record of it.
/// The first call counts.
pub fn finish(ending: Ending) {
    let Some(mut run) = RUN.lock().unwrap_or_else(PoisonError::into_inner).take() else { return };
    if ending == Ending::Panic {
        let mut marker = marker_json(&run.info, &run.crumb, SystemTime::now());
        if let Value::Object(m) = &mut marker {
            m.insert("ended_by".into(), json!(ending.text()));
        }
        if let Err(e) = rewrite(&mut run.marker, &marker) {
            log::warn!("crash log: could not write {}: {e}", run.marker_path.display());
        }
    } else if let Err(e) = std::fs::remove_file(&run.marker_path) {
        // The marker goes while it is still locked (see `reap_open`), then the lock.
        log::warn!("crash log: could not remove {}: {e}", run.marker_path.display());
    }
    drop(run.marker);
    let last = run.panics.len().saturating_sub(1);
    for (i, (_, path, repeats)) in run.panics.iter().enumerate() {
        update_record(path, |m| {
            m.insert("repeats".into(), json!(repeats));
            m.insert("run_ended".into(), json!(ending.text()));
            if i == last && run.unrecorded > 0 {
                m.insert("more_panics_not_recorded".into(), json!(run.unrecorded));
            }
        });
    }
}

/// What a panic says, for its record.
#[cfg(test)]
pub struct PanicReport<'a> {
    pub thread: &'a str,
    pub message: String,
    pub location: Option<String>,
    pub backtrace: String,
}

/// Writes a `panic` record for this run; `None` without a run (no preferences, before [`start`])
/// or when the folder cannot be written. Never waits: a panic while the breadcrumb is being
/// written (on this thread or another) records the run without it.
#[cfg(test)]
pub fn record_panic(p: &PanicReport<'_>) -> Option<PathBuf> {
    record_panic_with(p.thread, &p.message, p.location.as_deref(), || p.backtrace.clone())
}

/// [`record_panic`], capturing the backtrace only for a record it writes. A panic at a location
/// this run recorded already is counted in that record (rewritten at the 2nd, 4th, 8th …
/// occurrence, and by [`finish`]); past [`MAX_PANIC_RECORDS`] locations panics are counted in the
/// last record. Returns the record when it wrote a new one.
fn record_panic_with(thread: &str, message: &str, location: Option<&str>, backtrace: impl FnOnce() -> String) -> Option<PathBuf> {
    let mut guard = match RUN.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(g)) => g.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return None,
    };
    let run = guard.as_mut()?;
    let key = location.unwrap_or("unknown");
    if let Some((_, path, repeats)) = run.panics.iter_mut().find(|(l, _, _)| l == key) {
        *repeats += 1;
        if repeats.is_power_of_two() {
            let n = *repeats;
            update_record(path, |m| {
                m.insert("repeats".into(), json!(n));
            });
        }
        return None;
    }
    if run.panics.len() >= MAX_PANIC_RECORDS {
        run.unrecorded += 1;
        if run.unrecorded.is_power_of_two()
            && let Some((_, path, _)) = run.panics.last()
        {
            let n = run.unrecorded;
            update_record(path, |m| {
                m.insert("more_panics_not_recorded".into(), json!(n));
            });
        }
        return None;
    }
    let now = SystemTime::now();
    let mut m = base(&run.info, &run.crumb, "panic", now);
    m.insert("thread".into(), json!(thread));
    m.insert("message".into(), json!(cut(message)));
    m.insert("location".into(), json!(location));
    m.insert("backtrace".into(), json!(backtrace()));
    m.insert("repeats".into(), json!(1));
    let path = record_path(&run.crashes, now, run.info.pid, "panic");
    write_record(&path, &Value::Object(m)).ok()?;
    run.panics.push((key.to_owned(), path.clone(), 1));
    Some(path)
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
        let location = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
        let backtrace = || std::backtrace::Backtrace::force_capture().to_string();
        if let Some(path) = record_panic_with(thread.name().unwrap_or("unnamed"), &message, location.as_deref(), backtrace) {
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
        // The dead run: its log (rotated to transit.1.log by this start, its first line stamped as
        // the run started) and its marker, unlocked.
        let dead_info = info(4242, Some(logs.join(logging::LOG_FILE)));
        let first = format!("{} INFO  [main] transit: transit 0.8.0", logging::timestamp(dead_info.started));
        std::fs::write(logs.join("transit.1.log"), format!("{first}\nplug-in editor opened: Keyscape\n")).unwrap();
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
        // A file system stamps files by a clock of its own, which can be a little behind this one: said here.
        let report = File::options().write(true).open(reports.path().join("transit-2026-12-24-084849.ips")).unwrap();
        report.set_modified(dead_info.started + Duration::from_secs(1)).unwrap();
        let old = reports.path().join("transit-2026-12-23-080000.ips");
        std::fs::write(&old, "{}").unwrap();
        File::options().write(true).open(&old).unwrap().set_modified(dead_info.started - Duration::from_secs(1)).unwrap();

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
        finish(Ending::Quit);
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
        finish(Ending::Quit);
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
        finish(Ending::Quit);
        reset();
    }

    #[test]
    fn a_record_hides_names_and_a_long_message_is_cut() {
        let names = Redaction { home: Some("/home/alice".into()), user: Some("alice".into()), ..Redaction::default() };
        let record = json!({
            "session": "/home/alice/Music/a.transit", "pid": 7,
            "log_tail": ["opened /home/alice/b.wav", "INFO user alice"], "nested": {"log": "/home/alice/logs"},
        });
        let hidden = redacted(&record, &names);
        assert_eq!(
            hidden,
            json!({"session": "~/Music/a.transit", "pid": 7, "log_tail": ["opened ~/b.wav", "INFO user <user>"], "nested": {"log": "~/logs"}})
        );
        assert_eq!(cut("short"), "short");
        let long = cut(&"\u{e9}".repeat(MAX_MESSAGE + 5));
        assert!(long.ends_with(" [cut]") && long.chars().count() == MAX_MESSAGE + 6);
    }

    #[test]
    fn a_lost_graphics_device_is_no_crash_and_a_panic_that_ended_the_run_is_one() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        reset();
        let dir = TestDir::created("crash-log-endings");
        let logs = dir.path();
        start_with(logs, info(7200, None), None);
        finish(Ending::GraphicsLost);
        assert_eq!(start_with(logs, info(7201, None), None), Vec::<PathBuf>::new(), "an orderly close is no crash");
        record_panic(&report("crates/x/src/lib.rs:1:1"));
        finish(Ending::Panic);
        // What the exit does after it changes nothing.
        finish(Ending::Quit);
        let ended = &records(logs)[0];
        assert_eq!(ended["run_ended"], "panic", "{ended}");
        assert_eq!(start_with(logs, info(7202, None), None).len(), 1);
        let all = records(logs);
        let next = all.iter().find(|r| r["kind"] == "unclean-exit").unwrap();
        assert_eq!((&next["pid"], &next["ended_by"]), (&json!(7201), &json!("panic")), "{next}");
        finish(Ending::Quit);
        reset();
    }

    fn report(location: &str) -> PanicReport<'static> {
        PanicReport { thread: "main", message: "boom".into(), location: Some(location.into()), backtrace: "0: frame".into() }
    }

    #[test]
    fn a_panic_that_recurs_writes_one_record_that_counts_it_and_a_run_writes_at_most_twenty() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        reset();
        let dir = TestDir::created("crash-log-panic-bound");
        let logs = dir.path();
        start_with(logs, info(7100, None), None);
        // A panic the frame catches and goes on from (`StudioApp::guarded`) recurs every frame.
        for _ in 0..10 {
            record_panic(&report("crates/x/src/lib.rs:1:1"));
        }
        assert_eq!(records(logs).len(), 1, "one record for one place");
        // Many places: a run keeps at most twenty records.
        for i in 0..30 {
            record_panic(&report(&format!("crates/x/src/lib.rs:{}:1", i + 2)));
        }
        assert_eq!(records(logs).len(), 20, "a run writes at most twenty panic records");
        // The backtrace (slow) is only captured for a record that is written.
        let captured = std::cell::Cell::new(0);
        record_panic_with("main", "boom", Some("crates/x/src/lib.rs:1:1"), || {
            captured.set(captured.get() + 1);
            String::new()
        });
        assert_eq!(captured.get(), 0, "a repeat captures no backtrace");
        // The run quits through its quit order: its records say it went on, with the counts.
        finish(Ending::Quit);
        let all = records(logs);
        let first = all.iter().find(|r| r["location"] == "crates/x/src/lib.rs:1:1").unwrap();
        assert_eq!(first["repeats"], 11, "{first}");
        assert_eq!(first["run_ended"], "quit", "{first}");
        let last = all.iter().find(|r| r["location"] == "crates/x/src/lib.rs:20:1").unwrap();
        assert_eq!(last["more_panics_not_recorded"], 11, "{last}");
        reset();
    }

    #[test]
    fn a_start_keeps_the_newest_hundred_records() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        reset();
        let dir = TestDir::created("crash-log-prune");
        let logs = dir.path();
        std::fs::create_dir_all(logs.join(CRASH_DIR)).unwrap();
        for i in 0..105 {
            std::fs::write(logs.join(CRASH_DIR).join(format!("2026122{}T{i:06}Z-1-panic.json", i / 100)), "{}").unwrap();
        }
        start_with(logs, info(7200, None), None);
        let mut names: Vec<String> =
            std::fs::read_dir(logs.join(CRASH_DIR)).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names.len(), 100);
        assert_eq!(names[0], "20261220T000005Z-1-panic.json", "the oldest five went");
        finish(Ending::Quit);
        reset();
    }

    #[test]
    fn a_marker_still_being_made_by_another_start_is_left_alone() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        reset();
        let dir = TestDir::created("crash-log-young");
        let logs = dir.path();
        std::fs::create_dir_all(logs.join(RUNNING_DIR)).unwrap();
        // Another instance starting at the same moment: its marker exists, empty, not locked yet.
        let other = logs.join(RUNNING_DIR).join("8100.json");
        std::fs::write(&other, "").unwrap();
        let reaped = start_with(logs, info(8200, None), None);
        assert!(reaped.is_empty(), "{reaped:?}");
        assert!(other.exists(), "the other run's marker stays");
        finish(Ending::Quit);
        reset();
    }

    #[test]
    fn a_run_that_finishes_while_another_start_opens_its_marker_is_not_reported() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        reset();
        let dir = TestDir::created("crash-log-finishing");
        let logs = dir.path();
        start_with(logs, info(8300, None), None);
        let marker = logs.join(RUNNING_DIR).join("8300.json");
        // Another start opens the marker; this run quits before that start takes the lock.
        let opened = std::fs::OpenOptions::new().read(true).write(true).open(&marker).unwrap();
        finish(Ending::Quit);
        reset();
        let r = reap_open(opened, &marker, logs, &logs.join(CRASH_DIR), None, SystemTime::now());
        assert_eq!(r, None, "a run that quit is not an unclean exit");
        assert!(records(logs).is_empty());
    }

    #[test]
    fn each_dead_run_gets_the_log_it_wrote_wherever_rotation_moved_it() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        reset();
        let dir = TestDir::created("crash-log-logs");
        let logs = dir.path();
        std::fs::create_dir_all(logs.join(RUNNING_DIR)).unwrap();
        // Two runs died before this start, each writing transit.log in its time; two rotations
        // moved the older to transit.2.log and the newer to transit.1.log.
        let t1 = std::time::UNIX_EPOCH + Duration::from_secs(1_798_130_000);
        let t2 = t1 + Duration::from_secs(600);
        for (n, t, line) in [(2, t1, "first run"), (1, t2, "second run")] {
            let text = format!("{} INFO  [main] transit: transit 0.8.0\n{line}\n", logging::timestamp(t));
            std::fs::write(logs.join(format!("transit.{n}.log")), text).unwrap();
        }
        for (pid, t) in [(9001, t1), (9002, t2)] {
            let i = RunInfo { started: t, ..info(pid, Some(logs.join(logging::LOG_FILE))) };
            std::fs::write(logs.join(RUNNING_DIR).join(format!("{pid}.json")), marker_json(&i, &Breadcrumb::default(), t).to_string()).unwrap();
        }
        let reaped = start_with(logs, info(9003, Some(logs.join(logging::LOG_FILE))), None);
        assert_eq!(reaped.len(), 2);
        let all = records(logs);
        let of = |pid: u64| all.iter().find(|r| r["pid"] == pid).unwrap().clone();
        assert_eq!(of(9001)["log"], logs.join("transit.2.log").display().to_string());
        assert_eq!(of(9001)["log_tail"][1], "first run");
        assert_eq!(of(9002)["log"], logs.join("transit.1.log").display().to_string());
        assert_eq!(of(9002)["log_tail"][1], "second run");
        finish(Ending::Quit);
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
