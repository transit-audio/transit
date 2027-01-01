//! The callback's follow slot under a publication that overlaps the read, attempt by attempt
//! (`follow_slot_gate`: a real writer thread, met at barriers). These record what the reader does
//! today: sixteen attempts, a value from the first attempt that meets a complete publication, and
//! never a mix of two.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow_slot::{ClockDomain, FollowSlot, FollowSnapshot, FollowWriter, MasterPosition, MasterTransport};
use super::follow_slot_gate::{hold, overtake};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The attempts one read makes.
const BUDGET: usize = 16;

/// A snapshot whose every word is `n`'s: a read that mixed two would match neither.
fn snapshot(n: u64) -> FollowSnapshot {
    FollowSnapshot {
        generation: n,
        clock: ClockDomain { ticks: Some(n), newest_ns: Some(n), period_ns: Some(n as f64) },
        transport: MasterTransport::Running,
        master: MasterPosition {
            origin: Some(n),
            start_seq: Some(n),
            continue_seq: Some(n),
            anchor: Some(n),
            song_position: Some((n, n)),
            first_clock_ns: Some(n),
        },
    }
}

fn slot() -> (Arc<FollowSlot>, FollowWriter) {
    let slot = Arc::new(FollowSlot::default());
    let writer = FollowSlot::writer(&slot).unwrap();
    (slot, writer)
}

/// A writer held in a publication: the read takes the new value at the attempt that
/// finds the publication complete, up to the sixteenth; held for all sixteen, the read says so and
/// the next one has the value.
#[test]
fn a_read_over_a_held_writer_takes_the_value_at_the_attempt_that_finds_it_complete() {
    for attempt in 2..=BUDGET {
        let (slot, mut writer) = slot();
        writer.publish(&snapshot(1));
        let (read, attempts) = hold(&slot, Some(attempt), || writer.publish(&snapshot(2)), || slot.read());
        assert_eq!((read, attempts), (Ok(Some(snapshot(2))), attempt), "let go at attempt {attempt}");
    }
    let (slot, mut writer) = slot();
    writer.publish(&snapshot(1));
    let (read, attempts) = hold(&slot, None, || writer.publish(&snapshot(2)), || slot.read());
    assert_eq!((read, attempts), (Err(()), BUDGET), "held for the whole read");
    assert_eq!(slot.read(), Ok(Some(snapshot(2))), "the next read");
}

/// A writer that completes a publication inside an attempt: that attempt is rejected and the next one
/// has the newest value, up to fifteen in a row; sixteen in a row exhaust the read.
#[test]
fn a_read_overtaken_by_whole_publications_retries_until_one_attempt_is_left_alone() {
    for times in 1..=BUDGET {
        let (slot, mut writer) = slot();
        writer.publish(&snapshot(1));
        let mut n = 1;
        let write = || {
            n += 1;
            writer.publish(&snapshot(n));
        };
        let (read, attempts) = overtake(&slot, times, write, || slot.read());
        let newest = times as u64 + 1;
        let expected = if times < BUDGET { (Ok(Some(snapshot(newest))), times + 1) } else { (Err(()), BUDGET) };
        assert_eq!((read, attempts), expected, "{times} publications in a row");
        assert_eq!(slot.read(), Ok(Some(snapshot(newest))), "the next read");
    }
}

/// A withdrawal held half way is not "no source": the read reports the overlap, and only a complete
/// withdrawal reads as empty.
#[test]
fn a_held_withdrawal_is_an_overlap_and_a_complete_one_is_empty() {
    let (slot, mut writer) = slot();
    assert_eq!(slot.read(), Ok(None), "never published");
    writer.publish(&snapshot(1));
    assert_eq!(hold(&slot, None, || writer.clear(), || slot.read()), (Err(()), BUDGET));
    assert_eq!(slot.read(), Ok(None));
    writer.publish(&snapshot(2));
    assert_eq!(hold(&slot, Some(BUDGET), || writer.clear(), || slot.read()), (Ok(None), BUDGET));
}

/// The harness itself: a write that fails before it publishes fails the test, held or overtaking, and
/// does not leave the reader waiting.
#[test]
fn a_failed_write_ends_the_collision_and_is_reported() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let slot = FollowSlot::default();
    let failure = |collision: &dyn Fn()| {
        let failed = catch_unwind(AssertUnwindSafe(collision)).unwrap_err();
        failed.downcast_ref::<&str>().map(|said| said.to_string())
    };
    let write = || panic!("the write failed");
    for let_go_at in [Some(1), Some(2), None] {
        assert_eq!(failure(&|| _ = hold(&slot, let_go_at, write, || slot.read())).as_deref(), Some("the write failed"));
    }
    for times in [1, 2, BUDGET] {
        assert_eq!(failure(&|| _ = overtake(&slot, times, write, || slot.read())).as_deref(), Some("the write failed"));
    }
}

/// The reader pauses once after every attempt that met an overlap, a publication under way or one
/// completed meanwhile (the library reports both alike), and never otherwise.
#[test]
fn a_read_pauses_after_each_overlapped_attempt_and_only_then() {
    for (at, pauses) in [(Some(1), 0), (Some(2), 1), (Some(BUDGET), BUDGET - 1), (None, BUDGET)] {
        let (slot, mut writer) = slot();
        _ = hold(&slot, at, || writer.publish(&snapshot(1)), || slot.read());
        assert_eq!(slot.gate.get().unwrap().pauses(), pauses, "held, let go at {at:?}");
    }
    for times in [1, BUDGET] {
        let (slot, mut writer) = slot();
        _ = overtake(&slot, times, || writer.publish(&snapshot(1)), || slot.read());
        assert_eq!(slot.gate.get().unwrap().pauses(), times, "overtaken {times} times");
    }
}

/// The very first publication of a slot, held: the read reports the overlap, not "no source".
#[test]
fn a_first_publication_under_way_is_an_overlap_and_not_an_empty_slot() {
    let (slot, mut writer) = slot();
    assert_eq!(hold(&slot, None, || writer.publish(&snapshot(1)), || slot.read()), (Err(()), BUDGET));
    assert_eq!(slot.read(), Ok(Some(snapshot(1))));
}

/// The slot has one writer at a time. Given back, the right can be taken again, and what was published
/// last stays until the next one publishes.
#[test]
fn a_slot_has_one_writer_at_a_time() {
    let (slot, mut writer) = slot();
    writer.publish(&snapshot(1));
    assert!(FollowSlot::writer(&slot).is_none(), "a second writer");
    drop(writer);
    assert_eq!(slot.read(), Ok(Some(snapshot(1))));
    let mut next = FollowSlot::writer(&slot).expect("the right was given back");
    assert_eq!(slot.read(), Ok(Some(snapshot(1))));
    next.publish(&snapshot(2));
    assert_eq!(slot.read(), Ok(Some(snapshot(2))));
}

/// Both sides run freely, with no gate on the slot: every read is a whole publication no older than
/// the one before it, or an overlap. The slot is never empty once something was published.
///
/// The two sides must have met: a read given up is sixteen overlapped attempts in a row, and at least
/// one is wanted. The writer goes on until the reader has seen one, so their number does not depend on
/// how soon the threads run side by side. On one processor the writer, which does little else than
/// publish, is soon interrupted inside a publication, and the read made then is given up.
#[test]
fn reads_beside_a_free_writer_are_whole_and_never_go_back_or_find_the_slot_empty() {
    /// The publications the reader follows at least.
    const ENOUGH: u64 = 20_000;
    /// The writer's last one, whatever the reader saw: a slot that never reports an overlap ends the
    /// test as a failure.
    const LAST: u64 = 20_000_000;
    let (slot, mut writer) = slot();
    writer.publish(&snapshot(1));
    let seen = AtomicBool::new(false);
    let (mut newest, mut given_up) = (1, 0_u64);
    std::thread::scope(|scope| {
        scope.spawn(|| (2..=LAST).take_while(|_| !seen.load(Ordering::Relaxed)).for_each(|n| writer.publish(&snapshot(n))));
        while newest < LAST && (newest < ENOUGH || given_up == 0) {
            match slot.read() {
                Ok(Some(read)) => {
                    assert_eq!(read, snapshot(read.generation), "a mix of two publications");
                    assert!(read.generation >= newest, "{} after {newest}", read.generation);
                    newest = read.generation;
                }
                Ok(None) => panic!("empty after {newest}"),
                Err(()) => {
                    given_up += 1;
                    std::thread::yield_now();
                }
            }
        }
        seen.store(true, Ordering::Relaxed);
    });
    assert!(given_up > 0, "no read met a publication in {newest} of them");
}
