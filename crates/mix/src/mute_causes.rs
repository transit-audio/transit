//! Which groups and VCAs keep a track silent over a whole range: the cause, for whoever has to name it.
//! The rule is the mix's own (ADR 0058 decision 6): a Mute reaches a track from its active VCA, from every
//! active group around it and from such a group's active VCA (`Session::mute_controllers`), by the button
//! or by a Mute lane that rules. For the control thread: it allocates.

use super::*;

/// A group or a VCA whose Mute silences a track, and how.
#[derive(Debug, Clone, Copy)]
pub struct MutedBy<'s> {
    /// The group, rack or VCA Master.
    pub controller: &'s Track,
    /// Its Mute lane does it and its button is off.
    pub automation: bool,
}

/// The groups and VCAs that each silence `t` at every sample of `range`, `t`'s own VCA first and then the
/// groups from the innermost out, each with its VCA after it. One whose Mute lane is open anywhere in the
/// range is not among them. Empty: no group and no VCA silences `t` throughout. `t`'s own Mute, its lane
/// and any Solo are not looked at.
#[must_use]
pub fn muted_throughout_by<'s>(s: &'s Session, t: &'s Track, range: Range) -> Vec<MutedBy<'s>> {
    let len = usize::try_from(range.len()).unwrap_or(usize::MAX);
    let mut found: Vec<MutedBy<'s>> = Vec::new();
    s.mute_controllers(t, |controller| {
        if found.iter().any(|f| f.controller.id == controller.id) {
            return;
        }
        let lane = MuteLanesOf::own(controller);
        if controller.mixer.mute {
            found.push(MutedBy { controller, automation: false });
        } else if lane.silent(range.start) && lane.next_change(range.start, len).is_none() {
            found.push(MutedBy { controller, automation: true });
        }
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A track in a group whose Mute lane is muted over [100, 200) only: named for a range inside those
    /// samples, not for one that begins a sample before them or ends a sample after.
    #[test]
    fn a_lane_counts_only_when_it_is_muted_at_every_sample_of_the_range() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("A"));
        let g = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("G"));
        s.track_mut(t).unwrap().folder = Some(g);
        let mut lane = transit_model::AutomationLane::new(AutoParam::Mute);
        for (at, value) in [(0, 0.0), (100, 1.0), (200, 0.0)] {
            lane.set_point(at, value);
        }
        s.track_mut(g).unwrap().automation.push(lane);
        let named = |from: Samples, to: Samples| {
            let t = s.track(t).unwrap();
            muted_throughout_by(&s, t, Range::new(from, to)).iter().map(|m| (m.controller.id, m.automation)).collect::<Vec<_>>()
        };
        assert_eq!(named(100, 200), [(g, true)]);
        assert_eq!(named(150, 160), [(g, true)]);
        assert_eq!(named(99, 200), []);
        assert_eq!(named(100, 201), []);
        assert_eq!(named(0, 300), []);
    }
}
