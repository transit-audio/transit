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

/// Silences a block the plugin filled with NaN or infinity and takes the plugin out until the
/// next [`MixEngine::reset`]. True then.
pub(crate) fn contain_failure(slot: &mut PluginSlot, buf: &mut [Vec<f32>], frames: usize) -> bool {
    // A branch-free fold vectorizes; `all` runs about 8 times slower here.
    if buf.iter().all(|c| c.get(..frames).unwrap_or(c).iter().fold(true, |ok, x| ok & x.is_finite())) {
        return false;
    }
    silence(buf, frames);
    slot.failed = true;
    true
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
