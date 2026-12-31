//! Which muted tracks keep a track out of the main mix over a whole range: the cause, for whoever has to name
//! it. The rule is the mix's own (ADR 0058 decision 6): a Mute reaches a track from its active VCA, from every
//! active group around it and from such a group's active VCA (`Session::mute_controllers`), by the button
//! or by a Mute lane that rules; and what a track plays goes on through the auxes and groups its output and its
//! sends run into, each shut by its own Mute and by those that reach it. For the control thread: it allocates.

use super::*;
use transit_model::RouteGraph;

/// A track whose Mute shuts a path to the main mix, and how.
#[derive(Debug, Clone, Copy)]
pub struct MutedBy<'s> {
    /// The group, rack, VCA Master or aux that is muted.
    pub track: &'s Track,
    /// Its Mute lane does it and its button is off.
    pub automation: bool,
}

/// What keeps `t`, played alone, out of the main mix at every sample of `range`, for lack of a path that no
/// Mute shuts; empty when a path is open, and when `t` has no path to the main mix with nothing muted either.
/// `graph` is the route graph of `s`.
///
/// Where a Mute reaches `t` from its VCA or from a group around it, that is what is named: `t`'s own VCA first
/// and then the groups from the innermost out, each with its VCA after it. Else it is what shuts the first shut
/// aux or group on each path, in track order: its own Mute, then those that reach it. A Mute lane counts
/// when its gate is shut at every sample of the range, so not when it closes so late that the audio still
/// fades out at the first one.
///
/// Mutes alone decide. `t`'s own Mute and its lane, any Solo, a send's Mute and every level are not looked at.
/// The tracks that take an instrument output of `t` are not on its paths: they play stems of their own.
#[must_use]
pub fn muted_throughout_by<'s>(s: &'s Session, graph: &RouteGraph, t: &'s Track, range: Range) -> Vec<MutedBy<'s>> {
    let Some(at) = s.track_index(t.id) else { return Vec::new() };
    let taken: Vec<TrackId> = transit_model::audio_from::receivers(s, t.id).map(|r| r.id).collect();
    let passes = |i: usize| s.tracks.get(i).is_some_and(|x| !x.inactive && !taken.contains(&x.id));
    // Whether audio that leaves track `i` reaches the main mix through the tracks `through` lets it pass.
    let reaches_main = |i: usize, through: &dyn Fn(usize) -> bool| {
        let on = graph.downstream(|k| k == i, through);
        s.tracks.iter().enumerate().any(|(k, x)| x.mixer.output == Route::Main && (k == i || on.get(k) == Some(&true) && through(k)))
    };
    if !reaches_main(at, &passes) {
        return Vec::new();
    }
    let mut found = Vec::new();
    s.mute_controllers(t, |c| add_if_muted(s, c, range, &mut found));
    if !found.is_empty() {
        return found;
    }
    let shut_by = |i: usize, found: &mut Vec<MutedBy<'s>>| {
        let Some(x) = s.tracks.get(i) else { return };
        add_if_muted(s, x, range, found);
        s.mute_controllers(x, |c| add_if_muted(s, c, range, found));
    };
    let shut: Vec<bool> = (0..s.tracks.len())
        .map(|i| {
            let mut by = Vec::new();
            shut_by(i, &mut by);
            !by.is_empty()
        })
        .collect();
    let open = |i: usize| passes(i) && shut.get(i) == Some(&false);
    if reaches_main(at, &open) {
        return found;
    }
    // The walk marks the first shut track on each path and does not go past it.
    let reached = graph.downstream(|k| k == at, open);
    for i in (0..s.tracks.len()).filter(|&i| reached.get(i) == Some(&true) && passes(i) && !open(i) && reaches_main(i, &passes)) {
        shut_by(i, &mut found);
    }
    found
}

/// Adds `t` to `found`, once, when its own Mute shuts a gate at every sample of `range`.
fn add_if_muted<'s>(s: &Session, t: &'s Track, range: Range, found: &mut Vec<MutedBy<'s>>) {
    if found.iter().any(|f| f.track.id == t.id) {
        return;
    }
    // The gate at a sample counts the audible samples of the window that ends there, so it is shut from the
    // range's first sample on when its lane is muted from the first sample of that sample's window.
    let window = Samples::from(switch_samples(s.sample_rate.hz()));
    let from = range.start.saturating_sub(window - 1);
    let len = usize::try_from(range.end.saturating_sub(from)).unwrap_or(0);
    let lane = MuteLanesOf::own(t);
    if t.mixer.mute || lane.silent(from) && lane.next_change(from, len).is_none() {
        found.push(MutedBy { track: t, automation: !t.mixer.mute });
    }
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
                muted_throughout_by(&s, &s.route_graph(), t, Range::new(from, to)).iter().map(|m| (m.track.id, m.automation)).collect::<Vec<_>>()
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
