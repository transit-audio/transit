//! Delay compensation's delay lines and the edge taps that read them (F05), moved out of the
//! crate root as they were.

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
    }

    /// Appends one block. A line that was idle is zeroed first, so no stale audio comes back.
    pub(crate) fn write(&mut self, src: &[Vec<f32>], frames: usize) {
        let size = self.ring();
        if size == 0 || frames > size {
            return;
        }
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
}

impl EdgeTap {
    /// This block's read for target delay `d` on `line` (written this block): (from, to, done).
    pub(crate) fn step(&mut self, d: usize, pre: bool, line: &DelayLine, frames: usize) -> (usize, usize, usize) {
        let d = d.min(line.len);
        if !self.init || self.pre != pre || line.fresh || !line.live {
            *self = EdgeTap { eff: d, from: d, left: 0, pre, init: true };
        }
        if self.left == 0 && d != self.eff && (d < self.eff || line.written >= d.saturating_add(frames)) {
            self.from = self.eff;
            self.eff = d;
            self.left = XFADE;
        }
        let r = (self.from, self.eff, XFADE - self.left.min(XFADE));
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
