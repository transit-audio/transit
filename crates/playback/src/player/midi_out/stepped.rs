//! Test builds: the MIDI output thread's notion of time, owned by the test. A thread started by
//! [`super::Out::start`] on a thread where a clock is installed reads it instead of the host clock:
//! an event due at T goes out when the test steps the clock to T, never before, and never because a
//! real instant arrived. The thread still polls its rings (every millisecond, as it does on the host
//! clock), but no outcome waits on that: the test asks for a whole pass of the thread's loop
//! ([`MidiClock::settle`], or [`MidiClock::step_to`], which steps and then settles) and reads what
//! was sent, at which stepped instant.
//!
//! Imitates the device clock's stepped host clock: a shared value the test sets, installed on the
//! starting thread so a Player that starts the output thread itself picks it up.
//!
//! Caller integration tests (the `test-hooks` feature) reach it through [`SteppedMidiClock`] and
//! `Player::enable_midi_stepped_for_test`; product builds compile none of it.
#![cfg_attr(not(test), allow(dead_code))]

use std::cell::RefCell;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::Thread;
use std::time::{Duration, Instant};

/// A pass the test asked for that has not finished in this long is a hung output thread.
const STALL: Duration = Duration::from_secs(10);

#[derive(Default)]
struct State {
    /// Host nanoseconds, as the output thread reads them.
    now: u64,
    /// Passes the test asked for.
    asked: u64,
    /// The newest request that a whole pass of the loop started after (and has finished).
    done: u64,
    /// The earliest deadline pending at the end of the latest finished pass.
    next: Option<u64>,
    /// Every successful send, in order: the stepped instant and the message.
    sent: Vec<(u64, Vec<u8>)>,
    /// The output thread, woken by a step or a request.
    thread: Option<Thread>,
}

#[derive(Clone)]
pub(in crate::player) struct MidiClock(Arc<(Mutex<State>, Condvar)>);

impl MidiClock {
    pub(in crate::player) fn new(now_ns: u64) -> Self {
        Self(Arc::new((Mutex::new(State { now: now_ns, ..State::default() }), Condvar::new())))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(in crate::player) fn now_ns(&self) -> u64 {
        self.state().now
    }

    /// Sets the time without a pass: for the scheduler driven synchronously, with no thread.
    pub(in crate::player) fn set(&self, now_ns: u64) {
        self.state().now = now_ns;
    }

    /// Steps the time forward to `now_ns`, then waits for a whole pass of the output thread's loop
    /// at that time: on return, everything due at or before `now_ns` that was pushed or queued
    /// before the call has gone out.
    pub(in crate::player) fn step_to(&self, now_ns: u64) {
        {
            let mut state = self.state();
            assert!(now_ns >= state.now, "the stepped clock goes forward: {now_ns} < {}", state.now);
            state.now = now_ns;
        }
        self.settle();
    }

    /// Waits for a whole pass of the output thread's loop that started after this call, with the
    /// time unchanged: it has taken the control queue and both rings as they were at the call and
    /// sent what is due. A pass that does not finish within the stall bound is a hung output
    /// thread: the test fails there (compiled only for tests and the `test-hooks` feature).
    #[allow(clippy::panic)]
    pub(in crate::player) fn settle(&self) {
        let (lock, done) = &*self.0;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        state.asked += 1;
        let want = state.asked;
        if let Some(thread) = &state.thread {
            thread.unpark();
        }
        let deadline = Instant::now() + STALL;
        // timing: stall-bound waits for the real MIDI output thread to finish one pass of its loop;
        // a pass does no waiting of its own, so only a hung thread reaches the 10 s bound.
        while state.done < want {
            let left = deadline
                .checked_duration_since(Instant::now())
                .unwrap_or_else(|| panic!("the MIDI output thread did not finish a pass within the {STALL:?} stall bound (hung)"));
            state = done.wait_timeout(state, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// The earliest deadline pending after the latest finished pass (`None`: nothing pending).
    pub(in crate::player) fn next_due(&self) -> Option<u64> {
        self.state().next
    }

    /// Every message the output thread has sent, with the stepped instant it went out at.
    pub(in crate::player) fn sent(&self) -> Vec<(u64, Vec<u8>)> {
        self.state().sent.clone()
    }

    // The output thread's side.

    pub(super) fn attach(&self, thread: Thread) {
        self.state().thread = Some(thread);
    }

    /// The start of a pass: the newest request it answers.
    pub(super) fn begin(&self) -> u64 {
        self.state().asked
    }

    /// The end of a pass that started at request `asked`, with `next` the earliest pending deadline.
    pub(super) fn end(&self, asked: u64, next: Option<u64>) {
        let (lock, done) = &*self.0;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        state.done = state.done.max(asked);
        state.next = next;
        done.notify_all();
    }

    pub(super) fn record(&self, message: &[u8]) {
        let mut state = self.state();
        let now = state.now;
        state.sent.push((now, message.to_vec()));
    }

    /// Between passes: woken at once by a step or a request; otherwise the rings are polled every
    /// millisecond, as on the host clock.
    pub(super) fn wait(&self) {
        std::thread::park_timeout(Duration::from_millis(1));
    }
}

thread_local! {
    static INSTALLED: RefCell<Option<MidiClock>> = const { RefCell::new(None) };
}

/// The MIDI output threads this thread starts read `clock` until the returned guard drops.
pub(in crate::player) fn install(clock: &MidiClock) -> Installed {
    INSTALLED.with(|installed| *installed.borrow_mut() = Some(clock.clone()));
    Installed(())
}

pub(in crate::player) struct Installed(());

impl Drop for Installed {
    fn drop(&mut self) {
        INSTALLED.with(|installed| *installed.borrow_mut() = None);
    }
}

pub(super) fn installed() -> Option<MidiClock> {
    INSTALLED.with(|installed| installed.borrow().clone())
}

/// A caller integration test's handle on the stepped clock of a Player's MIDI output thread
/// (`Player::enable_midi_stepped_for_test`): the same operations as the crate's own tests use.
#[derive(Clone)]
pub struct SteppedMidiClock(pub(in crate::player) MidiClock);

impl SteppedMidiClock {
    /// The stepped host time, in nanoseconds.
    #[must_use]
    pub fn now_ns(&self) -> u64 {
        self.0.now_ns()
    }

    /// Steps forward to `now_ns` (never back), then waits for a whole pass of the output thread at
    /// that time.
    pub fn step_to(&self, now_ns: u64) {
        self.0.step_to(now_ns);
    }

    /// Waits for a whole pass of the output thread that started after this call, the time unchanged.
    pub fn settle(&self) {
        self.0.settle();
    }

    /// The earliest deadline pending after the latest finished pass.
    #[must_use]
    pub fn next_due(&self) -> Option<u64> {
        self.0.next_due()
    }

    /// Every message sent, with the stepped instant it went out at.
    #[must_use]
    pub fn sent(&self) -> Vec<(u64, Vec<u8>)> {
        self.0.sent()
    }
}
