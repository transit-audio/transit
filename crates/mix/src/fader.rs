//! The fader stage per sample (ADR 0058, slice G1): a strip's level and the master's are a pure
//! function of the session snapshot and the absolute timeline sample, so a block is only a loop bound.
//!
//! - **The level.** `D(n) = vol(n) + trimlane(n) + vca(n)`, summed in `f64` in that order, each term
//!   its ruling lane's value at `n` by the gain-lane evaluator (decision 2), with the Touch return
//!   blended per sample in `f64` (decision 8), or the static value widened (decision 4). The level is
//!   `db_to_gain_f64_unrounded(D(n), FADER_CAP_DB)`, the stage's gain `f32(level · gate)`, rounded
//!   once. The master has the Volume term alone and no gate (decision 12).
//! - **Anchored geometric stepping** (decision 17's fallback, which G1 lands with: the per-sample
//!   conversion missed the cost budget). Anchors are every group time of each ruling lane and every
//!   timeline multiple of 64. Over the interval from an anchor `a` to the next, where every term is
//!   one straight piece of its lane (a group at `a` whose first and last values differ breaks that),
//!   and `D` at the interval's two ends lies in (-144 dB, cap], the level is `y(a) = exp2(D(a) · C)`
//!   at the anchor (the per-sample value itself) and `y(n) = y(n - 1) · r` after it, `r = exp2(s · C)`
//!   with `s` the interval's slope in dB per sample. A block that starts inside an interval replays
//!   the chain from its anchor (at most 63 multiplies), so the level is a function of the snapshot and
//!   `n` alone at every block size. Any other interval, a sample with a Touch return running and a
//!   stopped transport are evaluated per sample. The result is within one `f32` step of the exact
//!   level, not promised bit-equal to the per-sample rule (decision 17).
//! - **Constant or moving** (decision 5). A stage is constant over a block when every term is: a
//!   static value, a held control, or a lane whose points bounding the segments the block touches
//!   (the last before it, those inside it, the first after it) hold bitwise-equal values, or the block
//!   lies wholly before its first or after its last group, with no Touch return running; stopped,
//!   every sample evaluates at the parked position, so only a running return moves. A constant stage
//!   computes its gain once; a moving one writes its per-sample level and gate into the strip's `f64`
//!   curves and forms each sample's gain from them.
//!   Both evaluate the same expression, so the constant path is a proven-equal shortcut: lane values
//!   are finite (`Session::sanitize`), and a segment between equal values gives that value at every
//!   sample (or `+0.0` for a `-0.0` dB pair, which converts to the same gain).
//! - **Applying a gain in place** ([`apply`]): a gain of exactly `0.0` writes `+0.0` whatever the
//!   input, exactly `1.0` leaves the input's bits untouched, anything else multiplies (a NaN result
//!   stays a NaN, its payload unspecified). The same rule on the constant and the moving path.
//! - **Traversal.** Each lane is found by its position in the plan's session, resolved once per plan
//!   ([`crate::compile::TrackGain`]); a cursor is placed with one binary search at each block's first
//!   sample (so a locate, a loop wrap or a stop needs nothing more) and walks forward, crossing each
//!   group of breakpoints sharing a time in one step through the lane's group index.
//!
//! Allocation-free; per sample at most one conversion per moving stage and one group crossing per lane;
//! on a stepped interval one conversion per anchor and one multiply per sample.

use super::*;
use crate::compile::{GainIndexes, LaneIx, TrackGain};
use transit_math::consts::DB_TO_LOG2_F64;
use transit_math::gain::{FADER_CAP_DB, MIN_DB, db_to_gain_f64_unrounded};
use transit_model::gain_lane::{GainCursor, GainPiece};
use transit_model::{AutomationLane, AutomationMode, AutomationPoint};

#[cfg(test)]
std::thread_local! {
    /// Test seam: the most steps one lane's cursor took for one sample on this thread (ADR 0058,
    /// decision 2's bounded traversal: at most one group crossing per sample).
    pub(crate) static MOST_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Test seam: evaluate every sample per sample, without the anchored stepping (the reference
    /// the stepping is compared with).
    pub(crate) static PER_SAMPLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Test seam: the samples whose level came from the stepping on this thread.
    pub(crate) static STEPPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The anchor grid of the stepping (decision 17): every timeline multiple of 64.
const ANCHOR_GRID: Samples = 64;

/// The stepping over one interval between anchors (decision 17): the level `y` at the current sample
/// and the ratio `r` per sample, up to the next anchor `end`; `stepped` false when the interval is
/// evaluated per sample.
#[derive(Clone, Copy)]
struct Chain {
    end: Samples,
    y: f64,
    r: f64,
    stepped: bool,
}

/// The in-place rule for one sample (ADR 0058, decision 5): `+0.0` for a gain of exactly 0, the
/// input's bits for exactly 1, else the product.
#[inline]
pub(crate) fn apply(x: f32, g: f32) -> f32 {
    if g == 0.0 {
        0.0
    } else if g == 1.0 {
        x
    } else {
        x * g
    }
}

/// [`apply`] with one gain over the first `frames` samples of every channel.
pub(crate) fn apply_constant(buf: &mut [Vec<f32>], frames: usize, g: f32) {
    if g == 1.0 {
        return;
    }
    for c in buf.iter_mut() {
        c.iter_mut().take(frames).for_each(|x| *x = apply(*x, g));
    }
}

/// One term of the fader's dB sum.
#[derive(Clone, Copy)]
enum Term<'a> {
    /// A static value (or a held control's static value), widened.
    Static(f64),
    /// A ruling lane, its group index, and its Touch return at the block's first sample with the
    /// static value it returns from.
    Lane { points: &'a [AutomationPoint], index: Option<&'a [u32]>, ret: Option<(u32, u32)>, base: f64 },
}

impl Term<'_> {
    /// True when the term gives one value at every sample of the block whose positions run from `p0`
    /// to `p1` (equal when stopped).
    fn constant(&self, p0: Samples, p1: Samples) -> bool {
        match *self {
            Term::Static(_) => true,
            Term::Lane { ret: Some(_), .. } => false,
            Term::Lane { points, .. } => {
                // The points that bound the segments the block touches: the last before it, those
                // inside it and the first after it. Before the first or after the last group that is
                // one point.
                let lo = points.partition_point(|p| p.at < p0).saturating_sub(1);
                let hi = points.partition_point(|p| p.at <= p1).saturating_add(1).min(points.len());
                let bound = points.get(lo..hi).unwrap_or_default();
                bound.first().is_none_or(|a| bound.iter().all(|b| b.value.to_bits() == a.value.to_bits()))
            }
        }
    }

    /// A cursor for this term placed at `at` (unused for a static term).
    fn seek(&self, at: Samples) -> GainCursor {
        match *self {
            Term::Static(_) => GainCursor::default(),
            Term::Lane { points, .. } => GainCursor::seek(points, at),
        }
    }

    /// The term's straight piece at `n` (a lane's; `None` for a static term), its cursor moved to `n`.
    fn piece(&self, cursor: &mut GainCursor, n: Samples) -> Option<GainPiece> {
        match *self {
            Term::Static(_) => None,
            Term::Lane { points, index, .. } => {
                let _steps = cursor.advance(points, index, n);
                #[cfg(test)]
                MOST_STEPS.with(|m| m.set(m.get().max(_steps)));
                cursor.piece(points, index, n)
            }
        }
    }

    /// The term's straight piece at `a`, earlier than its cursor: one binary search.
    fn piece_at(&self, a: Samples) -> Option<GainPiece> {
        match *self {
            Term::Static(_) => None,
            Term::Lane { points, index, .. } => GainCursor::seek(points, a).piece(points, index, a),
        }
    }

    /// The samples of the block from its first on during which this term's Touch return runs.
    fn returning_for(&self) -> usize {
        match *self {
            Term::Lane { ret: Some((left, _)), .. } => usize::try_from(left).unwrap_or(usize::MAX),
            _ => 0,
        }
    }

    /// The term's value at position `n`, `offset` samples into the block; `cursor` is at or before `n`.
    #[inline]
    fn value(&self, cursor: &mut GainCursor, n: Samples, offset: usize) -> f64 {
        match *self {
            Term::Static(v) => v,
            Term::Lane { points, index, ret, base } => {
                let _steps = cursor.advance(points, index, n);
                #[cfg(test)]
                MOST_STEPS.with(|m| m.set(m.get().max(_steps)));
                let lane = cursor.value(points, n, false).unwrap_or(base);
                touch::blend(base, lane, ret, offset)
            }
        }
    }
}

/// The lane of `t` that `ix` names, when it is the parameter `is` picks and has points; else the
/// first such lane found by searching (a table that does not cover the track: no group index).
fn lane_of<'a>(
    t: &'a Track,
    gains: &'a GainIndexes,
    ix: Option<Option<&LaneIx>>,
    is: impl Fn(&AutoParam) -> bool,
) -> Option<(&'a AutomationLane, Option<&'a [u32]>)> {
    match ix {
        Some(ix) => {
            let ix = ix?;
            let l = t.automation.get(ix.lane).filter(|l| is(&l.param) && !l.points.is_empty())?;
            Some((l, gains.index(ix)))
        }
        None => t.automation.iter().find(|l| is(&l.param)).filter(|l| !l.points.is_empty()).map(|l| (l, None)),
    }
}

/// The Volume term of `t` (a track's fader, a VCA's or the master's): its lane while the track reads
/// automation outside Write and the lane has points, else its static volume; a control held in Touch
/// gives the static value; `ramps` (its own strip's, `None` for a VCA read from a member) adds the
/// return.
fn volume_term<'a>(t: &'a Track, gains: &'a GainIndexes, entry: Option<&'a TrackGain>, ramps: Option<&TouchRamps>) -> Term<'a> {
    let base = f64::from(t.mixer.volume_db);
    if !t.mixer.automation_mode.reads() || t.mixer.automation_mode == AutomationMode::Write {
        return Term::Static(base);
    }
    let Some((lane, index)) = lane_of(t, gains, entry.map(|e| e.volume.as_ref()), |p| *p == AutoParam::Volume) else {
        return Term::Static(base);
    };
    if touch::held(t, |p| *p == AutoParam::Volume) {
        return Term::Static(base);
    }
    let ret = ramps.and_then(|r| r.returning(touch::param_key(&lane.param)));
    Term::Lane { points: &lane.points, index, ret, base }
}

/// The trim lane's term of `t` (an offset on top of the volume, read whatever the automation mode,
/// as before; 0 while held or without points).
fn trim_term<'a>(t: &'a Track, gains: &'a GainIndexes, entry: Option<&'a TrackGain>, ramps: &TouchRamps) -> Term<'a> {
    let Some((lane, index)) = lane_of(t, gains, entry.map(|e| e.trim.as_ref()), AutoParam::is_trim_lane) else {
        return Term::Static(0.0);
    };
    if touch::held(t, AutoParam::is_trim_lane) {
        return Term::Static(0.0);
    }
    Term::Lane { points: &lane.points, index, ret: ramps.returning(touch::param_key(&lane.param)), base: 0.0 }
}

/// A level stage's terms and gate for one block, and what it needs to evaluate them.
pub(crate) struct Level<'a> {
    terms: [Term<'a>; 3],
    gate: f64,
}

/// The gain over a block, as [`Level::render`] hands it out.
pub(crate) enum Gain<'b> {
    /// One gain for every sample of the block.
    Constant(f32),
    /// Per-sample curves for the samples from `start`: the gain at `k` is `f32(level[k] · gate[k])`.
    Moving { start: usize, level: &'b [f64], gate: &'b [f64] },
}

impl Gain<'_> {
    /// Applies the gain in place to `buf` ([`apply`]); `frames` is the block's length.
    pub(crate) fn apply_in_place(&self, buf: &mut [Vec<f32>], frames: usize) {
        match *self {
            Gain::Constant(g) => apply_constant(buf, frames, g),
            Gain::Moving { start, level, gate } => {
                for c in buf.iter_mut() {
                    let Some(xs) = c.get_mut(start..) else { continue };
                    for ((x, h), m) in xs.iter_mut().zip(level).zip(gate) {
                        *x = apply(*x, (h * m) as f32);
                    }
                }
            }
        }
    }

    /// Writes `apply(src, g)` into `dst` channel by channel (the master's write into the main mix).
    pub(crate) fn apply_into(&self, src: &[Vec<f32>], dst: &mut [Vec<f32>], frames: usize) {
        for (d, s) in dst.iter_mut().zip(src.iter()) {
            match *self {
                Gain::Constant(g) => {
                    for (d, x) in d.iter_mut().zip(s.iter()).take(frames) {
                        *d = apply(*x, g);
                    }
                }
                Gain::Moving { start, level, gate } => {
                    let (Some(d), Some(s)) = (d.get_mut(start..), s.get(start..)) else { continue };
                    for (((d, x), h), m) in d.iter_mut().zip(s).zip(level).zip(gate) {
                        *d = apply(*x, (h * m) as f32);
                    }
                }
            }
        }
    }
}

impl<'a> Level<'a> {
    /// A track's fader stage (decision 4): its Volume term with its own return, its trim lane, its
    /// VCA's Volume term (the VCA's hold respected, no return ramp); `muted` closes the gate.
    pub(crate) fn track(s: &'a Session, t: &'a Track, gains: &'a GainIndexes, track: usize, ramps: &TouchRamps, muted: bool) -> Self {
        let entry = gains.track(track);
        let vca = match entry {
            Some(e) => e.vca.and_then(|i| s.tracks.get(i)),
            None => t.mixer.vca.and_then(|vid| s.tracks.iter().find(|x| x.id.0 == vid && x.kind == TrackKind::Vca)),
        };
        let vca_term = vca.map_or(Term::Static(0.0), |v| {
            let ve = entry.and_then(|e| e.vca).and_then(|i| gains.track(i));
            volume_term(v, gains, ve, None)
        });
        Level { terms: [volume_term(t, gains, entry, Some(ramps)), trim_term(t, gains, entry, ramps), vca_term], gate: if muted { 0.0 } else { 1.0 } }
    }

    /// The master's level stage (decision 12): its Volume term with its own return, no gate.
    pub(crate) fn master(t: &'a Track, gains: &'a GainIndexes, track: usize, ramps: &TouchRamps) -> Self {
        Level { terms: [volume_term(t, gains, gains.track(track), Some(ramps)), Term::Static(0.0), Term::Static(0.0)], gate: 1.0 }
    }

    /// `D(n)` (decision 4), summed in `f64` in the terms' order.
    #[inline]
    fn db(&self, cursors: &mut [GainCursor; 3], n: Samples, offset: usize) -> f64 {
        let [a, b, c] = &self.terms;
        let [ca, cb, cc] = cursors;
        (a.value(ca, n, offset) + b.value(cb, n, offset)) + c.value(cc, n, offset)
    }

    /// The stepping over the interval holding `n` (decision 17), at `n`: the interval runs from the
    /// latest anchor at or before `n` to the next one; the chain is replayed from that anchor.
    fn chain(&self, cursors: &mut [GainCursor; 3], n: Samples) -> Chain {
        let grid = n - n.rem_euclid(ANCHOR_GRID);
        let (mut a, mut end) = (grid, grid.saturating_add(ANCHOR_GRID));
        let mut pieces = [None; 3];
        for ((t, c), p) in self.terms.iter().zip(cursors.iter_mut()).zip(pieces.iter_mut()) {
            *p = t.piece(c, n);
            if let Some(q) = p {
                a = q.prev.map_or(a, |v| a.max(v));
                end = q.next.map_or(end, |v| end.min(v));
            }
        }
        if a < n {
            // No lane has a group in (a, n]: each term is on the same piece at `a` as at `n`.
            for (t, p) in self.terms.iter().zip(pieces.iter_mut()) {
                *p = t.piece_at(a);
            }
        }
        let mut straight = true;
        let mut d = [0.0f64; 3];
        let mut s = [0.0f64; 3];
        for ((t, p), (d, s)) in self.terms.iter().zip(&pieces).zip(d.iter_mut().zip(s.iter_mut())) {
            match (*t, p) {
                (Term::Static(v), _) => *d = v,
                (Term::Lane { .. }, Some(q)) => {
                    straight &= q.value.to_bits() == q.outgoing.to_bits();
                    *d = q.value;
                    *s = q.slope;
                }
                (Term::Lane { base, .. }, None) => *d = base,
            }
        }
        let [d0, d1, d2] = d;
        let [s0, s1, s2] = s;
        let (da, slope) = ((d0 + d1) + d2, (s0 + s1) + s2);
        let de = da + slope * ((end - 1 - a) as f64);
        let floor = f64::from(MIN_DB);
        if !(straight && da > floor && de > floor && da <= FADER_CAP_DB && de <= FADER_CAP_DB) {
            return Chain { end, y: 0.0, r: 1.0, stepped: false };
        }
        let r = transit_math::f64::exp2(slope * DB_TO_LOG2_F64);
        let mut y = db_to_gain_f64_unrounded(da, FADER_CAP_DB);
        for _ in a..n {
            y *= r;
        }
        Chain { end, y, r, stepped: true }
    }

    /// Hands `out` the stage's gain over the block of `frames` at `pos` (every sample at `pos` when
    /// `stopped`): once, when the stage is constant over the block; else in chunks of the curves'
    /// length, with the per-sample level and gate written into `level` and `gate`.
    pub(crate) fn render(&self, pos: Samples, frames: usize, stopped: bool, level: &mut [f64], gate: &mut [f64], mut out: impl FnMut(Gain<'_>)) {
        let at = |i: usize| if stopped { pos } else { pos.saturating_add(i as i64) };
        let last = at(frames.saturating_sub(1));
        let mut cursors = [self.terms[0].seek(pos), self.terms[1].seek(pos), self.terms[2].seek(pos)];
        if self.gate == 0.0 || self.terms.iter().all(|t| t.constant(pos, last)) {
            let h = db_to_gain_f64_unrounded(self.db(&mut cursors, pos, 0), FADER_CAP_DB);
            return out(Gain::Constant((h * self.gate) as f32));
        }
        // Chunks of the curves' length: the values do not depend on where a chunk starts.
        let mut stack = ([0.0f64; 64], [0.0f64; 64]);
        let (level, gate) = if level.is_empty() || gate.is_empty() { (&mut stack.0[..], &mut stack.1[..]) } else { (level, gate) };
        let chunk = level.len().min(gate.len());
        // Per sample while a Touch return runs (it starts at the block's first sample) and when
        // stopped; else the stepping where an interval allows it.
        #[cfg(test)]
        let stopped = stopped || PER_SAMPLE.with(std::cell::Cell::get);
        let exact_until = if stopped { frames } else { self.terms.iter().map(Term::returning_for).max().unwrap_or(0) };
        let mut chain = Chain { end: Samples::MIN, y: 0.0, r: 1.0, stepped: false };
        let mut start = 0;
        while start < frames {
            let n = chunk.min(frames - start);
            for (k, (h, m)) in level.iter_mut().zip(gate.iter_mut()).take(n).enumerate() {
                let i = start + k;
                let p = at(i);
                if !stopped {
                    if p >= chain.end {
                        chain = self.chain(&mut cursors, p);
                    } else {
                        chain.y *= chain.r;
                    }
                }
                *h = if chain.stepped && i >= exact_until {
                    #[cfg(test)]
                    STEPPED.with(|c| c.set(c.get() + 1));
                    chain.y
                } else {
                    db_to_gain_f64_unrounded(self.db(&mut cursors, p, i), FADER_CAP_DB)
                };
                *m = self.gate;
            }
            out(Gain::Moving { start, level: level.get(..n).unwrap_or_default(), gate: gate.get(..n).unwrap_or_default() });
            start += n;
        }
    }
}
