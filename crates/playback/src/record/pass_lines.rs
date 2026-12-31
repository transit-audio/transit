//! What the thread that writes a take keeps of what was played meanwhile, over a followed clock (#940): the
//! lines of the file beside the take ([`parts_file`]), and when the writing ends. The callback's published
//! records come in, and the input frames heard at them; the same lines place the take at Stop and after a crash.
//!
//! - One duplex device: which input frame was heard at an output frame is a count from the latch.
//! - Separate devices: each boundary's input frame comes from the input's own timing ([`PassLines::timed`]). Only the
//!   first part's beginning is counted, a converter's lead after the latch: some 17 frames, over which two clocks do not
//!   part.
//! - Once for each second of input a line says how far the file is accounted for ([`Line::Safe`]). It is never
//!   past a boundary that may still be to come, nor past one whose place is not decided.

use transit_model::parts_file::{Line, PassHeard, Start, Timing};

/// How long, in seconds of input, the output may stand still under a pass before the writing ends without it.
const OUTPUT_GONE_SECONDS: u64 = 2;

/// How input frames follow from output frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Devices {
    /// One clock, one count.
    Duplex,
    Separate,
}

/// What the callback has published by now, beside its records.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Published {
    /// The input frames received: every record still to come lies at or after them.
    pub(crate) seen: Option<u64>,
    /// The pass takes no further part, and all of its records were given.
    pub(crate) closed: bool,
}

/// What the writer does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    GoOn,
    /// The pass closed, and the file holds all that was heard of it.
    Closed,
    /// The output's callbacks ceased: no close will come.
    OutputGone,
}

pub(crate) struct PassLines {
    heard: PassHeard,
    unwritten: Vec<Line>,
    devices: Devices,
    /// The output frame the pass latched at.
    latch: u64,
    /// The count last published, and the input delivered when it was first seen.
    moved: Option<(Option<u64>, u64)>,
    /// The input delivered when the last safe line was considered.
    safe_at: u64,
    /// The input delivered when the pass was seen closed.
    closed_at: Option<u64>,
}

impl PassLines {
    pub(crate) fn new(start: Start, devices: Devices, latch: u64) -> Self {
        let mut lines = Self { heard: PassHeard::default(), unwritten: Vec::new(), devices, latch, moved: None, safe_at: 0, closed_at: None };
        lines.add(Line::Start(start));
        lines
    }

    fn add(&mut self, line: Line) {
        // Only what a reader will take is written, so memory and file never tell two things.
        if self.heard.add(line) {
            self.unwritten.push(line);
        } else {
            log::warn!("a line of what was played under a recording does not follow: {line:?}");
        }
    }

    /// The input frame heard at the latch was decided; none: it cannot be.
    pub(crate) fn latched(&mut self, input: Option<u64>) {
        self.add(Line::Latched { input });
        self.count();
    }

    /// From input frame `input` on the file holds the input, from its frame `file` on.
    pub(crate) fn holds(&mut self, input: u64, file: u64) {
        self.add(Line::Holds { input, file });
    }

    /// The input frame heard at a boundary of `part` was decided; none: it cannot be. One that has its answer
    /// already keeps it: where the latch was heard cannot be told, or the writer gave up.
    pub(crate) fn timed(&mut self, part: u16, end: bool, input: Option<u64>) {
        if self.untimed().any(|(of, at_end, _)| (of, at_end) == (part, end)) {
            self.add(Line::Timed { part, end, input });
        }
    }

    /// The boundaries that wait for the input's own timing: part, whether it is the end, and its output frame.
    pub(crate) fn untimed(&self) -> impl Iterator<Item = (u16, bool, u64)> + '_ {
        let edges = self.heard.parts.iter().flat_map(|p| [Some((p.number, false, p.begin)), p.end.map(|end| (p.number, true, end))]);
        edges.flatten().filter(|(_, _, edge)| edge.input == Timing::Pending).map(|(part, end, edge)| (part, end, edge.frame))
    }

    /// Settles what is a count from the latch.
    fn count(&mut self) {
        let Some(start) = self.heard.start else { return };
        let latched = match self.heard.latched {
            Timing::Pending => return,
            Timing::Refused => None,
            Timing::At(input) => Some(input),
        };
        let counted: Vec<_> =
            self.untimed().filter(|(part, end, _)| latched.is_none() || self.devices == Devices::Duplex || (*part, *end) == (0, false)).collect();
        for (part, end, frame) in counted {
            let (rate, output) = (u128::from(start.rate), u128::from(start.output_rate.max(1)));
            let after = (u128::from(frame.saturating_sub(self.latch)) * rate + output / 2) / output;
            // With no place for the latch none has one in the file.
            let input = latched.map(|latched| latched.saturating_add(u64::try_from(after).unwrap_or(u64::MAX)));
            self.timed(part, end, input);
        }
    }

    /// One round of the writer, after it wrote the audio it had: `records` are the lines of the records given out since
    /// the last one, `delivered` the input frames the input has delivered, `file` the frames in the file.
    pub(crate) fn round(&mut self, records: impl IntoIterator<Item = Line>, published: Published, delivered: u64, file: u64) -> Next {
        for record in records {
            self.add(record);
        }
        self.count();
        let second = self.heard.start.map_or(1, |s| u64::from(s.rate.max(1)));
        if self.moved.is_none_or(|(seen, _)| seen != published.seen) {
            self.moved = Some((published.seen, delivered));
        }
        let ended = published.closed && self.ended(delivered, file, second);
        if ended || delivered.saturating_sub(self.safe_at) >= second {
            self.safe_at = delivered;
            self.safe(published.seen, file);
        }
        let still = self.moved.is_some_and(|(_, at)| delivered.saturating_sub(at) >= OUTPUT_GONE_SECONDS * second);
        if ended {
            Next::Closed
        } else if still && !published.closed {
            Next::OutputGone
        } else {
            Next::GoOn
        }
    }

    /// Whether the file holds what was heard before the last part ended. What was heard as a musician stopped is
    /// received up to a round trip later. Not for longer than a second after the close, in which the input's
    /// timing decides too.
    fn ended(&mut self, delivered: u64, file: u64, second: u64) -> bool {
        let closed_at = *self.closed_at.get_or_insert(delivered);
        let holds = self.heard.parts.last().and_then(|p| p.end).is_none_or(|end| match end.input {
            Timing::At(input) => self.heard.file_frames_before(input).is_some_and(|frames| frames <= file) && input <= delivered,
            Timing::Pending => false,
            Timing::Refused => true,
        });
        holds || delivered.saturating_sub(closed_at) >= second
    }

    /// The writer is done with `file` frames in the file: what is still open gets no answer any more.
    pub(crate) fn ends(&mut self, seen: Option<u64>, file: u64) {
        if self.heard.latched == Timing::Pending {
            self.latched(None);
        }
        let open: Vec<_> = self.untimed().collect();
        for (part, end, _) in open {
            self.timed(part, end, None);
        }
        self.safe(seen, file);
    }

    /// How far the file is accounted for by the lines so far.
    fn safe(&mut self, seen: Option<u64>, file: u64) {
        if !matches!(self.heard.latched, Timing::At(_)) {
            return;
        }
        let known = |input| self.heard.file_frames_before(input);
        let Some(mut safe) = (if self.heard.closed { Some(file) } else { seen.and_then(known) }) else { return };
        match self.heard.first_pending() {
            None => {}
            Some(Some(seen)) => safe = safe.min(known(seen).unwrap_or(0)),
            Some(None) => return,
        }
        let safe = safe.min(file);
        if self.heard.safe.is_none_or(|last| last < safe) {
            self.add(Line::Safe { file: safe });
        }
    }

    /// The lines to append to the file, in order, once each.
    pub(crate) fn take_unwritten(&mut self) -> Vec<Line> {
        std::mem::take(&mut self.unwritten)
    }

    /// The pass as its lines tell it.
    pub(crate) fn heard(&self) -> &PassHeard {
        &self.heard
    }
}

#[cfg(test)]
#[path = "pass_lines_tests.rs"]
mod tests;
