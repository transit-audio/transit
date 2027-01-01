//! Host calls into plug-in code on this thread's stack (issue #205).
//!
//! A plug-in's main thread runs both the host's calls into it (a creation, a state load, an
//! editor open, a window message for its editor) and the host's own servicing of what plug-ins
//! asked for (VST3 `restartComponent`, CLAP `request_restart` and `request_callback`, parameter
//! rescans) and each editor's `idle`. Servicing deactivates and reactivates instances, so it must
//! never run inside a call into a plug-in: a call that pumps the message loop (a progress dialog,
//! a wait that dispatches messages) could otherwise reach the servicing and call `setActive(false)`
//! on an instance in the middle of a preset load, which a plug-in holding its own lock turns into
//! a deadlock.
//!
//! The plug-in host enters a [`HostCall`] around every call it makes into plug-in code; the
//! formats' servicing and editor `idle` check [`active`] first and, while a call is on the stack,
//! leave the requests for the next idle and count the deferral ([`deferred`]). The scope is per
//! thread and covers every instance: two instances of one plug-in often share its library's
//! locks, so servicing a sibling inside the call is the same hazard.
//!
//! The same hazard comes the other way on macOS, where the plug-in main thread is the UI thread: a
//! plug-in's popup menu or modal panel runs a nested run loop from its own event handler, and the
//! app's frame runs inside it. The UI frame enters a scope for such a frame too ([`enter_nested_loop`]).
//! There the values an editor has reported are still handed on ([`edits_only`]): the plug-in's own
//! control may be what is being dragged, and a queue nobody empties drops what it has no room for.

use std::cell::Cell;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU64, Ordering};

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    static LOOPS: Cell<u32> = const { Cell::new(0) };
}

static DEFERRED: AtomicU64 = AtomicU64::new(0);

/// A host call into plug-in code is on this thread's stack while this lives. Not `Send`: it
/// belongs to the thread that entered it.
#[must_use = "the call is on the stack only while the scope lives"]
pub struct HostCall {
    _thread: PhantomData<*const ()>,
}

/// Enters a host call on this thread (nested calls count).
pub fn enter() -> HostCall {
    DEPTH.with(|d| d.set(d.get().saturating_add(1)));
    HostCall { _thread: PhantomData }
}

impl Drop for HostCall {
    fn drop(&mut self) {
        DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

/// A plug-in's own nested run loop runs this thread while this lives. Not `Send`, as [`HostCall`].
#[must_use = "the loop is on the stack only while the scope lives"]
pub struct NestedLoop {
    _thread: PhantomData<*const ()>,
}

/// Enters work that a plug-in's own nested run loop runs on this thread (macOS: the app's frame
/// inside a plug-in's popup menu). [`active`] is true in it.
pub fn enter_nested_loop() -> NestedLoop {
    LOOPS.with(|d| d.set(d.get().saturating_add(1)));
    NestedLoop { _thread: PhantomData }
}

impl Drop for NestedLoop {
    fn drop(&mut self) {
        LOOPS.with(|d| d.set(d.get().saturating_sub(1)));
    }
}

/// Whether plug-in code is on this thread's stack, through a host call into it or a nested run loop of
/// its own: servicing and editor `idle` must wait for the next idle.
#[must_use]
pub fn active() -> bool {
    DEPTH.with(Cell::get) > 0 || LOOPS.with(Cell::get) > 0
}

/// Whether an editor's `idle` may still hand on the parameter values the plug-in has reported, and
/// nothing else: in a plug-in's own nested run loop, but not inside a host call.
#[must_use]
pub fn edits_only() -> bool {
    LOOPS.with(Cell::get) > 0 && DEPTH.with(Cell::get) == 0
}

/// Counts one servicing (or editor idle) left for the next idle because a host call was on the
/// stack.
pub fn defer() {
    DEFERRED.fetch_add(1, Ordering::Relaxed);
}

/// How many servicings and editor idles were deferred in this process (the diagnostics report).
#[must_use]
pub fn deferred() -> u64 {
    DEFERRED.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scope_marks_this_thread_only_and_nests() {
        assert!(!active());
        let outer = enter();
        assert!(active());
        {
            let _inner = enter();
            assert!(active());
        }
        assert!(active(), "the outer call is still on the stack");
        assert!(!std::thread::spawn(active).join().unwrap_or(true), "another thread has no call on its stack");
        drop(outer);
        assert!(!active());
    }

    #[test]
    fn a_nested_loop_leaves_only_the_reported_values_to_hand_on_and_a_host_call_nothing() {
        assert!(!active() && !edits_only());
        let nested = enter_nested_loop();
        assert!(active() && edits_only());
        {
            let _call = enter();
            assert!(active() && !edits_only(), "a host call made inside the loop");
        }
        assert!(edits_only());
        drop(nested);
        assert!(!active() && !edits_only());
    }

    #[test]
    fn deferrals_are_counted() {
        let before = deferred();
        defer();
        assert!(deferred() > before);
    }
}
