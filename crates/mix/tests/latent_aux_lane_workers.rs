//! An aux's fader lane read on the render workers' tail graph (ADR 0058, amendment 2026-12-10, #614,
//! P.5's `in` term; review of installment A1: the order of `Snapshots::copy` after `fold_latency`
//! was inferred from the graph's edges, never run). Two auxes in a row behind a latent track, plus a
//! silent track so the plan takes the tail graph: the inner aux's bus arrival reaches it through
//! the lent snapshot, and both auxes' lanes land on the audio they were drawn against, exactly as
//! on the serial path.
//!
//! Its own test binary: it switches the process-wide render paths, which the serial tests beside
//! the other latent automation tests rely on.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/latent_automation.rs"]
mod fixture;

#[path = "support/aux_lanes.rs"]
mod aux;

use aux::{Kind, LEN, scene};
use fixture::*;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;
use transit_mix::MixEngine;
use transit_rt::worker_set::Outcome;
use transit_rt::worker_set::seams::SlotOverrides;

const BLOCK: usize = 64;
const LATENCY: usize = 600;

#[test]
fn an_aux_lane_on_the_render_workers_lands_on_the_audio_it_was_drawn_against() {
    let mut sc = scene(Kind::Nested, LATENCY, true);
    // Silent, straight to the main mix: a fourth live strip, so the plan takes the tail graph.
    audio_track(&mut sc.session, "Quiet", &[0.0; 16]);
    let shared = Arc::new(AtomicUsize::new(0));
    let (mut mix, _compiler) = engine(&sc.session, BLOCK, &shared);
    run_in(&mut mix, 0, 2);
    assert_eq!(mix.start_render_workers_with(64, 2), 2);
    // A cost history for every strip and a deadline far enough that the callback waits for a
    // worker; each block publishes the auxes to the workers (the seam that skips the fit test).
    mix.seed_strip_costs(Duration::from_nanos(1));
    mix.set_strip_deadline(Some(Duration::from_secs(60)));
    MixEngine::force_graph(true);
    MixEngine::force_tail(true);
    MixEngine::force_serial(false);
    let (mix, out, tail) = std::thread::spawn(move || {
        let mut mix = mix;
        transit_mix::mark_audio_thread();
        let mut out = vec![vec![0.0f32; BLOCK]; 2];
        let mut got = Vec::with_capacity(LEN + BLOCK);
        let mut tail: Option<String> = None;
        let mut on_workers = 0;
        let (phase1, aux_end) = mix.strip_phases();
        while got.len() < LEN {
            for slot in phase1..aux_end {
                mix.arm_tail_slot(slot, SlotOverrides { force_publish: true, no_reclaim: true, ..Default::default() });
            }
            mix.render_active(got.len() as i64, BLOCK, &mut out);
            got.extend_from_slice(&out[0]);
            let outcomes = mix.strip_outcomes();
            // The tail graph reports every strip, the auxes included, each published to a worker
            // (rendered there, or by the callback at its deadline).
            if tail.is_none() && !(outcomes.len() == aux_end && outcomes.iter().all(|o| matches!(o, Some(Outcome::Mixed | Outcome::Inline)))) {
                tail = Some(format!("at {}: phases {:?}, outcomes {outcomes:?}", got.len(), mix.strip_phases()));
            }
            on_workers += usize::from(outcomes.get(phase1..aux_end).is_some_and(|a| a.iter().all(|o| *o == Some(Outcome::Mixed))));
        }
        transit_mix::unmark_audio_thread();
        got.truncate(LEN);
        (mix, got, tail.or((on_workers == 0).then(|| "no block rendered its auxes on a worker".into())))
    })
    .join()
    .unwrap();
    MixEngine::force_tail(false);
    MixEngine::force_serial(true);
    assert_eq!(tail, None, "every block took the tail graph");
    assert_eq!(mix.latency as i64, sc.latency());
    sc.check(&out, true, "nested auxes on the render workers");
    drop(mix.into_retired());
}
