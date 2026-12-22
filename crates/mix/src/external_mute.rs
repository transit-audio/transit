//! What silences a track's external MIDI output at a position: the buttons and the solo rule
//! ([`crate::external_silent`]), and the Mute lanes that reach the track (the maintainer's ruling of
//! 2026-12-22, #818: "Mute automation and manual Mute must produce the same effective state across mix
//! and hardware paths"; ADR 0058 decision 6). The mix reads the same lanes, merged per plan
//! (`compile::mute_lanes`); here an event has one position, so each lane is looked up there. A lane has
//! no ramp on this path: a note either starts or does not. Allocation-free and lock-free: the output
//! path asks it on the audio thread, the live echo and the chase where they run.

use super::*;
use transit_model::AutomationPoint;
use transit_model::gain_lane::GainCursor;

/// Whether a Mute lane is muted at `at` (at or above 0.5, as the gate reads it).
fn muted_at(points: &[AutomationPoint], at: Samples) -> bool {
    GainCursor::seek(points, at).value(points, at, true).is_some_and(|v| v >= 0.5)
}

/// The most lanes that can reach a track: its own and one of each track whose Mute does.
const MOST: usize = Session::MOST_MUTE_CONTROLLERS + 1;

/// The ruling Mute lanes that reach a track (its own, its active VCA's, that of an active group around
/// it and that of such a group's active VCA), collected once for a block, so the folders are walked once
/// and each event only reads the lanes. Fixed storage.
pub struct MuteLanesOf<'s> {
    lanes: [&'s [AutomationPoint]; MOST],
    len: usize,
}

impl<'s> MuteLanesOf<'s> {
    #[must_use]
    pub fn new(s: &'s Session, t: &'s Track) -> Self {
        let mut found = MuteLanesOf { lanes: [&[]; MOST], len: 0 };
        let mut add = |t: &'s Track| {
            let points = crate::compile::ruling_mute_lane(t);
            if !points.is_empty()
                && let Some(slot) = found.lanes.get_mut(found.len)
            {
                *slot = points;
                found.len += 1;
            }
        };
        add(t);
        s.mute_controllers(t, add);
        found
    }

    /// Whether any of the lanes is muted at the session position `at`.
    #[must_use]
    pub fn silent(&self, at: Samples) -> bool {
        self.lanes.iter().take(self.len).any(|points| muted_at(points, at))
    }
}

/// [`crate::external_silent`] at the session position `at`, the Mute lanes included.
#[must_use]
pub fn external_silent_at(s: &Session, t: &Track, any_solo: bool, at: Samples) -> bool {
    crate::external_silent(s, t, any_solo) || MuteLanesOf::new(s, t).silent(at)
}
