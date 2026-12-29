//! A pass recorded while following an external clock, for crash recovery (#940). The master can take
//! the playback away from under it, and what its take files and its journal hold may then run on past the
//! place the recording ended at. So its end is never worked out from how long they are: it is written in
//! the plan; or it is as far as the pass was seen to go on, which the host saves while it records
//! ([`Reached`]); or the pass is kept and not placed.

use super::Recording;
use crate::midi_journal::JournalPass;
use crate::midi_take::RecEvent;
use std::io::Write;
use std::path::{Path, PathBuf};
use transit_model::PassId;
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
    /// The ends are only how far the pass was seen to go on before transit was interrupted, not where it
    /// ended. Never written: recovery works it out.
    #[serde(skip)]
    pub interrupted: bool,
}

/// Said of a pass recovery placed up to where it was last seen to go on.
pub const PLACED_AS_FAR_AS_SEEN: &str = "The recording followed an external clock and was interrupted: it was placed up to where transit last saw it \
     recording. What its files hold after that remains in Audio Files, not placed.";

/// Why a journal is kept beside the clips recovery made from it.
const NOTES_NOT_PLACED: &str = "it holds MIDI from after the point its interrupted recording was placed up to";
/// The end of such a journal's name.
const REST: &str = "_not-placed";

/// A pass over a followed clock had not ended before these, in session samples since its latch: its audio
/// and its MIDI, as [`Recording::end`] and [`FollowedPass::midi_end`] count them. The audio thread told
/// both, so a restart of the master, seen by the host or not, lies at or past them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Reached {
    pub pass: PassId,
    pub audio: Samples,
    pub midi: Samples,
}

/// The file beside the plan that has the [`Reached`] of its pass, a line each, the newest last.
pub(crate) const REACHED: &str = "recording-reached.jsonl";

impl Reached {
    /// Add it to `dir`'s file. Not synced, as the MIDI journal's lines are not: what a power cut takes
    /// leaves an older line to go by.
    pub(crate) fn append_to(&self, dir: &Path) {
        let written = serde_json::to_string(self).map_err(std::io::Error::other).and_then(|line| {
            let mut file = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(REACHED))?;
            file.write_all(format!("{line}\n").as_bytes())
        });
        if let Err(e) = written {
            log::warn!("autosave: how far the recording has come was not saved: {e}");
        }
    }

    /// The newest of `pass` in `dir`'s file. A line a crash cut off, or a power cut left damaged, is not one.
    fn last_in(dir: &Path, pass: PassId) -> Option<Reached> {
        let text = std::fs::read(dir.join(REACHED)).ok()?;
        text.split(|b| *b == b'\n').rev().filter_map(|line| serde_json::from_slice::<Reached>(line).ok()).find(|r| r.pass == pass && r.audio > 0)
    }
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

    /// The plan as read back from `dir`: a followed pass whose end was never written ends as far as it was
    /// seen to go on, if that was saved.
    pub(crate) fn ended_where_seen(mut self, dir: &Path) -> Recording {
        if self.lacks_its_end()
            && self.unplaced.as_deref() == Some(END_NOT_WRITTEN)
            && let Some(reached) = self.pass_id.and_then(|pass| Reached::last_in(dir, pass))
        {
            self.end = Some(reached.audio);
            self.followed = Some(FollowedPass { midi_end: Some(reached.midi), interrupted: true });
            self.unplaced = None;
        }
        self
    }

    /// The plan of a followed pass without its end.
    pub(crate) fn lacks_its_end(&self) -> bool {
        self.followed.is_some() && self.end.is_none()
    }
}

impl JournalPass {
    /// The pass read back, ended where `plan` says a followed pass ended: as Stop ended it. Where it was
    /// interrupted instead, an event from there on is left out, and a copy of the journal is kept for it
    /// ([`JournalPass::left_out`]) before anything is placed; an error when it cannot be.
    pub(crate) fn ended_by(mut self, plan: Option<&Recording>) -> crate::Result<JournalPass> {
        let Some((followed, end)) = plan.and_then(|p| p.followed.zip(p.end)) else { return Ok(self) };
        self.stop = followed.midi_end.unwrap_or(end);
        self.plan.end = Some(self.stop);
        if followed.interrupted {
            let read = self.events.len();
            self.events.retain(|e| e.offset < self.stop);
            if self.events.len() < read {
                self.left_out = self.plan.midi_journal.as_deref().map(copy_left_out).transpose()?;
            }
        } else if let Some(midi) = followed.midi_end {
            hold_before(&mut self.events, midi);
        }
        Ok(self)
    }
}

/// Copy `journal` beside itself, for what recovery does not place of it. Returns the copy.
fn copy_left_out(journal: &Path) -> crate::Result<PathBuf> {
    let dir = journal.parent().unwrap_or(Path::new("."));
    let stem = journal.file_stem().unwrap_or_default().to_string_lossy();
    let name = format!("{stem}{REST}.{}", crate::midi_journal::EXTENSION);
    crate::autosave::copy_bytes(journal, dir, &name)?;
    Ok(dir.join(name))
}

/// `path` is a copy [`JournalPass::ended_by`] kept, not the journal of a pass to place.
pub(crate) fn is_left_out_copy(path: &Path) -> bool {
    path.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.ends_with(REST))
}

/// Recovery placed a pass up to where it was last seen to go on: said, and the journal copy `rest` listed.
pub(crate) fn say_placed_as_far_as_seen(e: &mut crate::Engine, rest: Option<PathBuf>) {
    e.warn(PLACED_AS_FAR_AS_SEEN.to_string());
    if let Some(rest) = rest {
        super::list_kept(e, &[rest], NOTES_NOT_PLACED);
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
