//! A group header's Solo plays every member of the group and silences the rest of the session
//! (#818; ADR 0058 decision 6 as amended 2026-12-13). A group is a routing folder: its members
//! sum through the bus it reads. Soloing the folder makes every track inside it (at any depth, a
//! rack's chains too) heard as if soloed, and implied solo then follows each member's whole
//! downstream path (#658). No member's own solo is written. Each test compares the soloed render
//! with the same session unsoloed and the tracks that must go quiet muted by hand: at rest both
//! gates are exactly 0 or 1, so the two must be equal bit for bit. Mono sources play DC at
//! distinct levels, so a lost member or a leaked outsider shows in the sum.

#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::outputs_tests::{Seen, expected, play, scene};
use crate::send_tests::render_live;
use crate::solo_tests::{aux, bounce, dc, mute, peak, safe, same, send, solo, with};
use crate::tests::PlanRig;
use transit_model::{BusId, Rack};

/// A group (a routing folder reading a new stereo bus of its own), its output on `out`: the folder
/// and its bus.
fn group(s: &mut Session, name: &str, out: Route) -> (TrackId, BusId) {
    let (g, b) = aux(s, name, out);
    s.track_mut(g).unwrap().kind = TrackKind::Folder;
    (g, b)
}

/// Makes `t` a member of `g`, its output on the group's bus `b`.
fn join(s: &mut Session, t: TrackId, g: TrackId, b: BusId) {
    let tr = s.track_mut(t).unwrap();
    tr.folder = Some(g);
    tr.mixer.output = Route::Bus(b);
}

/// Group `G` holding `A` (0.5) and `B` (0.125), into the main mix; `X` (0.25) outside it.
fn band() -> (Session, [TrackId; 4]) {
    let mut s = Session::default();
    let (g, gb) = group(&mut s, "G", Route::Main);
    let a = dc(&mut s, "A", 0.5, Route::Main);
    let b = dc(&mut s, "B", 0.125, Route::Main);
    join(&mut s, a, g, gb);
    join(&mut s, b, g, gb);
    let x = dc(&mut s, "X", 0.25, Route::Main);
    (s, [g, a, b, x])
}

#[test]
fn a_soloed_group_plays_every_member_and_silences_the_rest() {
    let (s, [g, _, _, x]) = band();
    let want = bounce(&with(&s, |s| mute(s, &[x])));
    assert!(peak(&want) > 0.3, "both members reach the main mix through the group: {}", peak(&want));
    same("G soloed", &bounce(&with(&s, |s| solo(s, &[g]))), &want);
}

/// The group's own downstream path (an aux the group feeds) and each member's (a member's send to
/// a reverb outside the group) are heard; another source of the aux the group feeds is not.
#[test]
fn a_soloed_groups_path_and_its_members_sends_are_heard() {
    let mut s = Session::default();
    let (_, fx) = aux(&mut s, "Bus FX", Route::Main);
    let (_, rb) = aux(&mut s, "Reverb", Route::Main);
    let (g, gb) = group(&mut s, "G", Route::Bus(fx));
    let a = dc(&mut s, "A", 0.5, Route::Main);
    let b = dc(&mut s, "B", 0.125, Route::Main);
    join(&mut s, a, g, gb);
    join(&mut s, b, g, gb);
    send(&mut s, a, 0, rb, false);
    let y = dc(&mut s, "Y", 0.0625, Route::Bus(fx));
    let x = dc(&mut s, "X", 0.25, Route::Main);
    let want = bounce(&with(&s, |s| mute(s, &[x, y])));
    let dry = bounce(&with(&s, |s| {
        mute(s, &[x, y]);
        s.track_mut(a).unwrap().mixer.sends[0] = None;
    }));
    assert!(peak(&want) > peak(&dry) + 0.3, "the reverb send adds to the group: {} against {}", peak(&want), peak(&dry));
    same("G soloed through Bus FX, A's reverb", &bounce(&with(&s, |s| solo(s, &[g]))), &want);
}

/// A member whose output goes elsewhere (straight to the main mix, not through the group's bus)
/// is still a member: the group's Solo plays it.
#[test]
fn a_member_routed_around_its_group_is_heard_under_the_groups_solo() {
    let (mut s, [g, _, b, x]) = band();
    s.track_mut(b).unwrap().mixer.output = Route::Main;
    let want = bounce(&with(&s, |s| mute(s, &[x])));
    same("G soloed, B routed to the main mix", &bounce(&with(&s, |s| solo(s, &[g]))), &want);
}

/// `O` holds `A` and the group `I`; `I` holds `B` and `C` and feeds `O`'s bus; `X` outside.
fn nested() -> (Session, [TrackId; 6]) {
    let mut s = Session::default();
    let (o, ob) = group(&mut s, "O", Route::Main);
    let (i, ib) = group(&mut s, "I", Route::Main);
    join(&mut s, i, o, ob);
    let a = dc(&mut s, "A", 0.5, Route::Main);
    join(&mut s, a, o, ob);
    let b = dc(&mut s, "B", 0.125, Route::Main);
    let c = dc(&mut s, "C", 0.0625, Route::Main);
    join(&mut s, b, i, ib);
    join(&mut s, c, i, ib);
    let x = dc(&mut s, "X", 0.25, Route::Main);
    (s, [o, i, a, b, c, x])
}

#[test]
fn nested_groups_follow_the_rule_at_each_level() {
    let (s, [o, i, a, b, c, x]) = nested();
    same("O soloed: everything inside it", &bounce(&with(&s, |s| solo(s, &[o]))), &bounce(&with(&s, |s| mute(s, &[x]))));
    // I's path runs through O, so O is heard; O's other member is not.
    same("I soloed: its members and O", &bounce(&with(&s, |s| solo(s, &[i]))), &bounce(&with(&s, |s| mute(s, &[x, a]))));
    // A member alone: its path (I, then O), not its sibling or O's other member (#658, unchanged).
    same("B soloed", &bounce(&with(&s, |s| solo(s, &[b]))), &bounce(&with(&s, |s| mute(s, &[x, a, c]))));
}

/// Solo is additive: a member soloed while its group is soloed changes nothing heard; when the
/// group's solo is released the member's own solo still stands, and when that is released too the
/// session plays as before.
#[test]
fn a_member_soloed_with_its_group_and_the_group_released() {
    let (s, [g, a, b, x]) = band();
    same("G and A soloed", &bounce(&with(&s, |s| solo(s, &[g, a]))), &bounce(&with(&s, |s| mute(s, &[x]))));
    // G released, A's own solo stands: A through G (implied, on A's path), B and X out.
    same("A soloed after G released", &bounce(&with(&s, |s| solo(s, &[a]))), &bounce(&with(&s, |s| mute(s, &[x, b]))));
}

/// Solo-safe solos nothing: a solo-safe track outside a soloed group plays beside it. On a group's
/// header it protects every member from another track's Solo (the maintainer's ruling of 2026-12-22,
/// ADR 0058 decision 6).
#[test]
fn solo_safe_with_groups() {
    let (s, [g, a, b, x]) = band();
    same(
        "G soloed, X solo-safe",
        &bounce(&with(&s, |s| {
            solo(s, &[g]);
            safe(s, &[x]);
        })),
        &bounce(&s),
    );
    let mut s = s;
    let y = dc(&mut s, "Y", 0.0625, Route::Main);
    same(
        "Y soloed, G solo-safe",
        &bounce(&with(&s, |s| {
            solo(s, &[y]);
            safe(s, &[g]);
        })),
        &bounce(&with(&s, |s| mute(s, &[x]))),
    );
    same(
        "Y soloed, G solo-safe, A muted",
        &bounce(&with(&s, |s| {
            solo(s, &[y]);
            safe(s, &[g]);
            mute(s, &[a]);
        })),
        &bounce(&with(&s, |s| mute(s, &[a, x]))),
    );
    same("Y soloed, G not solo-safe", &bounce(&with(&s, |s| solo(s, &[y]))), &bounce(&with(&s, |s| mute(s, &[a, b, x]))));
}

/// A mute beats solo: a muted member of a soloed group stays silent, and a muted group header
/// silences its members' sum.
#[test]
fn a_mute_beats_the_groups_solo() {
    let (s, [g, a, _, x]) = band();
    same(
        "G soloed, A muted",
        &bounce(&with(&s, |s| {
            solo(s, &[g]);
            mute(s, &[a]);
        })),
        &bounce(&with(&s, |s| mute(s, &[x, a]))),
    );
    let got = bounce(&with(&s, |s| {
        solo(s, &[g]);
        mute(s, &[g]);
    }));
    assert!(got.iter().flatten().all(|v| v.to_bits() == 0), "G soloed and muted: silence: {}", peak(&got));
}

/// An inactive group's solo solos nothing: with another track soloed, a member routed around the
/// inactive group stays soloed out.
#[test]
fn an_inactive_groups_solo_solos_nothing() {
    let (mut s, [g, a, b, x]) = band();
    s.track_mut(b).unwrap().mixer.output = Route::Main;
    s.track_mut(g).unwrap().inactive = true;
    let y = dc(&mut s, "Y", 0.0625, Route::Main);
    same("G inactive and soloed", &bounce(&with(&s, |s| solo(s, &[g]))), &bounce(&s));
    same("G inactive and soloed, Y soloed", &bounce(&with(&s, |s| solo(s, &[g, y]))), &bounce(&with(&s, |s| mute(s, &[a, b, x]))));
}

/// A member on a VCA: the group's solo opens the member's gate, the VCA's level still applies, and
/// the VCA's mute still mutes it.
#[test]
fn a_member_on_a_vca_keeps_the_vcas_level_and_mute_under_the_groups_solo() {
    let (mut s, [g, a, _, x]) = band();
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("VCA"));
    s.track_mut(vca).unwrap().mixer.volume_db = -6.0;
    s.track_mut(a).unwrap().mixer.vca = Some(vca.0);
    let want = bounce(&with(&s, |s| mute(s, &[x])));
    assert!(peak(&want) < 0.5, "the VCA's -6 dB applies to A: {}", peak(&want));
    same("G soloed, A on a VCA", &bounce(&with(&s, |s| solo(s, &[g]))), &want);
    same(
        "G soloed, A's VCA muted",
        &bounce(&with(&s, |s| {
            solo(s, &[g]);
            mute(s, &[vca]);
        })),
        &bounce(&with(&s, |s| mute(s, &[x, a]))),
    );
}

/// A rack (ADR 0034) is a routing folder too: its Solo plays its chains.
#[test]
fn a_soloed_rack_plays_its_chains() {
    let (mut s, [g, _, _, x]) = band();
    s.track_mut(g).unwrap().rack = Some(Rack::default());
    let want = bounce(&with(&s, |s| mute(s, &[x])));
    assert!(peak(&want) > 0.3, "the chains reach the main mix: {}", peak(&want));
    same("the rack soloed", &bounce(&with(&s, |s| solo(s, &[g]))), &want);
}

/// A multi-output instrument (ADR 0068, #365) inside a group: the group's solo plays the
/// instrument's main output through the group and its extra output on a receiving track outside
/// the group, which lies on the member's path; a track outside is silenced.
#[test]
fn a_multi_output_instrument_in_a_soloed_group_is_heard_on_its_receiving_track() {
    let (mut s, src, rs) = scene();
    let (g, gb) = group(&mut s, "G", Route::Main);
    join(&mut s, src, g, gb);
    s.track_mut(g).unwrap().mixer.pan = vec![-1.0, 1.0];
    s.track_mut(src).unwrap().mixer.pan = vec![-1.0, 1.0];
    s.track_mut(rs[1]).unwrap().mixer.output = Route::Main;
    let x = dc(&mut s, "X", 0.25, Route::Main);
    let n = 2048;
    let want = play(&with(&s, |s| mute(s, &[x])), src, 256, n, &Seen::default());
    let receiver = expected(1, n);
    assert!(want.iter().zip(&receiver).all(|(w, r)| *w > *r), "the main output and the receiver both play");
    let got = play(&with(&s, |s| solo(s, &[g])), src, 256, n, &Seen::default());
    // Past the hand gates' ramp: a fresh plan starts every gate at its target, so from sample 0.
    assert_eq!(got, want, "G soloed: Drums through G and its receiver outside G");
}

/// Playback at buffer sizes 1, 97 and 512 equals the bounce bit for bit with the group soloed, and
/// a group solo pressed while playing is the soloed bounce once the 5 ms switch ramp has run.
#[test]
fn a_group_solo_is_identical_at_every_block_size_and_pressed_while_playing() {
    let (s, [g, _, _, x]) = band();
    let soloed = with(&s, |s| solo(s, &[g]));
    let printed = bounce(&soloed);
    same("the soloed bounce", &printed, &bounce(&with(&s, |s| mute(s, &[x]))));
    for size in [1usize, 97, 512] {
        let played = render_live(&soloed, 48_000, 1024, 0, crate::solo_tests::LEN, &[size], false);
        same(&format!("playback at {size}"), &played, &printed);
    }
    let mut rig = PlanRig::new(512);
    rig.eng.serial = true;
    rig.publish(&s);
    rig.render(0);
    // The last sample before the press, so the first gated sample's step is counted too.
    let before = rig.render(512)[0][511];
    rig.publish(&soloed);
    let mut got = vec![Vec::new(); 2];
    for b in 2..9 {
        for (o, r) in got.iter_mut().zip(rig.render(b * 512)) {
            o.extend(r);
        }
    }
    // The ramp: X falls from 0.25 by at most one 240th of it per sample (no step), the members stay.
    let step =
        std::iter::once(before).chain(got[0].iter().copied()).collect::<Vec<f32>>().windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    assert!(step <= 0.25 / 240.0 + 1e-6, "the switch ramps, it does not step: largest step {step}");
    // The ramp ends 240 samples into block 2; compare blocks 3 to 8.
    let tail = |x: &[Vec<f32>]| x.iter().map(|c| c[512..].to_vec()).collect::<Vec<_>>();
    let want: Vec<Vec<f32>> = printed.iter().map(|c| c[1024..1024 + 7 * 512].to_vec()).collect();
    same("after the group solo's ramp", &tail(&got), &tail(&want));
}

/// Membership solo and membership mute side by side (the maintainer's ruling of 2026-12-22): a group
/// soloed and muted at once is silent whole. Its Mute silences a member routed through it, that
/// member's independent send to an aux outside the group, and a member routed around the group.
#[test]
fn a_soloed_and_muted_group_silences_a_bypassing_member_and_an_independent_send() {
    let (mut s, [g, a, b, x]) = band();
    let (_, rb) = aux(&mut s, "Reverb", Route::Main);
    send(&mut s, a, 0, rb, false);
    s.track_mut(b).unwrap().mixer.output = Route::Main;
    let soloed = bounce(&with(&s, |s| solo(s, &[g])));
    let without_send = bounce(&with(&s, |s| {
        solo(s, &[g]);
        s.track_mut(a).unwrap().mixer.sends[0] = None;
    }));
    assert!(peak(&soloed) > peak(&without_send) + 0.1, "A's send plays under G's solo: {} against {}", peak(&soloed), peak(&without_send));
    let got = bounce(&with(&s, |s| {
        solo(s, &[g]);
        mute(s, &[g]);
    }));
    assert!(got.iter().flatten().all(|v| v.to_bits() == 0), "G soloed and muted: silence, got a peak of {}", peak(&got));
    let outside = bounce(&with(&s, |s| mute(s, &[a, b])));
    assert!(peak(&outside) > 0.15 && peak(&bounce(&with(&s, |s| mute(s, &[a, b, x])))) == 0.0, "X alone plays with A and B muted");
    same("G muted: X alone", &bounce(&with(&s, |s| mute(s, &[g]))), &outside);
}
