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
        let slot = worker_index().and_then(|k| self.slots.get(k));
        let was = counting();
        count_this_thread(true);
        let before = thread_stats();
        render();
        let heap = thread_stats().since(before);
        count_this_thread(was);
        if let Some(slot) = slot {
            if slot.renders.fetch_add(1, Relaxed) == 0 {
                add(&slot.first, heap);
            }
            add(&slot.total, heap);
        }
    }

    /// Every worker's figures so far, by index.
    pub(super) fn read(&self) -> [WorkerHeapFigures; MAX_RENDER_WORKERS] {
        std::array::from_fn(|k| {
            let s = &self.slots[k];
            WorkerHeapFigures { renders: s.renders.load(Relaxed), total: load(&s.total), first: load(&s.first) }
        })
    }
}
