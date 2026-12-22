//! The maintainer's VCA ruling of 2026-12-14 (#818; ADR 0058 decision 6, amended 2026-12-14): a
//! VCA's Mute takes precedence over Solo for every member it controls, whatever their audio
//! routing, and an inactive VCA controls nothing. A VCA controls the tracks assigned to it and every
//! track inside a routing folder assigned to it (one level of assignment). Each test compares a
//! render with the same session where the tracks that must go quiet are muted by hand: at rest both
//! gates are exactly 0 or 1, so the two must be equal bit for bit.

#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::solo_tests::{aux, bounce, dc, mute, peak, safe, same, send, solo, with};
use transit_model::BusId;

fn group(s: &mut Session, name: &str, out: Route) -> (TrackId, BusId) {
    let (g, b) = aux(s, name, out);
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

fn silent(what: &str, x: &[Vec<f32>]) {
    assert!(x.iter().flatten().all(|v| v.to_bits() == 0), "{what}: silence, got a peak of {}", peak(x));
}

/// Group `G` holds `A` (0.5), routed through G's bus, and `B` (0.125), routed straight to the main
/// mix with a pre-fader send to the aux `Q` outside G; `X` (0.25) is outside; G is on the VCA `V`.
fn scene() -> (Session, [TrackId; 6]) {
    let mut s = Session::default();
    let (g, gb) = group(&mut s, "G", Route::Main);
    let (q, qb) = aux(&mut s, "Q", Route::Main);
    let a = dc(&mut s, "A", 0.5, Route::Main);
    let b = dc(&mut s, "B", 0.125, Route::Main);
    join(&mut s, a, g, gb);
    s.track_mut(b).unwrap().folder = Some(g);
    send(&mut s, b, 0, qb, true);
    let x = dc(&mut s, "X", 0.25, Route::Main);
    let v = vca(&mut s, "V", &[g]);
    (s, [v, g, a, b, x, q])
}

/// The ruling's first case: a VCA soloed and muted at once silences the member routed around its
/// group (and that member's pre-fader send), not only the group's own strip. Any other Solo that
/// would open the member (the group's, its own) loses to the VCA's Mute too. With nothing soloed,
/// audio Mute stays routing-based: the bypassing member plays.
#[test]
fn a_vcas_mute_beats_every_solo_for_a_member_routed_around_its_group() {
    let (s, [v, g, a, b, x, q]) = scene();
    let plain = bounce(&with(&s, |s| mute(s, &[a])));
    assert!(peak(&plain) > 0.3, "B and X play with A muted: {}", peak(&plain));
    same("V muted, nothing soloed: routing-based", &bounce(&with(&s, |s| mute(s, &[v]))), &plain);
    for (what, soloed) in [("V soloed and muted", v), ("G soloed, V muted", g), ("B soloed, V muted", b)] {
        silent(
            what,
            &bounce(&with(&s, |s| {
                solo(s, &[soloed]);
                mute(s, &[v]);
            })),
        );
    }
    // Another track soloed: B is soloed out (not safe), or plays as it would unsoloed (safe).
    same(
        "X soloed, V muted",
        &bounce(&with(&s, |s| {
            solo(s, &[x]);
            mute(s, &[v]);
        })),
        &bounce(&with(&s, |s| mute(s, &[a, b, q]))),
    );
    same(
        "X soloed, V muted, B solo-safe",
        &bounce(&with(&s, |s| {
            solo(s, &[x]);
            mute(s, &[v]);
            safe(s, &[b]);
        })),
        &bounce(&with(&s, |s| mute(s, &[a, q]))),
    );
}

/// Implied solo from another track's path does not open a member of a folder on a muted VCA: `X`
/// soloed sends to the aux `R`, a member of G whose output goes around G.
#[test]
fn implied_solo_does_not_open_a_member_of_a_folder_on_a_muted_vca() {
    let (mut s, [v, g, a, b, x, _]) = scene();
    let (r, rb) = aux(&mut s, "R", Route::Main);
    s.track_mut(r).unwrap().folder = Some(g);
    send(&mut s, x, 0, rb, false);
    let dry = bounce(&with(&s, |s| mute(s, &[a, b, r])));
    let wet = bounce(&with(&s, |s| solo(s, &[x])));
    assert!(peak(&wet) > peak(&dry) + 0.1, "R carries X's send when V is not muted: {} against {}", peak(&wet), peak(&dry));
    same(
        "X soloed, V muted",
        &bounce(&with(&s, |s| {
            solo(s, &[x]);
            mute(s, &[v]);
        })),
        &dry,
    );
}

/// Nested folders: `G1` holds `G2`, which holds `M` (0.5, routed straight to the main mix) and `N`
/// (0.125, through G2). The VCA on either folder controls M.
#[test]
fn a_vca_on_an_outer_or_an_inner_folder_controls_a_nested_bypassing_member() {
    for on_outer in [true, false] {
        let mut s = Session::default();
        let (g1, b1) = group(&mut s, "G1", Route::Main);
        let (g2, b2) = group(&mut s, "G2", Route::Bus(b1));
        s.track_mut(g2).unwrap().folder = Some(g1);
        let m = dc(&mut s, "M", 0.5, Route::Main);
        s.track_mut(m).unwrap().folder = Some(g2);
        let n = dc(&mut s, "N", 0.125, Route::Main);
        join(&mut s, n, g2, b2);
        let x = dc(&mut s, "X", 0.25, Route::Main);
        let v = vca(&mut s, "V", &[if on_outer { g1 } else { g2 }]);
        let what = if on_outer { "on G1" } else { "on G2" };
        same(&format!("V {what} muted: M plays by routing"), &bounce(&with(&s, |s| mute(s, &[v]))), &bounce(&with(&s, |s| mute(s, &[n]))));
        silent(
            &format!("V {what} soloed and muted"),
            &bounce(&with(&s, |s| {
                solo(s, &[v]);
                mute(s, &[v]);
            })),
        );
        same("V soloed: M, N and nothing else", &bounce(&with(&s, |s| solo(s, &[v]))), &bounce(&with(&s, |s| mute(s, &[x]))));
    }
}

/// Overlapping membership: `T` (0.5, routed around G) is on `V1` (at -6 dB) and inside G, which is
/// on `V2`; `A` (0.125) goes through G. Each VCA's Mute beats a Solo from the other; each Solo
/// alone plays T at V1's level.
#[test]
fn overlapping_vcas_each_mute_beats_the_others_solo() {
    let mut s = Session::default();
    let (g, gb) = group(&mut s, "G", Route::Main);
    let a = dc(&mut s, "A", 0.125, Route::Main);
    join(&mut s, a, g, gb);
    let t = dc(&mut s, "T", 0.5, Route::Main);
    s.track_mut(t).unwrap().folder = Some(g);
    let x = dc(&mut s, "X", 0.25, Route::Main);
    let v1 = vca(&mut s, "V1", &[t]);
    s.track_mut(v1).unwrap().mixer.volume_db = -6.0;
    let v2 = vca(&mut s, "V2", &[g]);
    let both = |sv: TrackId, mv: TrackId| {
        bounce(&with(&s, |s| {
            solo(s, &[sv]);
            mute(s, &[mv]);
        }))
    };
    silent("V1 soloed, V2 muted", &both(v1, v2));
    same("V2 soloed, V1 muted: A through G", &both(v2, v1), &bounce(&with(&s, |s| mute(s, &[t, x]))));
    let alone = bounce(&with(&s, |s| mute(s, &[a, x])));
    assert!(peak(&alone) < 0.4 && peak(&alone) > 0.1, "T at V1's -6 dB: {}", peak(&alone));
    same("V1 soloed", &bounce(&with(&s, |s| solo(s, &[v1]))), &alone);
    same("V2 soloed", &bounce(&with(&s, |s| solo(s, &[v2]))), &bounce(&with(&s, |s| mute(s, &[x]))));
}

/// An inactive VCA controls nothing (ruling of 2026-12-14): `A` (on V directly, routed around G),
/// `G` (on V) with `B` through it, `X` outside. V at -6 dB, muted and soloed: deactivated, the mix
/// is the session with no VCA at all; each part of its configuration alone (level, Mute, Solo,
/// Solo and Mute) likewise. Reactivated, it is the session as it was.
#[test]
fn an_inactive_vca_controls_nothing_and_reactivated_controls_as_before() {
    let mut s = Session::default();
    let (g, gb) = group(&mut s, "G", Route::Main);
    let a = dc(&mut s, "A", 0.5, Route::Main);
    s.track_mut(a).unwrap().folder = Some(g);
    let b = dc(&mut s, "B", 0.125, Route::Main);
    join(&mut s, b, g, gb);
    dc(&mut s, "X", 0.25, Route::Main);
    let v = vca(&mut s, "V", &[a, g]);
    let free = bounce(&with(&s, |s| {
        for t in &mut s.tracks {
            t.mixer.vca = None;
        }
    }));
    type Edit = fn(&mut Track);
    let parts: [(&str, Edit); 4] = [
        ("level", |v| v.mixer.volume_db = -6.0),
        ("Mute", |v| v.mixer.mute = true),
        ("Solo", |v| v.mixer.solo = true),
        ("Solo and Mute", |v| {
            v.mixer.solo = true;
            v.mixer.mute = true;
        }),
    ];
    for (what, set) in parts {
        let on = with(&s, |s| set(s.track_mut(v).unwrap()));
        let heard = bounce(&on);
        assert!(
            heard.iter().flatten().zip(free.iter().flatten()).any(|(p, q)| p.to_bits() != q.to_bits()),
            "V's {what} changes the mix while active"
        );
        let off = with(&on, |s| s.track_mut(v).unwrap().inactive = true);
        same(&format!("V inactive, its {what}"), &bounce(&off), &free);
        same(&format!("V reactivated, its {what}"), &bounce(&with(&off, |s| s.track_mut(v).unwrap().inactive = false)), &heard);
    }
}

/// An inactive VCA's Volume lane moves no member; active again, it does as before.
#[test]
fn an_inactive_vcas_volume_lane_moves_no_member() {
    let mut s = Session::default();
    let a = dc(&mut s, "A", 0.5, Route::Main);
    let free = bounce(&s);
    let v = vca(&mut s, "V", &[a]);
    let ride = crate::fader_tests::lane(AutoParam::Volume, &[(0, -6.0), (crate::solo_tests::LEN as Samples, -18.0)]);
    s.track_mut(v).unwrap().automation.push(ride);
    let heard = bounce(&s);
    assert!(peak(&heard) < 0.6 * peak(&free), "the lane rides A while V is active: {} against {}", peak(&heard), peak(&free));
    let off = with(&s, |s| s.track_mut(v).unwrap().inactive = true);
    same("V inactive, its Volume lane", &bounce(&off), &free);
    same("V reactivated, its Volume lane", &bounce(&with(&off, |s| s.track_mut(v).unwrap().inactive = false)), &heard);
}
