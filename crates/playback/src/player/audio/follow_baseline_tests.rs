//! Pinned witnesses of following at the callback's block boundary (`follow_blocks`): how a dropped
//! Clock counts, where a Continue resumes, what a silence ends and what plays after it, and a port
//! replaced under the same source generation.
//!
//! PRESENT BEHAVIOR, recorded so that a replacement of the estimator or of the count can be compared
//! with it. A line pinned here is not a statement that the outcome is the wanted one.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::{FollowSnapshot, MasterTransport, Step, Why};
use super::follow_blocks::{Blocks, Worker, block_ns, followed};

const MS: u64 = 1_000_000;
const ZERO: u64 = 1_000 * MS;
const TICK: u64 = 20 * MS;

fn read(slot: &super::follow::FollowSlot) -> FollowSnapshot {
    slot.read().unwrap().unwrap()
}

/// Start, Clock 1, Clock 2 dropped by a full lane, Clock 3: the count is the Clocks received (two),
/// though the master is at its third; transit's target is one tick behind it until the next Start.
/// The tempo is measured over the received Clocks too, so the gap reads as one long tick.
#[test]
fn a_dropped_clock_is_not_counted_in_the_position() {
    let (slot, mut worker, mut blocks) = followed();
    worker.start().pass();
    assert_eq!(blocks.block(ZERO), Step::Idle);
    worker.clock(ZERO).dropped_clock().clock(ZERO + 2 * TICK).pass();
    let s = read(&slot);
    assert_eq!((s.clock.ticks, s.clock.newest_ns, s.clock.period_ns), (Some(2), Some(ZERO + 2 * TICK), Some(2.0 * TICK as f64)));
    assert_eq!(s.target(ZERO + 2 * TICK), Some(1.0), "the master is at tick 2");
    assert_eq!(blocks.block(ZERO + 2 * TICK), Step::Start(1_000), "playback starts a tick behind the master");
    for n in 3..40 {
        worker.clock(ZERO + n * TICK).pass();
    }
    let s = read(&slot);
    assert_eq!((s.clock.ticks, s.target(ZERO + 39 * TICK)), (Some(39), Some(38.0)), "later Clocks do not make it up");
}

/// `FA F8 F2 05 00 FC FB F8`: a Song Position while the master runs, then Stop before its Clock. The
/// Continue resumes from that Song Position (sixteenth 5: tick 30) as the master's position; the
/// arrangement goes on from where transit was, moved to the nearest place on the master's beat.
#[test]
fn a_continue_resumes_the_master_at_a_song_position_given_while_running() {
    let (slot, mut worker, mut blocks) = followed();
    worker.pass();
    assert_eq!(blocks.block(ZERO - TICK), Step::Idle);
    worker.start().clock(ZERO).pass();
    let first = read(&slot);
    assert_eq!((first.master.origin, first.clock.ticks), (Some(0), Some(1)));
    worker.song_position(30).pass();
    let located = read(&slot);
    assert_eq!((located.master.origin, located.master.song_position), (Some(0), Some((3, 30))), "it waits for its Clock");
    worker.stop().resume().pass();
    assert_eq!(read(&slot).transport, MasterTransport::Pending);
    worker.clock(ZERO + 10 * TICK).pass();
    let s = read(&slot);
    assert_eq!((s.transport, s.master.origin, s.clock.ticks), (MasterTransport::Running, Some(30), Some(1)));
    assert_eq!((s.master.start_seq, s.master.continue_seq), (None, Some(5)));
    // One Clock, a Stop, one Clock: no tempo yet, so nothing plays before the next Clock.
    assert_eq!((blocks.block(ZERO + 10 * TICK), blocks.follow.why), (Step::Idle, Why::NoTarget));
    worker.clock(ZERO + 11 * TICK).pass();
    // Transit was at the top; the nearest place with the master's beat phase (tick 6 of the beat).
    assert_eq!(blocks.block(ZERO + 11 * TICK), Step::Start(7_000));
}

/// A source at 20 ms per Clock, playing, whose Clocks stop after the fourth; the last block is
/// presented at that Clock.
fn four_clocks() -> (std::sync::Arc<super::follow::FollowSlot>, Worker, Blocks) {
    let (slot, mut worker, mut blocks) = followed();
    worker.start().pass();
    assert_eq!(blocks.block(ZERO), Step::Idle);
    for n in 0..4 {
        worker.clock(ZERO + n * TICK).pass();
        blocks.block(ZERO + n * TICK);
    }
    assert!(blocks.playing);
    (slot, worker, blocks)
}

/// The silence limit at the callback for each of the pinned tempo replays: Clocks (milliseconds)
/// after a Start, then nothing. Playback goes on at exactly 24 periods in force after the last Clock
/// and stops one nanosecond later.
#[test]
fn clock_lost_is_one_nanosecond_past_24_periods_in_force() {
    const FOUR: [u64; 4] = [0, 20, 40, 60];
    let cases: [(&[u64], u64); 6] = [(&[], 480), (&[68], 192), (&[70], 480), (&[70, 80], 240), (&[160, 180], 1_440), (&[160, 180, 200, 220], 480)];
    for (after, limit) in cases {
        for past in [false, true] {
            let (_slot, mut worker, mut blocks) = followed();
            worker.start().pass();
            blocks.block(ZERO);
            let mut newest = 0;
            for ms in FOUR.iter().chain(after) {
                newest = ZERO + ms * MS;
                worker.clock(newest).pass();
                blocks.block(newest);
            }
            assert!(blocks.playing, "{after:?}");
            let step = blocks.block(newest + limit * MS + u64::from(past));
            if past {
                assert_eq!((step, blocks.follow.why, blocks.follow.lost), (Step::Stop, Why::ClockLost, Some(1)), "{after:?}: past {limit} ms");
            } else {
                assert!(matches!(step, Step::Play(_)), "{after:?}: at {limit} ms: {step:?}");
            }
        }
    }
}

/// Before any tempo was measured the callback's silence limit is 24 periods of the session's saved
/// tempo, while the worker's own is 12 s (24 ticks at 5 BPM).
#[test]
fn a_cold_source_is_lost_after_24_periods_of_the_saved_tempo() {
    let slot = std::sync::Arc::new(super::follow::FollowSlot::default());
    let mut worker = Worker::open(&slot, 1, 1, Some(25 * MS));
    let mut blocks = Blocks::new(&slot);
    worker.start().pass();
    blocks.block(ZERO);
    worker.clock(ZERO).pass();
    assert_eq!(blocks.block(ZERO), Step::Start(0), "one Clock is enough with a saved tempo");
    assert!(matches!(blocks.block(ZERO + 600 * MS), Step::Play(_)));
    assert_eq!((blocks.block(ZERO + 600 * MS + 1), blocks.follow.why), (Step::Stop, Why::ClockLost));
    // The worker's count is not lost: a Clock after 11 s goes on with it, and a local Play joins.
    worker.clock(ZERO + 11_000 * MS).pass();
    assert_eq!((read(&slot).clock.ticks, read(&slot).master.anchor), (Some(2), Some(1)));
}

/// What plays after a silence past the limit, `FA F8.. (silence) F8` and then: nothing by itself, by
/// a local Play or by Continue alone (the master never said Stop, so the Continue is ignored); Stop
/// then Continue plays; Start plays.
#[test]
fn after_clock_lost_a_continue_alone_does_not_play_and_stop_then_continue_does() {
    type Send = fn(&mut Worker);
    let cases: [(&str, Send, bool); 4] = [
        ("the Clock alone", |_| {}, false),
        ("Continue", |w| _ = w.resume(), false),
        ("Stop, Continue", |w| _ = w.stop().resume(), true),
        ("Start", |w| _ = w.start(), true),
    ];
    for (what, send, plays) in cases {
        let (slot, mut worker, mut blocks) = four_clocks();
        let newest = ZERO + 3 * TICK;
        assert_eq!(blocks.block(newest + 480 * MS + 1), Step::Stop);
        let back = newest + 600 * MS;
        worker.clock(back).clock(back + TICK).pass();
        let s = read(&slot);
        assert_eq!(
            (s.transport, s.master.anchor, s.clock.ticks),
            (MasterTransport::Running, None, Some(6)),
            "{what}: the count goes on without an anchor"
        );
        assert_eq!(blocks.block(back + TICK), Step::Idle, "{what}: nothing plays by itself");
        assert_eq!(blocks.play_block(back + TICK + 1), Step::Idle, "{what}: a local Play does not join a lost count");
        send(&mut worker);
        worker.clock(back + 2 * TICK).clock(back + 3 * TICK).pass();
        let step = blocks.block(back + 3 * TICK);
        assert_eq!(matches!(step, Step::Start(_)), plays, "{what}: {step:?}");
        assert_eq!(blocks.follow.lost, (!plays).then_some(1), "{what}: Clock Lost is shown until something plays");
    }
}

/// A silence at exactly the limit, and one nanosecond past it, ended by a Clock: the first keeps the
/// count and playback; the second loses the anchor.
#[test]
fn a_clock_at_the_silence_limit_keeps_the_count_and_one_past_it_loses_the_anchor() {
    for past in [0, 1] {
        let (slot, mut worker, mut blocks) = four_clocks();
        let back = ZERO + 3 * TICK + 480 * MS + past;
        worker.clock(back).pass();
        let s = read(&slot);
        assert_eq!((s.clock.ticks, s.master.anchor), (Some(5), (past == 0).then_some(1)), "{past} ns past the limit");
        let step = blocks.block(back);
        assert_eq!(matches!(step, Step::Play(_)), past == 0, "{past} ns past the limit: {step:?}");
        // The follower's judgment, not the callback's: this block sees a Clock that has just come,
        // so playback ends as for a new count, not as Clock Lost.
        assert_eq!(blocks.follow.why, if past == 0 { Why::Playing } else { Why::Stopped });
    }
}

/// The same after the callback had already stopped: with a Clock at the limit the follower still has
/// its count, and a local Play joins it.
#[test]
fn a_local_play_joins_a_count_the_follower_did_not_lose() {
    let (slot, mut worker, mut blocks) = four_clocks();
    let newest = ZERO + 3 * TICK;
    // The callback judges at presentation, which can be past the limit before the Clock is.
    assert_eq!(blocks.block(newest + 480 * MS + 1), Step::Stop);
    worker.clock(newest + 480 * MS).pass();
    assert_eq!(read(&slot).master.anchor, Some(1));
    assert_eq!(blocks.block(newest + 481 * MS), Step::Idle, "not by itself");
    assert!(matches!(blocks.play_block(newest + 482 * MS), Step::Start(_)));
    assert_eq!(blocks.follow.lost, None);
}

/// A port replaced while the host's source generation stays the same (it is told apart by its
/// opening only, which the callback is not given). The new follower's first count has the identity
/// the old one's had, 1, and the callback's memory of what it played is (generation, count): whether
/// the new Start plays depends on what the callback happened to read in between. If it read neither the
/// withdrawal nor the new source before its count ran, it plays on from where it was, as if nothing had
/// happened.
#[test]
fn a_replaced_port_under_the_same_generation_plays_its_start_only_if_the_callback_saw_the_gap() {
    #[derive(Debug, PartialEq)]
    enum Then {
        PlaysTheStart,
        StaysSilent,
        PlaysOn,
    }
    for (saw_the_gap, first_look_is_running, then) in
        [(true, false, Then::PlaysTheStart), (true, true, Then::StaysSilent), (false, false, Then::StaysSilent), (false, true, Then::PlaysOn)]
    {
        let what = format!("saw the gap: {saw_the_gap}, first look running: {first_look_is_running}");
        let (slot, old, mut blocks) = four_clocks();
        let mut t = ZERO + 3 * TICK + block_ns();
        old.withdraw();
        if saw_the_gap {
            assert_eq!(blocks.block(t), Step::Stop, "{what}");
        }
        let mut new = Worker::open(&slot, 2, 1, None);
        if !first_look_is_running {
            new.pass();
            t += block_ns();
            assert_eq!(blocks.block(t), if saw_the_gap { Step::Idle } else { Step::Stop }, "{what}");
        }
        let start = t + TICK;
        new.start().clock(start).clock(start + TICK).pass();
        assert_eq!(read(&slot).master.anchor, Some(1), "{what}: the first count of a new follower");
        let steps: Vec<Step> = (0..20).map(|n| blocks.block(start + TICK + n * block_ns())).collect();
        let got = match steps[0] {
            Step::Start(_) => Then::PlaysTheStart,
            Step::Play(_) => Then::PlaysOn,
            _ => Then::StaysSilent,
        };
        assert_eq!(got, then, "{what}: {steps:?}");
        assert!(steps[1..].iter().all(|s| matches!(s, Step::Play(_)) == (then != Then::StaysSilent)), "{what}: {steps:?}");
    }
}

/// The same replacement under a new generation: the Start plays whatever the callback saw, if its
/// first look comes before the new count runs.
#[test]
fn a_replaced_port_under_a_new_generation_plays_its_start_once_seen_before_it_runs() {
    for saw_the_gap in [true, false] {
        let (slot, old, mut blocks) = four_clocks();
        let t = ZERO + 3 * TICK + block_ns();
        old.withdraw();
        if saw_the_gap {
            assert_eq!(blocks.block(t), Step::Stop);
        }
        let mut new = Worker::open(&slot, 2, 2, None);
        new.pass();
        blocks.block(t + block_ns());
        assert!(!blocks.playing);
        let start = t + 2 * TICK;
        new.start().clock(start).clock(start + TICK).pass();
        assert!(matches!(blocks.block(start + TICK), Step::Start(_)), "saw the gap: {saw_the_gap}");
    }
}

/// The same, and the callback's first look at the new generation already finds its count running: the
/// Start is ignored. If the callback saw the gap it is silent; if it did not, it plays on from where it
/// was, under the new source.
#[test]
fn a_replaced_port_under_a_new_generation_already_running_when_first_seen_has_its_start_ignored() {
    for saw_the_gap in [true, false] {
        let (slot, old, mut blocks) = four_clocks();
        let t = ZERO + 3 * TICK + block_ns();
        old.withdraw();
        if saw_the_gap {
            assert_eq!(blocks.block(t), Step::Stop);
        }
        let mut new = Worker::open(&slot, 2, 2, None);
        let start = t + TICK;
        new.start().clock(start).clock(start + TICK).pass();
        assert_eq!(read(&slot).generation, 2);
        let steps: Vec<Step> = (0..20).map(|n| blocks.block(start + TICK + n * block_ns())).collect();
        let expected = |s: &Step| if saw_the_gap { *s == Step::Idle } else { matches!(s, Step::Play(_)) };
        assert!(steps.iter().all(expected), "saw the gap: {saw_the_gap}: {steps:?}");
        assert_eq!((blocks.follow.starts, blocks.follow.stops), (1, u64::from(saw_the_gap)), "saw the gap: {saw_the_gap}");
    }
}

/// A port replaced after a Start had played, whose new master begins with a Continue. If the
/// callback saw the gap, transit starts from the top: where it stopped is not kept when the source
/// goes away. If it did not, it stops at its first look at the new source, and then resumes near where
/// it stopped, on the master's beat, under a new generation; under the same one the new count has the
/// old one's identity and is ignored.
#[test]
fn a_continue_from_a_replaced_port_resumes_in_place_only_under_a_new_generation_and_no_gap_seen() {
    let cases = [(2, false, Step::Start(25_000)), (2, true, Step::Start(1_000)), (1, false, Step::Idle), (1, true, Step::Start(1_000))];
    for (generation, saw_the_gap, step) in cases {
        let what = format!("generation {generation}, saw the gap: {saw_the_gap}");
        let (slot, mut old, mut blocks) = followed();
        old.start().pass();
        assert_eq!(blocks.block(ZERO), Step::Idle);
        let (mut t, mut clocks) = (ZERO, 0);
        while clocks < 30 {
            if t >= ZERO + clocks * TICK {
                old.clock(ZERO + clocks * TICK).pass();
                clocks += 1;
            }
            blocks.block(t);
            t += block_ns();
        }
        assert!(blocks.playing);
        old.withdraw();
        if saw_the_gap {
            assert_eq!(blocks.block(t), Step::Stop, "{what}");
        }
        let mut new = Worker::open(&slot, 2, generation, None);
        new.pass();
        assert_eq!(blocks.block(t + block_ns()), if saw_the_gap { Step::Idle } else { Step::Stop }, "{what}");
        let resumed = t + 2 * TICK;
        new.resume().clock(resumed).clock(resumed + TICK).pass();
        // One Clock after the place it resumed at: tick 24 of the arrangement, or the top.
        assert_eq!(blocks.block(resumed + TICK), step, "{what}");
    }
}
