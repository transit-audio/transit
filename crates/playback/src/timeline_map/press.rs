//! The press lead through the transport history (ADR 0073 rule 3.13, step S5).
//!
//! A punch's press lead (the input frames from its press to its latch) is not placed by subtracting
//! its length from the latch position: each frame is placed at the render position presented at its
//! capture time, read from the transport history, less the take's shift walked back through the
//! same history, and the lead is cut into pieces wherever that crosses a history boundary (a loop
//! wrap, a Locate, a tempo re-anchor). Example: loop `[48,000, 96,000)`, press at 95,000, latch at
//! 48,100: a piece at 95,000 of 1,000 samples (the lap before) and one at 48,000 of 100 samples.
//!
//! **Mapping depth.** The live history keeps [`SEGMENTS`] segments, and a short loop can cross more
//! boundaries than that between a press and its latch. So the audio thread copies the history when
//! it first sees a pending press ([`PressCopy::begin`]: the segments before the press) and every
//! segment pushed after it ([`PressCopy::push`]) up to [`SEGMENTS`] more, preallocated inline, with
//! no allocation. Whatever of the lead (plus the shift) lies before the oldest copied segment is
//! placed linearly before the earliest mapped frame, every sample kept, and the take is marked
//! approximate ([`lead_pieces`]).

use super::{History, MapError, Position, SEGMENTS, Segment};

/// Segments a press copy holds: the live history's at the press, then as many again.
pub const COPY: usize = 2 * SEGMENTS;

/// The audio thread's copy of the transport history for a pending press (inline, `Copy`).
#[derive(Clone, Copy)]
pub struct PressCopy {
    segments: [Option<Segment>; COPY],
    len: usize,
    overflowed: bool,
}

impl Default for PressCopy {
    fn default() -> Self {
        Self { segments: [None; COPY], len: 0, overflowed: false }
    }
}

impl PressCopy {
    /// Audio thread, when a pending press is first seen: forget any earlier copy and take the live
    /// history's segments (at most [`SEGMENTS`]). No allocation.
    pub fn begin(&mut self, history: &History) {
        self.clear();
        for segment in history.segments.iter().take(history.len).flatten() {
            if let Some(slot) = self.segments.get_mut(self.len) {
                *slot = Some(*segment);
                self.len += 1;
            }
        }
    }

    /// Audio thread: a segment the live history took after [`PressCopy::begin`], merged with the
    /// last one when it only continues it (as the history merges it). When the copy is full the
    /// segment is not kept and the copy says so ([`PressCopy::overflowed`]).
    pub fn push(&mut self, segment: Segment) {
        if let Some(Some(last)) = self.len.checked_sub(1).and_then(|i| self.segments.get_mut(i))
            && last.end_output == segment.first_output
            && last.transport == segment.transport
            && last.rate == segment.rate
            && last.playing == segment.playing
            && last.loop_iteration == segment.loop_iteration
            && last.end_position() == Ok(segment.session)
        {
            last.end_output = segment.end_output;
            return;
        }
        match self.segments.get_mut(self.len) {
            Some(slot) => {
                *slot = Some(segment);
                self.len += 1;
            }
            None => self.overflowed = true,
        }
    }

    /// The copied segments, oldest first.
    pub fn segments(&self) -> impl Iterator<Item = &Segment> + '_ {
        self.segments.iter().take(self.len).flatten()
    }

    /// Segments were pushed after the copy was full: the newest stretch is not in it.
    pub fn overflowed(&self) -> bool {
        self.overflowed
    }

    pub fn clear(&mut self) {
        self.len = 0;
        self.overflowed = false;
    }
}

impl History {
    /// The live segments, oldest first.
    pub fn kept(&self) -> impl Iterator<Item = &Segment> + '_ {
        self.segments.iter().take(self.len).flatten()
    }
}

/// One copied segment as plain values, for Main: output frames `first_output..end_output` present
/// session positions from `session` on, `rate_num / rate_den` session samples per output frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeadSegment {
    pub first_output: u64,
    pub end_output: u64,
    pub session: Position,
    pub rate_num: u64,
    pub rate_den: u64,
    pub playing: bool,
}

impl From<&Segment> for LeadSegment {
    fn from(s: &Segment) -> Self {
        LeadSegment {
            first_output: s.first_output,
            end_output: s.end_output,
            session: s.session,
            rate_num: s.rate.numerator,
            rate_den: s.rate.denominator,
            playing: s.playing,
        }
    }
}

impl LeadSegment {
    /// The session position output frame `frame` presents (`first_output..=end_output`).
    fn at(&self, frame: u64) -> Result<Position, MapError> {
        if frame < self.first_output || frame > self.end_output || self.rate_den != self.session.denominator {
            return Err(MapError::Invalid);
        }
        let delta = if self.playing { i128::from(frame - self.first_output) * i128::from(self.rate_num) } else { 0 };
        Position::from_parts(self.session.numerator()? + delta, self.rate_den)
    }
}

/// A press lead's placement: its pieces in file order, `(at, len)` in session samples, and whether
/// any of it could not be mapped through the history (placed linearly, the take approximate).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pieces {
    pub pieces: Vec<(i64, i64)>,
    pub approximate: bool,
}

/// Place a press lead of `lead` output frames ending at the latch's output frame `latch` (which
/// presents session sample `latch_sample`), less a shift of `shift` output frames walked back
/// through the history: frame `f` of the lead is placed at the position output frame `f - shift`
/// presented. `segments` are the press copy and the live history at the latch, in any order; where
/// they overlap they agree (both are the one history). Frames no segment maps are placed linearly:
/// before the earliest mapped frame, or on from the piece before them, and the lead is approximate.
/// Main, not the audio thread.
pub fn lead_pieces(segments: &[LeadSegment], latch: u64, latch_sample: i64, lead: u64, shift: u64) -> Pieces {
    let to = latch.saturating_sub(shift);
    let from = to.saturating_sub(lead);
    // The rate of the segment the latch lies in (else the last one begun before it): what an
    // unmapped stretch is converted by when no mapped segment reaches the latch (review N1).
    let at_latch =
        segments.iter().filter(|s| s.first_output <= latch).max_by_key(|s| (s.end_output >= latch, s.first_output)).map(|s| (s.rate_num, s.rate_den));
    // `n` device frames in session samples at `rate`, the nearest, halves up (`Q`, amendment 2.4).
    let q = |n: u64, (num, den): (u64, u64)| {
        i64::try_from((i128::from(n) * i128::from(num) + i128::from(den / 2)).div_euclid(i128::from(den.max(1)))).unwrap_or(i64::MAX)
    };
    let mut sorted: Vec<&LeadSegment> = segments.iter().filter(|s| s.end_output > from && s.first_output < to).collect();
    sorted.sort_by_key(|s| s.first_output);
    let mut out = Pieces { pieces: Vec::new(), approximate: false };
    let push = |pieces: &mut Vec<(i64, i64)>, at: i64, len: i64| {
        if len <= 0 {
            return;
        }
        match pieces.last_mut() {
            Some((last_at, last_len)) if *last_at + *last_len == at => *last_len += len,
            _ => pieces.push((at, len)),
        }
    };
    let frames = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
    // Frames before the first mapped one wait to be placed back from it.
    let mut cursor = from;
    let mut unmapped_before = 0u64;
    // The rate of the segment that reaches the latch: what the lead's length in the file is
    // converted by.
    let mut latch_rate = None;
    for s in sorted {
        let a = s.first_output.max(cursor);
        let b = s.end_output.min(to);
        if a >= b {
            continue;
        }
        let (Ok(pa), Ok(pb)) = (s.at(a), s.at(b)) else { continue };
        if a > cursor {
            // A stretch no segment maps.
            out.approximate = true;
            match out.pieces.last().copied() {
                Some((at, len)) => push(&mut out.pieces, at + len, frames(a - cursor) * frames(s.rate_num) / frames(s.rate_den.max(1))),
                None => unmapped_before += a - cursor,
            }
        }
        if unmapped_before > 0 {
            let len = frames(unmapped_before) * frames(s.rate_num) / frames(s.rate_den.max(1));
            push(&mut out.pieces, pa.sample.saturating_sub(len), len);
            unmapped_before = 0;
        }
        push(&mut out.pieces, pa.sample, pb.sample - pa.sample);
        cursor = b;
        latch_rate = Some((s.rate_num, s.rate_den));
    }
    let rate = latch_rate.or(at_latch);
    if cursor < to {
        out.approximate = true;
        // Unmapped frames in session samples by the latch's rate; raw frames only when no segment
        // gives a rate at all (still approximate).
        let conv = |n: u64| rate.map_or(frames(n), |r| q(n, r));
        match out.pieces.last().copied() {
            Some((at, len)) => push(&mut out.pieces, at + len, conv(to - cursor)),
            // Nothing of the range is mapped: the whole lead linearly before the latch.
            None => push(&mut out.pieces, latch_sample.saturating_sub(conv(shift)).saturating_sub(conv(lead)), conv(lead)),
        }
    }
    // The lead's length in the file at the session rate is `Q(lead)`, the nearest session sample
    // (halves up), the rule the record gives stamps; the pieces' floors can fall a sample short or
    // over at a converted rate. The last piece, which ends where the take begins, takes the
    // difference at its start, so the join with the take is exact and nothing is gained or lost.
    // Approximate placements too (review N1): the file holds `Q(lead)` whatever mapped it.
    if let Some((num, den)) = rate {
        let wanted = (i128::from(lead) * i128::from(num) + i128::from(den / 2)).div_euclid(i128::from(den.max(1)));
        let have: i128 = out.pieces.iter().map(|p| i128::from(p.1)).sum();
        let mut delta = i64::try_from(wanted - have).unwrap_or(0);
        // A gain lengthens the last piece at its start. A loss shortens pieces at their start from
        // the last one back, a piece it empties leaving the list, so no piece moves its end and
        // none is extended (review N10: never skipped).
        if delta > 0
            && let Some(last) = out.pieces.last_mut()
        {
            last.0 -= delta;
            last.1 += delta;
        }
        while delta < 0
            && let Some(last) = out.pieces.last_mut()
        {
            let cut = (-delta).min(last.1);
            last.0 += cut;
            last.1 -= cut;
            delta += cut;
            if last.1 == 0 {
                out.pieces.pop();
            }
        }
    }
    out
}

#[cfg(test)]
#[path = "press_tests.rs"]
mod tests;
