//! [`MuteLanesOf::next_change`] against the rule it looks ahead for, asked sample by sample.
#![allow(clippy::unwrap_used)]

use super::*;
use transit_model::{AutomationLane, ChannelFormat};

fn lane(s: &mut Session, t: TrackId, points: &[(i64, f32)]) {
    let mut lane = AutomationLane::new(AutoParam::Mute);
    lane.points = points.iter().map(|&(at, value)| AutomationPoint { at, value }).collect();
    s.track_mut(t).unwrap().automation.push(lane);
}

/// Points that change nothing, several at one time (the last rules from the next sample on), and a lane
/// that opens while another is muted: from every sample and over every length, the next change is the
/// first sample where the answer differs.
#[test]
fn the_next_change_is_the_first_sample_the_lanes_answer_otherwise() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let g = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
    let v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().folder = Some(g);
    s.track_mut(t).unwrap().mixer.vca = Some(v.0);
    assert_eq!(MuteLanesOf::new(&s, s.track(t).unwrap()).next_change(0, 1000), None, "no lanes");
    lane(&mut s, t, &[(3, 1.0), (5, 1.0), (9, 0.0), (20, 0.0), (20, 1.0), (22, 1.0), (22, 1.0), (22, 0.0), (30, 0.49), (31, 0.5)]);
    lane(&mut s, g, &[(8, 1.0), (12, 0.0), (12, 0.0), (33, 1.0), (33, 0.0), (33, 1.0), (40, 0.0)]);
    lane(&mut s, v, &[(39, 0.0), (44, 1.0), (44, 0.0), (50, 1.0)]);
    let mut changes = 0;
    for only in [vec![t], vec![g], vec![v], vec![t, g, v]] {
        let mut s = s.clone();
        for other in [t, g, v].into_iter().filter(|x| !only.contains(x)) {
            s.track_mut(other).unwrap().automation.clear();
        }
        let lanes = MuteLanesOf::new(&s, s.track(t).unwrap());
        for from in -2..60 {
            for len in 0..64usize {
                let want = (1..len).find(|&n| lanes.silent(from + n as i64) != lanes.silent(from));
                assert_eq!(lanes.next_change(from, len), want, "lanes of {only:?}, {len} samples from {from}");
                changes += usize::from(want.is_some());
            }
        }
    }
    assert!(changes > 1000, "the spans hold changes: {changes}");
}
