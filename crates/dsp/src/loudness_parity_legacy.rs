//! The live loudness meter as it stood before it moved onto `transit-audio-loudness` (#869), frozen as a
//! test oracle: fixed arrays, its own histogram and gate, the integrated figure recomputed at every gated
//! block. The parity tests require the shipping [`crate::loudness::LiveLoudness`] to read the same bits and
//! count the same gated blocks as this copy at every block boundary. It keeps the platform's base-10
//! logarithm (through `crate::meter::lufs`), as the meter did; the shipping meter's comes from the library.
//! Do not change it to follow the shipping meter; it is the "before" the parity is measured against.
//! Test only.

use crate::biquad::Biquad;
use crate::meter::{HIST_BINS, HIST_MIN, HIST_STEP, k_weighting, lufs};
use crate::util::sane_sr;

const CHANNELS: usize = 16;
const WINDOW: usize = 4;

#[derive(Debug, Clone)]
pub(crate) struct Legacy {
    sr: f32,
    channels: usize,
    weights: [f32; CHANNELS],
    filters: [[Biquad; 2]; CHANNELS],
    block_len: usize,
    block_pos: usize,
    block_acc: [f64; CHANNELS],
    sub: [f64; WINDOW],
    sub_idx: usize,
    sub_filled: usize,
    hist_count: [u32; HIST_BINS],
    hist_energy: [f64; HIST_BINS],
    integrated: Option<f32>,
    /// Negative controls only: replaces the layout weights at every layout change.
    forced_weights: Option<[f32; CHANNELS]>,
}

impl Legacy {
    pub(crate) fn new(sample_rate: f32, channels: usize) -> Self {
        Self::build(sample_rate, channels, None)
    }

    /// A deliberately wrong meter for the negative controls: `weights` instead of the layout's.
    pub(crate) fn with_weights(sample_rate: f32, channels: usize, weights: [f32; CHANNELS]) -> Self {
        Self::build(sample_rate, channels, Some(weights))
    }

    fn build(sample_rate: f32, channels: usize, forced_weights: Option<[f32; CHANNELS]>) -> Self {
        let sr = sane_sr(sample_rate);
        let [c1, c2] = k_weighting(sr);
        let mut meter = Self {
            sr,
            channels: 0,
            weights: [1.0; CHANNELS],
            filters: [[Biquad::new(c1), Biquad::new(c2)]; CHANNELS],
            block_len: ((sr * 0.1).round() as usize).max(1),
            block_pos: 0,
            block_acc: [0.0; CHANNELS],
            sub: [0.0; WINDOW],
            sub_idx: 0,
            sub_filled: 0,
            hist_count: [0; HIST_BINS],
            hist_energy: [0.0; HIST_BINS],
            integrated: None,
            forced_weights,
        };
        meter.set_channels(channels);
        meter
    }

    pub(crate) fn set_channels(&mut self, channels: usize) {
        let channels = channels.clamp(1, CHANNELS);
        if channels == self.channels {
            return;
        }
        self.channels = channels;
        self.weights = [1.0; CHANNELS];
        if channels == 6 {
            self.weights[3] = 0.0;
            self.weights[4] = 1.41;
            self.weights[5] = 1.41;
        }
        if let Some(w) = self.forced_weights {
            self.weights = w;
        }
        self.reset();
    }

    pub(crate) fn reset(&mut self) {
        for f in &mut self.filters {
            f[0].reset();
            f[1].reset();
        }
        self.block_pos = 0;
        self.block_acc = [0.0; CHANNELS];
        self.sub = [0.0; WINDOW];
        self.sub_idx = 0;
        self.sub_filled = 0;
        self.hist_count = [0; HIST_BINS];
        self.hist_energy = [0.0; HIST_BINS];
        self.integrated = None;
    }

    pub(crate) fn process(&mut self, io: &[Vec<f32>], frames: usize) {
        let ch = self.channels.min(io.len());
        let frames = io.iter().take(ch).map(Vec::len).fold(frames, usize::min);
        for n in 0..frames {
            for c in 0..ch {
                let x = io.get(c).and_then(|b| b.get(n)).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
                if let (Some([f1, f2]), Some(acc)) = (self.filters.get_mut(c), self.block_acc.get_mut(c)) {
                    let y = f2.process_sample(f1.process_sample(x));
                    *acc += f64::from(y) * f64::from(y);
                }
            }
            self.block_pos += 1;
            if self.block_pos >= self.block_len {
                self.finish_sub_block();
            }
        }
    }

    fn finish_sub_block(&mut self) {
        let len = self.block_pos.max(1) as f64;
        let mut energy = 0.0;
        for (acc, w) in self.block_acc.iter_mut().zip(&self.weights) {
            energy += f64::from(*w) * *acc / len;
            *acc = 0.0;
        }
        self.block_pos = 0;
        if let Some(s) = self.sub.get_mut(self.sub_idx) {
            *s = energy;
        }
        self.sub_idx = (self.sub_idx + 1) % WINDOW;
        self.sub_filled = (self.sub_filled + 1).min(WINDOW);
        if self.sub_filled < WINDOW {
            return;
        }
        let mut sum = 0.0;
        for k in 1..=WINDOW {
            sum += self.sub.get((self.sub_idx + WINDOW - k) % WINDOW).copied().unwrap_or(0.0);
        }
        let z = sum / WINDOW as f64;
        let l = lufs(z);
        if l > HIST_MIN {
            let bin = (((l - HIST_MIN) / HIST_STEP) as usize).min(HIST_BINS - 1);
            if let (Some(c), Some(e)) = (self.hist_count.get_mut(bin), self.hist_energy.get_mut(bin)) {
                *c = c.saturating_add(1);
                *e += z;
            }
            self.integrated = self.gated();
        }
    }

    fn gated(&self) -> Option<f32> {
        let (mut n, mut e) = (0u64, 0.0f64);
        for (c, s) in self.hist_count.iter().zip(&self.hist_energy) {
            n += u64::from(*c);
            e += s;
        }
        if n == 0 {
            return None;
        }
        let gate = lufs(e / n as f64) - 10.0;
        let (mut n2, mut e2) = (0u64, 0.0f64);
        for (i, (c, s)) in self.hist_count.iter().zip(&self.hist_energy).enumerate() {
            if HIST_MIN + (i as f32 + 0.5) * HIST_STEP > gate {
                n2 += u64::from(*c);
                e2 += s;
            }
        }
        (n2 > 0).then(|| lufs(e2 / n2 as f64))
    }

    pub(crate) fn sample_rate(&self) -> f32 {
        self.sr
    }

    pub(crate) fn integrated_lufs(&self) -> Option<f32> {
        self.integrated
    }

    pub(crate) fn gated_blocks(&self) -> u64 {
        self.hist_count.iter().map(|c| u64::from(*c)).sum()
    }
}
