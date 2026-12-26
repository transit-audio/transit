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
/// range is not among them, nor is one whose lane closes so late that the gate is still closing at the first
/// sample: the track fades out into the range then. Empty: no group and no VCA silences `t` throughout. `t`'s own Mute, its lane
/// and any Solo are not looked at.
#[must_use]
pub fn muted_throughout_by<'s>(s: &'s Session, t: &'s Track, range: Range) -> Vec<MutedBy<'s>> {
    // The gate at a sample counts the audible samples of the window that ends there, so it is shut from the
    // range's first sample on when its lane is muted from the first sample of that sample's window.
    let window = Samples::from(switch_samples(s.sample_rate.hz()));
    let from = range.start.saturating_sub(window - 1);
    let len = usize::try_from(range.end.saturating_sub(from)).unwrap_or(0);
    let mut found: Vec<MutedBy<'s>> = Vec::new();
    s.mute_controllers(t, |controller| {
        if found.iter().any(|f| f.controller.id == controller.id) {
            return;
        }
        let lane = MuteLanesOf::own(controller);
        if controller.mixer.mute {
            found.push(MutedBy { controller, automation: false });
        } else if lane.silent(from) && lane.next_change(from, len).is_none() {
            found.push(MutedBy { controller, automation: true });
        }
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A track in a group whose Mute lane is muted over [1000, 2000) only: named for a range whose first
    /// sample the gate has shut by (its 5 ms, the sample the lane closes at being the first of them) and that
    /// ends inside those samples; not for one that begins a sample earlier or ends a sample later.
    #[test]
    fn a_lane_counts_only_when_its_gate_is_shut_at_every_sample_of_the_range() {
        for (rate, shut) in [(48_000, 1239), (96_000, 1479)] {
            let mut s = Session { sample_rate: transit_time::SampleRate::new(rate).unwrap(), ..Session::default() };
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("A"));
            let g = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("G"));
            s.track_mut(t).unwrap().folder = Some(g);
            let mut lane = transit_model::AutomationLane::new(AutoParam::Mute);
            for (at, value) in [(0, 0.0), (1000, 1.0), (2000, 0.0)] {
                lane.set_point(at, value);
            }
            s.track_mut(g).unwrap().automation.push(lane);
            let named = |from: Samples, to: Samples| {
                let t = s.track(t).unwrap();
                muted_throughout_by(&s, t, Range::new(from, to)).iter().map(|m| (m.controller.id, m.automation)).collect::<Vec<_>>()
            };
            assert_eq!(named(shut, 2000), [(g, true)], "{rate}");
            assert_eq!(named(1600, 1700), [(g, true)], "{rate}");
            assert_eq!(named(shut - 1, 2000), [], "{rate}");
            assert_eq!(named(1000, 2000), [], "{rate}");
            assert_eq!(named(shut, 2001), [], "{rate}");
            assert_eq!(named(0, 3000), [], "{rate}");
        }
    }
}
