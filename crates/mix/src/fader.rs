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
//!   and every sample's `D` provably lies in (-144 dB, cap] (decided from each term's per-sample
//!   values at the interval's first and last samples, see [`Level::chain`]), and each ruling lane's
//!   piece endpoints are at most 2^20 dB in magnitude, the level is `y(a) = exp2(D(a) · C)`
//!   at the anchor (the per-sample value itself) and `y(n) = y(n - 1) · r` after it, `r = exp2(s · C)`
//!   with `s` the interval's slope in dB per sample. A block that starts inside an interval replays
//!   the chain from its anchor (at most 63 multiplies), so the level is a function of the snapshot and
//!   `n` alone at every block size. Any other interval, a sample with a Touch return running and a
//!   stopped transport are evaluated per sample. Under that endpoint bound the stepped result is
//!   within one `f32` step of the exact level computed from decision 2's `f64` lane values, not
//!   promised bit-equal to the per-sample rule (decision 17).
//! - **Constant or moving** (decision 5). A stage is constant over a block when every term is: a
//!   static value, a held control, or a lane whose points bounding the segments the block touches
//!   (the last before it, the first and last of each group inside it, the first after it; a group's
//!   inner points are never read) hold bitwise-equal values, or the block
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
//! - **Hand ramps** (decision 7, slice G4): a stage whose target a new snapshot changed glides to it
//!   ([`crate::hand`]); the smoothed level `H` multiplies the gate, so a level ramp never stretches a
//!   mute. While a ramp runs the target is evaluated per sample, as during a Touch return.
//!
//! - **Read position** (amendment 2026-12-10, #614): a track's fader stage takes the timeline sample
//!   `n` as its read position, the source position `Δ_f` samples of render ordinal behind
//!   ([`crate::read_pos`]), so its lanes act on the audio they were drawn against behind a latent
//!   chain. A piece boundary inside a block is a new start for the lanes, as a block start is.
//!
//! Allocation-free; per sample at most one conversion per moving stage and one group crossing per lane;
//! on a stepped interval one conversion per anchor and one multiply per sample.

use super::*;
use crate::compile::{GainIndexes, LaneIx, TrackGain};
use crate::hand::{RampRun, TouchAt};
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
    /// Test seam: the breakpoints the constant-or-moving decision read on this thread.
    pub(crate) static CONSTANT_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The anchor grid of the stepping (decision 17): every timeline multiple of 64.
const ANCHOR_GRID: Samples = 64;

/// Largest lane piece endpoint magnitude eligible for stepping (ADR 0058 amendment, condition (e)).
const STEPPING_BOUND_DB: f64 = 1_048_576.0; // B = 2^20 dB.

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

/// The index of the last point of the group whose first point is `i` (points sorted by time): one
/// lookup through the lane's group index, checked against the points (an index changes cost, never
/// values), else one binary search.
fn group_last(points: &[AutomationPoint], index: Option<&[u32]>, i: usize) -> usize {
    let Some(at) = points.get(i).map(|p| p.at) else { return i };
    let ends_group = |l: usize| points.get(l).is_some_and(|p| p.at == at) && points.get(l + 1).is_none_or(|p| p.at != at);
    match index.and_then(|ix| ix.get(i)).and_then(|&l| usize::try_from(l).ok()) {
        Some(l) if l >= i && ends_group(l) => l,
        _ => points.partition_point(|p| p.at <= at).saturating_sub(1).max(i),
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
            Term::Lane { points, index, .. } => {
                // The values that bound the segments the block touches: the last point before it
                // (the outgoing value of the group there), the first and last point of each group
                // inside it, and the first point after it (the incoming value there). A group's
                // inner points are never read by the evaluator, so they are skipped: the work is
                // at most 2G + 2 value reads for G groups inside the block, whatever a group's
                // size. Before the first or after the last group that is one point.
                let first_in = points.partition_point(|p| p.at < p0);
                let after = points.partition_point(|p| p.at <= p1);
                let read = |i: usize| {
                    #[cfg(test)]
                    CONSTANT_READS.with(|c| c.set(c.get() + 1));
                    points.get(i).map(|p| p.value.to_bits())
                };
                let Some(v) = read(first_in.saturating_sub(1)) else { return true };
                if after < points.len() && read(after) != Some(v) {
                    return false;
                }
                let mut i = first_in;
                while i < after {
                    let last = group_last(points, index, i);
                    if read(i) != Some(v) || read(last) != Some(v) {
                        return false;
                    }
                    i = last + 1;
                }
                true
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

    /// The term's Touch state `offset` samples into the block, `held` saying whether its control is
    /// held (a static term that is not held reads no lane).
    fn touch_at(&self, held: bool, offset: usize) -> TouchAt {
        match *self {
            Term::Lane { ret, .. } => TouchAt::of(held, ret, offset),
            Term::Static(_) => TouchAt::of(held, None, offset),
        }
    }

    /// The term with a Touch state held fixed (decision 7's detection): a lane term held then gives its
    /// static value, returning blends with that return, reading takes the lane as it is.
    fn with_touch(self, at: TouchAt) -> Self {
        match (self, at) {
            (Term::Lane { base, .. }, TouchAt::Held) => Term::Static(base),
            (Term::Lane { points, index, base, .. }, at) => Term::Lane { points, index, ret: at.ret(), base },
            (t, _) => t,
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
    volume_term_held(t, gains, entry, ramps, touch::held(t, |p| *p == AutoParam::Volume), None)
}

/// [`volume_term`] with its hold given (`held`), and the held value a relative grab applies
/// (`grabbed`, [`grabbed`]) in place of the static volume.
fn volume_term_held<'a>(
    t: &'a Track,
    gains: &'a GainIndexes,
    entry: Option<&'a TrackGain>,
    ramps: Option<&TouchRamps>,
    held: bool,
    grabbed: Option<f64>,
) -> Term<'a> {
    let base = f64::from(t.mixer.volume_db);
    if !t.mixer.automation_mode.reads() || t.mixer.automation_mode == AutomationMode::Write {
        return Term::Static(base);
    }
    let Some((lane, index)) = lane_of(t, gains, entry.map(|e| e.volume.as_ref()), |p| *p == AutoParam::Volume) else {
        return Term::Static(grabbed.filter(|_| held).unwrap_or(base));
    };
    if held {
        return Term::Static(grabbed.unwrap_or(base));
    }
    let ret = ramps.and_then(|r| r.returning(touch::param_key(&lane.param)));
    Term::Lane { points: &lane.points, index, ret, base }
}

/// A relative grab's state on a strip (ADR 0058 P.8 and P.11, the grab rule): the gesture it took
/// its origin for, that origin (the Volume in force at the fader stage where the grab took effect,
/// in dB), and where: the block's first render ordinal and the stage's read position there.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct GrabState {
    pub(crate) id: u64,
    pub(crate) origin: f64,
    pub(crate) ordinal: i64,
    pub(crate) at: Samples,
}

/// The Volume `t`'s fader stage applies while a relative grab holds it (ADR 0058 P.8 and P.11):
/// `None` without a grab (Touch holds the static volume, as before). A grab not seen before takes
/// its origin at this block's first sample, from the Volume in force there (the lane at the
/// stage's read position `x0`, blended with a Touch return the grab caught, never the held
/// value), and the grab applies
/// the user's displacement from it: origin plus `volume_db` less the value the control showed
/// when the gesture began. A displacement of 0 changes nothing at the stage. Only Touch holds the
/// value at the stage; in Latch the origin is taken and reported for the written points.
pub(crate) fn grabbed(
    t: &Track,
    gains: &GainIndexes,
    entry: Option<&TrackGain>,
    ramps: &TouchRamps,
    x0: Samples,
    ordinal: i64,
    st: &mut GrabState,
) -> Option<f64> {
    use AutomationMode as M;
    // The grab takes effect where the stage takes the control over: in Touch where it holds it, in
    // Latch where the pass first writes it.
    let takes = match t.mixer.automation_mode {
        M::Touch => touch::held(t, |p| *p == AutoParam::Volume),
        M::Latch | M::TouchLatch => t.mixer.writing.contains(&AutoParam::Volume),
        _ => false,
    };
    let Some(g) = t.mixer.grab.filter(|_| takes) else {
        st.id = 0;
        return None;
    };
    if st.id != g.id {
        // What the stage applied before this snapshot: the lane at the read position, blended
        // with the value it returned from when a Touch re-grab caught the return (review rounds 2
        // and 3, R2-2: the return slot keeps that value); with no lane, the static volume before the grab,
        // which is what the control showed. This snapshot's own static volume already carries the
        // first drag frame (review of the integration, B1), so it is never the origin.
        let term = volume_term_held(t, gains, entry, Some(ramps), false, None);
        let origin = match term {
            Term::Static(_) => f64::from(g.shown_db),
            Term::Lane { points, index, .. } => {
                // A Touch re-grab inside the return ramp: the return's own blend, from the value
                // the return blended from (the slot owns it; never the shown value, which the
                // interface takes from the lane at the heard playhead: review round 3).
                let (ret, base) = ramps.regrabbed(touch::param_key(&AutoParam::Volume)).map_or((None, 0.0), |(r, from)| (Some(r), from));
                let term = Term::Lane { points, index, ret, base };
                let mut c = term.seek(x0);
                term.value(&mut c, x0, 0)
            }
        };
        *st = GrabState { id: g.id, origin, ordinal, at: x0 };
    }
    Some(st.origin + f64::from(t.mixer.volume_db - g.shown_db))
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
#[derive(Clone, Copy)]
pub(crate) struct Level<'a> {
    terms: [Term<'a>; 3],
    /// Whether the Volume and the trim lane controls are held in Touch (the terms that can return).
    held: [bool; 2],
    gate: crate::gate::GateRun<'a>,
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
    /// VCA's Volume term (the VCA's hold respected, no return ramp), times the strip's `gate`
    /// (decision 6).
    pub(crate) fn track(
        s: &'a Session,
        t: &'a Track,
        gains: &'a GainIndexes,
        track: usize,
        ramps: &TouchRamps,
        gate: crate::gate::GateRun<'a>,
        grabbed: Option<f64>,
    ) -> Self {
        let entry = gains.track(track);
        let vca = match entry {
            Some(e) => e.vca.and_then(|i| s.tracks.get(i)),
            None => t.mixer.vca.and_then(|vid| s.tracks.iter().find(|x| x.id.0 == vid && x.kind == TrackKind::Vca)),
        };
        let vca_term = vca.map_or(Term::Static(0.0), |v| {
            let ve = entry.and_then(|e| e.vca).and_then(|i| gains.track(i));
            volume_term(v, gains, ve, None)
        });
        let held = [touch::held(t, |p| *p == AutoParam::Volume), touch::held(t, AutoParam::is_trim_lane)];
        Level { terms: [volume_term_held(t, gains, entry, Some(ramps), held[0], grabbed), trim_term(t, gains, entry, ramps), vca_term], held, gate }
    }

    /// The master's level stage (decision 12): its Volume term with its own return, no gate.
    pub(crate) fn master(t: &'a Track, gains: &'a GainIndexes, track: usize, ramps: &TouchRamps) -> Self {
        Level {
            terms: [volume_term(t, gains, gains.track(track), Some(ramps)), Term::Static(0.0), Term::Static(0.0)],
            held: [touch::held(t, |p| *p == AutoParam::Volume), false],
            gate: crate::gate::GateRun::fixed(1.0),
        }
    }

    /// The Touch states `offset` samples into the block of the terms that can return (the VCA's term
    /// returns on its own strip, not here).
    pub(crate) fn touch_at(&self, offset: usize) -> [TouchAt; 2] {
        let [a, b, _] = &self.terms;
        [a.touch_at(self.held[0], offset), b.touch_at(self.held[1], offset)]
    }

    /// The stage under this snapshot with its terms' Touch states held fixed at `at` (decision 7's
    /// detection: a term held there and released now gives its static value).
    pub(crate) fn with_touch(mut self, at: [TouchAt; 2]) -> Self {
        for (t, a) in self.terms.iter_mut().zip(at) {
            *t = t.with_touch(a);
        }
        self
    }

    /// The stage's unrounded target at position `n`, `offset` samples into the block: per sample when
    /// `exact`, else by the stepping where the interval allows it, as [`Self::render`] decides there.
    pub(crate) fn target_at(&self, n: Samples, offset: usize, exact: bool) -> f64 {
        #[cfg(test)]
        let exact = exact || PER_SAMPLE.with(std::cell::Cell::get);
        let mut cursors = [self.terms[0].seek(n), self.terms[1].seek(n), self.terms[2].seek(n)];
        if !exact {
            let c = self.chain(&mut cursors, n);
            if c.stepped {
                return c.y;
            }
        }
        db_to_gain_f64_unrounded(self.db(&mut cursors, n, offset), FADER_CAP_DB)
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
        // Eligibility (decision 17: no sample of a stepped interval may be at or below the floor or
        // above the cap, where the per-sample rule gives `+0.0` or the cap and the chain would not).
        // Proof: on a straight interval every sample n in [a, end - 1] lies on one piece of each
        // lane, whose value the evaluator computes as `u + (w - u) * ((n - p) / (q - p))` (at a
        // group sample `a`, the group's first value, which straightness makes its last, `u`: the
        // same formula at `n = p`); each operation is rounded once with one operand varying with n,
        // so a term is monotone in n. `D(n)` is `(t0 + t1) + t2`, and rounded addition is
        // non-decreasing in each operand, so with `lo_i <= t_i(n) <= hi_i` on the interval,
        // `(lo0 + lo1) + lo2 <= D(n) <= (hi0 + hi1) + hi2` at every sample, summed in that order.
        // Two such bounds, the first cheap: the piece's own ends ([`GainPiece::from`] and
        // `from + (to - from)`, between which every value of the piece lies); when those do not
        // clear the floor and the cap, the term's values at `a` and `end - 1` as the per-sample
        // rule computes them (its extremes over the interval, by the monotonicity). The second is
        // exact and decides the interval (tight when the terms move the same way); the first only
        // accepts what the second would, as its bounds hold the second's.
        // Condition (e): every ruling lane's `from` and `to` must have magnitude <= B = 2^20 dB.
        // With epsilon = 2^-53, the three-term sum's dB error is at most (68B + 288)epsilon,
        // about 7.9e-9 dB, or 9.12e-10 relative gain error, below 2^-30. Chain arithmetic adds
        // below 2^-45 relative, still inside the 2^-26 bracketing budget: rounded once to f32,
        // within one step of the exact gain from decision 2's f64 values (amendment section 8).
        // Static volume/VCA values are sanitized to [-144, 12] dB; static trim is zero, so they
        // need no check. This adds at most two magnitude comparisons per lane per anchor interval
        // (at most six total); a breakpoint can make an interval shorter than the 64-sample grid.
        let clear = |b: &[(f64, f64); 3]| {
            let [(l0, h0), (l1, h1), (l2, h2)] = *b;
            (l0 + l1) + l2 > f64::from(MIN_DB) && (h0 + h1) + h2 <= FADER_CAP_DB
        };
        let mut straight = true;
        let mut bounded = true;
        let mut d = [0.0f64; 3];
        let mut s = [0.0f64; 3];
        let mut bounds = [(0.0f64, 0.0f64); 3];
        for (((t, p), b), (d, s)) in self.terms.iter().zip(&pieces).zip(bounds.iter_mut()).zip(d.iter_mut().zip(s.iter_mut())) {
            match (*t, p) {
                (Term::Static(v), _) => (*d, *b) = (v, (v, v)),
                (Term::Lane { .. }, Some(q)) => {
                    straight &= q.value.to_bits() == q.outgoing.to_bits();
                    bounded &= q.from.abs() <= STEPPING_BOUND_DB && q.to.abs() <= STEPPING_BOUND_DB;
                    let z = q.from + (q.to - q.from);
                    (*d, *s, *b) = (q.value, q.slope, (q.from.min(z), q.from.max(z)));
                }
                (Term::Lane { base, .. }, None) => (*d, *b) = (base, (base, base)),
            }
        }
        if !straight || !bounded {
            return Chain { end, y: 0.0, r: 1.0, stepped: false };
        }
        if !clear(&bounds) {
            let last = end - 1;
            for (((t, c), b), &d) in self.terms.iter().zip(cursors.iter()).zip(bounds.iter_mut()).zip(&d) {
                if let Term::Lane { points, index, base, .. } = *t {
                    // The cursor is at `n <= last` with no group in (n, last]: a copy moved to
                    // `last` crosses at most the group at `n`.
                    let mut c = *c;
                    c.advance(points, index, last);
                    let e = c.value(points, last, false).unwrap_or(base);
                    *b = (d.min(e), d.max(e));
                }
            }
            if !clear(&bounds) {
                return Chain { end, y: 0.0, r: 1.0, stepped: false };
            }
        }
        let [d0, d1, d2] = d;
        let [s0, s1, s2] = s;
        let (da, slope) = ((d0 + d1) + d2, (s0 + s1) + s2);
        let r = transit_math::f64::exp2(slope * DB_TO_LOG2_F64);
        let mut y = db_to_gain_f64_unrounded(da, FADER_CAP_DB);
        for _ in a..n {
            y *= r;
        }
        Chain { end, y, r, stepped: true }
    }

    /// Hands `out` the stage's gain over the block of `frames` read at `reads` (the stage's read
    /// positions, #614 P.4: every sample at the parked position when stopped), the level smoothed by
    /// the hand ramp `ramp` (decision 7): once, when the stage is constant over the block; else in
    /// chunks of the curves' length, with the per-sample level and gate written into `level` and
    /// `gate`. Returns the unrounded target at the block's last sample and whether the per-sample
    /// rule was forced there (stopped, a Touch return or a hand ramp running), a function of the live
    /// state alone, not of the partition: the hand state keeps it, and detection evaluates the
    /// target at that sample the same way. A piece boundary inside the block (P.6) is a new start
    /// for the lanes: the cursors are placed again, the stepping is replayed from its anchor and the
    /// lane gate counts its window again at the new read position.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render(
        &mut self,
        reads: crate::read_pos::Reads<'_>,
        frames: usize,
        ramp: RampRun,
        level: &mut [f64],
        gate: &mut [f64],
        mut out: impl FnMut(Gain<'_>),
    ) -> (f64, bool) {
        // While following (`reads.following()`), each frame reads the lanes at its musical place, per
        // sample (the stepping multiplies once per session sample, so it holds only at one sample a
        // frame).
        let following = reads.following();
        let stopped = reads.stopped() || following;
        let (pos, mut seg_end) = reads.segment(0, frames);
        let straight = seg_end >= frames;
        let li = frames.saturating_sub(1);
        let last = reads.at(li);
        let mut cursors = [self.terms[0].seek(pos), self.terms[1].seek(pos), self.terms[2].seek(pos)];
        let fixed = self.gate.constant();
        let level_fixed = straight && ramp.ramp.idle() && fixed != Some(0.0) && self.terms.iter().all(|t| t.constant(pos, last));
        if fixed.is_some() && level_fixed {
            let h = db_to_gain_f64_unrounded(self.db(&mut cursors, pos, 0), FADER_CAP_DB);
            out(Gain::Constant((h * fixed.unwrap_or(0.0)) as f32));
            return (h, stopped);
        }
        if fixed == Some(0.0) {
            // The gate is closed throughout, so the gain is 0 whatever the level; the hand state still
            // keeps the level's target at the block's last sample, evaluated as the per-sample loop
            // below would evaluate it there (per sample while a Touch return or a hand ramp runs, or
            // stopped; else the stepping where the interval allows it), so the state does not depend
            // on whether the block's partition left the gate closed for the whole block.
            out(Gain::Constant(0.0));
            let returning = self.terms.iter().map(Term::returning_for).max().unwrap_or(0);
            let forced = stopped || li < returning.max(ramp.ramp.running_for());
            return (self.target_at(last, li, forced), forced);
        }
        if level_fixed {
            // A constant level under a moving gate: the level once, the gate per sample (decision 5's
            // constant level gives the same value at every sample).
            let h = db_to_gain_f64_unrounded(self.db(&mut cursors, pos, 0), FADER_CAP_DB);
            let mut stack = ([0.0f64; 64], [0.0f64; 64]);
            let (level, gate) = if level.is_empty() || gate.is_empty() { (&mut stack.0[..], &mut stack.1[..]) } else { (level, gate) };
            let chunk = level.len().min(gate.len());
            let mut start = 0;
            while start < frames {
                let n = chunk.min(frames - start);
                let (l, g) = (level.get_mut(..n).unwrap_or_default(), gate.get_mut(..n).unwrap_or_default());
                l.fill(h);
                g.iter_mut().for_each(|m| *m = self.gate.next());
                out(Gain::Moving { start, level: l, gate: g });
                start += n;
            }
            return (h, stopped);
        }
        // Chunks of the curves' length: the values do not depend on where a chunk starts.
        let mut stack = ([0.0f64; 64], [0.0f64; 64]);
        let (level, gate) = if level.is_empty() || gate.is_empty() { (&mut stack.0[..], &mut stack.1[..]) } else { (level, gate) };
        let chunk = level.len().min(gate.len());
        // Per sample while a Touch return or a hand ramp runs (each starts at the block's first sample)
        // and when stopped; else the stepping where an interval allows it.
        #[cfg(test)]
        let stopped = stopped || PER_SAMPLE.with(std::cell::Cell::get);
        let exact_until = if stopped { frames } else { self.terms.iter().map(Term::returning_for).max().unwrap_or(0).max(ramp.ramp.running_for()) };
        let mut chain = Chain { end: Samples::MIN, y: 0.0, r: 1.0, stepped: false };
        let mut end = (0.0, true);
        let mut start = 0;
        // The read position of the current piece's first sample in the block, and that sample.
        let (mut seg_x, mut seg_i) = (pos, 0usize);
        while start < frames {
            let n = chunk.min(frames - start);
            for (k, (h, m)) in level.iter_mut().zip(gate.iter_mut()).take(n).enumerate() {
                let i = start + k;
                if i >= seg_end {
                    // A piece boundary (P.6): the lanes start again at the new read position.
                    let (x, e) = reads.segment(i, frames);
                    (seg_x, seg_i, seg_end) = (x, i, e);
                    cursors = [self.terms[0].seek(x), self.terms[1].seek(x), self.terms[2].seek(x)];
                    chain = Chain { end: Samples::MIN, y: 0.0, r: 1.0, stepped: false };
                    self.gate.seek(x);
                }
                // The parked position when stopped (the test seam's per-sample rule does not move it).
                let parked = reads.stopped();
                let p = if parked {
                    pos
                } else if following {
                    reads.at(i)
                } else {
                    seg_x.saturating_add((i - seg_i) as i64)
                };
                if !stopped {
                    if p >= chain.end {
                        chain = self.chain(&mut cursors, p);
                    } else {
                        chain.y *= chain.r;
                    }
                }
                let stepped = chain.stepped && i >= exact_until;
                let t = if stepped {
                    #[cfg(test)]
                    STEPPED.with(|c| c.set(c.get() + 1));
                    chain.y
                } else {
                    db_to_gain_f64_unrounded(self.db(&mut cursors, p, i), FADER_CAP_DB)
                };
                end = (t, i < exact_until);
                *h = ramp.at(i, t);
                *m = self.gate.next();
            }
            out(Gain::Moving { start, level: level.get(..n).unwrap_or_default(), gate: gate.get(..n).unwrap_or_default() });
            start += n;
        }
        end
    }
}

/// A resolved mixer lane of a track beyond the fader's (ADR 0058 G2).
#[derive(Clone, Copy)]
pub(crate) enum MixerLane {
    Mute,
    Pan(usize),
    SendLevel(usize),
    SendPan(usize),
    SendMute(usize),
}

/// The lane `which` of the track `t` at `track` in the plan's session, when it has points, with its
/// group index; a table that does not cover the track finds the lane by searching (no index).
pub(crate) fn mixer_lane<'a>(
    t: &'a Track,
    gains: &'a GainIndexes,
    track: usize,
    which: MixerLane,
) -> Option<(&'a AutomationLane, Option<&'a [u32]>)> {
    let entry = gains.track(track);
    let byte = |i: usize| u8::try_from(i).unwrap_or(u8::MAX);
    let (ix, param) = match which {
        MixerLane::Mute => (entry.map(|e| e.mute.as_ref()), AutoParam::Mute),
        MixerLane::Pan(i) => (entry.map(|e| e.pan.get(i).and_then(Option::as_ref)), AutoParam::Pan(byte(i))),
        MixerLane::SendLevel(i) => (entry.map(|e| e.sends.get(i).and_then(|x| x.level.as_ref())), AutoParam::SendLevel(byte(i))),
        MixerLane::SendPan(i) => (entry.map(|e| e.sends.get(i).and_then(|x| x.pan.as_ref())), AutoParam::SendPan(byte(i))),
        MixerLane::SendMute(i) => (entry.map(|e| e.sends.get(i).and_then(|x| x.mute.as_ref())), AutoParam::SendMute(byte(i))),
    };
    lane_of(t, gains, ix, |p| *p == param)
}

pub(crate) mod pan;
pub(crate) mod send;
