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

/// Whether the ruling Mute lane of `t` itself is muted at `at` (at or above 0.5, as the gate reads it).
fn muted_at(t: &Track, at: Samples) -> bool {
    let points: &[AutomationPoint] = crate::compile::ruling_mute_lane(t);
    GainCursor::seek(points, at).value(points, at, true).is_some_and(|v| v >= 0.5)
}

/// Whether any ruling Mute lane reaches `t`: when none does, [`lane_silent`] is false at every
/// position and need not be asked per event.
#[must_use]
pub fn mute_lane_reaches(s: &Session, t: &Track) -> bool {
    let mut found = !crate::compile::ruling_mute_lane(t).is_empty();
    s.mute_controllers(t, |c| found |= !crate::compile::ruling_mute_lane(c).is_empty());
    found
}

/// Whether a Mute lane that reaches `t` is muted at the session position `at`: its own, its active
/// VCA's, that of an active group around it or that of such a group's active VCA.
#[must_use]
pub fn lane_silent(s: &Session, t: &Track, at: Samples) -> bool {
    let mut silent = muted_at(t, at);
    s.mute_controllers(t, |c| silent = silent || muted_at(c, at));
    silent
}

/// [`crate::external_silent`] at the session position `at`, the Mute lanes included.
#[must_use]
pub fn external_silent_at(s: &Session, t: &Track, any_solo: bool, at: Samples) -> bool {
    crate::external_silent(s, t, any_solo) || lane_silent(s, t, at)
}
