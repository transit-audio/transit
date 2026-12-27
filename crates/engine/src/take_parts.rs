//! The parts of a recording made while a MIDI clock was followed: the master may stop and start again
//! under it, and each stretch of playback is a part, a take of its own. Two parts may overlap on the
//! timeline (a restart from the top) or lie apart (a Continue later on); both are kept.
//!
//! Where a part lies and where it is in the take file are given, never worked out here: the audio
//! callback wrote down what it played ([`Part::begin`], [`Part::end`]) and the recorder what was heard
//! then ([`PartAudio`]). Every event of the pass names the part it belongs to and its position
//! ([`PartEvent`]). Stop and crash recovery place a pass by the same functions, from the same values.
//!
//! - A part's take has the part's number ([`crate::take_laps::Lap::index`]'s place in the pass's
//!   numbering), the same on every track; an empty part, and a track silent in a part, give no take.
//! - Nothing of the cutting of a cycle into laps applies: no short last lap, no held note taken up again.
//!   A note with no release in its part ends where the part ends.
//! - A pass of one part is placed as any straight pass, an overdub into one clip included.

use crate::midi_take::Msg;
use serde::{Deserialize, Serialize};
use transit_model::TrackId;
use transit_time::Samples;

/// Where playback started or stopped: the output frame, and the session's position there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edge {
    pub frame: u64,
    pub position: Samples,
}

/// One stretch of playback of a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    /// Its number in the pass, from 0. Empty parts have numbers too.
    pub number: u16,
    pub begin: Edge,
    pub end: Edge,
    pub audio: PartAudio,
}

impl Part {
    /// Playback stopped before anything of it was heard: no take, and no restart to speak of.
    pub fn is_empty(&self) -> bool {
        self.end.frame <= self.begin.frame || self.end.position <= self.begin.position
    }
}

/// What of the input was heard over a part, in session samples since the input frame heard at the
/// pass's latch: the same for every take of the pass, each file's own lead comes on top.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PartAudio {
    /// From `from` to `to`, the first of it `late` after the part began (the file does not hold what came
    /// before). `unplaced`: how much after `to` may belong to the part too, its end not being known closer.
    Heard { from: Samples, to: Samples, late: Samples, unplaced: Samples },
    /// Where it began could not be told: nothing of it is placed. It lies after `after`.
    NotKnown { after: Samples },
}

/// One captured event of a pass with parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartEvent {
    pub track: TrackId,
    pub channel: u8,
    pub msg: Msg,
    /// The output frame that was heard (or sounded) when it was played, as its track is placed: what
    /// orders the events of a pass, whose positions may go back at a restart.
    pub instant: i64,
    /// Where it lies; none for one played while the master was stopped, which only a controller is
    /// kept for (the state the next part starts with).
    pub place: Option<Place>,
}

/// The part an event belongs to, and its session position. A position before the part's begin is a
/// pickup, kept before the clip's start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub part: u16,
    pub at: Samples,
}

/// A pass's parts and its MIDI events.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PassParts {
    pub parts: Vec<Part>,
    pub events: Vec<PartEvent>,
    /// The output frame from which captured MIDI may be missing: a part that begins after it is given
    /// no controller state, which could be wrong.
    pub lost_from: Option<u64>,
    /// Of a pass cut off by a crash: where in the take files, in session samples, what is known of the
    /// playback ends. The rest of them is not placed.
    pub rest_from: Option<Samples>,
}

impl PassParts {
    /// The parts something was heard of.
    pub fn heard(&self) -> impl Iterator<Item = &Part> {
        self.parts.iter().filter(|p| !p.is_empty())
    }

    /// More than one: the takes are kept apart, none joins an existing clip.
    pub fn several(&self) -> bool {
        self.heard().nth(1).is_some()
    }

    /// Nothing of the pass's audio can be placed: where its first part began in the file is not known,
    /// or no part's.
    pub fn no_audio(&self) -> bool {
        let unknown = |p: &Part| matches!(p.audio, PartAudio::NotKnown { .. });
        let some = |p: &Part| matches!(p.audio, PartAudio::Heard { from, to, .. } if to > from);
        self.heard().next().is_some_and(unknown) || !self.heard().any(some)
    }
}

/// `n` as a place in a row: 1st, 2nd, 3rd, 4th, 11th, 21st.
pub fn ordinal(n: usize) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

#[cfg(test)]
#[path = "take_parts_tests.rs"]
mod tests;
