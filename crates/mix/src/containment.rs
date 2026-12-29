//! What the mix does with a plug-in that puts out NaN or infinity.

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
