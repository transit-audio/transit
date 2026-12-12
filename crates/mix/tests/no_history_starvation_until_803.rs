//! Characterization of the render pool as it behaves today (ADR 0029, deviation 16; the worker
//! set's admission rule 1, `NoHistory`): a strip that has never rendered is never rendered inline
//! by the callback. When no render worker reaches it before the deadline, it is `Unstarted` and
//! silent, and since only a render gives it a history, the next block is the same: it never
//! recovers by itself. Issue #803 (an amendment to ADR 0029) changes this rule: its fix is meant to
//! fail this test, which then states the new behavior instead.
//!
//! Deterministic: the pool has no worker thread at all (`start_render_workers_with(.., 0)`), the
//! stand-in for workers that miss every deadline (measured under load: 2 of 20 runs of the
//! representative session at 32-frame blocks had three strips unstarted in all 640 callbacks). A
//! cost history, the seam that stands in for one render, lets the callback render the strips
//! inline from the next block.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;
use transit_audio_io::AudioBuffer;
use transit_mix::{Adoption, DeviceGeneration, InstanceSpec, MixEngine, PlanCompiler, PlanGeneration, PlanLimits, RenderTarget};
use transit_model::{ChannelFormat, Clip, Session, SourceAudio, SourceId, TrackKind};
use transit_rt::testing::CountingAlloc;
use transit_rt::worker_set::{Outcome, OverrunCause};

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

const SR: u32 = 48_000;
const BLOCK: usize = 32;
const LEN: usize = 48_000;
/// Blocks played with no worker before the history is given.
const STARVED: usize = 200;

/// Four stereo audio tracks, each a continuous ±0.2 square wave for a second.
fn four_tracks() -> Session {
    let mut s = Session::default();
    s.edit.click = false;
    for k in 0..4u64 {
        let sig: Vec<f32> = (0..LEN).map(|i| if (i / 37) % 2 == 0 { 0.2 } else { -0.2 }).collect();
        let src = SourceId(100 + k);
        s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: SR, channels: vec![sig.clone(), sig] })));
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let cid = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "square", src, 0, 0, LEN as i64));
    }
    s
}

#[test]
fn until_803_a_strip_no_worker_reaches_is_never_rendered_inline_until_it_has_a_history() {
    let s = four_tracks();
    let target = RenderTarget { device: DeviceGeneration(1), sample_rate: SR, max_block: BLOCK as u32, out_channels: 2, in_channels: 0 };
    let mut mix = MixEngine::realtime(target);
    let mut compiler = PlanCompiler::new(target, PlanLimits::default());
    let mut maker = |spec: &InstanceSpec, _: transit_mix::SlotGen| {
        transit_mix::create_instance(&spec.id, spec.state.as_deref(), SR as f32, BLOCK, spec.ch)
            .map(|n| transit_mix::NewInstance { plugin: n.plugin, refused_state: false })
    };
    let mut env = compiler.compile(Arc::new(s.clone()), compiler.active(), PlanGeneration::from_raw(1), &mut maker).unwrap();
    assert_eq!(mix.adopt_plan(&mut env), Adoption::Adopted);
    compiler.reclaim(env);
    // The pool path with no worker thread: no claim can ever happen.
    assert_eq!(mix.start_render_workers_with(4, 0), 0);
    // A short deadline keeps the starved blocks quick; no worker could make any deadline.
    mix.set_strip_deadline(Some(Duration::from_millis(1)));
    let (phase1, _) = mix.strip_phases();
    assert_eq!(phase1, 4);
    let mut out = vec![vec![0.0f32; BLOCK]; transit_mix::main_channels(&s)];
    transit_mix::mark_audio_thread();
    for b in 0..STARVED {
        mix.render_active((b * BLOCK) as i64, BLOCK, &mut out);
        let outcomes = mix.strip_outcomes();
        for (i, o) in outcomes.iter().enumerate() {
            assert_eq!(*o, Some(Outcome::Overrun(OverrunCause::Unstarted)), "block {b}: strip {i} with no history is refused inline");
        }
        assert!(out.iter().all(|c| c.iter().all(|x| *x == 0.0)), "block {b}: every track is silent");
    }
    for c in mix.strip_counts() {
        assert_eq!((c.overruns_unstarted, c.inline_renders), (STARVED as u64, 0), "{c:?}");
    }
    let refused = mix.strip_faults().expect("the pool").snapshot();
    assert_eq!(refused.inline_refused_no_history, (STARVED * phase1) as u64, "every refusal was for no history: {refused:?}");
    // A far deadline for the next block: time left is never the reason below.
    mix.set_strip_deadline(Some(Duration::from_secs(60)));
    // One render's worth of history (the seam), and the callback renders each strip inline.
    for i in 0..phase1 {
        mix.set_strip_cost(i, Duration::from_nanos(1));
    }
    mix.render_active((STARVED * BLOCK) as i64, BLOCK, &mut out);
    transit_mix::unmark_audio_thread();
    assert!(mix.strip_outcomes().iter().all(|o| *o == Some(Outcome::Inline)), "{:?}", mix.strip_outcomes());
    assert!(out.iter().any(|c| c.iter().any(|x| *x != 0.0)), "the tracks sound once they have a history");
}
