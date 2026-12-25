//! The Mute lanes that reach each track (ADR 0058 decision 6, #818; the maintainer's ruling of
//! 2026-12-22: "Mute automation and manual Mute must produce the same effective state"). A Mute reaches
//! a track from its own button, its active VCA's, that of every active routing folder around it and
//! that of such a folder's active VCA (`Session::mute_controllers`), and so do their Mute lanes: a
//! track is silent at a sample when any of them is muted there.
//!
//! For each track a lane beyond its own reaches, the plan compiler merges the lanes that rule into one
//! step lane, muted wherever any of them is, on the control thread. The strip's gate then reads that
//! lane exactly as it reads a track's own: per sample, at the position the audio reaching the fader came
//! from, with the 5 ms ramp anchored at the breakpoint, whatever the block size, allocating nothing.
//! Tracks with the same lanes above them share one merged lane. A track only its own lane reaches has
//! none here and reads its own.
//!
//! Whether a lane rules (its track reads automation, it has points, its control is not held in Touch) is
//! session data, so it is decided here once per plan: every published snapshot compiles into its own.

use super::*;
use crate::gate::StepLane;
use transit_model::AutomationPoint;
use transit_model::gain_lane::{fill_group_index, group_index_bytes};

/// A merged lane's place in [`MuteLanes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MergedMute {
    start: usize,
    len: usize,
}

/// A plan's merged Mute lanes: their points and, position for position, their group indexes.
#[derive(Debug, Default)]
pub(crate) struct MuteLanes {
    points: Box<[AutomationPoint]>,
    index: Box<[u32]>,
}

impl MuteLanes {
    pub(crate) fn get(&self, at: MergedMute) -> StepLane<'_> {
        let range = at.start..at.start.saturating_add(at.len);
        StepLane { points: self.points.get(range.clone()).unwrap_or_default(), index: self.index.get(range) }
    }
}

/// `t`'s Mute lane while it rules (`gate::step_lane`); empty when it does not.
pub(crate) fn ruling(t: &Track) -> &[AutomationPoint] {
    let lane = t.lane(&AutoParam::Mute).map(|l| (l, None));
    crate::gate::step_lane(t, lane, &AutoParam::Mute).points
}

/// The points of the ruling lanes that reach `t` from above it, counted once per controller.
fn points_above(s: &Session, t: &Track) -> usize {
    let mut points = 0usize;
    s.mute_controllers(t, |c| points = points.saturating_add(ruling(c).len()));
    points
}

/// Whether any track passes a ruling Mute lane on: without one there is nothing to merge.
fn any(s: &Session) -> bool {
    s.tracks.iter().any(|t| (t.is_folder() || t.kind == TrackKind::Vca) && !ruling(t).is_empty())
}

/// At most the bytes `s`'s merged lanes take, with checked arithmetic. Allocates nothing: each track is
/// counted with a lane of its own (tracks that share one are counted each), of at most two points per
/// point of the lanes merged. A lane with more points than a `u32` can index refuses the plan.
pub(super) fn bytes(s: &Session) -> Result<usize, CompileError> {
    let overflow = || CompileError::ResourceLimit { what: "prepared_bytes", need: usize::MAX, limit: usize::MAX };
    let mut total = 0usize;
    if !any(s) {
        return Ok(0);
    }
    for t in s.tracks.iter().filter(|t| t.kind != TrackKind::Vca) {
        let above = points_above(s, t);
        if above == 0 {
            continue;
        }
        let n = above.checked_add(ruling(t).len()).and_then(|n| n.checked_mul(2)).ok_or_else(overflow)?;
        let index = group_index_bytes(n).ok_or(CompileError::ResourceLimit { what: "gain_index_points", need: n, limit: u32::MAX as usize })?;
        total =
            n.checked_mul(size_of::<AutomationPoint>()).and_then(|b| b.checked_add(index)).and_then(|b| b.checked_add(total)).ok_or_else(overflow)?;
    }
    Ok(total)
}

/// Builds `s`'s merged lanes and, per track of `s`, which one it reads. Call only after [`bytes`]
/// (through `measure`) admitted them.
pub(super) fn build(s: &Session) -> (MuteLanes, Vec<Option<MergedMute>>) {
    let mut of = vec![None; s.tracks.len()];
    if !any(s) {
        return (MuteLanes::default(), of);
    }
    // The lanes that reach each track, by the tracks that hold them, ascending: tracks with the same
    // set share one merged lane.
    let mut sets: BTreeMap<Vec<TrackId>, Vec<usize>> = BTreeMap::new();
    for (i, t) in s.tracks.iter().enumerate().filter(|(_, t)| t.kind != TrackKind::Vca) {
        let mut set = Vec::new();
        s.mute_controllers(t, |c| {
            if !ruling(c).is_empty() {
                set.push(c.id);
            }
        });
        if set.is_empty() {
            continue;
        }
        if !ruling(t).is_empty() {
            set.push(t.id);
        }
        set.sort_unstable();
        set.dedup();
        sets.entry(set).or_default().push(i);
    }
    let mut points = Vec::new();
    for (set, readers) in &sets {
        let lanes: Vec<&[AutomationPoint]> = set.iter().filter_map(|id| s.track(*id)).map(ruling).collect();
        let start = points.len();
        merge(&lanes, &mut points);
        let place = MergedMute { start, len: points.len() - start };
        for &i in readers {
            if let Some(slot) = of.get_mut(i) {
                *slot = Some(place);
            }
        }
    }
    let mut index = vec![0u32; points.len()];
    for place in of.iter().flatten() {
        let range = place.start..place.start + place.len;
        if let (Some(p), Some(out)) = (points.get(range.clone()), index.get_mut(range)) {
            // Lanes are sorted (`Session::sanitize`), so merged ones are; an index left at 0 points
            // backward, which its reader ignores for a search (`GainCursor::advance`).
            fill_group_index(p, out);
        }
    }
    (MuteLanes { points: points.into_boxed_slice(), index: index.into_boxed_slice() }, of)
}

/// A step lane's point as the gate reads it: muted from 0.5 up.
fn muted(p: &AutomationPoint) -> bool {
    // As the gate's reader has it: only a value below 0.5 is audible.
    !matches!(p.value.partial_cmp(&0.5), Some(std::cmp::Ordering::Less))
}

/// Appends to `out` the step lane that is muted at every sample where any of `lanes` is. A group of
/// points at one time gives its first value at that sample and its last value after it, and a lane is
/// its first value before its first point, so at each time some lane has a point the merged lane needs
/// the state there and the state just after: at most two points, none where nothing changes.
fn merge(lanes: &[&[AutomationPoint]], out: &mut Vec<AutomationPoint>) {
    let mut next = vec![0usize; lanes.len()];
    let mut last: Option<bool> = None;
    while let Some(at) = lanes.iter().zip(&next).filter_map(|(l, &i)| l.get(i)).map(|p| p.at).min() {
        let (mut here, mut after) = (false, false);
        for (lane, i) in lanes.iter().zip(next.iter_mut()) {
            let first = *i;
            while lane.get(*i).is_some_and(|p| p.at == at) {
                *i += 1;
            }
            // With no point here the lane holds what came before (its first value before its first).
            let held = lane.get(i.saturating_sub(1)).is_some_and(muted);
            here |= if *i > first { lane.get(first).is_some_and(muted) } else { held };
            after |= held;
        }
        let point = |on: bool| AutomationPoint { at, value: f32::from(u8::from(on)) };
        if last != Some(here) || after != here {
            out.push(point(here));
            if after != here {
                out.push(point(after));
            }
        }
        last = Some(after);
    }
}

#[cfg(test)]
#[path = "mute_lanes_tests.rs"]
mod tests;
