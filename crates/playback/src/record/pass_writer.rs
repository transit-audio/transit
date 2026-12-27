//! The thread that writes a take, over a followed clock (#940): it writes down beside the audio what was played
//! meanwhile, and ends when the callback says that the recording takes no more parts. Main has no part in it, so
//! neither a stalled window nor how often the host looks changes where a part lies or how long the file gets.
//!
//! Each round of the writer goes in one order: what the callback published ([`PassWriter::look`]), then the
//! audio there is, then the lines ([`PassWriter::round`]). So no line speaks of audio that is not in the file.
//!
//! **A file that cannot be written does not end the recording.** The audio has a file of its own, and the same
//! lines are kept in memory, from which Stop places the takes. Only a crash would then lose the places, and
//! that is said ([`Followed::file_error`]). After a failed write nothing more is written: a line cut in two
//! hides every line after it.
use super::pass_lines::{Devices, Next, PassLines, Published};
use super::start::Status;
use super::start::edges::{Edge, EdgeAsker};
use super::writer_start::WriterStart;
use super::{Recorder, Shared, TakeWriter};
use crate::player::restarts::{Boundary, Reader, What};
use std::path::PathBuf;
use std::sync::PoisonError;
#[cfg(any(test, feature = "test-hooks"))]
use std::sync::atomic::Ordering;
use transit_model::parts_file::{self, Line, PassHeard, Start};

/// Rounds of the writer (10 ms each) Stop waits for the callback to say that the recording is over: a block and
/// what the output holds are far less. An output whose callbacks ceased says nothing, so the writer counts.
const CLOSE_ROUNDS: u32 = 50;
/// The rounds it waits in all, for what was still heard before Stop to be received and written.
const STOP_ROUNDS: u32 = 200;

/// What a recording kept over its master's restarts is given before its take is prepared.
pub struct FollowedPass {
    pub(crate) reader: Reader,
    pub(crate) pass: Option<transit_model::PassId>,
    pub(crate) output_rate: u32,
    pub(crate) session_rate: u32,
    /// Who tells the input frames heard at the boundaries; none: input and output are one device.
    pub(crate) edges: Option<EdgeAsker>,
}

/// The boundaries a recording can have at most.
pub(super) const EDGES: usize = 2 * crate::player::restarts::PARTS as usize;

/// The recorder's side of it, on Main.
#[derive(Default)]
pub(super) struct Restarts {
    /// Input and output are one device: one clock, one count.
    pub(super) duplex: bool,
    /// For the next take prepared.
    pub(super) next: Option<FollowedPass>,
    /// The take that is written is such a recording.
    pub(super) running: bool,
}

impl Restarts {
    pub(super) fn on(duplex: bool) -> Self {
        Restarts { duplex, ..Restarts::default() }
    }
}

impl Recorder {
    /// Before a take is prepared: it is a recording kept over its master's restarts.
    pub fn keep_over_restarts(&mut self, pass: FollowedPass) {
        self.restarts.next = Some(pass);
    }

    /// What the last finished recording left beside its takes, if it was one kept over its master's restarts; once.
    pub fn take_followed(&mut self) -> Option<Followed> {
        self.shared.followed.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    /// Tests: from now on the disk is full for the file of what was played, and for nothing else.
    #[cfg(any(test, feature = "test-hooks"))]
    #[doc(hidden)]
    pub fn fail_followed_file_for_test(&self) {
        self.shared.fail_parts.store(true, Ordering::Release);
    }
}

/// What such a recording leaves beside its takes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Followed {
    /// What was played, and where the takes hold what was heard of it.
    pub heard: PassHeard,
    /// The file with the same lines; to be removed once the takes are placed. None: it could not be made.
    pub file: Option<PathBuf>,
    /// Why the file does not have all of them. The takes are placed all the same.
    pub file_error: Option<String>,
}

/// Where the lines go.
struct Sink {
    path: PathBuf,
    file: Option<std::fs::File>,
    /// The file is there, whole or not.
    made: bool,
    error: Option<String>,
    /// Tests: the disk takes half of what is written next, and nothing after it.
    #[cfg(any(test, feature = "test-hooks"))]
    full: bool,
}

impl Sink {
    /// Nothing is made before there is a line: a recording that never started leaves no file.
    fn append(&mut self, lines: &[Line]) {
        if lines.is_empty() || self.error.is_some() {
            return;
        }
        if self.file.is_none() {
            // The take is new, so a file of this name is of a take that is gone.
            match std::fs::File::create(&self.path) {
                Ok(file) => (self.file, self.made) = (Some(file), true),
                Err(error) => return self.fail(&error),
            }
        }
        #[cfg(any(test, feature = "test-hooks"))]
        if self.full {
            let mut whole = Vec::new();
            let _ = parts_file::write(&mut whole, lines);
            let _ = self.file.as_mut().map(|file| std::io::Write::write_all(file, &whole[..whole.len() / 2]));
            return self.fail(&std::io::ErrorKind::StorageFull.into());
        }
        let written = self.file.as_mut().map_or(Ok(()), |file| parts_file::write(file, lines));
        if let Err(error) = written {
            self.fail(&error);
        }
    }

    fn fail(&mut self, error: &std::io::Error) {
        log::warn!("recording: {} could not be written, and is not written further: {error}", self.path.display());
        (self.file, self.error) = (None, Some(error.to_string()));
    }
}

pub(super) struct PassWriter {
    reader: Reader,
    start: Start,
    /// Who tells the input frames heard at the boundaries; none: input and output are one device.
    edges: Option<EdgeAsker>,
    /// From the first record on. A recording that began without a followed clock has none, and is written as any.
    lines: Option<PassLines>,
    sink: Sink,
    /// What the callback published, as this round began.
    published: Published,
    records: Vec<Boundary>,
    holds: bool,
    latched: bool,
    /// The recording is over: nothing more is written.
    over: bool,
    /// Rounds since Stop.
    stopping: u32,
}

impl PassWriter {
    /// `path`: the pass's first take file. `rate`: the input's.
    pub(super) fn new(pass: FollowedPass, rate: u32, path: &std::path::Path) -> Self {
        let start = Start { version: parts_file::VERSION, pass: pass.pass, rate, output_rate: pass.output_rate, session_rate: pass.session_rate };
        PassWriter {
            reader: pass.reader,
            start,
            edges: pass.edges,
            lines: None,
            sink: Sink {
                path: parts_file::parts_file(path),
                file: None,
                made: false,
                error: None,
                #[cfg(any(test, feature = "test-hooks"))]
                full: false,
            },
            published: Published::default(),
            records: Vec::new(),
            holds: false,
            latched: false,
            over: false,
            stopping: 0,
        }
    }

    /// As a round begins, before the audio is taken: how far the callback has got.
    pub(super) fn look(&mut self) {
        let records = &mut self.records;
        let known = self.reader.read(|record| records.push(record));
        self.published = Published { seen: known.input, closed: known.closed };
    }

    /// After the audio of this round is in the takes. True: the recording is over, and the capture ends.
    pub(super) fn round(&mut self, shared: &Shared, gate: &WriterStart, takes: &[TakeWriter]) -> bool {
        #[cfg(any(test, feature = "test-hooks"))]
        {
            self.sink.full = shared.fail_parts.load(Ordering::Acquire);
        }
        if self.lines.is_none() {
            let Some(first) = self.records.first() else { return false };
            let latch = match gate.reader.status() {
                Status::Started(point) => point.output_frame,
                _ => first.output_frame,
            };
            let devices = if self.edges.is_some() { Devices::Separate } else { Devices::Duplex };
            self.lines = Some(PassLines::new(self.start, devices, latch));
        }
        let Some(lines) = &mut self.lines else { return false };
        let file = takes.iter().map(|take| take.frames).max().unwrap_or(0);
        if !self.holds
            && file > 0
            && let Some(first) = shared.losses.origin()
        {
            self.holds = true;
            lines.holds(first, 0);
        }
        if !self.latched
            && let Some(latch) = gate.latch_decided()
        {
            self.latched = true;
            lines.latched(latch);
        }
        let delivered = shared.history.committed().map(|committed| committed.end).or(self.published.seen).unwrap_or(0);
        let records = std::mem::take(&mut self.records);
        self.answers(gate);
        let Some(lines) = &mut self.lines else { return false };
        let next = lines.round(records.iter().map(|record| line_of(*record)), self.published, delivered, file);
        if let Some(edges) = &mut self.edges {
            for (edge, host_ns) in records.iter().filter_map(asks) {
                if let Some(refused) = edges.ask(edge, host_ns) {
                    lines.timed(refused.edge.part, refused.edge.end, refused.input);
                }
            }
        }
        self.sink.append(&lines.take_unwritten());
        if !self.over && next != Next::GoOn {
            log::info!("recording: the pass over a followed clock is over ({next:?})");
        }
        self.over |= next != Next::GoOn;
        self.over
    }

    /// Takes in what the input's timing said since the last round.
    fn answers(&mut self, gate: &WriterStart) {
        let (Some(lines), Some(edges)) = (&mut self.lines, &mut self.edges) else { return };
        for heard in edges.answers() {
            if heard.estimated {
                gate.reader.mark_approximate();
            }
            lines.timed(heard.edge.part, heard.edge.end, heard.input);
        }
    }

    /// Stop asked for the end: true once nothing more is waited for.
    pub(super) fn stopped(&mut self, gate: &WriterStart) -> bool {
        self.stopping += 1;
        // It never started, or not over a followed clock: there is no more to wait for than of any take.
        let nothing = self.lines.is_none() && (self.published.closed || !matches!(gate.reader.status(), Status::Started(_)));
        nothing || self.over || self.stopping > if self.published.closed { STOP_ROUNDS } else { CLOSE_ROUNDS }
    }

    /// The writer is done: what is still open stays unknown.
    pub(super) fn finish(mut self, gate: &WriterStart, takes: &[TakeWriter]) -> Option<Followed> {
        self.answers(gate);
        let mut lines = self.lines.take()?;
        if !self.latched {
            lines.latched(gate.latch_decided().flatten());
        }
        lines.ends(self.published.seen, takes.iter().map(|take| take.frames).max().unwrap_or(0));
        self.sink.append(&lines.take_unwritten());
        Some(Followed { heard: lines.heard().clone(), file: self.sink.made.then_some(self.sink.path), file_error: self.sink.error })
    }
}

/// The boundary of `record` that is no count from the latch, and when its output frame is presented.
fn asks(record: &Boundary) -> Option<(Edge, Option<u64>)> {
    let end = match record.what {
        What::Begin { .. } if record.part > 0 => false,
        What::End { .. } => true,
        What::Begin { .. } | What::Close { .. } => return None,
    };
    Some((Edge { part: record.part, end }, record.host_ns))
}

pub(crate) fn line_of(record: Boundary) -> Line {
    let Boundary { part, output_frame: frame, input_seen: seen, .. } = record;
    match record.what {
        What::Begin { position } => Line::Begin { part, frame, position, seen },
        What::End { position, .. } => Line::End { part, frame, position, seen },
        What::Close { .. } => Line::Close,
    }
}

#[cfg(test)]
#[path = "pass_writer_tests.rs"]
mod tests;
