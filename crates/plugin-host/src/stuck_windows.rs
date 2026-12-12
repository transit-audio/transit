//! "Hide <plug-in>'s windows" for a host thread stuck inside a plug-in (issue #205, ADR 0018
//! amendment 2026-12-09, section F.6).
//!
//! A wedged host thread cannot be stopped, joined or reused: it is inside a plug-in's code. What
//! [`Host::hide_stuck_windows`] does is ask its windows (the plug-ins' editors) to hide, from the
//! calling thread, with [`transit_rt::editor_window::hide_thread_windows`], which never waits for the
//! hung thread: the hide takes effect when that thread next retrieves messages, and while it stays
//! hung Windows keeps its "not responding" ghost in the window's place.
//!
//! It sends the thread no job and marks nothing: the thread is not quarantined, and when the call
//! returns it serves every plug-in again, its queued requests and creations in order. A hidden
//! editor window does not come back: raising refuses an invisible window, and once the thread runs
//! again the formats' editor idle tears an invisible window down as for a user close, so the editor
//! reads closed and opens again from its slot.

use crate::{Host, Worker, lock};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use transit_rt::editor_window::hide_thread_windows;

/// What [`Host::hide_stuck_windows`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HiddenWindows {
    /// The plug-in each stuck thread is inside, one per thread.
    pub plugins: Vec<Arc<str>>,
    /// The windows of those threads asked to hide.
    pub windows: usize,
}

impl Host {
    /// Asks the windows of every host thread that is stuck now to hide (see the module docs).
    /// Never waits for a plug-in and sends no job; a thread that responds is left alone. In inline
    /// mode there is no host thread, so nothing is hidden.
    pub fn hide_stuck_windows(&self) -> HiddenWindows {
        let mut out = HiddenWindows::default();
        let workers: Vec<Arc<Worker>> = lock(&self.inner.workers).clone();
        for w in workers.iter().filter(|w| w.running.load(Ordering::Acquire) && w.is_wedged()) {
            let busy = w.busy_label();
            let windows = hide_thread_windows(w.os_thread.load(Ordering::Acquire));
            log::warn!(
                "plug-in host: the windows of {} ({}, stuck in {}) asked to hide: {windows}; its plug-ins come back when the call returns",
                busy.plugin,
                w.name,
                busy.call,
            );
            out.plugins.push(busy.plugin);
            out.windows += windows;
        }
        out
    }
}
