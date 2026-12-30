//! The journal of a pass recorded over a followed clock: the boundaries of its parts and its events, each
//! event with the part and the position it was given while it was recorded, so reading them back works
//! nothing out ([`crate::take_parts`]). A boundary is written before the events of its part. No other
//! pass has these lines; an older build does not read a journal that has.

use crate::take_parts::{PartEvent, PassParts, read};
use transit_model::parts_file;

/// One line of such a journal.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartsLine {
    Boundary(parts_file::Line),
    Event(PartEvent),
    /// Captured events may be missing from this output frame on.
    LostFrom(u64),
}

/// The lines of a journal as read back.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct JournalParts {
    pub heard: parts_file::PassHeard,
    pub events: Vec<PartEvent>,
    pub lost_from: Option<u64>,
}

impl JournalParts {
    /// Take the next line; false: it does not follow from those before it.
    pub(super) fn add(&mut self, line: PartsLine) -> bool {
        match line {
            PartsLine::Boundary(line) => return self.heard.add(line),
            PartsLine::Event(event) => self.events.push(event),
            PartsLine::LostFrom(frame) => self.lost_from = Some(self.lost_from.map_or(frame, |lost| lost.min(frame))),
        }
        true
    }

    /// The MIDI side of the pass; none when it is not one with parts.
    pub fn of_pass(&self, session_rate: u32) -> Option<PassParts> {
        self.heard.start?;
        Some(read::midi_parts(&self.heard, self.events.clone(), self.lost_from, session_rate))
    }
}
