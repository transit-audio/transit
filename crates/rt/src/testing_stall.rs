//! Stall bounds for tests that wait on a real thread (E49; the native MIDI worker recurrence of
//! 2026-12-10, where a 10 s guard ran out on a healthy worker starved by a heavily loaded machine).
//!
//! A test that waits for another thread to reach a state polls a condition that only that
//! thread's progress can make true, so the wall clock decides nothing on a healthy run however
//! slow it is. The bound is a deadlock guard only: it turns a hang (a deadlock, a lost wake, a
//! lost message) into a failure that names the wait and the caller's line. It is far above
//! anything a starved machine stretches a healthy wait to: the run that failed took 734 s for its
//! whole test binary, one wait inside it is a small part of that.
//!
//! Tests name no bound of their own: they wait with [`until`] or [`recv`], or take [`bound`] or
//! [`deadline`] for a call that accepts a timeout. A negative control shows that a truly stuck
//! thread still fails the test without waiting minutes: [`with_bound`] injects a short bound for
//! the calling thread, and the environment variable `TRANSIT_TEST_STALL_BOUND_MS` injects one for
//! a whole run of unchanged tests (`TRANSIT_TEST_STALL_BOUND_MS=2000 cargo test ...`).
// A wait that runs out its bound fails the test that called it: panicking is the point.
#![allow(clippy::panic)]

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// The deadlock guard of every stall-bounded wait: ten minutes.
// timing: stall-bound a deadlock guard only; success always needs the awaited state, never a time
pub const BOUND: Duration = Duration::from_secs(600);

/// The environment variable that injects a bound, in milliseconds, for a negative-control run.
pub const BOUND_VAR: &str = "TRANSIT_TEST_STALL_BOUND_MS";

/// How often [`until`] polls its condition.
const POLL: Duration = Duration::from_millis(1);

thread_local! {
    static INJECTED: Cell<Option<Duration>> = const { Cell::new(None) };
}

fn from_env() -> Option<Duration> {
    static ENV: OnceLock<Option<Duration>> = OnceLock::new();
    *ENV.get_or_init(|| std::env::var(BOUND_VAR).ok().and_then(|ms| ms.trim().parse().ok()).map(Duration::from_millis))
}

/// The bound in force for the calling thread: one [`with_bound`] injected, else one
/// [`BOUND_VAR`] injected, else [`BOUND`].
#[must_use]
pub fn bound() -> Duration {
    INJECTED.get().or_else(from_env).unwrap_or(BOUND)
}

/// Runs `f` with `bound` in force for the calling thread's waits (a negative control's stuck
/// thread fails at once instead of after minutes). The previous bound is restored afterwards,
/// also when `f` panics.
pub fn with_bound<R>(bound: Duration, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Duration>);
    impl Drop for Restore {
        fn drop(&mut self) {
            INJECTED.set(self.0);
        }
    }
    let _restore = Restore(INJECTED.replace(Some(bound)));
    f()
}

/// When a wait that starts now runs out the bound.
#[must_use]
pub fn deadline() -> Instant {
    Instant::now() + bound()
}

/// Polls `ready` about once a millisecond until it holds.
///
/// # Panics
///
/// Naming `what` and the caller's line, only when the bound runs out first.
#[track_caller]
pub fn until(what: &str, ready: impl FnMut() -> bool) {
    until_every(POLL, what, ready);
}

/// [`until`] with its own polling period, for a loop whose iterations are frames of a given
/// length.
///
/// # Panics
///
/// As [`until`].
#[track_caller]
pub fn until_every(period: Duration, what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = deadline();
    while !ready() {
        if Instant::now() >= deadline {
            stalled(what);
        }
        std::thread::park_timeout(period);
    }
}

/// Receives from `rx`.
///
/// # Panics
///
/// Naming `what`, when the bound runs out first or the sender hangs up.
#[must_use]
#[track_caller]
pub fn recv<T>(rx: &Receiver<T>, what: &str) -> T {
    match rx.recv_timeout(bound()) {
        Ok(value) => value,
        Err(RecvTimeoutError::Timeout) => stalled(what),
        Err(RecvTimeoutError::Disconnected) => panic!("{what}: the sender hung up"),
    }
}

/// Fails the calling test: `what` did not happen within the bound.
///
/// # Panics
///
/// Always: that is its job.
#[track_caller]
pub fn stalled(what: &str) -> ! {
    panic!("stalled: {what} (not within the stall bound of {:?}: a deadlock or a lost wake, never a slow but healthy run)", bound())
}
