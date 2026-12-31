//! Test support: makes a publication of the callback's follow slot collide with a read of it, in an
//! order the test decides. The writer is a real second thread; both sides meet at barriers, so no
//! outcome depends on scheduling, a sleep or a clock.
//!
//! Two collisions exist, because the reader rejects a read for two reasons ([`FollowSlot::read`]):
//!
//! - [`hold`]: the sequence is ODD. The writer stops between its two sequence stores, and is let go
//!   as the reader begins the attempt the test names, or only once the reads are over.
//! - [`overtake`]: the sequence CHANGED. The writer makes one whole publication after the reader has
//!   copied the words and before it looks at the sequence again.
//!
//! The slot calls [`Gate::at`] in test builds only, and it does nothing on a slot no test has put a
//! gate on (one atomic load, no allocation). An optimized test build has no gate, and none of the
//! tests that need one: there `follow_slot_bench` measures the slot as it ships.

use super::follow_slot::FollowSlot;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Barrier;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Where the slot is when it calls the gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Point {
    /// The writer, after its first sequence store and before any word.
    Held,
    /// The reader, as an attempt begins.
    Attempt,
    /// The reader, after it copied the words and before it looks at the sequence again.
    Copied,
}

/// The attempts a read made, and the attempt (from 1) at which a held writer is let go.
pub(super) struct Gate {
    /// The next publication stops at [`Point::Held`].
    armed: AtomicBool,
    /// 0: not during the reads.
    let_go_at: AtomicUsize,
    let_go: AtomicBool,
    attempts: AtomicUsize,
    /// Whole publications still to make at [`Point::Copied`].
    overtakes: AtomicUsize,
    held: Barrier,
    resume: Barrier,
    finished: Barrier,
}

impl Gate {
    fn new() -> Self {
        Self {
            armed: AtomicBool::new(false),
            let_go_at: AtomicUsize::new(0),
            let_go: AtomicBool::new(true),
            attempts: AtomicUsize::new(0),
            overtakes: AtomicUsize::new(0),
            held: Barrier::new(2),
            resume: Barrier::new(2),
            finished: Barrier::new(2),
        }
    }

    pub(super) fn at(&self, point: Point) {
        match point {
            Point::Held => {
                if self.armed.swap(false, Ordering::AcqRel) {
                    self.held.wait();
                    self.resume.wait();
                }
            }
            Point::Attempt => {
                let attempt = self.attempts.fetch_add(1, Ordering::AcqRel) + 1;
                if attempt == self.let_go_at.load(Ordering::Acquire) {
                    self.let_go();
                }
            }
            Point::Copied => {
                let left = self.overtakes.load(Ordering::Acquire);
                if left > 0 {
                    self.overtakes.store(left - 1, Ordering::Release);
                    self.resume.wait();
                    self.finished.wait();
                }
            }
        }
    }

    /// Lets the held writer go and waits until its publication is complete (once).
    fn let_go(&self) {
        if !self.let_go.swap(true, Ordering::AcqRel) {
            self.resume.wait();
            self.finished.wait();
        }
    }
}

/// Runs `write` (one publication or more of `slot`; its first one is held) on its own thread, then
/// `reads` on this one while the slot's sequence is odd. The writer finishes as attempt `let_go_at`
/// of the reads begins (attempts are counted from 1 over all of `reads`), or after them. Returns
/// what `reads` returned and the attempts made.
pub(super) fn hold<R>(slot: &FollowSlot, let_go_at: Option<usize>, write: impl FnOnce() + Send, reads: impl FnOnce() -> R) -> (R, usize) {
    let gate = slot.gate.get_or_init(Gate::new);
    gate.attempts.store(0, Ordering::Release);
    gate.let_go_at.store(let_go_at.unwrap_or(0), Ordering::Release);
    gate.let_go.store(false, Ordering::Release);
    gate.armed.store(true, Ordering::Release);
    let (result, published) = std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            // A failed write meets the reader at every barrier left, and is reported after that.
            let written = catch_unwind(AssertUnwindSafe(write));
            // Nothing was published: meet the reader all the same, so that the test fails instead of
            // waiting for ever.
            let published = !gate.armed.load(Ordering::Acquire);
            gate.at(Point::Held);
            gate.finished.wait();
            written.map(|()| published)
        });
        gate.held.wait();
        // A failed assertion in the reads must reach the test's report, so the writer is let go first.
        let result = catch_unwind(AssertUnwindSafe(reads));
        gate.let_go();
        // The write's failure first: the reads may have failed because of it.
        let published = writer.join().and_then(|written| written).unwrap_or_else(|failed| resume_unwind(failed));
        (result.unwrap_or_else(|failed| resume_unwind(failed)), published)
    });
    gate.let_go_at.store(0, Ordering::Release);
    assert!(published, "the writer made no publication to hold");
    (result, gate.attempts.load(Ordering::Acquire))
}

/// Runs `reads` on this thread while another thread makes one whole publication (`write`) inside each
/// of the first `times` attempts, between the reader's copy of the words and its second look at the
/// sequence. Returns what `reads` returned and the attempts made.
pub(super) fn overtake<R>(slot: &FollowSlot, times: usize, mut write: impl FnMut() + Send, reads: impl FnOnce() -> R) -> (R, usize) {
    let gate = slot.gate.get_or_init(Gate::new);
    gate.attempts.store(0, Ordering::Release);
    gate.overtakes.store(times, Ordering::Release);
    let done = AtomicBool::new(false);
    let (result, left) = std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            // After a failed write it writes no more, and still meets the reader at every barrier.
            let mut written = Ok(());
            loop {
                gate.resume.wait();
                if done.load(Ordering::Acquire) {
                    return written;
                }
                if written.is_ok() {
                    written = catch_unwind(AssertUnwindSafe(&mut write));
                }
                gate.finished.wait();
            }
        });
        let result = catch_unwind(AssertUnwindSafe(reads));
        let left = gate.overtakes.swap(0, Ordering::AcqRel);
        done.store(true, Ordering::Release);
        gate.resume.wait();
        // The write's failure first: the reads may have failed because of it.
        writer.join().and_then(|written| written).unwrap_or_else(|failed| resume_unwind(failed));
        (result.unwrap_or_else(|failed| resume_unwind(failed)), left)
    });
    assert_eq!(left, 0, "the reads ended before every publication was made");
    (result, gate.attempts.load(Ordering::Acquire))
}
