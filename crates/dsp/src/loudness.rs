//! Live integrated loudness (ITU-R BS.1770-4, EBU R128) for the audio thread (#366).
//!
//! [`LiveLoudness`] keeps only what the gated integrated figure needs, in fixed-size state: no
//! allocation anywhere (not even in [`LiveLoudness::new`]), no lock, so it runs inside a device
//! callback. It does the K weighting itself (the bounce's filters, [`crate::meter::k_weighting`]),
//! with a non-finite input sample zeroed before the filter, and hands each K-weighted frame to the
//! shared library meter `transit_audio_loudness::Integrated` (#869), which keeps the 400 ms blocks
//! at 75 percent overlap built from 100 ms steps, the absolute gate (−70 LUFS), the histogram and
//! the relative gate (−10 LU). The library's histogram is the offline meter's grid ([`HIST_MIN`],
//! [`HIST_STEP`], [`HIST_BINS`]: 0.05 LU bins from −70 to +20 LUFS), and each bin keeps its block
//! count and summed energy, so the figure itself is not quantized; only the relative gate's
//! decision is, per bin center. A block louder than +20 LUFS lands in the top bin with its exact
//! energy. The bounce's offline integrator, [`crate::meter::LoudnessMeter`], stays the independent
//! reference. Every arithmetic step is the same in both, in the same order, except the base-10
//! logarithm in the LUFS conversion: the library takes its portable one (`libm`), the offline
//! meter the platform's. So equal bits are not guaranteed by construction; the parity tests verify
//! them, bit for bit, on the platforms CI runs.
//!
//! One `Integrated<16>` serves every main bus width: the channels past the bus's count carry zero
//! samples at zero weight, and the library meter stops each frame at the last lane with a nonzero
//! weight, so a narrow bus does not pay for the unused lanes. Its histogram is held inline (about
//! 29 KB), so the meter is built and moved off the audio thread; the callback only feeds, resets
//! and reads it in place.

use crate::biquad::Biquad;
use crate::meter::k_weighting;
use crate::util::sane_sr;
use transit_audio_loudness::Integrated;

/// The histogram's grid: the offline meter's own definition (#366 review), which the library
/// meter's histogram matches (0.05 LU bins, 1,800 of them, from the absolute gate up).
pub use crate::meter::{HIST_BINS, HIST_MIN, HIST_STEP};

/// The widest main bus the mixer builds (9.1.6).
pub const CHANNELS: usize = 16;

/// Energy weights for a bus of `channels`: 1.0 each, except a 6-channel (5.1: L R C LFE Ls Rs)
/// layout, which drops the LFE and weights the surrounds 1.41, as the offline meter does. The
/// lanes past `channels` weigh nothing.
fn layout_weights(channels: usize) -> [f32; CHANNELS] {
    let mut w = [0.0; CHANNELS];
    for (i, slot) in w.iter_mut().enumerate().take(channels) {
        *slot = match (channels, i) {
            (6, 3) => 0.0,
            (6, 4 | 5) => 1.41,
            _ => 1.0,
        };
    }
    w
}

/// The rate handed to the library: ten times the 100 ms step in frames, the step rounded from the
/// sanitized `f32` rate exactly as the offline meter rounds it. The library's step for this rate
/// is that same frame count (it rounds `hz / 10` with ties up, and `hz` is a multiple of ten), so
/// both meters step on the same frame for every `f32` rate, fractional ones included. A sanitized
/// rate lies in 1,000 ..= 1,536,000 Hz, which puts the step in 100 ..= 153,600 frames and this rate
/// in the library's accepted 1,000 ..= 1,536,000 Hz. The K-weighting filters keep the `f32` rate.
fn library_rate(sr: f32) -> u32 {
    let step = ((sr * 0.1).round() as u32).max(1);
    step.saturating_mul(10)
}

/// Gated integrated loudness, running since the last [`LiveLoudness::reset`].
pub struct LiveLoudness {
    sr: f32,
    channels: usize,
    filters: [[Biquad; 2]; CHANNELS],
    /// Gating and integration. `None` only if the library refused this meter's rate or weights,
    /// which the rate and weight rules above make unreachable (tested); the meter then reads
    /// nothing rather than a figure from the wrong configuration.
    meter: Option<Integrated<CHANNELS>>,
    /// The reading as of the last [`Self::process`]: the library's gated block count and its
    /// integrated figure at that count (`None` too). The figure changes only when the count
    /// does, so it is recomputed only then, and the reader never walks the histogram.
    reading: (u64, Option<f32>),
}

impl std::fmt::Debug for LiveLoudness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveLoudness")
            .field("sr", &self.sr)
            .field("channels", &self.channels)
            .field("filters", &self.filters)
            .field("measuring", &self.meter.is_some())
            .field("reading", &self.reading)
            .finish_non_exhaustive()
    }
}

impl LiveLoudness {
    /// A meter for `channels` (clamped to 1 ..= [`CHANNELS`]) at `sample_rate`. Channel weights
    /// follow the offline meter: 1.0 each, except a 6-channel (5.1: L R C LFE Ls Rs) layout, which
    /// drops the LFE and weights the surrounds 1.41.
    ///
    /// The value is large (the library's histogram is inline): build it off the audio thread.
    #[must_use]
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        let sr = sane_sr(sample_rate);
        let channels = channels.clamp(1, CHANNELS);
        let [c1, c2] = k_weighting(sr);
        Self {
            sr,
            channels,
            filters: [[Biquad::new(c1), Biquad::new(c2)]; CHANNELS],
            meter: Integrated::new(library_rate(sr), layout_weights(channels)),
            reading: (0, None),
        }
    }

    pub fn sample_rate(&self) -> f32 {
        self.sr
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Follows a main bus that changed width: a different count resets the measurement and takes
    /// that layout's weights; the same count (also after clamping) changes nothing.
    pub fn set_channels(&mut self, channels: usize) {
        let channels = channels.clamp(1, CHANNELS);
        if channels == self.channels {
            return;
        }
        self.channels = channels;
        self.restart_with(layout_weights(channels));
    }

    /// A fresh measurement under `weights`: filters, history and reading cleared.
    ///
    /// The library's `reset_with_weights` refuses only a negative or non-finite weight, and layout
    /// weights are 0, 1 or 1.41, so it always succeeds here (tested for every width). Were it ever
    /// refused, the library would keep the previous layout's weights and history: the meter stops
    /// measuring instead (`meter` set to `None` in place: no allocation, no panic) and reads `None`
    /// from then on, rather than read the new bus under the old weights. It is not rebuilt, because
    /// that would put the whole library value on the audio thread's stack.
    fn restart_with(&mut self, weights: [f32; CHANNELS]) {
        self.reset_filters();
        self.reading = (0, None);
        if let Some(meter) = &mut self.meter
            && !meter.reset_with_weights(weights)
        {
            self.meter = None;
        }
    }

    /// Starts the measurement over: filters, the block under way and the history.
    pub fn reset(&mut self) {
        self.reset_filters();
        if let Some(meter) = &mut self.meter {
            meter.reset();
        }
        self.reading = (0, None);
    }

    fn reset_filters(&mut self) {
        for f in &mut self.filters {
            f[0].reset();
            f[1].reset();
        }
    }

    /// Feeds planar audio: the first [`Self::channels`] buffers, `frames` of each. Non-finite
    /// samples count as silence, as in the offline meter.
    pub fn process(&mut self, io: &[Vec<f32>], frames: usize) {
        let Some(meter) = &mut self.meter else {
            return;
        };
        let ch = self.channels.min(io.len());
        let frames = io.iter().take(ch).map(Vec::len).fold(frames, usize::min);
        // Lanes from `ch` on stay zero: past the bus width they weigh nothing, and a bus channel the
        // caller did not hand over is silent, its filters not run, as before the library (#869).
        let mut frame = [0.0f32; CHANNELS];
        for n in 0..frames {
            // The previous meter's indexed loop shape, kept on purpose; the measurement behind that choice
            // is in the ignored `loudness_cause_report`, which prints its own host conditions.
            for c in 0..ch {
                let x = io.get(c).and_then(|b| b.get(n)).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
                if let (Some([f1, f2]), Some(slot)) = (self.filters.get_mut(c), frame.get_mut(c)) {
                    *slot = f2.process_sample(f1.process_sample(x));
                }
            }
            meter.push(&frame);
        }
        let count = meter.gated_blocks();
        if count != self.reading.0 {
            self.reading = (count, meter.integrated_lufs());
        }
    }

    /// Integrated loudness in LUFS since the last reset; `None` until a block passed both gates.
    /// A field read: the figure was brought up to date by the last [`Self::process`].
    #[must_use]
    pub fn integrated_lufs(&self) -> Option<f32> {
        self.reading.1
    }

    /// Blocks that passed the absolute gate since the last reset.
    #[must_use]
    pub fn gated_blocks(&self) -> u64 {
        self.meter.as_ref().map_or(0, Integrated::gated_blocks)
    }
}

#[cfg(test)]
#[path = "loudness_tests.rs"]
mod tests;
