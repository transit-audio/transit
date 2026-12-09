//! A group's record-arm and input-monitor buttons (#779), in the arrangement's group header and
//! on the group's mixer strip.
//!
//! They are a shortcut for pressing each member's own R or I: the press runs `mix.record_arm` or
//! `mix.input_monitor` on the group, and the engine sets the members whose own button works (a
//! nested group's members too; a rack inside is one member, whose I is its own monitor). The group
//! records nothing and keeps no state of its own: what the button shows is read from the members
//! every frame. None on is off, all on is on, some on is partial ([`Lit::Partial`], the toggle's
//! bar); a press turns all on unless all are on. With no member whose button works, the button
//! is unavailable, as a track's R is on a track that cannot record. A rack's header is not a
//! group header here: its I is the rack's own monitor (ADR 0034).
//!
//! Arm changes are accepted during recording and count-in. They update session flags and live-input behavior, but the prepared pass keeps its original capture targets; newly armed tracks are recorded only when a subsequent pass is prepared.

use crate::widgets::toggle::Lit;
use transit_model::{Session, Track};

/// What a group's two buttons show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupButtons {
    pub arm: Lit,
    pub monitor: Lit,
    /// A member can record (the R button is available).
    pub can_arm: bool,
    /// A member has an input monitor (the I button is available).
    pub can_monitor: bool,
}

impl GroupButtons {
    /// The hover text of R (`arm`) or I.
    #[must_use]
    pub fn tip(&self, arm: bool) -> &'static str {
        match (arm, if arm { self.can_arm } else { self.can_monitor }, if arm { self.arm } else { self.monitor }) {
            (true, false, _) => "No track in this group can record",
            (true, true, Lit::Off) => "Arm every eligible member of this group",
            (true, true, Lit::Partial) => "Some tracks in this group are armed: click to arm the rest",
            (true, true, Lit::On) => "Disarm every eligible member of this group",
            (false, false, _) => "No track in this group has input monitoring",
            (false, true, Lit::Off) => "Monitor the input of every eligible member of this group",
            (false, true, Lit::Partial) => "Some tracks in this group are monitored: click to monitor the rest",
            (false, true, Lit::On) => "Stop monitoring every eligible member of this group",
        }
    }
}

/// The hover text of a frozen track's own R (#25), else `None`: a frozen track cannot be armed,
/// and one armed before its freeze records nothing until it is unfrozen (Record refuses it).
#[must_use]
pub fn frozen_arm_tip(t: &Track) -> Option<&'static str> {
    match (t.freeze.is_some() && t.can_record_arm(), t.mixer.record_arm) {
        (false, _) => None,
        (true, false) => Some("Frozen: unfreeze this track to arm it for recording"),
        (true, true) => Some("Frozen: this track cannot record until it is unfrozen. Click to disarm"),
    }
}

/// The buttons of `g` when it is a plain group (a routing folder that is not a rack), else `None`.
#[must_use]
pub fn of(s: &Session, g: &Track) -> Option<GroupButtons> {
    if !g.is_folder() || g.is_rack() {
        return None;
    }
    let members: Vec<&Track> = s.group_members_deep(g.id).into_iter().filter_map(|t| s.track(t)).collect();
    let count = |can: fn(&Track) -> bool, on: fn(&Track) -> bool| {
        let able = members.iter().filter(|t| can(t));
        (able.clone().filter(|t| on(t)).count(), able.count())
    };
    // A frozen member that is off cannot be armed (#25): it does not count toward the state.
    let (armed, armable) = count(Track::arm_changeable, |t| t.mixer.record_arm);
    let (monitored, monitorable) = count(Track::can_input_monitor, |t| t.mixer.input_monitor);
    Some(GroupButtons { arm: Lit::of(armed, armable), monitor: Lit::of(monitored, monitorable), can_arm: armable > 0, can_monitor: monitorable > 0 })
}

#[cfg(test)]
#[path = "group_arm_tests.rs"]
mod tests;
