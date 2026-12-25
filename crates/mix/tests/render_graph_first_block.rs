//! The allocation gate of the worker graph from the first block (#874): the callback is measured
//! from the first block after the render workers start, with no unmeasured warm-up, and from the
//! adoption of a plan that adds a strip (a cell index no earlier plan used). A warm-up hides a
//! first-use allocation by construction: on macOS std's `Mutex` makes its pthread mutex at its
//! first lock, so a strip pool cell first locked on the callback allocates once. Under the
//! `testing` feature every platform does what macOS does there (a cell's first lock makes a 64-byte
//! box), so this gate catches a regression of that class on every CI runner.
//!
//! The strips' deadline is far: `finish` waits for every worker, so every strip is sent and
//! mixed in every block whatever the host's speed. The allocation count does not depend on it.
// Its own test binary: it measures the first block after the workers start, which other tests in the process could warm up.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[allow(dead_code)]
mod common;

use common::workers::{CONTINUITY, ContinuityPlugin, Player, Rig, Shared, become_callback};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use transit_mix::{Adoption, InstanceSpec, MixEngine, NewInstance, PlanGeneration, SlotGen, create_instance};
use transit_model::{ChannelFormat, Insert, KeyFrom, KeySource, Tap, TrackKind};
use transit_rt::testing::{AllocStats, measure};

/// The graph's switch and the serial switch are process-wide: the tests take turns.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const FRAMES: usize = 128;
const INSTRUMENTS: usize = 6;
/// A strips' deadline no render reaches: `finish` waits for every worker.
const FAR: Duration = Duration::from_secs(60);
/// Blocks measured from the first one, and after the adoption.
const BLOCKS: u64 = 200;

fn ducker(from: transit_model::TrackId) -> Insert {
    let mut c = Insert::new("compressor");
    for p in transit_dsp::plugin_info("compressor").unwrap().params {
        c.params.insert(p.id.to_string(), p.default);
    }
    c.key = Some(KeySource { from: KeyFrom::Track(from), tap: Tap::Post });
    c
}

/// Six continuity instruments; 1 and 2 keyed from 0, 4 keyed from 3; 5 unrelated (the keyed plan of
/// `render_graph.rs`). `None` workers: the host's count. `None` when no worker could start.
fn keyed_rig(workers: Option<usize>) -> Option<Rig> {
    let (mut s, ids) = common::workers::session(INSTRUMENTS, 0);
    for (to, from) in [(1, 0), (2, 0), (4, 3)] {
        s.track_mut(ids[to]).unwrap().mixer.inserts[0] = Some(ducker(ids[from]));
    }
    let mut rig = Rig::with_session(s, ids, FRAMES, |_| None);
    let started = match workers {
        Some(w) => rig.mix.start_render_workers_with(64, w),
        None => rig.mix.start_render_workers(64),
    };
    if started == 0 {
        return None;
    }
    // The process's `TRANSIT_RENDER_GRAPH` is read at the first worker start; this rig is for the
    // graph path.
    MixEngine::force_graph(true);
    rig.mix.set_strip_deadline(Some(FAR));
    Some(rig)
}

fn graph_on() {
    MixEngine::force_serial(false);
    MixEngine::force_graph(true);
}

fn graph_off() {
    MixEngine::force_graph(false);
    MixEngine::force_serial(true);
}

fn add(total: &mut AllocStats, s: AllocStats) {
    total.allocs += s.allocs;
    total.frees += s.frees;
    total.bytes += s.bytes;
}

/// Measures `BLOCKS` callback blocks with live MIDI from block `from` on, every block.
fn measured_blocks(rig: &mut Rig, player: &mut Player, from: u64, total: &mut AllocStats) {
    for b in from..from + BLOCKS {
        let ((), s) = measure(|| {
            player.play(rig, b);
            rig.block();
        });
        if !s.is_zero() {
            println!("block {b}: {s:?}");
        }
        add(total, s);
    }
}

/// The callback at `workers` render workers, measured from the first block after they start.
fn allocates_nothing_from_the_first_block(workers: Option<usize>) {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    graph_on();
    let Some(rig) = keyed_rig(workers) else {
        graph_off();
        return;
    };
    let (stats, rendered, on_worker, pooled) = std::thread::spawn(move || {
        let mut rig = rig;
        become_callback();
        let mut player = Player::new(INSTRUMENTS, 9);
        let mut stats = AllocStats::default();
        measured_blocks(&mut rig, &mut player, 0, &mut stats);
        player.release_all(&mut rig);
        rig.block();
        transit_mix::unmark_audio_thread();
        let rendered: Vec<u64> = rig.shared.iter().map(|s| s.on_worker.load(Ordering::Relaxed) + s.on_callback.load(Ordering::Relaxed)).collect();
        let on_worker: u64 = rig.shared.iter().map(|s| s.on_worker.load(Ordering::Relaxed)).sum();
        let pooled = rig.mix.strip_faults().unwrap().snapshot().blocks;
        drop(rig.mix.into_retired());
        (stats, rendered, on_worker, pooled)
    })
    .join()
    .unwrap();
    graph_off();
    println!("{workers:?} workers: renders per instrument {rendered:?}");
    assert!(rendered.iter().all(|&n| n > 0), "every strip rendered in the measured blocks: {rendered:?}");
    // Not a serial fallback on the callback, which would also render every strip: the blocks went
    // through the pool and the workers rendered.
    assert!(pooled > 0 && on_worker > 0, "the pool path ran: {pooled} pool blocks, {on_worker} worker renders");
    assert!(stats.is_zero(), "{workers:?} workers: the callback allocated or freed from the first block: {stats:?}");
}

// timing: far-deadline every strip is waited for; the allocation count does not depend on scheduling
#[test]
fn the_callback_allocates_nothing_from_the_first_block() {
    allocates_nothing_from_the_first_block(None);
}

// timing: far-deadline as above, at one worker
#[test]
fn the_callback_allocates_nothing_from_the_first_block_1_worker() {
    allocates_nothing_from_the_first_block(Some(1));
}

// timing: far-deadline as above, at two workers
#[test]
fn the_callback_allocates_nothing_from_the_first_block_2_workers() {
    allocates_nothing_from_the_first_block(Some(2));
}

// timing: far-deadline as above, at three workers (the default on a four-core host)
#[test]
fn the_callback_allocates_nothing_from_the_first_block_3_workers() {
    allocates_nothing_from_the_first_block(Some(3));
}

// timing: far-deadline as above, at four workers
#[test]
fn the_callback_allocates_nothing_from_the_first_block_4_workers() {
    allocates_nothing_from_the_first_block(Some(4));
}

// timing: far-deadline as above, at eight workers
#[test]
fn the_callback_allocates_nothing_from_the_first_block_8_workers() {
    allocates_nothing_from_the_first_block(Some(8));
}

/// A later plan adds a seventh instrument: the plan has one more phase-1 strip, so the pool's cell
/// at the new last index is used for the first time after the adoption (the strips are indexed
/// anew by each plan; the added one need not take that index itself). The adoption and the blocks
/// after it are measured, as are the blocks before it from the first.
// timing: far-deadline every strip is waited for, so every strip is home at the adoption
#[test]
fn the_callback_allocates_nothing_when_a_later_plan_adds_a_strip() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    graph_on();
    let Some(rig) = keyed_rig(Some(2)) else {
        graph_off();
        return;
    };
    let (before, after, strips, renders) = std::thread::spawn(move || {
        let mut rig = rig;
        become_callback();
        let mut player = Player::new(INSTRUMENTS, 9);
        let mut before = AllocStats::default();
        measured_blocks(&mut rig, &mut player, 0, &mut before);
        // The far deadline waits for every strip: all are home after each block.
        let ((), s) = measure(|| assert!(rig.mix.render_workers_settled(), "every strip home"));
        add(&mut before, s);
        let was = rig.mix.strip_phases().0;
        // Control side (not measured): a plan with a seventh instrument.
        let mut session = rig.session.clone();
        let added = session.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        session.track_mut(added).unwrap().instrument = Some(Insert::new(CONTINUITY));
        let made: Arc<Mutex<Option<Arc<Shared>>>> = Arc::default();
        let m = Arc::clone(&made);
        let mut make = move |spec: &InstanceSpec, _: SlotGen| -> Option<NewInstance> {
            if spec.id == CONTINUITY {
                let shared = Shared::new();
                *m.lock().unwrap() = Some(Arc::clone(&shared));
                return Some(NewInstance { plugin: Box::new(ContinuityPlugin::new(shared, spec.ch, FRAMES)), refused_state: false });
            }
            create_instance(&spec.id, spec.state.as_deref(), common::workers::SR as f32, FRAMES, spec.ch)
        };
        let mut env = rig.comp.compile(Arc::new(session.clone()), rig.comp.active(), PlanGeneration::from_raw(2), &mut make).unwrap();
        let binding = *rig.comp.pending_bindings().unwrap().iter().find(|b| b.0 == added).unwrap();
        let shared = made.lock().unwrap().take().expect("the added instrument was made");
        // The audio side, measured: the adoption, then the first blocks with the new strip.
        let (adoption, s) = measure(|| rig.mix.adopt_plan(&mut env));
        let mut after = s;
        assert_eq!(adoption, Adoption::Adopted);
        let now = rig.mix.strip_phases().0;
        rig.session = session;
        rig.shared.push(Arc::clone(&shared));
        rig.bindings.push(binding);
        let mut player = Player::new(INSTRUMENTS + 1, 11);
        measured_blocks(&mut rig, &mut player, BLOCKS, &mut after);
        rig.comp.reclaim(env);
        player.release_all(&mut rig);
        rig.block();
        transit_mix::unmark_audio_thread();
        let renders = shared.on_worker.load(Ordering::Relaxed) + shared.on_callback.load(Ordering::Relaxed);
        drop(rig.mix.into_retired());
        (before, after, (was, now), renders)
    })
    .join()
    .unwrap();
    graph_off();
    println!("before {before:?}, after {after:?}, phase-1 strips {strips:?}, {renders} renders");
    assert!(strips == (INSTRUMENTS, INSTRUMENTS + 1), "the later plan has one more strip, a cell index no earlier plan used: {strips:?}");
    assert!(renders > 0, "the added strip rendered after the adoption");
    assert!(before.is_zero(), "the callback allocated or freed before the adoption: {before:?}");
    assert!(after.is_zero(), "the callback allocated or freed at or after the adoption of a plan with a new strip: {after:?}");
}
