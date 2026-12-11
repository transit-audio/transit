//! Instrument outputs feeding tracks (ADR 0068): an aux track takes one extra output of a hosted
//! instrument ([`Track::audio_from`]) instead of a bus. This module holds the session field, which
//! tracks can be a source or a receiver (decision 1.4), the effective input (decision 1.7), a
//! route's state as a loaded session or a restored snapshot holds it (decision 3), the refusal
//! wordings of decisions 1.6, 1.7 and 5, and the load repairs and notes of decisions 1.3 and 3.
//!
//! **The invariant (decision 1.3):** while a track's `audio_from` is set, its `mixer.input` is
//! [`Route::None`]. Every command that sets the field clears the bus in the same step, every command
//! that gives the track a bus or hardware input clears the field, and a loaded file that has both
//! keeps the field and loads the bus as `None` ([`repair_on_load`]). So every reader of
//! `mixer.input` alone already gets the right answer for a receiving track (no bus), and only the
//! queries that must see the output edge read the field, through [`Session::effective_input`].
//!
//! A route is **connected** when it is not parked, its receiver is an aux track, its source is
//! another track that can be a source (decision 1.4), and the source's instrument slot holds the
//! plug-in the route names. A connected route is an edge of the route graph
//! ([`crate::EdgeKind::InstrumentOutput`]). Whether the plug-in declares the output is known only
//! to its live instance: the mix gives an output it does not declare no buffer, so the receiving
//! track plays silence, as a disconnected one does.

use crate::{Session, TrackId};

/// The instance a route takes its output from (decision 1.5). In M1 to M5 only the instrument slot;
/// from M6 an insert, by its saved key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceSlot {
    /// The track's instrument slot: the track and this name identify the instance.
    #[default]
    Instrument,
}

impl SourceSlot {
    /// The name the commands and their replies use (decision 1.6).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            SourceSlot::Instrument => "instrument",
        }
    }
}

/// One output of a plug-in, as a route stores it (decision 1.5): its bus or element index (output 2
/// and up; output 1 is the main bus and is never taken), the CLAP port's stable id when the format
/// has one, and its declared name and width.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub struct OutputKey {
    /// The output's index among the plug-in's declared output buses, the main one included (the
    /// main is index 0, so a takeable output has index 1 or more; shown to a person as index + 1).
    pub index: u32,
    /// The CLAP port's stable `id`, resolved first when present (decision 1.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
    /// The declared name, for display and for the reasons a disconnected track gives.
    #[serde(default)]
    pub name: String,
    /// The declared width when the route was made: a receiving track made from the output takes it.
    #[serde(default)]
    pub channels: u16,
}

impl OutputKey {
    /// Whether `self` and `other` name one output: by the CLAP id when both have one, else by index.
    #[must_use]
    pub fn same_output(&self, other: &OutputKey) -> bool {
        match (self.id, other.id) {
            (Some(a), Some(b)) => a == b,
            _ => self.index == other.index,
        }
    }

    /// The number a person sees for the output: the format's order counted from 1, so the main bus
    /// is output 1 and the first extra output is output 2.
    #[must_use]
    pub fn number(&self) -> u32 {
        self.index.saturating_add(1)
    }
}

/// Where a receiving track takes its audio from (decision 1.5).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub struct AudioFrom {
    /// The source track. A file without it names track 0, the disconnected sentinel (see
    /// [`AudioFrom::source`]).
    #[serde(default)]
    pub track: TrackId,
    /// The source instance on that track.
    #[serde(default)]
    pub slot: SourceSlot,
    /// The slot's plug-in identity as the slot stores it ([`crate::Insert::plugin`]): only to see that
    /// the instance in the slot was replaced by a different plug-in (decision 3).
    #[serde(default)]
    pub plugin: String,
    /// The output taken.
    #[serde(default)]
    pub output: OutputKey,
    /// A parked route (decisions 1.5 and 3a): never resolved, feeds nothing, activates nothing.
    #[serde(default, skip_serializing_if = "is_false")]
    pub parked: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(value: &bool) -> bool {
    !*value
}

impl AudioFrom {
    /// The source track, `None` for track 0: a route stored without its source names no track, even
    /// in a hand-edited file that holds a track with id 0. Every reading of a route's source goes
    /// through here.
    #[must_use]
    pub fn source(&self) -> Option<TrackId> {
        (self.track.0 != 0).then_some(self.track)
    }

    /// Whether this route takes `output` of `source`'s slot `slot` (parked or not).
    #[must_use]
    pub fn names(&self, source: TrackId, slot: SourceSlot, output: &OutputKey) -> bool {
        self.source() == Some(source) && self.slot == slot && self.output.same_output(output)
    }
}

impl Session {
    /// Whether any track has the field (the `plugin_outputs` need, decision 1.5).
    #[must_use]
    pub fn has_audio_routes(&self) -> bool {
        self.tracks.iter().any(|t| t.audio_from.is_some())
    }
}

#[cfg(test)]
#[path = "audio_from_tests.rs"]
mod tests;
