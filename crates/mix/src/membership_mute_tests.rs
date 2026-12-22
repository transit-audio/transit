//! The maintainer's rulings of 2026-12-22 (#818; ADR 0058 decision 6): Mute follows membership. A
//! group's own Mute, or the Mute of an active VCA on it, silences every track inside the group at any
//! depth, whatever the track's audio routing, its Solo and its solo-safe. Each test compares a render
//! with the same session where the tracks that must go quiet are muted by hand: at rest both gates
//! are exactly 0 or 1, so the two must be equal bit for bit.

#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::solo_tests::{aux, bounce, dc, mute, peak, safe, same, send, solo, with};
use crate::tests::PlanRig;
use crate::vca_control_tests::{ducker, group, join, live_left, print_of, scene, silent, vca};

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

/// A print (freeze, Commit, Bounce in Place) of a track inside a muted group, or a group on a muted
/// VCA, holds the track and not silence: the group's Mute applies live to the printed audio, so a
/// print taken under it plays as the track did once it is released.
#[test]
fn a_print_inside_a_muted_group_holds_the_track() {
    let mut s = Session::default();
    let (outer, ob) = group(&mut s, "Outer", Route::Main);
    let (inner, ib) = group(&mut s, "Inner", Route::Bus(ob));
    s.track_mut(inner).unwrap().folder = Some(outer);
    let through = dc(&mut s, "Through", 0.5, Route::Main);
    join(&mut s, through, inner, ib);
    let around = dc(&mut s, "Around", 0.25, Route::Main);
    s.track_mut(around).unwrap().folder = Some(inner);
    let v = vca(&mut s, "V", &[outer]);
    for t in [through, around] {
        let want = print_of(&s, t);
        assert!(peak(&want) > 0.2, "the print at unity: {}", peak(&want));
        for m in [outer, inner, v] {
            same("printed under a muted folder", &print_of(&with(&s, |s| mute(s, &[m])), t), &want);
        }
    }
}

/// A print keeps the live state of what keys it. `P` (0.5, ducked by `K`) is inside `G`. A Mute on G,
/// G's own or its VCA `V`'s, silences P live, so P is only ever heard with it released: the print
/// ducks by a K inside G. A Mute that reaches K without P (another group's, or V's when K is on V
/// itself) is a silent key, and the print does not duck.
#[test]
fn a_print_inside_a_muted_group_hears_its_key_as_the_track_does_when_the_group_plays() {
    let mut s = Session::default();
    let (g, _) = group(&mut s, "G", Route::Main);
    let (h, _) = group(&mut s, "H", Route::Main);
    let k = dc(&mut s, "K", 0.5, Route::None);
    let p = dc(&mut s, "P", 0.5, Route::Main);
    let tr = s.track_mut(p).unwrap();
    tr.folder = Some(g);
    tr.mixer.pan = vec![-1.0];
    tr.mixer.inserts[0] = Some(ducker(k));
    let v = vca(&mut s, "V", &[g]);
    let ducked = live_left(&s);
    let plain = live_left(&with(&s, |s| mute(s, &[k])));
    assert!(ducked[0][4000] < plain[0][4000] - 0.01, "K ducks P: {} against {}", ducked[0][4000], plain[0][4000]);
    let k_in = |f: TrackId, muted: TrackId| {
        print_of(
            &with(&s, |s| {
                s.track_mut(k).unwrap().folder = Some(f);
                mute(s, &[muted]);
            }),
            p,
        )
    };
    same("K in G, G muted", &k_in(g, g), &ducked);
    same("K in G, V muted", &k_in(g, v), &ducked);
    same("K in H, G muted", &k_in(h, g), &ducked);
    same("K in H, H muted", &k_in(h, h), &plain);
    let k_on_v = with(&s, |s| {
        s.track_mut(k).unwrap().mixer.vca = Some(v.0);
        mute(s, &[v]);
    });
    same("K on V, V muted", &print_of(&k_on_v, p), &plain);
}

/// Deactivating a group releases its membership mute, as deactivating a VCA does (the maintainer's
/// ruling of 2026-12-22): its stored Mute, and the Mute of an active VCA on it, reach no member while it
/// is inactive; an active muted group around it still reaches them. The audio routing is unchanged: an
/// inactive group carries no audio, so a member routed through it is not heard at the main mix whether
/// the group is muted or not, while the member's own sends elsewhere are. The Mute is kept: active
/// again, the group silences its members as before.
#[test]
fn a_deactivated_group_releases_its_mute_and_still_carries_no_audio() {
    let (mut s, [v, g, a, b, _, q]) = scene();
    let (outer, _) = group(&mut s, "Outer", Route::Main);
    s.track_mut(g).unwrap().folder = Some(outer);
    // A, through G, also sends to R outside it.
    let (r, rb) = aux(&mut s, "R", Route::Main);
    send(&mut s, a, 0, rb, false);
    let off = with(&s, |s| s.track_mut(g).unwrap().inactive = true);
    let released = bounce(&off);
    let through_lost = bounce(&with(&s, |s| s.track_mut(a).unwrap().mixer.output = Route::None));
    same("G inactive: B and A's send play, A through G does not", &released, &through_lost);
    let outside = bounce(&with(&s, |s| mute(s, &[a, b, q, r])));
    assert!(peak(&released) > peak(&outside) + 0.1, "the members show in the sum: {} against {}", peak(&released), peak(&outside));
    for (what, m) in [("G", g), ("V on G", v)] {
        same(&format!("{what} muted, G inactive"), &bounce(&with(&off, |s| mute(s, &[m]))), &released);
        let back = with(&with(&off, |s| mute(s, &[m])), |s| s.track_mut(g).unwrap().inactive = false);
        same(&format!("{what} muted, G active again"), &bounce(&back), &outside);
    }
    same("Outer muted, G inactive", &bounce(&with(&off, |s| mute(s, &[outer]))), &outside);
}

/// Deactivating a muted group while playing, and activating it again, ramps a member routed around it
/// as the member's own Mute does: 240 samples, no step.
#[test]
fn a_muted_group_deactivated_while_playing_ramps_its_bypassing_member() {
    let (s, [_, g, a, b, _, q]) = scene();
    let s = with(&s, |s| {
        s.track_mut(a).unwrap().playlist_mut().unwrap().clips.clear();
        s.track_mut(b).unwrap().mixer.sends[0] = None;
        mute(s, &[q]);
    });
    let play = |muted: &Session, open: &Session| {
        let mut rig = PlanRig::new(512);
        rig.eng.serial = true;
        let mut out = Vec::new();
        for (k, s) in [muted, open, muted].into_iter().enumerate() {
            rig.publish(s);
            out.extend(rig.render(k as i64 * 512).swap_remove(0));
        }
        out
    };
    let muted = with(&s, |s| mute(s, &[g]));
    let got = play(&muted, &with(&muted, |s| s.track_mut(g).unwrap().inactive = true));
    let own = play(&with(&s, |s| mute(s, &[b])), &s);
    assert!(own[1000] > own[500] + 0.05 && own[1000] > own[1500] + 0.05, "B is heard between: {} {} {}", own[500], own[1000], own[1500]);
    same("G deactivated against B unmuted", &[got.clone()], &[own]);
    let step = got.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    assert!(step <= 0.125 / 240.0 + 1e-6, "it ramps, it does not step: largest step {step}");
}

/// A muted group's inserts receive silence, since the member's gate comes before them. After the Mute
/// is released an insert with latency gives that latency of silence before sound returns, and a
/// compressor that held the group down has recovered, so the first moments are louder than the hold.
#[test]
fn a_muted_groups_inserts_receive_silence() {
    // Played for 2,048 samples, muted for 1,536 (longer than the ramp and the insert's memory), then
    // released to the end of the clip.
    let play = |lookahead: f32, attack: f32| {
        let mut s = Session::default();
        let (g, gb) = group(&mut s, "G", Route::Main);
        let a = dc(&mut s, "A", 0.5, Route::Main);
        join(&mut s, a, g, gb);
        let mut comp = ducker(a);
        comp.key = None;
        comp.params.insert("lookahead".into(), lookahead);
        comp.params.insert("attack".into(), attack);
        s.track_mut(g).unwrap().mixer.inserts[0] = Some(comp);
        let muted = with(&s, |s| mute(s, &[g]));
        let mut rig = PlanRig::new(256);
        rig.eng.serial = true;
        let mut out: Vec<f32> = Vec::new();
        for pos in (0..4_608i64).step_by(256) {
            match pos {
                0 | 3_584 => rig.publish(&s),
                2_048 => rig.publish(&muted),
                _ => {}
            }
            out.extend(&rig.render(pos)[0]);
        }
        out
    };
    let latency = {
        let mut p = transit_dsp::create("compressor").unwrap();
        p.set_param("lookahead", 10.0);
        p.prepare(48_000.0, 256, 2);
        p.latency()
    };
    assert!(latency > 240, "the delay outlasts the gate's ramp: {latency}");
    let late = play(10.0, 0.5);
    assert!(late[2_047].abs() > 0.01, "G plays before the Mute: {}", late[2_047]);
    let gap = 3_584..3_584 + latency;
    assert!(late[gap.clone()].iter().all(|y| y.abs() < 1e-6), "silent for the insert's latency after the release");
    assert!(late[gap.end..].iter().any(|y| y.abs() > 0.01), "then G plays");
    let pumped = play(0.0, 10.0);
    let held = pumped[2_047].abs();
    let first = pumped[3_584..].iter().fold(0.0f32, |m, y| m.max(y.abs()));
    assert!(held > 0.01 && first > 1.2 * held, "the compressor starts recovered: {first} after the release, {held} held");
}

/// A sidechain key taken after the fader of a track inside a muted group is silent, wherever that
/// track's output goes: what it ducks plays as with the key's own Mute on.
#[test]
fn a_post_fader_key_from_a_muted_groups_member_is_silent() {
    let mut s = Session::default();
    let (g, _) = group(&mut s, "G", Route::Main);
    let k = dc(&mut s, "K", 0.5, Route::None);
    s.track_mut(k).unwrap().folder = Some(g);
    let p = dc(&mut s, "P", 0.5, Route::Main);
    let tr = s.track_mut(p).unwrap();
    tr.mixer.pan = vec![-1.0];
    tr.mixer.inserts[0] = Some(ducker(k));
    let plain = live_left(&with(&s, |s| mute(s, &[k])));
    let ducked = live_left(&s);
    assert!(ducked[0][4000] < plain[0][4000] - 0.01, "K ducks P: {} against {}", ducked[0][4000], plain[0][4000]);
    same("G muted", &live_left(&with(&s, |s| mute(s, &[g]))), &plain);
}

/// A print's key is as silent as it is live, whichever way the Mute reaches it: `K` (keying `P`, which is
/// outside) sits in `H`, inside `Outer`. H's or Outer's Mute, a VCA's on either, by the button or by a
/// Mute lane, each silences K live, so the print does not duck; an inactive H passes none on, so it does.
/// K plays through H, whose bus keys P as well, and H has an insert and a send: H holds its Mute over K in
/// the print and carries nothing there, not K's sound to the main mix and no work of its own.
#[test]
fn a_prints_key_is_silent_under_every_mute_that_silences_it_live() {
    let mut s = Session::default();
    let (outer, _) = group(&mut s, "Outer", Route::Main);
    let (h, hb) = group(&mut s, "H", Route::Main);
    s.track_mut(h).unwrap().folder = Some(outer);
    let k = dc(&mut s, "K", 0.5, Route::Main);
    join(&mut s, k, h, hb);
    let p = dc(&mut s, "P", 0.5, Route::Main);
    let tr = s.track_mut(p).unwrap();
    tr.mixer.pan = vec![-1.0];
    tr.mixer.inserts[0] = Some(ducker(k));
    let mut by_bus = ducker(k);
    by_bus.key = Some(transit_model::KeySource { from: transit_model::KeyFrom::Bus(hb), tap: transit_model::Tap::Post });
    tr.mixer.inserts[1] = Some(by_bus);
    let (_, qb) = aux(&mut s, "Q", Route::Main);
    send(&mut s, h, 0, qb, true);
    s.track_mut(h).unwrap().mixer.inserts[0] = Some(transit_model::Insert::new("compressor"));
    let v = vca(&mut s, "V", &[h]);
    let w = vca(&mut s, "W", &[outer]);
    same("H's output", &print_of(&s, p), &print_of(&with(&s, |s| s.track_mut(h).unwrap().mixer.output = Route::None), p));
    let printed = crate::offline::track_solo_session(&s, p);
    let around = printed.track(h).unwrap();
    assert!(!around.inactive && around.mixer.output == Route::None, "H runs, to nowhere");
    assert!(around.mixer.inserts.iter().all(Option::is_none) && around.mixer.sends.iter().all(Option::is_none), "with no insert and no send");
    let ducked = print_of(&s, p);
    let plain = print_of(&with(&s, |s| mute(s, &[k])), p);
    assert!(ducked[0][4000] < plain[0][4000] - 0.01, "K ducks P: {} against {}", ducked[0][4000], plain[0][4000]);
    let by_lane = |s: &mut Session, t: TrackId| {
        s.track_mut(t).unwrap().automation.push(crate::fader_tests::lane(AutoParam::Mute, &[(0, 1.0)]));
    };
    for (what, t) in [("H", h), ("Outer", outer), ("the VCA on H", v), ("the VCA on Outer", w)] {
        let button = with(&s, |s| mute(s, &[t]));
        let lane = with(&s, |s| by_lane(s, t));
        same(&format!("{what} muted by the button"), &print_of(&button, p), &plain);
        same(&format!("{what} muted by its lane"), &print_of(&lane, p), &plain);
    }
    for m in [h, v] {
        let off = |s: &Session| with(s, |s| s.track_mut(h).unwrap().inactive = true);
        same("H inactive, muted by a button", &print_of(&off(&with(&s, |s| mute(s, &[m]))), p), &ducked);
        same("H inactive, muted by a lane", &print_of(&off(&with(&s, |s| by_lane(s, m))), p), &ducked);
    }
}

/// A group holding both the printed track and its key: `Outer` holds `P` and `H`, which holds `K`. Outer's
/// Mute applies live to the printed audio, so the print leaves it out for K as for P; H's, which reaches K
/// alone, keeps K silent there, with Outer's on too.
#[test]
fn a_prints_key_in_a_muted_group_beside_it_is_silent_and_their_common_groups_mute_stays_out() {
    let mut s = Session::default();
    let (outer, _) = group(&mut s, "Outer", Route::Main);
    let (h, hb) = group(&mut s, "H", Route::Main);
    s.track_mut(h).unwrap().folder = Some(outer);
    let k = dc(&mut s, "K", 0.5, Route::Main);
    join(&mut s, k, h, hb);
    let p = dc(&mut s, "P", 0.5, Route::Main);
    let tr = s.track_mut(p).unwrap();
    tr.folder = Some(outer);
    tr.mixer.pan = vec![-1.0];
    tr.mixer.inserts[0] = Some(ducker(k));
    let v = vca(&mut s, "V", &[h]);
    let w = vca(&mut s, "W", &[outer]);
    let ducked = print_of(&s, p);
    let plain = print_of(&with(&s, |s| mute(s, &[k])), p);
    assert!(ducked[0][4000] < plain[0][4000] - 0.01, "K ducks P: {} against {}", ducked[0][4000], plain[0][4000]);
    let set = |s: &Session, ts: &[TrackId], by_lane: bool| {
        with(s, |s| {
            for t in ts {
                if by_lane {
                    s.track_mut(*t).unwrap().automation.push(crate::fader_tests::lane(AutoParam::Mute, &[(0, 1.0)]));
                } else {
                    mute(s, &[*t]);
                }
            }
        })
    };
    for by_lane in [false, true] {
        for (what, muted, want) in [
            ("Outer", &[outer][..], &ducked),
            ("the VCA on Outer", &[w][..], &ducked),
            ("H", &[h][..], &plain),
            ("the VCA on H", &[v][..], &plain),
            ("H and Outer", &[h, outer][..], &plain),
        ] {
            same(&format!("{what} muted, by its lane {by_lane}"), &print_of(&set(&s, muted, by_lane), p), want);
        }
    }
}
