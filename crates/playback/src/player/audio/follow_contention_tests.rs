//! What following does when the worker's publication overlaps the callback's read of it: the real
//! follower on a second thread, held in a publication of the slot (`follow_slot_gate`) while the callback's block boundary reads (`follow_blocks`).
//!
//! Every case runs with a writer that finishes inside the read's sixteen attempts (at the second and
//! at the last) and with one that does not. The first is the same as no collision. The second costs a
//! block, and once more than that: see
//! `a_first_look_missed_until_the_first_clock_consumes_the_start_unseen`.
//!
//! PRESENT BEHAVIOR, recorded so that a change of the slot can be compared with it; not a statement
//! that each outcome is the wanted one.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::{FollowSlot, Step, Why};
use super::follow_blocks::{Blocks, Worker, block_ns, followed};
use super::follow_slot_gate::{hold, overtake};
use crate::player::follow::received::EXPIRY_TICKS;
use std::sync::Arc;

/// Attempts at which a writer that finishes within the budget is let go.
const WITHIN: [usize; 2] = [2, 16];
const BUDGET: usize = 16;
const MS: u64 = 1_000_000;
/// The master: 125 BPM, 20 ms per Clock, from this host time.
const ZERO: u64 = 1_000 * MS;
const TICK: u64 = 20 * MS;

/// One pass of `worker` publishes while a block at `t` reads, the writer let go at `at`.
fn collide(slot: &Arc<FollowSlot>, worker: &mut Worker, blocks: &mut Blocks, at: Option<usize>, t: u64) -> Step {
    let (step, attempts) = hold(slot, at, || worker.pass(), || blocks.block(t));
    assert_eq!(attempts, at.unwrap_or(BUDGET), "one read, and its attempts");
    step
}

/// What the last block was, its starts and its stops.
fn tally(blocks: &Blocks) -> (Why, u64, u64) {
    (blocks.follow.why, blocks.follow.starts, blocks.follow.stops)
}

/// A source followed from before its Start and playing: Clocks at `ZERO`, `ZERO + TICK` and
/// `ZERO + 2 * TICK`, the last block presented at the last Clock.
fn playing() -> (Arc<FollowSlot>, Worker, Blocks) {
    let (slot, mut worker, mut blocks) = followed();
    worker.start().pass();
    assert_eq!(blocks.block(ZERO), Step::Idle);
    worker.clock(ZERO).clock(ZERO + TICK).pass();
    assert!(matches!(blocks.block(ZERO + TICK), Step::Start(_)));
    worker.clock(ZERO + 2 * TICK).pass();
    assert!(matches!(blocks.block(ZERO + 2 * TICK), Step::Play(_)));
    (slot, worker, blocks)
}

/// The first publication of a source is a Start that waits for its first Clock. Read within the
/// budget, or missed and read at the next block before that Clock came: the Start plays.
#[test]
fn a_first_look_that_sees_the_pending_start_plays_it() {
    for at in WITHIN.map(Some).into_iter().chain([None]) {
        let (slot, mut worker, mut blocks) = followed();
        assert_eq!(blocks.block(ZERO - 2 * block_ns()), Step::Off, "no source");
        worker.start();
        let step = collide(&slot, &mut worker, &mut blocks, at, ZERO - block_ns());
        assert_eq!(step, if at.is_some() { Step::Idle } else { Step::Off }, "{at:?}: the block that collided");
        assert_eq!(blocks.block(ZERO), Step::Idle, "{at:?}: the next block");
        worker.clock(ZERO).clock(ZERO + TICK).pass();
        assert!(matches!(blocks.block(ZERO + TICK), Step::Start(_)), "{at:?}: the Start did not play");
    }
}

/// THE KNOWN LIMIT. The first look at a source misses its pending Start, and its first Clocks are
/// published before the next block: the callback's first sight of the source is one already running.
/// It takes that Start as played, so transit stays silent however long the master runs, until a
/// local Play or another Start. (Read within the budget, the same Start plays.)
#[test]
fn a_first_look_missed_until_the_first_clock_consumes_the_start_unseen() {
    for at in WITHIN.map(Some).into_iter().chain([None]) {
        let (slot, mut worker, mut blocks) = followed();
        worker.start();
        collide(&slot, &mut worker, &mut blocks, at, ZERO - block_ns());
        worker.clock(ZERO).clock(ZERO + TICK).pass();
        let step = blocks.block(ZERO + TICK);
        if at.is_some() {
            assert!(matches!(step, Step::Start(_)), "{at:?}: the Start did not play");
            continue;
        }
        assert_eq!((step, tally(&blocks)), (Step::Idle, (Why::Waiting, 0, 0)), "the first sight of the source is running");
        for n in 2..100 {
            worker.clock(ZERO + n * TICK).pass();
            assert_eq!(blocks.block(ZERO + n * TICK), Step::Idle, "Clock {n}");
        }
        assert_eq!(tally(&blocks), (Why::Waiting, 0, 0), "later Clocks do not repair it");
        // A local Play joins it, and the next Start plays.
        assert!(matches!(blocks.play_block(ZERO + 99 * TICK + 1), Step::Start(_)));
        worker.stop().pass();
        assert_eq!(blocks.block(ZERO + 100 * TICK), Step::Stop);
        worker.start().clock(ZERO + 101 * TICK).clock(ZERO + 102 * TICK).pass();
        assert!(matches!(blocks.block(ZERO + 102 * TICK), Step::Start(_)));
    }
}

/// The same limit without any collision: the Start and its first Clock are published between two
/// blocks as following begins.
#[test]
fn a_start_and_its_first_clock_before_the_first_look_are_consumed_unseen() {
    let (_slot, mut worker, mut blocks) = followed();
    worker.pass();
    worker.start().pass();
    worker.clock(ZERO).clock(ZERO + TICK).pass();
    assert_eq!((blocks.block(ZERO + TICK), tally(&blocks)), (Step::Idle, (Why::Waiting, 0, 0)));
}

/// A pending Start of a source already seen stopped, missed until its first Clocks are in: it still
/// plays, one block later (the callback knows the source, and the running count is new to it).
#[test]
fn a_pending_start_of_a_known_source_plays_whether_or_not_it_was_read() {
    for at in WITHIN.map(Some).into_iter().chain([None]) {
        let (slot, mut worker, mut blocks) = followed();
        worker.pass();
        assert_eq!(blocks.block(ZERO - 2 * block_ns()), Step::Idle, "seen stopped");
        worker.start();
        assert_eq!(collide(&slot, &mut worker, &mut blocks, at, ZERO - block_ns()), Step::Idle, "{at:?}");
        worker.clock(ZERO).clock(ZERO + TICK).pass();
        assert!(matches!(blocks.block(ZERO + TICK), Step::Start(_)), "{at:?}: the Start did not play");
        assert_eq!(tally(&blocks), (Why::Started, 1, 0), "{at:?}");
    }
}

/// The first Clock of a pending Start, missed: playback begins at the next block, on phase (the
/// position is where the Start's count is by then, not the top).
#[test]
fn a_missed_first_clock_starts_one_block_later_on_phase() {
    for at in WITHIN.map(Some).into_iter().chain([None]) {
        let (slot, mut worker, mut blocks) = followed();
        worker.start().pass();
        assert_eq!(blocks.block(ZERO), Step::Idle);
        worker.clock(ZERO).clock(ZERO + TICK);
        let t = ZERO + TICK;
        let step = collide(&slot, &mut worker, &mut blocks, at, t);
        let late = block_ns() as f64 / TICK as f64;
        let (step, ticks) = if at.is_some() {
            (step, 1.0)
        } else {
            assert_eq!(step, Step::Idle, "missed");
            (blocks.block(t + block_ns()), 1.0 + late)
        };
        // 1,000 session samples per tick (`follow_blocks`).
        assert_eq!(step, Step::Start((ticks * 1_000.0_f64).round() as i64), "{at:?}");
    }
}

/// A Start while transit plays. Read within the budget it stops playback at once and plays from the
/// top at its first Clock; missed, the block plays on and the next one stops.
#[test]
fn a_start_while_running_stops_at_the_block_that_reads_it() {
    for at in WITHIN.map(Some).into_iter().chain([None]) {
        let (slot, mut worker, mut blocks) = playing();
        worker.start();
        let mut t = ZERO + 2 * TICK + block_ns();
        let step = collide(&slot, &mut worker, &mut blocks, at, t);
        if at.is_some() {
            assert_eq!(step, Step::Stop, "{at:?}");
        } else {
            assert!(matches!(step, Step::Play(_)), "the missed block plays on");
            t += block_ns();
            assert_eq!(blocks.block(t), Step::Stop, "one block later");
        }
        worker.clock(ZERO + 3 * TICK).clock(ZERO + 4 * TICK).pass();
        assert!(matches!(blocks.block(ZERO + 4 * TICK), Step::Start(_)), "{at:?}: the new Start did not play");
        assert_eq!(tally(&blocks), (Why::Started, 2, 1), "{at:?}");
    }
}

/// The same with the new count's first Clock published before the next block: the callback never
/// sees the Start pending, and still stops (another count) and starts at the block after.
#[test]
fn a_start_while_running_read_only_once_it_runs_stops_then_starts() {
    let (slot, mut worker, mut blocks) = playing();
    worker.start();
    assert!(matches!(collide(&slot, &mut worker, &mut blocks, None, ZERO + 2 * TICK + block_ns()), Step::Play(_)));
    worker.clock(ZERO + 3 * TICK).pass();
    assert_eq!(blocks.block(ZERO + 3 * TICK), Step::Stop);
    assert_eq!(blocks.block(ZERO + 3 * TICK + block_ns()), Step::Start((block_ns() as f64 / TICK as f64 * 1_000.0).round() as i64));
    assert_eq!(tally(&blocks), (Why::Started, 2, 1));
}

/// A Stop: read within the budget, playback stops at that block; missed, at the next.
#[test]
fn a_stop_stops_at_the_block_that_reads_it() {
    for at in WITHIN.map(Some).into_iter().chain([None]) {
        let (slot, mut worker, mut blocks) = playing();
        worker.stop();
        let t = ZERO + 2 * TICK + block_ns();
        let step = collide(&slot, &mut worker, &mut blocks, at, t);
        if at.is_some() {
            assert_eq!(step, Step::Stop, "{at:?}");
        } else {
            assert!(matches!(step, Step::Play(_)), "the missed block plays on");
            assert_eq!(blocks.block(t + block_ns()), Step::Stop, "one block later");
        }
        assert_eq!(tally(&blocks), (Why::Stopped, 1, 1), "{at:?}");
    }
}

/// A withdrawn source (another one, or none): as a Stop. Transit then follows nothing.
#[test]
fn a_withdrawal_stops_at_the_block_that_reads_it() {
    for at in WITHIN.map(Some).into_iter().chain([None]) {
        let (slot, worker, mut blocks) = playing();
        let t = ZERO + 2 * TICK + block_ns();
        let (step, attempts) = hold(&slot, at, || worker.withdraw(), || blocks.block(t));
        assert_eq!(attempts, at.unwrap_or(BUDGET));
        if at.is_some() {
            assert_eq!(step, Step::Stop, "{at:?}");
        } else {
            assert!(matches!(step, Step::Play(_)), "the missed block plays on");
            assert!(blocks.follow.active(), "still following");
            assert_eq!(blocks.block(t + block_ns()), Step::Stop, "one block later");
        }
        assert!(!blocks.follow.active(), "{at:?}");
        assert_eq!((blocks.block(t + 2 * block_ns()), tally(&blocks)), (Step::Off, (Why::Off, 1, 1)), "{at:?}");
    }
}

/// A writer held over many blocks: a Stop waits as long as the writer does, up to the expiry of the
/// last Clock read, one beat after it. There playback stops as Clock Lost, on the old snapshot.
#[test]
fn a_stop_behind_a_writer_that_never_resumes_ends_as_clock_lost() {
    let (slot, mut worker, mut blocks) = playing();
    worker.stop();
    let newest = ZERO + 2 * TICK;
    let expiry = newest + EXPIRY_TICKS * TICK;
    let reads = || {
        // Far past the expiry, so that a callback that never stops fails the test.
        let steps = (1..=1_000).map(|n| (n, blocks.block(newest + n * block_ns())));
        let (n, step) = steps.into_iter().find(|(_, step)| !matches!(step, Step::Play(_))).expect("playback stops");
        (step, newest + n * block_ns(), n - 1)
    };
    let ((step, t, played), attempts) = hold(&slot, None, || worker.pass(), reads);
    assert_eq!(step, Step::Stop);
    assert!(t > expiry && t - block_ns() <= expiry, "stopped at {t}, the expiry is {expiry}");
    assert_eq!((played, attempts), (90, 91 * BUDGET), "blocks played after the Stop, and every read used its whole budget");
    assert_eq!(tally(&blocks), (Why::ClockLost, 1, 1));
}

/// The other collision, whole publications inside the read's attempts: fifteen in a row leave the
/// sixteenth attempt with the newest one; sixteen in a row are a missed read, and the block plays on
/// with what it had.
#[test]
fn a_stop_overtaken_by_publications_is_read_at_the_last_attempt_or_the_next_block() {
    for times in [1, BUDGET - 1, BUDGET] {
        let (slot, mut worker, mut blocks) = playing();
        let t = ZERO + 2 * TICK + block_ns();
        worker.stop();
        let mut n = 0;
        let write = || {
            // The Stop, then Clocks of the stopped master: a publication each.
            if n > 0 {
                worker.clock(ZERO + 2 * TICK + n);
            }
            n += 1;
            worker.pass();
        };
        let (step, attempts) = overtake(&slot, times, write, || blocks.block(t));
        if times < BUDGET {
            assert_eq!((step, attempts), (Step::Stop, times + 1), "{times} in a row");
        } else {
            assert!(matches!(step, Step::Play(_)), "{times} in a row: missed");
            assert_eq!(attempts, BUDGET);
            assert_eq!(blocks.block(t + block_ns()), Step::Stop, "one block later");
        }
    }
}

/// The callback counts the reads it gave up, one per block however many attempts each made, and
/// nothing else: not an overlap it got past, and not a slot without a source.
#[test]
fn the_callback_counts_the_reads_it_gave_up() {
    let (slot, mut worker, mut blocks) = followed();
    blocks.block(ZERO - 3 * block_ns());
    assert_eq!(blocks.follow.missed, 0, "no source");
    worker.start();
    collide(&slot, &mut worker, &mut blocks, Some(BUDGET), ZERO - 2 * block_ns());
    assert_eq!(blocks.follow.missed, 0, "read at the last attempt");
    worker.clock(ZERO);
    let three = || (0..3).for_each(|n| _ = blocks.block(ZERO + n * block_ns()));
    let ((), attempts) = hold(&slot, None, || worker.pass(), three);
    assert_eq!((blocks.follow.missed, attempts), (3, 3 * BUDGET), "a writer held over three blocks");
    blocks.block(ZERO + 3 * block_ns());
    assert_eq!(blocks.follow.missed, 3, "the next read");
    worker.clock(ZERO + TICK);
    overtake(&slot, BUDGET, || worker.clock(ZERO + TICK).pass(), || blocks.block(ZERO + 4 * block_ns()));
    assert_eq!(blocks.follow.missed, 4, "every attempt overtaken");
}
