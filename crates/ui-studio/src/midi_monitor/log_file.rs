//! Log to File (#805): the MIDI Monitor's lines, written to one new file per run.
//!
//! Where the tap is: the file is fed from the UI thread, from the same drain that fills the
//! window ([`super::State::ingest`]), after the producers' rings. Nothing here runs on the audio
//! thread, the MIDI input callback, the ingress worker or the output thread, and the producers
//! gained no allocation and no lock: they still do the one wait-free ring push they did for the
//! window. The only producer-side difference while a log runs is that the Clock switch on the taps
//! is on (`Player::set_midi_monitor`, two relaxed stores per frame), so Clock reaches the ring and
//! the log whatever the window lists.
//!
//! From the UI thread a line goes into a bounded queue ([`QUEUE_LINES`]) with `try_send` (never
//! blocks); a writer thread owns the file. A line that does not fit is counted, not delayed. The
//! writer puts the count in the file where it was seen and again in the footer.
//!
//! Lines can also be lost before the UI thread sees them: each tap's ring holds 4096 events and
//! the window takes at most [`super::PER_FRAME`] per ring per frame, so more than 4096 events
//! arriving between two drains (a UI stall) overwrite nothing but are dropped and counted by the
//! ring. The log reads those counters too ([`Logger::note_ring_lost`]) and writes them with the
//! others.
//!
//! The file holds nothing that names the person or the machine: the header is built from the
//! facts listed in [`Facts`], and the whole header also goes through [`Redaction`]. It never
//! prints the log's own path.

use crate::diagnostics::Redaction;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};

/// Logging stops at this many bytes (64 MB: about a million lines, hours of busy traffic).
pub const MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Lines the queue to the writer holds.
pub const QUEUE_LINES: usize = 16_384;
/// The folder inside the settings folder, beside `transit.log`.
pub const DIR: &str = "logs";
pub(super) const FILE_PREFIX: &str = "midi-monitor-";

/// What the writer and the window share.
#[derive(Default)]
struct Shared {
    bytes: AtomicU64,
    lines: AtomicU64,
    capped: AtomicBool,
    queue_lost: AtomicU64,
    ring_lost_in: AtomicU64,
    ring_lost_out: AtomicU64,
    /// The first write error, in words.
    failed: Mutex<Option<String>>,
}

/// What the window shows of a running or finished log.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub bytes: u64,
    pub lines: u64,
    /// The size cap was reached; nothing more is written.
    pub capped: bool,
    /// The file could not be written: why.
    pub failed: Option<String>,
    /// Events not in the file: not queued, dropped by the input ring, dropped by the output ring.
    pub lost: (u64, u64, u64),
}

impl Status {
    /// Events that are missing from the file, all causes.
    pub fn lost_total(&self) -> u64 {
        self.lost.0 + self.lost.1 + self.lost.2
    }
}

/// A port as the header lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct PortFact {
    pub name: String,
    pub input: bool,
    /// The sync mode (an input) or the sync messages sent (an output), in words.
    pub sync: String,
    /// The input or output delay in milliseconds.
    pub delay_ms: f32,
}

/// Everything the header prints. No field can hold the computer's or the person's name; the
/// header test checks that the text holds neither.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    pub version: String,
    pub build: String,
    /// The system's name and version, read before the log starts ([`OsName`]).
    pub os: String,
    pub midi_backend: String,
    pub ports: Vec<PortFact>,
    /// The device in use, its audio system, rate and buffer, in words.
    pub audio: String,
    /// The Middle C setting the notes are named in (`C3` or `C4`).
    pub middle_c: String,
    pub tempo: String,
    pub loop_range: String,
    /// Seconds since the Unix epoch, printed as UTC.
    pub started: u64,
}

/// `YYYYMMDD-HHMMSS` of `secs` since the Unix epoch, UTC.
pub fn stamp(secs: u64) -> String {
    let (y, m, d, hh, mm, ss) = civil(secs);
    format!("{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}")
}

/// `YYYY-MM-DD HH:MM:SS UTC` of `secs`.
pub fn utc_text(secs: u64) -> String {
    let (y, m, d, hh, mm, ss) = civil(secs);
    format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02} UTC")
}

fn civil(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let rem = (secs % 86_400) as u32;
    // Days since 1970-01-01 to a civil date (proleptic Gregorian).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d, rem / 3600, rem / 60 % 60, rem % 60)
}

/// `812 B`, `1.5 KB`, `34.2 MB`.
pub fn size_text(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < KB * KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{:.1} MB", b / (KB * KB))
    }
}

/// The header; the writer ends it with the blank line before the first log line.
pub fn header_text(f: &Facts) -> String {
    let mut o = String::from("transit MIDI Monitor log\n");
    o.push_str(&format!("Started: {}\n", utc_text(f.started)));
    o.push_str(&format!("transit: {}{}\n", f.version, if f.build.is_empty() { String::new() } else { format!(" (build {})", f.build) }));
    o.push_str(&format!("OS: {} ({})\n", f.os, std::env::consts::ARCH));
    o.push_str(&format!("MIDI backend: {}\n", if f.midi_backend.is_empty() { "none (MIDI is not running)" } else { &f.midi_backend }));
    o.push_str(&format!("Audio: {}\n", f.audio));
    o.push_str(&format!("Tempo when logging started: {}\n", f.tempo));
    o.push_str(&format!("Loop when logging started: {}\n", f.loop_range));
    o.push_str(&format!("Ports ({}):\n", f.ports.len()));
    for p in &f.ports {
        o.push_str(&format!("  {} \u{b7} {} \u{b7} sync: {} \u{b7} delay {} ms\n", if p.input { "In " } else { "Out" }, p.name, p.sync, p.delay_ms));
    }
    o.push_str(&format!(
        "Size limit: {} (logging stops there and says so in the file)\n\
         Lines are the Monitor's lines with each message's bytes in brackets and its host time in nanoseconds.\n\
         The window's filters, Pause and Learn do not apply: every message the Monitor receives is listed, Clock pulses included.\n\
         Time column: when the window took the event (the transport position while playing, the UTC time of day (Z) while stopped), at frame resolution.\n\
         host_ns: the event's own time in nanoseconds on transit's host clock: when it arrived (In) or was sent (Out).\n\
         Notes are named with Middle C = {}.\n\
         SysEx rows give the total length and the first 64 bytes.\n",
        size_text(MAX_BYTES),
        f.middle_c
    ));
    o
}

/// The header as the file carries it: the facts, redacted, with the "Hidden names" line right under the title (it holds
/// kinds, never names, so it is added after the redaction).
pub fn full_header(f: &Facts, redaction: &Redaction) -> String {
    let mut header = redaction.apply(&header_text(f));
    header.insert_str(header.find('\n').map_or(0, |i| i + 1), &format!("{}\n", redaction.hidden_names_line()));
    header
}

/// What a run needs beyond its facts; tests change the cap, the queue and the writer's start.
pub struct Options {
    pub cap: u64,
    pub queue: usize,
    /// Tests only: the writer does not take a line from the queue until this arrives, so a full
    /// queue can be driven without timing.
    pub hold: Option<Receiver<()>>,
    /// What every line and the header are passed through: the user name, the home folder and the
    /// computer's name never reach the file.
    pub redaction: Redaction,
    /// Creates the log file; it must fail with `AlreadyExists` for a name that is taken. Tests
    /// swap it to make the system refuse.
    pub create: fn(&Path) -> std::io::Result<File>,
    /// Tests only: where the writer writes instead of the file.
    pub sink: Option<Box<dyn Write + Send>>,
}

fn create_new(path: &Path) -> std::io::Result<File> {
    std::fs::OpenOptions::new().write(true).create_new(true).open(path)
}

/// What a log redacts unless told otherwise: this process's user, home folder and computer names. Tests redact nothing
/// unless a test names the set, so they do not depend on the machine they run on (a user or host called `test`, `build`
/// or `transit` would rewrite the text they look for).
fn default_redaction() -> Redaction {
    if cfg!(test) { Redaction::default() } else { Redaction::from_env() }
}

impl Default for Options {
    fn default() -> Self {
        Self { cap: MAX_BYTES, queue: QUEUE_LINES, hold: None, redaction: default_redaction(), create: create_new, sink: None }
    }
}

/// What the queue carries.
enum Msg {
    Line(String),
    /// The last message: why the log ended. It travels in the queue, behind every line, so the
    /// footer always has it.
    End(String),
    /// Tests: the writer flushes and answers, so a test knows everything queued so far was seen.
    #[cfg(test)]
    Settle(SyncSender<()>),
}

/// A running log: the queue's sending end and the writer thread.
pub struct Logger {
    tx: Option<SyncSender<Msg>>,
    shared: Arc<Shared>,
    join: Option<std::thread::JoinHandle<()>>,
    path: PathBuf,
    cap: u64,
    redaction: Redaction,
}

/// The file name of a run started at `secs`, `n` times over in the same second.
fn file_name(secs: u64, n: u32) -> String {
    if n == 0 { format!("{FILE_PREFIX}{}.log", stamp(secs)) } else { format!("{FILE_PREFIX}{}-{}.log", stamp(secs), n + 1) }
}

impl Logger {
    /// Creates a new file in `dir` (never an existing one) and starts the writer. The header is
    /// the first thing in the file.
    pub fn start(dir: &Path, facts: Facts, options: Options) -> Result<Logger, String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("the logs folder could not be made: {e}"))?;
        let mut created = None;
        for n in 0..1000 {
            let path = dir.join(file_name(facts.started, n));
            match (options.create)(&path) {
                Ok(file) => {
                    created = Some((file, path));
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("the log file could not be created: {e}")),
            }
        }
        let (file, path) = created.ok_or_else(|| "every log file name of this second is taken".to_owned())?;
        let out: Box<dyn Write + Send> = options.sink.unwrap_or_else(|| Box::new(file));
        let shared = Arc::new(Shared::default());
        let (tx, rx) = mpsc::sync_channel::<Msg>(options.queue.max(1));
        let writer = Writer { out: BufWriter::new(out), shared: Arc::clone(&shared), cap: options.cap, stopped: false, noted: (0, 0, 0) };
        let header = full_header(&facts, &options.redaction);
        let join = std::thread::Builder::new()
            .name("transit-midi-log".into())
            .spawn(move || writer.run(&rx, &header, options.hold))
            .map_err(|e| format!("the log writer could not start: {e}"))?;
        Ok(Logger { tx: Some(tx), shared, join: Some(join), path, cap: options.cap, redaction: options.redaction })
    }

    /// The file this run writes.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The size the file stops at.
    pub fn cap(&self) -> u64 {
        self.cap
    }

    /// Queues one line, with the user name, home folder and computer name replaced; a full queue
    /// counts it as lost. Never blocks.
    pub fn line(&self, text: String) {
        let Some(tx) = &self.tx else { return };
        match tx.try_send(Msg::Line(self.redaction.apply(&text))) {
            Ok(()) => {}
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                self.shared.queue_lost.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Tests: returns once the writer has taken everything queued before this call.
    #[cfg(test)]
    pub fn settle(&self) {
        let (ack, done) = mpsc::sync_channel(1);
        if let Some(tx) = &self.tx
            && tx.send(Msg::Settle(ack)).is_ok()
        {
            let _ = done.recv();
        }
    }

    /// The events the monitor's rings dropped since this log started (input, output).
    pub fn note_ring_lost(&self, input: u64, output: u64) {
        self.shared.ring_lost_in.store(input, Ordering::Relaxed);
        self.shared.ring_lost_out.store(output, Ordering::Relaxed);
    }

    pub fn status(&self) -> Status {
        self.shared.status()
    }

    /// Stops logging: what is queued is written, then the footer, then the file is closed.
    pub fn finish(mut self, reason: &str) -> Status {
        self.close(reason);
        self.shared.status()
    }

    fn close(&mut self, reason: &str) {
        let Some(tx) = self.tx.take() else { return };
        // The reason goes through the queue, behind every line: the writer ends on it, so it can
        // never read the footer's reason before it is set. A writer that is gone ends the wait.
        let _ = tx.send(Msg::End(reason.to_owned()));
        drop(tx);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for Logger {
    fn drop(&mut self) {
        self.close("transit closed the log");
    }
}

impl Shared {
    fn status(&self) -> Status {
        Status {
            bytes: self.bytes.load(Ordering::Relaxed),
            lines: self.lines.load(Ordering::Relaxed),
            capped: self.capped.load(Ordering::Relaxed),
            failed: self.failed.lock().unwrap_or_else(PoisonError::into_inner).clone(),
            lost: (self.queue_lost.load(Ordering::Relaxed), self.ring_lost_in.load(Ordering::Relaxed), self.ring_lost_out.load(Ordering::Relaxed)),
        }
    }
}

struct Writer {
    out: BufWriter<Box<dyn Write + Send>>,
    shared: Arc<Shared>,
    cap: u64,
    /// Nothing more is written: the cap was reached or the disk refused.
    stopped: bool,
    /// The losses already written to the file.
    noted: (u64, u64, u64),
}

impl Writer {
    fn run(mut self, rx: &Receiver<Msg>, header: &str, hold: Option<Receiver<()>>) {
        self.put(header, true);
        if let Some(hold) = hold {
            let _ = hold.recv();
        }
        let mut reason = "transit closed the log".to_owned();
        loop {
            let msg = match rx.try_recv() {
                Ok(msg) => msg,
                Err(mpsc::TryRecvError::Empty) => {
                    self.flush();
                    match rx.recv() {
                        Ok(msg) => msg,
                        Err(_) => break,
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => break,
            };
            match msg {
                Msg::Line(line) => self.event(&line),
                Msg::End(why) => {
                    reason = why;
                    break;
                }
                #[cfg(test)]
                Msg::Settle(ack) => {
                    self.flush();
                    let _ = ack.send(());
                }
            }
        }
        self.losses();
        let s = self.shared.status();
        let footer = format!(
            "-- End of log ({reason}). Lines written: {}. Events lost: {} not queued, {} dropped by the input ring, {} by the output ring.",
            s.lines, s.lost.0, s.lost.1, s.lost.2
        );
        self.put(&footer, true);
        self.flush();
    }

    /// Flushes; a refusal (a full disk) fails the log, so the window says so.
    fn flush(&mut self) {
        if let Err(e) = self.out.flush() {
            self.fail(&e);
        }
    }

    fn fail(&mut self, e: &std::io::Error) {
        self.stopped = true;
        let mut failed = self.shared.failed.lock().unwrap_or_else(PoisonError::into_inner);
        failed.get_or_insert_with(|| format!("the log file could not be written: {e}"));
    }

    fn event(&mut self, line: &str) {
        if self.stopped {
            return;
        }
        self.losses();
        if self.put(line, false) {
            self.shared.lines.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Writes a note where the loss counts changed since the last one.
    fn losses(&mut self) {
        let s = self.shared.status().lost;
        if s != self.noted && !self.stopped {
            self.noted = s;
            let note =
                format!("-- Events lost so far: {} not queued (log queue full), {} dropped by the input ring, {} by the output ring", s.0, s.1, s.2);
            self.put(&note, true);
        }
    }

    /// One line plus a newline. A line that would pass the cap is not written: a note says so and
    /// logging stops (`note` lines, the header and footer among them, are written past the cap
    /// but count toward the size). Returns
    /// whether the line is in the file.
    fn put(&mut self, text: &str, note: bool) -> bool {
        if self.shared.failed.lock().unwrap_or_else(PoisonError::into_inner).is_some() {
            return false;
        }
        let size = text.len() as u64 + 1;
        let used = self.shared.bytes.load(Ordering::Relaxed);
        if !note && used + size > self.cap {
            self.stopped = true;
            self.shared.capped.store(true, Ordering::Relaxed);
            let said = format!("-- Size limit of {} reached: logging stopped. Nothing after this line was written.", size_text(self.cap));
            self.put(&said, true);
            self.flush();
            return false;
        }
        match self.out.write_all(text.as_bytes()).and_then(|()| self.out.write_all(b"\n")) {
            Ok(()) => {
                self.shared.bytes.store(used + size, Ordering::Relaxed);
                true
            }
            Err(e) => {
                self.fail(&e);
                false
            }
        }
    }
}

/// The system's name and version for the header. It is read once, on a thread nobody waits for:
/// until it has answered [`OsName::get`] says so and the header carries that, so no log ever
/// starts, stops or closes waiting on it. (On Linux and macOS the read is of a file; on Windows
/// it asks `cmd /C ver`, which is why it must not be on the writer's or the UI's path.)
#[derive(Clone, Debug, Default)]
pub struct OsName {
    cell: Arc<std::sync::OnceLock<String>>,
    /// Tests join the read to know it has answered.
    #[cfg(test)]
    join: Arc<Mutex<Option<std::thread::JoinHandle<()>>>>,
}

impl OsName {
    /// Starts reading with `probe` on its own thread.
    pub fn start(probe: fn() -> String) -> OsName {
        let cell = Arc::new(std::sync::OnceLock::new());
        let theirs = Arc::clone(&cell);
        let spawned = std::thread::Builder::new().name("transit-os-name".into()).spawn(move || {
            let _ = theirs.set(probe());
        });
        let handle = match spawned {
            Ok(handle) => Some(handle),
            Err(_) => {
                let _ = cell.set(format!("{} (version unknown)", std::env::consts::OS));
                None
            }
        };
        #[cfg(not(test))]
        drop(handle);
        OsName {
            cell,
            #[cfg(test)]
            join: Arc::new(Mutex::new(handle)),
        }
    }

    /// Tests: returns once the read has answered.
    #[cfg(test)]
    pub fn wait(&self) {
        let handle = self.join.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }

    /// The name, or what is known until the read answers.
    pub fn get(&self) -> String {
        self.cell.get().cloned().unwrap_or_else(|| format!("{} (version still being read)", std::env::consts::OS))
    }

    /// Whether the read has answered.
    pub fn is_ready(&self) -> bool {
        self.cell.get().is_some()
    }
}

/// `PRETTY_NAME` of an os-release file.
pub fn os_release_name(text: &str) -> Option<String> {
    text.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).map(|v| v.trim().trim_matches('"').to_owned()).filter(|v| !v.is_empty())
}

/// `macOS <version>` from SystemVersion.plist.
pub fn plist_os_name(text: &str) -> Option<String> {
    let after = text.split_once("<key>ProductVersion</key>")?.1;
    let version = after.split_once("<string>")?.1.split_once("</string>")?.0.trim();
    (!version.is_empty()).then(|| format!("macOS {version}"))
}

/// The operating system's name. Read from a file on Linux and macOS; on Windows from
/// `cmd /C ver`, so only [`OsName::start`]'s thread calls it.
pub fn os_name_now() -> String {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/etc/os-release").ok().and_then(|t| os_release_name(&t)).unwrap_or_else(|| "Linux".into())
    }
    #[cfg(target_os = "macos")]
    {
        std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist")
            .ok()
            .and_then(|t| plist_os_name(&t))
            .unwrap_or_else(|| "macOS".into())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        crate::diagnostics::Machine::probe().os
    }
}

/// How a log ended, for the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ended {
    pub path: PathBuf,
    pub status: Status,
    /// What the window says about the end: the size cap was reached, or the file could not be
    /// written. `None` for a log the user stopped.
    pub notice: Option<String>,
}

/// Where the Log to File toggle was last drawn, for the tests.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct ToggleLayout {
    pub label: String,
    pub on: bool,
    pub rect: crate::arrange::R4,
}

/// The toggle's hover text.
pub const TOGGLE_HINT: &str = "Writes every line this window sees to a new file in the logs folder, Clock pulses included whether or not the list shows them. Stops when you turn it off, close this window or quit transit.";

/// The toggle's label: its name, and while it logs the file's size so far.
pub fn toggle_label(log: Option<&Status>) -> String {
    match log {
        None => "Log to File".to_owned(),
        Some(status) => format!("Log to File \u{b7} {}", size_text(status.bytes)),
    }
}

/// The line under the toggle: what was lost while logging, or why the last log stopped by itself.
pub fn notice(log: Option<&Status>, last: Option<&Ended>) -> Option<(String, crate::chrome::Severity)> {
    use crate::chrome::Severity;
    match (log, last) {
        (Some(status), _) if status.lost_total() > 0 => {
            let (queue, input, output) = status.lost;
            Some((
                format!("{} events are missing from the file ({queue} not queued, {input} input ring, {output} output ring)", status.lost_total()),
                Severity::Warning,
            ))
        }
        (None, Some(Ended { notice: Some(text), .. })) => Some((text.clone(), Severity::Warning)),
        _ => None,
    }
}

/// The program and arguments that show `path` in the system's file manager.
pub fn reveal_command(os: &str, path: &Path) -> (&'static str, Vec<String>) {
    let shown = path.display().to_string();
    match os {
        "windows" => ("explorer", vec![format!("/select,{shown}")]),
        "macos" => ("open", vec!["-R".into(), shown]),
        _ => ("xdg-open", vec![path.parent().unwrap_or(path).display().to_string()]),
    }
}

impl crate::StudioApp {
    fn monitor_log_dir(&self) -> Option<PathBuf> {
        self.services.config_dir.as_ref().map(|d| d.join(DIR))
    }

    /// Starts logging to a new file (the toggle turned on). The window says why when it cannot.
    pub(crate) fn start_monitor_log(&mut self) {
        if self.midi_monitor.log.is_some() {
            return;
        }
        let Some(dir) = self.monitor_log_dir() else {
            self.midi_monitor.log_last = Some(Ended {
                path: PathBuf::new(),
                status: Status::default(),
                notice: Some("This run has no settings folder, so there is nowhere to write a log.".into()),
            });
            return;
        };
        let facts = self.monitor_log_facts();
        #[allow(unused_mut)]
        let mut options = Options::default();
        #[cfg(test)]
        {
            if let Some(cap) = self.midi_monitor.log_cap {
                options.cap = cap;
            }
            if let Some(redaction) = self.midi_monitor.log_redaction.clone() {
                options.redaction = redaction;
            }
            options.sink = self.midi_monitor.log_sink.take();
        }
        match Logger::start(&dir, facts, options) {
            Ok(log) => {
                self.midi_monitor.log_ring_base = self.midi_monitor.dropped;
                self.midi_monitor.log = Some(log);
                self.midi_monitor.log_last = None;
                self.midi_monitor.log_note = None;
            }
            Err(e) => {
                self.midi_monitor.log_last =
                    Some(Ended { path: PathBuf::new(), status: Status::default(), notice: Some(format!("Logging did not start: {e}.")) });
            }
        }
    }

    /// Stops logging, if it runs: what is queued is written and the file is closed before this
    /// returns. Called when the toggle goes off, the window closes and transit quits.
    pub(crate) fn stop_monitor_log(&mut self, reason: &str) {
        let Some(log) = self.midi_monitor.log.take() else { return };
        let (path, cap) = (log.path().to_path_buf(), log.cap());
        let status = log.finish(reason);
        let notice =
            if status.capped { Some(format!("Logging stopped: the file reached its {} size limit.", size_text(cap))) } else { status.failed.clone() };
        if let Some(text) = &notice {
            // Nothing fails silently: the status line says it too, with the system's reason.
            self.status.set(text.clone());
        }
        self.midi_monitor.log_last = Some(Ended { path, status, notice });
        self.midi_monitor.old_logs_stale = true;
    }

    /// Once a frame: a log that hit its cap or failed to write is over.
    pub(crate) fn check_monitor_log(&mut self) {
        let Some(status) = self.midi_monitor.log.as_ref().map(Logger::status) else { return };
        if status.capped {
            self.stop_monitor_log("size limit reached");
        } else if status.failed.is_some() {
            self.stop_monitor_log("the file could not be written");
        }
    }

    /// What "Show in folder" opens: the running log's file, else the last one's while it exists,
    /// else the logs folder (made when it is absent). `None` only without a settings folder.
    pub(crate) fn monitor_log_target(&self) -> Option<PathBuf> {
        let s = &self.midi_monitor;
        // A file that was deleted while it was written is not a place to show: its folder is.
        s.log
            .as_ref()
            .map(|l| l.path().to_path_buf())
            .filter(|p| p.is_file())
            .or_else(|| s.log_last.as_ref().map(|e| e.path.clone()).filter(|p| p.is_file()))
            .or_else(|| self.monitor_log_dir())
    }

    /// "Show in folder": the file in the system's file manager. Tests record the request.
    pub(crate) fn reveal_monitor_log(&mut self) {
        let Some(target) = self.monitor_log_target() else { return };
        if !target.exists() && self.monitor_log_dir().as_deref() == Some(target.as_path()) {
            // Before the first log the folder does not exist yet: the button still opens it. Only
            // that folder is ever made here, never a path that was a file.
            let _ = std::fs::create_dir_all(&target);
        }
        self.midi_monitor.revealed = Some(target.clone());
        let (program, args) = reveal_command(std::env::consts::OS, &target);
        #[cfg(test)]
        let spawned: std::io::Result<()> = match self.midi_monitor.reveal_error.clone() {
            Some(why) => Err(std::io::Error::other(why)),
            None => Ok(()),
        };
        #[cfg(not(test))]
        let spawned = std::process::Command::new(program).args(&args).spawn().map(|mut child| {
            // Reaped on its own thread: no zombie until transit exits.
            let _ = std::thread::Builder::new().name("transit-reveal".into()).spawn(move || {
                let _ = child.wait();
            });
        });
        #[cfg(test)]
        let _ = (program, args);
        self.midi_monitor.log_note = match spawned {
            Ok(()) => None,
            Err(e) => {
                log::warn!("MIDI Monitor log: the file manager could not be opened: {e}");
                Some((format!("The file manager could not be opened: {e}."), Some(crate::chrome::Severity::Warning)))
            }
        };
    }

    /// The header's facts, read now on the UI thread; the OS name was read earlier ([`OsName`]).
    pub(crate) fn monitor_log_facts(&self) -> Facts {
        use transit_model::midi_sync::{OutputSync, SyncMode};
        let world = self.sync_world();
        let prefs = &self.ui.midi_sync;
        let mut ports = Vec::new();
        let names = |list: &[transit_model::midi_sync::SyncPort]| crate::midi_sync::display_names(list);
        let inputs = names(&world.inputs);
        for (p, name) in world.inputs.iter().zip(inputs) {
            let entry = prefs.input(p);
            let sync = match entry.map_or(SyncMode::Off, |i| i.mode) {
                SyncMode::Off => "Off",
                SyncMode::Transport => "Transport",
                SyncMode::TransportAndClock => "Transport and Clock",
            };
            ports.push(PortFact { name, input: true, sync: sync.into(), delay_ms: entry.map_or(0.0, |i| i.input_delay_ms()) });
        }
        let outputs: Vec<_> = world.outputs.clone().unwrap_or_default();
        for (p, name) in outputs.iter().zip(names(&outputs)) {
            let entry = prefs.output(p).cloned().unwrap_or_default();
            let OutputSync { clock, transport, song_position, idle_clock, .. } = entry;
            let on = |b: bool| if b { "on" } else { "off" };
            ports.push(PortFact {
                name,
                input: false,
                sync: format!("Clock {}, Transport {}, Song Position {}, Idle clock {}", on(clock), on(transport), on(song_position), on(idle_clock)),
                delay_ms: entry.output_delay_ms(),
            });
        }
        let session = self.engine.session();
        let rate = session.sample_rate;
        let audio = match &self.player {
            Some(p) => {
                let buffer = p.device_buffer.map_or("driver default buffer".to_owned(), |b| format!("{b}-sample buffer"));
                let silent = if p.silent { " (silent device)" } else { "" };
                format!("{} via {}: {} Hz, {buffer}{silent}; session {} Hz", p.device_name, crate::telemetry::host_name(p), p.device_rate, rate.hz())
            }
            None => format!("no audio device is open in this run; session {} Hz", rate.hz()),
        };
        let tick = session.tempo.samples_to_ticks(self.engine.transport.position, rate);
        let meter = session.tempo.meter_at_tick(tick);
        let changes = session.tempo.tempos().len().saturating_sub(1);
        let tempo = format!(
            "{:.2} BPM, {}/{} at the playhead{}",
            session.tempo.tempo_at_tick(tick),
            meter.numerator,
            meter.denominator,
            if changes > 0 { format!(" ({changes} more tempo changes in the session)") } else { String::new() }
        );
        let edit = &session.edit;
        let spot = |at| {
            let bb = session.tempo.bar_beat_at(at, rate);
            format!("{}|{}{}", bb.bar, bb.beat, if bb.tick > 0 { format!(".{}", bb.tick) } else { String::new() })
        };
        let region = if edit.loop_range.is_empty() {
            "no loop region".to_owned()
        } else {
            format!("{} to {}", spot(edit.loop_range.start), spot(edit.loop_range.end))
        };
        let loop_range = format!("{}, {region}", if edit.loop_playback { "cycle on" } else { "cycle off" });
        Facts {
            version: if self.about.app_version.is_empty() { env!("CARGO_PKG_VERSION").to_owned() } else { self.about.app_version.clone() },
            build: self.about.build.clone(),
            #[cfg(test)]
            os: "Test OS 1.0".into(),
            #[cfg(not(test))]
            os: self.midi_monitor.os_name.as_ref().map_or_else(|| format!("{} (version still being read)", std::env::consts::OS), OsName::get),
            middle_c: format!("{:?}", self.ui.middle_c),
            midi_backend: world.backend.unwrap_or_default(),
            ports,
            audio,
            tempo,
            loop_range,
            started: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        }
    }
}
