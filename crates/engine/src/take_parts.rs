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
use crate::press_lead::Piece;
use serde::{Deserialize, Serialize};
use std::path::Path;
use transit_model::TrackId;
use transit_time::{Range, Samples};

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
    /// Why the file that says where the pass's audio lies could not be read: none of it can be placed.
    pub unread: Option<String>,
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

/// The clips a take of `frames` samples becomes, one per part it holds something of, and what of it is
/// not placed. `lead`: the take's origin after its first sample.
///
/// A part the file ends before is said too, except of a pass cut off: there it is in the rest.
pub(crate) fn pieces(parts: &PassParts, lead: Samples, frames: Samples, punch: Option<Range>) -> (Vec<Piece>, Vec<Loss>) {
    let (mut out, mut losses) = (Vec::new(), Vec::new());
    // What a crash left unaccounted for is not placed either.
    let placed = parts.rest_from.map_or(frames, |from| frames.min(from));
    let last = parts.heard().count();
    for (k, p) in parts.heard().enumerate() {
        match p.audio {
            PartAudio::Heard { from, to, late, unplaced } => {
                let at = p.begin.position.saturating_add(late);
                let whole = Range::new(at, at.saturating_add(to.saturating_sub(from)));
                let kept = punch.map_or(Some(whole), |q| whole.intersect(&q));
                let Some(kept) = kept.filter(|r| !r.is_empty()) else { continue };
                let offset = lead.saturating_add(from).saturating_add(kept.start - whole.start);
                let len = kept.len().min(placed.saturating_sub(offset));
                if len > 0 {
                    out.push(Piece { offset, at: kept.start, len, lap: i64::from(p.number) });
                } else if parts.rest_from.is_none() {
                    losses.push(Loss::NotHeld { restart: k });
                }
                if unplaced > 0 {
                    losses.push(Loss::End { samples: unplaced, restart: (k + 1 < last).then_some(k + 1) });
                }
            }
            PartAudio::NotKnown { after } => losses.push(Loss::Whole { restart: k, at: lead.saturating_add(after) }),
        }
    }
    if let Some(rest) = Some(frames - placed).filter(|rest| *rest > 0) {
        losses.push(Loss::Rest { samples: rest });
    }
    (out, losses)
}

/// What of a take is in its file and not on the timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Loss {
    /// The part after the `restart`th restart, from `at` samples into the file.
    Whole { restart: usize, at: Samples },
    /// The last `samples` before the `restart`th restart; none: before the recording's end.
    End { samples: Samples, restart: Option<usize> },
    /// The part after the `restart`th restart: the file ends before it.
    NotHeld { restart: usize },
    /// The last `samples` of a take recovered after a crash.
    Rest { samples: Samples },
}

impl Loss {
    /// The same of a pass a musician ended: nothing was recovered, and its rest is its last part's.
    pub(crate) fn at_stop(self) -> Loss {
        match self {
            Loss::Rest { samples } => Loss::End { samples, restart: None },
            loss => loss,
        }
    }

    /// What the musician reads of the take on `track`.
    pub(crate) fn text(self, track: &str, file: &Path, rate: u32) -> String {
        let file = file.file_name().map_or_else(|| file.display().to_string(), |n| n.to_string_lossy().into_owned());
        let rate = i64::from(rate.max(1));
        match self {
            Loss::Whole { restart, at } => {
                let seconds = at / rate;
                let which = which_take(restart);
                format!("The {which} could not be placed. It is in {file} from {}:{:02}.", seconds / 60, seconds % 60)
            }
            Loss::End { samples, restart } => {
                let ms = (samples.saturating_mul(1_000) + rate - 1) / rate;
                let of = restart.map_or_else(|| "of the recording".to_string(), |n| format!("before the {} restart", ordinal(n)));
                format!("The last {ms} ms {of} could not be placed. They are in {file}.")
            }
            Loss::NotHeld { restart } => format!("The {} is not in {file}: the recording of the audio ended before it.", which_take(restart)),
            Loss::Rest { samples } => {
                let tenths = (samples.saturating_mul(10) + rate - 1) / rate;
                format!("Recovered {track}. Its last {}.{} s are in {file}, not on the timeline.", tenths / 10, tenths % 10)
            }
        }
    }
}

/// The part after the `restart`th restart, as the musician knows it.
fn which_take(restart: usize) -> String {
    if restart == 0 { "first take".to_string() } else { format!("take after the {} restart", ordinal(restart)) }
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

#[path = "take_parts_read.rs"]
pub mod read;

#[cfg(test)]
#[path = "take_parts_recovery_tests.rs"]
mod recovery_tests;
#[cfg(test)]
#[path = "take_parts_tests.rs"]
mod tests;
