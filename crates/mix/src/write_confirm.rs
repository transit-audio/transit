//! Confirmed writes (ADR 0058 P.8 with the bounded design of the #614 judgment, rule C3 with its
//! C1 fast path): a written automation point is committed only after an applicable occurrence of
//! its application is confirmed presented.
//!
//! While a Player confirms presentation ([`MixEngine::confirm_write_stamps`]), the writer's reports
//! do not go to the ring when the block renders: they are held in a preallocated store and released,
//! in order, at the end of a device callback whose fill succeeded ([`MixEngine::release_write_stamps`]).
//! A fill that fails publishes none of them: they are omitted and counted
//! ([`MixEngine::write_fill_failed`]). A store that is full takes nothing more: the report is counted
//! as dropped and breaks its run, as a full ring does. No allocation, lock or wait: the store is
//! made with the writer on the control thread; its work is bounded by its capacity.

use super::*;

/// Reports the held store keeps (a callback's worth of reports is far less; measured with the rest
/// of the store sizes before it is fixed).
pub const HELD: usize = 4096;

/// The held reports of the writer.
pub(crate) struct Confirm {
    /// A Player confirms presentation: reports are held until it does.
    pub(super) on: bool,
    held: Vec<WriteStamp>,
    omitted: Arc<AtomicU64>,
}

impl Confirm {
    /// The store (control thread: allocates).
    pub(super) fn new(omitted: Arc<AtomicU64>) -> Confirm {
        Confirm { on: false, held: Vec::with_capacity(HELD), omitted }
    }

    /// Holds `x`; false when the store is full (nothing is published early).
    pub(super) fn hold(&mut self, x: WriteStamp) -> bool {
        if self.held.len() >= self.held.capacity() {
            return false;
        }
        self.held.push(x);
        true
    }
}

impl StampWriter {
    /// Audio thread, at the end of a callback whose fill succeeded: every held report goes to the
    /// ring in order. One the ring cannot hold is counted and breaks every run (its track's run
    /// state is gone by now: more is cut, nothing continues across the loss).
    pub(crate) fn release(&mut self) {
        let mut lost = false;
        for i in 0..self.confirm.held.len() {
            let x = self.confirm.held[i];
            if self.tx.push(x).is_err() {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                lost = true;
            }
        }
        self.confirm.held.clear();
        if lost {
            self.break_runs();
        }
    }

    /// Audio thread: the fill failed, so nothing it rendered was presented: every held report is
    /// omitted and counted, and every run is broken.
    pub(crate) fn fill_failed(&mut self) {
        let n = self.confirm.held.len() as u64;
        self.confirm.held.clear();
        if n > 0 {
            self.confirm.omitted.fetch_add(n, Ordering::Relaxed);
            self.break_runs();
        }
    }
}

impl MixEngine {
    /// Control thread, before the engine goes to the audio thread: a Player confirms the
    /// presentation of what this engine renders, so its write reports are held until it does
    /// ([`MixEngine::release_write_stamps`]).
    pub fn confirm_write_stamps(&mut self, on: bool) {
        if let Some(w) = self.stamps.as_mut() {
            w.confirm.on = on;
        }
    }

    /// Audio thread, at the end of a device callback whose fill succeeded: the held write reports
    /// are published.
    pub fn release_write_stamps(&mut self) {
        if let Some(w) = self.stamps.as_mut() {
            w.release();
        }
    }

    /// Audio thread: the callback's fill failed: its held write reports are omitted and counted.
    pub fn write_fill_failed(&mut self) {
        if let Some(w) = self.stamps.as_mut() {
            w.fill_failed();
        }
    }
}
