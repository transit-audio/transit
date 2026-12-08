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
}
