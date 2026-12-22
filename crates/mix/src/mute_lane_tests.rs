//! Mute automation and the Mute button have one effect (the maintainer's ruling of 2026-12-22, #818;
//! ADR 0058 decision 6): "Mute automation and manual Mute must produce the same effective state across
//! mix and hardware paths." The Mute lane of a group, and of a VCA on a track or on a group, silences
//! every track the button there silences. Each test compares a render bit for bit with the session
//! where every track it must reach carries the lane itself, so the ramp, its place and its block-size
//! independence are those of a track's own Mute lane, and at rest with the button's render.

#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::click_latency_tests::Delay;
use crate::fader_tests::{lane, render_parts};
use crate::solo_tests::{LEN, aux, bounce, dc, mute, peak, safe, same, send, solo, with};
use crate::tests::PlanRig;
use crate::vca_control_tests::{ducker, group, join, live_left, print_of, scene, vca};
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use transit_model::{AutomationMode, Insert};

type Points<'a> = &'a [(Samples, f32)];

/// Muted from sample 1000 to 2999.
const RIDE: [(Samples, f32); 3] = [(0, 0.0), (1000, 1.0), (3000, 0.0)];

/// Gives each of `ts` the Mute lane `points`.
fn ride(s: &mut Session, ts: &[TrackId], points: Points) {
    for t in ts {
        s.track_mut(*t).unwrap().automation.push(lane(AutoParam::Mute, points));
    }
}

fn part(x: &[Vec<f32>], from: usize, to: usize) -> Vec<Vec<f32>> {
    // Padded in front so `same` can quote sample 2000 of any part.
    x.iter().map(|c| std::iter::repeat_n(0.0, from).chain(c[from..to].iter().copied()).chain(std::iter::repeat_n(0.0, LEN - to)).collect()).collect()
}

/// `got` is `muted` while the lane [`RIDE`] is muted and at rest, and `open` outside it.
fn at_rest(what: &str, got: &[Vec<f32>], open: &[Vec<f32>], muted: &[Vec<f32>]) {
    for (from, to, want) in [(0, 1000, open), (1240, 3000, muted), (3240, LEN, open)] {
        same(&format!("{what}, samples {from} to {to}"), &part(got, from, to), &part(want, from, to));
    }
}

/// The group's lane reaches the member routed around it and that member's pre-fader send, as the
/// group's button does; the VCA's lane reaches every member of the group on it, and a track on it.
#[test]
fn a_group_or_vca_mute_lane_silences_what_the_button_silences() {
    let (s, [v, g, a, b, x, _]) = scene();
    let open = bounce(&s);
    for (what, on, reached) in [("G's lane", g, vec![a, b]), ("V's lane, V on G", v, vec![g, a, b])] {
        let got = bounce(&with(&s, |s| ride(s, &[on], &RIDE)));
        same(what, &got, &bounce(&with(&s, |s| ride(s, &[&[on][..], &reached].concat(), &RIDE))));
        at_rest(what, &got, &open, &bounce(&with(&s, |s| mute(s, &[on]))));
        assert!(peak(&part(&open, 1240, 3000)) > peak(&part(&got, 1240, 3000)) + 0.1, "{what} is heard");
    }
    // V on X alone: the track's own VCA.
    let s = with(&s, |s| {
        s.track_mut(g).unwrap().mixer.vca = None;
        s.track_mut(x).unwrap().mixer.vca = Some(v.0);
    });
    let got = bounce(&with(&s, |s| ride(s, &[v], &RIDE)));
    same("V's lane, V on X", &got, &bounce(&with(&s, |s| ride(s, &[v, x], &RIDE))));
    at_rest("V's lane, V on X", &got, &open, &bounce(&with(&s, |s| mute(s, &[v]))));
}

/// Nested groups: a lane on the outer group reaches the tracks two folders down, a lane on the inner
/// one only its own; the lanes around a track, its own and the buttons all count, each sample silent
/// while any of them is muted, with one ramp where one lane takes over from another.
#[test]
fn mute_lanes_combine_over_nested_groups_vcas_and_the_tracks_own() {
    let mut s = Session::default();
    let (outer, ob) = group(&mut s, "Outer", Route::Main);
    let (inner, ib) = group(&mut s, "Inner", Route::Bus(ob));
    s.track_mut(inner).unwrap().folder = Some(outer);
    let deep = dc(&mut s, "Deep", 0.5, Route::Main);
    join(&mut s, deep, inner, ib);
    s.track_mut(deep).unwrap().mixer.output = Route::Main;
    let shallow = dc(&mut s, "Shallow", 0.125, Route::Main);
    join(&mut s, shallow, outer, ob);
    let v = vca(&mut s, "V", &[inner]);
    let lanes = |set: &[(TrackId, Points)]| {
        bounce(&with(&s, |s| {
            for (t, points) in set {
                ride(s, &[*t], points);
            }
        }))
    };
    same("Outer's lane", &lanes(&[(outer, &RIDE)]), &lanes(&[(outer, &RIDE), (inner, &RIDE), (deep, &RIDE), (shallow, &RIDE)]));
    same("Inner's lane", &lanes(&[(inner, &RIDE)]), &lanes(&[(inner, &RIDE), (deep, &RIDE)]));
    // Outer 600 to 1500, V from 1500 to 2500, Deep's own 2400 to 3600: Deep is silent from 600 to 3599.
    let parts: [(TrackId, Points); 3] =
        [(outer, &[(600, 0.0), (600, 1.0), (1500, 0.0)]), (v, &[(0, 0.0), (1500, 1.0), (2500, 0.0)]), (deep, &[(0, 0.0), (2400, 1.0), (3600, 0.0)])];
    let whole: [(TrackId, Points); 3] = [(outer, parts[0].1), (deep, &[(0, 0.0), (600, 0.0), (600, 1.0), (3600, 0.0)]), (shallow, parts[0].1)];
    // Inner carries nothing (Deep goes around it), so only the tracks' own gates show.
    same("three lanes over Deep", &lanes(&parts), &lanes(&whole));
}

/// The lane is read in the member's own time: behind a plug-in that adds latency the member closes
/// where the group's lane says, as with a lane of its own; and a toggle inside a block, or shorter than
/// the ramp, plays the same at every block size and in the bounce.
#[test]
fn a_groups_lane_is_read_at_the_members_compensated_position_at_every_block_size() {
    let (s, [_, g, a, b, ..]) = scene();
    let blips = [(0, 0.0), (700, 1.0), (790, 0.0), (1111, 1.0), (1111, 0.0), (1500, 1.0), (2777, 0.0)];
    let one = with(&s, |s| ride(s, &[g], &blips));
    let each = with(&s, |s| ride(s, &[g, a, b], &blips));
    let want = bounce(&each);
    same("the bounce", &bounce(&one), &want);
    for size in [1usize, 97, 512, 1024] {
        same(&format!("playback at {size}"), &render_parts(&one, 1024, &[(0, LEN)], &[size]), &want);
    }
    let play = |s: &Session| {
        let s = with(s, |s| s.track_mut(b).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.delay")));
        let mut rig = PlanRig::new(512).fake(b, 0, Delay::new(Arc::new(AtomicUsize::new(300))));
        rig.eng.serial = true;
        rig.publish(&s);
        let mut out = vec![Vec::new(); 2];
        for k in 0..8 {
            for (o, x) in out.iter_mut().zip(rig.render(k * 512)) {
                o.extend(x);
            }
        }
        out
    };
    let (got, plain) = (play(&one), play(&s));
    assert!(plain[0][2300] > got[0][2300] + 0.05, "the lane is heard behind the latency: {} against {}", got[0][2300], plain[0][2300]);
    same("B behind 300 samples of latency", &got, &play(&each));
}

/// A lane rules only as it does on its own track: not with automation Off, not while its Mute is held
/// in Touch; and an inactive group or VCA passes no lane on, as it passes no button on.
#[test]
fn a_mute_lane_that_does_not_rule_reaches_no_member() {
    let (s, [v, g, ..]) = scene();
    let free = bounce(&s);
    for on in [g, v] {
        let lane_on = with(&s, |s| ride(s, &[on], &RIDE));
        assert!(peak(&part(&free, 1240, 3000)) > peak(&part(&bounce(&lane_on), 1240, 3000)) + 0.1, "the lane rules in Read");
        same("automation Off", &bounce(&with(&lane_on, |s| s.track_mut(on).unwrap().mixer.automation_mode = AutomationMode::Off)), &free);
        let held = with(&lane_on, |s| {
            let m = &mut s.track_mut(on).unwrap().mixer;
            m.automation_mode = AutomationMode::Touch;
            m.touched.push(AutoParam::Mute);
        });
        same("Mute held in Touch", &bounce(&held), &free);
        same(
            "V inactive",
            &bounce(&with(&lane_on, |s| s.track_mut(v).unwrap().inactive = true)),
            &if on == v { free.clone() } else { bounce(&lane_on) },
        );
        // G inactive: A, routed through it, has nowhere to play; B plays throughout.
        let off = |s: &mut Session| s.track_mut(g).unwrap().inactive = true;
        same("G inactive", &bounce(&with(&lane_on, off)), &bounce(&with(&s, off)));
    }
}

/// No Solo and no solo-safe opens a track while a group's or VCA's lane mutes it, as for the button.
#[test]
fn no_solo_or_solo_safe_opens_a_member_while_a_lane_mutes_it() {
    let (s, [v, g, a, b, x, _]) = scene();
    for on in [g, v] {
        for soloed in [a, b, g, v, x] {
            let set = |s: &mut Session| {
                solo(s, &[soloed]);
                safe(s, &[a, b, g]);
            };
            let got = bounce(&with(&s, |s| {
                set(s);
                ride(s, &[on], &RIDE);
            }));
            let pressed = bounce(&with(&s, |s| {
                set(s);
                mute(s, &[on]);
            }));
            at_rest(&format!("{soloed:?} soloed"), &got, &bounce(&with(&s, set)), &pressed);
        }
    }
}

/// A return inside a group with a lane is silent with it, whatever feeds it.
#[test]
fn a_return_inside_a_group_follows_the_groups_mute_lane() {
    let (mut s, [_, g, a, b, x, _]) = scene();
    let (r, rb) = aux(&mut s, "R", Route::Main);
    s.track_mut(r).unwrap().folder = Some(g);
    send(&mut s, x, 0, rb, false);
    same("G's lane", &bounce(&with(&s, |s| ride(s, &[g], &RIDE))), &bounce(&with(&s, |s| ride(s, &[g, a, b, r], &RIDE))));
}

/// A print (freeze, Commit, Bounce in Place) leaves out the Mute lanes that reach the track from the
/// groups around it, as it leaves out their buttons: they apply live to the printed audio. `P` is inside
/// `F`, goes around it, and is ducked by F's own sum (`K`, through F), so F runs in the print.
#[test]
fn a_print_inside_a_group_holds_the_track_under_the_groups_mute_lane() {
    let mut s = Session::default();
    let (f, fb) = group(&mut s, "F", Route::None);
    let k = dc(&mut s, "K", 0.5, Route::None);
    join(&mut s, k, f, fb);
    let p = dc(&mut s, "P", 0.5, Route::Main);
    let tr = s.track_mut(p).unwrap();
    tr.folder = Some(f);
    tr.mixer.pan = vec![-1.0];
    tr.mixer.inserts[0] = Some(ducker(f));
    let v = vca(&mut s, "V", &[f]);
    let want = live_left(&s);
    let plain = live_left(&with(&s, |s| mute(s, &[k])));
    assert!(want[0][2500] < plain[0][2500] - 0.01, "F's sum ducks P: {} against {}", want[0][2500], plain[0][2500]);
    same("no Mute", &print_of(&s, p), &want);
    for on in [f, v] {
        same("under a lane", &print_of(&with(&s, |s| ride(s, &[on], &RIDE)), p), &want);
        same("under the button", &print_of(&with(&s, |s| mute(s, &[on])), p), &want);
    }
    // A key that V's lane reaches without F keeps it: K on V itself is silent in the print where V says.
    let apart = with(&s, |s| {
        let key = s.track_mut(k).unwrap();
        key.folder = None;
        key.mixer.vca = Some(v.0);
        s.track_mut(p).unwrap().mixer.inserts[0] = Some(ducker(k));
    });
    let keyed = print_of(&with(&apart, |s| ride(s, &[k], &RIDE)), p);
    assert!(keyed[0][2500] > keyed[0][500] + 0.01, "the key's gap is heard: {} against {}", keyed[0][2500], keyed[0][500]);
    same("K on V, V's lane", &print_of(&with(&apart, |s| ride(s, &[v], &RIDE)), p), &keyed);
}
