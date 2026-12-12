//! Decision 19 test 3's fader-stage rows behind latency (ADR 0058, amendment 2026-12-10, #614,
//! installment A1; review 2 of A1, record edit R6): the hand ramp, the hand gate and the Touch return
//! of a track whose fader stage reads its lanes `Δ_f` = 1,536 behind, across a seek, a loop wrap, a
//! Stop (with a hand ramp running in stopped monitoring), Play, a reused-plan adoption mid-ramp and
//! a rebuilt strip. Every event falls on a block edge in every partition tested; the outputs are
//! equal bit for bit, and each state behaves as decision 15's table says: kept across Stop, seek,
//! wrap and reuse; at rest after a rebuild.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/latent_automation.rs"]
mod fixture;

use fixture::*;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use transit_mix::{Adoption, InstanceSpec, MixEngine, PlanCompiler, PlanGeneration, SlotGen};
use transit_model::{AutoParam, AutomationMode, ChannelFormat, Session, TrackId, TrackKind};

/// What happens before a block (at an output sample).
#[derive(Clone)]
#[allow(clippy::large_enum_variant)]
enum Act {
    Publish(Session),
    Locate(i64),
    Stop,
    Play,
}

/// The record's partitions for test 3 (a block edge at every multiple of 1,024 in each).
const PARTITIONS: [usize; 4] = [1, 64, 256, 1024];
const LATENCY: usize = 1_536;
const TOTAL: usize = 40_960;

fn publish(mix: &mut MixEngine, compiler: &mut PlanCompiler, s: &Session, shared: &Arc<AtomicUsize>, generation: &mut u64) {
    *generation += 1;
    let mut make = |spec: &InstanceSpec, _: SlotGen| instance(s, spec, shared);
    let mut env = compiler.compile(Arc::new(s.clone()), compiler.active(), PlanGeneration::from_raw(*generation), &mut make).unwrap();
    assert_eq!(mix.adopt_plan(&mut env), Adoption::Adopted);
    compiler.reclaim(env);
}

/// Renders `s` with `acts` for `total` samples from timeline 0 in blocks of `block`, the live input
/// 1.0 on two channels; the main mix's first channel.
fn script(s: &Session, block: usize, total: usize, acts: &[(usize, Act)]) -> Vec<f32> {
    let shared = Arc::new(AtomicUsize::new(0));
    let (mut mix, mut compiler) = engine(s, 1024, &shared);
    let mut generation = 1;
    mix.input = vec![vec![1.0f32; 1024]; 2];
    run_in(&mut mix, 0, 2);
    let mut out = Vec::with_capacity(total);
    let mut buf = vec![vec![0.0f32; 1024]; 2];
    let (mut done, mut pos, mut stopped) = (0usize, 0i64, false);
    while done < total {
        for (_, a) in acts.iter().filter(|(at, _)| *at == done) {
            match a {
                Act::Publish(x) => publish(&mut mix, &mut compiler, x, &shared, &mut generation),
                Act::Locate(p) => pos = *p,
                Act::Stop => stopped = true,
                Act::Play => stopped = false,
            }
        }
        mix.monitor_only = stopped;
        let n = block.min(total - done);
        mix.render_active(pos, n, &mut buf);
        out.extend_from_slice(&buf[0][..n]);
        done += n;
        if !stopped {
            pos += n as i64;
        }
    }
    out
}

fn with(s: &Session, t: TrackId, f: impl FnOnce(&mut transit_model::Track)) -> Session {
    let mut x = s.clone();
    f(x.track_mut(t).unwrap());
    x
}

/// A monitored stereo track (the live input, 1.0) behind a delay of 1,536 in Touch, its Volume lane
/// a ramp from 0 to -24 dB and its Mute lane closed over [6,000, 7,000).
fn scene() -> (Session, TrackId) {
    let mut s = session(true);
    let t = audio_track(&mut s, "A", &[0.0; 16]);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.input_monitor = true;
    tr.mixer.inserts[0] = Some(delay(LATENCY));
    tr.mixer.automation_mode = AutomationMode::Touch;
    tr.automation.push(lane(AutoParam::Volume, &[(0, 0.0), (40_000, -24.0)]));
    tr.automation.push(lane(AutoParam::Mute, &[(0, 0.0), (6_000, 1.0), (7_000, 0.0)]));
    (s, t)
}

#[test]
fn the_fader_stages_live_state_behind_latency_follows_decision_15_at_every_partition() {
    let (s, t) = scene();
    let pressed = with(&s, t, |tr| (tr.mixer.touched, tr.mixer.volume_db) = (vec![AutoParam::Volume], -6.0));
    let muted = with(&pressed, t, |tr| tr.mixer.mute = true);
    let open = with(&muted, t, |tr| tr.mixer.mute = false);
    let released = with(&open, t, |tr| tr.mixer.touched.clear());
    let held_low = with(&released, t, |tr| (tr.mixer.touched, tr.mixer.volume_db) = (vec![AutoParam::Volume], -12.0));
    let moved_plain = with(&held_low, t, |tr| tr.mixer.volume_db = -3.0);
    let mut moved = moved_plain.clone();
    moved.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Other"));
    let rebuilt = with(&moved, t, |tr| (tr.mixer.volume_db, tr.format) = (-9.0, ChannelFormat::Mono));
    let acts = vec![
        // A hand fader press in Touch (the lane is no longer read; the hand ramp to -6 dB).
        (4_096, Act::Publish(pressed)),
        // A hand mute (the hand gate's 240-sample ramp).
        (8_192, Act::Publish(muted)),
        // Unmuted with a seek.
        (12_288, Act::Publish(open)),
        (12_288, Act::Locate(30_000)),
        // The release: the Touch return toward the lane, read 1,536 behind.
        (16_384, Act::Publish(released)),
        // A loop wrap mid-return, into the Mute lane's closed span: where the wrap reaches the
        // stage (1,536 later, inside a block of 1,024) the lane gate starts again at the new read.
        (17_408, Act::Locate(6_500)),
        // A press and move with Stop: the hand ramp runs on in stopped monitoring.
        (24_576, Act::Publish(held_low)),
        (24_576, Act::Stop),
        (28_672, Act::Play),
        // A reused-plan adoption mid-ramp.
        (32_768, Act::Publish(moved)),
        // A rebuilt strip mid-ramp.
        (33_792, Act::Publish(rebuilt)),
    ];
    let outs: Vec<Vec<f32>> = PARTITIONS.iter().map(|&b| script(&s, b, TOTAL, &acts)).collect();
    let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
    for (b, o) in PARTITIONS.iter().zip(&outs) {
        assert_eq!(bits(o), bits(&outs[0]), "blocks of {b} render as blocks of {}", PARTITIONS[0]);
    }
    let out = &outs[0];
    // The lanes read 1,536 behind: the wrap to 6,500 (inside the Mute lane's closed span) reaches the
    // fader stage at 18,944, not at 17,408 where the transport jumped.
    assert!(out[17_408..18_944].iter().all(|x| *x != 0.0), "the wrap reaches the lanes only after the latency");
    assert!(out[18_944 + 240..19_400].iter().all(|x| *x == 0.0), "then the closed span mutes");
    assert!(out[..4_096].iter().any(|&x| x != 0.0), "the scene is heard");
    // Kept across Stop: the hand ramp to -12 dB runs on through the stopped blocks, strictly.
    let stop = &out[24_576..24_576 + 960];
    assert!(stop.windows(2).all(|w| w[1] < w[0]), "the hand ramp runs on after Stop");
    // Kept across a reused-plan adoption: the same as the move published without the new track.
    let mut plain = acts[..9].to_vec();
    plain.push((32_768, Act::Publish(moved_plain)));
    let without = script(&s, 1024, 33_792, &plain);
    assert_eq!(bits(&out[..33_792]), bits(&without), "the running ramp is kept through the adoption");
    // At rest after a rebuild: no ramp, the strip at its target once its delay line has filled.
    let settled = out[TOTAL - 1];
    assert!(out[33_792 + LATENCY + 1..].iter().all(|x| x.to_bits() == settled.to_bits()), "a rebuilt strip applies its target at once");
}

/// Decision 15's "kept across a seek and a wrap", asserted directly (review 3): with flat lanes (a
/// Volume lane holding one value, no Mute lane) and position-free audio (the live input), a seek or
/// a wrap changes nothing a stage reads, so a render with them equals the render without them bit for
/// bit, a hand ramp, a hand gate ramp and a Touch return running across each. Any state the jump
/// reset would show.
///
/// Negative control: reset every strip's hand and Touch-return state at a seek (`active.rs`, the
/// block where a jump releases the clips).
#[test]
fn hand_ramps_and_a_touch_return_are_kept_across_a_seek_and_a_wrap() {
    let mut s = session(true);
    let t = audio_track(&mut s, "A", &[0.0; 16]);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.input_monitor = true;
    tr.mixer.inserts[0] = Some(delay(LATENCY));
    tr.mixer.automation_mode = AutomationMode::Touch;
    tr.automation.push(lane(AutoParam::Volume, &[(0, -18.0)]));
    let pressed = with(&s, t, |tr| (tr.mixer.touched, tr.mixer.volume_db) = (vec![AutoParam::Volume], -6.0));
    let muted = with(&pressed, t, |tr| tr.mixer.mute = true);
    let open = with(&muted, t, |tr| tr.mixer.mute = false);
    let released = with(&open, t, |tr| tr.mixer.touched.clear());
    let base = vec![(4_096, Act::Publish(pressed)), (8_192, Act::Publish(muted)), (12_288, Act::Publish(open)), (16_384, Act::Publish(released))];
    let mut jumps = base.clone();
    // A seek during the hand ramp and the hand gate's ramp; a wrap during the Touch return.
    jumps.push((4_096, Act::Locate(50_000)));
    jumps.push((12_288, Act::Locate(2_000)));
    jumps.push((17_408, Act::Locate(9_000)));
    let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
    for block in PARTITIONS {
        let plain = script(&s, block, 24_576, &base);
        let jumped = script(&s, block, 24_576, &jumps);
        assert!(plain[4_096..5_056].windows(2).all(|w| w[1] > w[0]), "a hand ramp runs there");
        assert_eq!(bits(&jumped), bits(&plain), "blocks of {block}: the live state is kept across each jump");
    }
}
