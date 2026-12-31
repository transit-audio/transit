//! transit's Multiband Dynamics core (ADR 0053): the zero-latency DSP of the built-in three-band
//! dynamics insert without the desktop host around it.
//!
//! - **The split** (decision 2): a Linkwitz-Riley 4th-order three-way split with the low band
//!   allpass-compensated, on trapezoidal state-variable sections; the bands sum to `AP(f1)·AP(f2)`,
//!   magnitude-flat at every frequency, with no latency.
//! - **Per band** (decision 3): a stereo-linked peak detector with an instant rise and a fixed fall,
//!   downward compression above the upper threshold and upward compression below the lower one with a
//!   fixed 6 dB knee, the boost capped at 36 dB, reduction and boost smoothed separately in the dB
//!   domain with the band's attack and release scaled by Time.
//! - **The processor** ([`MultibandDynamics`]): Input gain, the split, the bands' gain change scaled by
//!   Depth, Downward and Upward, the band Gains, the solo mutes and On ramps, the sum and the Output
//!   gain, with smoothing on its own sample clock and coefficients recomputed every 16 samples of it,
//!   so the output does not depend on the host block size. Per-block meter values ([`Meters`]).
//! - **Neutral** (#816, ADR 0053 amendment 2026-12-13, M1): while the effective controls ask for no
//!   band processing ([`selects_dry_path`]) the output is the input itself, bit for bit, at zero
//!   latency, the split and detectors running on; a change of path is a 3 ms complementary raised
//!   cosine on the sample clock ([`transition_samples`]).
//! - **Pure functions** for the panel and the host: [`used_crossovers`], [`check_spacing`], the
//!   bands' magnitudes for the frequency strip ([`band_response_db`]) and the static curves in
//!   [`curves`].
//!
//! Real time: [`MultibandDynamics::prepare`] allocates; processing, setters and
//! [`MultibandDynamics::reset`] neither allocate, lock nor block. Transcendental functions come from
//! the portable math seam only, through the crate's `math` module (decision 7; ADR 0055, 2.6).
//!
//! ADR 0037 Tier B: with default features off the crate is `no_std` + `alloc`; CI checks that
//! configuration for a bare-metal ARM target.

#![cfg_attr(all(not(feature = "std"), not(test)), no_std)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

extern crate alloc;

pub mod curves;
mod math;
mod processor;
#[cfg(any(test, feature = "testing"))]
mod record;
mod response;
mod smooth;
mod split;
mod transition;

#[cfg(test)]
mod tests;

pub use processor::{Meters, MultibandDynamics};
pub use response::{RESPONSE_FLOOR_DB, band_response_db};
pub use transition::{TRANSITION_MS, transition_samples};

/// The number of bands.
pub const BANDS: usize = 3;

/// A parameter's range in its own unit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    pub min: f32,
    pub max: f32,
}

impl Range {
    /// `v` clamped into the range; NaN reads as `default`.
    #[must_use]
    pub fn clamp(self, v: f32, default: f32) -> f32 {
        if v.is_nan() { default } else { v.max(self.min).min(self.max) }
    }
}

/// Depth, Downward and Upward, in percent (decision 5).
pub const AMOUNT: Range = Range { min: 0.0, max: 100.0 };
/// Time, a factor on every attack and release (decision 5; log taper, x1.00 at the center).
pub const TIME: Range = Range { min: 0.1, max: 10.0 };
/// Input, Output and the band Gains, in dB (decision 5).
pub const GAIN_DB: Range = Range { min: -24.0, max: 24.0 };
/// The Low · Mid crossover in hertz (decision 2.4).
pub const XOVER_LOW: Range = Range { min: 30.0, max: 2_000.0 };
/// The Mid · High crossover in hertz (decision 2.4).
pub const XOVER_HIGH: Range = Range { min: 200.0, max: 16_000.0 };
/// The two thresholds of every band, in dB (decision 5).
pub const THRESHOLD_DB: Range = Range { min: -60.0, max: 0.0 };
/// The downward ratio (decision 5: the Compressor's range).
pub const DOWN_RATIO: Range = Range { min: 1.0, max: 100.0 };
/// The upward ratio (decision 5).
pub const UP_RATIO: Range = Range { min: 1.0, max: 20.0 };
/// The attack in milliseconds (decision 5).
pub const ATTACK_MS: Range = Range { min: 0.1, max: 500.0 };
/// The release in milliseconds (decision 5).
pub const RELEASE_MS: Range = Range { min: 5.0, max: 3_000.0 };

/// The default crossovers in hertz (decision 2.4).
pub const XOVER_LOW_DEFAULT: f32 = 90.0;
pub const XOVER_HIGH_DEFAULT: f32 = 2_500.0;

/// The highest used Mid · High crossover in hertz before the sample rate's own limit (decision 2.4).
pub const F2_MAX_HZ: f32 = 16_000.0;

/// The used crossovers are kept at most this fraction of the sample rate (`max_cutoff` of the
/// instrument core's SVF), so `tan` stays finite.
pub const NYQUIST_FRACTION: f32 = 0.49;

/// One band's default values: a new instance's (#816, the neutral settings). The thresholds and times
/// are decision 9's initial values (to be tuned by ear); the ratios are gentle (2:1 down, 1:1 up) so
/// the first move of Depth from its neutral 0 % is a useful one. The factory preset "Over the top" is
/// apart from these (its file under `assets/presets/multiband_dynamics/`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BandDefaults {
    pub down_threshold_db: f32,
    pub up_threshold_db: f32,
    pub down_ratio: f32,
    pub up_ratio: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
}

/// Low, Mid and High defaults (#816). Band Gain 0 dB, Solo off and On on in every band.
pub const BAND_DEFAULTS: [BandDefaults; BANDS] = [
    BandDefaults { down_threshold_db: -20.0, up_threshold_db: -40.0, down_ratio: 2.0, up_ratio: 1.0, attack_ms: 35.0, release_ms: 120.0 },
    BandDefaults { down_threshold_db: -16.0, up_threshold_db: -34.0, down_ratio: 2.0, up_ratio: 1.0, attack_ms: 15.0, release_ms: 80.0 },
    BandDefaults { down_threshold_db: -24.0, up_threshold_db: -46.0, down_ratio: 2.0, up_ratio: 1.0, attack_ms: 5.0, release_ms: 40.0 },
];

/// Depth's default in percent: 0, so a new instance applies no dynamics (#816).
pub const DEPTH_DEFAULT: f32 = 0.0;

/// The detector's fixed fall time per band in milliseconds: Low, Mid, High (decision 3.1).
pub const FALL_MS: [f32; BANDS] = [20.0, 5.0, 5.0];

/// One band's parameters (decision 5), in table order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BandControl {
    DownThreshold,
    UpThreshold,
    DownRatio,
    UpRatio,
    Attack,
    Release,
    Gain,
    Solo,
    On,
}

impl BandControl {
    /// Every band parameter in table order.
    pub const ALL: [BandControl; 9] = [
        BandControl::DownThreshold,
        BandControl::UpThreshold,
        BandControl::DownRatio,
        BandControl::UpRatio,
        BandControl::Attack,
        BandControl::Release,
        BandControl::Gain,
        BandControl::Solo,
        BandControl::On,
    ];
}

/// Every parameter of the device (decision 5). `Band(b, _)` names band `b` (0 Low, 1 Mid, 2 High).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Control {
    Depth,
    Time,
    Downward,
    Upward,
    Input,
    Output,
    XoverLow,
    XoverHigh,
    Band(usize, BandControl),
}

impl Control {
    /// The number of parameters (decision 5).
    pub const COUNT: usize = 8 + BANDS * BandControl::ALL.len();

    /// Every parameter in table order: the eight global ones, then each band's nine (Low, Mid, High).
    pub const ALL: [Control; Control::COUNT] = {
        let mut all = [Control::Depth; Control::COUNT];
        all[1] = Control::Time;
        all[2] = Control::Downward;
        all[3] = Control::Upward;
        all[4] = Control::Input;
        all[5] = Control::Output;
        all[6] = Control::XoverLow;
        all[7] = Control::XoverHigh;
        let per = BandControl::ALL.len();
        let mut b = 0;
        while b < BANDS {
            let mut i = 0;
            while i < per {
                all[8 + b * per + i] = Control::Band(b, BandControl::ALL[i]);
                i += 1;
            }
            b += 1;
        }
        all
    };

    /// The parameter's range (toggles are 0 to 1).
    #[must_use]
    pub fn range(self) -> Range {
        match self {
            Control::Depth | Control::Downward | Control::Upward => AMOUNT,
            Control::Time => TIME,
            Control::Input | Control::Output => GAIN_DB,
            Control::XoverLow => XOVER_LOW,
            Control::XoverHigh => XOVER_HIGH,
            Control::Band(_, c) => match c {
                BandControl::DownThreshold | BandControl::UpThreshold => THRESHOLD_DB,
                BandControl::DownRatio => DOWN_RATIO,
                BandControl::UpRatio => UP_RATIO,
                BandControl::Attack => ATTACK_MS,
                BandControl::Release => RELEASE_MS,
                BandControl::Gain => GAIN_DB,
                BandControl::Solo | BandControl::On => Range { min: 0.0, max: 1.0 },
            },
        }
    }

    /// The parameter's default: a new instance's value (#816, the neutral settings).
    #[must_use]
    pub fn default_value(self) -> f32 {
        match self {
            Control::Depth => DEPTH_DEFAULT,
            Control::Downward | Control::Upward => 100.0,
            Control::Time => 1.0,
            Control::Input | Control::Output => 0.0,
            Control::XoverLow => XOVER_LOW_DEFAULT,
            Control::XoverHigh => XOVER_HIGH_DEFAULT,
            Control::Band(b, c) => {
                let d = BAND_DEFAULTS[b.min(BANDS - 1)];
                match c {
                    BandControl::DownThreshold => d.down_threshold_db,
                    BandControl::UpThreshold => d.up_threshold_db,
                    BandControl::DownRatio => d.down_ratio,
                    BandControl::UpRatio => d.up_ratio,
                    BandControl::Attack => d.attack_ms,
                    BandControl::Release => d.release_ms,
                    BandControl::Gain | BandControl::Solo => 0.0,
                    BandControl::On => 1.0,
                }
            }
        }
    }
}

/// Whether the settings select the dry path once every smoother and ramp has settled (#816, ADR 0053
/// amendment 2026-12-13, M1): `value` gives each control's stored value in its own unit (clamped here
/// as [`MultibandDynamics::set`] clamps it). No solo excludes a band (none soloed, or all three), and
/// every band is off, or has its Gain at 0 dB and no dynamic gain change: Depth 0 %, or both
/// directions disabled (Downward 0 % or a 1:1 down ratio, and Upward 0 % or a 1:1 up ratio).
/// Input, Output, thresholds, times and crossovers do not enter. The processor makes the same test on
/// its smoothed values every sample.
pub fn selects_dry_path(value: impl Fn(Control) -> f32) -> bool {
    let v = |c: Control| c.range().clamp(value(c), c.default_value());
    let soloed = (0..BANDS).filter(|&b| v(Control::Band(b, BandControl::Solo)) >= 0.5).count();
    if soloed != 0 && soloed != BANDS {
        return false;
    }
    (0..BANDS).all(|b| {
        // The Gain as the processor holds it (a linear factor), so both tests agree on a Gain whose
        // factor rounds to exactly 1.
        let unity = math::db_to_gain(v(Control::Band(b, BandControl::Gain))) == 1.0;
        v(Control::Band(b, BandControl::On)) < 0.5 || (unity && !band_has_dynamics(&v, b, v(Control::Depth)))
    })
}

/// Whether raising Depth from these settings would apply dynamics: some band is on with a direction
/// that is not disabled (#816, M1: the panel's "Raise Depth to begin" only when it is true).
pub fn depth_would_act(value: impl Fn(Control) -> f32) -> bool {
    let v = |c: Control| c.range().clamp(value(c), c.default_value());
    (0..BANDS).any(|b| v(Control::Band(b, BandControl::On)) >= 0.5 && band_has_dynamics(&v, b, AMOUNT.max))
}

/// Whether band `b` changes gain dynamically at Depth `depth` (percent). The amounts compare as the
/// processor holds them (percent times 0.01), so a value that underflows to 0 there is 0 here too.
fn band_has_dynamics(v: &impl Fn(Control) -> f32, b: usize, depth: f32) -> bool {
    let held = |pct: f32| pct * 0.01 != 0.0;
    let down = held(v(Control::Downward)) && v(Control::Band(b, BandControl::DownRatio)) != 1.0;
    let up = held(v(Control::Upward)) && v(Control::Band(b, BandControl::UpRatio)) != 1.0;
    held(depth) && (down || up)
}

/// The highest used Mid · High crossover at `sample_rate`: 16 kHz, or 0.49 of the rate below it.
#[must_use]
pub fn f2_max(sample_rate: f32) -> f32 {
    let sr = sane_rate(sample_rate);
    F2_MAX_HZ.min(NYQUIST_FRACTION * sr)
}

/// The crossover pair the DSP uses for the stored pair `(low, high)` at `sample_rate` (decision 2.4,
/// "clamped when used"): `f1 = min(low, F2_MAX/2)` and `f2 = clamp(high, 2·f1, F2_MAX)` with
/// `F2_MAX = min(16 kHz, 0.49·fs)`, each stored value first clamped into its own range (NaN reads as
/// its default). So the used pair always keeps Mid · High at least one octave above Low · Mid.
#[must_use]
pub fn used_crossovers(low: f32, high: f32, sample_rate: f32) -> (f32, f32) {
    let f2_cap = f2_max(sample_rate);
    let low = XOVER_LOW.clamp(low, XOVER_LOW_DEFAULT);
    let high = XOVER_HIGH.clamp(high, XOVER_HIGH_DEFAULT);
    let f1 = low.min(f2_cap * 0.5);
    let f2 = high.max(2.0 * f1).min(f2_cap);
    (f1, f2)
}

/// A crossover value that breaks the one-octave spacing (decision 2.4, "checked when set").
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SpacingError {
    /// Mid · High would be below twice Low · Mid: the lowest value it may take, in hertz.
    HighBelow(f32),
    /// Low · Mid would be above half of Mid · High: the highest value it may take, in hertz.
    LowAbove(f32),
}

/// Checks a stored crossover pair against the minimum spacing, `high ≥ 2·low` (decision 2.4). `which`
/// names the value being set (`XoverLow` or `XoverHigh`) so the error names that value's limit; any
/// other control is never refused.
pub fn check_spacing(which: Control, low: f32, high: f32) -> Result<(), SpacingError> {
    if high >= 2.0 * low || low.is_nan() || high.is_nan() {
        return Ok(());
    }
    match which {
        Control::XoverHigh => Err(SpacingError::HighBelow(2.0 * low)),
        Control::XoverLow => Err(SpacingError::LowAbove(high * 0.5)),
        _ => Ok(()),
    }
}

/// A sample rate as the core uses it: `transit-dsp`'s `sane_sr` range, 1 kHz to 1.536 MHz;
/// non-finite or lower reads 48 kHz.
#[must_use]
pub fn sane_rate(sr: f32) -> f32 {
    if sr.is_finite() && sr >= 1000.0 { sr.min(1_536_000.0) } else { 48_000.0 }
}
