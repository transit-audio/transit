//! A send's level per sample (ADR 0058, decision 11, and its amendment of 2026-12-08): send `i`'s
//! SendLevel lane while it rules (with the Touch return blended per sample), else its stored level,
//! converted with the +12 dB cap. One term: no trim lane or VCA adds to a send level.
//!
//! The level steps by the fader's anchored chain (decision 17, the amendment's section 2): anchors are
//! every group time of the lane and every timeline multiple of 64; an interval is stepped only when
//! (a) the lane is one straight piece over it, (b) the lane's values at its first and last samples, as
//! the per-sample rule computes them, are both above -144 dB and at most +12 dB, (c) no Touch return
//! of the send level runs, (d) the transport plays, and (e) the piece's two point values are at most
//! 2^20 dB in magnitude. Every other sample takes the per-sample conversion, and so does every sample
//! while a hand ramp of the level runs (decision 7, slice G4). The chain is replayed from its anchor
//! at each block's first sample, so the level is a function of the snapshot, the send and the sample
//! alone.

use super::*;
use crate::hand::{RampRun, TouchAt};

#[cfg(test)]
std::thread_local! {
    /// Test seam: evaluate every send level per sample, without the stepping (the reference the send
    /// stepping is compared with; the fader's own stepping is unaffected).
    pub(crate) static SEND_PER_SAMPLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Test seam: the samples whose send level came from the stepping on this thread.
    pub(crate) static SEND_STEPPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Test seam: the most multiplies one replay from an anchor took on this thread.
    pub(crate) static MOST_REPLAY: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Send `i`'s level term for one block (decision 11), and whether its control is held in Touch.
#[derive(Clone, Copy)]
pub(crate) struct SendLevel<'a> {
    term: Term<'a>,
    held: bool,
}

impl<'a> SendLevel<'a> {
    /// Send `i` of `t` stored at `base` dB: its SendLevel `lane` (with its group index) while the
    /// track reads automation, the lane has points and the control is not held in Touch, with its
    /// return from `ramps`; else the stored level.
    pub(crate) fn new(t: &'a Track, lane: Option<(&'a AutomationLane, Option<&'a [u32]>)>, i: usize, base: f32, ramps: &TouchRamps) -> Self {
        let base = f64::from(base);
        let param = AutoParam::SendLevel(u8::try_from(i).unwrap_or(u8::MAX));
        let held = touch::held(t, |p| *p == param);
        let term = match lane {
            Some((l, index)) if t.mixer.automation_mode.reads() && !l.points.is_empty() && !held => {
                Term::Lane { points: &l.points, index, ret: ramps.returning(touch::param_key(&param)), base }
            }
            _ => Term::Static(base),
        };
        SendLevel { term, held }
    }

    /// The level's Touch state `offset` samples into the block (the hand state's first term).
    pub(crate) fn touch_at(&self, offset: usize) -> [TouchAt; 2] {
        [self.term.touch_at(self.held, offset), TouchAt::Read]
    }

    /// The level under this snapshot with its Touch state held fixed at `at` (decision 7's detection).
    pub(crate) fn with_touch(self, at: [TouchAt; 2]) -> Self {
        SendLevel { term: self.term.with_touch(at[0]), held: self.held }
    }

    /// The unrounded level at position `n`, `offset` samples into the block: per sample when `exact`,
    /// else by the stepping where the interval allows it, as [`LevelRun::next`] decides there.
    pub(crate) fn target_at(&self, n: Samples, offset: usize, exact: bool) -> f64 {
        #[cfg(test)]
        let exact = exact || PER_SAMPLE.with(std::cell::Cell::get) || SEND_PER_SAMPLE.with(std::cell::Cell::get);
        let mut cursor = self.term.seek(n);
        if !exact {
            let c = chain(&self.term, &mut cursor, n);
            if c.stepped {
                return c.y;
            }
        }
        db_to_gain_f64_unrounded(self.term.value(&mut cursor, n, offset), FADER_CAP_DB)
    }

    /// The level over the block of `frames` from `pos` (every sample at `pos` when `stopped`), smoothed
    /// by the hand ramp `ramp` (decision 7).
    pub(crate) fn run(&self, pos: Samples, frames: usize, pace: impl Into<crate::pace::Pace>, ramp: RampRun) -> LevelRun<'a> {
        let pace = pace.into();
        // Following: per sample, each frame at its musical place (the stepping needs unit steps).
        let stopped = !pace.unit();
        let last = pace.at(pos, frames.saturating_sub(1));
        let mut cursor = self.term.seek(pos);
        let fixed =
            (ramp.ramp.idle() && self.term.constant(pos, last)).then(|| db_to_gain_f64_unrounded(self.term.value(&mut cursor, pos, 0), FADER_CAP_DB));
        #[cfg(test)]
        let exact = stopped || PER_SAMPLE.with(std::cell::Cell::get) || SEND_PER_SAMPLE.with(std::cell::Cell::get);
        #[cfg(not(test))]
        let exact = stopped;
        LevelRun {
            level: *self,
            cursor,
            chain: Chain { end: Samples::MIN, y: 0.0, r: 1.0, stepped: false },
            fixed,
            pos,
            i: 0,
            pace,
            unit: !stopped,
            exact,
            exact_until: self.term.returning_for().max(ramp.ramp.running_for()),
            ramp,
            end: (0.0, true),
        }
    }
}

/// A send's level over one block, sample by sample (`f64`, unrounded).
pub(crate) struct LevelRun<'a> {
    level: SendLevel<'a>,
    cursor: GainCursor,
    chain: Chain,
    fixed: Option<f64>,
    pos: Samples,
    i: usize,
    pace: crate::pace::Pace,
    /// One session sample a frame (decided once per block).
    unit: bool,
    /// No stepping: stopped or following (or the per-sample test seam).
    exact: bool,
    /// The samples from the block's first during which a Touch return or a hand ramp runs.
    exact_until: usize,
    /// The hand ramp (decision 7).
    ramp: RampRun,
    /// The target at the last sample produced, and whether it was evaluated per sample.
    end: (f64, bool),
}

impl LevelRun<'_> {
    /// `Some(level)` when the level is one value over the whole block.
    pub(crate) fn constant(&self) -> Option<f64> {
        self.fixed
    }

    /// The levels at the next `out.len()` samples of the block, in order.
    pub(crate) fn fill(&mut self, out: &mut [f64]) {
        if let Some(v) = self.fixed {
            out.fill(v);
            return;
        }
        let mut k = 0;
        while let Some(o) = out.get_mut(k) {
            *o = self.next();
            k += 1;
            // The rest of a stepped interval: one multiply per sample (what `next` does there; no hand
            // ramp runs on it, so the level is the target).
            if self.chain.stepped && !self.exact && self.i > self.exact_until {
                let p = self.pos.saturating_add((self.i - 1) as i64);
                let left = usize::try_from(self.chain.end.saturating_sub(p).saturating_sub(1)).unwrap_or(0);
                let rest = out.get_mut(k..).unwrap_or_default();
                let run = left.min(rest.len());
                for o in rest.iter_mut().take(run) {
                    self.chain.y *= self.chain.r;
                    *o = self.chain.y;
                }
                if run > 0 {
                    self.end = (self.chain.y, false);
                }
                #[cfg(test)]
                SEND_STEPPED.with(|c| c.set(c.get() + run));
                self.i += run;
                k += run;
            }
        }
    }

    /// The level at the next sample of the block.
    #[inline]
    pub(crate) fn next(&mut self) -> f64 {
        if let Some(v) = self.fixed {
            return v;
        }
        let i = self.i;
        self.i += 1;
        let p = if self.unit { self.pos.saturating_add(i as i64) } else { self.pace.at(self.pos, i) };
        let term = self.level.term;
        if !self.exact {
            if p >= self.chain.end {
                self.chain = chain(&term, &mut self.cursor, p);
            } else {
                self.chain.y *= self.chain.r;
            }
        }
        let stepped = self.chain.stepped && !self.exact && i >= self.exact_until;
        let t = if stepped {
            #[cfg(test)]
            SEND_STEPPED.with(|c| c.set(c.get() + 1));
            self.chain.y
        } else {
            db_to_gain_f64_unrounded(term.value(&mut self.cursor, p, i), FADER_CAP_DB)
        };
        self.end = (t, self.exact || i < self.exact_until);
        self.ramp.at(i, t)
    }

    /// The unrounded target at the block's last sample (of `frames`) and whether it was evaluated per
    /// sample there, as the hand state keeps it: what the run produced, or, for a block it did not
    /// render sample by sample, evaluated there.
    pub(crate) fn end(&self, frames: usize) -> (f64, bool) {
        if let Some(v) = self.fixed {
            return (v, self.exact);
        }
        if self.i >= frames {
            return self.end;
        }
        let li = frames.saturating_sub(1);
        let p = self.pace.at(self.pos, li);
        let exact = self.exact || li < self.exact_until;
        (self.level.target_at(p, li, exact), exact)
    }
}

/// The stepping over the interval holding `n` for a one-term level (the amendment's section 2), at
/// `n`: the interval runs from the latest anchor at or before `n` to the next; the chain is replayed
/// from that anchor.
fn chain(term: &Term<'_>, cursor: &mut GainCursor, n: Samples) -> Chain {
    let grid = n - n.rem_euclid(ANCHOR_GRID);
    let (mut a, mut end) = (grid, grid.saturating_add(ANCHOR_GRID));
    let off = |end| Chain { end, y: 0.0, r: 1.0, stepped: false };
    let Term::Lane { points, index, base, .. } = *term else { return off(end) };
    let Some(mut q) = term.piece(cursor, n) else { return off(end) };
    a = q.prev.map_or(a, |v| a.max(v));
    end = q.next.map_or(end, |v| end.min(v));
    if a < n {
        // No group in (a, n]: the lane is on the same piece at `a` as at `n`.
        match term.piece_at(a) {
            Some(p) => q = p,
            None => return off(end),
        }
    }
    // (a) one straight piece: a group at `a` whose first and last values differ is not.
    // (e) the numerical bound: with both point values at most B = 2^20 dB in magnitude, the chain
    // stays within (16B + 288)·2^-53 dB of the per-sample value, about 1.9e-9 dB (the amendment's
    // section 3), so both round to one of the two `f32` values bracketing the exact gain.
    if q.value.to_bits() != q.outgoing.to_bits() || q.from.abs() > STEPPING_BOUND_DB || q.to.abs() > STEPPING_BOUND_DB {
        return off(end);
    }
    // (b) every sample in (-144 dB, +12 dB]: on a straight piece the evaluator's value is monotone in
    // `n` (each operation rounded once with one operand varying), so its values at the interval's
    // first and last samples bound every sample with no margin. First the piece's own ends, which hold
    // every value of the piece, then, when those do not clear, the two exact values (G1's rule).
    let clear = |lo: f64, hi: f64| lo > f64::from(MIN_DB) && hi <= FADER_CAP_DB;
    let z = q.from + (q.to - q.from);
    if !clear(q.from.min(z), q.from.max(z)) {
        let last = end - 1;
        // The cursor is at `n <= last` with no group in (n, last]: a copy moved to `last` crosses at
        // most the group at `n`.
        let mut c = *cursor;
        c.advance(points, index, last);
        let e = c.value(points, last, false).unwrap_or(base);
        if !clear(q.value.min(e), q.value.max(e)) {
            return off(end);
        }
    }
    let r = transit_math::f64::exp2(q.slope * DB_TO_LOG2_F64);
    let mut y = db_to_gain_f64_unrounded(q.value, FADER_CAP_DB);
    for _ in a..n {
        y *= r;
    }
    #[cfg(test)]
    MOST_REPLAY.with(|m| m.set(m.get().max(usize::try_from(n - a).unwrap_or(usize::MAX))));
    Chain { end, y, r, stepped: true }
}
