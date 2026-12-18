//! The placement-mapping break (a stage offset change during a pass cuts the run where the stage's
//! source ordinals stop continuing, beside ADR 0058 P.8's material jumps), on the unshifted walk: a
//! track named again after a gap keeps no stale last read; a change that returns the stage's reads
//! to the lead-in still ends the old run; a break landing exactly on the floor starts one run, not
//! two; the End carries the old run's evidence.
#![allow(clippy::unwrap_used)]

use super::stamp_rig::Rig;
use super::*;
use std::sync::atomic::Ordering as O;

/// The cuts of a stream: kind, source ordinal, lead-in.
fn cuts(v: &[WriteStamp]) -> Vec<(StampKind, i64, bool)> {
    v.iter().filter(|x| matches!(x.kind, StampKind::End | StampKind::Start)).map(|x| (x.kind, x.ordinal.get(), x.lead_in)).collect()
}

/// A stage offset change during a pass cuts the run where the stage's source ordinals stop
/// continuing, for a still hand. At render 32,768, 960 to 1,200 reads 240 samples again: End at the
/// last read under the old offset (source 31,807), Start at the first under the new (31,568); 1,200
/// to 960 skips 240: End at 31,567, Start at 31,808. Both reads are real; nothing between them is
/// attributed to the hand.
/// Negative control: no break (the read before the block recomputed under the new offset, A1's walk
/// before this change): no cut.
#[test]
fn a_stage_offset_change_breaks_the_run() {
    for (from, to) in [(960usize, 1_200usize), (1_200, 960)] {
        let mut r = Rig::new(from);
        r.run_to(20_480);
        r.step();
        r.run_to(32_768);
        r.drain();
        r.latency.store(to, O::Relaxed);
        r.run_to(34_816);
        let got = r.drain();
        let (f, n) = (from as i64, to as i64);
        assert_eq!(cuts(&got), vec![(StampKind::End, 32_768 - f - 1, false), (StampKind::Start, 32_768 - n, false)], "{from} to {to}");
    }
}

/// A track whose lanes stop being named (render ordinals 1,024 to 2,047) and are named again resumes
/// with no cut, whether it is an audio track (its stage 960 behind), the master or a VCA: nothing it
/// read before the gap is its last read after it, so no End of the old read and no Start are
/// reported after the gap.
/// Two guards keep it: an unnamed track keeps no last read, and the break needs the render to go on
/// from the last read's block. Negative control (both removed together: the Master or VCA entry
/// keeping its last read while unnamed, and the break's `next` check; either alone keeps the test
/// green): End at 1,023 and Start at 2,048.
#[test]
fn a_track_named_again_after_a_gap_resumes_without_a_stale_cut() {
    let mut r = Rig::new(960);
    if r.s.tracks.iter().all(|t| t.kind != TrackKind::Master) {
        r.s.add_track(TrackKind::Master, transit_model::ChannelFormat::Stereo, None);
    }
    r.s.add_track(TrackKind::Vca, transit_model::ChannelFormat::Stereo, None);
    let ids: Vec<TrackId> = r.s.tracks.iter().filter(|t| t.id == r.t || matches!(t.kind, TrackKind::Master | TrackKind::Vca)).map(|t| t.id).collect();
    assert_eq!(ids.len(), 3);
    let name = |r: &mut Rig, on: bool| {
        for t in r.s.tracks.iter_mut().filter(|t| ids.contains(&t.id)) {
            t.mixer.writing = if on { vec![AutoParam::Volume] } else { Vec::new() };
        }
        r.step();
    };
    name(&mut r, true);
    r.run_to(1_024);
    name(&mut r, false);
    r.run_to(2_048);
    r.drain();
    name(&mut r, true);
    r.run_to(3_072);
    let got = r.drain();
    for id in &ids {
        let v: Vec<WriteStamp> = got.iter().copied().filter(|x| x.track == *id).collect();
        assert!(v.iter().any(|x| x.kind == StampKind::Applied), "track {id:?} is named again: {v:?}");
        assert_eq!(cuts(&v), vec![], "track {id:?}: no stale cut");
    }
}

/// A latency change that returns the stage's reads below the floor (0) still ends the old run. At
/// render 1,024 the stage goes from 960 to 1,200 behind: its last old read is source 63, its first
/// new one -176. The old run ends at 63 (an eligible End), and the new one begins where the stage
/// reaches the floor again (the crossing's Start at 0); no lead-in Start.
/// Negative control: the break taken only above ordinal 0 (`k > 0` added to its condition): no End
/// at 63.
#[test]
fn a_latency_change_back_into_the_lead_in_ends_the_old_run() {
    let mut r = Rig::new(960);
    r.run_to(1_024);
    assert_eq!(cuts(&r.drain()), vec![(StampKind::Start, 0, false)], "the first crossing");
    r.latency.store(1_200, O::Relaxed);
    r.run_to(2_048);
    assert_eq!(cuts(&r.drain()), vec![(StampKind::End, 63, false), (StampKind::Start, 0, false)]);
}

/// A placement-mapping break whose first new read lies exactly on the floor starts one run. Floor
/// 0, at render 1,024 the stage goes from 960 to 1,024 behind: its first new read is exactly 0, End
/// at 63 and one Start at 0. Floor 2,048, at render 4,096 the stage goes from 960 to 2,048 behind
/// (its reads step back from 3,135 to the floor): End at 3,135, one Start at 2,048. Floor 3,616, at
/// render 4,096 the stage goes from 960 to 480 behind while its reads are still below the floor (its
/// last old read 3,135 is lead-in): the lead-in End, and one Start at 3,616.
/// Negative control: the break's own Start kept beside the floor crossing's: two Starts at the floor.
#[test]
fn a_latency_break_on_the_floor_starts_one_run() {
    let cases = [(0i64, 1_024i64, 1_024usize, 63i64, false), (2_048, 4_096, 2_048, 3_135, false), (3_616, 4_096, 480, 3_135, true)];
    for (floor, at, to, end, end_lead_in) in cases {
        let mut r = Rig::new(960);
        r.s.write_floor = floor;
        r.step();
        r.run_to(at);
        r.drain();
        r.latency.store(to, O::Relaxed);
        r.run_to(at + 1_024);
        assert_eq!(cuts(&r.drain()), vec![(StampKind::End, end, end_lead_in), (StampKind::Start, floor, false)], "floor {floor}, 960 to {to}");
    }
}

/// The old side's evidence: the End a placement-mapping break reports carries what the old run read
/// under, not the new block's. At render 4,096 the stage goes from 960 to 1,200 behind while, in the
/// same block, the tempo map is edited (far ahead: no position moves), the hand moves 6 dB down (a
/// glide starts) and the trim lane is named too. The End at 3,135 carries the old map's identity,
/// the old step and glide 0 (the hand stood still there), for the Volume lane alone (the old run's
/// lanes); the Start carries the new map, for both lanes.
/// Negative control: the End made from the new block (`end_last` reading the current step): the
/// new step.
#[test]
fn a_latency_breaks_end_carries_the_old_runs_evidence() {
    let mut r = Rig::new(960);
    r.run_to(4_096);
    // The step the old run's reports carried (its last report: the floor crossing's Start).
    let serial0 = r.drain().last().unwrap().serial;
    let map0 = r.s.tempo.fingerprint();
    r.s.tempo.set_tempo(960 * 100_000, 97.0).unwrap();
    let tr = r.s.track_mut(r.t).unwrap();
    tr.mixer.volume_db = -6.0;
    tr.mixer.writing = vec![AutoParam::Volume, StampLane::Trim.param()];
    r.step();
    r.latency.store(1_200, O::Relaxed);
    r.run_to(4_608);
    let got = r.drain();
    let ends: Vec<(StampLane, i64, u64, u64, f32)> =
        got.iter().filter(|x| x.kind == StampKind::End).map(|x| (x.lane, x.ordinal.get(), x.map, x.serial, x.glide_db)).collect();
    assert_eq!(ends, vec![(StampLane::Volume, 3_135, map0, serial0, 0.0)]);
    let map1 = r.s.tempo.fingerprint();
    assert_ne!(map0, map1, "the map changed");
    let starts: Vec<(StampLane, i64, u64)> = got.iter().filter(|x| x.kind == StampKind::Start).map(|x| (x.lane, x.ordinal.get(), x.map)).collect();
    assert_eq!(starts, vec![(StampLane::Volume, 3_136 - 240, map1), (StampLane::Trim, 3_136 - 240, map1)]);
}
