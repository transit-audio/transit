//! ADR 0072 H1 on the render-pool paths: a strip whose preparation is blocked (the pool's suspect
//! state, which `preparation_blocked` reads exactly as it reads a strip away on a stalled worker)
//! keeps its last noted latency and key alignment, misses the blocks it is blocked for, and is a
//! change with a gap when it returns (definition 4 (a), (b), (c)). The suspect state is injected
//! with the worker set's test seam (no thread, no clock); the strips render inline on a pool of
//! no worker, on a thread marked as the audio thread, as the device callback renders.
//!
//! A keyed phase-1 strip on the task graph is held on a real worker instead
//! (`a_keyed_strip_held_on_a_stalled_worker...`): the suspect seam is no stand-in there (run
//! 2026-12-12): on the graph a suspect strip is a faulted instance, kept out until a plan replaces
//! it, and the drive waited out the deadline for it.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::render_path::{PATH_GRAPH, PATH_TAIL, PATH_WORKERS};
use crate::tests::{PlanRig, add_dc_track};
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::time::Duration;
use transit_model::{Insert, Route};

const BLOCK: usize = 256;

/// A pass-through insert whose reported latency the test sets between blocks.
struct Latent(Arc<AtomicUsize>);

impl Plugin for Latent {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        &transit_dsp::plugins::texture::TEXTURE_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _: &mut [Vec<f32>], _: usize) {}
    fn latency(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

fn block(rig: &mut PlanRig, pos: &mut i64) -> crate::HeardBlock {
    rig.render(*pos);
    *pos += BLOCK as i64;
    rig.eng.heard_block()
}

/// The pool's last render path (the report's code, its low byte).
fn path(rig: &PlanRig) -> u32 {
    rig.eng.strip_faults().unwrap().snapshot().render_path & 0xff
}

/// Puts `rig` on the pool path: no worker, every strip with a cost history, a far deadline (a 60 s
/// stall guard: a strip is refused inline only if the callback stalled that long), the thread
/// marked as the audio thread and the serial switch off. `done` undoes the mark; the caller's
/// `switches()` guard puts the switch back.
fn on_the_pool(rig: &mut PlanRig) {
    rig.eng.start_render_workers_with(64, 0);
    rig.eng.seed_strip_costs(Duration::from_nanos(1));
    rig.eng.set_strip_deadline(Some(Duration::from_secs(60)));
    MixEngine::force_serial(false);
    mark_audio_thread();
}

/// Undoes the thread mark; the test's `switches()` guard puts the serial switch back.
fn done() {
    unmark_audio_thread();
}

/// Renders until a block reports no change (at most 16).
fn settle(rig: &mut PlanRig, pos: &mut i64) {
    for _ in 0..16 {
        if !block(rig, pos).changed {
            return;
        }
    }
    done();
    panic!("never steady");
}

fn session() -> Session {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    s.edit.click = false;
    s
}

/// `every_input_of_an_edge_delay_opens_an_interval`, the appendix row "whether an aux strip's
/// latency is noted this block: not while its preparation is blocked": an aux reading a bus (with a
/// latent insert) is blocked while its figure changes; it keeps the last noted figure and misses
/// those blocks; when it is no longer blocked, the block is a change, with a gap (its line kept its
/// samples). Negative control: `DelayLine::write` without its sub-block compare (no gap, and the
/// change then comes only from the term). Run on both pool paths, each set here and asserted: the
/// plain worker path (tail graph off) and the tail graph.
#[test]
fn an_aux_whose_preparation_is_blocked_returns_inside_an_interval() {
    aux_blocked(false, PATH_WORKERS);
    aux_blocked(true, PATH_TAIL);
}

fn aux_blocked(tail: bool, expected: u32) {
    let _switch = crate::strip_pool::switches();
    let mut rig = PlanRig::new(BLOCK);
    let mut s = session();
    let bus = s.add_bus("Bus", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    s.track_mut(aux).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
    let aux_figure = Arc::new(AtomicUsize::new(300));
    rig.fakes.push((aux, 0, Box::new(Latent(Arc::clone(&aux_figure)))));
    // Four strips into the bus and one slower path straight to Main: the aux's line is delayed.
    for _ in 0..4 {
        let t = add_dc_track(&mut s, 0.25, 48_000);
        s.track_mut(t).unwrap().mixer.output = Route::Bus(bus);
    }
    let slow = add_dc_track(&mut s, 0.25, 48_000);
    s.track_mut(slow).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
    rig.fakes.push((slow, 0, Box::new(Latent(Arc::new(AtomicUsize::new(900))))));
    rig.publish(&s);
    let at = rig.eng.strip_index(aux).unwrap();
    on_the_pool(&mut rig);
    MixEngine::force_graph(true);
    MixEngine::force_tail(tail);
    let mut pos = 0;
    settle(&mut rig, &mut pos);
    let taken = path(&rig);
    rig.eng.pool.as_mut().unwrap().set.mark_suspect(at);
    aux_figure.store(500, Ordering::Relaxed);
    let mut blocked = Vec::new();
    for _ in 0..6 {
        blocked.push(block(&mut rig, &mut pos).changed);
    }
    rig.eng.pool.as_mut().unwrap().set.clear_suspect(at);
    let back = block(&mut rig, &mut pos);
    settle(&mut rig, &mut pos);
    done();
    assert_eq!(taken, expected, "the pool path set (tail graph {tail})");
    assert!(blocked.iter().skip(2).all(|c| !c), "steady while the aux is blocked: {blocked:?}");
    assert!(back.changed, "the aux's return is a change");
    assert!(back.gap, "its line kept samples through the gap: {back:?}");
}

/// Holds strip `at` for a render worker under the deterministic deadline: its cost history is one
/// the callback's inline admission must refuse, so only a worker renders it, and the block ends once
/// only `at` is unresolved (and, with workers, claimed). Between blocks. The cost is longer than any
/// deadline, the armed one included (`seam::never`, ten years): an hour fits it, and the callback
/// took the strip inline whenever its sweep reached it unclaimed while another strip of the block
/// was still pending, as on a host where the worker is slow to be scheduled (#881).
fn hold_for_a_worker(rig: &mut PlanRig, at: usize) {
    rig.eng.set_strip_cost(at, Duration::MAX);
    rig.eng.hold_until_alone(&[at]);
}

/// The held-worker rig's premise (#881): the callback never renders a strip held for a worker,
/// whatever order the block's strips resolve in. The order forced here is the one a worker slow to
/// be scheduled leaves on a loaded host: the callback's sweep (in publish order) reaches the held
/// strip, published and unclaimed, while another strip of the block is still pending, so the
/// deterministic deadline is still `never`. No worker, so no thread decides the order: two strips
/// keyed from one source are published in one batch, and each is held in turn, so in one of the
/// two runs the held strip is swept while the other is still pending. The held strip must reach
/// the deadline unclaimed (`Unstarted`), never be taken inline before it.
#[test]
fn a_strip_held_for_a_worker_is_never_taken_inline_while_another_is_pending() {
    held_while_another_is_pending(0);
    held_while_another_is_pending(1);
}

fn held_while_another_is_pending(which: usize) {
    use transit_model::{KeyFrom, KeySource, Tap};
    let _switch = crate::strip_pool::switches();
    let mut rig = PlanRig::new(BLOCK);
    let mut s = session();
    let source = add_dc_track(&mut s, 0.25, 48_000);
    let mut keyed = Vec::new();
    for _ in 0..2 {
        let t = add_dc_track(&mut s, 0.25, 48_000);
        let mut ins = Insert::new("gain");
        ins.key = Some(KeySource { from: KeyFrom::Track(source), tap: Tap::Post });
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
        rig.fakes.push((t, 0, Box::new(Latent(Arc::new(AtomicUsize::new(0))))));
        keyed.push(t);
    }
    // Enough strips for the pool path, as in the held-worker test.
    for _ in 0..3 {
        add_dc_track(&mut s, 0.25, 48_000);
    }
    rig.publish(&s);
    let (held, other) = (rig.eng.strip_index(keyed[which]).unwrap(), rig.eng.strip_index(keyed[1 - which]).unwrap());
    rig.eng.start_render_workers_with(64, 0);
    rig.eng.seed_strip_costs(Duration::from_nanos(1));
    hold_for_a_worker(&mut rig, held);
    MixEngine::force_serial(false);
    MixEngine::force_graph(true);
    MixEngine::force_tail(false);
    mark_audio_thread();
    let mut pos = 0;
    block(&mut rig, &mut pos);
    let taken = path(&rig);
    let outcomes = rig.eng.strip_outcomes();
    rig.eng.clock_deadline();
    done();
    assert_eq!(taken, PATH_GRAPH, "the task graph, tail graph off");
    assert_eq!(outcomes[other], Some(Outcome::Inline), "keyed strip {which} held: the other rendered on the callback: {outcomes:?}");
    assert_eq!(
        outcomes[held],
        Some(Outcome::Overrun(OverrunCause::Unstarted)),
        "keyed strip {which} held: it was taken inline before the deadline: {outcomes:?}"
    );
}

// The shared hang bound, as `tail_tests` loads it (one module file, loaded once per test module).
#[allow(clippy::duplicate_mod)]
#[path = "../../tests/common/stall.rs"]
mod stall;

/// A keyed insert whose `process` holds its render worker while `hold` is set (released only by
/// the test; `stall::wait_for_release` is the last-resort hang bound, not a timing). It never holds
/// on the owner's own thread: a block that renders the strip on the callback (a cell conflict, a
/// recovery path) would otherwise hold the thread that must release it, a deadlock of the rig.
struct HoldKey {
    hold: Arc<AtomicBool>,
    entered: Arc<AtomicBool>,
    progress: Arc<AtomicUsize>,
    owner: std::thread::ThreadId,
}

impl Plugin for HoldKey {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        &transit_dsp::plugins::texture::TEXTURE_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _: &mut [Vec<f32>], _: usize) {
        self.progress.fetch_add(1, Ordering::Release);
        if self.hold.load(Ordering::Acquire) && std::thread::current().id() != self.owner {
            self.entered.store(true, Ordering::Release);
            stall::wait_for_release(&self.hold, &self.progress, std::thread::yield_now);
        }
    }
    fn process_with_key(&mut self, io: &mut [Vec<f32>], _: &[Vec<f32>], n: usize) {
        self.process(io, n);
    }
}

/// `a_keyed_strip_returning_after_w_moves_its_key_delay_inside_an_interval` as the record states it:
/// a keyed phase-1 strip is held on a stalled render worker (its insert does not return from
/// `process`) for many blocks, on the task graph; meanwhile its key source's latency changes, and
/// the strip's key alignment is kept (its preparation is blocked while it is away). When the worker
/// is released and the strip comes home and renders, its key delay moves and its key line resumes
/// after the gap: a change with a gap. One worker; the held strip's cost history is longer than any
/// deadline, so the callback never renders it inline, and the deterministic deadline seam
/// (`hold_until_alone`) ends each block once only the held strip is unresolved: no clock decides
/// anything. Negative control: key lines unobserved (`KeyLine::apply` writing into a scratch
/// `StripHeard`).
#[test]
fn a_keyed_strip_held_on_a_stalled_worker_returns_inside_an_interval() {
    use transit_model::{KeyFrom, KeySource, Tap};
    let _switch = crate::strip_pool::switches();
    let mut rig = PlanRig::new(BLOCK);
    let mut s = session();
    let source = add_dc_track(&mut s, 0.25, 48_000);
    s.track_mut(source).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
    let source_figure = Arc::new(AtomicUsize::new(300));
    rig.fakes.push((source, 0, Box::new(Latent(Arc::clone(&source_figure)))));
    let keyed = add_dc_track(&mut s, 0.25, 48_000);
    let mut ins = Insert::new("gain");
    ins.key = Some(KeySource { from: KeyFrom::Track(source), tap: Tap::Post });
    s.track_mut(keyed).unwrap().mixer.inserts[0] = Some(ins);
    let (hold, entered, progress) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
    let owner = std::thread::current().id();
    rig.fakes.push((keyed, 0, Box::new(HoldKey { hold: Arc::clone(&hold), entered: Arc::clone(&entered), progress: Arc::clone(&progress), owner })));
    for _ in 0..3 {
        add_dc_track(&mut s, 0.25, 48_000);
    }
    rig.publish(&s);
    let at = rig.eng.strip_index(keyed).unwrap();
    rig.eng.start_render_workers_with(64, 1);
    rig.eng.seed_strip_costs(Duration::from_nanos(1));
    hold_for_a_worker(&mut rig, at);
    // Both switches set here, under `SWITCH`: another test may have left the task graph off (the
    // keyed plan would then render serially on this thread), and the test assumed the default.
    MixEngine::force_serial(false);
    MixEngine::force_graph(true);
    MixEngine::force_tail(false);
    mark_audio_thread();
    let mut pos = 0;
    settle(&mut rig, &mut pos);
    let taken = path(&rig);
    hold.store(true, Ordering::Release);
    // Render until a worker, not this thread, has entered the hold: a block that rendered the strip
    // here (a cell conflict; it never holds on this thread) is followed by another, at most 16. Each
    // block is the owner's progress, which renews the hold's hang bound.
    let mut tries = 0;
    let mut watchdog = stall::Watchdog::new(progress.load(Ordering::Acquire));
    let start = std::time::Instant::now();
    // timing: stall-bound; waits for a worker to enter its hold, a deadlock watchdog only.
    while !entered.load(Ordering::Acquire) {
        if !rig.eng.strip_claimed(at) {
            assert!(tries < 16, "no worker took the keyed strip in 16 blocks (path {})", path(&rig));
            tries += 1;
            block(&mut rig, &mut pos);
            progress.fetch_add(1, Ordering::Release);
        }
        assert!(!watchdog.stalled(|| progress.load(Ordering::Acquire), || start.elapsed()), "the claiming worker never entered the hold");
        std::thread::yield_now();
    }
    source_figure.store(600, Ordering::Relaxed);
    let mut away = Vec::new();
    for _ in 0..6 {
        away.push(block(&mut rig, &mut pos).changed);
        // The owner's progress, which renews the held worker's hang bound (`wait_for_release`).
        progress.fetch_add(1, Ordering::Release);
    }
    let held = rig.eng.strip_claimed(at);
    hold.store(false, Ordering::Release);
    // timing: stall-bound; waits for the released worker to finish, a deadlock watchdog only.
    let start = std::time::Instant::now();
    while rig.eng.strip_claimed(at) {
        assert!(start.elapsed() < stall::HANG, "the released worker never finished");
        std::thread::yield_now();
    }
    // Every block now waits for all its strips, the released one included.
    rig.eng.hold_until_alone(&[]);
    let mut back = None;
    for _ in 0..4 {
        let b = block(&mut rig, &mut pos);
        if b.changed {
            back = Some(b);
            break;
        }
    }
    rig.eng.clock_deadline();
    done();
    drop(rig.eng.into_retired());
    assert_eq!(taken, PATH_GRAPH, "the task graph, tail graph off");
    assert!(held, "the keyed strip was held on its worker");
    let back = back.expect("the keyed strip's return is a change");
    assert!(back.gap, "its key line kept samples through the gap: {back:?}");
}
