//! Live input channels the mix meters but never plays: input that must be recorded while it must
//! not be heard (a capture of the output this mix plays to, which monitoring would play back into
//! itself).
//!
//! The host decides which channels, each block, after it has set [`MixEngine::input`]
//! ([`MixEngine::withhold_input`]): their samples are moved out of the input into storage of this
//! module and the input holds silence in their place. Everything that plays live input (an audio
//! track's monitoring, an External Instrument's return, a hardware insert's return) reads the
//! input, so no route, send, bus or output can carry what is withheld: the samples are not there
//! to route. Only the armed track's input meter ([`crate::input_meter`]) reads the storage, so
//! the meter of a track that records such an input still shows the level the take gets.
//!
//! Audio thread: copies and fills of buffers the host prepared; no allocation, no lock.

use super::*;

/// The withheld channels of the block (see the module).
#[derive(Debug, Default)]
pub struct WithheldInput {
    /// The first live input channel withheld; the next ones follow it.
    first: usize,
    /// How many channels are withheld this block (0: none).
    count: usize,
    /// The withheld channels' samples of this block, for the meter: one buffer per channel, as
    /// long as the host's block. A channel without a buffer is withheld all the same and meters
    /// as silence.
    held: Vec<Vec<f32>>,
}

/// Nothing withheld and no storage: what a strip render outside the callback reads.
pub(crate) static NONE: WithheldInput = WithheldInput { first: 0, count: 0, held: Vec::new() };

impl WithheldInput {
    /// Whether live input channel `channel` is withheld this block.
    pub(crate) fn covers(&self, channel: usize) -> bool {
        channel >= self.first && channel - self.first < self.count
    }

    /// The samples of withheld channel `channel` for the meter (empty when there is no storage
    /// for it); `None` when the channel is not withheld.
    pub(crate) fn metered(&self, channel: usize) -> Option<&[f32]> {
        self.covers(channel).then(|| self.held.get(channel - self.first).map_or(&[][..], Vec::as_slice))
    }
}

impl MixEngine {
    /// Control thread, or the audio thread with prepared buffers: exchange the meter's storage
    /// for withheld channels with `storage` (one buffer per channel that may be withheld, each as
    /// long as the largest block). A plain swap: nothing is allocated or freed here.
    pub fn swap_withheld_storage(&mut self, storage: &mut Vec<Vec<f32>>) {
        std::mem::swap(&mut self.withheld.held, storage);
    }

    /// Audio thread, each block, after [`Self::input`] is set: withhold `count` live input
    /// channels from `first` for the block of `frames` (`None`: none). The channels' samples go to
    /// the meter's storage as far as it reaches, and the input's own channels are silence in their
    /// whole length, with or without storage.
    pub fn withhold_input(&mut self, channels: Option<(usize, usize)>, frames: usize) {
        let (first, count) = channels.unwrap_or((0, 0));
        (self.withheld.first, self.withheld.count) = (first, count);
        for k in 0..count {
            let Some(source) = first.checked_add(k).and_then(|c| self.input.get_mut(c)) else { continue };
            if let Some(held) = self.withheld.held.get_mut(k) {
                let n = frames.min(source.len()).min(held.len());
                if let (Some(to), Some(from)) = (held.get_mut(..n), source.get(..n)) {
                    to.copy_from_slice(from);
                }
                held.iter_mut().skip(n).for_each(|x| *x = 0.0);
            }
            source.iter_mut().for_each(|x| *x = 0.0);
        }
    }

    /// The live input channels withheld this block, as (first, count), when any are.
    pub fn withheld_input(&self) -> Option<(usize, usize)> {
        (self.withheld.count > 0).then_some((self.withheld.first, self.withheld.count))
    }
}

/// Whether strip `st` of audio track `t` reads a withheld live input channel on any of its
/// channels this block.
pub(crate) fn reads_withheld(t: &Track, st: &Strip, live: &LiveInput<'_>) -> bool {
    if live.withheld.count == 0 {
        return false;
    }
    let n_in = live.input.len().max(1);
    let route = st.input_route.as_deref();
    (0..st.buf.len()).any(|k| crate::strip::input_channel(t, route, k, n_in).is_some_and(|c| live.withheld.covers(c)))
}
