//! The output limiter (`rings/dsp/limiter.h`): a peak follower over left, right and their
//! difference, a gain that holds the peak at full scale, and a soft clipper.

#![forbid(unsafe_code)]

use crate::float::F;
use crate::stmlib::{slope, soft_limit};

/// `rings::Limiter`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Limiter {
    peak: F,
    /// A test probe (feature `testing`, never read by the audio): the follower's highest level
    /// after any frame since `init`, so a test can tell whether the gain ever left 1.
    #[cfg(feature = "testing")]
    top: f32,
}

impl Limiter {
    /// The peak follower's level (the transplant witnesses read it, feature `testing`).
    #[cfg(feature = "testing")]
    pub(crate) fn peak(&self) -> f32 {
        self.peak.0
    }

    /// The follower's highest level after any frame since `init` (feature `testing`): at or
    /// below 1, the gain stayed at 1 on every frame.
    #[cfg(feature = "testing")]
    pub(crate) fn top(&self) -> f32 {
        self.top
    }

    /// `Init`.
    pub fn init(&mut self) {
        self.peak = F(0.5);
        #[cfg(feature = "testing")]
        {
            self.top = self.peak.0;
        }
    }

    /// `Process(l, r, size, pre_gain)`, in place.
    pub fn process(&mut self, l: &mut [F], r: &mut [F], pre_gain: F) {
        for (l, r) in l.iter_mut().zip(r.iter_mut()) {
            let l_pre = *l * pre_gain;
            let r_pre = *r * pre_gain;
            let l_peak = l_pre.abs();
            let r_peak = r_pre.abs();
            let s_peak = (r_pre - l_pre).abs();
            let peak = l_peak.max(r_peak).max(s_peak);
            slope(&mut self.peak, peak, F(0.05), F(0.00002));
            #[cfg(feature = "testing")]
            {
                self.top = self.top.max(self.peak.0);
            }
            // Clamp to 8 Vpp, clipping softly toward 10 Vpp.
            let gain = if self.peak <= 1.0 { F(1.0) } else { 1.0 / self.peak };
            *l = soft_limit(l_pre * gain * 0.8);
            *r = soft_limit(r_pre * gain * 0.8);
        }
    }
}

// ---- The state record (feature `testing`; ADR 0029, amendment for #742) ----

// `top` is a test probe the audio never reads (unobservable: no witness or render depends on it).
#[cfg(feature = "testing")]
crate::record_struct!([] Limiter { peak } unobservable { top });
