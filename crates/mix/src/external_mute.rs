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

/// The first sample after `at` where a step lane can change: the next point's, or the one after `at`
/// where several points share `at` (a group gives its first value there and its last from the next
/// sample on).
fn next_step(points: &[AutomationPoint], at: Samples) -> Option<Samples> {
    let mut rest = points.get(points.partition_point(|p| p.at < at)..).unwrap_or_default().iter().map(|p| p.at);
    match rest.next()? {
        first if first > at => Some(first),
        _ => rest.next().map(|next| next.max(at.saturating_add(1))),
    }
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
        let mut found = Self::own(t);
        s.mute_controllers(t, |c| found.add(c));
        found
    }

    /// `t`'s own ruling Mute lane alone, without those that reach `t` from elsewhere.
    #[must_use]
    pub(crate) fn own(t: &'s Track) -> Self {
        let mut found = MuteLanesOf { lanes: [&[]; MOST], len: 0 };
        found.add(t);
        found
    }

    fn add(&mut self, t: &'s Track) {
        let points = crate::compile::ruling_mute_lane(t);
        if !points.is_empty()
            && let Some(slot) = self.lanes.get_mut(self.len)
        {
            *slot = points;
            self.len += 1;
        }
    }

    /// Whether any of the lanes is muted at the session position `at`.
    #[must_use]
    pub fn silent(&self, at: Samples) -> bool {
        self.lanes.iter().take(self.len).any(|points| muted_at(points, at))
    }

    /// How far after `from`, within `len` samples, [`Self::silent`] first answers otherwise than at
    /// `from`; `None`: nowhere. A point the lanes cross without a change, and one lane that opens while
    /// another is muted, are no change. Asks once for each time a lane has points at in the span, twice
    /// where several share it.
    #[must_use]
    pub fn next_change(&self, from: Samples, len: usize) -> Option<usize> {
        let end = from.saturating_add(Samples::try_from(len).unwrap_or(Samples::MAX));
        let now = self.silent(from);
        let mut at = from;
        loop {
            at = self.lanes.iter().take(self.len).filter_map(|points| next_step(points, at)).min().filter(|&n| n < end)?;
            if self.silent(at) != now {
                return usize::try_from(at.saturating_sub(from)).ok();
            }
        }
    }
}

/// [`crate::external_silent`] at the session position `at`, the Mute lanes included.
#[must_use]
pub fn external_silent_at(s: &Session, t: &Track, any_solo: bool, at: Samples) -> bool {
    crate::external_silent(s, t, any_solo) || MuteLanesOf::new(s, t).silent(at)
}

#[cfg(test)]
#[path = "external_mute_tests.rs"]
mod tests;
