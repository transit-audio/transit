//! The latency-compensated read position (ADR 0058, amendment 2026-12-10, #614, sections P.4 and
//! P.5): where on the timeline a stage reads its lanes so that automation acts on the audio it was
//! drawn against.
//!
//! - **The render ordinal `k`.** A mix-wide count of rendered samples while playing, advanced by the
//!   mix once per rendered sample (never by a strip, so a strip that is skipped, inactive or held by
//!   a worker loses no count), kept across plan adoption, reset to 0 at a reset of the mix (a Stop, a
//!   count-in entered while playing, the end of playback; not a panic), and 0 at the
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
//! **Per strip** (P.4, P.7, with ADR 0066 T2): a strip's source position is its material position,
//! the render position plus its continuation offset, and each strip keeps its own history of it
//! ([`Source`]), noted by the strip at every playing block with the mix's ordinal. A
//! samples-timebase strip's tempo re-anchor is no jump there (the render position jumps and the
//! offset takes it back): its reads and its write stamps run on. A ticks-timebase strip's re-anchor
//! clears its history (P.7): its reads extend the re-anchored piece backward, continuous in beats,
//! so its write stamps report no jump there either; the interface converts the lane's run to the
//! new map. The mix's own history (render positions) serves the master and the VCAs.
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

    /// A reset of the mix (a Stop, a count-in entered while playing, the end of playback): no
    /// piece, the ordinal back to 0.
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

/// A strip's own source positions (see the module docs): the pieces of its material position by
/// render ordinal, one pushed only where that position is not the previous block's run continued
/// (a Locate, a loop wrap, Start, a seek clearing its continuation offset; never a samples-timebase
/// strip's tempo re-anchor, which its offset continues). A ticks-timebase strip's tempo re-anchor
/// clears them (P.7), so its earlier reads extend the re-anchored piece backward. The same
/// [`PIECES`] as the mix's history and its limit L6: only real jumps of the strip's material fill
/// it, so a tempo drag fills nothing. Fixed storage in the strip (see the size test), moved with its
/// continuation at plan adoption, cleared at a reset of the mix (not at a panic).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Source {
    history: History,
    /// A tempo re-anchor of a ticks-timebase strip: the next block clears the history first.
    clear_due: bool,
}

impl Source {
    /// The strip renders a playing block from ordinal `k` at material position `pos`.
    pub(crate) fn note(&mut self, k: i64, pos: Samples) {
        let newest = self.history.len.checked_sub(1).and_then(|j| self.history.piece(j));
        // A re-anchor clears; so does an ordinal that began again (a Stop the strip was not reset at).
        if std::mem::replace(&mut self.clear_due, false) || newest.is_some_and(|p| k < p.k0) {
            self.history.clear();
        }
        let newest = self.history.len.checked_sub(1).and_then(|j| self.history.piece(j));
        if newest.is_none_or(|p| p.x0.saturating_add(k.saturating_sub(p.k0)) != pos) {
            self.history.push(Piece { k0: k, x0: pos });
        }
    }

    /// A tempo re-anchor of a ticks-timebase strip (P.7): its lanes jump to the new map's positions,
    /// so the history is cleared at the next block.
    pub(crate) fn re_anchored(&mut self) {
        self.clear_due = true;
    }

    /// A reset of the mix: nothing kept.
    pub(crate) fn clear(&mut self) {
        *self = Source::default();
    }

    /// The strip's source positions' pieces.
    pub(crate) fn history(&self) -> &History {
        &self.history
    }
}

/// A stage's read positions over one block (P.4): the source position `Δ` samples of ordinal ago,
/// sample by sample.
#[derive(Clone, Copy)]
pub(crate) struct Reads<'a> {
    history: &'a History,
    /// The ordinal of the block's first sample less the stage's offset.
    k: i64,
    /// The block's first source position and its ordinal: the one piece read while the history is
    /// empty (a rig rendering a strip without the mix).
    pos: Samples,
    k_block: i64,
    stopped: bool,
    /// While following an external clock (clock follow, rig builds): the block's frames spread over
    /// its musical span from `pos` ([`crate::pace::Pace::Follow`]), read without the history or the
    /// stage's offset.
    pace: crate::pace::Pace,
}

impl<'a> Reads<'a> {
    /// The reads of a stage `delta` samples behind its source in the block whose first sample is at
    /// source position `pos` and ordinal `k_block` (`stopped`: every sample at `pos`), from
    /// `history` (a strip's own, or the mix's render positions).
    pub(crate) fn new(history: &'a History, k_block: i64, pos: Samples, delta: usize, stopped: bool) -> Self {
        let delta = i64::try_from(delta).unwrap_or(i64::MAX);
        Reads { history, k: k_block.saturating_sub(delta), pos, k_block, stopped, pace: crate::pace::Pace::from(stopped) }
    }

    /// The reads of a stage with no offset outside any history: the render position, as before #614.
    pub(crate) fn plain(pos: Samples, stopped: bool) -> Reads<'static> {
        Reads { history: &EMPTY, k: 0, pos, k_block: 0, stopped, pace: crate::pace::Pace::from(stopped) }
    }

    /// These reads at the block's `pace`: while following ([`crate::pace::Pace::Follow`]) frame `i`
    /// reads `pace.at(pos, i)`, the block's first read position spread over its musical span, with no
    /// piece boundary inside the block; any other pace leaves the reads as they are.
    pub(crate) fn paced(self, pace: crate::pace::Pace) -> Self {
        match pace {
            crate::pace::Pace::Follow { .. } if !self.stopped => Reads { pace, ..self },
            _ => self,
        }
    }

    /// True while the reads follow an external clock (see [`Reads::paced`]).
    pub(crate) fn following(&self) -> bool {
        matches!(self.pace, crate::pace::Pace::Follow { .. })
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
        if self.following() {
            return (self.pace.at(self.pos, i), frames);
        }
        let kk = self.k.saturating_add(i64::try_from(i).unwrap_or(i64::MAX));
        let (p, next) = self.history.at(kk).unwrap_or((Piece { k0: self.k_block, x0: self.pos }, None));
        let x = p.x0.saturating_add(kk.saturating_sub(p.k0));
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
