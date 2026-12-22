//! Implied solo follows the whole downstream path of a soloed track (#658; ADR 0058 decision 6 as
//! amended 2026-12-10): every aux and routing folder its audio reaches by outputs and sends, at any
//! depth, is heard. Each test compares the soloed render with the same session unsoloed and the
//! tracks off the path muted by hand: at rest both gates are exactly 0 or 1, so the two must be equal
//! bit for bit. Mono sources play DC at distinct levels, so a lost or leaked contribution shows.

#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::send_tests::render_live;
use crate::tests::PlanRig;
use transit_audio_io::AudioBuffer;
use transit_model::{SendSlot, SourceAudio, SourceId};

pub(crate) const LEN: usize = 4800;

/// A mono audio track playing `level` for `LEN` samples, its output on `out`.
pub(crate) fn dc(s: &mut Session, name: &str, level: f32, out: Route) -> TrackId {
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
    let src = SourceId(7_000 + s.tracks.len() as u64);
    s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; LEN]] })));
    let c = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(c, name, src, 0, 0, LEN as i64));
    tr.mixer.output = out;
    t
}

/// A stereo aux reading a new stereo bus of its own, its output on `out`: the aux and its bus.
pub(crate) fn aux(s: &mut Session, name: &str, out: Route) -> (TrackId, BusId) {
    let b = s.add_bus(&format!("{name} In"), ChannelFormat::Stereo);
    let a = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some(name));
    let tr = s.track_mut(a).unwrap();
    tr.mixer.input = Route::Bus(b);
    tr.mixer.output = out;
    (a, b)
}

pub(crate) fn send(s: &mut Session, t: TrackId, slot: usize, to: BusId, pre_fader: bool) {
    let mut snd = SendSlot::new(Route::Bus(to));
    snd.level_db = 0.0;
    snd.pre_fader = pre_fader;
    s.track_mut(t).unwrap().mixer.sends[slot] = Some(snd);
}

pub(crate) fn with(s: &Session, f: impl FnOnce(&mut Session)) -> Session {
    let mut s = s.clone();
    f(&mut s);
    s
}

pub(crate) fn solo(s: &mut Session, ts: &[TrackId]) {
    for t in ts {
        s.track_mut(*t).unwrap().mixer.solo = true;
    }
}

pub(crate) fn mute(s: &mut Session, ts: &[TrackId]) {
    for t in ts {
        s.track_mut(*t).unwrap().mixer.mute = true;
    }
}

pub(crate) fn safe(s: &mut Session, ts: &[TrackId]) {
    for t in ts {
        s.track_mut(*t).unwrap().mixer.solo_safe = true;
    }
}

/// The offline bounce of the main mix over the clips.
pub(crate) fn bounce(s: &Session) -> Vec<Vec<f32>> {
    render_range(s, Range::new(0, LEN as i64), 512)
}

pub(crate) fn peak(x: &[Vec<f32>]) -> f32 {
    x.iter().flatten().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// `got` equals `want` bit for bit; the message names the first sample that differs and both values.
pub(crate) fn same(what: &str, got: &[Vec<f32>], want: &[Vec<f32>]) {
    assert_eq!(got.len(), want.len(), "{what}: channels");
    for (c, (g, w)) in got.iter().zip(want).enumerate() {
        assert_eq!(g.len(), w.len(), "{what}: channel {c} length");
        if let Some(n) = g.iter().zip(w).position(|(a, b)| a.to_bits() != b.to_bits()) {
            panic!("{what}: channel {c} sample {n}: got {}, want {} (sample 2000: got {:?}, want {:?})", g[n], w[n], g.get(2000), w.get(2000));
        }
    }
}

/// `A → Aux 1 → Aux 2 → main` by outputs, and an unrelated `X → main`.
fn chain_by_outputs() -> (Session, [TrackId; 4]) {
    let mut s = Session::default();
    let (a2, b2) = aux(&mut s, "Aux 2", Route::Main);
    let (a1, b1) = aux(&mut s, "Aux 1", Route::Bus(b2));
    let a = dc(&mut s, "A", 0.5, Route::Bus(b1));
    let x = dc(&mut s, "X", 0.25, Route::Main);
    (s, [a, a1, a2, x])
}

#[test]
fn a_track_soloed_through_two_auxes_in_series_by_outputs_is_heard_at_the_main_mix() {
    let (s, [a, _, _, x]) = chain_by_outputs();
    let want = bounce(&with(&s, |s| mute(s, &[x])));
    assert!(peak(&want) > 0.1, "the chain carries A to the main mix: {}", peak(&want));
    same("A soloed through two auxes by outputs", &bounce(&with(&s, |s| solo(s, &[a]))), &want);
}

/// `A` sends post-fader to Aux 1's bus (its output goes nowhere); Aux 1 sends pre-fader to Aux 2's
/// bus (its output goes nowhere); Aux 2 into the main mix.
#[test]
fn a_track_soloed_through_two_auxes_in_series_by_sends_is_heard_at_the_main_mix() {
    let mut s = Session::default();
    let (_, b2) = aux(&mut s, "Aux 2", Route::Main);
    let (a1, b1) = aux(&mut s, "Aux 1", Route::None);
    send(&mut s, a1, 0, b2, true);
    let a = dc(&mut s, "A", 0.5, Route::None);
    send(&mut s, a, 0, b1, false);
    let x = dc(&mut s, "X", 0.25, Route::Main);
    let want = bounce(&with(&s, |s| mute(s, &[x])));
    assert!(peak(&want) > 0.1, "the sends carry A to the main mix: {}", peak(&want));
    same("A soloed through two auxes by sends", &bounce(&with(&s, |s| solo(s, &[a]))), &want);
}

#[test]
fn a_track_soloed_through_three_auxes_in_series_is_heard_at_the_main_mix() {
    let mut s = Session::default();
    let (_, b3) = aux(&mut s, "Aux 3", Route::Main);
    let (_, b2) = aux(&mut s, "Aux 2", Route::Bus(b3));
    let (_, b1) = aux(&mut s, "Aux 1", Route::Bus(b2));
    let a = dc(&mut s, "A", 0.5, Route::Bus(b1));
    let x = dc(&mut s, "X", 0.25, Route::Main);
    let want = bounce(&with(&s, |s| mute(s, &[x])));
    assert!(peak(&want) > 0.1);
    same("A soloed through three auxes", &bounce(&with(&s, |s| solo(s, &[a]))), &want);
}

/// `A → main` with a post-fader send to a reverb aux whose output feeds a group bus read by a
/// Group aux; `Y` also writes the group bus; `X → main`.
fn reverb_into_a_bus() -> (Session, [TrackId; 3]) {
    let mut s = Session::default();
    let (_, gb) = aux(&mut s, "Group", Route::Main);
    let (_, rb) = aux(&mut s, "Reverb", Route::Bus(gb));
    let a = dc(&mut s, "A", 0.5, Route::Main);
    send(&mut s, a, 0, rb, false);
    let y = dc(&mut s, "Y", 0.125, Route::Bus(gb));
    let x = dc(&mut s, "X", 0.25, Route::Main);
    (s, [a, y, x])
}

#[test]
fn a_soloed_tracks_send_to_a_reverb_that_feeds_a_bus_is_heard_and_the_buss_other_source_is_not() {
    let (s, [a, y, x]) = reverb_into_a_bus();
    let want = bounce(&with(&s, |s| mute(s, &[y, x])));
    let dry = bounce(&with(&s, |s| {
        mute(s, &[y, x]);
        s.track_mut(a).unwrap().mixer.sends[0] = None;
    }));
    assert!(peak(&want) > peak(&dry) + 0.1, "the reverb path adds to the dry signal: {} against {}", peak(&want), peak(&dry));
    same("A soloed with its reverb through the group bus", &bounce(&with(&s, |s| solo(s, &[a]))), &want);
}

#[test]
fn two_soloed_tracks_sharing_a_bus_are_both_heard_through_the_chain() {
    let (mut s, [a, _, _, x]) = chain_by_outputs();
    let b1 = s.track(a).unwrap().mixer.output.clone();
    let c = dc(&mut s, "C", 0.125, b1);
    let want = bounce(&with(&s, |s| mute(s, &[x])));
    same("A and C soloed", &bounce(&with(&s, |s| solo(s, &[a, c]))), &want);
    // C shares the path but is not soloed: it is soloed out at its own fader, the auxes stay heard.
    let want = bounce(&with(&s, |s| mute(s, &[x, c])));
    same("A soloed, C on the same bus", &bounce(&with(&s, |s| solo(s, &[a]))), &want);
}

/// Each member of a soloed group carries its own explicit solo (the command sets it on every member,
/// `engine/src/cmd/mix.rs`), so each member's whole path is heard: two members in separate chains.
#[test]
fn every_member_of_a_soloed_group_is_heard_through_its_own_chain() {
    let (mut s, [a, _, _, x]) = chain_by_outputs();
    let (_, d2) = aux(&mut s, "Aux 4", Route::Main);
    let (_, d1) = aux(&mut s, "Aux 3", Route::Bus(d2));
    let c = dc(&mut s, "C", 0.125, Route::Bus(d1));
    let want = bounce(&with(&s, |s| mute(s, &[x])));
    same("group of A and C soloed", &bounce(&with(&s, |s| solo(s, &[a, c]))), &want);
}

/// What the record says of a soloed aux, unchanged: its sources are soloed out (implied solo runs
/// downstream only), and its downstream path is heard.
#[test]
fn a_soloed_aux_solos_its_downstream_path_and_not_its_sources() {
    let (mut s, [a, a1, _, x]) = chain_by_outputs();
    let b2 = s.track(a1).unwrap().mixer.output.clone();
    let y = dc(&mut s, "Y", 0.125, b2);
    let soloed = bounce(&with(&s, |s| solo(s, &[a1])));
    assert!(soloed.iter().flatten().all(|v| v.to_bits() == 0), "A, X and Y are soloed out: {}", peak(&soloed));
    // A solo-safe source plays through the soloed aux and on through Aux 2, which the soloed aux implies.
    let want = bounce(&with(&s, |s| mute(s, &[x, y])));
    same(
        "Aux 1 soloed, A solo-safe",
        &bounce(&with(&s, |s| {
            solo(s, &[a1]);
            safe(s, &[a]);
        })),
        &want,
    );
}

/// Solo-safe at each position of the chain while an unrelated track is soloed (the maintainer's ruling
/// of 2026-12-22: solo-safe protects against solo exclusion): a solo-safe track is heard, so the
/// strips its output runs through stay open for it; a solo-safe aux opens none of its sources, so
/// with A not safe the chain carries nothing. While A itself is soloed, a safe aux changes nothing.
#[test]
fn solo_safe_at_each_position_keeps_that_tracks_output_path_open_and_no_source() {
    let (s, [a, a1, a2, x]) = chain_by_outputs();
    let chain_lost = bounce(&with(&s, |s| mute(s, &[a])));
    assert!(peak(&chain_lost) > 0.1, "X plays");
    for (what, safes) in [("none", vec![]), ("Aux 1", vec![a1]), ("Aux 2", vec![a2]), ("Aux 1 and Aux 2", vec![a1, a2])] {
        let got = bounce(&with(&s, |s| {
            solo(s, &[x]);
            safe(s, &safes);
        }));
        same(&format!("X soloed, {what} solo-safe"), &got, &chain_lost);
    }
    for (what, safes) in [("A", vec![a]), ("A and Aux 1", vec![a, a1]), ("the whole chain", vec![a, a1, a2])] {
        let got = bounce(&with(&s, |s| {
            solo(s, &[x]);
            safe(s, &safes);
        }));
        same(&format!("X soloed, {what} solo-safe"), &got, &bounce(&s));
    }
    let want = bounce(&with(&s, |s| mute(s, &[x])));
    for (what, safes) in [("Aux 1", vec![a1]), ("Aux 2", vec![a2])] {
        let got = bounce(&with(&s, |s| {
            solo(s, &[a]);
            safe(s, &safes);
        }));
        same(&format!("A soloed, {what} solo-safe"), &got, &want);
    }
}

/// Mute beats solo where the record says so: implied solo does not open a muted aux.
#[test]
fn a_muted_aux_on_the_path_stays_muted_under_solo() {
    let (s, [a, _, a2, _]) = chain_by_outputs();
    let muted = with(&s, |s| mute(s, &[a2]));
    let got = bounce(&with(&muted, |s| solo(s, &[a])));
    assert!(got.iter().flatten().all(|v| v.to_bits() == 0), "Aux 2 muted, X soloed out: {}", peak(&got));
}

/// An inactive aux renders nothing, so the path ends there; an inactive soloed track solos nothing.
#[test]
fn an_inactive_track_ends_the_path_and_an_inactive_solo_solos_nothing() {
    let (s, [a, a1, _, _]) = chain_by_outputs();
    let off = with(&s, |s| s.track_mut(a1).unwrap().inactive = true);
    let got = bounce(&with(&off, |s| solo(s, &[a])));
    assert!(got.iter().flatten().all(|v| v.to_bits() == 0), "{}", peak(&got));
    let gone = with(&s, |s| s.track_mut(a).unwrap().inactive = true);
    same("an inactive soloed track", &bounce(&with(&gone, |s| solo(s, &[a]))), &bounce(&gone));
}

/// A session loaded with a routing loop between the auxes (an older file): Aux 2 sends back into
/// Aux 1's bus. Aux 1 is the loop's first track, so the render drops that send, and so does the
/// path; solo still reaches the main mix through the rest.
#[test]
fn a_loaded_routing_loop_ends_the_walk_at_the_dropped_edge() {
    let mut s = Session::default();
    let (a1, b1) = aux(&mut s, "Aux 1", Route::None);
    let (a2, b2) = aux(&mut s, "Aux 2", Route::Main);
    s.track_mut(a1).unwrap().mixer.output = Route::Bus(b2);
    send(&mut s, a2, 0, b1, false);
    let a = dc(&mut s, "A", 0.5, Route::Bus(b1));
    let x = dc(&mut s, "X", 0.25, Route::Main);
    assert!(s.route_graph().find_cycle().is_some(), "Aux 2 feeds Aux 1 back");
    let want = bounce(&with(&s, |s| mute(s, &[x])));
    assert!(peak(&want) > 0.1, "A reaches the main mix: {}", peak(&want));
    same("A soloed in a looped session", &bounce(&with(&s, |s| solo(s, &[a]))), &want);
}

/// Playback at buffer sizes 1, 32, 97, 512 and 1024 equals the bounce bit for bit, soloed through
/// the reverb, the group bus and the two-aux chain at once.
#[test]
fn implied_solo_is_identical_at_every_block_size_and_the_bounce_equals_playback() {
    let (mut s, [a, y, x]) = reverb_into_a_bus();
    let (_, c2) = aux(&mut s, "Aux 2", Route::Main);
    let (_, c1) = aux(&mut s, "Aux 1", Route::Bus(c2));
    send(&mut s, a, 1, c1, true);
    solo(&mut s, &[a]);
    let printed = bounce(&s);
    same(
        "the soloed bounce",
        &printed,
        &bounce(&with(&s, |s| {
            s.track_mut(a).unwrap().mixer.solo = false;
            mute(s, &[y, x]);
        })),
    );
    for size in [1usize, 32, 97, 512, 1024] {
        let played = render_live(&s, 48_000, 1024, 0, LEN, &[size], false);
        same(&format!("playback at {size}"), &played, &printed);
    }
}

/// A solo pressed while playing reaches the second aux: the plan the press publishes carries the
/// path, and once the 5 ms switch ramp has run the output is the soloed bounce's.
#[test]
fn a_solo_pressed_while_playing_is_heard_through_the_second_aux() {
    let (s, [a, _, _, _]) = chain_by_outputs();
    let soloed = with(&s, |s| solo(s, &[a]));
    let want = bounce(&soloed);
    let mut rig = PlanRig::new(512);
    rig.eng.serial = true;
    rig.publish(&s);
    for b in 0..2 {
        rig.render(b * 512);
    }
    rig.publish(&soloed);
    let mut got = vec![Vec::new(); 2];
    for b in 2..9 {
        for (g, o) in got.iter_mut().zip(rig.render(b * 512)) {
            g.extend(o);
        }
    }
    // The ramp ends 240 samples into block 2; compare blocks 3 to 8.
    let tail = |x: &[Vec<f32>]| x.iter().map(|c| c[512..].to_vec()).collect::<Vec<_>>();
    let want: Vec<Vec<f32>> = want.iter().map(|c| c[1024..1024 + 7 * 512].to_vec()).collect();
    same("after the solo's ramp", &tail(&got), &tail(&want));
}
