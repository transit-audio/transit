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

/// A strip silenced by a plug-in that was taken out: the plug-in that failed first, and why.
/// On the strip's meter ([`StripMeter::contained`]) from the block of the failure until the reset
/// brings the plug-in back or a plan without the plug-in is adopted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contained {
    /// An insert index or [`INSTRUMENT_SLOT`].
    pub slot: usize,
    pub cause: ContainedCause,
    /// The timeline position of its first invalid sample; `None` for a processing error.
    pub at: Option<Samples>,
}

/// Why a plug-in was taken out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainedCause {
    /// It put out NaN or infinity.
    Invalid,
    /// It put out NaN or infinity after it was handed a signal that was already out of range
    /// ([`PluginFailures::last_input`]).
    Input,
    /// An instrument that reported a processing error.
    Error,
}

/// The plug-in of the strip's chain that was taken out first: the one with the earliest invalid
/// sample, which is where the strip went silent, and of several at one sample the first of the
/// chain, the instrument before the inserts. A plug-in taken out later, wherever it sits in the
/// chain, changes nothing. An instrument out for a processing error has no position and is
/// named before any insert, as the first of the chain. A walk over the strip's slots, made only
/// in a block in which the strip is or was silenced.
pub(crate) fn contained(strip: &Strip) -> Option<Contained> {
    let of = |slot: usize, x: &PluginSlot| {
        let cause = match x.invalid {
            Some(Invalid { input: true, .. }) => ContainedCause::Input,
            Some(_) => ContainedCause::Invalid,
            None => ContainedCause::Error,
        };
        Contained { slot, cause, at: x.invalid.map(|i| i.at) }
    };
    let instrument = strip.instrument.as_ref().filter(|x| x.failed).map(|x| of(INSTRUMENT_SLOT, x));
    let inserts = strip.plugins.iter().enumerate().filter_map(|(i, slot)| slot.as_ref().filter(|x| x.failed).map(|x| of(i, x)));
    // `min_by_key` keeps the first of equal keys: the chain's order.
    instrument.into_iter().chain(inserts).min_by_key(|c| c.at.unwrap_or(Samples::MIN))
}

/// Where and how a plug-in put out NaN or infinity, kept on its slot while it is out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Invalid {
    /// The position of the first such sample.
    pub(crate) at: Samples,
    /// The signal it was handed was already out of range ([`out_of_range`]), so it is not the cause.
    pub(crate) input: bool,
}

/// Silences a block the plugin filled with NaN or infinity and takes the plugin out until the
/// next [`MixEngine::reset`]. `None` when the block is finite; else whether the signal the plug-in
/// was handed was already out of range, which `input` answers (it is asked only on a failure).
/// `pos` is the block's position: the slot keeps where the first such sample was.
pub(crate) fn contain_failure(
    slot: &mut PluginSlot,
    buf: &mut [Vec<f32>],
    frames: usize,
    pos: Samples,
    input: impl FnOnce() -> bool,
) -> Option<bool> {
    // A branch-free fold vectorizes; `all` runs about 8 times slower here.
    if buf.iter().all(|c| c.get(..frames).unwrap_or(c).iter().fold(true, |ok, x| ok & x.is_finite())) {
        return None;
    }
    // Only on a failure: one more pass over the block for the first bad frame.
    let first = buf.iter().filter_map(|c| c.get(..frames).unwrap_or(c).iter().position(|x| !x.is_finite())).min().unwrap_or(0);
    let input = input();
    slot.invalid = Some(Invalid { at: pos.saturating_add(Samples::try_from(first).unwrap_or(0)), input });
    silence(buf, frames);
    slot.failed = true;
    Some(input)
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
