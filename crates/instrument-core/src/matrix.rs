//! The Macro Oscillator's modulation matrix (#243): transit's addition, not part of the original
//! module. Sixteen rows, each a source, an optional "via" source that scales the amount, a
//! destination, a bipolar amount and a curve; every row is five parameters (`mod<n>_source`,
//! `mod<n>_via`, `mod<n>_dest`, `mod<n>_amount`, `mod<n>_curve`, n = 1..16) and so an automation
//! target with a stable id.
//!
//! - **Evaluation.** Per voice, once per 12-frame block, from the sources' values at the block's
//!   start: the rows in order, each adding `amount · via · curve(source)` to its destination's sum
//!   (`via` is 1 when the row has none). A row whose source or destination is Off, or whose amount
//!   is 0, adds nothing and costs nothing. Fixed storage, no allocation.
//! - **Curves.** The clip fades' own shapes (dsp's `offline::FadeShape`, [`fade_gain`]) on the source's
//!   magnitude, the sign kept: `curve(x) = shape(|x|)·sign(x)`, so a bipolar source bends the same
//!   way on both sides of 0 and 0 and ±1 are fixed points of every curve.
//! - **Destinations** and what 100% of a full-scale source does (each destination's sum is
//!   clamped where it is applied, see `macro_osc_voice`): Pitch ±24 semitones; Harmonics, Timbre,
//!   Morph and Decay the knob's whole travel (the knob plus the sum, clamped to 0..1, as the
//!   note-to-macro mapping of #196 did); Level the voice's gain ×(1 + sum), 0..2; Cutoff ±6
//!   octaves; Resonance the knob's whole travel; Filter env amount ±100%; LFO rates ×2^(±4)
//!   (free-rate LFOs; a tempo-synced one follows the tempo); LFO amounts ±100% of the LFO's
//!   output level (one block later: the LFOs' own outputs feed the matrix); Pan the whole width.
//! - **Migration.** The note-to-macro mapping of #196 (a velocity and a key row of depths with a
//!   curve each) is the matrix's first rows: Velocity or Key to Harmonics, Timbre, Morph or Decay,
//!   the depth as the amount, the curve as the curve. `transit_model::legacy_mapping` rewrites an
//!   old session's or preset's parameters that way, and the render is the same bits.

use crate::math;

/// Rows in the matrix.
pub const ROWS: usize = 16;

/// The sources, in the order of the `mod<n>_source` and `mod<n>_via` parameters' choices.
pub const SOURCES: [&str; 21] = [
    "Off",
    "LFO 1",
    "LFO 2",
    "Amp envelope",
    "Filter envelope",
    "Velocity",
    "Key",
    "Release velocity",
    "Aftertouch",
    "Poly aftertouch",
    "Mod wheel",
    "Pitch bend",
    "Random",
    "Macro 1",
    "Macro 2",
    "Macro 3",
    "Macro 4",
    "Macro 5",
    "Macro 6",
    "Macro 7",
    "Macro 8",
];

/// The destinations, in the order of the `mod<n>_dest` parameters' choices.
pub const DESTINATIONS: [&str; 15] = [
    "Off",
    "Pitch",
    "Harmonics",
    "Timbre",
    "Morph",
    "Decay",
    "Level",
    "Cutoff",
    "Resonance",
    "Filter env amount",
    "LFO 1 rate",
    "LFO 2 rate",
    "LFO 1 amount",
    "LFO 2 amount",
    "Pan",
];

/// The curves, in the order of the `mod<n>_curve` parameters' choices. The first three are the
/// note-to-macro mapping's curves of #196, in its order, so a migrated curve keeps its index.
pub const CURVES: [&str; 5] = ["Linear", "Exponential", "S-curve", "Equal power", "Logarithmic"];

/// Source indices (into [`SOURCES`] and a voice's source values).
pub mod src {
    pub const OFF: usize = 0;
    pub const LFO1: usize = 1;
    pub const LFO2: usize = 2;
    pub const AMP_ENV: usize = 3;
    pub const FILTER_ENV: usize = 4;
    pub const VELOCITY: usize = 5;
    pub const KEY: usize = 6;
    pub const RELEASE_VELOCITY: usize = 7;
    pub const AFTERTOUCH: usize = 8;
    pub const POLY_AFTERTOUCH: usize = 9;
    pub const MOD_WHEEL: usize = 10;
    pub const PITCH_BEND: usize = 11;
    pub const RANDOM: usize = 12;
    /// The first of the eight rack macros.
    pub const MACRO1: usize = 13;
}

/// Destination indices (into [`DESTINATIONS`] and a voice's destination sums).
pub mod dst {
    pub const OFF: usize = 0;
    pub const PITCH: usize = 1;
    pub const HARMONICS: usize = 2;
    pub const TIMBRE: usize = 3;
    pub const MORPH: usize = 4;
    pub const DECAY: usize = 5;
    pub const LEVEL: usize = 6;
    pub const CUTOFF: usize = 7;
    pub const RESONANCE: usize = 8;
    pub const ENV_AMOUNT: usize = 9;
    pub const LFO1_RATE: usize = 10;
    pub const LFO2_RATE: usize = 11;
    pub const LFO1_AMOUNT: usize = 12;
    pub const LFO2_AMOUNT: usize = 13;
    pub const PAN: usize = 14;
    /// Destinations past Pan for an instrument with more than four macros (the Texture Synth's
    /// Feedback, Dry/Wet and Reverb, #241, and the Modal Voice's Strength, Bow and Blow, #198): the
    /// Macro Oscillator's and the Resonator's choices stop at Pan, so their rows never reach these.
    pub const EXTRA1: usize = 15;
    pub const EXTRA2: usize = 16;
    pub const EXTRA3: usize = 17;
}

/// Number of sources (Off included).
pub const NSRC: usize = SOURCES.len();
/// Number of destination slots (Off included): the Macro Oscillator's [`DESTINATIONS`] and the
/// three extra ones past them ([`dst::EXTRA1`] to [`dst::EXTRA3`]).
pub const NDST: usize = DESTINATIONS.len() + 3;

/// Semitones Pitch moves at 100% and full swing.
pub const PITCH_SEMITONES: f32 = 24.0;
/// Octaves an LFO rate destination moves the rate at 100% and full swing.
pub const RATE_OCTAVES: f32 = 4.0;

/// The values source `s` ([`src`]) takes: the two LFOs, the key, the pitch bend and the random draw
/// swing both ways (-1..1); the envelopes, the velocities, the pressures, the mod wheel and the
/// macros run one way (0..1); Off (or an index past the table) is 0. A curve keeps 0, ±1 and the
/// sign, so a curved source keeps its range.
#[must_use]
pub fn source_range(s: usize) -> [f32; 2] {
    match s {
        src::OFF => [0.0, 0.0],
        src::LFO1 | src::LFO2 | src::KEY | src::PITCH_BEND | src::RANDOM => [-1.0, 1.0],
        s if s < NSRC => [0.0, 1.0],
        _ => [0.0, 0.0],
    }
}

/// A source position through curve `curve` ([`CURVES`]), sign kept: the fade's gain of `|x|`
/// (clamped to 0..1) with the sign of `x`. 0 and ±1 are fixed points; NaN reads 0.
#[must_use]
pub fn curve(curve: usize, x: f32) -> f32 {
    fade_gain(curve, x.abs()).copysign(x)
}

/// The fade-in gain of curve `curve` ([`CURVES`]) at `t` in 0..1 (0 silent, 1 unity; NaN reads 0):
/// the clip fades' shapes, the same code as dsp's `offline::FadeShape::gain` (Linear, Exponential,
/// S-curve, Equal power, Logarithmic in [`CURVES`] order), which dsp's offline module owns with
/// its fades; a dsp test proves the two equal bit for bit.
#[must_use]
pub fn fade_gain(curve: usize, t: f32) -> f32 {
    let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
    const K: f32 = 4.0;
    match curve {
        1 => (math::expf(K * t) - 1.0) / (math::expf(K) - 1.0),
        2 => 0.5 - 0.5 * math::cosf(t * core::f32::consts::PI),
        3 => math::sinf(t * core::f32::consts::FRAC_PI_2),
        4 => math::lnf(1.0 + (math::expf(K) - 1.0) * t) / K,
        _ => t,
    }
}

/// One row as its parameters set it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Row {
    pub source: usize,
    /// [`src::OFF`]: no via, the amount as set.
    pub via: usize,
    pub dest: usize,
    pub curve: usize,
    /// -1..1.
    pub amount: f32,
}

impl Row {
    /// Whether the row can add anything: a source, a destination and a non-zero amount.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.source != src::OFF && self.source < NSRC && self.dest != dst::OFF && self.dest < NDST && self.amount != 0.0 && self.amount.is_finite()
    }

    /// The lowest and highest the row adds to its destination's sum while its source and its via
    /// stay within their [`source_range`]s: the amount times the product of the two ranges (the via
    /// is 1 when the row has none). A source that swings both ways reaches both sides of 0; one
    /// that runs one way reaches the side of the amount's sign, unless a via that swings both ways
    /// scales it. `[0, 0]` for a row that adds nothing (the panel's modulation ring, #653).
    #[must_use]
    pub fn reach(&self) -> [f32; 2] {
        if !self.is_active() {
            return [0.0, 0.0];
        }
        let [a, b] = source_range(self.source);
        let [c, d] = if self.via == src::OFF || self.via >= NSRC { [1.0, 1.0] } else { source_range(self.via) };
        let ends = [a * c, a * d, b * c, b * d].map(|x| self.amount * x);
        ends.iter().fold([0.0f32, 0.0], |[lo, hi], x| [lo.min(*x), hi.max(*x)])
    }
}

/// The matrix of one block: its active rows, in row order, in fixed storage.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Matrix {
    rows: [Row; ROWS],
    len: usize,
    /// Bit `d`: an active row has destination `d`.
    dests: u32,
    /// Bit `s`: an active row reads source `s` (as its source or its via).
    sources: u32,
}

impl Default for Matrix {
    fn default() -> Self {
        Matrix { rows: [Row::default(); ROWS], len: 0, dests: 0, sources: 0 }
    }
}

impl Matrix {
    /// The matrix of `rows` (at most [`ROWS`] are read): the active ones, kept in order.
    #[must_use]
    pub fn new(rows: impl IntoIterator<Item = Row>) -> Matrix {
        let mut m = Matrix::default();
        for r in rows.into_iter().take(ROWS).filter(Row::is_active) {
            let via = if r.via < NSRC { r.via } else { src::OFF };
            if let Some(slot) = m.rows.get_mut(m.len) {
                *slot = Row { via, ..r };
                m.len += 1;
                m.dests |= 1 << r.dest;
                m.sources |= 1 << r.source | 1 << via;
            }
        }
        m
    }

    /// No active row.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether an active row has destination `d`.
    #[must_use]
    pub fn targets(&self, d: usize) -> bool {
        d < NDST && self.dests >> d & 1 == 1
    }

    /// Whether an active row reads source `s`, as its source or its via.
    #[must_use]
    pub fn reads(&self, s: usize) -> bool {
        s != src::OFF && s < NSRC && self.sources >> s & 1 == 1
    }

    /// The active rows, in order.
    pub fn rows(&self) -> &[Row] {
        self.rows.get(..self.len).unwrap_or_default()
    }

    /// Each destination's sum for the source values `values` (index [`src`]): the rows in order.
    /// A destination no row targets sums to exactly 0.
    #[must_use]
    pub fn evaluate(&self, values: &[f32; NSRC]) -> [f32; NDST] {
        let mut out = [0.0f32; NDST];
        for r in self.rows() {
            let x = curve(r.curve, values.get(r.source).copied().unwrap_or(0.0));
            let amount = if r.via == src::OFF { r.amount } else { r.amount * values.get(r.via).copied().unwrap_or(0.0) };
            if let Some(o) = out.get_mut(r.dest) {
                *o += amount * x;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(pairs: &[(usize, f32)]) -> [f32; NSRC] {
        let mut v = [0.0; NSRC];
        for (i, x) in pairs {
            v[*i] = *x;
        }
        v
    }

    #[test]
    fn inactive_rows_are_dropped_and_the_rest_keep_their_order() {
        let rows = [
            Row { source: src::VELOCITY, dest: dst::TIMBRE, amount: 0.5, ..Row::default() },
            Row { source: src::OFF, dest: dst::TIMBRE, amount: 1.0, ..Row::default() },
            Row { source: src::KEY, dest: dst::OFF, amount: 1.0, ..Row::default() },
            Row { source: src::KEY, dest: dst::MORPH, amount: 0.0, ..Row::default() },
            Row { source: src::LFO1, dest: dst::PAN, amount: -0.25, via: src::MOD_WHEEL, curve: 2 },
        ];
        let m = Matrix::new(rows);
        assert_eq!(m.rows().len(), 2);
        assert_eq!(m.rows()[0].source, src::VELOCITY);
        assert_eq!(m.rows()[1].dest, dst::PAN);
        assert!(m.targets(dst::TIMBRE) && m.targets(dst::PAN) && !m.targets(dst::MORPH));
        assert!(m.reads(src::LFO1) && m.reads(src::MOD_WHEEL) && !m.reads(src::KEY));
        assert!(Matrix::new([Row::default(); ROWS]).is_empty());
    }

    /// Sums per destination in row order; the via scales the amount; a destination no row targets
    /// is exactly 0.
    #[test]
    fn rows_add_into_their_destinations_scaled_by_the_via() {
        let m = Matrix::new([
            Row { source: src::VELOCITY, dest: dst::HARMONICS, amount: 0.5, ..Row::default() },
            Row { source: src::KEY, dest: dst::HARMONICS, amount: -1.0, ..Row::default() },
            Row { source: src::LFO1, dest: dst::CUTOFF, amount: 1.0, via: src::MOD_WHEEL, ..Row::default() },
        ]);
        let v = values(&[(src::VELOCITY, 1.0), (src::KEY, 0.25), (src::LFO1, -0.5), (src::MOD_WHEEL, 0.5)]);
        let out = m.evaluate(&v);
        assert_eq!(out[dst::HARMONICS], 0.5 - 0.25);
        assert_eq!(out[dst::CUTOFF], -0.25);
        for d in [dst::PITCH, dst::TIMBRE, dst::PAN, dst::LEVEL] {
            assert_eq!(out[d].to_bits(), 0.0f32.to_bits(), "{}", DESTINATIONS[d]);
        }
    }

    /// A row's reach for every source and both signs of the amount: a source that swings both ways
    /// reaches both sides, one that runs one way the side of the amount's sign; a via that swings
    /// both ways makes any source reach both sides; a row that adds nothing reaches nowhere.
    #[test]
    fn a_rows_reach_follows_its_sources_polarity_and_its_amounts_sign() {
        let bipolar = [src::LFO1, src::LFO2, src::KEY, src::PITCH_BEND, src::RANDOM];
        for (s, name) in SOURCES.iter().enumerate().skip(1) {
            for amount in [0.4f32, -0.4] {
                let r = Row { source: s, dest: dst::CUTOFF, amount, ..Row::default() };
                let want = if bipolar.contains(&s) {
                    [-0.4, 0.4]
                } else if amount > 0.0 {
                    [0.0, 0.4]
                } else {
                    [-0.4, 0.0]
                };
                assert_eq!(r.reach(), want, "{name} at {amount}");
                // A via that runs one way keeps the side; one that swings both ways opens both.
                assert_eq!(Row { via: src::VELOCITY, ..r }.reach(), want, "{name} via Velocity");
                assert_eq!(Row { via: src::LFO1, ..r }.reach(), [-0.4, 0.4], "{name} via LFO 1");
            }
        }
        assert_eq!(Row { source: src::LFO1, dest: dst::OFF, amount: 1.0, ..Row::default() }.reach(), [0.0, 0.0]);
        assert_eq!(Row { source: src::LFO1, dest: dst::CUTOFF, amount: 0.0, ..Row::default() }.reach(), [0.0, 0.0]);
        assert_eq!(source_range(src::OFF), [0.0, 0.0]);
        assert_eq!(source_range(NSRC), [0.0, 0.0]);
    }

    /// For random rows and random source values within their ranges, every destination's sum lies
    /// within the summed reaches of the rows that target it (so the panel's ring, drawn from those
    /// reaches, holds the marker, drawn from the sum). The tolerance covers the curves, which fix
    /// ±1 to within 1e-6, not bit for bit.
    #[test]
    fn every_sum_lies_within_the_summed_reach_of_its_rows() {
        let seed = core::cell::Cell::new(0x9E37_79B9u32);
        let next = || {
            let mut x = seed.get();
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            seed.set(x);
            x
        };
        let unit = || (next() >> 8) as f32 / (1u32 << 24) as f32;
        for case in 0..2000 {
            let n = 1 + (unit() * ROWS as f32) as usize;
            let rows: Vec<Row> = (0..n)
                .map(|_| Row {
                    source: (unit() * NSRC as f32) as usize,
                    via: if unit() < 0.5 { src::OFF } else { (unit() * NSRC as f32) as usize },
                    dest: (unit() * 4.0) as usize,
                    curve: (unit() * CURVES.len() as f32) as usize,
                    amount: (unit() * 2.0 - 1.0) * if unit() < 0.1 { 0.0 } else { 1.0 },
                })
                .collect();
            let m = Matrix::new(rows.iter().copied());
            let mut v = [0.0f32; NSRC];
            for (s, x) in v.iter_mut().enumerate().skip(1) {
                // The ranges the voices feed (written out here, not read from `source_range`).
                let [lo, hi] = if [src::LFO1, src::LFO2, src::KEY, src::PITCH_BEND, src::RANDOM].contains(&s) { [-1.0, 1.0] } else { [0.0, 1.0] };
                // The ends themselves as often as the inside.
                let t = match next() % 4 {
                    0 => 0.0,
                    1 => 1.0,
                    _ => unit(),
                };
                *x = lo + (hi - lo) * t;
            }
            let out = m.evaluate(&v);
            for (d, sum) in out.iter().enumerate().take(4) {
                let [lo, hi] = rows.iter().filter(|r| r.dest == d).fold([0.0f32, 0.0], |[lo, hi], r| {
                    let [a, b] = r.reach();
                    [lo + a, hi + b]
                });
                assert!(*sum >= lo - 1e-5 && *sum <= hi + 1e-5, "case {case}, destination {d}: {sum} outside {lo}..{hi}");
            }
        }
    }

    /// Every curve keeps 0 and ±1 and the sign, is monotonic on 0..1, and clamps past ±1.
    #[test]
    fn curves_fix_the_ends_and_keep_the_sign() {
        for (c, name) in CURVES.iter().enumerate() {
            assert_eq!(curve(c, 0.0), 0.0, "{name}");
            assert!((curve(c, 1.0) - 1.0).abs() < 1e-6 && (curve(c, -1.0) + 1.0).abs() < 1e-6, "{name}");
            assert_eq!(curve(c, 2.0), curve(c, 1.0));
            let mut last = 0.0;
            for i in 1..=100 {
                let x = i as f32 / 100.0;
                let y = curve(c, x);
                assert!(y >= last && curve(c, -x) == -y, "{name} at {x}");
                last = y;
            }
        }
        assert_eq!(curve(0, f32::NAN), 0.0);
    }
}
