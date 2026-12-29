//! A pass recorded while following an external clock, for crash recovery (#940). The master can take
//! the playback away from under it, and what its take files and its journal hold may then run on past the
//! place the recording ended at. So its end is never worked out from how long they are: it is written in
//! the plan, or the pass is kept and not placed.

use super::Recording;
use crate::midi_journal::JournalPass;
use crate::midi_take::RecEvent;
use transit_time::Samples;

/// Why such a pass is kept and not placed when its plan was left without an end.
pub const END_NOT_WRITTEN: &str =
    "it followed an external clock, and transit was interrupted before it saved where the take ends. Its files remain in Audio Files";

/// What a plan says of a pass recorded while following an external clock ([`Recording::followed`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FollowedPass {
    /// Where the pass's MIDI ended, in session samples since the latch as the followed clock counted
    /// them, when it is not where the audio ended ([`Recording::end`]): audio is never stretched, so at
    /// another tempo than the session's the two differ.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_end: Option<Samples>,
}

impl Recording {
    /// The plan as an autosave writes it: one of a followed pass whose end is not known yet is
    /// marked as one that cannot be placed ([`Recording::unplaced`]), which every recovery heeds.
    pub(crate) fn into_written(mut self) -> Recording {
        if self.lacks_its_end() && self.unplaced.is_none() {
            self.unplaced = Some(END_NOT_WRITTEN.to_string());
        }
        self
    }

    /// The plan of a followed pass without its end.
    pub(crate) fn lacks_its_end(&self) -> bool {
        self.followed.is_some() && self.end.is_none()
    }
}

impl JournalPass {
    /// The pass read back, ended where `plan` says a followed pass ended: as Stop ended it.
    pub(crate) fn ended_by(mut self, plan: Option<&Recording>) -> JournalPass {
        if let Some((followed, end)) = plan.and_then(|p| p.followed.zip(p.end)) {
            if let Some(midi) = followed.midi_end {
                hold_before(&mut self.events, midi);
            }
            self.stop = followed.midi_end.unwrap_or(end);
            self.plan.end = Some(self.stop);
        }
        self
    }
}

/// Every event of a pass that stopped capturing at `end` was played before it: one stamped at or past
/// it is held at the pass's last sample.
pub fn hold_before(events: &mut [RecEvent], end: Samples) {
    let last = end.saturating_sub(1).max(0);
    for e in events {
        e.offset = e.offset.min(last);
    }
}
