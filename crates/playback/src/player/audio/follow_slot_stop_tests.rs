//! The callback's follow slot while the library's own publication, or the library's own attempt, is
//! stopped half way. `follow_slot_tests` puts a gate around the library's calls; here the library is
//! stopped inside them, so its real sequence is what the reader meets.
//!
//! The library offers the places to stop only under its `test-hooks` feature, and with that feature its
//! `publish` is not quite the shipped one. So these tests have a feature of their own, off by default,
//! and run by themselves; every other test run has the shipped library:
//! `cargo test -p transit-playback --lib --features publish-test-hooks follow_slot_stop_tests`.
//!
//! The writer is a second thread and both sides meet at barriers: nothing depends on scheduling, a
//! sleep or a clock. The reader runs the loop of [`FollowSlot::read`] itself, over an attempt the test
//! can act in, or [`FollowSlot::read`] as it is where only the writer has to stop.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::Step;
use super::follow_blocks::{Blocks, block_ns};
use super::follow_slot::{ClockDomain, FollowSlot, FollowSnapshot, FollowWriter, MasterPosition, MasterTransport};
#[cfg(debug_assertions)]
use super::follow_slot_gate::Gate;
use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, Barrier};
use transit_realtime_publish::{Observation, ReadPoint, WritePoint};

/// The attempts one read makes.
const BUDGET: usize = 16;
const WRITER_STOPS: [WritePoint; 2] = [WritePoint::AfterOdd, WritePoint::BeforeEven];

/// A snapshot whose every word is `n`'s: a read that mixed two would match neither.
fn snapshot(n: u64) -> FollowSnapshot {
    FollowSnapshot {
        generation: n,
        clock: ClockDomain { ticks: Some(n), newest_ns: Some(n), period_ns: Some(n as f64) },
        transport: MasterTransport::Stopped,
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

/// What is published before a collision and what collides, in each direction between a source and none.
fn directions() -> [(Option<FollowSnapshot>, Option<FollowSnapshot>); 4] {
    let (old, new) = (Some(snapshot(1)), Some(snapshot(2)));
    [(old, new), (old, None), (None, new), (None, None)]
}

/// A slot of its own for every collision, holding `first`.
fn slot(first: Option<FollowSnapshot>) -> (Arc<FollowSlot>, FollowWriter) {
    let slot = Arc::new(FollowSlot::default());
    let mut writer = FollowSlot::writer(&slot).unwrap();
    match first {
        Some(first) => writer.publish(&first),
        None => writer.clear(),
    }
    (slot, writer)
}

struct Meetings {
    begin: Barrier,
    stopped: Barrier,
    resume: Barrier,
    finished: Barrier,
}

/// The reader's hand on the writer's thread.
struct Publications<'a> {
    meet: &'a Meetings,
    left: Cell<usize>,
    inside: Cell<bool>,
}

impl Publications<'_> {
    /// The writer begins its next publication and stands at its stop.
    fn stop(&self) {
        assert!(self.left.get() > 0 && !self.inside.replace(true), "no publication to begin");
        self.meet.begin.wait();
        self.meet.stopped.wait();
    }

    /// The stopped publication is completed.
    fn finish(&self) {
        assert!(self.inside.replace(false), "no publication is stopped");
        self.left.set(self.left.get() - 1);
        self.meet.resume.wait();
        self.meet.finished.wait();
    }

    /// A whole publication.
    fn whole(&self) {
        self.stop();
        self.finish();
    }
}

/// Runs `reads` on this thread beside a writer that makes `publications`, each when `reads` says so,
/// stopping at `at` inside each one. Those `reads` leaves are completed after it, so a failed
/// assertion in it is reported and no thread is left waiting.
fn beside<R>(writer: &mut FollowWriter, at: WritePoint, publications: &[Option<FollowSnapshot>], reads: impl FnOnce(&Publications<'_>) -> R) -> R {
    let meet = Meetings { begin: Barrier::new(2), stopped: Barrier::new(2), resume: Barrier::new(2), finished: Barrier::new(2) };
    std::thread::scope(|scope| {
        let meet = &meet;
        let writing = scope.spawn(move || {
            let publish = |next: &Option<FollowSnapshot>| {
                meet.begin.wait();
                let mut stopped = false;
                let published = writer.publish_stopping(next.as_ref(), |point| {
                    if point == at {
                        stopped = true;
                        meet.stopped.wait();
                        meet.resume.wait();
                    }
                });
                // A refused publication reaches no stop: meet the reader all the same.
                if !stopped {
                    meet.stopped.wait();
                    meet.resume.wait();
                }
                meet.finished.wait();
                stopped && published.is_ok()
            };
            publications.iter().map(publish).collect::<Vec<_>>()
        });
        let control = Publications { meet, left: Cell::new(publications.len()), inside: Cell::new(false) };
        let result = catch_unwind(AssertUnwindSafe(|| reads(&control)));
        let left = control.left.get();
        while control.left.get() > 0 {
            if !control.inside.get() {
                control.stop();
            }
            control.finish();
        }
        let published = writing.join().unwrap_or_else(|failed| resume_unwind(failed));
        let result = result.unwrap_or_else(|failed| resume_unwind(failed));
        assert_eq!((left, published), (0, vec![true; publications.len()]), "publications the reads left, and each one stopped and made");
        result
    })
}

/// What one read did, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Did {
    Value,
    Empty,
    Busy,
    Changed,
    Pause,
}

/// Where a test acts in an attempt: as it begins, or at one of the library's stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum At {
    Begin,
    Inside(ReadPoint),
}

/// One read of `slot` over the library's attempt with its stops, `act` called with the attempt (from 1)
/// and the place in it.
fn read(slot: &FollowSlot, mut act: impl FnMut(usize, At)) -> (Result<Option<FollowSnapshot>, ()>, Vec<Did>) {
    let did = RefCell::new(Vec::new());
    let mut attempt = 0;
    let read = slot.read_stopping(
        |published| {
            attempt += 1;
            act(attempt, At::Begin);
            let observed = published.observe_with(|point| act(attempt, At::Inside(point)));
            did.borrow_mut().push(match observed {
                Observation::Value(..) => Did::Value,
                Observation::Empty(_) => Did::Empty,
                Observation::Busy => Did::Busy,
                Observation::Changed => Did::Changed,
            });
            observed
        },
        || did.borrow_mut().push(Did::Pause),
    );
    (read, did.into_inner())
}

/// What an undisturbed attempt does with `published`.
fn clean(published: Option<FollowSnapshot>) -> Did {
    if published.is_some() { Did::Value } else { Did::Empty }
}

/// The writer stands after its odd store before the read begins. The attempt ends at its first look;
/// with the publication completed, the next one has it, after exactly one pause.
#[test]
fn an_attempt_that_begins_in_a_publication_is_busy_and_costs_one_pause() {
    for (first, next) in directions() {
        for stop in WRITER_STOPS {
            let (slot, mut writer) = slot(first);
            let (read, did) = beside(&mut writer, stop, &[next], |writer| {
                writer.stop();
                read(&slot, |attempt, at| match (attempt, at) {
                    (1, At::Inside(point)) => panic!("an odd first look went on to {point:?}"),
                    (2, At::Begin) => writer.finish(),
                    _ => {}
                })
            });
            assert_eq!((read, did), (Ok(next), vec![Did::Busy, Did::Pause, clean(next)]), "{stop:?}");
        }
    }
}

/// The reader has looked and copied, the writer begins and stands before its even store (or right after
/// the odd one): the attempt's second look finds it odd.
#[test]
fn an_attempt_whose_second_look_finds_a_publication_under_way_is_busy() {
    for (first, next) in directions() {
        for stop in WRITER_STOPS {
            for point in [ReadPoint::AfterEven, ReadPoint::BeforeValidation] {
                let (slot, mut writer) = slot(first);
                let (read, did) = beside(&mut writer, stop, &[next], |writer| {
                    read(&slot, |attempt, at| match (attempt, at) {
                        (1, At::Inside(here)) if here == point => writer.stop(),
                        (2, At::Begin) => writer.finish(),
                        _ => {}
                    })
                });
                assert_eq!((read, did), (Ok(next), vec![Did::Busy, Did::Pause, clean(next)]), "{stop:?}, {point:?}");
            }
        }
    }
}

/// A whole publication between the attempt's first look and its second: the attempt is repeated at
/// once, without a pause, and what it had copied is not returned.
#[test]
fn an_attempt_overtaken_by_a_whole_publication_is_repeated_without_a_pause() {
    for (first, next) in directions() {
        for point in [ReadPoint::AfterEven, ReadPoint::BeforeValidation] {
            let (slot, mut writer) = slot(first);
            let (read, did) = beside(&mut writer, WritePoint::BeforeEven, &[next], |writer| {
                read(&slot, |attempt, at| {
                    if (attempt, at) == (1, At::Inside(point)) {
                        writer.whole();
                    }
                })
            });
            assert_eq!((read, did), (Ok(next), vec![Did::Changed, clean(next)]), "{point:?}");
        }
    }
}

/// "No source" is an answer like any other: it ends the read at once, before anything was published
/// and after a withdrawal. (That an overlapped one is not believed, in both directions, is in the
/// tests above.)
#[test]
fn an_undisturbed_attempt_ends_the_read_with_a_source_or_without() {
    let never = FollowSlot::default();
    assert_eq!(read(&never, |_, _| {}), (Ok(None), vec![Did::Empty]), "never published");
    for first in [Some(snapshot(1)), None] {
        let (slot, _writer) = slot(first);
        assert_eq!(read(&slot, |_, _| {}), (Ok(first), vec![clean(first)]));
    }
}

/// A writer that stands in its publication for the whole read: sixteen attempts, a pause after each,
/// and the read is given up. The shipped read says the same. Completed, the next read has it.
#[test]
fn sixteen_busy_attempts_give_the_read_up() {
    for (first, next) in directions() {
        for stop in WRITER_STOPS {
            let (slot, mut writer) = slot(first);
            beside(&mut writer, stop, &[next], |writer| {
                writer.stop();
                assert_eq!(read(&slot, |_, _| {}), (Err(()), [Did::Busy, Did::Pause].repeat(BUDGET)), "{stop:?}");
                assert_eq!(slot.read(), Err(()), "{stop:?}: the shipped read");
                writer.finish();
            });
            assert_eq!(slot.read(), Ok(next), "{stop:?}: the next read");
        }
    }
}

/// The shipped read, its own attempt included, over the library's own busy answer: the gate here answers
/// nothing, it only counts. Sixteen pauses, then none for the read that finds the publication complete.
///
/// A publication completed during the shipped attempt has no such test. That attempt is one library call
/// (`observe`) without a stop: a publication made before or after it is not during it, and one on a free
/// thread would be there by chance.
#[cfg(debug_assertions)]
#[test]
fn the_shipped_read_pauses_after_each_busy_answer_of_the_library() {
    for (first, next) in directions() {
        for stop in WRITER_STOPS {
            let (slot, mut writer) = slot(first);
            let gate = slot.gate.get_or_init(Gate::new);
            beside(&mut writer, stop, &[next], |writer| {
                writer.stop();
                assert_eq!((slot.read(), gate.pauses()), (Err(()), BUDGET), "{stop:?}");
                writer.finish();
            });
            assert_eq!((slot.read(), gate.pauses()), (Ok(next), BUDGET), "{stop:?}: the next read");
        }
    }
}

/// Overtaken fifteen times in a row, the sixteenth attempt has the newest publication; overtaken sixteen
/// times, the read is given up. No pause in either.
#[test]
fn a_read_survives_fifteen_overtakings_and_not_sixteen() {
    for times in [BUDGET - 1, BUDGET] {
        let (slot, mut writer) = slot(Some(snapshot(1)));
        let publications: Vec<_> = (0..times as u64).map(|n| Some(snapshot(n + 2))).collect();
        let (result, did) = beside(&mut writer, WritePoint::BeforeEven, &publications, |writer| {
            read(&slot, |attempt, at| {
                if attempt <= times && at == At::Inside(ReadPoint::BeforeValidation) {
                    writer.whole();
                }
            })
        });
        let newest = Some(snapshot(times as u64 + 1));
        let mut expected = vec![Did::Changed; times];
        if times < BUDGET {
            expected.push(Did::Value);
        }
        assert_eq!((result, did), (if times < BUDGET { Ok(newest) } else { Err(()) }, expected), "{times} times");
        assert_eq!(slot.read(), Ok(newest), "{times} times: the next read");
    }
}

/// The callback at a block boundary, with the shipped read: a withdrawal held half way is one missed
/// read, and the source it had is kept; completed, the source is gone at the next block.
#[test]
fn the_callback_counts_one_missed_read_and_keeps_the_source_it_had() {
    for stop in WRITER_STOPS {
        let (slot, mut writer) = slot(Some(snapshot(1)));
        let mut blocks = Blocks::new(&slot);
        assert_eq!(blocks.block(block_ns()), Step::Idle, "a stopped source");
        beside(&mut writer, stop, &[None], |writer| {
            writer.stop();
            assert_eq!(blocks.block(2 * block_ns()), Step::Idle, "{stop:?}: the block that collided");
            assert_eq!((blocks.follow.missed, blocks.follow.active()), (1, true), "{stop:?}");
            writer.finish();
        });
        assert_eq!(blocks.block(3 * block_ns()), Step::Off, "{stop:?}: the next block");
        assert_eq!((blocks.follow.missed, blocks.follow.active()), (1, false), "{stop:?}");
    }
}
