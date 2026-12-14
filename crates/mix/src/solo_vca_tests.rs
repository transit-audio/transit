//! A VCA Master's Solo plays the tracks assigned to it (#818 review ruling; ADR 0058 decision 6 as
//! amended 2026-12-13), implied the same way as a group's Solo: each assigned track is heard as if
//! soloed and implied solo follows its downstream path; no member's own solo is written; a mute
//! (the member's, or the VCA's) still beats it; an inactive VCA's solo solos nothing. One level, as
//! the VCA's level and mute: a VCA assigned to another VCA is not followed. Each test compares the
//! soloed render with the same session unsoloed and the tracks that must go quiet muted by hand.

#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::solo_tests::{aux, bounce, dc, mute, peak, same, solo, with};
use crate::tests::PlanRig;
use transit_model::BusId;

fn group(s: &mut Session, name: &str) -> (TrackId, BusId) {
    let (g, b) = aux(s, name, Route::Main);
    s.track_mut(g).unwrap().kind = TrackKind::Folder;
    (g, b)
}

fn join(s: &mut Session, t: TrackId, g: TrackId, b: BusId) {
    let tr = s.track_mut(t).unwrap();
    tr.folder = Some(g);
    tr.mixer.output = Route::Bus(b);
}

fn vca(s: &mut Session, name: &str, members: &[TrackId]) -> TrackId {
    let v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some(name));
    for m in members {
        s.track_mut(*m).unwrap().mixer.vca = Some(v.0);
    }
    v
}

/// Group `G` holds `A` (0.5) and `B` (0.125); group `H` holds `C` (0.0625) and `D` (0.03125); `X`
/// (0.25) outside both; the VCA `V` over `A` and `C`, in different groups.
fn split() -> (Session, [TrackId; 8]) {
    let mut s = Session::default();
    let (g, gb) = group(&mut s, "G");
    let (h, hb) = group(&mut s, "H");
    let a = dc(&mut s, "A", 0.5, Route::Main);
    let b = dc(&mut s, "B", 0.125, Route::Main);
    let c = dc(&mut s, "C", 0.0625, Route::Main);
    let d = dc(&mut s, "D", 0.031_25, Route::Main);
    join(&mut s, a, g, gb);
    join(&mut s, b, g, gb);
    join(&mut s, c, h, hb);
    join(&mut s, d, h, hb);
    let x = dc(&mut s, "X", 0.25, Route::Main);
    let v = vca(&mut s, "V", &[a, c]);
    (s, [v, g, h, a, b, c, d, x])
}

/// The defect as measured: a soloed VCA silenced the whole session, its own tracks included. Its
/// tracks now play through their groups; their groups' other members and the track outside do not.
#[test]
fn a_soloed_vca_plays_its_tracks_through_their_groups() {
    let (s, [v, _, _, _, b, _, d, x]) = split();
    let want = bounce(&with(&s, |s| mute(s, &[b, d, x])));
    assert!(peak(&want) > 0.3, "A and C reach the main mix: {}", peak(&want));
    same("V soloed", &bounce(&with(&s, |s| solo(s, &[v]))), &want);
}

#[test]
fn a_soloed_vca_and_a_soloed_group_play_the_union() {
    let (s, [v, _, h, _, b, _, _, x]) = split();
    same("V and H soloed", &bounce(&with(&s, |s| solo(s, &[v, h]))), &bounce(&with(&s, |s| mute(s, &[b, x]))));
}

/// A mute beats the VCA's solo: a member's own mute, and the VCA's own mute.
#[test]
fn a_mute_beats_the_vcas_solo() {
    let (s, [v, _, _, a, b, _, d, x]) = split();
    same(
        "V soloed, A muted",
        &bounce(&with(&s, |s| {
            solo(s, &[v]);
            mute(s, &[a]);
        })),
        &bounce(&with(&s, |s| mute(s, &[a, b, d, x]))),
    );
    let got = bounce(&with(&s, |s| {
        solo(s, &[v]);
        mute(s, &[v]);
    }));
    assert!(got.iter().flatten().all(|x| x.to_bits() == 0), "V soloed and muted: silence: {}", peak(&got));
}

/// An inactive VCA's solo solos nothing; a VCA assigned to another VCA is not followed (one
/// level, as the VCA's level and mute are applied).
#[test]
fn an_inactive_vca_solos_nothing_and_a_vcas_vca_is_not_followed() {
    let (mut s, [v, ..]) = split();
    let off = with(&s, |s| s.track_mut(v).unwrap().inactive = true);
    same("V inactive and soloed", &bounce(&with(&off, |s| solo(s, &[v]))), &bounce(&off));
    let outer = vca(&mut s, "Outer", &[v]);
    let got = bounce(&with(&s, |s| solo(s, &[outer])));
    assert!(got.iter().flatten().all(|x| x.to_bits() == 0), "the outer VCA has no audio track of its own: {}", peak(&got));
}

/// A group header assigned to a soloed VCA is soloed by it, so the group plays its members.
#[test]
fn a_group_on_a_soloed_vca_plays_its_members() {
    let (mut s, [_, g, _, _, _, c, d, x]) = split();
    let w = vca(&mut s, "W", &[g]);
    same("W over G soloed", &bounce(&with(&s, |s| solo(s, &[w]))), &bounce(&with(&s, |s| mute(s, &[c, d, x]))));
}

/// A VCA's solo pressed while playing ramps (no step) and is the soloed bounce after the ramp.
#[test]
fn a_vca_solo_pressed_while_playing_ramps() {
    let (s, [v, ..]) = split();
    let soloed = with(&s, |s| solo(s, &[v]));
    let printed = bounce(&soloed);
    let mut rig = PlanRig::new(512);
    rig.eng.serial = true;
    rig.publish(&s);
    rig.render(0);
    let before = rig.render(512)[0][511];
    rig.publish(&soloed);
    let mut got = vec![Vec::new(); 2];
    for b in 2..9 {
        for (o, r) in got.iter_mut().zip(rig.render(b * 512)) {
            o.extend(r);
        }
    }
    let step =
        std::iter::once(before).chain(got[0].iter().copied()).collect::<Vec<f32>>().windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    // X, B and D go quiet together: at most their summed levels over the 240-sample ramp per sample.
    assert!(step <= (0.25 + 0.125 + 0.031_25) / 240.0 + 1e-6, "the switch ramps, it does not step: largest step {step}");
    let tail = |x: &[Vec<f32>]| x.iter().map(|c| c[512..].to_vec()).collect::<Vec<_>>();
    let want: Vec<Vec<f32>> = printed.iter().map(|c| c[1024..1024 + 7 * 512].to_vec()).collect();
    same("after the VCA solo's ramp", &tail(&got), &tail(&want));
}

/// The mix side of the folder-VCA mute ruling (#818): a muted VCA on a group closes the group's
/// strip, so the members routed through it are silent; with nothing soloed audio mute stays
/// routing-based, so a member routed around the group still plays. With the VCA also soloed, its
/// Mute takes precedence over Solo for every member it controls, whatever their routing (the
/// maintainer's ruling of 2026-12-14): the bypassing member is silent too.
#[test]
fn a_muted_vca_on_a_group_closes_the_groups_strip_and_not_a_bypassing_member_unless_solo_is_in_force() {
    let (mut s, [_, g, _, a, b, c, d, x]) = split();
    s.track_mut(b).unwrap().mixer.output = Route::Main;
    let w = vca(&mut s, "W", &[g]);
    same("W over G muted", &bounce(&with(&s, |s| mute(s, &[w]))), &bounce(&with(&s, |s| mute(s, &[a]))));
    same(
        "W over G soloed and muted",
        &bounce(&with(&s, |s| {
            solo(s, &[w]);
            mute(s, &[w]);
        })),
        &bounce(&with(&s, |s| mute(s, &[a, b, c, d, x]))),
    );
}

/// Solo-safe beside a soloed VCA (#818): an unrelated solo-safe track still plays; a solo-safe VCA
/// opens none of its own tracks (solo-safe implies nothing).
#[test]
fn solo_safe_beside_a_soloed_vca() {
    let (mut s, [v, _, _, _, b, _, d, x]) = split();
    let w = vca(&mut s, "W", &[d]);
    same(
        "V soloed, X and W solo-safe",
        &bounce(&with(&s, |s| {
            solo(s, &[v]);
            crate::solo_tests::safe(s, &[x, w]);
        })),
        &bounce(&with(&s, |s| mute(s, &[b, d]))),
    );
}
