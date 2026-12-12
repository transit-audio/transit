//! The latency-compensated read position (ADR 0058, amendment 2026-12-10, #614, sections P.4 and
//! P.5): where on the timeline a stage reads its lanes so that automation acts on the audio it was
//! drawn against.
//!
//! - **The render ordinal `k`.** A mix-wide count of rendered samples while playing, advanced by the
//!   mix once per rendered sample (never by a strip, so a strip that is skipped, inactive or held by
//!   a worker loses no count), kept across plan adoption, reset to 0 at Stop and panic, and 0 at the
//!   start of an offline render.
//! - **The source position `s(k)`** is where the material rendered at ordinal `k` was read: the render
//!   position. It is kept as **pieces** `(k0, x0)`, `s(k) = x0 + (k - k0)` from `k0` up to the next
//!   piece, one pushed at each **jump**: a block whose first position is not the previous block's
//!   last plus one (Start, Locate, a loop wrap, End). Jumps fall on block boundaries. At most
//!   [`PIECES`] are kept; the next push drops the oldest, and a read before the oldest piece extends
//!   it backward (limit L6).
//! - **A stage's read position** at ordinal `k` is `s(k - Δ)`, `Δ` the latency applied before the
//!   stage this block. With no jump in the last `Δ` samples it is `pos - Δ`; across a loop wrap or a
//!   Locate it is the position the audio in the stage came from. Stopped, every sample reads the
//!   parked position with no offset.
//!
//! **Per strip** (P.4, P.7, with ADR 0066 T2): a strip's source position is the render position
//! plus its continuation offset. The mix keeps the render positions' pieces once; each strip keeps
//! a [`Source`]: when its offset changed (by render ordinal) and, on a ticks-timebase strip, the
//! ordinal of its last tempo re-anchor, before which its reads extend the re-anchored piece
//! backward (P.7: the history cleared at a re-anchor). So a samples-timebase strip's source
//! position runs on through a re-anchor (the render position jumps and its offset takes the jump
//! back), and a ticks-timebase strip reads under the new map from the re-anchor on.
//!
//! Fixed storage (no allocation); a lookup walks at most [`PIECES`] pieces, once per block and stage
//! and once per piece boundary inside a block.

use super::*;

/// The pieces a history keeps (P.4).
pub(crate) const PIECES: usize = 64;

#[cfg(test)]
std::thread_local! {
    /// Test seam: the fader stage reads at the render position, as before #614 (the base's reads,
    /// for the in-process comparison of P.14.2).
    pub(crate) static PLAIN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// One piece: from ordinal `k0` on, the source position is `x0 + (k - k0)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Piece {
    pub(crate) k0: i64,
    pub(crate) x0: Samples,
}

/// The render ordinal and the source positions' pieces (see the module docs).
#[derive(Clone, Copy, Debug)]
pub(crate) struct History {
    /// A ring of the kept pieces, oldest at `head`, in increasing `k0`.
    pieces: [Piece; PIECES],
    head: usize,
    len: usize,
    /// The ordinal of the next rendered sample.
    next_k: i64,
    /// The source position continuous play reaches next (`None`: the next playing block is a jump).
    expect: Option<Samples>,
    /// Changes with every push and clear, so a copy (a render worker's) knows when to refresh.
    version: u64,
}

impl Default for History {
    fn default() -> Self {
        History::EMPTY
    }
}

/// A history with no piece: reads fall back to the block's render position.
pub(crate) static EMPTY: History = History::EMPTY;

impl History {
    pub(crate) const EMPTY: History = History { pieces: [Piece { k0: 0, x0: 0 }; PIECES], head: 0, len: 0, next_k: 0, expect: None, version: 0 };

    /// The mix starts a block of `frames` at render position `pos`: while `playing`, a jump pushes a
    /// piece and the ordinal advances by the block. Returns the ordinal of the block's first sample.
    pub(crate) fn begin(&mut self, pos: Samples, frames: usize, playing: bool) -> i64 {
        let k = self.next_k;
        if !playing || frames == 0 {
            return k;
        }
        if self.len == 0 || self.expect != Some(pos) {
            self.push(Piece { k0: k, x0: pos });
        }
        let n = i64::try_from(frames).unwrap_or(i64::MAX);
        self.expect = Some(pos.saturating_add(n));
        self.next_k = k.saturating_add(n);
        k
    }

    /// Stop and panic: no piece, the ordinal back to 0.
    pub(crate) fn clear(&mut self) {
        let version = self.version.wrapping_add(1);
        *self = History { version, ..History::EMPTY };
    }

    /// The version of the pieces (see [`History::version`]'s field).
    pub(crate) fn version(&self) -> u64 {
        self.version
    }

    fn push(&mut self, p: Piece) {
        self.version = self.version.wrapping_add(1);
        // Two jumps with no sample between: the later one is the piece.
        if let Some(last) = self.len.checked_sub(1).map(|j| self.slot(j))
            && self.pieces[last].k0 == p.k0
        {
            self.pieces[last] = p;
            return;
        }
        if self.len == PIECES {
            self.head = (self.head + 1) % PIECES;
            self.len -= 1;
        }
        let at = self.slot(self.len);
        self.pieces[at] = p;
        self.len += 1;
    }

    fn slot(&self, j: usize) -> usize {
        (self.head + j) % PIECES
    }

    fn piece(&self, j: usize) -> Option<Piece> {
        (j < self.len).then(|| self.pieces[self.slot(j)])
    }

    /// The piece in force at ordinal `k` (the newest at or before it; the oldest, extended backward,
    /// before every piece) and the ordinal where the next piece starts.
    fn at(&self, k: i64) -> Option<(Piece, Option<i64>)> {
        let j = (0..self.len).rev().find(|&j| self.piece(j).is_some_and(|p| p.k0 <= k)).unwrap_or(0);
        let p = self.piece(j)?;
        Some((p, self.piece(j + 1).map(|q| q.k0)))
    }

    /// The pieces in order, oldest first (tests).
    #[cfg(test)]
    pub(crate) fn pieces(&self) -> impl Iterator<Item = Piece> + '_ {
        (0..self.len).filter_map(|j| self.piece(j))
    }
}

/// The offset changes a strip keeps (P.4's per-strip part).
pub(crate) const SHIFTS: usize = 8;

/// A strip's part of its source positions (see the module docs): its continuation offset by render
/// ordinal, the last [`SHIFTS`] changes kept (an older read takes the offset before the oldest
/// kept: limit L6's kind), and the floor a ticks-timebase strip's tempo re-anchor sets. Fixed
/// storage in the strip (160 bytes), moved with its continuation at plan adoption, cleared at Stop
/// and panic.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Source {
    /// `(k0, offset)`: the offset from ordinal `k0` on; a ring, oldest at `head`.
    changes: [(i64, Samples); SHIFTS],
    head: u8,
    len: u8,
    /// The offset before the oldest kept change.
    base: Samples,
    /// The offset noted last.
    last: Samples,
    /// Before this ordinal the reads extend the piece at it backward (`i64::MIN`: none).
    floor: i64,
    /// A tempo re-anchor of a ticks-timebase strip waits for the next block's ordinal.
    floor_due: bool,
}

impl Default for Source {
    fn default() -> Self {
        Source::NONE
    }
}

impl Source {
    pub(crate) const NONE: Source = Source { changes: [(0, 0); SHIFTS], head: 0, len: 0, base: 0, last: 0, floor: i64::MIN, floor_due: false };

    /// The strip renders a playing block from ordinal `k` with continuation offset `offset`.
    pub(crate) fn note(&mut self, k: i64, offset: Samples) {
        // The ordinal began again (a Stop this strip was not reset at): nothing kept is of this run.
        let newest = usize::from(self.len).checked_sub(1).map_or(i64::MIN, |j| self.change(j).0);
        if k < newest.max(self.floor) {
            let due = self.floor_due;
            *self = Source { floor_due: due, ..Source::NONE };
        }
        if std::mem::replace(&mut self.floor_due, false) {
            self.floor = k;
        }
        if offset == self.last {
            return;
        }
        self.last = offset;
        let n = usize::from(self.len);
        if let Some(j) = n.checked_sub(1).map(|j| (usize::from(self.head) + j) % SHIFTS)
            && self.changes[j].0 == k
        {
            self.changes[j].1 = offset;
            return;
        }
        if n == SHIFTS {
            self.base = self.changes[usize::from(self.head)].1;
            self.head = u8::try_from((usize::from(self.head) + 1) % SHIFTS).unwrap_or(0);
            self.len -= 1;
        }
        let at = (usize::from(self.head) + usize::from(self.len)) % SHIFTS;
        self.changes[at] = (k, offset);
        self.len += 1;
    }

    /// A tempo re-anchor of a ticks-timebase strip (P.7): from the next block its earlier reads
    /// extend the re-anchored piece backward.
    pub(crate) fn re_anchored(&mut self) {
        self.floor_due = true;
    }

    /// Stop and panic: nothing kept.
    pub(crate) fn clear(&mut self) {
        *self = Source::NONE;
    }

    /// The offset noted last (the block's).
    pub(crate) fn offset(&self) -> Samples {
        self.last
    }

    fn change(&self, j: usize) -> (i64, Samples) {
        self.changes[(usize::from(self.head) + j) % SHIFTS]
    }

    /// The offset at ordinal `k`.
    fn offset_at(&self, k: i64) -> Samples {
        (0..usize::from(self.len)).rev().map(|j| self.change(j)).find(|c| c.0 <= k).map_or(self.base, |c| c.1)
    }

    /// The first ordinal after `k` at which the offset changes.
    fn next_change(&self, k: i64) -> Option<i64> {
        (0..usize::from(self.len)).map(|j| self.change(j).0).find(|&k0| k0 > k)
    }
}

/// A stage's read positions over one block (P.4): the source position `Δ` samples of ordinal ago,
/// sample by sample.
#[derive(Clone, Copy)]
pub(crate) struct Reads<'a> {
    history: &'a History,
    /// The ordinal of the block's first sample less the stage's offset.
    k: i64,
    /// The block's first render position and its ordinal: the one piece read while the history is
    /// empty (a rig rendering a strip without the mix).
    pos: Samples,
    k_block: i64,
    stopped: bool,
    /// The strip's part of its source positions (its offsets by ordinal, its re-anchor floor).
    source: Source,
}

impl<'a> Reads<'a> {
    /// The reads of a stage `delta` samples behind its source in the block whose first sample is at
    /// render position `pos` and ordinal `k_block` (`stopped`: every sample at `pos`).
    pub(crate) fn new(history: &'a History, k_block: i64, pos: Samples, delta: usize, stopped: bool) -> Self {
        let delta = i64::try_from(delta).unwrap_or(i64::MAX);
        Reads { history, k: k_block.saturating_sub(delta), pos, k_block, stopped, source: Source::NONE }
    }

    /// The same reads of a strip's source positions (`pos` is already its material position).
    pub(crate) fn of(self, source: Source) -> Self {
        Reads { source, ..self }
    }

    /// The reads of a stage with no offset outside any history: the render position, as before #614.
    pub(crate) fn plain(pos: Samples, stopped: bool) -> Reads<'static> {
        Reads { history: &EMPTY, k: 0, pos, k_block: 0, stopped, source: Source::NONE }
    }

    /// True when every sample reads the parked position.
    pub(crate) fn stopped(&self) -> bool {
        self.stopped
    }

    /// The read position at sample `i` of the block, and the first sample after `i` at which a new
    /// piece starts (`frames` when none does inside the block).
    pub(crate) fn segment(&self, i: usize, frames: usize) -> (Samples, usize) {
        if self.stopped {
            return (self.pos, frames);
        }
        let kk = self.k.saturating_add(i64::try_from(i).unwrap_or(i64::MAX));
        // Before a ticks-timebase strip's re-anchor its reads extend the re-anchored piece back.
        let floor = self.source.floor;
        let kq = kk.max(floor);
        let (x, next) = match self.history.at(kq) {
            Some((p, next)) => {
                let x = p.x0.saturating_add(kq.saturating_sub(p.k0)).saturating_add(self.source.offset_at(kq));
                let next = if kk < floor { Some(floor) } else { [next, self.source.next_change(kk)].into_iter().flatten().min() };
                (x, next)
            }
            None => (self.pos.saturating_add(kq.saturating_sub(self.k_block)), None),
        };
        let x = x.saturating_sub(kq.saturating_sub(kk));
        let end = next.and_then(|k0| usize::try_from(k0.saturating_sub(self.k)).ok()).filter(|&e| e > i && e < frames).unwrap_or(frames);
        (x, end)
    }

    /// The read position at sample `i` of the block.
    pub(crate) fn at(&self, i: usize) -> Samples {
        self.segment(i, usize::MAX).0
    }

    /// True when the block of `frames` reads one straight run of positions (no piece starts inside it).
    pub(crate) fn straight(&self, frames: usize) -> bool {
        self.segment(0, frames).1 >= frames
    }
}

#[cfg(test)]
#[path = "read_pos_tests.rs"]
mod tests;
