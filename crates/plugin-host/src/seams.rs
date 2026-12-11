//! Test seams (feature `testing`): they let a test order the host's steps by handshake instead of
//! by the clock. Without the feature they compile to nothing.

#[cfg(feature = "testing")]
std::thread_local! {
    /// What the next creation submitted on this thread runs once it is queued on its thread's
    /// list and before it is sent there.
    static BEFORE_SEND: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

/// Runs `f` inside the next creation this thread submits, after the creation is on its thread's
/// list of movable creations and before it is sent to that thread (once).
#[cfg(feature = "testing")]
#[doc(hidden)]
pub fn before_creation_send(f: Box<dyn FnOnce()>) {
    BEFORE_SEND.with(|b| *b.borrow_mut() = Some(f));
}

#[cfg(feature = "testing")]
pub(crate) fn run_before_creation_send() {
    if let Some(f) = BEFORE_SEND.with(|b| b.borrow_mut().take()) {
        f();
    }
}

#[cfg(not(feature = "testing"))]
pub(crate) fn run_before_creation_send() {}

#[cfg(feature = "testing")]
impl crate::Host {
    /// Changes how long a creation may run before its thread counts as wedged, from now on (also
    /// for a creation already running): a test passes a long budget while it sets a situation up
    /// and a short one when the creation should wedge, so no step races the clock.
    #[doc(hidden)]
    pub fn set_creation_timeout(&self, budget: std::time::Duration) {
        let nanos = u64::try_from(budget.as_nanos()).unwrap_or(u64::MAX);
        self.inner.creation_timeout.store(nanos, std::sync::atomic::Ordering::Release);
    }

    /// The slow-load handover (#82) now, by handshake instead of the request timeout: the creations
    /// queued on the current thread that are not bound to its modules move to a fresh thread, which
    /// becomes current. Until installment G.3 this is how a test puts one render's instances on two
    /// host threads without racing the clock.
    #[doc(hidden)]
    pub fn hand_queued_creations_over(&self) {
        let current = crate::lock(&self.inner.current).clone();
        if let Some(current) = current {
            self.take_over(&current, true);
        }
    }
}

/// What a turn of a host thread's loop did, as [`record_loop_steps`] records it (ADR 0018,
/// amendment section F.1).
pub(crate) const STEP_OFFLINE: &str = "offline";
pub(crate) const STEP_JOB: &str = "job";
pub(crate) const STEP_DISPATCH: &str = "dispatch";
pub(crate) const STEP_TICK: &str = "tick";

/// The loop steps recorded per host thread (test seam).
#[cfg(feature = "testing")]
type Steps = std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>;

#[cfg(feature = "testing")]
fn recorders() -> &'static std::sync::Mutex<Vec<(std::thread::ThreadId, Steps)>> {
    static RECORDERS: std::sync::Mutex<Vec<(std::thread::ThreadId, Steps)>> = std::sync::Mutex::new(Vec::new());
    &RECORDERS
}

/// Records, from now on, every step the loop of host thread `thread` takes (an offline servicing
/// entry, a job, a window-message pass, a tick), in order, so a test reads the loop's order
/// instead of timing it.
#[cfg(feature = "testing")]
#[doc(hidden)]
pub fn record_loop_steps(thread: std::thread::ThreadId) -> Steps {
    let steps = Steps::default();
    crate::lock(recorders()).push((thread, std::sync::Arc::clone(&steps)));
    steps
}

#[cfg(feature = "testing")]
pub(crate) fn loop_step(step: &'static str) {
    let me = std::thread::current().id();
    let found = crate::lock(recorders()).iter().find(|(t, _)| *t == me).map(|(_, s)| std::sync::Arc::clone(s));
    if let Some(steps) = found {
        crate::lock(&steps).push(step);
    }
}

#[cfg(not(feature = "testing"))]
pub(crate) fn loop_step(_step: &'static str) {}
