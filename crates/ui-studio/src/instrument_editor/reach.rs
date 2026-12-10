//! A routed knob's modulation ring and live marker in the sound's own terms (#653; README, Knob:
//! Modulation ring).
//!
//! - **Reach.** The ring covers every value the routed sources can take the knob to: per row the
//!   amount times its source's range (and its via's), by the source's polarity
//!   ([`transit_dsp::plugins::macro_osc::matrix::source_range`]): a source that swings both ways
//!   (an LFO, the key, the pitch bend, the random draw) reaches below the set value as well as
//!   above; one that runs one way (an envelope, a velocity, a pressure, the mod wheel as a matrix
//!   source, a macro) reaches the side of its amount's sign. The rows' reaches add per side.
//! - **Scale.** A destination's sum moves the sound by that destination's own scale, and the ring
//!   and the marker both show it on the knob's travel: Pitch ±24 semitones, Cutoff ±6 octaves,
//!   Filter env amount ±100%, an LFO rate ×2^(±4) (the sum clamped to ±1), Level a gain of
//!   ×(1 + sum) in 0..2 (in dB on the knob); every other destination the knob's whole travel.
//!   Each scale moves a knob of that unit and taper by the same amount of travel wherever it is
//!   set, and every one rises with the sum, so a sum inside the reach is a marker inside the ring.

use super::Route;
use transit_dsp::plugins::macro_osc::matrix::{PITCH_SEMITONES, RATE_OCTAVES, Row, dst};
use transit_dsp::plugins::macro_osc::shaper::MOD_OCTAVES;
use transit_dsp::{ParamInfo, Taper, Unit};

/// The span of sums (the matrix's units: 1.0 is a full amount at full swing) the rows `routes` can
/// add to destination `dest`: each row's reach by its source's and its via's polarity and its
/// amount's sign, added per side. `None` when no row routes a source to it.
pub(crate) fn span(routes: impl IntoIterator<Item = Route>, dest: usize) -> Option<[f32; 2]> {
    let mut span = None;
    for r in routes.into_iter().filter(|r| r.source != 0 && r.dest == dest) {
        let row = Row { source: r.source, via: r.via, dest: r.dest, curve: r.curve, amount: r.amount / 100.0 };
        let [lo, hi] = row.reach();
        let s: &mut [f32; 2] = span.get_or_insert([0.0, 0.0]);
        *s = [s[0] + lo, s[1] + hi];
    }
    span
}

/// How far along the travel (normalized, signed, unclamped) a sum of `sum` on destination `dest`
/// moves the knob of parameter `p` set at `v` (in the parameter's units): the destination's own
/// scale ([module docs](self)) for a knob of the unit it applies to, else the knob's whole travel
/// per 1.0.
#[must_use]
pub(crate) fn travel(p: &ParamInfo, v: f32, dest: usize, sum: f32) -> f32 {
    let at = |x: f32| match p.taper {
        Taper::Log if p.min > 0.0 => (x / p.min).ln() / (p.max / p.min).ln(),
        _ => (x - p.min) / (p.max - p.min),
    };
    let moved = match (dest, p.unit) {
        (dst::PITCH, Unit::Semitones) => v + PITCH_SEMITONES * sum,
        (dst::CUTOFF, Unit::Hz) => v * (MOD_OCTAVES * sum).exp2(),
        (dst::ENV_AMOUNT, Unit::Percent) => v + 100.0 * sum,
        (dst::LFO1_RATE | dst::LFO2_RATE, Unit::Hz) => v * (RATE_OCTAVES * sum.clamp(-1.0, 1.0)).exp2(),
        (dst::LEVEL, Unit::Db) => {
            let gain = (1.0 + sum).clamp(0.0, 2.0);
            // Silence is past the bottom stop.
            if gain <= 0.0 {
                return -1.0;
            }
            v + 20.0 * gain.log10()
        }
        _ => return sum,
    };
    let d = at(moved) - at(v);
    if d.is_finite() { d } else { 0.0 }
}
