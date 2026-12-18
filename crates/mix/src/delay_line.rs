//! Delay compensation's delay lines and the edge taps that read them (F05). Each observes itself
//! per sub-block for the heard position (ADR 0072 definition 4 (a) and (b), [`crate::heard`]): it
//! compares what it does now with what it stored itself, and stores the sub-block number.

use super::*;

/// A multichannel multi-tap delay line: a strip writes each block once, and every edge it feeds
/// (its output, each send) reads it back at its own delay. The ring holds one block more than the
/// longest delay, so a tap of up to `len` samples reads the block just written.
#[derive(Default)]
pub(crate) struct DelayLine {
    pub(crate) bufs: Vec<Vec<f32>>,
    /// Next write position in the ring.
    pub(crate) idx: usize,
    /// Longest delay a tap can read.
    pub(crate) len: usize,
    /// A stand-in in a strip shell, whose live line moves in with the strip state.
    pub(crate) placeholder: bool,
    /// The ring holds the strip's recent blocks: it was written every block since it was zeroed.
    pub(crate) live: bool,
    /// Samples of continuous history the ring holds (at most its length).
    pub(crate) written: usize,
    /// The line started this block (it was idle): its taps start at their delay, from silence.
    pub(crate) fresh: bool,
    /// The sub-block the line last advanced in (0: never; ADR 0072 definition 4 (b)).
    pub(crate) sub: u64,
    /// The last write resumed a line that kept its samples through sub-blocks in which it was
    /// neither written nor idled (a strip skipped for a gap): its retained samples are older than
    /// any delay it holds says, so the heard record's error is unknown (ADR 0072 rule 2.3, L4).
    pub(crate) gap: bool,
}

/// Samples over which an edge crossfades from its old delay to a new one.
pub(crate) const XFADE: usize = 256;

impl DelayLine {
    /// A stand-in in a strip shell whose live lines move in with the strip state.
    pub(crate) fn placeholder() -> Self {
        DelayLine { placeholder: true, ..DelayLine::default() }
    }

    pub(crate) fn is_placeholder(&self) -> bool {
        self.placeholder && self.bufs.is_empty()
    }

    /// A delay line serving delays up to `cap` samples, in blocks up to `block`. Its storage is
    /// sized off the audio thread and never resized; a longer delay is clamped to `cap`.
    pub(crate) fn with_capacity(ch: usize, cap: usize, block: usize) -> Self {
        DelayLine { bufs: vec![vec![0.0; cap.saturating_add(block)]; ch], len: cap, ..DelayLine::default() }
    }

    pub(crate) fn ring(&self) -> usize {
        self.bufs.first().map_or(0, Vec::len)
    }

    /// Audio side: whether the line holds a delay of `need`. Never allocates: a longer delay is
    /// read clamped to the line's capacity, and the delay asked for is returned (else 0) so the
    /// shortfall can be reported and the line grown by the next plan.
    pub(crate) fn fit(&self, need: usize) -> usize {
        let need = need.min(MAX_LATENCY);
        if need > self.len { need } else { 0 }
    }

    /// Takes over `old`'s history (its most recent samples, in order), so the delay continues
    /// across a replacement. Copies only; allocates nothing.
    pub(crate) fn take_history(&mut self, old: &DelayLine) {
        let (size, osize) = (self.ring(), old.ring());
        let n = old.written.min(osize).min(size);
        for (c, ring) in self.bufs.iter_mut().enumerate() {
            ring.fill(0.0);
            let Some(src) = old.bufs.get(c).filter(|_| osize > 0) else { continue };
            for k in 0..n {
                if let (Some(d), Some(x)) = (ring.get_mut(size - n + k), src.get((old.idx + osize - n + k) % osize)) {
                    *d = *x;
                }
            }
        }
        self.idx = 0;
        self.written = n;
        self.live = old.live && n > 0;
        self.fresh = false;
        // A new line: its first advance is a change (no identity is carried across plans).
        self.sub = 0;
    }

    /// Appends one block in sub-block `sub`. A line that was idle is zeroed first, so no stale
    /// audio comes back. True when the line advances for the first time or after a sub-block in
    /// which it did not (ADR 0072 definition 4 (b)): one compare and one store.
    #[must_use]
    pub(crate) fn write(&mut self, src: &[Vec<f32>], frames: usize, sub: u64) -> bool {
        let size = self.ring();
        if size == 0 || frames > size {
            return false;
        }
        let resumed = self.sub.wrapping_add(1) != sub;
        self.gap = resumed && self.live && self.sub != 0;
        self.sub = sub;
        self.fresh = !self.live;
        if !self.live {
            self.clear();
            self.idx = 0;
            self.written = 0;
            self.live = true;
        }
        let start = self.idx;
        for (ring, ch) in self.bufs.iter_mut().zip(src.iter()) {
            let mut i = start;
            for x in ch.iter().take(frames) {
                if let Some(r) = ring.get_mut(i) {
                    *r = *x;
                }
                i += 1;
                if i >= size {
                    i = 0;
                }
            }
        }
        self.idx = (start + frames) % size;
        self.written = self.written.saturating_add(frames).min(size);
        resumed
    }

    /// Nothing reads this block delayed: the line is not written, and is zeroed before it is next.
    pub(crate) fn idle(&mut self) {
        self.live = false;
    }

    /// The block just written, `from` samples late and crossfading to `to` samples late (each
    /// clamped to the line's longest delay), `done` samples into the crossfade (`from == to`: a
    /// plain read), into `dst` (each channel resized to `frames`, within its capacity).
    pub(crate) fn read_x(&self, from: usize, to: usize, done: usize, dst: &mut [Vec<f32>], frames: usize) {
        let size = self.ring();
        let (a, b) = (from.min(self.len), to.min(self.len));
        let base = |d: usize| if size == 0 { 0 } else { (self.idx + 2 * size - (frames % size) - (d % size)) % size };
        let (sa, sb) = (base(a), base(b));
        for (c, out) in dst.iter_mut().enumerate() {
            out.clear();
            out.resize(frames.min(out.capacity()), 0.0);
            let Some(ring) = self.bufs.get(c).filter(|_| self.live && size > 0) else { continue };
            for (i, x) in out.iter_mut().enumerate() {
                let va = ring.get((sa + i) % size).copied().unwrap_or(0.0);
                *x = if a == b {
                    va
                } else {
                    let vb = ring.get((sb + i) % size).copied().unwrap_or(0.0);
                    let g = ((done + i) as f32 / XFADE as f32).min(1.0);
                    va + (vb - va) * g
                };
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        self.bufs.iter_mut().for_each(|b| b.fill(0.0));
        self.written = 0;
    }
}

/// One edge's read of its strip's delay line (F05): the delay it plays now and, while it moves to
/// a new one, the crossfade. A longer delay waits until the line holds the history it needs (a
/// delay jump never reads silence the line never held); a shorter one starts at once.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct EdgeTap {
    pub(crate) eff: usize,
    pub(crate) from: usize,
    pub(crate) left: usize,
    pub(crate) pre: bool,
    pub(crate) init: bool,
    /// The sub-block the tap last stepped in (0: never; ADR 0072 definition 4 (a)).
    pub(crate) sub: u64,
}

/// What one step of an edge's tap executed (#614 design a.6, the edge term): the read it returned,
/// `(from, to, done)`, taken inside [`EdgeTap::step`] before the final crossfade block resets the
/// tap, with the delay asked for and how the tap came to read it. Observation only: the render
/// reads `(from, to, done)` exactly as before.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Read {
    pub(crate) from: usize,
    pub(crate) to: usize,
    /// Samples into the crossfade (`XFADE`: none in progress).
    pub(crate) done: usize,
    /// The delay asked for, clamped to the line: `to` differs while a longer delay waits for history.
    pub(crate) want: usize,
    /// The delay asked for was beyond the line's capacity.
    pub(crate) clamped: bool,
    /// The tap's first step (it had never stepped): a birth, not a movement.
    pub(crate) first: bool,
    /// The tap had stepped before, but not in the sub-block before this one.
    pub(crate) resumed: bool,
    /// The tap had stepped before and started again at its delay: its line was idle or turned
    /// fresh, or it switched lines.
    pub(crate) restarted: bool,
    /// It switched between the pre- and the post-fader line.
    pub(crate) switched: bool,
}

impl EdgeTap {
    /// This sub-block's read for target delay `d` on `line` (written this sub-block, `sub`):
    /// (from, to, done) and how it was reached ([`Read`]). Sets `changed` when the tap reads at a
    /// delay other than the one it last read at, reads clamped (`d` beyond the line's capacity),
    /// switches between the pre- and the post-fader line, steps for the first time, or steps after
    /// a sub-block in which it did not (ADR 0072 definition 4 (a)).
    pub(crate) fn step(&mut self, d: usize, pre: bool, line: &DelayLine, frames: usize, sub: u64, changed: &mut bool) -> Read {
        let clamped = d > line.len;
        let d = d.min(line.len);
        let (was, was_pre, resumed) = (self.eff, self.pre, !self.init || self.sub.wrapping_add(1) != sub);
        let first = !self.init;
        let restarted = self.init && (self.pre != pre || line.fresh || !line.live);
        if !self.init || self.pre != pre || line.fresh || !line.live {
            *self = EdgeTap { eff: d, from: d, left: 0, pre, init: true, sub };
        }
        self.sub = sub;
        if self.left == 0 && d != self.eff && (d < self.eff || line.written >= d.saturating_add(frames)) {
            self.from = self.eff;
            self.eff = d;
            self.left = XFADE;
        }
        *changed |= clamped || resumed || was_pre != pre || was != self.eff;
        let r = Read {
            from: self.from,
            to: self.eff,
            done: XFADE - self.left.min(XFADE),
            want: d,
            clamped,
            first,
            resumed: resumed && !first,
            restarted,
            switched: !first && was_pre != pre,
        };
        self.left = self.left.saturating_sub(frames);
        if self.left == 0 {
            self.from = self.eff;
        }
        r
    }

    /// The longest delay this edge may still read (its current and crossfade-from delays).
    pub(crate) fn holds(&self) -> usize {
        if self.init { self.eff.max(self.from) } else { 0 }
    }
}
