//! A punch's press lead on the MIDI side (ADR 0073 rule 3.13): the pieces a pass's press events
//! are placed through, and one track's events taken through them: helpers of [`super::build_takes`]
//! and [`super::prepare`].

use super::*;

/// A punch's press lead on one track (ADR 0073 rule 3.13): its events from the lead's start on (the
/// host passes only press-lead events before the latch), visible; the lead's last piece runs on
/// into the first clip when, through the shift, it ends where the take begins (the first stretch
/// then starts that piece's length before the latch); every other piece is a segment of its own,
/// a take of its own numbered before lap 0's in lead order, as the audio take's
/// ([`crate::press_lead::visible`]), so the audio and MIDI takes of one pass carry one numbering.
/// The segments' windows are in placed offsets (`o − s`, the offsets [`super::shifted`] gives the
/// events): the lead's captured offsets `[−L, 0)` less the track's shift (S5-3).
pub(super) fn press_taken(mine: Vec<&RecEvent>, press: &[crate::take_placement::LeadPiece], cut: &Cut, shift: Samples) -> (Taken, Vec<Segment>) {
    let total = crate::take_placement::press_lead(press);
    let shift = shift.max(0);
    let mut events: Vec<RecEvent> = mine.into_iter().copied().collect();
    events.sort_by_key(|e| e.offset);
    let joined = press.last().filter(|last| last.at + last.len.max(0) + shift == cut.start);
    let apart = if joined.is_some() { press.len() - 1 } else { press.len() };
    let mut segments = Vec::with_capacity(apart);
    let mut at_lead = 0;
    for (k, piece) in press.iter().enumerate() {
        let len = piece.len.max(0);
        if k < apart && len > 0 {
            let window = Range::new(at_lead - total - shift, at_lead + len - total - shift);
            let range = Range::new(piece.at, piece.at + len);
            segments.push(Segment { window, range, origin: piece.at, hold: range.end, edge: range.end });
        }
        at_lead += len;
    }
    let lead = joined.map_or(0, |last| -last.len.max(0));
    (Taken { lead, events, hidden: Vec::new() }, segments)
}

/// The pieces track `track`'s press lead is placed through (ADR 0073 rule 3.13): the pass's own for
/// that track (its walk by its own shift, [`crate::take_placement::PassPress::pieces_of`]) when they
/// agree with the lead length they claim. Otherwise (the take-origin amendment's part 7.3: missing
/// or inconsistent mapping gives marked linear placement of retained eligible events) one linear
/// piece from the pass's earliest event before the latch (the host and the journal keep only
/// press-lead events there), placed less the track's shift `shift` (S5-5), so every one keeps its
/// own stamp, with `true`: the timing is estimated and said. No press, an Autopunch pass, or no
/// event before the latch: none, unsaid.
pub(super) fn press_pieces(
    press: Option<&crate::take_placement::PassPress>,
    events: &[RecEvent],
    cut: &Cut,
    track: TrackId,
    shift: Samples,
) -> (Vec<crate::take_placement::LeadPiece>, bool) {
    let Some(press) = press.filter(|_| cut.punch.is_none()) else { return (Vec::new(), false) };
    let earliest = events.iter().map(|e| e.offset).min();
    let own = press.pieces_of(track);
    if !own.is_empty() {
        let mut pieces = own.to_vec();
        // An event before the mapped interval (N7 ruling 3; rule 4.4's anchor): the unmapped part
        // runs linearly back from the first mapped frame, estimated; nothing is dropped.
        let before = earliest.map_or(0, |first| first.saturating_neg() - press.len);
        if before > 0
            && let Some(first) = pieces.first_mut()
        {
            *first = crate::take_placement::LeadPiece { at: first.at - before, len: first.len + before };
            return (pieces, true);
        }
        return (pieces, false);
    }
    match earliest.filter(|first| *first < 0) {
        Some(first) => (
            vec![crate::take_placement::LeadPiece { at: cut.start.saturating_add(first).saturating_sub(shift.max(0)), len: first.saturating_neg() }],
            true,
        ),
        None => (Vec::new(), false),
    }
}
