//! #837: a phase-1 strip's latency while its render misses the block. A latent strip ("Bed", a
//! 2,400-sample insert, silent) is forced to miss its first renders on the pool paths: held inside
//! its plug-in on a render worker (`Late`, then `Busy`), or taken back unrendered with no worker
//! to claim it (`Unstarted`; with no cost history the callback never renders it inline). Meanwhile a monitored strip ("Monitor", its own 240-sample delay,
//! pinned to the callback) plays its live input into Main, delayed by Main's arrival less its own
//! latency. Main's compensation must include Bed's latency from the first block: the monitored
//! output and Main's arrival equal, block for block, those of the same session rendered serially
//! (where every strip renders in every block).
//!
//! Deterministic: the miss is forced by the hold (released by the test, never by a clock), by the
//! cost history (Bed is never rendered inline while it is to miss) and by the deterministic
//! deadline (`MixEngine::hold_until_alone`); the only clock is a stall bound that turns a hang into
//! a failure.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::graph_tests::{Hold, STALL, as_callback};
use super::*;
use crate::render_path::{PATH_TAIL, PATH_WORKERS};
use crate::tests::PlanRig;
use std::sync::PoisonError;
use transit_model::Insert;

const BLOCK: usize = 256;
/// Bed's latency (the issue's fixture: five 480-sample lookahead compressors).
const BED: usize = 2_400;
/// The monitored strip's own latency (the issue's fixture: a 5 ms offset at 48 kHz).
const OWN: usize = 240;
const BLOCKS: usize = 24;
/// Blocks Bed misses: the first, then two more (`Late` then `Busy`, or `Unstarted` each time).
const MISSED: usize = 3;
const INPUT: f32 = 0.25;

/// A pure delay of `n` samples that reports it as its latency (its line is made with it: a test's
/// instance arrives prepared).
struct Delay {
    inner: Box<dyn Plugin>,
    n: usize,
    line: Vec<Vec<f32>>,
    at: usize,
}

impl Plugin for Delay {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.line.iter_mut().for_each(|l| l.fill(0.0));
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let mut at = self.at;
        for (c, ch) in io.iter_mut().enumerate() {
            let Some(line) = self.line.get_mut(c) else { continue };
            at = self.at;
            for x in ch.iter_mut().take(frames) {
                std::mem::swap(x, &mut line[at]);
                at = (at + 1) % self.n;
            }
        }
        self.at = at;
    }
    fn latency(&self) -> usize {
        self.n
    }
}

fn gain() -> Box<dyn Plugin> {
    crate::create_instance("gain", None, 48_000.0, BLOCK, 1).unwrap().plugin
}

/// Bed (latent, held when asked), Monitor (input monitoring, its own delay) and two muted
/// monitoring tracks: four phase-1 strips, so the block takes the pool path.
fn rig(hold: &Arc<AtomicBool>) -> (PlanRig, TrackId) {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    s.edit.click = false;
    let bed = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Bed"));
    let mon = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Monitor"));
    for name in ["One", "Two"] {
        // Pinned to the callback (it reads the input) and muted: Bed is the only strip a worker
        // renders, so one worker held inside it leaves nothing else unrendered.
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
        let t = s.track_mut(t).unwrap();
        t.mixer.input_monitor = true;
        t.mixer.mute = true;
    }
    s.track_mut(bed).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
    let m = s.track_mut(mon).unwrap();
    m.mixer.input_monitor = true;
    m.mixer.inserts[0] = Some(Insert::new("gain"));
    let held = Hold { inner: gain(), latency: BED, hold: Arc::clone(hold), entered: Arc::default() };
    let delay = Delay { inner: gain(), n: OWN, line: vec![vec![0.0; OWN]; 2], at: 0 };
    let mut rig = PlanRig::new(BLOCK).fake(bed, 0, held).fake(mon, 0, delay);
    rig.publish(&s);
    rig.eng.input = vec![vec![INPUT; BLOCK]];
    (rig, bed)
}

/// One block: Main's left channel and Main's arrival.
fn block(rig: &mut PlanRig, b: usize) -> (Vec<f32>, usize) {
    let mut out = vec![vec![0.0f32; BLOCK]; 2];
    rig.eng.render_active((b * BLOCK) as i64, BLOCK, &mut out);
    (out.swap_remove(0), rig.eng.main_arrival)
}

/// The same session rendered serially (no pool): every strip renders in every block.
fn reference() -> Vec<(Vec<f32>, usize)> {
    let (mut rig, _) = rig(&Arc::default());
    (0..BLOCKS).map(|b| block(&mut rig, b)).collect()
}

/// The first sample index (over the whole run) that is not silent.
fn onset(run: &[(Vec<f32>, usize)]) -> Option<usize> {
    run.iter().flat_map(|(o, _)| o.iter()).position(|x| *x != 0.0)
}

/// How Bed misses its first [`MISSED`] blocks.
#[derive(Clone, Copy, Debug)]
enum Miss {
    /// Held on a worker: `Late` in the first block, `Busy` after, then released.
    Held,
    /// No worker claims it: taken back unrendered (`Unstarted`), then rendered inline.
    Unstarted,
}

fn run(miss: Miss, workers: usize, tail: bool) {
    let _switch = SWITCH.lock().unwrap_or_else(PoisonError::into_inner);
    MixEngine::force_tail(tail);
    let want = reference();
    assert_eq!(onset(&want), Some(BED), "the reference: Monitor is heard Bed's latency late (its own {OWN} plus {})", BED - OWN);
    assert!(want.iter().all(|(_, a)| *a == BED), "the reference: Main arrives at Bed's latency in every block");
    let hold = Arc::new(AtomicBool::new(matches!(miss, Miss::Held)));
    let (mut rig, bed) = rig(&hold);
    assert_eq!(rig.eng.start_render_workers_with(16, workers), workers);
    let at = rig.eng.strip_index(bed).unwrap();
    // No cost history: never rendered inline while it is to miss, only by a worker.
    let release = Arc::clone(&hold);
    let (got, outcomes, paths) = as_callback(move || {
        rig.eng.set_block_deadline(None);
        rig.eng.set_strip_deadline(Some(STALL));
        let (mut got, mut outcomes, mut paths) = (Vec::new(), Vec::new(), Vec::new());
        for b in 0..BLOCKS {
            if b == MISSED {
                match miss {
                    Miss::Held => {
                        release.store(false, Ordering::Release);
                        let t0 = Instant::now();
                        while rig.eng.strip_claimed(at) {
                            assert!(t0.elapsed() < STALL, "the worker never returned");
                            std::thread::yield_now();
                        }
                    }
                    Miss::Unstarted => rig.eng.set_strip_cost(at, Duration::from_nanos(1)),
                }
                rig.eng.set_strip_deadline(Some(STALL));
            }
            if b < MISSED && matches!(miss, Miss::Unstarted) && !tail {
                // The plain path with no worker: the deterministic deadline would wait for its far
                // end (it decides nothing without a worker), so the block's own deadline is now.
                // Bed has no worker and no cost history: `Unstarted` whatever the clock says.
                rig.eng.clock_deadline();
                rig.eng.set_strip_deadline(Some(Duration::ZERO));
            } else {
                // Missing: the deadline comes once only Bed is unresolved; after, every strip is
                // waited for.
                let held = [at];
                rig.eng.hold_until_alone(if b < MISSED { &held[..] } else { &[] });
            }
            got.push(block(&mut rig, b));
            outcomes.push(rig.eng.strip_outcomes()[at]);
            paths.push(rig.eng.strip_faults().unwrap().snapshot().render_path & 0xff);
        }
        rig.eng.clock_deadline();
        release.store(false, Ordering::Release);
        let PlanRig { eng, .. } = rig;
        drop(eng.into_retired());
        (got, outcomes, paths)
    });
    MixEngine::force_tail(crate::graph::TAIL_DEFAULT);
    let path = if tail { PATH_TAIL } else { PATH_WORKERS };
    assert!(paths.iter().all(|p| *p == path), "every block on path {path}: {paths:?}");
    let missed: Vec<Outcome> = match miss {
        Miss::Held => std::iter::once(Outcome::Overrun(OverrunCause::Late))
            .chain(std::iter::repeat_n(Outcome::Overrun(OverrunCause::Busy), MISSED - 1))
            .collect(),
        Miss::Unstarted => vec![Outcome::Overrun(OverrunCause::Unstarted); MISSED],
    };
    assert_eq!(outcomes[..MISSED].iter().map(|o| o.unwrap()).collect::<Vec<_>>(), missed, "Bed misses its first blocks: {outcomes:?}");
    assert!(outcomes[MISSED..].iter().all(|o| matches!(o, Some(Outcome::Mixed | Outcome::Inline))), "then renders: {outcomes:?}");
    let arrivals: Vec<usize> = got.iter().map(|(_, a)| *a).collect();
    for (b, ((o, a), (w, wa))) in got.iter().zip(&want).enumerate() {
        assert!(
            a == wa && o == w,
            "{miss:?}, {workers} workers, {}: block {b}: Main arrives at {a} (want {wa}); Monitor is first heard at sample {:?} (want {:?}); \
             Main's arrival per block: {arrivals:?}",
            if tail { "tail graph" } else { "render workers" },
            onset(&got),
            onset(&want),
        );
    }
}

macro_rules! counts {
    ($($name:ident: $miss:expr, $workers:expr, $tail:expr;)*) => {
        $(
            #[test]
            fn $name() {
                run($miss, $workers, $tail);
            }
        )*
    };
}

counts! {
    a_strip_held_on_1_worker_keeps_its_latency_in_mains_compensation: Miss::Held, 1, false;
    a_strip_held_on_2_workers_keeps_its_latency_in_mains_compensation: Miss::Held, 2, false;
    a_strip_held_on_4_workers_keeps_its_latency_in_mains_compensation: Miss::Held, 4, false;
    a_strip_held_on_8_workers_keeps_its_latency_in_mains_compensation: Miss::Held, 8, false;
    an_unstarted_strip_keeps_its_latency_in_mains_compensation: Miss::Unstarted, 0, false;
    on_the_tail_graph_a_strip_held_on_1_worker_keeps_its_latency_in_mains_compensation: Miss::Held, 1, true;
    on_the_tail_graph_a_strip_held_on_2_workers_keeps_its_latency_in_mains_compensation: Miss::Held, 2, true;
    on_the_tail_graph_a_strip_held_on_4_workers_keeps_its_latency_in_mains_compensation: Miss::Held, 4, true;
    on_the_tail_graph_a_strip_held_on_8_workers_keeps_its_latency_in_mains_compensation: Miss::Held, 8, true;
    on_the_tail_graph_an_unstarted_strip_keeps_its_latency_in_mains_compensation: Miss::Unstarted, 0, true;
}
