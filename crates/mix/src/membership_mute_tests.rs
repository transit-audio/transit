//! The maintainer's rulings of 2026-12-22 (#818; ADR 0058 decision 6): Mute follows membership. A
//! group's own Mute, or the Mute of an active VCA on it, silences every track inside the group at any
//! depth, whatever the track's audio routing, its Solo and its solo-safe. Each test compares a render
//! with the same session where the tracks that must go quiet are muted by hand: at rest both gates
//! are exactly 0 or 1, so the two must be equal bit for bit.

#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::solo_tests::{aux, bounce, dc, mute, peak, safe, same, send, solo, with};
use crate::tests::PlanRig;
use crate::vca_control_tests::{group, join, scene, silent, vca};

/// The group's own Mute, no VCA involved: the member routed around the group is silent, its pre-fader
/// send too, with nothing soloed, under any Solo and with solo-safe on.
#[test]
fn a_groups_mute_silences_a_member_routed_around_it() {
    let (s, [_, g, a, b, x, q]) = scene();
    let outside = bounce(&with(&s, |s| mute(s, &[a, b, q])));
    assert!(peak(&outside) > 0.15, "X plays: {}", peak(&outside));
    same("G muted", &bounce(&with(&s, |s| mute(s, &[g]))), &outside);
    for (what, soloed, want) in [("X soloed", x, true), ("G soloed", g, false), ("B soloed", b, false)] {
        for is_safe in [false, true] {
            let got = bounce(&with(&s, |s| {
                mute(s, &[g]);
                solo(s, &[soloed]);
                if is_safe {
                    safe(s, &[a, b]);
                }
            }));
            let what = format!("G muted, {what}, A and B solo-safe {is_safe}");
            if want { same(&what, &got, &outside) } else { silent(&what, &got) }
        }
    }
}

/// Nested folders: `G1` holds `G2` and `K` (0.0625, around G1); `G2` holds `M` (0.5, straight to the
/// main mix) and `N` (0.125, through both). A Mute on either folder, its own or an active VCA's,
/// reaches the tracks inside that folder and no other: K plays when only G2 is muted.
#[test]
fn a_mute_on_an_outer_or_an_inner_folder_reaches_the_tracks_inside_it_and_no_other() {
    let mut s = Session::default();
    let (g1, b1) = group(&mut s, "G1", Route::Main);
    let (g2, b2) = group(&mut s, "G2", Route::Bus(b1));
    s.track_mut(g2).unwrap().folder = Some(g1);
    let k = dc(&mut s, "K", 0.0625, Route::Main);
    s.track_mut(k).unwrap().folder = Some(g1);
    let m = dc(&mut s, "M", 0.5, Route::Main);
    s.track_mut(m).unwrap().folder = Some(g2);
    let n = dc(&mut s, "N", 0.125, Route::Main);
    join(&mut s, n, g2, b2);
    dc(&mut s, "X", 0.25, Route::Main);
    let v1 = vca(&mut s, "V1", &[g1]);
    let v2 = vca(&mut s, "V2", &[g2]);
    let outer = bounce(&with(&s, |s| mute(s, &[k, m, n])));
    let inner = bounce(&with(&s, |s| mute(s, &[m, n])));
    assert!(peak(&inner) > peak(&outer) + 0.03, "K shows in the sum: {} against {}", peak(&inner), peak(&outer));
    for (what, on, want) in [("G1", g1, &outer), ("V1 on G1", v1, &outer), ("G2", g2, &inner), ("V2 on G2", v2, &inner)] {
        same(&format!("{what} muted"), &bounce(&with(&s, |s| mute(s, &[on]))), want);
    }
    // M's own Solo opens M under neither.
    for (what, on) in [("G1", g1), ("V1 on G1", v1), ("G2", g2), ("V2 on G2", v2)] {
        silent(
            &format!("{what} muted, M soloed"),
            &bounce(&with(&s, |s| {
                mute(s, &[on]);
                solo(s, &[m]);
            })),
        );
    }
}

/// Overlapping membership with nothing soloed: `T` (0.5, around G) is on `V1` and inside G, which is
/// on `V2`; `A` (0.125) goes through G. V1's Mute silences T alone, V2's silences T and A, and
/// releasing one of the two leaves the other's in force.
#[test]
fn overlapping_vcas_each_mute_applies_with_nothing_soloed() {
    let mut s = Session::default();
    let (g, gb) = group(&mut s, "G", Route::Main);
    let a = dc(&mut s, "A", 0.125, Route::Main);
    join(&mut s, a, g, gb);
    let t = dc(&mut s, "T", 0.5, Route::Main);
    s.track_mut(t).unwrap().folder = Some(g);
    dc(&mut s, "X", 0.25, Route::Main);
    let v1 = vca(&mut s, "V1", &[t]);
    let v2 = vca(&mut s, "V2", &[g]);
    let both = bounce(&with(&s, |s| mute(s, &[a, t])));
    same("V1 muted", &bounce(&with(&s, |s| mute(s, &[v1]))), &bounce(&with(&s, |s| mute(s, &[t]))));
    same("V2 muted", &bounce(&with(&s, |s| mute(s, &[v2]))), &both);
    same("V1 and V2 muted", &bounce(&with(&s, |s| mute(s, &[v1, v2]))), &both);
}

/// An aux inside a muted group that sits outside the group's bus is a member like any other: what a
/// track outside sends to it is silent, and that track's own output plays.
#[test]
fn a_return_inside_a_muted_group_is_silent() {
    let (mut s, [_, g, a, b, x, q]) = scene();
    let (r, rb) = aux(&mut s, "R", Route::Main);
    s.track_mut(r).unwrap().folder = Some(g);
    send(&mut s, x, 0, rb, false);
    assert!(peak(&bounce(&s)) > peak(&bounce(&with(&s, |s| mute(s, &[r])))) + 0.1, "R plays while G is not muted");
    same("G muted", &bounce(&with(&s, |s| mute(s, &[g]))), &bounce(&with(&s, |s| mute(s, &[a, b, q, r]))));
}

/// A group's Mute pressed and released while playing ramps a member routed around it as the member's
/// own Mute does, sample for sample.
#[test]
fn a_groups_mute_pressed_while_playing_ramps_a_bypassing_member() {
    let (s, [_, g, a, b, _, q]) = scene();
    // A silent throughout, so the group's own strip carries nothing and B's ramp shows alone; Q's
    // send is cut so B's gate applies once.
    let s = with(&s, |s| {
        s.track_mut(a).unwrap().playlist_mut().unwrap().clips.clear();
        s.track_mut(b).unwrap().mixer.sends[0] = None;
        mute(s, &[q]);
    });
    let play = |pressed: TrackId| {
        let mut rig = PlanRig::new(512);
        rig.eng.serial = true;
        rig.publish(&s);
        let mut out = rig.render(0)[0].clone();
        rig.publish(&with(&s, |s| mute(s, &[pressed])));
        out.extend(&rig.render(512)[0]);
        rig.publish(&s);
        out.extend(&rig.render(1024)[0]);
        out
    };
    let (group, own) = (play(g), play(b));
    assert!(own[500] > own[1000] + 0.05 && own[1500] > own[1000] + 0.05, "B's own Mute is heard: {} {} {}", own[500], own[1000], own[1500]);
    same("G's Mute against B's own", &[group.clone()], &[own]);
    let step = group.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    assert!(step <= 0.125 / 240.0 + 1e-6, "it ramps, it does not step: largest step {step}");
}
