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
#[cfg(test)]
pub(crate) fn visible(pieces: Vec<Piece>, press: &[LeadPiece], shift: Samples) -> Vec<Piece> {
    visible_in(pieces, press, shift, Samples::MAX)
}

/// [`visible_in`] numbered by the pass's common press mapping `common` (N7 ruling 1: audio and MIDI
/// keep one lap numbering): a take whose lead is shorter than the pass's (a shortened history)
/// keeps the pass's lap indices.
pub(crate) fn visible_common(pieces: Vec<Piece>, press: &[LeadPiece], common: &[LeadPiece], shift: Samples, frames: Samples) -> Vec<Piece> {
    // The take's lead is a suffix of the pass's (the same latch end, its beginning possibly cut by
    // the history): the pass's pieces before it number first.
    let end = |p: &[LeadPiece]| p.last().map(|l| l.at + l.len.max(0));
    let extra = if common.len() > press.len() && end(common) == end(press) { (common.len() - press.len()) as i64 } else { 0 };
    numbered(pieces, press, shift, frames, extra)
}

/// [`visible`] for a file of `frames` samples: a file that holds only part of its lead (a crash
/// while the lead was being written) is placed with what it holds, each piece cut at the file's
/// end, never reported empty (rule 3.3 as corrected); with no take after it, the piece that would
/// have joined the take's first clip is a clip of its own where it was played.
#[cfg(test)]
pub(crate) fn visible_in(pieces: Vec<Piece>, press: &[LeadPiece], shift: Samples, frames: Samples) -> Vec<Piece> {
    numbered(pieces, press, shift, frames, 0)
}

/// [`visible_in`] with `extra` laps of the pass before the take's own lead pieces.
fn numbered(pieces: Vec<Piece>, press: &[LeadPiece], shift: Samples, frames: Samples, extra: i64) -> Vec<Piece> {
    if press.is_empty() {
        return pieces;
    }
    let press_full = press;
    let mut held = Vec::with_capacity(press.len());
    let mut from = 0;
    for p in press {
        let len = p.len.max(0).min(frames.saturating_sub(from).max(0));
        held.push(LeadPiece { at: p.at, len });
        from = from.saturating_add(p.len.max(0));
    }
    let press = &held[..];
    let lead = crate::take_placement::press_lead(press_full);
    // A file that ends inside the shift's stretch (its lead whole, nothing at or after the frame
    // placed at the latch; S5-7): the stretch it holds runs on from the lead's last piece, as it
    // would in the joined clip, never a second linear clip over the lead.
    let stretch = if frames > lead && frames <= lead.saturating_add(shift.max(0)) { frames - lead } else { 0 };
    // A file that holds no more than its press lead (the take after it never written): the lead's
    // pieces as far as the file goes, each where it was played, in place of the linear lead-only
    // clip the short-take rule makes for a take without a press lead.
    if pieces.is_empty() || frames <= lead || stretch > 0 {
        let mut offset = 0;
        let mut out = Vec::new();
        for (k, p) in press.iter().enumerate() {
            if p.len > 0 {
                out.push(Piece { offset, at: p.at, len: p.len, lap: k as i64 + extra });
            }
            offset += p.len;
        }
        if let Some(last) = out.last_mut() {
            last.len += stretch;
        }
        return out;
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
        .map(|(k, (p, &offset))| Piece { offset, at: p.at, len: p.len, lap: k as i64 + extra })
        .collect();
    let laps_before = apart as i64 + extra;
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
