//! The maintainer's ruling of 2026-12-22 (#818; ADR 0058 decision 6): "Solo-safe protects against
//! solo exclusion on both mix and hardware paths." A solo-safe track stays audible while another
//! track is soloed, also when its output runs through a group or an aux that is itself soloed out:
//! the strips on its output path stay open for it. Nothing else opens: not the group's other
//! members, not an aux's other sources, not the returns of its sends; and no Mute gives way. Each
//! test compares a render with the same session unsoloed and the tracks that must go quiet muted by
//! hand: at rest both gates are exactly 0 or 1, so the two must be equal bit for bit.

#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::solo_tests::{aux, bounce, dc, mute, peak, safe, same, send, solo, with};
use crate::vca_control_tests::{group, join, vca};

/// Group `Outer` holds `Inner` and `C` (0.0625); `Inner` holds `A` (0.5) and `B` (0.125), each through
/// its group's bus; `X` (0.25) is outside. Returns `[outer, inner, a, b, c, x]`.
fn nested() -> (Session, [TrackId; 6]) {
    let mut s = Session::default();
    let (outer, ob) = group(&mut s, "Outer", Route::Main);
    let (inner, ib) = group(&mut s, "Inner", Route::Bus(ob));
    s.track_mut(inner).unwrap().folder = Some(outer);
    let a = dc(&mut s, "A", 0.5, Route::Main);
    let b = dc(&mut s, "B", 0.125, Route::Main);
    let c = dc(&mut s, "C", 0.0625, Route::Main);
    join(&mut s, a, inner, ib);
    join(&mut s, b, inner, ib);
    join(&mut s, c, outer, ob);
    let x = dc(&mut s, "X", 0.25, Route::Main);
    (s, [outer, inner, a, b, c, x])
}

/// A solo-safe member of a group in a group plays beside the soloed track, at the level the two
/// groups give it; its siblings do not.
#[test]
fn a_solo_safe_member_plays_through_its_soloed_out_groups() {
    let (mut s, [outer, inner, a, b, c, x]) = nested();
    s.track_mut(inner).unwrap().mixer.volume_db = -6.0;
    let want = bounce(&with(&s, |s| mute(s, &[b, c])));
    let alone = bounce(&with(&s, |s| mute(s, &[a, b, c])));
    assert!(peak(&want) > peak(&alone) + 0.1, "A shows in the sum: {} against {}", peak(&want), peak(&alone));
    let soloed = |safes: &[TrackId], muted: &[TrackId]| {
        bounce(&with(&s, |s| {
            solo(s, &[x]);
            safe(s, safes);
            mute(s, muted);
        }))
    };
    same("X soloed, A solo-safe", &soloed(&[a], &[]), &want);
    // A Mute anywhere around A still silences it.
    for (what, m) in [("A", a), ("Inner", inner), ("Outer", outer)] {
        same(&format!("X soloed, A solo-safe, {what} muted"), &soloed(&[a], &[m]), &alone);
    }
}

/// Solo-safe on a group's header protects every track inside it, nested groups included, and only
/// those (the maintainer's ruling of 2026-12-22): "Group solo-safe protects its members from solo
/// exclusion. Explicit mute, including effective group and VCA mute, retains precedence." An inactive
/// group protects nothing. A member routed around the group is protected too: membership decides.
#[test]
fn a_solo_safe_group_protects_its_members_at_any_depth_and_no_mute_gives_way() {
    let (mut s, [outer, inner, a, b, c, x]) = nested();
    s.track_mut(b).unwrap().mixer.output = Route::Main;
    let v = vca(&mut s, "V", &[inner]);
    let soloed = |safes: &[TrackId], muted: &[TrackId]| {
        bounce(&with(&s, |s| {
            solo(s, &[x]);
            safe(s, safes);
            mute(s, muted);
        }))
    };
    let hand = |out: &[TrackId]| bounce(&with(&s, |s| mute(s, out)));
    same("Outer solo-safe: everything inside it", &soloed(&[outer], &[]), &hand(&[]));
    same("Inner solo-safe: A and B, not C", &soloed(&[inner], &[]), &hand(&[c]));
    same("neither: X alone", &soloed(&[], &[]), &hand(&[a, b, c]));
    for (what, m) in [("Inner", inner), ("V on Inner", v)] {
        same(&format!("Outer solo-safe, {what} muted"), &soloed(&[outer], &[m]), &hand(&[a, b]));
    }
    same("Outer solo-safe and muted", &soloed(&[outer], &[outer]), &hand(&[a, b, c]));
    same("Outer solo-safe, A muted", &soloed(&[outer], &[a]), &hand(&[a]));
    // Inactive, Inner protects nothing; Outer around it still does (A's audio stops at Inner).
    let off = |safes: &[TrackId]| {
        bounce(&with(&s, |s| {
            solo(s, &[x]);
            safe(s, safes);
            s.track_mut(inner).unwrap().inactive = true;
        }))
    };
    same("Inner solo-safe and inactive", &off(&[inner]), &hand(&[a, b, c]));
    same("Outer solo-safe, Inner inactive", &off(&[outer]), &hand(&[a]));
}

/// The sends of a solo-safe group's members do not inherit its solo-safe (the ruling's third part): a
/// return only they reach stays soloed out until it is solo-safe itself.
#[test]
fn a_solo_safe_groups_sends_do_not_open_a_return() {
    let (mut s, [_, inner, a, _, c, x]) = nested();
    let (r, rb) = aux(&mut s, "Reverb", Route::Main);
    send(&mut s, a, 0, rb, false);
    let soloed = |safes: &[TrackId]| {
        bounce(&with(&s, |s| {
            solo(s, &[x]);
            safe(s, safes);
        }))
    };
    same("Inner solo-safe", &soloed(&[inner]), &bounce(&with(&s, |s| mute(s, &[c, r]))));
    same("Inner and the return solo-safe", &soloed(&[inner, r]), &bounce(&with(&s, |s| mute(s, &[c]))));
}

/// The same under a VCA: the VCA's Mute on the group wins, its Mute released A plays; an inactive
/// VCA's stored Mute is no Mute.
#[test]
fn a_muted_vca_on_the_group_silences_a_solo_safe_member_routed_through_it() {
    let (mut s, [_, inner, a, b, c, x]) = nested();
    let v = vca(&mut s, "V", &[inner]);
    let want = bounce(&with(&s, |s| mute(s, &[b, c])));
    let alone = bounce(&with(&s, |s| mute(s, &[a, b, c])));
    let on = |muted: bool, active: bool| {
        bounce(&with(&s, |s| {
            solo(s, &[x]);
            safe(s, &[a]);
            let v = s.track_mut(v).unwrap();
            v.mixer.mute = muted;
            v.inactive = !active;
        }))
    };
    same("V not muted", &on(false, true), &want);
    same("V muted", &on(true, true), &alone);
    same("V muted and inactive", &on(true, false), &want);
}

/// Solo-safe by itself puts no solo in force: with nothing soloed every track plays.
#[test]
fn solo_safe_alone_excludes_nothing() {
    let (s, [_, _, a, ..]) = nested();
    same("A solo-safe, nothing soloed", &bounce(&with(&s, |s| safe(s, &[a]))), &bounce(&s));
}

/// Solo-safe follows the track's main output, not its sends: a return only its send reaches stays
/// soloed out, and a return opened by the soloed track carries the safe track's send too, as before.
#[test]
fn a_solo_safe_tracks_send_does_not_open_a_return() {
    let (mut s, [_, _, a, b, c, x]) = nested();
    let (r, rb) = aux(&mut s, "Reverb", Route::Main);
    send(&mut s, a, 0, rb, false);
    let soloed = |s: &Session| {
        bounce(&with(s, |s| {
            solo(s, &[x]);
            safe(s, &[a]);
        }))
    };
    same("only A sends to the return", &soloed(&s), &bounce(&with(&s, |s| mute(s, &[b, c, r]))));
    send(&mut s, x, 0, rb, false);
    same("X sends to it too", &soloed(&s), &bounce(&with(&s, |s| mute(s, &[b, c]))));
}
