//! ADR 0073 rule 3.13 in placement (step S5): a punch in on the fly keeps what was played from its
//! press, and that press lead is **visible**: rule 3.3 hides the material before a take's origin,
//! except the press lead.
//!
//! The take file begins at the press. Its press lead is described by pieces (`Take::press_lead`,
//! in file order, placed by the playback side through the transport history): the piece that runs
//! on into the take's first clip joins it, so that clip's start edge moves to the press (with a
//! shift `s`, to the press's position less `s`, the one start rule); a piece the history put
//! elsewhere (the lap before a loop wrap, before a Locate) is a clip of its own, a take of its own
//! numbered before lap 0's take, kept however short, and never on lap 0's take, which by the end
//! of a loop pass covers the whole loop (the lead builder's ruling on G3).

use crate::take_placement::LeadPiece;
use transit_time::Samples;

/// One clip of a take: from `offset` in its file, `len` samples at `at`, cut from lap `lap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Piece {
    pub offset: Samples,
    pub at: Samples,
    pub len: Samples,
    pub lap: i64,
}

/// The clips of a take with its press lead visible. `pieces` are the take's clips as cut from its
/// origin (laps from 0, the first lap's piece at the latch); `press` the lead's pieces in file
/// order; `shift` the take's latched shift. Pieces of the lead the history placed apart from the
/// take come first, laps 0, 1, ... in file order, and every lap of the take moves up by their count.
pub(crate) fn visible(pieces: Vec<Piece>, press: &[LeadPiece], shift: Samples) -> Vec<Piece> {
    if press.is_empty() {
        return pieces;
    }
    let mut offsets = Vec::with_capacity(press.len());
    let mut at_file = 0;
    for p in press {
        offsets.push(at_file);
        at_file += p.len.max(0);
    }
    let first = pieces.iter().position(|p| p.lap == pieces.iter().map(|q| q.lap).min().unwrap_or(0));
    // The last piece of the lead runs on into the take's first clip when, through the shift's
    // hidden stretch, it ends where that clip begins.
    let joined = match (press.last(), offsets.last(), first.and_then(|i| pieces.get(i))) {
        (Some(last), Some(&offset), Some(clip)) if last.at + last.len.max(0) + shift.max(0) == clip.at && offset <= clip.offset => Some(offset),
        _ => None,
    };
    let apart = if joined.is_some() { press.len() - 1 } else { press.len() };
    let mut out: Vec<Piece> = press
        .iter()
        .zip(&offsets)
        .take(apart)
        .enumerate()
        .filter(|(_, (p, _))| p.len > 0)
        .map(|(k, (p, &offset))| Piece { offset, at: p.at, len: p.len, lap: k as i64 })
        .collect();
    let laps_before = apart as i64;
    for (i, mut piece) in pieces.into_iter().enumerate() {
        if Some(i) == first
            && let Some(offset) = joined
            && let Some(last) = press.last()
        {
            piece.len += piece.offset - offset;
            piece.at = last.at;
            piece.offset = offset;
        }
        piece.lap += laps_before;
        out.push(piece);
    }
    out
}

#[cfg(test)]
#[path = "press_lead_tests.rs"]
mod tests;
