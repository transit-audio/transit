//! The MIDI take journal: the events of a MIDI recording pass, appended to a file while the pass
//! runs, so a crash does not lose them (the audio take is a file for the same reason).
//!
//! Format: newline-delimited JSON. The first line is the [`Header`] (the record-start latch and
//! what is needed to rebuild the clip); every other line is one [`Record`], or an overrun mark
//! (`{"overrun":{"frame":..,"strips":..}}`, [`Overrun`]): a block in which render-worker strips
//! were silence while the pass recorded (ADR 0029). Marks never change the rebuilt clip. The live
//! controller snapshot taken when the pass's capture started (ADR 0069 section 4.3, S1) is one
//! line of its own (`{"snapshot":[..]}`, [`Held`] entries), never a timed record. A pass over a
//! followed clock has lines of its own kind in place of records ([`parts`]). A line
//! cut off by a crash fails to parse and ends the journal; everything before it is kept.
//!
//! The writer runs on the control thread (it is fed from the drained capture queue); the audio
//! thread never touches it.

use crate::io::{Recording, sanitize_name};
use crate::midi_take::{Held, Msg, RecEvent};
use crate::{Engine, EngineError, Result};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use transit_model::{ClipId, TrackId};
use transit_time::{Range, Samples};

#[path = "midi_journal_parts.rs"]
pub mod parts;
use parts::JournalParts;
pub use parts::PartsLine;

/// The parts file beside the first of `takes` that has one, read, or why it could not be.
pub(crate) fn parts_file_beside<'a>(
    takes: impl Iterator<Item = &'a Path>,
) -> Option<std::result::Result<transit_model::parts_file::PassHeard, String>> {
    use transit_model::parts_file::{Unreadable, parts_file, read};
    let file = takes.map(parts_file).find(|file| file.is_file())?;
    let read = std::fs::File::open(&file).map_err(Unreadable::Io).and_then(|f| read(BufReader::new(f)));
    Some(read.map_err(|e| {
        log::warn!("{}: {e:?}", file.display());
        format!("{} could not be read: {e}", file.file_name().unwrap_or_default().to_string_lossy())
    }))
}

/// The file extension of a journal.
pub const EXTENSION: &str = "midijournal";
/// The journal is flushed to the file at least this often while events arrive.
pub const FLUSH_EVERY: Duration = Duration::from_millis(250);
const VERSION: u32 = 1;

/// The latch and the plan of the pass, written once at the top of the journal.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Header {
    pub version: u32,
    /// The output-device frame of the record-start latch.
    pub output_frame: u64,
    /// The session position of the latch, in samples.
    pub position: Samples,
    pub device_rate: u32,
    pub session_rate: u32,
    /// Where the take starts on the timeline (the latch position).
    pub plan_start: Samples,
    /// The loop length when loop recording.
    pub pass: Option<Samples>,
    pub punch: Option<Range>,
    /// The loop the transport cycled over while the take recorded (the host's `take_cycle`), `None`
    /// when it played straight through. Recovery cuts laps by this, never by the session's Cycle
    /// state at recovery time, which may have been edited since (#85).
    pub loop_range: Option<Range>,
    /// The armed tracks of the pass.
    pub tracks: Vec<TrackId>,
    /// The count-in before the latch, as the plan carries it ([`Recording::count_in`]). `None`
    /// in a journal written before it existed: recovery then starts the clip at the earliest
    /// pickup (#327). Older builds ignore the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count_in: Option<Samples>,
    /// The plan's [`Recording::punch_in`] (ADR 0069 section 4.3, S2), so recovery rebuilds the
    /// same plan. Older builds ignore the field.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub punch_in: bool,
    /// Each armed MIDI track's placement shift, latched with the start (ADR 0073 rule 3.12):
    /// empty in a journal written before it existed, whose events place as before; until
    /// activation every shift is 0. Older builds ignore the field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shifts: Vec<crate::take_placement::TrackShift>,
    /// A punch's press lead (ADR 0073 rule 3.13): its pieces and the lead's length they were made
    /// for, written with the header before anything is placed (rule 3.12), so recovery places the
    /// press lead as Stop does. Older builds ignore the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub press: Option<crate::take_placement::PassPress>,
    /// The pass's identity (ADR 0039 amendment 2026-12-08, O.4.1), so recovery can tell this
    /// pass's journal from another's (ADR 0073 amendment 2026-12-13, part 7). `None` in a journal
    /// written before it existed. Older builds ignore the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass_id: Option<transit_model::PassId>,
    /// The transport identity of the latch the journal's offsets count from: the record start's
    /// ticket and the latch's output-device frame, as a take file's origin carries them (part 7).
    /// `None` in a journal written before it existed. Older builds ignore the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latch_id: Option<crate::take_placement::LatchId>,
    /// The tracks whose events are placed by their arrival, `frame - lead` (an activated HEARD
    /// journal, ADR 0073 amendment 2026-12-12, Part 1.5). Empty in every other journal, whose events
    /// place by their delivery stamp as before: a record's `lead` alone never moves it, and no
    /// lookahead is inferred for a record without one. Older builds ignore the field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arrival: Vec<TrackId>,
    /// HEARD tracks whose shift was not yet known when the header was written (ADR 0073 rule 3.12):
    /// absent from `shifts`, their shift and press pieces follow in one [`Latched`] line when the
    /// heard delay arrives. A track still listed after reading has no such line: it recovers at its
    /// arrival with shift 0 and says [`crate::take_placement::MISSING_SHIFT_NOTE`]. Empty in every
    /// other header. Older builds ignore the field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<TrackId>,
}

/// The shifts and press pieces of a header's `pending` tracks, written as one line once the heard
/// delay is known (`{"latched":[..],"press":[..]}`). Read back, it joins the header: each track's
/// shift into `shifts`, its pieces into the press's `shifted`.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct Latched {
    pub latched: Vec<crate::take_placement::TrackShift>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub press: Vec<crate::take_placement::TrackPieces>,
}

impl Header {
    /// Join a [`Latched`] line: each still-pending track's shift and press pieces become the
    /// header's own, and the track leaves `pending`. A track not pending is left as it is.
    fn join(&mut self, line: Latched) {
        for s in line.latched {
            let Some(at) = self.pending.iter().position(|t| *t == s.track) else { continue };
            self.pending.remove(at);
            self.shifts.push(s);
            if let (Some(press), Some(pieces)) = (self.press.as_mut(), line.press.iter().find(|p| p.track == s.track)) {
                press.shifted.retain(|p| p.track != s.track);
                press.shifted.push(pieces.clone());
            }
        }
    }
}

/// The device and session side of a [`Header`].
#[derive(Debug, Clone, Copy)]
pub struct Latch {
    pub output_frame: u64,
    pub position: Samples,
    pub device_rate: u32,
    pub session_rate: u32,
}

impl Header {
    /// A header for the current format.
    pub fn new(latch: Latch, plan: &Recording, loop_range: Option<Range>, tracks: Vec<TrackId>) -> Header {
        Header {
            version: VERSION,
            output_frame: latch.output_frame,
            position: latch.position,
            device_rate: latch.device_rate,
            session_rate: latch.session_rate,
            plan_start: plan.start,
            pass: plan.pass,
            punch: plan.punch,
            loop_range,
            tracks,
            count_in: plan.count_in,
            punch_in: plan.punch_in,
            shifts: Vec::new(),
            press: plan.press.clone(),
            pass_id: plan.pass_id,
            latch_id: None,
            arrival: Vec::new(),
            pending: Vec::new(),
        }
    }

    /// The header with the HEARD tracks whose shift is not known yet (see [`Header::pending`]).
    pub fn with_pending(self, pending: Vec<TrackId>) -> Header {
        Header { pending, ..self }
    }

    /// The header with the transport identity of its latch (part 7).
    pub fn with_latch(self, latch_id: crate::take_placement::LatchId) -> Header {
        Header { latch_id: Some(latch_id), ..self }
    }

    /// The header with the tracks placed by their arrival (Part 1.5's activation marker).
    pub fn with_arrival(self, arrival: Vec<TrackId>) -> Header {
        Header { arrival, ..self }
    }

    /// The header with each armed track's latched shift (ADR 0073 rule 3.12).
    pub fn with_shifts(self, shifts: Vec<crate::take_placement::TrackShift>) -> Header {
        Header { shifts, ..self }
    }
}

/// One captured event, as the audio thread placed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Record {
    /// The output-device frame.
    pub frame: u64,
    pub track: TrackId,
    pub channel: u8,
    pub approximate: bool,
    pub msg: Msg,
    /// The ingress lookahead the event was given, in output-device frames (ADR 0073 amendment A1):
    /// `frame` is its delivery stamp, `frame - lead` its arrival. Absent (0) in a journal written
    /// before it was recorded; never inferred.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub lead: u32,
    /// Session samples a track placed as heard takes off the arrival beyond its shift, while a clock at
    /// another tempo was followed ([`RecEvent::tempo_shift`]). Absent (0) in every other pass and in a
    /// journal written before it was recorded. Older builds ignore the field.
    #[serde(default, skip_serializing_if = "is_unshifted")]
    pub tempo_shift: i32,
    /// The event's own arrival had no device clock mapping: its frame is the fallback stamp.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unmapped: bool,
    /// It arrived at or after the pass's press (ADR 0073 rule 3.13): press lead, kept before the
    /// latch when the header carries the press. Absent (false) in a journal written before it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub press: bool,
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

fn is_unshifted(v: &i32) -> bool {
    *v == 0
}

/// A block in which strips were silence because their render worker overran (ADR 0029), while
/// the pass recorded. The take's events are unaffected (captured at admission, before any render).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Overrun {
    /// The output-device frame of the block's first sample.
    pub frame: u64,
    /// Strips silent in that block.
    pub strips: u32,
}

/// The journal line of an [`Overrun`].
#[derive(serde::Serialize, serde::Deserialize)]
struct OverrunLine {
    overrun: Overrun,
}

/// The journal line of the pass's live controller snapshot.
#[derive(serde::Serialize, serde::Deserialize)]
struct SnapshotLine {
    snapshot: Vec<Held>,
}

/// Where a journal for the session called `name` goes: next to the audio takes, in `dir`
/// (`<dir>/<name>_<timestamp>.midijournal`).
pub fn journal_path(dir: &Path, name: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
    let base = sanitize_name(name);
    let mut path = dir.join(format!("{base}_{stamp}.{EXTENSION}"));
    for n in 2..1_000 {
        if !path.exists() {
            break;
        }
        path = dir.join(format!("{base}_{stamp}-{n}.{EXTENSION}"));
    }
    path
}

/// Appends a pass's events to its journal file. The file is created, with its header, at the first
/// append (the pass has latched), events or not. A header-only journal means no MIDI events
/// survived in the journal; a missing journal named by a recording plan is unavailable (#25).
pub struct Writer {
    path: PathBuf,
    file: Option<BufWriter<std::fs::File>>,
    /// How many of the pass's captured events are accounted for (written or skipped).
    consumed: usize,
    /// How many of the pass's overrun marks are written.
    marks: usize,
    /// The pass's live controller snapshot is written (once per pass).
    held: bool,
    flushed: Instant,
    failed: bool,
    /// The written header's `pending` tracks; cleared once their [`Latched`] line is written.
    pending: Vec<TrackId>,
}

impl Writer {
    pub fn new(path: PathBuf) -> Writer {
        Writer { path, file: None, consumed: 0, marks: 0, held: false, flushed: Instant::now(), failed: false, pending: Vec::new() }
    }

    /// Whether the written header still waits for its pending tracks' [`Latched`] line.
    pub fn pending(&self) -> &[TrackId] {
        &self.pending
    }

    /// Write the [`Latched`] line of the written header's pending tracks, once, and flush it (it
    /// decides where those tracks' events land). Nothing when the header had no pending track or
    /// the line was written. A failure is returned once, as with [`Writer::append`].
    pub fn latch(&mut self, header: &Header, line: &Latched) -> std::io::Result<()> {
        if self.failed {
            return Ok(());
        }
        let written = self.write_lines(header, &[] as &[Latched]).and_then(|()| {
            if self.pending.is_empty() {
                return Ok(());
            }
            self.pending.clear();
            self.write_lines(header, std::slice::from_ref(line))?;
            self.flush()
        });
        if written.is_err() {
            self.failed = true;
        }
        written
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The journal's file exists with its header handed to the operating system: the pass latched.
    pub fn started(&self) -> bool {
        self.file.is_some()
    }

    /// A write failed (its header, an append, a mark or a flush): the writer writes nothing more.
    pub fn failed(&self) -> bool {
        self.failed
    }

    /// How many of the pass's captured events (oldest first) the journal has taken: the rest are
    /// for [`Writer::append`].
    pub fn consumed(&self) -> usize {
        self.consumed
    }

    /// Append `records` (from the pass's events up to `consumed`, none at all too), creating the
    /// file with `header` first and flushing the header immediately. Flushes events when
    /// [`FLUSH_EVERY`] has passed. A failure is returned once; later calls do nothing, so a full
    /// disk does not stop the recording.
    pub fn append(&mut self, header: &Header, records: &[Record], consumed: usize) -> std::io::Result<()> {
        self.append_with_flush_due(header, records, consumed, |w| w.flushed.elapsed() >= FLUSH_EVERY)
    }

    /// The append path with the periodic-flush readout supplied, so tests need no clock.
    fn append_with_flush_due(
        &mut self,
        header: &Header,
        records: &[Record],
        consumed: usize,
        due: impl FnOnce(&Self) -> bool,
    ) -> std::io::Result<()> {
        self.consumed = self.consumed.max(consumed);
        if self.failed {
            return Ok(());
        }
        let written = self.write(header, records).and_then(|()| if due(self) { self.flush() } else { Ok(()) });
        if written.is_err() {
            self.failed = true;
        }
        written
    }

    fn write(&mut self, header: &Header, records: &[Record]) -> std::io::Result<()> {
        self.write_lines(header, records)
    }

    /// Write the pass's live controller snapshot as one line, once per pass (none when it is
    /// empty), creating the file with `header` first. A failure is returned once, as with
    /// [`Writer::append`].
    pub fn snapshot(&mut self, header: &Header, held: &[Held]) -> std::io::Result<()> {
        if self.failed || self.held || held.is_empty() {
            return Ok(());
        }
        self.held = true;
        let written = self.write_lines(header, &[SnapshotLine { snapshot: held.to_vec() }]);
        if written.is_err() {
            self.failed = true;
        }
        written
    }

    /// Append `lines` of a pass over a followed clock ([`parts`]), each part's boundary before its
    /// events, creating the file with `header` first; flushed and failing as [`Writer::append`].
    pub fn append_parts(&mut self, header: &Header, lines: &[PartsLine]) -> std::io::Result<()> {
        if self.failed {
            return Ok(());
        }
        let due = self.flushed.elapsed() >= FLUSH_EVERY;
        let written = self.write_lines(header, lines).and_then(|()| if due { self.flush() } else { Ok(()) });
        self.failed = written.is_err();
        written
    }

    /// How many of the pass's overrun marks the journal has taken.
    pub fn marks(&self) -> usize {
        self.marks
    }

    /// Append the pass's overrun marks (`(frame, strips)`, all of them so far, oldest first) that
    /// the journal has not taken yet, creating the file with `header` first. A failure is
    /// returned once, as with [`Writer::append`].
    pub fn mark(&mut self, header: &Header, marks: impl IntoIterator<Item = impl Into<(u64, u32)>>) -> std::io::Result<()> {
        if self.failed {
            return Ok(());
        }
        let lines: Vec<OverrunLine> =
            marks.into_iter().skip(self.marks).map(Into::into).map(|(frame, strips)| OverrunLine { overrun: Overrun { frame, strips } }).collect();
        if lines.is_empty() {
            return Ok(());
        }
        self.marks += lines.len();
        let written = self.write_lines(header, &lines);
        if written.is_err() {
            self.failed = true;
        }
        written
    }

    fn write_lines<T: serde::Serialize>(&mut self, header: &Header, lines: &[T]) -> std::io::Result<()> {
        if self.file.is_none() {
            if let Some(dir) = self.path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let mut file = BufWriter::new(std::fs::File::create(&self.path)?);
            line(&mut file, header)?;
            file.flush()?;
            self.file = Some(file);
            self.pending.clone_from(&header.pending);
        }
        let Some(file) = self.file.as_mut() else { return Ok(()) };
        lines.iter().try_for_each(|r| line(file, r))
    }

    /// Hand everything written so far to the file.
    pub fn flush(&mut self) -> std::io::Result<()> {
        self.flushed = Instant::now();
        self.file.as_mut().map_or(Ok(()), Write::flush)
    }

    /// Test seam (feature `test-hooks`): the periodic flush is not due again until something else flushes, so
    /// a test sees what is handed to the file without it.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn hold_periodic_flush_for_test(&mut self) {
        // An instant to come has not elapsed.
        self.flushed = Instant::now() + Duration::from_secs(86_400);
    }

    /// The pass ended cleanly: delete the journal.
    pub fn discard(mut self) {
        drop(self.file.take());
        let _ = std::fs::remove_file(&self.path);
    }
}

fn line<T: serde::Serialize>(file: &mut impl Write, value: &T) -> std::io::Result<()> {
    serde_json::to_writer(&mut *file, value).map_err(std::io::Error::other)?;
    file.write_all(b"\n")
}

/// A journal as read back.
#[derive(Debug, Clone, PartialEq)]
pub struct Journal {
    pub header: Header,
    pub records: Vec<Record>,
    /// The overrun marks, in file order.
    pub overruns: Vec<Overrun>,
    /// The live controller snapshot, empty when the journal has none.
    pub snapshot: Vec<Held>,
    /// The boundaries and events of a pass over a followed clock.
    pub parts: JournalParts,
    /// The journal did not read whole to its end ([`read`] only; [`read_journal`] says which way).
    pub truncated: bool,
}

/// How a journal reads to its end (ADR 0039 amendment 2026-12-08, O.5.1). A journal is complete
/// only when every line of it is whole; the other three are told apart, never taken for one another.
#[derive(Debug, Clone, PartialEq)]
pub enum Reading {
    /// A valid header, every line a whole record or overrun mark, the last ending with its line
    /// break, and no read error.
    Complete(Journal),
    /// Every line but the last is whole, and the last has no line break: a crash during a write.
    /// The journal holds the records before that line (`truncated` set).
    CutOff(Journal),
    /// A line ending with its line break that is not a record or a mark, or a header that is not
    /// one: why, naming the file.
    Malformed(String),
    /// The operating system's error while opening or reading the file, naming the file.
    ReadError(String),
}

/// How a scan of a journal ended ([`scan`]).
enum End {
    Complete,
    CutOff,
    Malformed(String),
    ReadError(String),
}

/// A journal scanned line by line: its header when it has one, the whole lines read before the scan
/// ended, and how it ended.
struct Scan {
    header: Option<Header>,
    records: Vec<Record>,
    overruns: Vec<Overrun>,
    snapshot: Vec<Held>,
    parts: JournalParts,
    end: End,
}

/// Scan the journal `path` names from `reader`, line by line, to its end or to the first line that
/// is not whole (O.5.1). The header must be a whole line; a header without its line break is cut
/// off only when it parses (it then has no records).
fn scan(mut reader: impl BufRead, path: &Path) -> Scan {
    let shown = path.display();
    let mut out =
        Scan { header: None, records: Vec::new(), overruns: Vec::new(), snapshot: Vec::new(), parts: JournalParts::default(), end: End::Complete };
    let mut line = Vec::new();
    if let Err(e) = reader.read_until(b'\n', &mut line) {
        out.end = End::ReadError(format!("{shown}: {e}"));
        return out;
    }
    let whole = line.last() == Some(&b'\n');
    let header: Header = match serde_json::from_slice(line.strip_suffix(b"\n").unwrap_or(&line)) {
        Ok(h) => h,
        Err(e) => {
            out.end = End::Malformed(format!("{shown}: not a MIDI journal: {e}"));
            return out;
        }
    };
    if header.version != VERSION {
        out.end = End::Malformed(format!("{shown}: unknown MIDI journal version {}", header.version));
        return out;
    }
    out.header = Some(header);
    if !whole {
        out.end = End::CutOff;
        return out;
    }
    for n in 2.. {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Err(e) => {
                out.end = End::ReadError(format!("{shown}: {e}"));
                return out;
            }
            Ok(0) => return out,
            Ok(_) => {}
        }
        let Some(body) = line.strip_suffix(b"\n") else {
            out.end = End::CutOff;
            return out;
        };
        if let Ok(r) = serde_json::from_slice::<Record>(body) {
            out.records.push(r);
        } else if let Ok(m) = serde_json::from_slice::<OverrunLine>(body) {
            out.overruns.push(m.overrun);
        } else if let Ok(s) = serde_json::from_slice::<SnapshotLine>(body) {
            out.snapshot.extend(s.snapshot);
        } else if let (Some(h), Ok(l)) = (out.header.as_mut(), serde_json::from_slice::<Latched>(body)) {
            h.join(l);
        } else if serde_json::from_slice::<PartsLine>(body).is_ok_and(|l| out.parts.add(l)) {
        } else {
            out.end = End::Malformed(format!("{shown}: line {n} is not a MIDI journal record"));
            return out;
        }
    }
    out
}

/// Read the journal at `path` to its end and say how it reads (O.5.1): complete, cut off (with the
/// records before the cut-off line), malformed or a read error. Every reader of a journal's
/// contents decides by this.
pub fn read_journal(path: &Path) -> Reading {
    match std::fs::File::open(path) {
        Ok(f) => reading(scan(BufReader::new(f), path)),
        Err(e) => Reading::ReadError(format!("{}: {e}", path.display())),
    }
}

/// What a finished [`scan`] reads as.
fn reading(scan: Scan) -> Reading {
    let Scan { header, records, overruns, snapshot, parts, end } = scan;
    let journal = |truncated| header.map(|header| Journal { header, records, overruns, snapshot, parts, truncated });
    match end {
        End::Complete => journal(false).map_or_else(|| Reading::Malformed("no MIDI journal header".into()), Reading::Complete),
        End::CutOff => journal(true).map_or_else(|| Reading::Malformed("no MIDI journal header".into()), Reading::CutOff),
        End::Malformed(why) => Reading::Malformed(why),
        End::ReadError(why) => Reading::ReadError(why),
    }
}

/// Read the journal at `path` as the kept folder's checks read it until they move to
/// [`read_journal`] (ADR 0039 amendment 2026-12-08, O2): a header that is missing, malformed or
/// cannot be read is an error; anything after it that is not whole (cut off, malformed or a read
/// error) ends the records and sets `truncated`, everything before it kept.
pub fn read(path: &Path) -> Result<Journal> {
    let io = |e: std::io::Error| EngineError::Io(format!("{}: {e}", path.display()));
    let scan = scan(BufReader::new(std::fs::File::open(path).map_err(io)?), path);
    let truncated = !matches!(scan.end, End::Complete);
    match (scan.header, scan.end) {
        (Some(header), _) => {
            Ok(Journal { header, records: scan.records, overruns: scan.overruns, snapshot: scan.snapshot, parts: scan.parts, truncated })
        }
        (None, End::Malformed(why) | End::ReadError(why)) => Err(EngineError::Io(why)),
        (None, End::Complete | End::CutOff) => Err(EngineError::Io(format!("{}: not a MIDI journal", path.display()))),
    }
}

impl Journal {
    /// The events of the pass's tracks, each with the session samples since the latch (device
    /// frames converted at the session rate, as the live take is). A pickup played during the
    /// count-in (#327) has a frame before the latch and comes out negative, before bar 1 too:
    /// nothing is clamped (ADR 0052 decision 8), so recovery places what the live take placed. A
    /// journal written before #327 has no frame before its latch, so it reads back as it did.
    pub fn events(&self) -> Vec<RecEvent> {
        let h = &self.header;
        let rate = i128::from(h.device_rate.max(1));
        self.records
            .iter()
            .filter(|r| h.tracks.contains(&r.track))
            // With a press (ADR 0073 rule 3.13), what came before the latch is kept only when the
            // capture flagged it as pressed: membership by arrival, never by a negative offset.
            .filter(|r| h.press.is_none() || r.press || r.frame >= h.output_frame)
            .filter_map(|r| {
                // An activated HEARD track's event at its arrival (Part 1.1); every other at its
                // delivery stamp.
                let lead = if h.arrival.contains(&r.track) { i128::from(r.lead) } else { 0 };
                let frames = i128::from(r.frame) - lead - i128::from(h.output_frame);
                let samples = (frames * i128::from(h.session_rate) + rate / 2).div_euclid(rate);
                Some(RecEvent {
                    track: r.track,
                    channel: r.channel,
                    offset: i64::try_from(samples).ok()?,
                    tempo_shift: r.tempo_shift.into(),
                    msg: r.msg,
                })
            })
            .collect()
    }
}

/// Rebuild the clips of the journal at `path` into `e` through the normal take path, cut into laps by the loop the take recorded under (the header's
/// `loop_range`, #85), as one
/// "Record" undo step. The new clips are named `<Track>_recovered`; notes merged into a clip that
/// was already there keep its name. Returns the clips touched; none when no MIDI can be placed.
pub fn recover(e: &mut Engine, path: &Path) -> Result<Vec<ClipId>> {
    recover_with_takes(e, path, Vec::new()).map(|r| r.clips)
}

/// What [`recover_with_takes`] rebuilt: the clips touched, and how many note-ons played before the
/// count-in started were left out of them, as a normal stop counts them (#704).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovered {
    pub clips: Vec<ClipId>,
    pub before_count_in: usize,
    /// Why the pass was kept but not placed (ADR 0039 amendment, A.4), when it was refused.
    pub refused: Option<String>,
    /// The journal was cut off by the crash and its complete records were placed: how many
    /// (O.5.2, said by [`cut_off_note`]).
    pub cut_off: Option<usize>,
}

/// What crash recovery says of a journal cut off by the crash whose `n` complete records it read
/// (ADR 0039 amendment 2026-12-08, O.5.2).
pub fn cut_off_note(n: usize) -> String {
    if n == 1 {
        "Its MIDI journal was cut off by the crash; 1 MIDI event was recovered.".into()
    } else {
        format!("Its MIDI journal was cut off by the crash; {n} MIDI events were recovered.")
    }
}

/// A journal read back as a pass to place: the plan it was recorded with (its header's, naming
/// the journal), its events since the latch, where its held notes end and the loop it was cut by.
pub struct JournalPass {
    pub plan: Recording,
    pub events: Vec<RecEvent>,
    pub stop: Samples,
    pub loop_range: Option<Range>,
    /// The journal was cut off by a crash (O.5.2): how many complete records were read before the
    /// cut-off line. `None` for a complete journal.
    pub cut_off: Option<usize>,
    /// The pass's live controller snapshot (ADR 0069 section 4.3, S1).
    pub held: Vec<Held>,
    /// Each armed track's placement shift, from the header (ADR 0073 rule 3.12).
    pub shifts: Vec<crate::take_placement::TrackShift>,
    /// HEARD tracks whose shift never followed the header (its `pending` left after reading): placed
    /// at their arrival with shift 0, recovered without their delay (rule 3.12).
    pub unlatched: Vec<TrackId>,
    /// Of a pass over a followed clock: its parts and their events, in place of `events`.
    pub parts: Option<crate::take_parts::PassParts>,
    /// The copy kept of a journal with events past the point an interrupted pass is placed up to: they are
    /// not in `events`, and recovery deletes the journal.
    pub left_out: Option<PathBuf>,
}

impl JournalPass {
    /// A track of the pass recovered without its shift: one the header lacks, or one whose latched
    /// line never followed it, among the tracks that have events.
    pub fn any_missing_shift(&self) -> bool {
        !self.missing_shift_tracks().is_empty()
    }

    /// The tracks [`JournalPass::any_missing_shift`] finds, each once, in the order of their first
    /// event: each gets its own notice at recovery.
    pub fn missing_shift_tracks(&self) -> Vec<TrackId> {
        let shifts = crate::take_placement::Shifts(&self.shifts);
        let mut out: Vec<TrackId> = Vec::new();
        for t in self.events.iter().map(|ev| ev.track) {
            if !out.contains(&t) && (shifts.of(t).missing || self.unlatched.contains(&t)) {
                out.push(t);
            }
        }
        out
    }

    /// The pass's MIDI side, for [`crate::io::place_pass`].
    pub fn midi(&self) -> crate::io::MidiPass<'_> {
        crate::io::MidiPass {
            shifts: crate::take_placement::Shifts(&self.shifts),
            plan: &self.plan,
            events: &self.events,
            stop: self.stop,
            wrap: self.loop_range,
            held: &self.held,
        }
    }
}

/// Read the journal at `path` as a pass to place, for a pass that also recorded the audio `takes`
/// (the recording plan's), so its laps are cut through the same end as its audio recovery cuts
/// them. A complete journal and a cut-off one (its complete records) are a pass; a malformed one
/// and one that gives a read error are an error (O.5.1, O.5.2).
pub fn read_pass(path: &Path, takes: Vec<crate::io::Take>) -> Result<JournalPass> {
    let (journal, cut_off) = match read_journal(path) {
        Reading::Complete(j) => (j, None),
        Reading::CutOff(j) => {
            let n = j.records.len() + j.parts.events.len();
            (j, Some(n))
        }
        Reading::Malformed(why) | Reading::ReadError(why) => return Err(EngineError::Io(why)),
    };
    let events = journal.events();
    let h = &journal.header;
    // Held notes end a little after the last event (the journal doesn't record when Stop came).
    let stop = events.iter().map(|ev| ev.offset).max().unwrap_or(0).saturating_add(i64::from(h.session_rate) / 4);
    let plan = Recording {
        start: h.plan_start,
        pass: h.pass,
        punch: h.punch,
        rate: 0,
        takes,
        // The pass's end counts the journal's events as the audio recovery's does.
        midi_journal: Some(path.to_path_buf()),
        midi_placed: false,
        cycle: h.loop_range,
        end: None,
        count_in: h.count_in,
        // The pass and the latch the journal names (ADR 0073 amendment 2026-12-13, part 7).
        pass_id: h.pass_id,
        punch_in: h.punch_in,
        press: h.press.clone(),
        press_format: false,
        midi_expected: false,
        midi_tracks: Vec::new(),
        latch_id: h.latch_id,
        unplaced: None,
        followed: None,
    };
    let held = journal.snapshot.clone();
    let parts = journal.parts.of_pass(h.session_rate);
    Ok(JournalPass {
        plan,
        events,
        stop,
        loop_range: h.loop_range,
        cut_off,
        held,
        shifts: h.shifts.clone(),
        unlatched: h.pending.clone(),
        parts,
        left_out: None,
    })
}

/// After a recovered pass placed `ids` (`before`: the session before it was placed): the new clips
/// are named `<Track>_recovered`, and the note-ons played before the count-in are counted.
pub fn recovered(e: &mut Engine, before: &transit_model::Session, pass: &JournalPass, ids: Vec<ClipId>) -> Recovered {
    let before_count_in = crate::midi_take::played_before_count_in(&pass.plan, &pass.events);
    let mut named: Vec<(TrackId, usize)> = Vec::new();
    for id in &ids {
        if before.find_clip(*id).is_some() {
            continue;
        }
        let Some(track) = e.session().find_clip(*id).map(|(t, _)| t) else { continue };
        let n = match named.iter_mut().find(|(t, _)| *t == track) {
            Some((_, n)) => {
                *n += 1;
                *n
            }
            None => {
                named.push((track, 1));
                1
            }
        };
        let base = e.session().track(track).map_or_else(|| "Take".to_string(), |t| sanitize_name(&t.name));
        let name = if n == 1 { format!("{base}_recovered") } else { format!("{base}_recovered_{n:02}") };
        if let Some(clip) = e.session_mut().find_clip_mut(*id) {
            clip.name = name;
        }
    }
    Recovered { clips: ids, before_count_in, refused: None, cut_off: pass.cut_off }
}

/// [`recover`] for a pass that also recorded the audio `takes` (the recording plan's), so its laps
/// are cut through the same end as its audio recovery cuts them. A pass refused for its numbers
/// places nothing and says why in [`Recovered::refused`]; the journal is left as it is.
pub fn recover_with_takes(e: &mut Engine, path: &Path, takes: Vec<crate::io::Take>) -> Result<Recovered> {
    let pass = read_pass(path, takes)?;
    let before = e.session_arc();
    let placed = match &pass.parts {
        Some(parts) => crate::io::place_parts(e, &pass.plan, Vec::new(), Some(pass.midi()), parts, true),
        None => crate::io::place_pass(e, &pass.plan, Vec::new(), false, Some(pass.midi())),
    };
    Ok(match placed.midi {
        crate::io::MidiOutcome::Placed(ids) => recovered(e, &before, &pass, ids),
        crate::io::MidiOutcome::Empty => recovered(e, &before, &pass, Vec::new()),
        crate::io::MidiOutcome::Refused => Recovered { clips: Vec::new(), before_count_in: 0, refused: placed.refused, cut_off: None },
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn dir(name: &str) -> transit_test_support::TestDir {
        let d = transit_test_support::TestDir::new(&format!("midijournal-{name}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn header(tracks: Vec<TrackId>) -> Header {
        let plan = Recording {
            start: 48_000,
            pass: None,
            punch: None,
            rate: 0,
            takes: Vec::new(),
            midi_journal: None,
            midi_placed: false,
            cycle: None,
            end: None,
            count_in: None,
            pass_id: None,
            punch_in: false,
            press: None,
            latch_id: None,
            press_format: false,
            midi_expected: false,
            midi_tracks: Vec::new(),
            unplaced: None,
            followed: None,
        };
        let latch = Latch { output_frame: 10_000, position: 48_000, device_rate: 48_000, session_rate: 48_000 };
        Header::new(latch, &plan, None, tracks)
    }
    fn rec(frame: u64, msg: Msg) -> Record {
        Record { frame, track: TrackId(1), channel: 0, approximate: false, msg, lead: 0, tempo_shift: 0, unmapped: false, press: false }
    }
    /// ADR 0073 amendment A1 (S1-λ): a record keeps its event's lookahead and whether its own
    /// arrival was unmapped; a record without either writes exactly the line it wrote before (so a
    /// zero journal reads identically with and without the fields), and a line written before the
    /// fields existed reads them as 0 and false, never as an inferred 128. Control: a default of
    /// 128 for an absent `lead` fails the last assertion.
    #[test]
    fn a_record_keeps_its_lookahead_and_mapping_quality_and_an_old_line_reads_without_them() {
        let with = Record { lead: 128, unmapped: true, ..rec(50_240, Msg::NoteOn { pitch: 60, velocity: 100 }) };
        let text = serde_json::to_string(&with).unwrap();
        assert!(text.contains("\"lead\":128") && text.contains("\"unmapped\":true"), "{text}");
        assert_eq!(serde_json::from_str::<Record>(&text).unwrap(), with);
        let plain = rec(50_240, Msg::NoteOn { pitch: 60, velocity: 100 });
        let text = serde_json::to_string(&plain).unwrap();
        assert!(!text.contains("lead") && !text.contains("unmapped"), "a zero record writes the old line: {text}");
        let old = text.clone();
        let read: Record = serde_json::from_str(&old).unwrap();
        assert_eq!((read.lead, read.unmapped), (0, false), "an old line has no lookahead to infer");
    }
    fn two_notes() -> Vec<Record> {
        vec![
            rec(10_000 + 24_000, Msg::NoteOn { pitch: 60, velocity: 90 }),
            rec(10_000 + 48_000, Msg::NoteOff { pitch: 60, velocity: 0 }),
            rec(10_000 + 72_000, Msg::NoteOn { pitch: 64, velocity: 80 }),
            rec(10_000 + 96_000, Msg::NoteOff { pitch: 64, velocity: 0 }),
        ]
    }

    /// ADR 0073 amendment 2026-12-12, Part 1.5: an activated HEARD journal (its header names the
    /// track among `arrival`) places each event at its arrival, `frame - lead`, converted from the
    /// latch on its own; a journal that does not name it places at the delivery stamp even when the
    /// records carry a lookahead, and the field is absent from a header without it. Control: placing
    /// by arrival whenever `lead` is present moves the second journal's note by 128.
    #[test]
    fn an_activated_heard_journal_places_by_arrival_and_no_other_does() {
        let note = Record { lead: 128, ..rec(10_000 + 1_128, Msg::NoteOn { pitch: 60, velocity: 100 }) };
        let journal = |header: Header| Journal {
            header,
            records: vec![note],
            overruns: Vec::new(),
            snapshot: Vec::new(),
            parts: JournalParts::default(),
            truncated: false,
        };
        let heard = journal(header(vec![TrackId(1)]).with_arrival(vec![TrackId(1)]));
        assert_eq!(heard.events().iter().map(|e| e.offset).collect::<Vec<_>>(), vec![1_000], "arrival");
        let plain = journal(header(vec![TrackId(1)]));
        assert_eq!(plain.events().iter().map(|e| e.offset).collect::<Vec<_>>(), vec![1_128], "delivery: the lead alone never activates");
        assert!(!serde_json::to_string(&plain.header).unwrap().contains("arrival"), "absent from a header without it");
        let back: Header = serde_json::from_str(&serde_json::to_string(&heard.header).unwrap()).unwrap();
        assert_eq!(back.arrival, vec![TrackId(1)]);
    }

    #[test]
    fn the_latch_append_flushes_the_header_before_any_events() {
        let d = dir("write");
        let mut w = Writer::new(d.join("s.midijournal"));
        let h = header(vec![TrackId(1)]);
        // No periodic flush is due: the latch-time append must flush the header itself.
        w.append_with_flush_due(&h, &[], 0, |_| false).unwrap();
        let empty = read(w.path()).unwrap();
        assert_eq!((empty.header.clone(), empty.records.len()), (h.clone(), 0), "the header is written before any event");
        let records = two_notes();
        w.append(&h, &records[..2], 2).unwrap();
        w.append(&h, &records[2..], 4).unwrap();
        w.flush().unwrap();
        assert_eq!(w.consumed(), 4);
        let j = read(w.path()).unwrap();
        assert_eq!((j.header.clone(), j.records.clone(), j.truncated), (h, records, false));
        let path = w.path().to_path_buf();
        w.discard();
        assert!(!path.exists(), "a clean stop deletes the journal");
    }

    #[test]
    fn overrun_marks_are_journaled_beside_the_records_and_change_no_event() {
        let d = dir("marks");
        let mut w = Writer::new(d.join("s.midijournal"));
        let h = header(vec![TrackId(1)]);
        let records = two_notes();
        w.append(&h, &records[..2], 2).unwrap();
        w.mark(&h, [(10_000u64 + 30_000, 2u32)]).unwrap();
        w.append(&h, &records[2..], 4).unwrap();
        // The pass's marks so far: the first is already in the journal.
        w.mark(&h, [(10_000u64 + 30_000, 2u32)]).unwrap();
        w.flush().unwrap();
        assert_eq!(w.marks(), 1);
        let j = read(w.path()).unwrap();
        assert_eq!((j.records.clone(), j.overruns.clone(), j.truncated), (records.clone(), vec![Overrun { frame: 40_000, strips: 2 }], false));
        let plain = Journal { overruns: Vec::new(), ..j.clone() };
        assert_eq!(j.events(), plain.events(), "a mark changes no event of the take");
    }

    #[test]
    fn a_journal_cut_off_mid_record_keeps_the_complete_records() {
        let d = dir("cut");
        let path = d.join("s.midijournal");
        let mut w = Writer::new(path.clone());
        w.append(&header(vec![TrackId(1)]), &two_notes(), 4).unwrap();
        w.flush().unwrap();
        let text = std::fs::read(&path).unwrap();
        std::fs::write(&path, &text[..text.len() - 9]).unwrap();
        let j = read(&path).unwrap();
        assert_eq!((j.records.len(), j.truncated), (3, true));
    }

    /// A reader that hands out `bytes` and then fails, as a disk that cannot be read further does.
    struct FailsAfter(std::io::Cursor<Vec<u8>>);

    impl std::io::Read for FailsAfter {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match std::io::Read::read(&mut self.0, buf)? {
                0 => Err(std::io::Error::other("injected read error")),
                n => Ok(n),
            }
        }
    }

    /// ADR 0039 amendment 2026-12-08, O.5.1: a journal reads as complete, cut off (its last line
    /// without its line break, the records before it kept), malformed (a broken line ending with
    /// its break, at the end or before it) or a read error, never one for another.
    #[test]
    fn the_journal_reader_tells_cut_off_from_malformed_from_a_read_error() {
        let d = dir("four-results");
        let path = d.join("s.midijournal");
        let mut w = Writer::new(path.clone());
        w.append(&header(vec![TrackId(1)]), &two_notes(), 4).unwrap();
        w.flush().unwrap();
        drop(w);
        let whole = std::fs::read(&path).unwrap();
        let lines: Vec<&[u8]> = whole.split_inclusive(|b| *b == b'\n').collect();
        assert_eq!(lines.len(), 5, "a header and four records");
        let at = |bytes: Vec<u8>| {
            std::fs::write(&path, bytes).unwrap();
            read_journal(&path)
        };
        let Reading::Complete(j) = at(whole.clone()) else { panic!("the whole journal is complete") };
        assert_eq!(j.records, two_notes());
        // The last line without its break: cut off, the three records before it.
        let Reading::CutOff(j) = at(whole[..whole.len() - 9].to_vec()) else { panic!("a last line without its break is cut off") };
        assert_eq!(j.records, two_notes()[..3].to_vec());
        // Even a last line that would parse is cut off without its break.
        let Reading::CutOff(j) = at(whole[..whole.len() - 1].to_vec()) else { panic!("a whole record without its break is cut off") };
        assert_eq!(j.records.len(), 3);
        // A broken last line that ends with its break: malformed, not cut off.
        let mut broken_last: Vec<u8> = lines[..4].concat();
        broken_last.extend_from_slice(b"{\"frame\":1\n");
        let Reading::Malformed(why) = at(broken_last) else { panic!("a broken line with its break is malformed") };
        assert!(why.contains("line 5 is not a MIDI journal record"), "{why}");
        // A broken line before the last: malformed, whatever follows it.
        let mut broken_inside: Vec<u8> = lines[..2].concat();
        broken_inside.extend_from_slice(b"not a record\n");
        broken_inside.extend_from_slice(&lines[2..].concat());
        let Reading::Malformed(why) = at(broken_inside) else { panic!("a broken line before the last is malformed") };
        assert!(why.contains("line 3"), "{why}");
        // A header that is not one, and a zero-byte file: malformed.
        assert!(matches!(at(b"{}\n".to_vec()), Reading::Malformed(why) if why.contains("not a MIDI journal")));
        assert!(matches!(at(Vec::new()), Reading::Malformed(_)), "zero bytes");
        // The operating system's error while reading, after the header and a record.
        let failing = FailsAfter(std::io::Cursor::new(lines[..2].concat()));
        assert!(matches!(reading(scan(BufReader::new(failing), &path)), Reading::ReadError(why) if why.contains("injected read error")));
        let failing = FailsAfter(std::io::Cursor::new(Vec::new()));
        assert!(matches!(reading(scan(BufReader::new(failing), &path)), Reading::ReadError(_)), "before the header");
        // A file that cannot be opened is a read error too.
        assert!(matches!(read_journal(&d.join("gone.midijournal")), Reading::ReadError(_)));
    }

    #[test]
    fn a_journal_with_two_notes_and_no_clip_rebuilds_the_clip_at_the_right_ticks() {
        let d = dir("recover");
        let path = d.join("s.midijournal");
        let mut e = Engine::default();
        let t = TrackId(e.execute("track.new", &serde_json::json!({"kind": "midi", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap());
        let mut w = Writer::new(path.clone());
        let mut h = header(vec![t]);
        h.plan_start = 0;
        let records: Vec<Record> = two_notes().into_iter().map(|r| Record { track: t, ..r }).collect();
        w.append(&h, &records, 4).unwrap();
        w.flush().unwrap();
        let ids = recover(&mut e, &path).unwrap();
        assert_eq!(ids.len(), 1);
        let s = e.session();
        let (_, clip) = s.find_clip(ids[0]).unwrap();
        assert_eq!(clip.name, "Keys_recovered");
        let transit_model::ClipContent::Midi { sequence } = &clip.content else { panic!("not MIDI") };
        // 120 bpm at 48 kHz: a beat is 24,000 samples, 960 ticks.
        let notes: Vec<_> = sequence.notes.iter().map(|n| (n.pitch, n.start, n.length, n.velocity)).collect();
        assert_eq!(notes, vec![(60, 960, 960, 90), (64, 2880, 960, 80)]);
    }

    /// A journal recorded after a count-in of 24,000 samples (a half second): its note-ons at the
    /// `offsets` (samples from the latch), recovered into a fresh engine.
    fn recovered_after_count_in(name: &str, offsets: &[i64]) -> Recovered {
        let d = dir(name);
        let path = d.join("s.midijournal");
        let mut e = Engine::default();
        let t = TrackId(e.execute("track.new", &serde_json::json!({"kind": "midi", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap());
        let plan = Recording { start: 0, count_in: Some(24_000), ..Recording::new(0) };
        let latch = Latch { output_frame: 100_000, position: 0, device_rate: 48_000, session_rate: 48_000 };
        let h = Header::new(latch, &plan, None, vec![t]);
        let mut records = Vec::new();
        for (i, off) in offsets.iter().enumerate() {
            let frame = u64::try_from(100_000 + off).unwrap();
            let pitch = 60 + u8::try_from(i).unwrap();
            records.push(Record { track: t, ..rec(frame, Msg::NoteOn { pitch, velocity: 90 }) });
            records.push(Record { track: t, ..rec(frame + 4_000, Msg::NoteOff { pitch, velocity: 0 }) });
        }
        let mut w = Writer::new(path.clone());
        w.append(&h, &records, records.len()).unwrap();
        w.flush().unwrap();
        recover_with_takes(&mut e, &path, Vec::new()).unwrap()
    }

    #[test]
    fn a_recovered_take_counts_the_notes_played_before_the_count_in_started() {
        // One note a quarter second before the count-in began, one inside it, one after the latch.
        let r = recovered_after_count_in("before-count-in", &[-36_000, -12_000, 12_000]);
        assert_eq!(r.before_count_in, 1);
        assert!(!r.clips.is_empty(), "the notes from the count-in on are recovered");
        let r = recovered_after_count_in("no-early-notes", &[-12_000, 12_000]);
        assert_eq!(r.before_count_in, 0, "a pickup in the count-in is no early note");
    }

    /// A recovered journal of one note held across the loop end, with the session's Cycle state
    /// at recovery time set by `edit`: the clips as (range, notes) per lap.
    fn recovered_laps(name: &str, loop_range: Option<Range>, edit: impl FnOnce(&mut transit_model::Session)) -> Vec<(Range, usize)> {
        recovered_laps_of(
            name,
            loop_range,
            &[(20_000, Msg::NoteOn { pitch: 60, velocity: 90 }), (70_000, Msg::NoteOff { pitch: 60, velocity: 0 })],
            edit,
        )
    }

    /// As [`recovered_laps`] for the given `(frame, message)` records of the one track.
    fn recovered_laps_of(
        name: &str,
        loop_range: Option<Range>,
        msgs: &[(u64, Msg)],
        edit: impl FnOnce(&mut transit_model::Session),
    ) -> Vec<(Range, usize)> {
        let d = dir(name);
        let path = d.join("s.midijournal");
        let mut e = Engine::default();
        let t = TrackId(e.execute("track.new", &serde_json::json!({"kind": "midi", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap());
        let plan = Recording {
            start: 96_000,
            pass: None,
            punch: None,
            rate: 0,
            takes: Vec::new(),
            midi_journal: None,
            midi_placed: false,
            cycle: None,
            end: None,
            count_in: None,
            pass_id: None,
            punch_in: false,
            press: None,
            latch_id: None,
            press_format: false,
            midi_expected: false,
            midi_tracks: Vec::new(),
            unplaced: None,
            followed: None,
        };
        let latch = Latch { output_frame: 10_000, position: 96_000, device_rate: 48_000, session_rate: 48_000 };
        let header = Header::new(latch, &plan, loop_range, vec![t]);
        // Lap length 48,000: a note from 10,000 to 60,000 after the latch crosses one wrap, and a
        // controller lands in the second lap.
        let records: Vec<Record> = msgs
            .iter()
            .map(|&(frame, msg)| Record {
                frame,
                track: t,
                channel: 0,
                approximate: false,
                msg,
                lead: 0,
                tempo_shift: 0,
                unmapped: false,
                press: false,
            })
            .collect();
        let mut w = Writer::new(path.clone());
        w.append(&header, &records, records.len()).unwrap();
        w.flush().unwrap();
        edit(e.session_mut());
        let ids = recover(&mut e, &path).unwrap();
        let s = e.session();
        ids.iter()
            .map(|id| {
                let clip = s.track(t).unwrap().playlists.iter().flat_map(|p| &p.clips).find(|c| c.id == *id).unwrap();
                let transit_model::ClipContent::Midi { sequence } = &clip.content else { panic!("not MIDI") };
                (clip.range(), sequence.notes.len() + sequence.ctrls.len())
            })
            .collect()
    }

    #[test]
    fn recovery_cuts_laps_by_the_loop_the_take_recorded_with_not_the_cycle_state_now() {
        let own = Range::new(96_000, 144_000);
        let expected = vec![(own, 1), (own, 1)];
        // The session's Cycle at recovery time: off, moved elsewhere, and a different length.
        let off = recovered_laps("off", Some(own), |s| s.edit.loop_playback = false);
        let moved = recovered_laps("moved", Some(own), |s| {
            s.edit.loop_playback = true;
            s.edit.loop_range = Range::new(0, 24_000);
        });
        let longer = recovered_laps("longer", Some(own), |s| {
            s.edit.loop_playback = true;
            s.edit.loop_range = Range::new(96_000, 480_000);
        });
        assert_eq!((off, moved, longer), (expected.clone(), expected.clone(), expected));
    }

    #[test]
    fn a_take_that_played_straight_through_recovers_as_one_clip_even_if_cycle_is_on_now() {
        let laps = recovered_laps("straight", None, |s| {
            s.edit.loop_playback = true;
            s.edit.loop_range = Range::new(96_000, 144_000);
        });
        assert_eq!(laps.len(), 1, "{laps:?}");
    }

    #[test]
    fn controller_only_and_note_plus_controller_laps_recover_by_the_take_loop() {
        let own = Range::new(96_000, 144_000);
        let cc = |frame, value| (frame, Msg::Cc { cc: 1, value });
        let cc_only = recovered_laps_of("cconly", Some(own), &[cc(20_000, 10), cc(70_000, 90)], |s| s.edit.loop_playback = false);
        assert_eq!(cc_only, vec![(own, 1), (own, 1)], "a controller in each lap");
        let both = [(20_000, Msg::NoteOn { pitch: 60, velocity: 90 }), cc(30_000, 5), (70_000, Msg::NoteOff { pitch: 60, velocity: 0 })];
        let mixed = recovered_laps_of("both", Some(own), &both, |s| s.edit.loop_playback = false);
        assert_eq!(mixed, vec![(own, 2), (own, 1)], "lap 1: note and controller; lap 2: the note's remainder");
    }

    /// #327: a pickup played over the count-in is journaled with its device frame, before the
    /// latch's; recovery starts the clip at it, as the live take does. No header field was added:
    /// a journal from before #327 has no such frame and recovers as it did (the two-note test above).
    #[test]
    fn a_journal_with_a_pickup_before_its_latch_recovers_the_clip_from_the_pickup() {
        let d = dir("pickup");
        let path = d.join("s.midijournal");
        let mut e = Engine::default();
        let t = TrackId(e.execute("track.new", &serde_json::json!({"kind": "midi", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap());
        let mut w = Writer::new(path.clone());
        // The latch at device frame 10,000 is session sample 48,000; the pickup 6,000 frames before it.
        let pickup = [rec(4_000, Msg::NoteOn { pitch: 59, velocity: 70 }), rec(7_000, Msg::NoteOff { pitch: 59, velocity: 0 })];
        let records: Vec<Record> = pickup.into_iter().chain(two_notes()).map(|r| Record { track: t, ..r }).collect();
        w.append(&header(vec![t]), &records, records.len()).unwrap();
        w.flush().unwrap();
        let ids = recover(&mut e, &path).unwrap();
        assert_eq!(ids.len(), 1);
        let s = e.session();
        let (_, clip) = s.find_clip(ids[0]).unwrap();
        assert_eq!(clip.start, 42_000, "the clip starts at the pickup");
        let transit_model::ClipContent::Midi { sequence } = &clip.content else { panic!("not MIDI") };
        let notes: Vec<_> = sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
        // 6,000 samples is 240 ticks: the downbeat notes sit where they did, 240 ticks into the clip.
        assert_eq!(notes, vec![(59, 0, 120), (60, 240 + 960, 960), (64, 240 + 2_880, 960)]);
    }
}
