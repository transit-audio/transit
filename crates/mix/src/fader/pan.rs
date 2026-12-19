//! Pan per matrix row (ADR 0058, decisions 8 and 10): a row of a pan matrix depends on one pan
//! parameter (track `Pan(0)`, `Pan(1)` or a send's `SendPan(i)`), and is evaluated at **knots**: every
//! timeline multiple of 64 and every group time of that parameter's lane. At a knot `a` the row has an
//! incoming coefficient set `c_in(a)` (the pan law of the lane's incoming value there) and an outgoing
//! set `c_out(a)` (of its outgoing value); between knots `a < n < b` each coefficient is
//! `c_out(a) + (c_in(b) - c_out(a)) · ((n - a) / (b - a))` in `f64`, unrounded. During a Touch return
//! of the parameter the row is `H + (K(n) - H) · w(n)` per coefficient, `H` the law of the static value;
//! while it is held the row is `H`. Only the result is rounded to `f32`.
//!
//! Each lane value enters the law as an `f32` pan position, and the law's outputs are `f32` (the
//! intentional inputs of decision 1). Equal knots give the constant exactly, so an unautomated or a
//! hard-panned row keeps its coefficients bit for bit. Stopped, every knot is the parked position.
//! The law is called once per knot (plus once for a group whose two values differ and once per block
//! for the knot before its first sample); the per-sample work is one interpolation per coefficient.
//!
//! A hand move that changes a row's target glides each coefficient to it over 20 ms (decision 7,
//! slice G4, [`crate::hand`]); `H` during a return is the row at the static value captured at the
//! parameter's release (decision 8).

use super::*;
use crate::hand::{Row64, RowRampRun, TouchAt, smooth};
use crate::matrix::CHUNK;
use transit_model::AutomationPoint;

/// 0, 1, 2, ... as `f64`: sample offsets inside a knot interval (shorter than 64 samples).
#[rustfmt::skip]
const IOTA: [f64; CHUNK] = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0, 17.0, 18.0, 19.0, 20.0, 21.0, 22.0, 23.0, 24.0, 25.0, 26.0, 27.0, 28.0, 29.0, 30.0, 31.0, 32.0, 33.0, 34.0, 35.0, 36.0, 37.0, 38.0, 39.0, 40.0, 41.0, 42.0, 43.0, 44.0, 45.0, 46.0, 47.0, 48.0, 49.0, 50.0, 51.0, 52.0, 53.0, 54.0, 55.0, 56.0, 57.0, 58.0, 59.0, 60.0, 61.0, 62.0, 63.0];

/// One row's coefficients, a destination channel each.
pub(crate) type Row = [f32; MAX_CHANNELS];

/// The pan term of one row for one block: the parameter's ruling lane (points, group index) with its
/// return at the block's first sample, or its static value (no lane, mode off, or held).
#[derive(Clone, Copy)]
pub(crate) struct PanTerm<'a> {
    lane: Option<(&'a [AutomationPoint], Option<&'a [u32]>)>,
    base: f32,
    ret: Option<(u32, u32)>,
    /// The parameter is held in Touch.
    held: bool,
}

impl<'a> PanTerm<'a> {
    /// The pan term of `param` on `t`, stored at `base`: its `lane` while the track reads
    /// automation, the lane has points and the control is not held in Touch, with its return from
    /// `ramps`; else the stored value.
    pub(crate) fn new(t: &'a Track, lane: Option<(&'a AutomationLane, Option<&'a [u32]>)>, param: &AutoParam, base: f32, ramps: &TouchRamps) -> Self {
        let held = touch::held(t, |p| p == param);
        match lane {
            Some((l, index)) if t.mixer.automation_mode.reads() && !l.points.is_empty() && !held => {
                PanTerm { lane: Some((&l.points, index)), base, ret: ramps.returning(touch::param_key(param)), held }
            }
            _ => PanTerm { lane: None, base, ret: None, held },
        }
    }

    /// A term holding `base` (a row no lane drives).
    pub(crate) fn fixed(base: f32) -> Self {
        PanTerm { lane: None, base, ret: None, held: false }
    }

    /// True while the parameter returns to its lane (decision 8).
    pub(crate) fn returning(&self) -> bool {
        self.ret.is_some()
    }

    /// The parameter's Touch state `offset` samples into the block.
    pub(crate) fn touch_at(&self, offset: usize) -> TouchAt {
        TouchAt::of(self.held, self.ret, offset)
    }

    /// The term under this snapshot with the parameter's Touch state held fixed at `at` (decision 7's
    /// detection): held there gives the static row, returning blends with that return.
    pub(crate) fn with_touch(self, at: TouchAt) -> Self {
        match at {
            TouchAt::Held => PanTerm { lane: None, ..self },
            at => PanTerm { ret: self.lane.and(at.ret()), ..self },
        }
    }

    /// The static pan value.
    pub(crate) fn base(&self) -> f32 {
        self.base
    }

    /// The row over the block of `frames` from `pos` (every sample at `pos` when `stopped`), with
    /// `law` giving the row for a pan position, `held` the row at the static value captured at the
    /// release of a running return (decision 8), and the hand ramp `ramp` (decision 7). `fixed` is the
    /// row when no lane drives it (the stage's matrix row), so the law is not called for it.
    pub(crate) fn run<F: Fn(f32) -> Row>(
        &self,
        law: F,
        pos: Samples,
        frames: usize,
        pace: impl Into<crate::pace::Pace>,
        held: Option<Row>,
        fixed: Option<Row>,
        ramp: RowRampRun,
    ) -> RowRun<'a, F> {
        // `H` is read only while a return runs.
        let held = if self.ret.is_some() { widen(&held.unwrap_or_else(|| law(self.base))) } else { [0.0; MAX_CHANNELS] };
        let pace = pace.into();
        let last = pace.at(pos, frames.saturating_sub(1));
        let fixed = match self.lane {
            None => Some(fixed.unwrap_or_else(|| law(self.base))),
            Some((points, index)) => {
                let term = Term::Lane { points, index, ret: self.ret, base: f64::from(self.base) };
                term.constant(pos, last).then(|| law(lane_at(points, pos)))
            }
        };
        RowRun {
            ramp,
            term: *self,
            law,
            held,
            fixed,
            cursor: self.lane.map_or_else(GainCursor::default, |(p, _)| GainCursor::seek(p, pos)),
            a: Samples::MIN,
            b: Samples::MIN,
            cin_a: [0.0; MAX_CHANNELS],
            cout_a: [0.0; MAX_CHANNELS],
            cin_b: [0.0; MAX_CHANNELS],
            cin_b32: [0.0; MAX_CHANNELS],
            pos,
            i: 0,
            pace,
            parked: !pace.unit(),
        }
    }
}

/// The lane's value at `at` as the law's `f32` pan position (decision 2's value, rounded once).
fn lane_at(points: &[AutomationPoint], at: Samples) -> f32 {
    GainCursor::seek(points, at).value(points, at, false).unwrap_or(0.0) as f32
}

fn widen(r: &Row) -> [f64; MAX_CHANNELS] {
    r.map(f64::from)
}

/// One row over one block, sample by sample.
pub(crate) struct RowRun<'a, F> {
    /// The hand ramp (decision 7).
    ramp: RowRampRun,
    term: PanTerm<'a>,
    law: F,
    /// `H`: the row at the static value (a held row; a return blends from it).
    held: [f64; MAX_CHANNELS],
    /// `Some(row)` when the row is one value over the whole block.
    fixed: Option<Row>,
    /// A cursor on the lane at the current sample.
    cursor: GainCursor,
    /// The current knot interval `[a, b)` and its knot values.
    a: Samples,
    b: Samples,
    cin_a: Row,
    cout_a: [f64; MAX_CHANNELS],
    cin_b: [f64; MAX_CHANNELS],
    cin_b32: Row,
    pos: Samples,
    i: usize,
    /// Stopped or following, every frame reads the lane where it is (the law at that position, no
    /// knot interpolation, which needs unit steps): [`Self::parked`].
    pace: crate::pace::Pace,
    /// Stopped or following (decided once per block).
    parked: bool,
}

impl<F: Fn(f32) -> Row> RowRun<'_, F> {
    /// Stopped (every frame at the block's start) or following (each frame at its musical place):
    /// each frame takes the law at its own position.
    fn parked(&self) -> bool {
        self.parked
    }

    /// `Some(row)` when the row is one value over the whole block (no hand ramp runs).
    pub(crate) fn constant(&self) -> Option<&Row> {
        self.fixed.as_ref().filter(|_| self.ramp.ramp.idle())
    }

    /// The row's unrounded target at sample `offset` of the block (at or after every sample this run
    /// has evaluated): the row at its knots there, blended while it returns. For decision 7's detection
    /// (a run of one sample) and for a block whose samples were not rendered one by one.
    pub(crate) fn target_at(&mut self, offset: usize) -> Row64 {
        let (Some((points, index)), None) = (self.term.lane, self.fixed) else {
            return widen(&self.fixed.unwrap_or([0.0; MAX_CHANNELS]));
        };
        let p = self.pace.at(self.pos, offset);
        if self.parked() {
            self.cin_a = (self.law)(lane_at(points, p));
            self.a = p;
        } else if p >= self.b || p < self.a {
            self.interval(points, index, p);
        }
        self.knot_target(p, offset)
    }

    /// The target at `p`, `offset` samples into the block, from the current knot interval.
    fn knot_target(&self, p: Samples, offset: usize) -> Row64 {
        let ret = self.term.ret;
        let mut out = [0.0; MAX_CHANNELS];
        if self.parked() || p == self.a {
            for (o, (&c, &h)) in out.iter_mut().zip(self.cin_a.iter().zip(&self.held)) {
                *o = touch::blend(h, f64::from(c), ret, offset);
            }
            return out;
        }
        let f = (p - self.a) as f64 / (self.b - self.a) as f64;
        for (o, ((&lo, &hi), &h)) in out.iter_mut().zip(self.cout_a.iter().zip(&self.cin_b).zip(&self.held)) {
            *o = touch::blend(h, lo + (hi - lo) * f, ret, offset);
        }
        out
    }

    /// The target at the block's last sample (of `frames`), as the hand state keeps it.
    pub(crate) fn end(&mut self, frames: usize) -> Row64 {
        let li = frames.saturating_sub(1);
        match (self.term.lane, self.fixed) {
            (Some(_), None) if self.i >= frames => {
                let p = self.pace.at(self.pos, li);
                self.knot_target(p, li)
            }
            _ => self.target_at(li),
        }
    }

    /// Moves to the knot interval holding `p` (`p` at or after the previous one).
    fn interval(&mut self, points: &[AutomationPoint], index: Option<&[u32]>, p: Samples) {
        let law = &self.law;
        let grid = p - p.rem_euclid(ANCHOR_GRID);
        self.cursor.advance(points, index, p);
        let q = self.cursor.piece(points, index, p);
        let prev = q.and_then(|q| q.prev);
        let next = q.and_then(|q| q.next);
        let a = prev.map_or(grid, |v| grid.max(v));
        let b = next.map_or(grid.saturating_add(ANCHOR_GRID), |v| v.min(grid.saturating_add(ANCHOR_GRID)));
        // The incoming and outgoing values at `a`: a group there holds its first and last values.
        let at_group = prev == Some(a);
        let (vin, vout) = if a == p {
            q.map_or((0.0, 0.0), |q| (q.value, q.outgoing))
        } else {
            // The first interval of a block, starting before it: one search.
            let qa = GainCursor::seek(points, a).piece(points, index, a);
            qa.map_or((0.0, 0.0), |q| (q.value, q.outgoing))
        };
        self.cin_a = if a == self.b { self.cin_b32 } else { law(vin as f32) };
        self.cout_a = if at_group && vout.to_bits() != vin.to_bits() { widen(&law(vout as f32)) } else { widen(&self.cin_a) };
        // The incoming value at `b` (a group's first value, or the lane between groups at a grid
        // knot): the cursor moved to `b` crosses at most the group at `p`.
        let mut c = self.cursor;
        c.advance(points, index, b);
        let vb = c.value(points, b, false).unwrap_or(0.0);
        self.cin_b32 = law(vb as f32);
        self.cin_b = widen(&self.cin_b32);
        self.a = a;
        self.b = b;
    }

    /// The row's coefficients at the next `n` samples of the block, each rounded once: `out[d][k]` is
    /// destination channel `d` at sample `k`, for the first `nd` channels.
    pub(crate) fn fill(&mut self, out: &mut [[f32; CHUNK]; MAX_CHANNELS], n: usize, nd: usize) {
        let nd = nd.min(MAX_CHANNELS);
        let (Some((points, index)), None) = (self.term.lane, self.fixed) else {
            let row = self.fixed.unwrap_or([0.0; MAX_CHANNELS]);
            let (i0, ramp) = (self.i, self.ramp);
            for ((o, c), &from) in out.iter_mut().zip(row).zip(&ramp.from).take(nd) {
                if ramp.ramp.idle() {
                    o.iter_mut().take(n).for_each(|x| *x = c);
                } else {
                    o.iter_mut().take(n).enumerate().for_each(|(k, x)| *x = smooth(from, f64::from(c), ramp.ramp.frac(i0 + k)) as f32);
                }
            }
            self.i += n;
            return;
        };
        let ret = self.term.ret;
        let ramp = self.ramp;
        let mut k = 0;
        while k < n {
            let i = self.i;
            let p = if self.parked { self.pace.at(self.pos, i) } else { self.pos.saturating_add(i as i64) };
            if self.parked() {
                // Every knot is the parked position: the row is its law there, blended while it
                // returns.
                if self.a != p {
                    self.cin_a = (self.law)(lane_at(points, p));
                    self.a = p;
                }
            } else if p >= self.b {
                self.interval(points, index, p);
            }
            if self.parked() || p == self.a {
                let f = ramp.ramp.frac(i);
                for ((o, (&c, &h)), &from) in out.iter_mut().zip(self.cin_a.iter().zip(&self.held)).zip(&ramp.from).take(nd) {
                    if let Some(x) = o.get_mut(k) {
                        *x = smooth(from, touch::blend(h, f64::from(c), ret, i), f) as f32;
                    }
                }
                self.i += 1;
                k += 1;
                continue;
            }
            // The samples of the interval from `p` in this chunk: each coefficient `lo + (hi - lo) · f`
            // with `f = (n - a) / (b - a)`, blended while a return runs.
            let run = usize::try_from(self.b.saturating_sub(p)).unwrap_or(usize::MAX).min(n - k);
            let span = (self.b - self.a) as f64;
            let from = p - self.a;
            // `(n - a) as f64` is `from + t`, an integer below 64, built as an exact `f64` sum so the
            // loop vectorizes; the division is the record's, per sample.
            let from = from as f64;
            let mut frac = [0.0f64; CHUNK];
            let frac = frac.get_mut(..run).unwrap_or_default();
            for (f, &t) in frac.iter_mut().zip(IOTA.iter()) {
                *f = (from + t) / span;
            }
            for (o, (((&lo, &hi), &h), &from)) in out.iter_mut().zip(self.cout_a.iter().zip(&self.cin_b).zip(&self.held).zip(&ramp.from)).take(nd) {
                let diff = hi - lo;
                let dst = o.get_mut(k..k + run).unwrap_or_default();
                match (ret, ramp.ramp.idle()) {
                    (None, true) => {
                        for (x, &f) in dst.iter_mut().zip(frac.iter()) {
                            *x = (lo + diff * f) as f32;
                        }
                    }
                    _ => {
                        for (t, (x, &f)) in dst.iter_mut().zip(frac.iter()).enumerate() {
                            *x = smooth(from, touch::blend(h, lo + diff * f, ret, i + t), ramp.ramp.frac(i + t)) as f32;
                        }
                    }
                }
            }
            self.i += run;
            k += run;
        }
    }
}
