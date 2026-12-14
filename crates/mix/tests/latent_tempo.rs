//! Latent automation across a tempo re-anchor (ADR 0058, amendment 2026-12-10, #614, P.4 and P.7,
//! with ADR 0066 T2): each strip's source positions carry its continuation offset and, on a
//! ticks-timebase strip, the re-anchor's floor.
//!
//! - A samples-timebase strip's lanes and its write stamps run on through a re-anchor: a ride
//!   played across a tempo edit is read and reported exactly as the same ride played with no edit
//!   (no misread for a latency's length after it, no End and Start pair at it), at latencies 0,
//!   1,536 and 3,072 and blocks 32, 512 and 1024.
//! - P.14.9: on a ticks-timebase strip the re-anchor clears the strip's history: from the
//!   re-anchor's first sample the stage reads under the new map, continuous in beats (the judging
//!   round's 120 to 60 example: the mute retimed to 91,200 applies at once, 2,400 samples early
//!   against the audio, and every read from 4,800 samples on is exact).
//! - A tempo drag (a re-anchor per adoption) inside one latency reads and reports as no drag.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/latent_automation.rs"]
mod fixture;

use fixture::*;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use transit_mix::{Adoption, InstanceSpec, MixEngine, PlanCompiler, PlanGeneration, SlotGen, StampKind, WriteStamp, WriteStamps};
use transit_model::{AutoParam, Session, TrackId};
use transit_time::TempoMap;

fn republish(mix: &mut MixEngine, compiler: &mut PlanCompiler, s: &Session, shared: &Arc<AtomicUsize>, generation: u64) {
    let mut make = |spec: &InstanceSpec, _: SlotGen| instance(s, spec, shared);
    let mut env = compiler.compile(Arc::new(s.clone()), compiler.active(), PlanGeneration::from_raw(generation), &mut make).unwrap();
    assert_eq!(mix.adopt_plan(&mut env), Adoption::Adopted);
    compiler.reclaim(env);
}

fn drain(rx: &mut WriteStamps) -> Vec<WriteStamp> {
    let mut v = Vec::new();
    rx.drain(&mut v);
    v
}

/// A samples-timebase or ticks-timebase (`ticks`) track of nonzero audio behind `latency` at 120 BPM,
/// its Volume lane a ride and its Mute lane a closed span, writing Volume under step 3.
fn ride(latency: usize, ticks: bool) -> (Session, TrackId) {
    let mut s = session(true);
    s.tempo = TempoMap::new(120.0, 4, 4).unwrap();
    let data: Vec<f32> = (0..200_000).map(|i| (((i * 17 + 5) % 127) as f32 - 63.5) / 1024.0).collect();
    let t = audio_track(&mut s, "A", &data);
    let tr = s.track_mut(t).unwrap();
    tr.ticks_timebase = ticks;
    if latency > 0 {
        tr.mixer.inserts[0] = Some(delay(latency));
    }
    tr.automation.push(lane(AutoParam::Volume, &[(0, 0.0), (60_000, -6.0), (70_000, 3.0), (72_001, -20.0), (90_000, 0.0)]));
    tr.automation.push(lane(AutoParam::Mute, &[(0, 0.0), (71_000, 1.0), (71_500, 0.0)]));
    tr.mixer.writing = vec![AutoParam::Volume];
    s.write_serial = 3;
    (s, t)
}

/// Plays `s` from `from` for `first` samples, then (with `edit`) adopts `edit` and re-anchors from
/// the position reached to twice it (120 to 60 BPM), then plays `then` more, in blocks of `block`;
/// stops for a block. The main mix's first channel and the reports.
fn play(s: &Session, edit: Option<&Session>, from: i64, first: i64, then: i64, block: usize) -> (Vec<f32>, Vec<WriteStamp>) {
    let shared = Arc::new(AtomicUsize::new(0));
    let mut quiet = s.clone();
    quiet.write_serial = 0;
    let (mut mix, mut compiler) = engine(&quiet, block, &shared);
    let mut rx = mix.write_stamps();
    run_in(&mut mix, from, 2);
    republish(&mut mix, &mut compiler, s, &shared, 2);
    let mut out = vec![vec![0.0f32; block]; 2];
    let mut got = Vec::new();
    let b = block as i64;
    let mut pos = from;
    for _ in 0..first / b {
        mix.render_active(pos, block, &mut out);
        got.extend_from_slice(&out[0]);
        pos += b;
    }
    if let Some(new) = edit {
        republish(&mut mix, &mut compiler, new, &shared, 3);
        mix.re_anchor(s, pos, 2 * pos);
        pos *= 2;
    }
    for _ in 0..then / b {
        mix.render_active(pos, block, &mut out);
        got.extend_from_slice(&out[0]);
        pos += b;
    }
    mix.monitor_only = true;
    mix.render_active(pos, block, &mut out);
    (got, drain(&mut rx))
}

/// Plays `s` from `from` for `first` samples in blocks of `block`, then drags the tempo: `drags`
/// blocks each adopting the other of 120 and 60 BPM and re-anchoring (R' = 2R or R/2), then plays
/// `then` more; stops for a block. The main mix's first channel and the reports.
fn play_drag(s: &Session, from: i64, first: i64, drags: usize, then: i64, block: usize) -> (Vec<f32>, Vec<WriteStamp>) {
    let shared = Arc::new(AtomicUsize::new(0));
    let mut quiet = s.clone();
    quiet.write_serial = 0;
    let (mut mix, mut compiler) = engine(&quiet, block, &shared);
    let mut rx = mix.write_stamps();
    run_in(&mut mix, from, 2);
    republish(&mut mix, &mut compiler, s, &shared, 2);
    let mut slow = s.clone();
    slow.tempo = TempoMap::new(60.0, 4, 4).unwrap();
    let mut out = vec![vec![0.0f32; block]; 2];
    let mut got = Vec::new();
    let b = block as i64;
    let mut pos = from;
    let mut render = |mix: &mut MixEngine, pos: &mut i64, got: &mut Vec<f32>| {
        mix.render_active(*pos, block, &mut out);
        got.extend_from_slice(&out[0]);
        *pos += b;
    };
    for _ in 0..first / b {
        render(&mut mix, &mut pos, &mut got);
    }
    for d in 0..drags {
        let (was_s, now_s, at) = if d % 2 == 0 { (s, &slow, 2 * pos) } else { (&slow, s, pos / 2) };
        republish(&mut mix, &mut compiler, now_s, &shared, 3 + d as u64);
        mix.re_anchor(was_s, pos, at);
        pos = at;
        render(&mut mix, &mut pos, &mut got);
    }
    for _ in 0..then / b {
        render(&mut mix, &mut pos, &mut got);
    }
    mix.monitor_only = true;
    mix.render_active(pos, block, &mut out);
    (got, drain(&mut rx))
}

/// Review 4, N11: a tempo drag during play re-anchors at every adoption (one per interface frame).
/// A samples-timebase strip's own history holds only its material's jumps, and a re-anchor its
/// offset continues is none, so a drag of 100 re-anchors inside one latency (more than the 64
/// pieces a history keeps, and more than the 8 offset changes the first per-strip version kept)
/// reads and reports exactly as the same play with no drag, at latency 3,072, block 32.
///
/// Negative control: a piece pushed at every re-anchor (`Source::note` pushing whenever the render
/// position jumped): the reads older than 64 re-anchors misread.
#[test]
fn a_tempo_drag_inside_one_latency_reads_and_reports_as_no_drag() {
    let (s, _) = ride(3_072, false);
    let (plain, plain_stamps) = play(&s, None, 48_000, 24_576, 3_200 + 24_576, 32);
    let (heard, stamps) = play_drag(&s, 48_000, 24_576, 100, 24_576, 32);
    assert_eq!(plain.len(), heard.len());
    if let Some(i) = plain.iter().zip(&heard).position(|(a, b)| a.to_bits() != b.to_bits()) {
        panic!("first difference at {i} ({} after the drag began): {} against {}", i as i64 - 24_576, heard[i], plain[i]);
    }
    let view = |v: &[WriteStamp]| v.iter().map(|x| (x.kind, x.at, x.ordinal)).collect::<Vec<_>>();
    assert_eq!(view(&stamps), view(&plain_stamps), "the reports run on as with no drag");
}

/// A samples-timebase strip behind latency, a ride across a tempo edit during play: its lanes are
/// read and its stamps reported exactly as with no edit, before, through and after the re-anchor.
///
/// Negative control: the mix-wide history restored (a strip's reads take the render positions'
/// pieces plus its current offset), which misreads for a latency's length after the re-anchor and
/// reports an End and Start pair there.
#[test]
fn a_samples_timebase_ride_runs_on_through_a_tempo_re_anchor() {
    for latency in [0usize, 1_536, 3_072] {
        for block in [32usize, 512, 1024] {
            let ctx = format!("latency {latency}, block {block}");
            let (s, _) = ride(latency, false);
            let mut edited = s.clone();
            edited.tempo = TempoMap::new(60.0, 4, 4).unwrap();
            let (plain, plain_stamps) = play(&s, None, 48_000, 24_576, 24_576, block);
            let (heard, stamps) = play(&s, Some(&edited), 48_000, 24_576, 24_576, block);
            assert!(plain.iter().any(|x| *x != 0.0), "{ctx}: heard");
            if let Some(i) = plain.iter().zip(&heard).position(|(a, b)| a.to_bits() != b.to_bits()) {
                panic!("{ctx}: first difference at {i} ({} after the re-anchor): {} against {}", i as i64 - 24_576, heard[i], plain[i]);
            }
            let view = |v: &[WriteStamp]| v.iter().map(|x| (x.kind, x.at, x.ordinal)).collect::<Vec<_>>();
            assert_eq!(view(&stamps), view(&plain_stamps), "{ctx}: the reports run on as with no edit");
            assert!(
                !stamps.iter().any(|x| x.kind == StampKind::Start && !x.lead_in && x.ordinal.get() > 0),
                "{ctx}: no pair at the re-anchor: {stamps:?}"
            );
        }
    }
}

/// P.14.9: a ticks-timebase strip 4,800 behind, 120 to 60 BPM at old 48,000 (re-anchored to
/// 96,000), its mute retimed from old 45,600 to 91,200: from the re-anchor's first sample the stage
/// reads at 91,200 (the history cleared, extended backward from the re-anchored piece), so the mute
/// applies at once, and it holds until the read reaches the retimed unmute. Position-free audio (the
/// live input), so the gain shows the reads.
///
/// Negative control: the re-anchor not clearing the history (the stage reads the old map's
/// positions for 4,800 samples, unmuted).
#[test]
fn a_ticks_timebase_strip_reads_under_the_new_map_from_the_re_anchor() {
    const LAT: usize = 4_800;
    const BLOCK: usize = 512;
    let mut old = session(true);
    old.tempo = TempoMap::new(120.0, 4, 4).unwrap();
    let t = audio_track(&mut old, "A", &[0.0; 16]);
    let tr = old.track_mut(t).unwrap();
    tr.ticks_timebase = true;
    tr.mixer.input_monitor = true;
    tr.mixer.inserts[0] = Some(delay(LAT));
    let mut new = old.clone();
    new.tempo = TempoMap::new(60.0, 4, 4).unwrap();
    old.track_mut(t).unwrap().automation.push(lane(AutoParam::Mute, &[(0, 0.0), (45_600, 1.0), (50_000, 0.0)]));
    new.track_mut(t).unwrap().automation.push(lane(AutoParam::Mute, &[(0, 0.0), (91_200, 1.0), (100_000, 0.0)]));
    let shared = Arc::new(AtomicUsize::new(0));
    let (mut mix, mut compiler) = engine(&old, BLOCK, &shared);
    mix.input = vec![vec![1.0f32; BLOCK]; 2];
    run_in(&mut mix, 48_000 - 8_192, 2);
    let mut out = vec![vec![0.0f32; BLOCK]; 2];
    let mut got = Vec::new();
    let mut pos = 48_000 - 8_192;
    while pos < 48_000 {
        mix.render_active(pos, BLOCK, &mut out);
        got.extend_from_slice(&out[0]);
        pos += BLOCK as i64;
    }
    let r = got.len();
    republish(&mut mix, &mut compiler, &new, &shared, 2);
    mix.re_anchor(&old, 48_000, 96_000);
    pos = 96_000;
    for _ in 0..24 {
        mix.render_active(pos, BLOCK, &mut out);
        got.extend_from_slice(&out[0]);
        pos += BLOCK as i64;
    }
    assert!(got[r - 4_800..r].iter().all(|x| *x != 0.0), "before the re-anchor the old map's reads are unmuted");
    assert!(got[r + 240..r + 8_500].iter().all(|x| *x == 0.0), "from the re-anchor the reads are 91,200 on: muted until 100,000");
    assert!(got[r + 9_000..].iter().all(|x| *x != 0.0), "then the retimed unmute");
}
