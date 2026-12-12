//! The audio thread's allocation rule for mix tests: one measured audio callback.
//!
//! A test binary that uses it installs `transit_rt::testing::CountingAlloc` as its global
//! allocator. [`rt_callback`] marks the thread as the audio thread for the callback, as the device
//! callback marks its own: an unmarked thread renders a run of four or more strips on the shared
//! offline pool, which allocates, so a count taken there measures the offline path (the engine's
//! test guard refuses that count).
//!
//! [`rt_callback_with_workers`] also checks the engine's render workers, which render inside the
//! callback's deadline on their own threads: what each worker allocated or freed while rendering
//! strips since the previous check (a render that finishes after the callback returns counts at
//! the next check).
#![allow(dead_code)]

use transit_rt::testing::measure;

/// Which callback of a test is measured, for the failure message.
#[derive(Clone, Copy, Debug)]
pub struct Callback<'a> {
    /// The callback's number in its test, from 0.
    pub index: usize,
    /// What the test is doing (a phase, an edit).
    pub phase: &'a str,
    /// The host block size in frames.
    pub block: usize,
}

/// Puts the thread's own mark back on drop, so a callback that unwinds leaves no thread marked
/// as the audio thread for the next test on it.
struct Restore(bool);

impl Drop for Restore {
    fn drop(&mut self) {
        if !self.0 {
            transit_mix::unmark_audio_thread();
        }
    }
}

/// Runs `f` as one audio callback on this thread: marked as the audio thread, its heap operations
/// counted. Panics, naming the callback, its phase and block size, if `f` allocated or freed
/// anything. The thread's own mark is restored before the check, and also when `f` unwinds.
pub fn rt_callback<R>(at: Callback<'_>, f: impl FnOnce() -> R) -> R {
    let restore = Restore(transit_mix::on_audio_thread());
    transit_mix::mark_audio_thread();
    let (r, stats) = measure(f);
    drop(restore);
    assert!(stats.is_zero(), "callback {} ({}, block size {}) allocated or freed on the audio thread: {stats:?}", at.index, at.phase, at.block);
    r
}

/// [`rt_callback`], then the render workers of `workers` (an engine's `strip_faults()` reader;
/// `None` without workers): panics, naming the callback and the worker, if a worker allocated or
/// freed anything while rendering since `seen`, which it then updates.
pub fn rt_callback_with_workers<R>(
    at: Callback<'_>,
    workers: Option<&transit_mix::StripFaultsReader>,
    seen: &mut [transit_mix::WorkerHeapFigures; transit_mix::MAX_RENDER_WORKERS],
    f: impl FnOnce() -> R,
) -> R {
    let r = rt_callback(at, f);
    if let Some(workers) = workers {
        let now = workers.worker_heap();
        for (k, (now, before)) in now.iter().zip(seen.iter()).enumerate() {
            let heap = now.total.since(before.total);
            assert!(
                heap.is_zero(),
                "callback {} ({}, block size {}): render worker {k} allocated or freed while rendering: {heap:?} ({} renders before, first render {:?})",
                at.index,
                at.phase,
                at.block,
                before.renders,
                now.first
            );
        }
        *seen = now;
        assert_eq!(
            workers.unnamed_worker_renders(),
            0,
            "callback {} ({}, block size {}): a render ran on a thread not named as a render worker, uncounted",
            at.index,
            at.phase,
            at.block
        );
    }
    r
}
