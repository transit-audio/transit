//! What the mix does with a plug-in that puts out NaN or infinity.
//!
//! One rule for an instrument, a track's, an aux's or a group's insert and a master's insert. The
//! block it failed in is silence, the plug-in is out until the next [`MixEngine::reset`], and until
//! then the path it sits in is silent from its slot on: nothing passes around it dry, because an
//! insert that lowers the level (a pad, a limiter) would hand its input on at the level it was
//! there to bring down. The silence starts as the block of zeros and stays; nothing fades and
//! nothing comes back by itself.
//!
//! What is taken before the failed slot still carries audio: an instrument's taken outputs, the
//! send of a hardware insert in an earlier slot, an earlier insert's scope, an armed track's input
//! meter. What follows it reads silence: the later inserts, the pre-fader copy (pre-fader sends
//! and keys), the fader, the post-fader sends and keys, the output and the strip's meter. A master
//! writes that silence into the main mix. The later inserts still run, on silence, so the strip's
//! latency and every other strip's alignment stay as they were.

use super::*;

/// The largest sample magnitude an insert can be handed and still be named as the cause when it
/// then fails: a million times full scale (+120 dBFS). A session's own gain stages lift a
/// full-scale source by at most 84 dB on one strip (clip gain, trim and fader at their caps), and
/// arithmetic on values far above this overflows inside a plug-in that did nothing wrong. Used
/// for the wording of the failure only: no audio depends on it.
pub const INPUT_RANGE: f32 = 1.0e6;

/// Silences a block the plugin filled with NaN or infinity and takes the plugin out until the
/// next [`MixEngine::reset`]. `None` when the block is finite; else whether the signal the plug-in
/// was handed was already out of range, which `input` answers (it is asked only on a failure).
pub(crate) fn contain_failure(slot: &mut PluginSlot, buf: &mut [Vec<f32>], frames: usize, input: impl FnOnce() -> bool) -> Option<bool> {
    // A branch-free fold vectorizes; `all` runs about 8 times slower here.
    if buf.iter().all(|c| c.get(..frames).unwrap_or(c).iter().fold(true, |ok, x| ok & x.is_finite())) {
        return None;
    }
    silence(buf, frames);
    slot.failed = true;
    Some(input())
}

/// Whether the first `frames` of any channel hold a sample that is NaN, infinite or beyond
/// [`INPUT_RANGE`]. Run only when an insert has just failed, on the signal it was handed.
pub(crate) fn out_of_range(buf: &[Vec<f32>], frames: usize) -> bool {
    // NaN compares false, so it counts as out of range.
    !buf.iter().all(|c| c.get(..frames).unwrap_or(c).iter().fold(true, |ok, x| ok & (x.abs() <= INPUT_RANGE)))
}

/// Whether the first `frames` of every channel are finite (the fold `contain_failure` uses).
pub(crate) fn finite(buf: &[Vec<f32>], frames: usize) -> bool {
    buf.iter().all(|c| c.get(..frames).unwrap_or(c).iter().fold(true, |ok, x| ok & x.is_finite()))
}

/// Zeroes the first `frames` of every channel.
pub(crate) fn silence(buf: &mut [Vec<f32>], frames: usize) {
    for c in buf.iter_mut() {
        c.iter_mut().take(frames).for_each(|x| *x = 0.0);
    }
}

#[cfg(test)]
#[path = "containment_tests.rs"]
mod tests;
