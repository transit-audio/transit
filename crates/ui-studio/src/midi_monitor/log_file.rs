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

use crate::diagnostics::{Machine, Redaction};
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
const FILE_PREFIX: &str = "midi-monitor-";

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
    reason: Mutex<String>,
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
    /// `None`: the writer thread asks the system (it can take a moment).
    pub os: Option<String>,
    pub midi_backend: String,
    pub ports: Vec<PortFact>,
    /// The open audio stream's rate and buffer, in words.
    pub audio: String,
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

/// The header, ending in a blank line before the first log line.
pub fn header_text(f: &Facts, os: &str) -> String {
    let mut o = String::from("transit MIDI Monitor log\n");
    o.push_str(&format!("Started: {}\n", utc_text(f.started)));
    o.push_str(&format!("transit: {}{}\n", f.version, if f.build.is_empty() { String::new() } else { format!(" (build {})", f.build) }));
    o.push_str(&format!("OS: {os} ({})\n", std::env::consts::ARCH));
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
         Clock pulses are always listed here, whatever the window lists. Times read as the window's do:\n\
         the transport position while playing, the UTC time of day (Z) while stopped.\n\n",
        size_text(MAX_BYTES)
    ));
    o
}

/// What a run needs beyond its facts; tests change the cap, the queue and the writer's start.
pub struct Options {
    pub cap: u64,
    pub queue: usize,
    /// Tests only: the writer does not take a line from the queue until this arrives, so a full
    /// queue can be driven without timing.
    pub hold: Option<Receiver<()>>,
}

impl Default for Options {
    fn default() -> Self {
        Self { cap: MAX_BYTES, queue: QUEUE_LINES, hold: None }
    }
}

/// A running log: the queue's sending end and the writer thread.
pub struct Logger {
    tx: Option<SyncSender<String>>,
    shared: Arc<Shared>,
    join: Option<std::thread::JoinHandle<()>>,
    path: PathBuf,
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
        let (file, path) = (0..1000)
            .find_map(|n| {
                let path = dir.join(file_name(facts.started, n));
                std::fs::OpenOptions::new().write(true).create_new(true).open(&path).ok().map(|f| (f, path))
            })
            .ok_or_else(|| "a log file could not be created".to_owned())?;
        let shared = Arc::new(Shared::default());
        let (tx, rx) = mpsc::sync_channel::<String>(options.queue.max(1));
        let writer = Writer { out: BufWriter::new(file), shared: Arc::clone(&shared), cap: options.cap, stopped: false, noted: (0, 0, 0) };
        let join = std::thread::Builder::new()
            .name("transit-midi-log".into())
            .spawn(move || writer.run(&rx, &facts, options.hold))
            .map_err(|e| format!("the log writer could not start: {e}"))?;
        Ok(Logger { tx: Some(tx), shared, join: Some(join), path })
    }

    /// The file this run writes.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Queues one line; a full queue counts it as lost. Never blocks.
    pub fn line(&self, text: String) {
        let Some(tx) = &self.tx else { return };
        match tx.try_send(text) {
            Ok(()) => {}
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                self.shared.queue_lost.fetch_add(1, Ordering::Relaxed);
            }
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
        if self.tx.take().is_none() {
            return;
        }
        *self.shared.reason.lock().unwrap_or_else(PoisonError::into_inner) = reason.to_owned();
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
    out: BufWriter<File>,
    shared: Arc<Shared>,
    cap: u64,
    /// Nothing more is written: the cap was reached or the disk refused.
    stopped: bool,
    /// The losses already written to the file.
    noted: (u64, u64, u64),
}

impl Writer {
    fn run(mut self, rx: &Receiver<String>, facts: &Facts, hold: Option<Receiver<()>>) {
        let os = facts.os.clone().unwrap_or_else(|| Machine::probe().os);
        let header = Redaction::from_env().apply(&header_text(facts, &os));
        self.put(&header, true);
        if let Some(hold) = hold {
            let _ = hold.recv();
        }
        loop {
            match rx.try_recv() {
                Ok(line) => self.event(&line),
                Err(mpsc::TryRecvError::Empty) => {
                    let _ = self.out.flush();
                    match rx.recv() {
                        Ok(line) => self.event(&line),
                        Err(_) => break,
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
        }
        self.losses();
        let reason = self.shared.reason.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let s = self.shared.status();
        let footer = format!(
            "-- End of log ({reason}). Lines written: {}. Events lost: {} not queued, {} dropped by the input ring, {} by the output ring.",
            s.lines, s.lost.0, s.lost.1, s.lost.2
        );
        self.put(&footer, true);
        let _ = self.out.flush();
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
            let _ = self.out.flush();
            return false;
        }
        match self.out.write_all(text.as_bytes()).and_then(|()| self.out.write_all(b"\n")) {
            Ok(()) => {
                self.shared.bytes.store(used + size, Ordering::Relaxed);
                true
            }
            Err(e) => {
                self.stopped = true;
                *self.shared.failed.lock().unwrap_or_else(PoisonError::into_inner) = Some(format!("the log file could not be written: {e}"));
                false
            }
        }
    }
}
