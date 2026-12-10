//! What the instrument's editor draws of the voice (#778): pure functions of the panel controls,
//! computed from the voice's own tables and formulas. They never touch a playing voice and change
//! nothing about the sound; each one's tests compare it with the code that plays (or with an
//! independent reference) so the picture cannot drift from the sound.
//!
//! - [`modes`]: the modal bank's modes for a key, as `ModalResonator::compute_filters` tunes them
//!   (each mode's frequency ratio to the key, its weight in the center output from the position
//!   comb, and how long its band-pass rings).
//! - [`string_partials`], [`chord_string_partials`]: where a string's partials sound (the string
//!   model's stiffness stretching them, Chord Strings' curved bridge), solved from the string's
//!   own loop.
//! - [`string_weight`], [`string_weight_at`]: the weight of a partial in a string's center output
//!   (its pickup comb), idealized: not a measured partial level.
//! - [`chord`], [`chord_index`], [`chord_name`]: the five strings' chord table, the chord the
//!   geometry picks and its name.
//! - [`fm_filter`]: the FM pair's first filter at the knobs, and its response.
//! - [`fm_ratio`], [`fm_detune`]: the FM pair's quantized ratio and detune.
//! - [`contour`]: the gate envelope's value per block for one held note.

#![forbid(unsafe_code)]

use transit_resonator::float::F;
use transit_resonator::stmlib::cosine_oscillator::CosineOscillator;
use transit_resonator::stmlib::filter::{FrequencyApproximation, tan};
use transit_resonator::stmlib::{interpolate, semitones_to_ratio};

use crate::envelope::{self, Envelope};
use crate::resources::{LUT_4_DECADES, LUT_DETUNE_QUANTIZER, LUT_FM_FREQUENCY_QUANTIZER, LUT_STIFFNESS};
use crate::voice::{CHORDS, NUM_STRINGS};

/// The modes the voice's modal bank runs (`Voice::reset_resonator`: `set_resolution(52)`).
pub const MODES: usize = 52;

/// The seconds one control block lasts (the instrument runs the part in blocks of
/// [`crate::MAX_BLOCK_SIZE`] frames at [`crate::SAMPLE_RATE`]).
pub const BLOCK_SECONDS: f32 = crate::MAX_BLOCK_SIZE as f32 / crate::SAMPLE_RATE;

/// One mode of the modal bank.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mode {
    /// Its frequency over the key's.
    pub ratio: f32,
    /// Its weight in the center output: the position comb (`ModalResonator::process`, the
    /// amplitude each mode is summed with), 0 to 1.
    pub weight: f32,
    /// How long its band-pass takes to ring down by 60 dB, seconds (from the filter's own
    /// coefficients: the decay of its poles).
    pub ring_s: f32,
}

/// The modal bank's modes for one key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Modes {
    /// How many modes sound: those below 0.49 of the rate (the bank runs only these).
    pub count: usize,
    /// The modes, the first [`Modes::count`] of them sounding.
    pub modes: [Mode; MODES],
}

/// The MIDI pitch as a frequency (a fraction of the rate), as the part reads it.
#[must_use]
pub fn note_frequency(midi_pitch: f32) -> f32 {
    crate::part::note_frequency(F(midi_pitch)).0
}

/// The modal bank's modes at `midi_pitch` (the key plus the FM input) for the panel's geometry,
/// brightness, damping and position (each 0 to 1, as the part reads them): the frequency of each
/// mode and its band-pass's coefficients are `ModalResonator::compute_filters`' recurrence (the
/// geometry's stiffness stretching the harmonics, the brightness's Q loss per mode), the weight is
/// the position comb's value for the mode, in order (`CosineOscillator::init_approximate` at the
/// position). The damping is the knob's: the voice also lowers it on release for some strikes and
/// with the bow.
#[must_use]
pub fn modes(midi_pitch: f32, geometry: f32, brightness: f32, damping: f32, position: f32) -> Modes {
    let frequency = crate::part::note_frequency(F(midi_pitch));
    let (count, bank) = bank(frequency, geometry, brightness, damping, position);
    let mut out = Modes { count, modes: [Mode::default(); MODES] };
    for (m, b) in out.modes.iter_mut().zip(bank) {
        *m = Mode { ratio: (b.frequency / frequency).0, weight: b.weight.0, ring_s: ring_seconds(b.g.0, b.r.0) };
    }
    out
}

/// One mode as the bank tunes it: its frequency (a fraction of the rate), its band-pass's `g` and
/// damping `r`, and its weight in the center output.
#[derive(Clone, Copy, Debug, Default)]
struct BankMode {
    frequency: F,
    g: F,
    r: F,
    weight: F,
}

/// The bank at `frequency` (a fraction of the rate): `compute_filters`' recurrence, the modes
/// above 0.49 of the rate held there and not counted, and the position comb's values in order.
fn bank(frequency: F, geometry: f32, brightness: f32, damping: f32, position: f32) -> (usize, [BankMode; MODES]) {
    let geometry = F(geometry);
    let mut stiffness = interpolate(&LUT_STIFFNESS, geometry, 256.0);
    let mut harmonic = frequency;
    let mut stretch_factor = F(1.0);
    let mut q = 500.0 * interpolate(&LUT_4_DECADES, F(damping) * 0.8, 256.0);
    let mut brightness_attenuation = 1.0 - geometry;
    brightness_attenuation *= brightness_attenuation;
    brightness_attenuation *= brightness_attenuation;
    brightness_attenuation *= brightness_attenuation;
    let brightness = F(brightness) * (1.0 - 0.2 * brightness_attenuation);
    let mut q_loss = brightness * (2.0 - brightness) * 0.85 + 0.15;
    let q_loss_damping_rate = geometry * (2.0 - geometry) * 0.1;
    let mut comb = CosineOscillator::default();
    comb.init_approximate(F(position));
    let mut count = 0;
    let mut out = [BankMode::default(); MODES];
    for (i, m) in out.iter_mut().enumerate() {
        let mut partial_frequency = harmonic * stretch_factor;
        if partial_frequency >= 0.49 {
            partial_frequency = F(0.49);
        } else {
            count = i + 1;
        }
        let (g, r) = coefficients(partial_frequency, q);
        *m = BankMode { frequency: partial_frequency, g, r, weight: comb.next() };
        stretch_factor += stiffness;
        if stiffness < 0.0 {
            stiffness *= 0.93;
        } else {
            stiffness *= 0.98;
        }
        q_loss += q_loss_damping_rate * (1.0 - q_loss);
        harmonic += frequency;
        q *= q_loss;
    }
    (count, out)
}

/// A mode's band-pass coefficients as `compute_filters` sets them (`set_f_q` with the fast tangent
/// and the resonance `1 + f q`): `g` and the damping `r`.
fn coefficients(partial_frequency: F, q: F) -> (F, F) {
    (tan(FrequencyApproximation::Fast, partial_frequency), 1.0 / (1.0 + partial_frequency * q))
}

/// The seconds a state-variable filter with coefficients `g` and `r` (`r` below 2) takes to decay
/// by 60 dB: its poles are the bilinear map of the analog prototype's, `z = (1 + g p) / (1 - g p)`
/// with `p = -r/2 ± j·sqrt(1 - r²/4)`, and a pole of radius `|z|` loses `-20·log10|z|` dB a sample.
#[must_use]
pub fn ring_seconds(g: f32, r: f32) -> f32 {
    let (g, r) = (f64::from(g), f64::from(r));
    let (re, im) = (-r / 2.0, (1.0 - r * r / 4.0).max(0.0).sqrt());
    let num = (1.0 + g * re).powi(2) + (g * im).powi(2);
    let den = (1.0 - g * re).powi(2) + (g * im).powi(2);
    let ln_radius = 0.5 * (num / den).ln();
    if ln_radius >= 0.0 {
        return f32::INFINITY;
    }
    #[allow(clippy::cast_possible_truncation)]
    let s = (1000.0_f64.ln() / -ln_radius / f64::from(crate::SAMPLE_RATE)) as f32;
    s
}

/// The weight (0 to 1) of harmonic `k` (1 is the fundamental) in a string's center output at the
/// panel's position: the center is the string's output minus its pickup tap, read `c` of a period
/// back (`KarplusString`: `c = 0.5 - 0.98 |position - 0.5|`), so harmonic `k` passes `|sin(pi k c)|`
/// of its level (the comb's gain over its largest, 2). An idealized weight: the ideal delay's sine
/// formula, where the string reads its tap through a linearly interpolated fractional delay, at
/// the whole harmonic `k` ([`string_weight_at`] takes a partial's own place). Not a measured
/// partial level.
#[must_use]
pub fn string_weight(position: f32, k: u32) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    let ratio = k as f32;
    string_weight_at(position, ratio)
}

/// [`string_weight`] at a partial `ratio` times the string's frequency that need not be whole (a
/// partial where [`string_partials`] places it): the same idealized comb, `|sin(pi ratio c)|`.
#[must_use]
pub fn string_weight_at(position: f32, ratio: f32) -> f32 {
    let c = 0.5 - 0.98 * (F(position) - 0.5).abs();
    let x = f64::from(c.0) * f64::from(ratio) * std::f64::consts::PI;
    #[allow(clippy::cast_possible_truncation)]
    let w = x.sin().abs() as f32;
    w
}

/// The five strings' transpositions in semitones for chord `index` (0 to 10, clamped): the voice's
/// chord table.
#[must_use]
pub fn chord(index: usize) -> [f32; NUM_STRINGS] {
    CHORDS[index.min(CHORDS.len() - 1)]
}

/// The chord the geometry picks (0 to 1): the nearest of the eleven to `geometry · 10`. The voice
/// adds a hysteresis of a tenth of a step in the direction it came from, so within 1% of geometry
/// of the middle between two chords the one playing may still be the previous one.
#[must_use]
pub fn chord_index(geometry: f32) -> usize {
    let i = (F(geometry) * 10.0 + 0.5).trunc_i32().clamp(0, 10);
    usize::try_from(i).unwrap_or(0)
}

/// The chord names, in the table's order: each row is the key, its octave below and three strings
/// (written by transit from the intervals; the firmware names none).
pub const CHORD_NAMES: [&str; 11] = ["Octave", "m7", "m", "m(add9)", "m(add11)", "5", "add11", "add9", "maj", "maj7", "sus4"];

/// The name of chord `index` (clamped).
#[must_use]
pub fn chord_name(index: usize) -> &'static str {
    CHORD_NAMES[index.min(CHORD_NAMES.len() - 1)]
}

/// The frequency ratio of a transposition in semitones, as the voice tunes its strings
/// (`SemitonesToRatio`).
#[must_use]
pub fn transposition_ratio(semitones: f32) -> f32 {
    semitones_to_ratio(F(semitones)).0
}

/// The FM pair's first filter at the knobs (the second is a shade higher and more resonant).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FmFilter {
    /// The cutoff, a fraction of the rate.
    pub cutoff: f32,
    /// The state-variable filter's `g` (the fast tangent) and damping `r` (one over the Q).
    pub g: f32,
    pub r: f32,
    /// The multimode blend: the low-, band- and high-pass outputs' gains (`ProcessMultimode`).
    pub gains: [f32; 3],
}

/// The FM pair's first filter at `midi_pitch` for the panel's geometry (shape and resonance),
/// brightness (cutoff) and damping (how far the envelope opens it), with its envelope at `env`
/// (0 closed, 1 at its peak): `OminousVoice::Process`' cutoff and Q. The damping is the knob's
/// (the voice smooths it over a few blocks), the strength's opening of the envelope is left out.
#[must_use]
pub fn fm_filter(midi_pitch: f32, geometry: f32, brightness: f32, damping: f32, env: f32) -> FmFilter {
    let damping = F(damping);
    let filter_env_amount = if damping <= 0.9 { 1.1 * damping } else { F(0.99) };
    let mut cutoff_midi = F(12.0);
    cutoff_midi += F(brightness) * 140.0;
    cutoff_midi += filter_env_amount * F(env) * 120.0;
    cutoff_midi += 0.5 * (F(midi_pitch) - 64.0);
    let cutoff = crate::fm_pair::midi_to_frequency(cutoff_midi);
    let geometry = F(geometry);
    let q_bump = geometry - 0.6;
    let q = 1.72 - q_bump * q_bump * 2.0;
    let g = tan(FrequencyApproximation::Fast, cutoff);
    let r = 1.0 / q;
    let mode = geometry;
    let hp = if mode < 0.5 { -mode * 2.0 } else { -2.0 + mode * 2.0 };
    let lp = if mode < 0.5 { 1.0 - mode * 2.0 } else { F::ZERO };
    let bp = if mode < 0.5 { F::ZERO } else { mode * 2.0 - 1.0 };
    FmFilter { cutoff: cutoff.0, g: g.0, r: r.0, gains: [lp.0, bp.0, hp.0] }
}

impl FmFilter {
    /// The response in dB at `f` (a fraction of the rate, below 0.5): the trapezoidal
    /// state-variable filter's low-, band- and high-pass transfer functions at `z = e^{j 2 pi f}`,
    /// blended by [`FmFilter::gains`].
    #[must_use]
    pub fn response_db(&self, f: f32) -> f32 {
        let (g, k) = (f64::from(self.g), f64::from(self.r));
        let w = 2.0 * std::f64::consts::PI * f64::from(f);
        // z^-1 and z^-2.
        let (c1, s1) = (w.cos(), -w.sin());
        let (c2, s2) = ((2.0 * w).cos(), -(2.0 * w).sin());
        let mul = |a: (f64, f64), b: (f64, f64)| (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0);
        let den =
            (1.0 + g * k + g * g + 2.0 * (g * g - 1.0) * c1 + (1.0 - g * k + g * g) * c2, 2.0 * (g * g - 1.0) * s1 + (1.0 - g * k + g * g) * s2);
        let one_minus = (1.0 - c1, -s1);
        let one_plus = (1.0 + c1, s1);
        let hp = mul(one_minus, one_minus);
        let lp = mul(one_plus, one_plus);
        let bp = (g * (1.0 - c2), -g * s2);
        let [glp, gbp, ghp] = self.gains.map(f64::from);
        let n = (glp * g * g * lp.0 + gbp * bp.0 + ghp * hp.0, glp * g * g * lp.1 + gbp * bp.1 + ghp * hp.1);
        let mag = (n.0 * n.0 + n.1 * n.1).sqrt() / (den.0 * den.0 + den.1 * den.1).sqrt();
        #[allow(clippy::cast_possible_truncation)]
        let db = (20.0 * mag.max(1e-12).log10()) as f32;
        db
    }
}

/// The FM pair's oscillator ratio for its meta control (0 to 1): the modulator's frequency over the
/// carrier's, `2^(s/12)` for the semitones `s` the voice reads from its ratio quantizer table.
#[must_use]
pub fn fm_ratio(meta: f32) -> f32 {
    let semitones = interpolate(&LUT_FM_FREQUENCY_QUANTIZER, F(meta), 128.0);
    #[allow(clippy::cast_possible_truncation)]
    let r = 2.0_f64.powf(f64::from(semitones.0) / 12.0) as f32;
    r
}

/// The FM pair's second oscillator's detune in semitones for the bow level (0 to 1): the voice's
/// detune quantizer table.
#[must_use]
pub fn fm_detune(level: f32) -> f32 {
    interpolate(&LUT_DETUNE_QUANTIZER, F(level), 64.0).0
}

/// The gate envelope's value per block (each [`BLOCK_SECONDS`] long) for one note: the key down at
/// the first block, up after `held` blocks, `blocks` values in all. The envelope is the voice's own
/// (`MultistageEnvelope` with the stages the envelope shape control gives: the modal voice's, or
/// with `fm_pair` the FM pair's, which has no attack), without the gain the modal voice scales a
/// percussive envelope by ([`contour_gain`]).
#[must_use]
pub fn contour(shape: f32, fm_pair: bool, held: usize, blocks: usize) -> Vec<f32> {
    let mut env = Envelope::default();
    env.init();
    let [a, d, s, r] = adsr(shape, fm_pair);
    (0..blocks)
        .map(|b| {
            let flags = match b {
                0 => envelope::RISING_EDGE | envelope::GATE,
                b if b < held => envelope::GATE,
                b if b == held => envelope::FALLING_EDGE,
                _ => 0,
            };
            env.set_adsr(a, d, s, r);
            env.process(flags).0
        })
        .collect()
}

/// The gain the modal voice scales its gate envelope by (above 1 for a percussive shape, louder
/// toward 0; the FM pair's is 1).
#[must_use]
pub fn contour_gain(shape: f32, fm_pair: bool) -> f32 {
    if fm_pair { 1.0 } else { crate::voice::contour_adsr(F(shape)).1.0 }
}

fn adsr(shape: f32, fm_pair: bool) -> [F; 4] {
    if fm_pair { crate::fm_pair::contour_adsr(F(shape)) } else { crate::voice::contour_adsr(F(shape)).0 }
}

mod string_loop;
pub use string_loop::{chord_string_partials, string_partials};

#[cfg(test)]
#[path = "display_tests.rs"]
mod tests;
