//! The multicore strip render through a real `transit-rt` worker set (issue #124 slice 4, ADR
//! 0029): continuity with injected worker stalls and live MIDI through the deferred-MIDI ring,
//! the reentry guard, zero allocations on the callback, adoption while a worker holds a strip,
//! and retirement with quarantine.
//!
//! The binary gets `common`'s `transit_rt::testing::CountingAlloc` (`measure` counts this thread). `MixEngine::force_serial` is
//! process-wide, so the tests take turns.
// Its own test binary: it switches the process-wide serial path and relies on the other render switches' defaults.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[allow(dead_code)]
mod common;

use common::workers::{Player, Rig, Rng, assert_time_covered, become_callback, expect_from_the_start};
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use transit_mix::{Adoption, EventOutcome, InstanceSpec, MixEngine, NewInstance, RejectReason, SlotGen};
use transit_rt::testing::measure;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const FRAMES: usize = 128;
const INSTRUMENTS: usize = 6;

fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get)
}

/// A rig with render workers on, its strips' deadline at `deadline`.
fn rig(deadline: Duration) -> Option<Rig> {
    let mut rig = Rig::new(INSTRUMENTS, 0, FRAMES);
    if rig.mix.start_render_workers(64) == 0 {
        assert!(cores() < 2, "workers are expected on a machine with {} cores", cores());
        return None;
    }
    rig.mix.set_strip_deadline(Some(deadline));
    Some(rig)
}

/// Renders until every strip is home and has processed a few more blocks, paced so a stalled
/// worker can finish.
fn settle(rig: &mut Rig) {
    let start = Instant::now();
    while !rig.mix.render_workers_settled() {
        assert!(start.elapsed() < Duration::from_secs(10), "a worker never returned");
        std::thread::sleep(Duration::from_millis(1));
        rig.block();
    }
    for _ in 0..8 {
        rig.block();
    }
}

/// #124 gate 4 and gate 6 (continuity): many blocks of live notes and sustain pedal on six
/// instruments rendered by the worker set, with worker stalls injected (each makes its strip
/// `Late`, then `Busy` until the worker is back, so its live MIDI goes through the ring). No note
/// or pedal is left stuck, every hole in an instrument's time is a counted `Busy` or `Unstarted`
/// overrun, no instance is entered twice at once, and no event arrives out of order.
// timing: explicit-deadline injected 2-10 ms stalls against an explicit 1.5 ms deadline decide the overruns;
// the assertions are accounting identities and liveness over 3000 blocks, and the closing blocks run at a far deadline
#[test]
fn continuity_through_a_real_worker_set_with_stalls_and_live_midi() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    let Some(rig) = rig(Duration::from_micros(1500)) else {
        MixEngine::force_serial(true);
        return;
    };
    expect_from_the_start(&rig);
    let seeds: u64 = std::env::var("TRANSIT_WORKER_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(124);
    let rig = std::thread::spawn(move || {
        let mut rig = rig;
        become_callback();
        let mut player = Player::new(INSTRUMENTS, seeds);
        let mut rng = Rng::new(seeds ^ 0x5eed);
        let period = Duration::from_nanos(FRAMES as u64 * 1_000_000_000 / u64::from(common::workers::SR));
        let first = Instant::now();
        for b in 0..3000u64 {
            // Paced like a device: one block per period.
            if let Some(wait) = (first + period * u32::try_from(b).unwrap()).checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
            player.play(&mut rig, b);
            if rng.below(30) == 0 {
                let k = usize::try_from(rng.below(INSTRUMENTS as u64)).unwrap();
                rig.shared[k].stall_ns.store(2_000_000 + rng.below(8_000_000), Ordering::Relaxed);
            }
            rig.block();
        }
        for s in &rig.shared {
            s.stall_ns.store(0, Ordering::Relaxed);
        }
        player.release_all(&mut rig);
        // The closing blocks wait for every strip (a far deadline): no overrun in the last block, so
        // every hole is closed by a later render and no worker still holds a block when the reports
        // are read. At the test's short deadline the last block is clean only if the host is on time.
        rig.mix.set_strip_deadline(Some(Duration::from_secs(60)));
        settle(&mut rig);
        transit_mix::unmark_audio_thread();
        rig
    })
    .join()
    .unwrap();
    MixEngine::force_serial(true);
    let f = rig.mix.strip_faults().unwrap().snapshot();
    println!("{f:?}");
    let reports: Vec<_> = rig.shared.iter().map(|s| s.report()).collect();
    let hole_samples: u64 = reports.iter().map(|r| r.hole_samples).sum();
    let holes: u64 = reports.iter().map(|r| r.holes).sum();
    let on_worker: u64 = rig.shared.iter().map(|s| s.on_worker.load(Ordering::Relaxed)).sum();
    let zero_length: u64 = reports.iter().map(|r| r.faults.zero_length).sum();
    println!("holes {holes} ({hole_samples} samples); renders on a worker {on_worker}; zero-length notes {zero_length}");
    assert_time_covered(&rig);
    for (k, (r, s)) in reports.iter().zip(&rig.shared).enumerate() {
        assert_eq!((r.stuck_notes, r.stuck_pedals), (0, 0), "instrument {k}: {r:?}");
        let x = r.faults;
        assert_eq!((x.orphan_offs, x.overlaps, x.unsorted, x.out_of_block, x.restrikes), (0, 0, 0, 0, 0), "instrument {k}: {r:?}");
        assert_eq!(x.zero_length, 0, "instrument {k}: a carried note-off landed on its note-on's sample");
        assert_eq!(x.unrecorded, 0, "instrument {k}: the trace held everything");
        assert!(r.events > 0, "instrument {k} was played");
        assert_eq!(s.reentries.load(Ordering::Relaxed), 0, "instrument {k} was entered by two threads at once");
    }
    assert_eq!(f.conflicts, 0, "no refused cell borrow, no result of another block, no refused publisher call");
    assert!(f.overruns_late > 0 && f.overruns_busy > 0, "the stalls overran: {f:?}");
    // #169: with fewer strips than the report lists, the per-strip figures attribute every overrun,
    // each to an instrument track; every late result was retired (every block finished, then
    // settled), so each `Late` overrun has exactly one lateness.
    let listed: u64 = f.top_strips.iter().flatten().map(transit_mix::StripFigure::overruns).sum();
    assert_eq!(listed, f.overruns(), "every overrun has its strip: {:?}", f.top_strips);
    assert!(f.top_strips.iter().flatten().all(|s| (s.track as usize) < INSTRUMENTS), "named by track index: {:?}", f.top_strips);
    assert_eq!(f.lateness.iter().sum::<u64>(), f.overruns_late, "one lateness per late overrun: {f:?}");
    assert!(f.midi_deferred > 0, "live MIDI went through the ring while a worker held a strip: {f:?}");
    assert!(on_worker > 0, "the workers rendered");
    assert_eq!(rig.marked, f.overrun_blocks, "every block with an overrun is reported for the take journal, and only those");
    assert_eq!(
        hole_samples,
        (f.overruns_busy + f.overruns_unstarted) * FRAMES as u64,
        "every hole in an instrument's time is a counted busy or unstarted overrun, and every such overrun a hole: {f:?}"
    );
    let retired = rig.mix.into_retired();
    assert_eq!(retired.instances().len(), INSTRUMENTS, "every strip came home");
}

/// The continuity accounting from the first block (macOS 2026-10-30, E49 recurrence): strips
/// that never start on the first blocks, before their instrument has rendered anything, are holes
/// counted like any other `Unstarted` overrun. Held by construction, not by the host's speed: two
/// workers are each held inside the first strip they take, so the other strips (with no cost
/// history, never admitted inline) are taken back unstarted on every block until the holds end.
// timing: held-worker both workers are held inside the first strip each takes;
// the other four strips never start, whenever the workers wake, and no assertion needs to know which were taken
#[test]
fn strips_unstarted_before_their_first_render_are_holes_too() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    let mut rig = Rig::new(INSTRUMENTS, 0, FRAMES);
    assert_eq!(rig.mix.start_render_workers_with(64, 2), 2);
    rig.mix.set_strip_deadline(Some(Duration::from_micros(500)));
    expect_from_the_start(&rig);
    for s in &rig.shared {
        s.hold.store(true, Ordering::Release);
    }
    become_callback();
    let mut rig = rig;
    for _ in 0..16 {
        rig.block();
    }
    for s in &rig.shared {
        s.hold.store(false, Ordering::Release);
    }
    // The closing blocks wait for every strip (a far deadline): no overrun in the last block, so
    // every hole is closed by a later render and no worker still holds a block when the reports
    // are read. At the test's short deadline the last block is clean only if the host is on time.
    rig.mix.set_strip_deadline(Some(Duration::from_secs(60)));
    settle(&mut rig);
    transit_mix::unmark_audio_thread();
    MixEngine::force_serial(true);
    let f = rig.mix.strip_faults().unwrap().snapshot();
    println!("{f:?}");
    // At most two strips are taken (one per worker, held); the other four never start.
    assert!(f.overruns_unstarted >= 4 * 16, "the strips no worker took were taken back unstarted: {f:?}");
    let hole_samples: u64 = rig.shared.iter().map(|s| s.report().hole_samples).sum();
    assert_eq!(
        hole_samples,
        (f.overruns_busy + f.overruns_unstarted) * FRAMES as u64,
        "every busy or unstarted overrun is a hole, the ones before an instrument's first render too: {f:?}"
    );
    assert_time_covered(&rig);
    drop(rig.mix.into_retired());
}

/// The callback allocates and frees nothing with the worker set on: begin, deliver, publish,
/// wake, finish, inline renders, overruns, live MIDI parked for an away strip and delivered
/// later (the allocation-armed pool test on the new path).
// timing: explicit-deadline injected 1-4 ms stalls against an explicit 0.8 ms deadline make the overrun paths run;
// the allocation count does not depend on which strip misses
#[test]
fn the_callback_allocates_nothing_with_render_workers() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    let Some(mut rig) = rig(Duration::from_micros(800)) else {
        MixEngine::force_serial(true);
        return;
    };
    // #254: both changes fall in the allocation-armed window, between host boundaries.
    rig.session.tempo.set_tempo(1100, 150.0).unwrap();
    rig.session.tempo.set_tempo(1301, 100.0).unwrap();
    let mut none = |_: &InstanceSpec, _: SlotGen| None;
    let mut env =
        rig.comp.compile(std::sync::Arc::new(rig.session.clone()), rig.comp.active(), transit_mix::PlanGeneration::from_raw(2), &mut none).unwrap();
    assert_eq!(rig.mix.adopt_plan(&mut env), Adoption::Adopted);
    rig.comp.reclaim(env);
    let (stats, f) = std::thread::spawn(move || {
        let mut rig = rig;
        become_callback();
        let mut player = Player::new(INSTRUMENTS, 7);
        let mut rng = Rng::new(77);
        // Warm up: the first blocks chase controllers and fill the cost estimates.
        for b in 0..200 {
            player.play(&mut rig, b);
            rig.block();
        }
        let ((), stats) = measure(|| {
            for b in 200..1400u64 {
                player.play(&mut rig, b);
                if rng.below(20) == 0 {
                    let k = usize::try_from(rng.below(INSTRUMENTS as u64)).unwrap();
                    rig.shared[k].stall_ns.store(1_000_000 + rng.below(3_000_000), Ordering::Relaxed);
                }
                rig.block();
                if b % 3 == 0 {
                    std::thread::sleep(Duration::from_micros(500));
                }
            }
        });
        for s in &rig.shared {
            s.stall_ns.store(0, Ordering::Relaxed);
        }
        player.release_all(&mut rig);
        settle(&mut rig);
        transit_mix::unmark_audio_thread();
        let f = rig.mix.strip_faults().unwrap().snapshot();
        drop(rig.mix.into_retired());
        (stats, f)
    })
    .join()
    .unwrap();
    MixEngine::force_serial(true);
    println!("{f:?}");
    assert!(f.overruns() > 0 && f.midi_deferred > 0, "the overrun and deferred-MIDI paths ran: {f:?}");
    assert!(stats.is_zero(), "the callback allocated or freed: {stats:?}");
}

/// The allocation gate above from the first block (#874): no unmeasured warm-up, so a first use on
/// the callback (a strip pool cell's first lock, which macOS makes then and the `testing` feature
/// makes on every platform) cannot hide in one. The plain pool path (no keys, so not the task graph
/// of `render_graph_first_block.rs`).
// timing: far-deadline every strip is waited for; the allocation count does not depend on scheduling
#[test]
fn the_callback_allocates_nothing_with_render_workers_from_the_first_block() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    let Some(rig) = rig(Duration::from_secs(60)) else {
        MixEngine::force_serial(true);
        return;
    };
    let (stats, rendered, on_worker, pooled) = std::thread::spawn(move || {
        let mut rig = rig;
        become_callback();
        let mut player = Player::new(INSTRUMENTS, 7);
        let ((), stats) = measure(|| {
            for b in 0..200 {
                player.play(&mut rig, b);
                rig.block();
            }
        });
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
    MixEngine::force_serial(true);
    assert!(rendered.iter().all(|&n| n > 0), "every strip rendered in the measured blocks: {rendered:?}");
    // Not a serial fallback on the callback, which would also render every strip: the blocks went
    // through the pool and the workers rendered.
    assert!(pooled > 0 && on_worker > 0, "the pool path ran: {pooled} pool blocks, {on_worker} worker renders");
    assert!(stats.is_zero(), "the callback allocated or freed from the first block: {stats:?}");
}

/// A plan waits while a worker holds a strip (the strip cannot move): `adopt_plan` refuses it
/// with `StripsInFlight`, `render_workers_settled` says why, and once the worker is back the same
/// plan is adopted. Events for the away strip are checked (a stale binding is refused) and
/// parked, then delivered when it is back.
#[test]
fn a_plan_waits_while_a_worker_holds_a_strip() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    let Some(mut rig) = rig(Duration::from_micros(500)) else {
        MixEngine::force_serial(true);
        return;
    };
    become_callback();
    for _ in 0..20 {
        rig.block();
    }
    // The worker is held inside strip 2's plug-in until the test lets it go, and the test waits
    // for that hold itself (the completion signal), not for any strip to be away: on a slow host
    // another strip can be late in the block the loop ends on while strip 2 renders inline, and
    // that late strip is home again before the adoption below (E49 recurrence, macOS 2026-10-30).
    rig.shared[2].hold.store(true, Ordering::Release);
    let mut blocks = 0u32;
    while !rig.shared[2].holding.load(Ordering::Acquire) {
        blocks += 1;
        assert!(blocks < 100_000, "no worker ever took the held strip");
        rig.block();
    }
    assert!(!rig.mix.render_workers_settled(), "a worker holds strip 2");
    // Away: an event with a stale binding is refused; the right one is parked as `Queued`.
    let mut stale = rig.bindings[2];
    stale.2 = SlotGen::VACANT;
    let good = rig.bindings[2];
    rig.bindings[2] = stale;
    assert_eq!(rig.note_on(2, 3, 60), EventOutcome::StaleBinding);
    rig.bindings[2] = good;
    assert_eq!(rig.note_on(2, 3, 60), EventOutcome::Queued);
    // A new plan (a fader move) is refused while the strip is away.
    let mut s = rig.session.clone();
    let t = rig.bindings[0].0;
    s.track_mut(t).unwrap().mixer.volume_db = -3.0;
    let mut none = |_: &InstanceSpec, _: SlotGen| -> Option<NewInstance> { None };
    let mut env = rig.comp.compile(std::sync::Arc::new(s), rig.comp.active(), transit_mix::PlanGeneration::from_raw(2), &mut none).unwrap();
    assert_eq!(rig.mix.adopt_plan(&mut env), Adoption::Rejected(RejectReason::StripsInFlight));
    rig.comp.reclaim(env);
    rig.shared[2].hold.store(false, Ordering::Release);
    // The closing blocks wait for every strip (a far deadline), so the coverage check below does not
    // depend on the strip being on time in the last block (E49, #226).
    rig.mix.set_strip_deadline(Some(Duration::from_secs(60)));
    settle(&mut rig);
    let mut s = rig.session.clone();
    s.track_mut(t).unwrap().mixer.volume_db = -3.0;
    let mut env = rig.comp.compile(std::sync::Arc::new(s), rig.comp.active(), transit_mix::PlanGeneration::from_raw(3), &mut none).unwrap();
    assert_eq!(rig.mix.adopt_plan(&mut env), Adoption::Adopted, "adopted once every strip is home");
    rig.comp.reclaim(env);
    assert!(rig.note_off(2, 0, 60).accepted());
    for _ in 0..4 {
        rig.block();
    }
    let r = rig.shared[2].report();
    let trace: Vec<_> = rig.shared[2].inst.lock().unwrap().trace().iter().map(|l| (l.event.status & 0xF0, l.event.data1)).collect();
    assert!(trace.contains(&(0x90, 60)) && trace.contains(&(0x80, 60)), "the parked note-on reached the instrument when it was back: {trace:?}");
    assert_eq!(r.stuck_notes, 0, "{r:?}");
    transit_mix::unmark_audio_thread();
    MixEngine::force_serial(true);
    drop(rig.mix.into_retired());
}

/// #213: a strip a worker holds for longer than `HELD_SECS` of blocks is reported held (the
/// unresponsive marker's worker cause); a strip that is only late for a block or two, and every
/// strip once the worker is back, is not. The reader is relaxed loads, off the audio thread.
#[test]
fn a_strip_a_worker_holds_past_the_limit_is_reported_held_and_clears_when_it_is_back() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    let Some(mut rig) = rig(Duration::from_micros(500)) else {
        MixEngine::force_serial(true);
        return;
    };
    become_callback();
    let reader = rig.mix.strip_faults().expect("a worker set has a reader");
    for _ in 0..20 {
        rig.block();
    }
    assert!(reader.held_tracks().is_empty(), "nothing is held while every strip is home");
    // The worker is held inside the plug-in until the test lets it go, so the count of blocks, not
    // the host's speed, decides when the strip is reported.
    rig.shared[2].hold.store(true, Ordering::Release);
    let mut blocks = 0u32;
    while reader.held_tracks().is_empty() {
        blocks += 1;
        assert!(blocks < 1_000_000, "the held strip was never reported");
        rig.block();
    }
    assert_eq!(reader.held_tracks(), [rig.bindings[2].0.0], "only the track the worker holds");
    rig.shared[2].hold.store(false, Ordering::Release);
    settle(&mut rig);
    assert!(reader.held_tracks().is_empty(), "back home: no longer held");
    transit_mix::unmark_audio_thread();
    MixEngine::force_serial(true);
    drop(rig.mix.into_retired());
}

/// #213: a strip that is late on every block (sustained overload) but comes home before the next
/// one is never reported held, however many blocks that goes on: the count grows only while the
/// strip never comes home. Block counts and observable state only.
#[test]
fn a_strip_that_is_late_every_block_is_not_reported_held() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    let Some(mut rig) = rig(Duration::from_micros(500)) else {
        MixEngine::force_serial(true);
        return;
    };
    become_callback();
    let reader = rig.mix.strip_faults().expect("a worker set has a reader");
    let (frames, rate) = (rig.frames as u64, 48_000u64);
    let limit_blocks = u64::from(transit_mix::HELD_SECS) * rate / frames;
    let sh = std::sync::Arc::clone(&rig.shared[2]);
    for n in 0..limit_blocks * 2 {
        sh.hold.store(true, Ordering::Release);
        rig.block();
        // The worker finishes after the deadline, and the strip is home again before the next block.
        sh.hold.store(false, Ordering::Release);
        settle_home(&mut rig);
        assert!(reader.held_tracks().is_empty(), "block {n}: late every block is not held");
    }
    let f = reader.snapshot();
    assert!(f.overruns_late + f.overruns_busy > 0, "the strip really was late: {f:?}");
    transit_mix::unmark_audio_thread();
    MixEngine::force_serial(true);
    drop(rig.mix.into_retired());
}

/// Holds strip `k`'s worker inside its plug-in and renders blocks until that worker is there (its
/// `holding` signal), so the strip is away by construction and stays away until the test clears
/// `hold`: the wait is on the strip the test asserts about, never on "some strip is away" (on a
/// slow host another strip can be the late one while `k` renders inline, E49, #226).
fn hold_until_away(rig: &mut Rig, k: usize) {
    rig.shared[k].hold.store(true, Ordering::Release);
    let start = Instant::now();
    while !rig.shared[k].holding.load(Ordering::Acquire) {
        assert!(start.elapsed() < Duration::from_secs(10), "no worker ever took held strip {k}");
        rig.block();
    }
    assert!(!rig.mix.render_workers_settled(), "a worker holds strip {k}");
}

/// Waits until every strip is home, rendering nothing.
fn settle_home(rig: &mut Rig) {
    let start = Instant::now();
    while !rig.mix.render_workers_settled() {
        assert!(start.elapsed() < Duration::from_secs(10), "a worker never returned");
        // timing: sleep-ok paces a wait for the released worker; measures nothing
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Gate 5 through the engine: retirement waits for each worker within a bound; a worker still
/// inside a plug-in is quarantined (its strip stays in its leaked cell, never freed or reused;
/// the log names the track and its plug-ins) and every other strip comes home.
#[test]
fn retirement_quarantines_a_worker_that_does_not_return() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    let Some(rig) = rig(Duration::from_micros(500)) else {
        MixEngine::force_serial(true);
        return;
    };
    let rig = std::thread::spawn(move || {
        let mut rig = rig;
        become_callback();
        for _ in 0..20 {
            rig.block();
        }
        // Strip 4's worker stays inside the plug-in until the test lets it go (after retirement),
        // so it is the one quarantined whatever the host's speed.
        hold_until_away(&mut rig, 4);
        transit_mix::unmark_audio_thread();
        rig
    })
    .join()
    .unwrap();
    MixEngine::force_serial(true);
    let retired = rig.mix.into_retired();
    let instances = retired.instances();
    let still_held = rig.shared[4].holding.load(Ordering::Acquire);
    rig.shared[4].hold.store(false, Ordering::Release);
    assert!(still_held, "the worker was still inside strip 4's plug-in at retirement");
    assert_eq!(instances.len(), INSTRUMENTS - 1, "the quarantined strip stays in its cell: {instances:?}");
    assert!(!instances.iter().any(|b| b.0 == rig.bindings[4].0), "the quarantined instance is never handed back");
}

/// Stop (or panic) while a worker holds a strip: the strip is reset when it is back, and a note
/// parked for it before the stop never starts after it.
#[test]
fn stop_while_a_strip_is_away_drops_what_was_parked_for_it() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    let Some(mut rig) = rig(Duration::from_micros(500)) else {
        MixEngine::force_serial(true);
        return;
    };
    become_callback();
    for _ in 0..20 {
        rig.block();
    }
    hold_until_away(&mut rig, 1);
    assert_eq!(rig.note_on(1, 0, 70), EventOutcome::Queued, "parked while away");
    rig.mix.reset();
    rig.shared[1].hold.store(false, Ordering::Release);
    // The closing blocks wait for every strip (a far deadline), so the coverage check below does not
    // depend on the strip being on time in the last block (E49, #226).
    rig.mix.set_strip_deadline(Some(Duration::from_secs(60)));
    settle(&mut rig);
    let trace: Vec<_> = rig.shared[1].inst.lock().unwrap().trace().iter().map(|l| (l.event.status & 0xF0, l.event.data1)).collect();
    assert!(!trace.contains(&(0x90, 70)), "a note parked before the stop started after it: {trace:?}");
    assert_eq!(rig.shared[1].report().stuck_notes, 0);
    transit_mix::unmark_audio_thread();
    MixEngine::force_serial(true);
    drop(rig.mix.into_retired());
}

/// A strip away for many blocks while its player keeps playing: the deferred-MIDI ring overflows
/// (note-ons dropped first, every release kept, a silence past that), and still no note or pedal
/// is stuck once the strip is back.
#[test]
fn an_overflowing_ring_while_a_strip_is_away_leaves_nothing_stuck() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    let Some(mut rig) = rig(Duration::from_micros(500)) else {
        MixEngine::force_serial(true);
        return;
    };
    become_callback();
    for _ in 0..20 {
        rig.block();
    }
    // Strip 3 is held away for the whole burst (released below), not for a stall a slow host can
    // outlast.
    hold_until_away(&mut rig, 3);
    // Forty blocks of dense playing on the away strip: eight notes struck and released per block
    // and the pedal pressed and lifted.
    for b in 0..40u8 {
        for n in 0..8u8 {
            let key = 30 + (b % 4) * 8 + n;
            assert!(rig.note_on(3, u32::from(n) * 4, key).accepted());
            assert!(rig.note_off(3, u32::from(n) * 4 + 2, key).accepted());
        }
        assert!(rig.pedal(3, 60, b % 2 == 0).accepted());
        rig.block();
    }
    assert!(rig.shared[3].holding.load(Ordering::Acquire), "strip 3 was away for the whole burst");
    assert!(rig.pedal(3, 0, false).accepted());
    rig.shared[3].hold.store(false, Ordering::Release);
    // The closing blocks wait for every strip (a far deadline), so the coverage check below does not
    // depend on the strip being on time in the last block (E49, #226).
    rig.mix.set_strip_deadline(Some(Duration::from_secs(60)));
    settle(&mut rig);
    let f = rig.mix.strip_faults().unwrap().snapshot();
    let r = rig.shared[3].report();
    println!("{f:?}\n{r:?}");
    assert!(f.midi_dropped > 0, "the ring overflowed: {f:?}");
    assert_eq!((r.stuck_notes, r.stuck_pedals), (0, 0), "{r:?}");
    assert_eq!((r.faults.orphan_offs, r.faults.zero_length, r.faults.unsorted), (0, 0, 0), "{r:?}");
    transit_mix::unmark_audio_thread();
    MixEngine::force_serial(true);
    drop(rig.mix.into_retired());
}

/// Review F1: a strip that comes home between blocks (`render_workers_settled`, as playback's
/// service calls it every callback) delivers what was parked for it first, so the release that
/// arrives next is admitted behind its note-on (or pedal-down), never `Unmatched` ahead of it.
fn parked_then_settled_then_released(press: impl Fn(&mut Rig) -> EventOutcome, release: impl Fn(&mut Rig) -> EventOutcome) {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    let Some(mut rig) = rig(Duration::from_micros(500)) else {
        MixEngine::force_serial(true);
        return;
    };
    become_callback();
    for _ in 0..20 {
        rig.block();
    }
    hold_until_away(&mut rig, 2);
    assert_eq!(press(&mut rig), EventOutcome::Queued, "parked while away");
    // The worker is let go; the strip comes home between blocks, with no block rendered.
    rig.shared[2].hold.store(false, Ordering::Release);
    let start = Instant::now();
    // timing: stall-bound polls for the stalled worker; its only exit budget is the 10 s stall bound
    while !rig.mix.render_workers_settled() {
        assert!(start.elapsed() < Duration::from_secs(10), "the worker never returned");
        std::thread::sleep(Duration::from_millis(5));
    }
    let off = release(&mut rig);
    assert!(off.accepted() && off != EventOutcome::Unmatched, "the release went ahead of what it releases: {off:?}");
    // The closing blocks wait for every strip (a far deadline), so the coverage check below does not
    // depend on the strip being on time in the last block (E49, #226).
    rig.mix.set_strip_deadline(Some(Duration::from_secs(60)));
    for _ in 0..16 {
        rig.block();
    }
    let r = rig.shared[2].report();
    assert_eq!((r.stuck_notes, r.stuck_pedals), (0, 0), "{r:?}");
    transit_mix::unmark_audio_thread();
    MixEngine::force_serial(true);
    drop(rig.mix.into_retired());
}

#[test]
fn a_note_parked_while_away_is_released_after_the_strip_comes_home_between_blocks() {
    parked_then_settled_then_released(|rig| rig.note_on(2, 0, 60), |rig| rig.note_off(2, 0, 60));
}

#[test]
fn a_pedal_parked_while_away_is_lifted_after_the_strip_comes_home_between_blocks() {
    parked_then_settled_then_released(|rig| rig.pedal(2, 0, true), |rig| rig.pedal(2, 0, false));
}

/// An `Unstarted` strip keeps its block's events in its instrument's queue; at its next block
/// they are overdue and land at offset 0. A note's on and off overdue together are split by one
/// sample (no zero-length note), as the ring does for a `Busy` strip.
#[test]
fn an_unstarted_strip_plays_its_overdue_notes_without_a_zero_length_one() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    // The outcome is forced by construction, not by scheduling: no worker at all, so a block
    // whose deadline has already passed takes every published strip back unrendered (admission
    // has no time left, and no thread can have claimed it): `Unstarted`, every strip, every round.
    let mut rig = Rig::new(INSTRUMENTS, 0, FRAMES);
    rig.mix.start_render_workers_with(64, 0);
    // A cost history for every strip, as a worker's render would leave (a strip without one is
    // never rendered inline).
    rig.mix.seed_strip_costs(Duration::from_micros(1));
    // Every other block has all the time it needs (the callback renders every strip inline, however
    // the machine is loaded), so only the forced blocks are unstarted.
    let ample = Duration::from_secs(30);
    rig.mix.set_strip_deadline(Some(ample));
    become_callback();
    for _ in 0..20 {
        rig.block();
    }
    for round in 0..50u8 {
        let key = 40 + round % 40;
        for k in 0..INSTRUMENTS {
            assert!(rig.note_on(k, 5, key).accepted());
            assert!(rig.note_off(k, 9, key).accepted());
        }
        // No time at all: every strip is taken back unrendered.
        rig.mix.set_strip_deadline(Some(Duration::ZERO));
        rig.block();
        rig.mix.set_strip_deadline(Some(ample));
        settle(&mut rig);
    }
    let f = rig.mix.strip_faults().unwrap().snapshot();
    assert_eq!(f.overruns_unstarted, 50 * INSTRUMENTS as u64, "every strip of every forced block was unstarted: {f:?}");
    for (k, s) in rig.shared.iter().enumerate() {
        let r = s.report();
        assert_eq!((r.stuck_notes, r.faults.zero_length, r.faults.unsorted), (0, 0, 0), "instrument {k}: {r:?}");
    }
    transit_mix::unmark_audio_thread();
    MixEngine::force_serial(true);
    drop(rig.mix.into_retired());
}

/// #257: the one-sample rule holds for a live note-off too. The overdue pair of a forced
/// `Unstarted` block lands at offsets 0 and 1, and that floor raises the next block's live note-on
/// at 0 onto offset 1, where its live note-off at 1 would land as well (a zero-length note). The
/// off moves one sample later, and the order of events is the order they were sent.
#[test]
fn a_live_note_off_raised_onto_its_note_on_moves_one_sample_later() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    // Forced by construction, not by scheduling: no worker, and a block with no time left takes
    // every published strip back unrendered; every other block has all the time it needs.
    let mut rig = Rig::new(INSTRUMENTS, 0, FRAMES);
    rig.mix.start_render_workers_with(64, 0);
    rig.mix.seed_strip_costs(Duration::from_micros(1));
    let ample = Duration::from_secs(30);
    rig.mix.set_strip_deadline(Some(ample));
    become_callback();
    for _ in 0..4 {
        rig.block();
    }
    for k in 0..INSTRUMENTS {
        assert!(rig.note_on(k, 5, 60).accepted() && rig.note_off(k, 9, 60).accepted());
    }
    rig.mix.set_strip_deadline(Some(Duration::ZERO));
    rig.block();
    rig.mix.set_strip_deadline(Some(ample));
    for k in 0..INSTRUMENTS {
        assert!(rig.note_on(k, 0, 62).accepted() && rig.note_off(k, 1, 62).accepted());
    }
    for _ in 0..4 {
        rig.block();
    }
    let f = rig.mix.strip_faults().unwrap().snapshot();
    assert_eq!(f.overruns_unstarted, INSTRUMENTS as u64, "every strip of the forced block was unstarted: {f:?}");
    for (k, s) in rig.shared.iter().enumerate() {
        // The notes only (the instrument's start-up reset controllers is not under test).
        let landed: Vec<_> = s
            .inst
            .lock()
            .unwrap()
            .trace()
            .iter()
            .map(|l| (l.event.status & 0xF0, l.event.data1, l.event.offset))
            .filter(|l| matches!(l.0, 0x80 | 0x90))
            .collect();
        assert_eq!(landed, [(0x90, 60, 0), (0x80, 60, 1), (0x90, 62, 1), (0x80, 62, 2)], "instrument {k}");
        let r = s.report();
        assert_eq!((r.stuck_notes, r.faults.zero_length, r.faults.unsorted), (0, 0, 0), "instrument {k}: {r:?}");
    }
    transit_mix::unmark_audio_thread();
    MixEngine::force_serial(true);
    drop(rig.mix.into_retired());
}

/// #168: a strip's first render is where a plug-in does its one-time load, and the callback
/// cannot bound an inline render once it has started, so a strip with no cost history is never
/// rendered inline: with no worker it is taken back unrendered (`Unstarted`, counted as refused
/// for no history), its plug-in untouched, whatever the time left. Under the old rule (an
/// estimate of zero fits any time left) the 20 ms block below rendered every strip inline and
/// the load landed on the callback.
#[test]
fn a_strip_with_no_cost_history_is_never_rendered_inline() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    // No worker: only the callback could render a strip, so every outcome is by construction.
    let mut rig = Rig::new(INSTRUMENTS, 0, FRAMES);
    rig.mix.start_render_workers_with(64, 0);
    rig.shared[2].load_ns.store(200_000_000, Ordering::Relaxed);
    become_callback();
    for k in 0..INSTRUMENTS {
        assert!(rig.note_on(k, 5, 60).accepted());
    }
    // A passed deadline, then 20 ms to spare (the deadline only bounds the refused strips' spin).
    rig.mix.set_strip_deadline(Some(Duration::ZERO));
    rig.block();
    rig.mix.set_strip_deadline(Some(Duration::from_millis(20)));
    rig.block();
    let f = rig.mix.strip_faults().unwrap().snapshot();
    let n = INSTRUMENTS as u64;
    assert_eq!((f.inline_renders, f.overruns_unstarted), (0, 2 * n), "{f:?}");
    assert_eq!(f.inline_refused_no_history, 2 * n, "every strip, both blocks, refused for no history: {f:?}");
    assert_eq!((f.inline_refused_worst_case, f.inline_refused_recent_overrun), (0, 0), "{f:?}");
    for (k, s) in rig.shared.iter().enumerate() {
        assert_eq!(s.on_callback.load(Ordering::Relaxed), 0, "instrument {k} was rendered on the callback");
    }
    assert_eq!(rig.shared[2].load_ns.load(Ordering::Relaxed), 200_000_000, "the one-time load never ran");
    // Once it has a history (seeded here as a worker's render would leave it), it renders inline,
    // and the notes held in its queue through the unstarted blocks play and release.
    rig.shared[2].load_ns.store(0, Ordering::Relaxed);
    rig.mix.seed_strip_costs(Duration::from_micros(1));
    rig.mix.set_strip_deadline(Some(Duration::from_secs(30)));
    for k in 0..INSTRUMENTS {
        assert!(rig.note_off(k, 9, 60).accepted());
    }
    for _ in 0..8 {
        rig.block();
    }
    let f = rig.mix.strip_faults().unwrap().snapshot();
    assert_eq!((f.inline_renders, f.overruns()), (8 * n, 2 * n), "{f:?}");
    for (k, s) in rig.shared.iter().enumerate() {
        let r = s.report();
        assert!(r.events > 0, "instrument {k} heard its notes");
        assert_eq!((r.stuck_notes, r.faults.zero_length, r.faults.unsorted), (0, 0, 0), "instrument {k}: {r:?}");
    }
    transit_mix::unmark_audio_thread();
    MixEngine::force_serial(true);
    drop(rig.mix.into_retired());
}

/// #168 review C1: the cost history belongs to the instance a strip index holds, not to the
/// index. With every strip's history seeded and no worker, a plan that loads a new instrument on
/// strip 2 (a long one-time load on its first render), and then one that swaps two tracks (their
/// strips trade indices), each make only the strips whose chain changed start again with no
/// history: they are counted as refused for no history and the new plug-in's load never runs on
/// the callback. Both blocks have a passed deadline, so the counts hold by construction.
#[test]
fn a_new_or_moved_chain_on_a_strip_starts_with_no_history() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    // No worker: only the callback could render a strip, so every outcome is by construction.
    let mut rig = Rig::new(INSTRUMENTS, 0, FRAMES);
    rig.mix.start_render_workers_with(64, 0);
    rig.mix.seed_strip_costs(Duration::from_micros(1));
    rig.mix.set_strip_deadline(Some(Duration::from_secs(30)));
    become_callback();
    for _ in 0..4 {
        rig.block();
    }
    let n = INSTRUMENTS as u64;
    let f0 = rig.mix.strip_faults().unwrap().snapshot();
    assert_eq!((f0.inline_renders, f0.overruns(), f0.inline_refused_no_history), (4 * n, 0, 0), "seeded: every strip inline: {f0:?}");

    // A new instrument instance on track 2, whose first render is a 200 ms load.
    let fresh = common::workers::Shared::new();
    fresh.load_ns.store(200_000_000, Ordering::Relaxed);
    let track = rig.bindings[2].0;
    let mut s = rig.session.clone();
    // Another plug-in id: the compiler keeps an instrument whose id is unchanged.
    s.track_mut(track).unwrap().instrument = Some(transit_model::Insert::new("clap:test.continuity.heavy"));
    let f = std::sync::Arc::clone(&fresh);
    let mut make = move |spec: &InstanceSpec, _: SlotGen| -> Option<NewInstance> {
        (spec.track == track).then(|| NewInstance {
            plugin: Box::new(common::workers::ContinuityPlugin::new(std::sync::Arc::clone(&f), spec.ch, FRAMES)),
            refused_state: false,
        })
    };
    let mut env = rig.comp.compile(std::sync::Arc::new(s.clone()), rig.comp.active(), transit_mix::PlanGeneration::from_raw(2), &mut make).unwrap();
    assert_eq!(rig.mix.adopt_plan(&mut env), Adoption::Adopted);
    rig.comp.reclaim(env);
    rig.session = s;
    // A passed deadline: nothing renders, and the history check comes before the time left, so
    // the refusals are counted by construction, whatever the scheduling.
    rig.mix.set_strip_deadline(Some(Duration::ZERO));
    rig.block();
    let f1 = rig.mix.strip_faults().unwrap().snapshot();
    assert_eq!(f1.inline_refused_no_history, 1, "only the strip with the new instrument: {f1:?}");
    assert_eq!((f1.inline_renders - f0.inline_renders, f1.overruns_unstarted), (0, n), "{f1:?}");
    assert_eq!(fresh.on_callback.load(Ordering::Relaxed), 0, "the new instrument was rendered on the callback");
    assert_eq!(fresh.load_ns.load(Ordering::Relaxed), 200_000_000, "its one-time load never ran");
    fresh.load_ns.store(0, Ordering::Relaxed);

    // Two tracks swapped: their strips trade indices, so each index holds another chain.
    let mut s = rig.session.clone();
    s.tracks.swap(0, 1);
    let mut none = |_: &InstanceSpec, _: SlotGen| -> Option<NewInstance> { None };
    let mut env = rig.comp.compile(std::sync::Arc::new(s.clone()), rig.comp.active(), transit_mix::PlanGeneration::from_raw(3), &mut none).unwrap();
    assert_eq!(rig.mix.adopt_plan(&mut env), Adoption::Adopted);
    rig.comp.reclaim(env);
    rig.session = s;
    let before = [0, 1].map(|k| rig.shared[k].on_callback.load(Ordering::Relaxed));
    rig.block();
    let f2 = rig.mix.strip_faults().unwrap().snapshot();
    // Strip 2 is still without history (nothing rendered it), and the two moved strips join it.
    assert_eq!(f2.inline_refused_no_history - f1.inline_refused_no_history, 3, "{f2:?}");
    assert_eq!(f2.inline_renders, f1.inline_renders, "{f2:?}");
    assert_eq!([0, 1].map(|k| rig.shared[k].on_callback.load(Ordering::Relaxed)), before, "the moved strips were not rendered inline");
    // With a history again (seeded, as a render would leave it) and time to spare, every strip
    // renders inline.
    rig.mix.seed_strip_costs(Duration::from_micros(1));
    rig.mix.set_strip_deadline(Some(Duration::from_secs(30)));
    rig.block();
    let f3 = rig.mix.strip_faults().unwrap().snapshot();
    assert_eq!((f3.inline_renders - f2.inline_renders, f3.inline_refused_no_history), (n, f2.inline_refused_no_history), "{f3:?}");
    transit_mix::unmark_audio_thread();
    MixEngine::force_serial(true);
    drop(rig.mix.into_retired());
}

/// #168, the other half: a strip whose first render is a long one-time load gets it on a worker
/// (with no history it cannot be rendered inline, so with time to spare the callback waits for
/// the workers), and once a worker has rendered it the strip renders normally: no overrun, no
/// stuck note, nothing entered twice.
#[test]
fn a_long_first_render_runs_on_a_worker_and_the_strip_renders_normally_after() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    // Time to spare: no strip can overrun, so every outcome below holds by construction.
    let Some(mut rig) = rig(Duration::from_secs(30)) else {
        MixEngine::force_serial(true);
        return;
    };
    rig.shared[2].load_ns.store(100_000_000, Ordering::Relaxed);
    become_callback();
    for k in 0..INSTRUMENTS {
        assert!(rig.note_on(k, 5, 60).accepted());
    }
    rig.block();
    let f = rig.mix.strip_faults().unwrap().snapshot();
    assert_eq!((f.inline_renders, f.overruns()), (0, 0), "no history: only the workers rendered the first block: {f:?}");
    for (k, s) in rig.shared.iter().enumerate() {
        assert_eq!((s.on_worker.load(Ordering::Relaxed), s.on_callback.load(Ordering::Relaxed)), (1, 0), "instrument {k}");
    }
    assert_eq!(rig.shared[2].load_ns.load(Ordering::Relaxed), 0, "the load ran, on a worker");
    for b in 0..60u32 {
        let k = usize::try_from(b).unwrap() % INSTRUMENTS;
        assert!(rig.note_off(k, 1, 60).accepted());
        assert!(rig.note_on(k, 20, 60).accepted());
        rig.block();
    }
    for k in 0..INSTRUMENTS {
        assert!(rig.note_off(k, 0, 60).accepted());
    }
    rig.block();
    let f = rig.mix.strip_faults().unwrap().snapshot();
    assert_eq!(f.overruns(), 0, "{f:?}");
    assert_eq!(f.conflicts, 0, "{f:?}");
    for (k, s) in rig.shared.iter().enumerate() {
        let r = s.report();
        assert_eq!((r.stuck_notes, r.faults.orphan_offs, r.faults.zero_length, r.faults.unsorted), (0, 0, 0, 0), "instrument {k}: {r:?}");
        assert_eq!(s.reentries.load(Ordering::Relaxed), 0, "instrument {k}");
    }
    transit_mix::unmark_audio_thread();
    MixEngine::force_serial(true);
    drop(rig.mix.into_retired());
}

/// The strips' deadline counts from the device callback's entry: a callback that starts the
/// render late (a late wake, its own service work) shows as a counted deadline overshoot, not
/// as a late block with every strip figure at zero.
#[test]
fn a_late_callback_start_is_counted_as_a_deadline_overshoot() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    let Some(mut rig) = rig(Duration::from_micros(1500)) else {
        MixEngine::force_serial(true);
        return;
    };
    rig.mix.set_strip_deadline(None);
    become_callback();
    for _ in 0..20 {
        rig.block();
    }
    let before = rig.mix.strip_faults().unwrap().snapshot().deadline_overshoots;
    // The callback entered 5 ms ago; the block's deadline already passed.
    let entry = Instant::now().checked_sub(Duration::from_millis(5)).unwrap();
    rig.mix.set_block_deadline(Some(entry + Duration::from_millis(2)));
    rig.block();
    let after = rig.mix.strip_faults().unwrap().snapshot().deadline_overshoots;
    assert_eq!(after, before + 1, "the late start is counted");
    // One block only: the next is measured from its own entry again.
    rig.block();
    settle(&mut rig);
    transit_mix::unmark_audio_thread();
    MixEngine::force_serial(true);
    drop(rig.mix.into_retired());
}

/// Parks a collapsed pair at the last sample for strip 2 while it is away, then brings it home
/// between blocks: the note-on lands on the last sample and its note-off is carried by the ring
/// (the end-of-block rule), so strip 2 is home with events still parked.
fn carry_a_pair(rig: &mut Rig, key: u8) {
    for _ in 0..20 {
        rig.block();
    }
    hold_until_away(rig, 2);
    let last = u32::try_from(FRAMES - 1).unwrap();
    assert_eq!(rig.note_on(2, last, key), EventOutcome::Queued);
    assert_eq!(rig.note_off(2, last, key), EventOutcome::Queued);
    rig.shared[2].hold.store(false, Ordering::Release);
    let start = Instant::now();
    // timing: stall-bound polls for the stalled worker; its only exit budget is the 10 s stall bound
    while !rig.mix.render_workers_settled() {
        assert!(start.elapsed() < Duration::from_secs(10), "the worker never returned");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn heard(rig: &Rig, k: usize) -> Vec<(u8, u8)> {
    rig.shared[k].inst.lock().unwrap().trace().iter().map(|l| (l.event.status & 0xF0, l.event.data1)).collect()
}

/// Events still parked for a home strip (the ring's carry) are delivered when the next blocks
/// take the serial path, and the instrument keeps receiving afterwards.
#[test]
fn a_carried_pair_is_delivered_when_the_next_blocks_render_serially() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    let Some(mut rig) = rig(Duration::from_micros(1500)) else {
        MixEngine::force_serial(true);
        return;
    };
    become_callback();
    carry_a_pair(&mut rig, 60);
    MixEngine::force_serial(true);
    rig.block();
    // The ring landed the note-on on the last sample and carried its note-off to the next
    // processed block (ADR 0029, end of block): the first serial block plays the on, and the off,
    // which may not land on its on's sample (#257), waits for the next block's first sample.
    assert!(heard(&rig, 2).contains(&(0x90, 60)), "the parked note-on was delivered on the first serial block: {:?}", heard(&rig, 2));
    assert!(rig.note_on(2, 10, 61).accepted() && rig.note_off(2, 20, 61).accepted());
    rig.block();
    let h = heard(&rig, 2);
    assert!(h.contains(&(0x80, 60)), "the carried note-off was delivered on the serial blocks: {h:?}");
    assert!(h.contains(&(0x90, 61)) && h.contains(&(0x80, 61)), "the instrument keeps receiving on the serial path: {h:?}");
    let r = rig.shared[2].report();
    assert_eq!((r.stuck_notes, r.faults.zero_length, r.faults.unsorted), (0, 0, 0), "{r:?}");
    transit_mix::unmark_audio_thread();
    drop(rig.mix.into_retired());
}

/// A new plan that replaces the instruments while a strip still carries parked events: events
/// for the new instrument at that index are taken (checked against the live instance, not the
/// one the strip had when it was away) and reach it.
#[test]
fn an_adoption_during_a_carry_takes_events_for_the_new_instrument() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    MixEngine::force_serial(false);
    let Some(mut rig) = rig(Duration::from_micros(1500)) else {
        MixEngine::force_serial(true);
        return;
    };
    become_callback();
    carry_a_pair(&mut rig, 60);
    // Parked behind the carry (the strip is home): another pair on the last sample, which the
    // adoption's flush carries again, past the swap.
    let last = u32::try_from(FRAMES - 1).unwrap();
    assert_eq!(rig.note_on(2, last, 62), EventOutcome::Queued);
    assert_eq!(rig.note_off(2, last, 62), EventOutcome::Queued);
    // A new document: every instrument is a new instance.
    let fresh = common::workers::Shared::new();
    let f = std::sync::Arc::clone(&fresh);
    let track = rig.bindings[2].0;
    let others: Vec<_> = rig.shared.clone();
    let mut make = move |spec: &InstanceSpec, _: SlotGen| -> Option<NewInstance> {
        let shared = if spec.track == track { std::sync::Arc::clone(&f) } else { std::sync::Arc::clone(&others[0]) };
        Some(NewInstance { plugin: Box::new(common::workers::ContinuityPlugin::new(shared, spec.ch, FRAMES)), refused_state: false })
    };
    let mut env = rig
        .comp
        .compile_with_mode(
            std::sync::Arc::new(rig.session.clone()),
            rig.comp.active(),
            transit_mix::PlanGeneration::from_raw(2),
            transit_mix::CompileMode::NewDocument,
            &mut make,
        )
        .unwrap();
    assert_eq!(rig.mix.adopt_plan(&mut env), Adoption::Adopted);
    rig.comp.reclaim(env);
    let binding = *rig.comp.active_bindings().iter().find(|b| b.0 == track && b.1 == transit_mix::INSTRUMENT_SLOT).unwrap();
    assert_ne!(binding.2, rig.bindings[2].2, "a new instance");
    rig.bindings[2] = binding;
    assert_eq!(rig.note_on(2, 10, 64), EventOutcome::Queued, "taken for the new instrument, not a stale binding");
    assert!(rig.note_off(2, 20, 64).accepted());
    // The deterministic deadline with nothing held: these blocks wait for every strip, so the new
    // instrument (no cost history, rendered by a worker only) receives its events in them however
    // slow the host's workers are. At the 1.5 ms strip deadline, workers the host delays through
    // all four blocks leave the strip `Unstarted` or `Late` in each, and the check below would read
    // a trace no worker has written yet.
    rig.mix.hold_until_alone(&[]);
    for _ in 0..4 {
        rig.block();
    }
    let h: Vec<_> = fresh.inst.lock().unwrap().trace().iter().map(|l| (l.event.status & 0xF0, l.event.data1)).collect();
    assert!(h.contains(&(0x90, 64)) && h.contains(&(0x80, 64)), "the new instrument received its events: {h:?}");
    assert_eq!(fresh.report().stuck_notes, 0);
    transit_mix::unmark_audio_thread();
    MixEngine::force_serial(true);
    drop(rig.mix.into_retired());
}

/// #172: the engine's strip deadline share follows the device's callback length it is handed
/// (`set_device_block`, as playback does before each block): the engine's largest block stands
/// in until then, 64 frames give 150% and 128 give 100% at 48 kHz, a reopen from 64 to 128 moves
/// it, and an override wins at every length. The report's figures say the same. The override is
/// set through the test seam (`None` first), so the result does not depend on
/// `TRANSIT_STRIP_DEADLINE_PERCENT` in the process environment. Injected lengths, no worker, no
/// clock.
#[test]
fn the_engine_share_follows_the_device_callback_length() {
    let mut rig = Rig::new(INSTRUMENTS, 0, 512);
    rig.mix.start_render_workers_with(64, 0);
    rig.mix.set_strip_deadline_override(None);
    let figures = |mix: &MixEngine| {
        let f = mix.strip_faults().unwrap().snapshot();
        (mix.strip_deadline_percent(), f.deadline_percent, f.deadline_frames, f.deadline_overridden)
    };
    assert_eq!(figures(&rig.mix), (100, 100, 512, false), "before the device's first callback");
    for (frames, percent) in [(64, 150), (128, 100), (64, 150)] {
        rig.mix.set_device_block(frames, common::workers::SR);
        assert_eq!(figures(&rig.mix), (percent, u64::from(percent), u64::from(frames), false), "{frames} frames");
    }
    rig.mix.set_strip_deadline_override(Some(75));
    assert_eq!(figures(&rig.mix), (75, 75, 64, true), "the override wins at 64 frames");
    rig.mix.set_device_block(128, common::workers::SR);
    assert_eq!(figures(&rig.mix), (75, 75, 128, true), "and at 128");
    drop(rig.mix.into_retired());
}
