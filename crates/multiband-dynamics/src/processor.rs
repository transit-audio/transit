//! The processor (ADR 0053 decisions 3 to 8, 10): Input gain → split → per band detector, gain change
//! and band Gain → solo mute → sum → Output gain, all on the processor's own sample clock. While the
//! effective controls ask for no band processing the output is the dry path (#816, M1), and a change
//! of path runs the 3 ms transition of [`crate::transition`].

use alloc::vec;
use alloc::vec::Vec;

use crate::curves::{boost_target_db, downward_db};
use crate::math::{self, LOG2_TO_DB};
use crate::smooth::{Ramp, Smoother, ramp_step, time_coef};
use crate::split::{Coefs, Split};
use crate::transition::Transition;
use crate::{BANDS, BandControl, Control, FALL_MS, sane_rate, used_crossovers};

/// Coefficients are recomputed every this many samples of the sample clock (the Filter's `CONTROL`).
pub(crate) const CONTROL: u64 = 16;
/// The detector envelope's floor, the -144 dB level (decision 8): `10^(-144/20)`.
pub(crate) const E_FLOOR: f32 = 6.309_573e-8;
/// The level floor in dB (decision 3.1, `gain_to_db`'s).
pub(crate) const LEVEL_FLOOR_DB: f32 = -144.0;
/// The shortest effective attack or release in milliseconds (decision 3.5).
pub(crate) const MIN_TIME_MS: f32 = 0.01;
/// The reduction and boost states are flushed to 0 at or below this (decision 8).
pub(crate) const STATE_FLUSH: f64 = 1.0e-25;
/// Finite input samples are clamped to this magnitude at the device's input (decision 10: the output
/// stays finite). The largest gain any path can apply is below 2^24 (Input +24 dB, a 36 dB boost, a
/// +24 dB band Gain, Output +24 dB and the split's own peaking), so a clamped input keeps every state
/// and output finite; without it a sample near `f32::MAX` overflows inside the split to a NaN output.
pub(crate) const INPUT_LIMIT: f32 = 1.0e30;
/// Smoothing time of the levels, amounts, thresholds, ratios and gains in milliseconds (decision 5).
pub(crate) const LEVEL_MS: f32 = 20.0;
/// Smoothing time of the crossovers and Time, in the log2 domain, in milliseconds (decisions 2.5, 3.5).
pub(crate) const GLIDE_MS: f32 = 30.0;
/// The solo mute and On ramps in milliseconds (decision 4).
pub(crate) const RAMP_MS: f32 = 5.0;

/// What the device computes per block for the panel (decision 6.1). Every value is finite and ≥ 0.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Meters {
    /// Per band (Low, Mid, High): the largest boost applied in dB, the largest reduction applied in
    /// dB (both after Depth, the amounts and On), the band's input peak and its output peak (linear,
    /// linked over channels; the output after the gain change and the band Gain, before the solo
    /// mute).
    pub bands: [[f32; 4]; BANDS],
    /// The device's input peaks (before Input gain) and output peaks (after Output gain): `io[0]` in,
    /// `io[1]` out, each `[left, right]`. Mono gives the one channel in both; more than two channels
    /// give the largest even-indexed channel on the left and the largest odd-indexed on the right
    /// (decision 6.3).
    pub io: [[f32; 2]; 2],
}

impl Meters {
    /// Index of the boost in a band's row.
    pub const BOOST: usize = 0;
    /// Index of the reduction in a band's row.
    pub const REDUCTION: usize = 1;
    /// Index of the input peak in a band's row.
    pub const BAND_IN: usize = 2;
    /// Index of the output peak in a band's row.
    pub const BAND_OUT: usize = 3;

    /// The largest reduction applied over the three bands in dB (the mixer strip's reading).
    #[must_use]
    pub fn max_reduction_db(&self) -> f32 {
        self.bands.iter().map(|b| b[Self::REDUCTION]).fold(0.0, f32::max)
    }
}

/// One band's settings and run state.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Band {
    pub(crate) down_thr: Smoother,
    pub(crate) up_thr: Smoother,
    pub(crate) down_ratio: Smoother,
    pub(crate) up_ratio: Smoother,
    /// The band Gain as a linear factor.
    pub(crate) gain: Smoother,
    pub(crate) attack_ms: f32,
    pub(crate) release_ms: f32,
    pub(crate) solo: bool,
    pub(crate) on: bool,
    /// `on_s` of decision 3.5: 1 while the band is on.
    pub(crate) on_ramp: Ramp,
    /// The solo mute: 1 while the band is in the sum.
    pub(crate) mute: Ramp,
    pub(crate) on_step: f32,
    pub(crate) mute_step: f32,
    /// The detector's peak envelope (linear).
    pub(crate) env: f32,
    /// The reduction state in dB (f64 with its coefficients: see [`time_coef_f64`]).
    pub(crate) r: f64,
    /// The boost state in dB.
    pub(crate) b: f64,
    /// The effective attack and release coefficients (control rate).
    pub(crate) att: f64,
    pub(crate) rel: f64,
    /// The detector's fall coefficient (from the sample rate alone).
    pub(crate) fall: f32,
}

#[inline]
fn flush_state(x: f64) -> f64 {
    if x > STATE_FLUSH { x } else { 0.0 }
}

/// The one-pole coefficient of the ballistics, `e^(-1/n)` with `n = ms·sr/1000` samples, in f64. An
/// f32 coefficient this close to 1 cannot hold a long time constant: its spacing near 1 (2^-24) moves a
/// 16,800-sample constant (Low's 35 ms attack at Time x10, 48 kHz) by up to 8 samples, so the
/// reduction and boost states and their coefficients are f64 (the ADR's "within one sample").
#[inline]
pub(crate) fn time_coef_f64(ms: f32, sr: f32) -> f64 {
    let n = f64::from(ms) * 0.001 * f64::from(sr);
    let n = if n.is_finite() { n.max(0.0) } else { 0.0 };
    if n < 1.0e-3 { 0.0 } else { math::exp_f64(-1.0 / n) }
}

impl Band {
    /// One sample of the band's detector, curves and ballistics for the linked detector input `d`
    /// (finite, ≥ 0). Returns the band's linear gain (the gain change times the band Gain) and its
    /// solo mute, folds the band's input and output peaks into `meter` and writes the applied boost
    /// and reduction in dB into `dir` (the processor folds those only while the processed path is
    /// heard: at the dry endpoint both read exactly 0, #816).
    #[inline]
    pub(crate) fn tick(&mut self, d: f32, depth: f32, down: f32, up: f32, meter: &mut [f32; 4], dir: &mut [f32; 2]) -> (f32, f32) {
        let td = self.down_thr.next();
        let tu = self.up_thr.next();
        let rd = self.down_ratio.next();
        let ru = self.up_ratio.next();
        let gs = self.gain.next();
        let on = self.on_ramp.next(self.on_step);
        let mute = self.mute.next(self.mute_step);
        self.env = d.max(self.env * self.fall).max(E_FLOOR);
        let level = (LOG2_TO_DB * math::log2(self.env)).max(LEVEL_FLOOR_DB);
        let dt = f64::from(downward_db(level, td, rd));
        let ut = f64::from(boost_target_db(level, tu, ru));
        // Attack while the band gets louder: more reduction, or less boost (decision 3.5).
        let c = if dt > self.r { self.att } else { self.rel };
        self.r = flush_state(dt + (self.r - dt) * c);
        let c = if ut < self.b { self.att } else { self.rel };
        self.b = flush_state(ut + (self.b - ut) * c);
        let (r, b) = (self.r as f32, self.b as f32);
        let k = depth * on;
        // The gain change in f64 from the f64 states, rounded once to f32 (decision 7).
        let change = (f64::from(k) * (f64::from(up) * self.b - f64::from(down) * self.r)) as f32;
        let gain = math::db_to_gain(change) * (1.0 + on * (gs - 1.0));
        *dir = [k * up * b, k * down * r];
        meter[Meters::BAND_IN] = meter[Meters::BAND_IN].max(d);
        meter[Meters::BAND_OUT] = meter[Meters::BAND_OUT].max(d * gain);
        (gain, mute)
    }

    fn snap(&mut self) {
        for s in [&mut self.down_thr, &mut self.up_thr, &mut self.down_ratio, &mut self.up_ratio, &mut self.gain] {
            s.snap();
        }
        self.on_ramp.snap();
        self.mute.snap();
    }
}

/// The Multiband Dynamics processor. Construct, set parameters with [`MultibandDynamics::set`], then
/// [`MultibandDynamics::prepare`] before processing.
#[derive(Clone, Debug)]
pub struct MultibandDynamics {
    pub(crate) sr: f32,
    pub(crate) channels: usize,
    pub(crate) prepared: bool,
    /// Samples processed since the last reset: the control clock.
    pub(crate) clock: u64,
    /// The stored crossovers in hertz (the used pair is derived from them and the rate).
    pub(crate) xover: [f32; 2],
    pub(crate) depth: Smoother,
    pub(crate) downward: Smoother,
    pub(crate) upward: Smoother,
    pub(crate) input: Smoother,
    pub(crate) output: Smoother,
    /// The used crossovers and Time, in the log2 domain.
    pub(crate) f1: Smoother,
    pub(crate) f2: Smoother,
    pub(crate) time: Smoother,
    pub(crate) bands: [Band; BANDS],
    pub(crate) c1: Coefs,
    pub(crate) c2: Coefs,
    pub(crate) split: Vec<Split>,
    /// One sample's bands per channel (sized in `prepare`).
    pub(crate) scratch: Vec<[f32; BANDS]>,
    pub(crate) meters: Meters,
    /// The dry/processed transition (#816, M1).
    pub(crate) path: Transition,
    /// Test seam: the processed path requested whatever the controls (the active unity split).
    pub(crate) hold_split: bool,
}

impl Default for MultibandDynamics {
    fn default() -> Self {
        Self::new()
    }
}

impl MultibandDynamics {
    /// A processor at the defaults, not yet prepared (it passes nothing until
    /// [`MultibandDynamics::prepare`]).
    #[must_use]
    pub fn new() -> Self {
        let mut p = MultibandDynamics {
            sr: 48_000.0,
            channels: 0,
            prepared: false,
            clock: 0,
            xover: [crate::XOVER_LOW_DEFAULT, crate::XOVER_HIGH_DEFAULT],
            depth: Smoother::new(1.0),
            downward: Smoother::new(1.0),
            upward: Smoother::new(1.0),
            input: Smoother::new(1.0),
            output: Smoother::new(1.0),
            f1: Smoother::new(0.0),
            f2: Smoother::new(0.0),
            time: Smoother::new(0.0),
            bands: [Band::default(); BANDS],
            c1: Coefs::default(),
            c2: Coefs::default(),
            split: Vec::new(),
            scratch: Vec::new(),
            meters: Meters::default(),
            path: Transition::default(),
            hold_split: false,
        };
        for c in Control::ALL {
            p.set(c, c.default_value());
        }
        p.set_times();
        p.snap();
        p.control_tick();
        let processed = p.wants_split();
        p.path.settle(processed);
        p
    }

    /// Allocates per-channel state for `channels` channels at `sample_rate` (sanitized: 1 kHz to
    /// 1.536 MHz) and resets. The only call that allocates.
    pub fn prepare(&mut self, sample_rate: f32, channels: usize) {
        self.sr = sane_rate(sample_rate);
        self.channels = channels;
        self.split = vec![Split::default(); channels];
        self.scratch = vec![[0.0; BANDS]; channels];
        self.set_times();
        self.retarget_crossovers();
        self.path.prepare(self.sr);
        self.prepared = true;
        self.reset();
    }

    /// Clears the split, the detectors, the reduction and boost states and the meters, snaps every
    /// smoother and ramp to its target, sets the sample clock to 0 and recomputes the coefficients
    /// (decision 8); the path is the one the snapped controls select, with no transition pending
    /// (#816, M1).
    pub fn reset(&mut self) {
        self.split.iter_mut().for_each(|s| *s = Split::default());
        for b in &mut self.bands {
            b.env = 0.0;
            b.r = 0.0;
            b.b = 0.0;
        }
        self.meters = Meters::default();
        self.snap();
        self.clock = 0;
        self.control_tick();
        let processed = self.wants_split();
        self.path.settle(processed);
    }

    /// The prepared sample rate.
    #[must_use]
    pub fn sample_rate(&self) -> f32 {
        self.sr
    }

    /// The prepared channel count.
    #[must_use]
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Processing latency in samples: none (decision 2.3).
    #[must_use]
    pub fn latency(&self) -> usize {
        0
    }

    /// The last block's meter values (decision 6.1): the maxima over the last
    /// [`MultibandDynamics::process`] call.
    #[must_use]
    pub fn meters(&self) -> &Meters {
        &self.meters
    }

    /// Sets a parameter in its own unit (decision 5), clamped into its range; NaN reads as the
    /// default; toggles read as on from 0.5. Real-time safe.
    pub fn set(&mut self, control: Control, value: f32) {
        let v = control.range().clamp(value, control.default_value());
        match control {
            Control::Depth => self.depth.set(v * 0.01),
            Control::Downward => self.downward.set(v * 0.01),
            Control::Upward => self.upward.set(v * 0.01),
            Control::Time => self.time.set(math::log2(v)),
            Control::Input => self.input.set(math::db_to_gain(v)),
            Control::Output => self.output.set(math::db_to_gain(v)),
            Control::XoverLow => {
                self.xover[0] = v;
                self.retarget_crossovers();
            }
            Control::XoverHigh => {
                self.xover[1] = v;
                self.retarget_crossovers();
            }
            Control::Band(b, c) => {
                let Some(band) = self.bands.get_mut(b) else { return };
                match c {
                    BandControl::DownThreshold => band.down_thr.set(v),
                    BandControl::UpThreshold => band.up_thr.set(v),
                    BandControl::DownRatio => band.down_ratio.set(v),
                    BandControl::UpRatio => band.up_ratio.set(v),
                    BandControl::Attack => band.attack_ms = v,
                    BandControl::Release => band.release_ms = v,
                    BandControl::Gain => band.gain.set(math::db_to_gain(v)),
                    BandControl::On => {
                        band.on = v >= 0.5;
                        band.on_ramp.target = if band.on { 1.0 } else { 0.0 };
                    }
                    BandControl::Solo => {
                        band.solo = v >= 0.5;
                        self.retarget_mutes();
                    }
                }
            }
        }
    }

    /// The crossover pair in use right now (the smoothed values), in hertz.
    #[must_use]
    pub fn crossovers_now(&self) -> (f32, f32) {
        (math::exp2(self.f1.cur), math::exp2(self.f2.cur))
    }

    /// Processes `frames` samples of each channel in place (at most the prepared channel count;
    /// channels past it are left untouched). Non-finite input samples are read as 0 and finite ones are
    /// clamped to ±1e30 (decision 10: the output stays finite).
    /// The meter values restart with each call. Real-time safe.
    pub fn process<C: AsMut<[f32]>>(&mut self, io: &mut [C], frames: usize) {
        if !self.prepared {
            return;
        }
        let nch = io.len().min(self.channels).min(self.split.len()).min(self.scratch.len());
        let frames = io[..nch].iter_mut().fold(frames, |n, c| n.min(c.as_mut().len()));
        let mut meters = Meters::default();
        for n in 0..frames {
            if self.clock.is_multiple_of(CONTROL) {
                self.control_tick();
            }
            self.clock = self.clock.wrapping_add(1);
            let depth = self.depth.next();
            let down = self.downward.next();
            let up = self.upward.next();
            let gin = self.input.next();
            let gout = self.output.next();
            // A crossover that is gliding gets its coefficients every sample, for as long as it glides:
            // on the 16-sample tick alone its steps put a click above the bound once the band gains
            // differ (decision 14). A settled crossover changes nothing, so the steady cost is the same.
            let (glide1, glide2) = (self.f1.cur != self.f1.target, self.f2.cur != self.f2.target);
            self.f1.next();
            self.f2.next();
            if glide1 {
                self.c1 = Coefs::at(math::exp2(self.f1.cur), self.sr);
            }
            if glide2 {
                self.c2 = Coefs::at(math::exp2(self.f2.cur), self.sr);
            }
            self.time.next();
            let mut d = [0.0f32; BANDS];
            for (c, ch) in io[..nch].iter_mut().enumerate() {
                let x = ch.as_mut()[n];
                let x = if x.is_finite() { x.clamp(-INPUT_LIMIT, INPUT_LIMIT) } else { 0.0 };
                let well = &mut meters.io[0][c & 1];
                *well = well.max(x.abs());
                let bands = self.split[c].tick(&self.c1, &self.c2, x * gin);
                for (peak, s) in d.iter_mut().zip(bands) {
                    *peak = peak.max(s.abs());
                }
                self.scratch[c] = bands;
            }
            let mut g = [0.0f32; BANDS];
            let mut directions = [[0.0f32; 2]; BANDS];
            for ((((gb, band), peak), meter), dir) in g.iter_mut().zip(&mut self.bands).zip(d).zip(&mut meters.bands).zip(&mut directions) {
                let (gain, mute) = band.tick(peak, depth, down, up, meter, dir);
                *gb = gain * mute;
            }
            // The path for this sample, from the controls after this sample's smoothing (M1).
            let processed = self.wants_split();
            let w = self.path.next(processed, self.clock);
            if w != 0.0 {
                // The processed branch is heard: its applied boost and reduction are read.
                for (meter, dir) in meters.bands.iter_mut().zip(directions) {
                    meter[Meters::BOOST] = meter[Meters::BOOST].max(dir[0]);
                    meter[Meters::REDUCTION] = meter[Meters::REDUCTION].max(dir[1]);
                }
            }
            let unity = gin == 1.0 && gout == 1.0;
            for (c, ch) in io[..nch].iter_mut().enumerate() {
                let x = ch.as_mut()[n];
                let x = if x.is_finite() { x.clamp(-INPUT_LIMIT, INPUT_LIMIT) } else { 0.0 };
                let dry = if unity { x } else { (x * gin) * gout };
                let y = if w == 0.0 {
                    dry
                } else {
                    let [lo, mi, hi] = self.scratch[c];
                    let s = (lo * g[0] + mi * g[1] + hi * g[2]) * gout;
                    if w == 1.0 { s } else { (1.0 - w) * dry + w * s }
                };
                ch.as_mut()[n] = y;
                let well = &mut meters.io[1][c & 1];
                *well = well.max(y.abs());
            }
        }
        if nch == 1 {
            for io in &mut meters.io {
                io[1] = io[0];
            }
        }
        self.meters = meters;
    }

    /// Whether the effective (smoothed) controls ask for the processed path (#816, M1): a solo mute
    /// that is not exactly 1, or a band that is on (its On ramp above 0) and either has a smoothed
    /// Gain other than exactly 1 or a dynamic gain change that is not disabled. A direction is disabled
    /// by its amount at exactly 0 or the band's ratio at exactly 1:1; Depth at exactly 0 disables both.
    /// Thresholds, times, crossovers, Input, Output, the detector and the gain states never enter.
    /// Constant work, no allocation (once per sample, all channels together).
    pub(crate) fn wants_split(&self) -> bool {
        if self.hold_split {
            return true;
        }
        let (depth, down, up) = (self.depth.cur, self.downward.cur, self.upward.cur);
        self.bands.iter().any(|b| {
            let on = b.on_ramp.cur != 0.0;
            let dynamics = depth != 0.0 && ((down != 0.0 && b.down_ratio.cur != 1.0) || (up != 0.0 && b.up_ratio.cur != 1.0));
            b.mute.cur != 1.0 || (on && (b.gain.cur != 1.0 || dynamics))
        })
    }

    /// Test seam (feature `testing`): holds the processed path requested whatever the controls (the
    /// active unity split at Depth 0, for the flat-sum comparison and the transition's tests). Taking
    /// it off returns to following the controls, through the transition.
    #[cfg(any(test, feature = "testing"))]
    pub fn hold_split(&mut self, on: bool) {
        self.hold_split = on;
    }

    /// Test seam: a transition of `k` samples instead of 3 ms (`k = 1` switches abruptly), for the
    /// click tests' negative control. Allocates.
    #[cfg(test)]
    pub(crate) fn set_transition_samples(&mut self, k: usize) {
        self.path.build(k);
    }

    /// The transition's current weight of the processed path (0 dry, 1 processed), for the tests.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn processed_weight(&self) -> f32 {
        self.path.weight()
    }

    /// Recomputes the split coefficients from the smoothed crossovers and the bands' effective attack
    /// and release from the smoothed Time (every [`CONTROL`] samples of the sample clock, and in
    /// `reset`).
    fn control_tick(&mut self) {
        let sr = self.sr;
        self.c1 = Coefs::at(math::exp2(self.f1.cur), sr);
        self.c2 = Coefs::at(math::exp2(self.f2.cur), sr);
        let time = math::exp2(self.time.cur);
        for b in &mut self.bands {
            b.att = time_coef_f64((b.attack_ms * time).max(MIN_TIME_MS), sr);
            b.rel = time_coef_f64((b.release_ms * time).max(MIN_TIME_MS), sr);
        }
    }

    /// The smoothers' coefficients, the ramps' steps and the detector falls at the current rate.
    fn set_times(&mut self) {
        let sr = self.sr;
        let level = time_coef(LEVEL_MS, sr);
        let glide = time_coef(GLIDE_MS, sr);
        let ramp = ramp_step(RAMP_MS, sr);
        for s in [&mut self.depth, &mut self.downward, &mut self.upward, &mut self.input, &mut self.output] {
            s.coef = level;
        }
        for s in [&mut self.f1, &mut self.f2, &mut self.time] {
            s.coef = glide;
        }
        for (b, fall_ms) in self.bands.iter_mut().zip(FALL_MS) {
            for s in [&mut b.down_thr, &mut b.up_thr, &mut b.down_ratio, &mut b.up_ratio, &mut b.gain] {
                s.coef = level;
            }
            b.on_step = ramp;
            b.mute_step = ramp;
            b.fall = time_coef(fall_ms, sr);
        }
    }

    /// Sets the crossover smoothers' targets to the used pair of the stored values (decision 2.4).
    fn retarget_crossovers(&mut self) {
        let (f1, f2) = used_crossovers(self.xover[0], self.xover[1], self.sr);
        self.f1.set(math::log2(f1));
        self.f2.set(math::log2(f2));
    }

    /// While any band is soloed only the soloed bands are in the sum (decision 4).
    fn retarget_mutes(&mut self) {
        let any = self.bands.iter().any(|b| b.solo);
        for b in &mut self.bands {
            b.mute.target = if !any || b.solo { 1.0 } else { 0.0 };
        }
    }

    fn snap(&mut self) {
        for s in
            [&mut self.depth, &mut self.downward, &mut self.upward, &mut self.input, &mut self.output, &mut self.f1, &mut self.f2, &mut self.time]
        {
            s.snap();
        }
        self.bands.iter_mut().for_each(Band::snap);
    }

    /// Test seam: takes the smoothing (or the ramp) off one parameter, so the click tests' negative
    /// controls run in process. Attack and Release have none to take off.
    #[cfg(test)]
    pub(crate) fn unsmooth(&mut self, control: Control) {
        match control {
            Control::Depth => self.depth.coef = 0.0,
            Control::Downward => self.downward.coef = 0.0,
            Control::Upward => self.upward.coef = 0.0,
            Control::Input => self.input.coef = 0.0,
            Control::Output => self.output.coef = 0.0,
            Control::XoverLow => self.f1.coef = 0.0,
            Control::XoverHigh => self.f2.coef = 0.0,
            Control::Time => self.time.coef = 0.0,
            Control::Band(b, c) => {
                let band = &mut self.bands[b];
                match c {
                    BandControl::DownThreshold => band.down_thr.coef = 0.0,
                    BandControl::UpThreshold => band.up_thr.coef = 0.0,
                    BandControl::DownRatio => band.down_ratio.coef = 0.0,
                    BandControl::UpRatio => band.up_ratio.coef = 0.0,
                    BandControl::Gain => band.gain.coef = 0.0,
                    BandControl::Solo => self.bands.iter_mut().for_each(|b| b.mute_step = f32::INFINITY),
                    BandControl::On => band.on_step = f32::INFINITY,
                    BandControl::Attack | BandControl::Release => {}
                }
            }
        }
    }

    /// Writes the processor's whole run state (stored settings, smoothers, ramps, coefficients, the
    /// split, the detectors and ballistics, the clock) as a state record (ADR 0029, #742). The meter
    /// values are output only and not written.
    #[cfg(any(test, feature = "testing"))]
    pub fn fingerprint(&self, w: &mut transit_state_record::Writer<'_>) {
        crate::record::write(self, w);
    }
}
