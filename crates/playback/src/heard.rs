//! The heard position (ADR 0072): the timeline position of the audio leaving Main at the callback's
//! host time, found from the output frame the device presents then and walked back through the
//! transport history by the compensation the mix applied to the block presenting that frame.
//!
//! The pieces here are plain values the audio thread owns, each bounded and allocation-free:
//! - [`CompensationRing`]: each block's compensation `A`, keyed by the output frame that presents
//!   its first render sample (rule 2.2), so `A(f)` is the block presenting `f`'s (definition 5);
//! - [`Interval`]: the approximate interval after any change of the latency table (rule 2.3), from
//!   the mix's per-block report ([`transit_mix::HeardBlock`]);
//! - [`walk_back`]: the heard frame `g` and its segment (definition 6, rules 2.7 to 2.9);
//! - [`Shown`]: the record shown, never backward within a stream generation (rule 2.5), held at a
//!   Start's or a running Locate's applied frame until that frame is heard (rule 2.6).
//!
//! The record crosses to the control side through a triple buffer once per callback
//! ([`HeardRecord`], rule 2.12). Nothing here reads a tempo map: a record names its plan, and the
//! host converts it through that plan's map ([`HeardReading`], installment H2).

use crate::timeline_map::{History, MapError, Position, SEGMENTS, Segment, Timeline};

/// Compensation entries the ring keeps. Rule 2.2 said 16; the ring definition as amended
/// 2026-12-12 (ADR 0073 rule 3.6) appends an entry whenever the bound or the unknown state moves,
/// which a plug-in changing its latency every block does every block: 64 entries cover a burst of
/// one change per block for 64 blocks (at least 85 ms at 64-frame blocks and 48 kHz), more than
/// the host's step between two reads. On overflow the OLDEST entry is dropped (the newest never is)
/// and [`CompensationRing::dropped`] counts it; a frame before the oldest retained entry is
/// reported as such by [`CompensationRing::entry_at`], and a consumer reads it as unknown.
pub const RING: usize = 64;

/// One heard record, as the audio thread publishes it once per callback (rule 2.12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeardRecord {
    /// The session position at the heard frame (definition 7): Main's audio leaving the converter.
    pub position: Position,
    /// The plan whose tempo map that position is under (rule 2.10).
    pub plan: u64,
    /// The heard frame `g`, rounded to the nearest output frame (definition 6).
    pub frame: u64,
    /// The transport's play state in the callback that computed the record.
    pub playing: bool,
    /// The record is approximate (rules 2.3, 2.4, 2.8, 2.16; definition 5's lookup).
    pub approximate: bool,
    /// The output stream generation (rule 2.11).
    pub generation: u64,
    /// The newest valid stamp's claimed output delay in nanoseconds (`None`: no valid stamp yet).
    pub output_delay_ns: Option<u64>,
    /// The render ordinal of the heard sample (ADR 0058 P.4's `k`, ADR 0072 rule 2.12 and section
    /// 4.2): samples rendered since Play before it, across wraps and Locates. `None` when the heard
    /// sample was not played (stopped, or no played block is known for it).
    pub ordinal: Option<i64>,
}

impl HeardRecord {
    /// No record yet in a stream generation.
    pub const NONE: HeardRecord = HeardRecord {
        position: Position { sample: 0, fraction: 0, denominator: 1 },
        plan: 0,
        frame: 0,
        playing: false,
        approximate: true,
        generation: 0,
        output_delay_ns: None,
        ordinal: None,
    };
}

/// What the callback publishes once per callback (rule 2.12): the record, and the compensation
/// entries kept then, for a consumer that looks up the block containing an output frame (a take's
/// latch, ADR 0073 rule 3.6). A copy of fixed size: the writer never waits or allocates.
#[derive(Debug, Clone, Copy)]
pub struct HeardPublication {
    pub record: HeardRecord,
    pub ring: CompensationRing,
}

impl HeardPublication {
    /// Nothing published yet.
    #[must_use]
    pub fn none() -> Self {
        HeardPublication { record: HeardRecord::NONE, ring: CompensationRing::default() }
    }
}

/// What the host reads of the heard position once per step ([`crate::Player::heard_reading`],
/// rules 2.12 and 2.13): the newest record, the compensation of the newest entry it was computed
/// with, and the tempo map of the plan it names.
#[derive(Debug, Clone)]
pub struct HeardReading {
    pub record: HeardRecord,
    /// `A` of the newest compensation entry, in render samples (with delay compensation off, the
    /// master chain's `M`, rule 2.16): the Output latency line's delay compensation figure.
    pub compensation: u64,
    /// The tempo map of the plan the record names, from the device open's map book; `None` when
    /// the book no longer keeps it (rule 2.13: the host holds and marks the position approximate).
    pub map: Option<std::sync::Arc<transit_time::TempoMap>>,
}

/// A run of blocks with one compensation, keyed by the output frame presenting the first render
/// sample of its first block. A consumer finds the entry that contains an output frame (never a
/// position, which a loop repeats): `key ≤ frame < end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Compensation {
    pub key: u64,
    /// The key of the next entry (`u64::MAX` for the newest: it runs on).
    pub end: u64,
    /// `A`, in render samples (with delay compensation off, the master chain's `M`, rule 2.16).
    pub latency: u64,
    /// The blocks are inside an approximate interval (rule 2.3), or compensation is off (2.16).
    pub approximate: bool,
    /// While approximate: the accumulated error bound of rule 2.3 in render samples, the sum of
    /// `S` over every table reported since the record was last exact (`S_old + S_new` for one
    /// change). 0 while exact.
    pub bound: u64,
    /// A strip resumed from a gap inside the interval: the error is not bounded by `S` (rule 2.3,
    /// L4), so `bound` does not bound it.
    pub unknown: bool,
    /// The interval's identity: the ordinal (in the stream generation, from 1) of the change that
    /// opened it, and of the latest change that extended it; both 0 while exact. One long interval
    /// keeps `first`; a second, overlapping change keeps `first` and moves `latest`. One block's
    /// report is one change, whatever number of elements moved in it.
    pub first: u64,
    pub latest: u64,
    /// Strips (and key entries) that resumed from a gap inside the interval so far, counted one
    /// per strip and block (0 while exact): two strips resuming in one block count two.
    pub gaps: u32,
}

impl Compensation {
    /// An entry that runs on from `key`.
    #[must_use]
    pub fn new(key: u64, latency: u64, approximate: Approximate) -> Self {
        let Approximate { approximate, bound, unknown, first, latest, gaps } = approximate;
        Compensation { key, end: u64::MAX, latency, approximate, bound, unknown, first, latest, gaps }
    }

    /// Whether a block with `c` continues this run: the delay figure, the approximate state, the
    /// accumulated bound, the unknown flag and the interval's identity all equal.
    fn same_as(&self, c: &Compensation) -> bool {
        (self.latency, self.approximate, self.bound, self.unknown, self.first, self.latest, self.gaps)
            == (c.latency, c.approximate, c.bound, c.unknown, c.first, c.latest, c.gaps)
    }
}

/// What [`Interval::report`] says of one block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Approximate {
    pub approximate: bool,
    /// The accumulated bound (see [`Compensation::bound`]).
    pub bound: u64,
    pub unknown: bool,
    /// The interval's identity (see [`Compensation::first`]).
    pub first: u64,
    pub latest: u64,
    /// See [`Compensation::gaps`].
    pub gaps: u32,
}

/// The newest [`RING`] compensation entries, strictly increasing by key (rule 2.2).
#[derive(Debug, Clone, Copy)]
pub struct CompensationRing {
    entries: [Compensation; RING],
    len: usize,
    /// Entries dropped by overflow in the stream generation.
    dropped: u64,
}

impl Default for CompensationRing {
    fn default() -> Self {
        let empty = Compensation { key: 0, end: u64::MAX, latency: 0, approximate: true, bound: 0, unknown: false, first: 0, latest: 0, gaps: 0 };
        CompensationRing { entries: [empty; RING], len: 0, dropped: 0 }
    }
}

impl CompensationRing {
    /// Appends a block's entry when its `A` or its flag differs from the newest. An entry whose
    /// key is at or after `c.key` was appended for a block a restart discarded (its frames are
    /// never presented): it is removed first, so keys stay strictly increasing. The ring keeps the
    /// newest [`RING`]; an entry leaves only when one more is appended, never because the presented
    /// frame passed it (a refit can move that frame back, rule 2.5).
    pub fn append(&mut self, c: Compensation) {
        while self.len > 0 && self.entries.get(self.len - 1).is_some_and(|e| e.key >= c.key) {
            self.len -= 1;
        }
        if let Some(newest) = self.len.checked_sub(1).and_then(|i| self.entries.get_mut(i)) {
            if newest.same_as(&c) {
                // The run goes on (an entry a discard removed no longer ends it).
                newest.end = u64::MAX;
                return;
            }
            newest.end = c.key;
        }
        if self.len == RING {
            self.entries.rotate_left(1);
            self.len -= 1;
            self.dropped = self.dropped.saturating_add(1);
        }
        if let Some(slot) = self.entries.get_mut(self.len) {
            *slot = Compensation { end: u64::MAX, ..c };
            self.len += 1;
        }
    }

    /// The entry containing output frame `f` (`key ≤ f < end`), and whether `f` lies before the
    /// oldest retained entry (then the oldest is given, and is to be read as approximate). `None`
    /// before any entry.
    #[must_use]
    pub fn entry_at(&self, f: u64) -> Option<(Compensation, bool)> {
        let kept = self.entries.get(..self.len)?;
        match kept.iter().rev().find(|e| e.key <= f && f < e.end) {
            Some(e) => Some((*e, false)),
            None => kept.first().map(|e| (*e, true)),
        }
    }

    /// `A(f)` and whether it is approximate: the entry containing `f`; for an `f` before the
    /// oldest retained entry, the oldest, approximate. `None` before any entry.
    #[must_use]
    pub fn lookup(&self, f: u64) -> Option<(u64, bool)> {
        self.entry_at(f).map(|(e, before)| (e.latency, e.approximate || before))
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Entries the ring dropped by overflow (the oldest each time): a consumer that saw fewer
    /// than this missed some, and reads the frames they covered as unknown.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// The retained entries, oldest first.
    #[must_use]
    pub fn entries(&self) -> &[Compensation] {
        self.entries.get(..self.len).unwrap_or(&[])
    }
}

/// Played runs the ordinals ring keeps: one is added only where the render ordinal or the render
/// position does not continue the previous block (a Start, a Locate, a loop wrap, a Stop), so 64
/// cover more boundaries than the compensation and transport histories the walk-back reads.
pub const ORDINAL_RUNS: usize = 64;

/// Where a run of blocks begins: the output frame presenting its first render sample, that
/// sample's render ordinal and render position, and whether it played.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct OrdinalRun {
    key: u64,
    ordinal: i64,
    position: i64,
    playing: bool,
}

/// The render ordinal by output frame (ADR 0072 rule 2.12 with ADR 0058 P.4; section 4.2): the
/// runs of blocks within which ordinal and render position advance together, keyed like the
/// compensation entries, so the heard sample's ordinal is its run's ordinal plus how far its
/// position lies past the run's first. Fixed storage; a block costs one compare, a lookup walks
/// at most [`ORDINAL_RUNS`] runs.
#[derive(Debug, Clone, Copy)]
pub struct OrdinalRing {
    runs: [OrdinalRun; ORDINAL_RUNS],
    len: usize,
    /// The newest block: its run continues while its successor's ordinal and position follow it.
    last: Option<(OrdinalRun, i64)>,
    /// A run was evicted to make room: a frame older than every kept run is unknown.
    evicted: bool,
}

impl Default for OrdinalRing {
    fn default() -> Self {
        OrdinalRing { runs: [OrdinalRun::default(); ORDINAL_RUNS], len: 0, last: None, evicted: false }
    }
}

impl OrdinalRing {
    /// The block keyed `key` rendered `frames` samples from render ordinal `ordinal` at render
    /// position `position`, playing or not. A run keyed at or after `key` belongs to a block a
    /// restart discarded (its frames are never presented) and is removed first, as in the
    /// compensation ring; the discarded block's samples still counted (its ordinals advanced).
    pub fn rendered(&mut self, key: u64, frames: usize, ordinal: i64, position: i64, playing: bool) {
        let mut discarded = false;
        while self.len > 0 && self.runs.get(self.len - 1).is_some_and(|r| r.key >= key) {
            self.len -= 1;
            discarded = true;
        }
        let n = i64::try_from(frames).unwrap_or(i64::MAX);
        let continues = !discarded
            && self.len > 0
            && self.last.is_some_and(|(b, m)| {
                b.playing == playing && (!playing || (b.ordinal.saturating_add(m) == ordinal && b.position.saturating_add(m) == position))
            });
        let block = OrdinalRun { key, ordinal, position, playing };
        self.last = Some((block, n));
        if continues {
            return;
        }
        if self.len == ORDINAL_RUNS {
            self.runs.rotate_left(1);
            self.len -= 1;
            self.evicted = true;
        }
        if let Some(slot) = self.runs.get_mut(self.len) {
            *slot = block;
            self.len += 1;
        }
    }

    /// The runs kept (tests).
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// The render ordinal of the sample at render position `position` presented at output frame
    /// `frame`: from the run containing the frame when it played; or, for a Start or a Locate held
    /// at its applied frame (rule 2.6), from the next run when it begins at that position. `None`
    /// when the sample was not played or no kept run names it.
    #[must_use]
    pub fn ordinal_at(&self, frame: u64, position: i64) -> Option<i64> {
        let kept = self.runs.get(..self.len)?;
        let at = kept.iter().rposition(|r| r.key <= frame);
        // A run is keyed at the frame nearest its first sample's presentation; the segment history
        // starts it at the ceiling of the timeline's crossing, so at a converted rate the key can
        // lie a frame before the frame where the segments place the run, and that frame presents
        // the end of the previous run (review of the integration, round 2, R2-1). The segments are
        // the one source of where a run begins: on a frame at most one after a key, the position
        // they give names the run, the one whose first sample it is nearer to (past the key's run's
        // first sample, or before the previous run's end, which is where the key's run took over).
        if let Some(i) = at
            && let Some((prev, r)) = i.checked_sub(1).and_then(|p| kept.get(p)).zip(kept.get(i))
            && frame <= r.key.saturating_add(1)
            && prev.playing
        {
            let end = prev.position.saturating_add(r.ordinal.saturating_sub(prev.ordinal));
            let into = (r.playing && position >= r.position).then(|| position - r.position);
            let left = (position >= prev.position && position < end).then(|| end - position);
            if let Some(left) = left
                && into.is_none_or(|into| left < into)
            {
                return Some(prev.ordinal.saturating_add(position - prev.position));
            }
        }
        if let Some(r) = at.and_then(|i| kept.get(i)).filter(|r| r.playing && position >= r.position) {
            return Some(r.ordinal.saturating_add(position - r.position));
        }
        // Older than every kept run once one was evicted: unknown, never the oldest kept run's
        // ordinal (review of the integration, N2).
        if at.is_none() && self.evicted {
            return None;
        }
        let next = at.map_or(0, |i| i + 1);
        kept.get(next).filter(|r| r.playing && r.position == position).map(|r| r.ordinal)
    }
}

/// The interval after a change of the latency table (rule 2.3): `n` counts every render sample the
/// mix rendered in the stream generation (a discarded block too); a change in a block beginning at
/// `n_c` sets `quiet = max(quiet, n_c + W)` with `W = 2 × (S_old + S_new) + XFADE + 2 × N`.
#[derive(Debug, Clone, Copy)]
pub struct Interval {
    n: u64,
    quiet: u64,
    s_prev: u64,
    /// The accumulated bound and the unknown flag of the interval open now (rule 2.3).
    bound: u64,
    unknown: bool,
    /// Changes counted in the stream generation, and the open interval's first and latest.
    changes: u64,
    first: u64,
    latest: u64,
    gaps: u32,
    crossfade: u64,
    max_block: u64,
}

impl Interval {
    /// `crossfade`: the mix's edge crossfade (`XFADE`); `max_block`: its largest block (`N`).
    #[must_use]
    pub fn new(crossfade: usize, max_block: usize) -> Self {
        Interval {
            n: 0,
            quiet: 0,
            s_prev: 0,
            bound: 0,
            unknown: false,
            changes: 0,
            first: 0,
            latest: 0,
            gaps: 0,
            crossfade: crossfade as u64,
            max_block: max_block as u64,
        }
    }

    /// A block of `frames` render samples was rendered with the mix's report: whether it is
    /// approximate (its first sample's count is below `quiet`). Integer arithmetic only.
    pub fn block(&mut self, frames: usize, changed: bool, s: usize) -> bool {
        self.report(frames, changed, false, s).approximate
    }

    /// [`Interval::block`] with the accumulated bound: a change while the record is exact opens it
    /// at `S_old + S_new`; a change inside an open interval adds its new `S` (rule 2.3, "the sum of
    /// `S` over every table reported since the record was last exact"); `gap` (a strip resumed from
    /// a gap) makes it unknown until the record is exact again (L4).
    pub fn report(&mut self, frames: usize, changed: bool, gap: bool, s: usize) -> Approximate {
        self.report_gaps(frames, changed, u32::from(gap), s)
    }

    /// [`Interval::report`] with the number of strips that resumed from a gap in the block.
    pub fn report_gaps(&mut self, frames: usize, changed: bool, gaps: u32, s: usize) -> Approximate {
        let gap = gaps > 0;
        let (n_c, s_new) = (self.n, s as u64);
        if changed {
            self.changes = self.changes.saturating_add(1);
            if n_c >= self.quiet {
                self.bound = self.s_prev.saturating_add(s_new);
                self.unknown = gap;
                self.first = self.changes;
                self.gaps = gaps;
            } else {
                self.bound = self.bound.saturating_add(s_new);
                self.unknown |= gap;
                self.gaps = self.gaps.saturating_add(gaps);
            }
            self.latest = self.changes;
        }
        let approximate = self.step(frames, changed, s);
        if !approximate {
            (self.bound, self.unknown, self.first, self.latest, self.gaps) = (0, false, 0, 0, 0);
        }
        Approximate { approximate, bound: self.bound, unknown: self.unknown, first: self.first, latest: self.latest, gaps: self.gaps }
    }

    fn step(&mut self, frames: usize, changed: bool, s: usize) -> bool {
        let (n_c, s) = (self.n, s as u64);
        if changed {
            let w = self.s_prev.saturating_add(s).saturating_mul(2).saturating_add(self.crossfade).saturating_add(self.max_block.saturating_mul(2));
            self.quiet = self.quiet.max(n_c.saturating_add(w));
        }
        self.s_prev = s;
        self.n = self.n.saturating_add(frames as u64);
        n_c < self.quiet
    }

    /// Render samples counted so far and the interval's end, for tests and the record.
    #[must_use]
    pub fn counts(&self) -> (u64, u64) {
        (self.n, self.quiet)
    }
}

/// An exact non-negative fraction `num / den` of output frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frames {
    pub num: u128,
    pub den: u128,
}

impl Frames {
    #[must_use]
    pub fn whole(f: u64) -> Self {
        Frames { num: u128::from(f), den: 1 }
    }

    /// Rounded to the nearest output frame (halves up).
    #[must_use]
    pub fn nearest(self) -> u64 {
        let den = self.den.max(1);
        u64::try_from((self.num.saturating_mul(2).saturating_add(den)) / den.saturating_mul(2)).unwrap_or(u64::MAX)
    }

    /// `self > other`, exactly.
    #[must_use]
    pub fn after(self, other: Frames) -> bool {
        self.num.saturating_mul(other.den) > other.num.saturating_mul(self.den)
    }
}

/// Where [`walk_back`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Walk {
    /// The heard frame `g`, exact.
    pub g: Frames,
    /// `g` lies before the history (rule 2.8) or `f` past its end: approximate.
    pub beyond: bool,
}

/// Walks back from the presented frame `f` through `segments` (oldest first, contiguous), counting
/// each segment's frames at its own rate, until `a` render samples are counted (definition 6). A
/// segment's `rate` is session samples per output frame, and one render sample is one session sample
/// of advance at every speed, so a stopped segment counts at the rate it was made with. Bounded by
/// the segments given.
#[must_use]
pub fn walk_back<'a>(segments: impl DoubleEndedIterator<Item = &'a Segment>, f: u64, a: u64) -> Walk {
    let mut segments = segments.rev().peekable();
    let Some(newest) = segments.peek().copied() else { return Walk { g: Frames::whole(f), beyond: true } };
    // A frame past the history's end has not been presented by a block this record can name.
    let mut beyond = f >= newest.end_output;
    let mut cur = f.min(newest.end_output);
    // Render samples still to count, exactly: `rem_num / rem_den`.
    let (mut rem_num, mut rem_den) = (u128::from(a), 1u128);
    let mut oldest = cur;
    for seg in segments {
        if seg.first_output >= cur {
            continue;
        }
        if seg.end_output < cur {
            // A gap in the history: nothing presents those frames here.
            beyond = true;
            cur = seg.end_output;
        }
        oldest = seg.first_output;
        let (num, den) = (u128::from(seg.rate.numerator()), u128::from(seg.rate.denominator()));
        let frames = u128::from(cur - seg.first_output);
        // Samples here: frames × num / den. Compare with rem: frames × num × rem_den vs rem_num × den.
        let here = frames.saturating_mul(num).saturating_mul(rem_den);
        let need = rem_num.saturating_mul(den);
        if here >= need {
            // g = cur − rem × den / num = (cur × num × rem_den − rem_num × den) / (num × rem_den).
            let g_den = num.saturating_mul(rem_den).max(1);
            let g_num = u128::from(cur).saturating_mul(g_den).saturating_sub(need);
            return Walk { g: Frames { num: g_num, den: g_den }, beyond };
        }
        // rem −= frames × num / den.
        rem_num = need - here;
        rem_den = rem_den.saturating_mul(den);
        let common = gcd(rem_num, rem_den).max(1);
        rem_num /= common;
        rem_den /= common;
        cur = seg.first_output;
    }
    Walk { g: Frames::whole(oldest), beyond: true }
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// The session position at output frame `frame` in `history`, from the segment holding it (or
/// the nearest segment's edge when none holds it).
pub fn position_at(history: &History, frame: u64) -> Result<Position, MapError> {
    position_among(history.segments(), frame)
}

/// A Start's or a running Locate's applied record (rule 2.6): its frame `B` and its position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Boundary {
    pub frame: u64,
    pub position: Position,
}

/// What is shown: the newest heard frame shown (never backward, rule 2.5) and a boundary still
/// held (rule 2.6).
#[derive(Debug, Clone, Copy, Default)]
pub struct Shown {
    shown: Option<Frames>,
    hold: Option<Boundary>,
}

/// What [`Shown::next`] decided for one computed record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Show the computed record.
    Show,
    /// Keep the record shown (its frame is not after the one shown).
    Keep,
    /// Show the boundary's position until its frame is heard.
    Hold(Boundary),
}

impl Shown {
    /// A Start or a running Locate applied at `b`: shown from now until it is heard, and the shown
    /// frame starts again at its frame.
    pub fn boundary(&mut self, b: Boundary) {
        self.hold = Some(b);
        self.shown = None;
    }

    /// A new stream generation: nothing is held or shown.
    pub fn reset(&mut self) {
        *self = Shown::default();
    }

    /// A computed record with heard frame `g`; `counted_from_b`: whether the render samples
    /// presented from the held boundary's frame up to `f`, counted as the walk-back counts them and
    /// not rounded, reach `A(f)` (the walk-back from `f` ends at or after `B`).
    pub fn next(&mut self, g: Frames) -> Decision {
        if let Some(b) = self.hold {
            if Frames::whole(b.frame).after(g) {
                return Decision::Hold(b);
            }
            self.hold = None;
            self.shown = Some(Frames::whole(b.frame));
        }
        match self.shown {
            Some(s) if !g.after(s) => Decision::Keep,
            _ => {
                self.shown = Some(g);
                Decision::Show
            }
        }
    }
}

/// The segments presenting a re-anchor's lead `[s, B)` under the OLD plan (rule 2.10): at most two
/// (a wrap may fall inside the lead), copied from the old timeline advanced through the lead.
pub type Lead = [Option<Segment>; 2];

/// The old timeline's segments over the `ahead` frames of a lead (ADR 0072 rule 2.10): at most two
/// (one wrap inside the lead); more, or a timeline error, gives none (the records there are then
/// approximate). A copy: the transport's own timeline and history are as T2 writes them.
pub fn lead_of(mut old: Timeline, ahead: u64) -> Option<Lead> {
    let mut lead = [None; 2];
    let mut n = 0usize;
    old.advance(u32::try_from(ahead).ok()?, |seg| {
        if let Some(slot) = lead.get_mut(n) {
            *slot = Some(seg);
        }
        n += 1;
    })
    .ok()?;
    (n <= 2).then_some(lead)
}

/// One plan entry: from output frame `b` the plan `plan` is heard; the re-anchor was applied at
/// `s`, and `lead` holds the old plan's segments for `[s, b)` (`None`: no lead, or one the walk
/// cannot read; a record there is approximate).
#[derive(Debug, Clone, Copy)]
struct PlanEntry {
    s: u64,
    b: u64,
    plan: u64,
    lead: Option<Lead>,
}

/// The plans a heard record can name (rule 2.10): from each tempo re-anchor's applied frame `B`,
/// the plan adopted there, with the old plan's segments for the lead `[s, B)` the history does not
/// describe (T2's history holds the new identity's lead-in there). An adoption with an equal map
/// raises the newest entry's plan in place.
#[derive(Debug, Clone, Copy)]
pub struct PlanRing {
    /// Oldest first, strictly increasing by `b`.
    entries: [PlanEntry; SEGMENTS],
    len: usize,
}

impl Default for PlanRing {
    fn default() -> Self {
        PlanRing { entries: [PlanEntry { s: 0, b: 0, plan: 0, lead: None }; SEGMENTS], len: 0 }
    }
}

impl PlanRing {
    /// The plan in force from output frame `b`, applied at `s` (`s == b`: no lead; the generation's
    /// first frame), with the old plan's `lead` segments for `[s, b)`. Entries at or after `b` are
    /// replaced; the ring keeps the newest [`SEGMENTS`].
    pub fn re_anchor(&mut self, s: u64, b: u64, plan: u64, lead: Option<Lead>) {
        while self.len > 0 && self.entries.get(self.len - 1).is_some_and(|e| e.b >= b) {
            self.len -= 1;
        }
        if self.len == SEGMENTS {
            self.entries.rotate_left(1);
            self.len -= 1;
        }
        if let Some(slot) = self.entries.get_mut(self.len) {
            *slot = PlanEntry { s: s.min(b), b, plan, lead };
            self.len += 1;
        }
    }

    /// An adoption whose map equals the one played: the newest entry names the newer plan.
    pub fn raise(&mut self, plan: u64) {
        match self.len.checked_sub(1).and_then(|i| self.entries.get_mut(i)) {
            Some(e) => e.plan = e.plan.max(plan),
            None => self.re_anchor(0, 0, plan, None),
        }
    }

    /// The plan of the newest entry with `B ≤ g`, and whether the record is approximate: `g` before
    /// the oldest entry (the oldest's plan), or inside a lead `[s, B)` whose old segments are not
    /// kept.
    #[must_use]
    pub fn plan_at(&self, g: u64) -> Option<(u64, bool)> {
        let kept = self.entries.get(..self.len)?;
        let unread = kept.iter().any(|e| e.s <= g && g < e.b && e.lead.is_none());
        match kept.iter().rev().find(|e| e.b <= g) {
            Some(e) => Some((e.plan, unread)),
            None => kept.first().map(|e| (e.plan, true)),
        }
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Writes the history's segments into `out` (oldest first, contiguous) with each kept lead
    /// `[s, B)` replaced by the old plan's segments (rule 2.10): what the walk-back reads. Returns
    /// how many were written; bounded by `out`'s length (a longer list is cut at its oldest end,
    /// which the walk then reads as beyond the history).
    pub fn merge(&self, history: &History, out: &mut [Option<Segment>]) -> usize {
        let mut n = 0;
        let leads = self.entries.get(..self.len).unwrap_or(&[]);
        let mut push = |seg: Option<Segment>| {
            if let Some(seg) = seg {
                if n == out.len() {
                    out.rotate_left(1);
                    n -= 1;
                }
                if let Some(slot) = out.get_mut(n) {
                    *slot = Some(seg);
                    n += 1;
                }
            }
        };
        for h in history.segments() {
            let mut cursor = h.first_output;
            for e in leads.iter().filter(|e| e.s < e.b) {
                let Some(lead) = e.lead else { continue };
                if e.b <= cursor || e.s >= h.end_output {
                    continue;
                }
                push(clip(h, cursor, e.s));
                let (from, to) = (e.s.max(cursor), e.b.min(h.end_output));
                for l in lead.iter().flatten() {
                    push(clip(l, from.max(l.first_output), to.min(l.end_output)));
                }
                cursor = to;
            }
            push(clip(h, cursor, h.end_output));
        }
        n
    }
}

/// `seg` restricted to the output frames `[from, to)` (`None` when empty or outside it).
fn clip(seg: &Segment, from: u64, to: u64) -> Option<Segment> {
    let (from, to) = (from.max(seg.first_output), to.min(seg.end_output));
    if from >= to {
        return None;
    }
    let session = seg.session_at(from).ok()?;
    Some(Segment { first_output: from, end_output: to, session, ..*seg })
}

/// The session position at output frame `frame` among `segments` (oldest first), from the segment
/// holding it, or the nearest segment's edge when none holds it.
pub fn position_among<'a>(segments: impl Iterator<Item = &'a Segment> + Clone, frame: u64) -> Result<Position, MapError> {
    if let Some(s) = segments.clone().find(|s| s.first_output <= frame && frame < s.end_output) {
        return s.session_at(frame);
    }
    let first = segments.clone().next().ok_or(MapError::MissingHistory)?;
    let last = segments.last().ok_or(MapError::MissingHistory)?;
    if frame >= last.end_output { last.session_at(last.end_output - 1) } else { first.session_at(first.first_output) }
}

#[cfg(test)]
mod tests;
