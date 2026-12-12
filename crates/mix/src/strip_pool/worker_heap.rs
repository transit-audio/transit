//! Test seam (feature `testing`, never in the app): the heap operations each render worker makes
//! while it renders a strip. The workers render inside the callback's deadline, so an allocation
//! there can stall the callback as one on the audio thread can; the audio thread's own count does
//! not see them. A worker is known by its index `k` (its thread is `transit-strip-{k}`); its first
//! render is kept apart, since a thread's first use may set up state.

use crate::MAX_RENDER_WORKERS;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use transit_rt::testing::{AllocStats, count_this_thread, counting, thread_stats};

/// One worker's figures.
#[derive(Default)]
struct Slot {
    renders: AtomicU64,
    total: [AtomicU64; 3],
    first: [AtomicU64; 3],
}

/// Every worker's figures (in the pool's counters).
#[derive(Default)]
pub(super) struct WorkerHeap {
    slots: [Slot; MAX_RENDER_WORKERS],
    /// Renders on a thread whose name gives no worker index: uncounted, so a test fails on any.
    unnamed: AtomicU64,
}

/// What one render worker allocated and freed while it rendered strips, as a test reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkerHeapFigures {
    /// Strip renders the worker has done.
    pub renders: u64,
    /// Heap operations over all of them.
    pub total: AllocStats,
    /// Heap operations in its first render.
    pub first: AllocStats,
}

fn add(to: &[AtomicU64; 3], s: AllocStats) {
    to[0].fetch_add(s.allocs, Relaxed);
    to[1].fetch_add(s.frees, Relaxed);
    to[2].fetch_add(s.bytes, Relaxed);
}

fn load(from: &[AtomicU64; 3]) -> AllocStats {
    AllocStats { allocs: from[0].load(Relaxed), frees: from[1].load(Relaxed), bytes: from[2].load(Relaxed) }
}

/// The calling worker's index, from its thread's name.
fn worker_index() -> Option<usize> {
    std::thread::current().name()?.strip_prefix("transit-strip-")?.parse().ok()
}

impl WorkerHeap {
    /// Runs `render` (one strip on a render worker) with the worker's heap operations counted.
    pub(super) fn around(&self, render: impl FnOnce()) {
        /// Puts the thread's counting back on drop, also when the render unwinds (the worker
        /// catches the panic and goes on rendering).
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                count_this_thread(self.0);
            }
        }
        let slot = worker_index().and_then(|k| self.slots.get(k));
        if slot.is_none() {
            self.unnamed.fetch_add(1, Relaxed);
        }
        let restore = Restore(counting());
        count_this_thread(true);
        let before = thread_stats();
        render();
        let heap = thread_stats().since(before);
        drop(restore);
        if let Some(slot) = slot {
            if slot.renders.fetch_add(1, Relaxed) == 0 {
                add(&slot.first, heap);
            }
            add(&slot.total, heap);
        }
    }

    /// Renders on a thread whose name gives no worker index (a renamed worker thread): their heap
    /// operations went uncounted.
    pub(super) fn unnamed(&self) -> u64 {
        self.unnamed.load(Relaxed)
    }

    /// Every worker's figures so far, by index.
    pub(super) fn read(&self) -> [WorkerHeapFigures; MAX_RENDER_WORKERS] {
        std::array::from_fn(|k| {
            let s = &self.slots[k];
            WorkerHeapFigures { renders: s.renders.load(Relaxed), total: load(&s.total), first: load(&s.first) }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A render that unwinds leaves the worker thread's counting as it was.
    #[test]
    fn a_render_that_unwinds_puts_the_counting_back() {
        let heap = WorkerHeap::default();
        let counted_after = std::thread::Builder::new()
            .name("transit-strip-0".into())
            .spawn(move || {
                let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| heap.around(|| panic!("inside the render"))));
                assert!(unwound.is_err());
                counting()
            })
            .unwrap()
            .join()
            .unwrap();
        assert!(!counted_after, "the counting is restored on unwind");
    }

    /// A render on a thread that is not named as a render worker is counted as unnamed, never
    /// silently dropped.
    #[test]
    fn a_render_on_an_unnamed_thread_is_counted_as_unnamed() {
        let heap = WorkerHeap::default();
        let unnamed = std::thread::Builder::new()
            .name("some other thread".into())
            .spawn(move || {
                heap.around(|| {});
                heap.unnamed()
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(unnamed, 1);
    }
}
