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
use transit_audio_io::AudioBuffer;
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
        // Heard live: a bounce holds no control (decision 15), so the lane rules there.
        let play = |s: &Session| render_parts(s, 1024, &[(0, LEN)], &[512]);
        same("Mute held in Touch", &play(&held), &play(&s));
        same("Mute held in Touch, bounced", &bounce(&held), &bounce(&lane_on));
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
/// `F`, goes around it, and is ducked by `K`, inside F too, so F runs in the print.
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
    tr.mixer.inserts[0] = Some(ducker(k));
    let v = vca(&mut s, "V", &[f]);
    let want = live_left(&s);
    let plain = live_left(&with(&s, |s| mute(s, &[k])));
    assert!(want[0][2500] < plain[0][2500] - 0.01, "K ducks P: {} against {}", want[0][2500], plain[0][2500]);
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
    });
    let keyed = print_of(&with(&apart, |s| ride(s, &[k], &RIDE)), p);
    assert!(keyed[0][2500] > keyed[0][500] + 0.01, "the key's gap is heard: {} against {}", keyed[0][2500], keyed[0][500]);
    same("K on V, V's lane", &print_of(&with(&apart, |s| ride(s, &[v], &RIDE)), p), &keyed);
}

/// Three blocks of 512 samples, each of its own plan: `muted`, `open`, `muted`; the left channel.
fn swapped(muted: &Session, open: &Session) -> Vec<f32> {
    let mut rig = PlanRig::new(512);
    rig.eng.serial = true;
    let mut out = Vec::new();
    for (k, s) in [muted, open, muted].into_iter().enumerate() {
        rig.publish(s);
        out.extend(rig.render(k as i64 * 512).swap_remove(0));
    }
    out
}

/// A plan in which a Mute lane no longer applies, or applies again, moves the gate over the switch ramp
/// as the button does, never in one sample: the lane's group or VCA deactivated, its automation switched
/// Off, its Mute held in Touch, the lane deleted. For a group's lane, its VCA's and the track's own, in
/// the track's output and in its pre-fader send, whose own Mute lane does the same.
#[test]
fn a_mute_lane_that_stops_or_starts_applying_while_playing_ramps_as_the_button_does() {
    let (s, [v, g, a, b, _, q]) = scene();
    let output = with(&s, |s| {
        s.track_mut(a).unwrap().playlist_mut().unwrap().clips.clear();
        s.track_mut(b).unwrap().mixer.sends[0] = None;
        mute(s, &[q]);
    });
    let sent = with(&s, |s| {
        s.track_mut(a).unwrap().playlist_mut().unwrap().clips.clear();
        s.track_mut(b).unwrap().mixer.output = Route::None;
    });
    type Edit = fn(&mut Track);
    let ways: [(&str, Edit); 4] = [
        ("inactive", |t| t.inactive = true),
        ("automation Off", |t| t.mixer.automation_mode = AutomationMode::Off),
        ("held in Touch", |t| {
            t.mixer.automation_mode = AutomationMode::Touch;
            t.mixer.touched.push(AutoParam::Mute);
        }),
        ("the lane deleted", |t| t.automation.clear()),
    ];
    let near = |what: &str, got: &[f32], want: &[f32]| {
        for (n, (x, y)) in got.iter().zip(want).enumerate() {
            assert!((x - y).abs() < 1e-6, "{what}, sample {n}: {x}, the button gives {y}");
        }
    };
    for (path, s) in [("the output", &output), ("the pre-fader send", &sent)] {
        let button = swapped(&with(s, |s| mute(s, &[b])), s);
        assert!(button[1000] > button[500] + 0.05 && button[1000] > button[1500] + 0.05, "{path}: B is heard between");
        for on in [g, v, b] {
            for (way, set) in ways.iter().filter(|(way, _)| on != b || *way != "inactive") {
                let muted = with(s, |s| ride(s, &[on], &[(0, 1.0)]));
                let open = with(&muted, |s| set(s.track_mut(on).unwrap()));
                near(&format!("{path}, {on:?} {way}"), &swapped(&muted, &open), &button);
            }
        }
    }
    let own = with(&sent, |s| s.track_mut(b).unwrap().automation.push(lane(AutoParam::SendMute(0), &[(0, 1.0)])));
    let button = swapped(&with(&sent, |s| s.track_mut(b).unwrap().mixer.sends[0].as_mut().unwrap().mute = true), &sent);
    near("the send's own lane deleted", &swapped(&own, &sent), &button);
}

/// The Mute handed from the lane to the button in one edit, and back, leaves the track silent throughout.
#[test]
fn a_mute_handed_between_the_lane_and_the_button_lets_nothing_through() {
    let (s, [_, g, a, b, x, _]) = scene();
    let s = with(&s, |s| mute(s, &[x]));
    for on in [g, b] {
        // B alone.
        let s = with(&s, |s| s.track_mut(a).unwrap().playlist_mut().unwrap().clips.clear());
        let lane = with(&s, |s| ride(s, &[on], &[(0, 1.0)]));
        let button = with(&s, |s| mute(s, &[on]));
        for (what, first, second) in [("lane to button", &lane, &button), ("button to lane", &button, &lane)] {
            let got = swapped(first, second);
            assert!(got.iter().all(|x| x.to_bits() == 0), "{on:?}, {what}: silence, got {}", peak(std::slice::from_ref(&got)));
        }
    }
}

/// The block sizes the handoff tests render at: the result is one, bit for bit.
const SIZES: [usize; 4] = [64, 97, 512, 1];

/// B's delay in the tests with latency.
const LATENCY: usize = 4_096;

/// One thing done before the sample it is given with.
enum Act<'a> {
    Publish(&'a Session),
    Locate(Samples),
}

/// Renders `total` samples from 0 in blocks of `size`, cut where an act is due (`acts` in order, the
/// first at 0 a publish), B's first insert a delay of [`LATENCY`] samples when the session has one there;
/// the main mix.
fn acted(b: TrackId, size: usize, total: usize, acts: &[(usize, Act<'_>)]) -> Vec<Vec<f32>> {
    let mut rig = PlanRig::new(512).fake(b, 0, Delay::new(Arc::new(AtomicUsize::new(LATENCY))));
    rig.eng.serial = true;
    let mut buf = vec![vec![0.0f32; 512]; 2];
    let mut out = vec![Vec::new(); 2];
    let (mut done, mut pos, mut next) = (0usize, 0 as Samples, 0usize);
    while done < total {
        while let Some((_, act)) = acts.get(next).filter(|(at, _)| *at == done) {
            match act {
                Act::Publish(s) => rig.publish(s),
                Act::Locate(to) => pos = *to,
            }
            next += 1;
        }
        let due = acts.get(next).map_or(total, |(at, _)| *at).min(total);
        let n = size.min(due - done);
        rig.eng.render_active(pos, n, &mut buf);
        for (o, x) in out.iter_mut().zip(&buf) {
            o.extend_from_slice(&x[..n]);
        }
        done += n;
        pos += n as Samples;
    }
    out
}

/// [`acted`] at every block size of [`SIZES`], which must agree bit for bit; the left channel.
fn at_every_size(what: &str, b: TrackId, total: usize, acts: &[(usize, Act<'_>)]) -> Vec<f32> {
    let mut first: Option<Vec<Vec<f32>>> = None;
    for size in SIZES {
        let got = acted(b, size, total, acts);
        let want = first.get_or_insert_with(|| got.clone());
        same(&format!("{what}, blocks of {size} against {}", SIZES[0]), &got, want);
    }
    first.unwrap().swap_remove(0)
}

/// Silent from `from` to `to`.
fn hushed(what: &str, x: &[f32], from: usize, to: usize) {
    if let Some(n) = x[from..to].iter().position(|v| v.to_bits() != 0) {
        let peak = x[from..to].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        panic!("{what}: sample {} lets {} through, {peak} at most", from + n, x[from + n]);
    }
}

/// B alone, heard through its output only, and through its pre-fader send only.
fn alone() -> ([(&'static str, Session); 2], [TrackId; 6]) {
    let (s, ts) = scene();
    let [_, _, a, b, x, q] = ts;
    // One long clip: the scene's ends at 4,800 samples, inside the latency.
    let s = with(&s, |s| {
        let src = transit_model::SourceId(8_818);
        s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.125; 20_000]] })));
        let c = s.new_clip_id();
        let clips = &mut s.track_mut(b).unwrap().playlist_mut().unwrap().clips;
        clips.clear();
        clips.push(transit_model::Clip::audio(c, "long", src, 0, 0, 20_000));
        s.track_mut(a).unwrap().playlist_mut().unwrap().clips.clear();
        mute(s, &[x]);
    });
    let output = with(&s, |s| {
        s.track_mut(b).unwrap().mixer.sends[0] = None;
        mute(s, &[q]);
    });
    let sent = with(&s, |s| s.track_mut(b).unwrap().mixer.output = Route::None);
    ([("the output", output), ("the pre-fader send", sent)], ts)
}

fn delayed(s: &Session, b: TrackId) -> Session {
    with(s, |s| s.track_mut(b).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.delay")))
}

/// A lane that closes shortly before the edit that hands its Mute to the button: behind a plug-in's
/// latency the fader still reads the lane open there, while the pre-fader send already reads it closed.
/// Nothing the send had silenced comes back; the fader only closes.
#[test]
fn a_lane_handed_to_the_button_inside_the_latency_reopens_nothing() {
    let (paths, [_, g, _, b, ..]) = alone();
    let closes = 9_000;
    for (path, s) in &paths {
        let s = delayed(s, b);
        for on in [g, b] {
            let lane = with(&s, |s| ride(s, &[on], &[(0, 0.0), (closes, 1.0)]));
            let button = with(&s, |s| mute(s, &[on]));
            for after in [240usize, 1_000, 4_000] {
                let edit = closes as usize + after;
                let what = format!("{path}, {on:?}, the edit {after} samples after the breakpoint");
                let got = at_every_size(&what, b, edit + 1_024, &[(0, Act::Publish(&lane)), (edit, Act::Publish(&button))]);
                assert!(got[8_000] > 0.05, "{what}: B is heard before");
                if *path == "the output" {
                    assert!(got[edit - 1..].windows(2).all(|w| w[1] <= w[0]), "{what}: the fader only closes");
                    hushed(&what, &got, edit + 239, edit + 1_024);
                } else {
                    hushed(&what, &got, edit, edit + 1_024);
                }
            }
        }
    }
}

/// The Mute handed from the button to a lane that closed just before the edit, or closes at it, lets
/// nothing through, for the track's Mute, a group's and the send's own, with and without latency.
#[test]
fn the_button_handed_to_a_lane_that_just_closed_lets_nothing_through() {
    let (paths, [_, g, _, b, ..]) = alone();
    let edit = 9_000usize;
    for (path, s) in &paths {
        for latent in [false, true] {
            // Behind the latency the fader reads the audio from before the breakpoint, which the lane plays.
            if latent && *path == "the output" {
                continue;
            }
            let s = if latent { delayed(s, b) } else { s.clone() };
            for before in [0, 1, 10, 120, 239, 240, 500] {
                let points = [(0, 0.0), (edit as Samples - before, 1.0)];
                for on in [g, b] {
                    let what = format!("{path}, {on:?}, latent {latent}, the lane closed {before} samples before the edit");
                    let button = with(&s, |s| mute(s, &[on]));
                    let lane = with(&s, |s| ride(s, &[on], &points));
                    let got = at_every_size(&what, b, edit + 1_024, &[(0, Act::Publish(&button)), (edit, Act::Publish(&lane))]);
                    hushed(&what, &got, 0, edit + 1_024);
                }
                if *path == "the pre-fader send" {
                    let what = format!("the send's own Mute, latent {latent}, the lane closed {before} samples before the edit");
                    let button = with(&s, |s| s.track_mut(b).unwrap().mixer.sends[0].as_mut().unwrap().mute = true);
                    let lane = with(&s, |s| s.track_mut(b).unwrap().automation.push(lane(AutoParam::SendMute(0), &points)));
                    let got = at_every_size(&what, b, edit + 1_024, &[(0, Act::Publish(&button)), (edit, Act::Publish(&lane))]);
                    hushed(&what, &got, 0, edit + 1_024);
                    let got = at_every_size(&what, b, edit + 1_024, &[(0, Act::Publish(&lane)), (edit, Act::Publish(&button))]);
                    if before >= 240 {
                        hushed(&format!("{what}, back"), &got, edit, edit + 1_024);
                    } else {
                        assert!(got[edit - 1..].windows(2).all(|w| w[1] <= w[0]), "{what}, back: only closes");
                    }
                }
            }
        }
    }
}

/// A pre-fader send has two gates, the track's and its own. The Mute handed from one to the other in one
/// edit, button or lane, lets nothing through either, and a send made pre-fader in the edit that hands
/// the lane to the button starts as silent as the track was.
#[test]
fn a_mute_handed_between_the_track_and_its_send_lets_nothing_through() {
    let ([_, (_, s)], [_, _, _, b, ..]) = alone();
    let edit = 2_000usize;
    let closed = [(0, 1.0)];
    let track = [with(&s, |s| mute(s, &[b])), with(&s, |s| ride(s, &[b], &closed))];
    let own = [
        with(&s, |s| s.track_mut(b).unwrap().mixer.sends[0].as_mut().unwrap().mute = true),
        with(&s, |s| s.track_mut(b).unwrap().automation.push(lane(AutoParam::SendMute(0), &closed))),
    ];
    for (i, t) in track.iter().enumerate() {
        for (j, o) in own.iter().enumerate() {
            for (way, first, second) in [("track to send", t, o), ("send to track", o, t)] {
                let what = format!("{way}, track by {}, send by {}", ["button", "lane"][i], ["button", "lane"][j]);
                // Then opened: it plays again.
                let acts = [(0, Act::Publish(first)), (edit, Act::Publish(second)), (3_000, Act::Publish(&s))];
                let got = at_every_size(&what, b, 4_000, &acts);
                hushed(&what, &got, 0, 3_000);
                assert!(got[3_100] > 0.01 && got[3_999] > 0.05, "{what}: open again");
            }
        }
    }
    let post = with(&track[1], |s| s.track_mut(b).unwrap().mixer.sends[0].as_mut().unwrap().pre_fader = false);
    let got = at_every_size("made pre-fader", b, 3_000, &[(0, Act::Publish(&post)), (edit, Act::Publish(&track[0]))]);
    hushed("made pre-fader", &got, 0, 3_000);
}

/// A plan that takes a Mute lane away, or brings it back, renders the same at every block size, as the
/// button does; and an edit back halfway turns the gate around where it stands.
#[test]
fn a_mute_lane_taken_away_and_brought_back_plays_the_same_at_every_block_size() {
    let (paths, [_, g, _, b, ..]) = alone();
    for (path, s) in &paths {
        let button = with(s, |s| mute(s, &[g]));
        let lane = with(s, |s| ride(s, &[g], &[(0, 1.0)]));
        for back in [1_120usize, 1_700] {
            let play = |what: &str, shut: &Session| {
                let what = format!("{path}, {what}, closed again at {back}");
                at_every_size(&what, b, 2_400, &[(0, Act::Publish(shut)), (1_000, Act::Publish(s)), (back, Act::Publish(shut))])
            };
            let got = play("the lane", &lane);
            assert!(got[1_100] > 0.01 && got[2_399] == 0.0, "{path}: opens, then closes");
            same(&format!("{path}, closed again at {back}: as the button"), &[got], &[play("the button", &button)]);
        }
    }
}

/// A Locate or a loop wrap while the gate moves plays the new position's audio at the moving gain for the
/// rest of the move, as it does while the button's Mute moves: here the gate opens over a constant, so
/// the jump leaves no mark at all, with and without a lane that rules at both places.
#[test]
fn a_locate_or_a_loop_wrap_while_the_gate_moves_goes_on_with_the_move() {
    let (paths, [_, g, _, b, ..]) = alone();
    for (path, s) in &paths {
        let lane = with(s, |s| ride(s, &[g], &[(0, 1.0)]));
        // Another lane in its place: open around both positions, closed between.
        let other = with(s, |s| ride(s, &[g], &[(0, 0.0), (3_000, 1.0), (5_000, 0.0)]));
        for open in [s, &other] {
            let straight = at_every_size(path, b, 2_100, &[(0, Act::Publish(&lane)), (1_000, Act::Publish(open))]);
            assert!(straight[1_100] > 0.01 && straight[1_100] < straight[1_999] - 0.01, "{path}: halfway open at the jump");
            // Forward past the closed part (a Locate), and back (a loop wrap).
            for to in [8_000, 300] {
                let acts = [(0, Act::Publish(&lane)), (1_000, Act::Publish(open)), (1_100, Act::Locate(to))];
                let got = at_every_size(&format!("{path}, to {to}"), b, 2_100, &acts);
                same(&format!("{path}, to {to}"), &[got], std::slice::from_ref(&straight));
            }
        }
        // Into the closed part: the move turns around from where it stands and closes.
        let acts = [(0, Act::Publish(&lane)), (1_000, Act::Publish(&other)), (1_100, Act::Locate(4_000))];
        let got = at_every_size(&format!("{path}, into the closed part"), b, 2_100, &acts);
        assert!(got[1_100] > 0.0 && got[1_100..1_200].windows(2).all(|w| w[1] <= w[0]), "{path}: closes from where it stood");
        hushed(path, &got, 1_200, 2_100);
    }
}
