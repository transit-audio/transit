//! The audio thread's allocation rule for mix tests: one measured audio callback.
//!
//! A test binary that uses it installs `transit_rt::testing::CountingAlloc` as its global
//! allocator. [`rt_callback`] marks the thread as the audio thread for the callback, as the device
//! callback marks its own: an unmarked thread renders a run of four or more strips on the shared
//! offline pool, which allocates, so a count taken there measures the offline path (the engine's
//! test guard refuses that count).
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
