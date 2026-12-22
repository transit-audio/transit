//! The merged Mute lanes: each against its definition (muted wherever any lane merged is) sample by
//! sample, who shares one, and what the plan counts for them before it allocates.

#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::fader_tests::lane;
use crate::vca_control_tests::scene;
use transit_model::gain_lane::GainCursor;

fn points(x: &[(Samples, f32)]) -> Vec<AutomationPoint> {
    x.iter().map(|&(at, value)| AutomationPoint { at, value }).collect()
}

fn muted_at(l: &[AutomationPoint], k: Samples) -> bool {
    GainCursor::seek(l, k).value(l, k, true).is_some_and(|v| v >= 0.5)
}

#[test]
fn a_merged_lane_is_muted_exactly_where_any_of_its_lanes_is() {
    let sets: [&[&[(Samples, f32)]]; 6] = [
        &[&[(5, 1.0)]],
        &[&[(5, 1.0), (9, 0.0)], &[(9, 1.0), (14, 0.0)]],
        &[&[(5, 0.0), (5, 1.0), (5, 0.4)], &[(3, 0.0), (12, 0.7), (12, 0.2), (12, 0.9), (20, 0.0)]],
        &[&[(5, 1.0), (6, 0.0), (7, 1.0), (8, 0.0)], &[(6, 1.0), (7, 0.0)], &[(0, 0.0), (15, 1.0)]],
        &[&[(5, 0.0), (9, 0.3)], &[(2, 0.1), (11, 0.49)]],
        &[&[(-4, 1.0), (2, 0.0)], &[(10, 1.0), (10, 0.0)]],
    ];
    for set in sets {
        let lanes: Vec<Vec<AutomationPoint>> = set.iter().map(|l| points(l)).collect();
        let refs: Vec<&[AutomationPoint]> = lanes.iter().map(Vec::as_slice).collect();
        let mut out = Vec::new();
        merge(&refs, &mut out);
        assert!(!out.is_empty() && out.len() <= 2 * lanes.iter().map(Vec::len).sum::<usize>(), "{set:?}: {out:?}");
        assert!(out.windows(2).all(|w| w[0].at <= w[1].at), "{set:?}: {out:?}");
        for k in -10..30 {
            assert_eq!(muted_at(&out, k), refs.iter().any(|l| muted_at(l, k)), "{set:?} at {k}: {out:?}");
        }
    }
}

#[test]
fn tracks_under_the_same_lanes_share_one_and_a_track_with_only_its_own_has_none() {
    let (mut s, [v, g, a, b, x, _]) = scene();
    assert_eq!((bytes(&s).unwrap(), build(&s).1), (0, vec![None; s.tracks.len()]), "no lane");
    s.track_mut(x).unwrap().automation.push(lane(AutoParam::Mute, &[(0, 0.0), (9, 1.0)]));
    assert_eq!((bytes(&s).unwrap(), build(&s).1), (0, vec![None; s.tracks.len()]), "X's own lane is read where it is");
    s.track_mut(g).unwrap().automation.push(lane(AutoParam::Mute, &[(0, 0.0), (5, 1.0)]));
    let at = |s: &Session, t: TrackId| build(s).1[s.track_index(t).unwrap()];
    assert!(at(&s, a).is_some() && at(&s, a) == at(&s, b), "G's two members read one lane");
    assert_eq!((at(&s, g), at(&s, x), at(&s, v)), (None, None, None), "G reads its own, X is outside, a VCA has no strip");
    s.track_mut(v).unwrap().automation.push(lane(AutoParam::Mute, &[(0, 0.0), (7, 1.0)]));
    s.track_mut(b).unwrap().automation.push(lane(AutoParam::Mute, &[(0, 0.0), (3, 1.0)]));
    let (lanes, of) = build(&s);
    let read = |t: TrackId| lanes.get(of[s.track_index(t).unwrap()].unwrap());
    assert!(at(&s, g) == at(&s, a), "the same two lanes reach G and A");
    assert_ne!(at(&s, a), at(&s, b), "B has its own as well");
    for (t, from) in [(g, 5), (a, 5), (b, 3)] {
        let l = read(t);
        assert_eq!(l.points.iter().map(|p| (p.at, p.value)).collect::<Vec<_>>(), [(0, 0.0), (from, 1.0)]);
        assert_eq!(l.index, Some(&[0, 1][..]), "with its group index");
    }
    let held = lanes.points.len() * size_of::<AutomationPoint>() + lanes.index.len() * size_of::<u32>();
    assert!(bytes(&s).unwrap() >= held, "counted at least what was allocated: {} against {held}", bytes(&s).unwrap());
}
