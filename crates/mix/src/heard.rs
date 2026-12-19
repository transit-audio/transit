//! The mix side of the heard position (ADR 0072, definition 4 and rule 2.2): the change detection
//! and the figure `S` the Player bounds its approximate interval with.
//!
//! Every element that delays audio observes itself, per sub-block (the unit a line is written in),
//! against what it stored itself: a line's tap ([`crate::EdgeTap::step`]) and its line
//! ([`crate::DelayLine::write`]) compare and store the sub-block number, the tap also its read
//! delay, its line and its clamp; a strip latency term ([`Term::see`]) compares and stores its
//! counted figure. Each writes into its own strip ([`StripHeard`], one thread renders a strip at a
//! time), and the audio thread gathers the strips after each sub-block in `observe_raw`'s loop. The
//! engine adds `A` (compared with the previous sub-block's) and the first sub-block of a structural
//! plan, and reports one [`HeardBlock`] per host block. Nothing is carried across plans: a rebuilt
//! element starts with nothing stored, so its first observation is a change. Nothing here
//! allocates, locks or walks the graph again.

/// The first sub-block number. Stored numbers start at 0 ("never"), so `0 + 1` never equals a
/// real sub-block's number and an element's first observation is a change.
pub(crate) const FIRST_SUB: u64 = 2;

/// Render samples over which an edge crossfades to a new delay (`XFADE`): the `XFADE` of the
/// Player's interval `W = 2 × (S_old + S_new) + XFADE + 2 × N` (ADR 0072 rule 2.3).
pub const EDGE_CROSSFADE: usize = crate::delay_line::XFADE;

/// What one strip observed in its latest sub-block: written by the thread rendering it, gathered
/// (and its flag cleared) on the audio thread.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct StripHeard {
    /// A change (definition 4 (a) to (c)) since the last gather.
    pub(crate) changed: bool,
    /// One of the strip's lines resumed from a gap since the last gather (rule 2.3, L4: the
    /// error is then not bounded by `S`).
    pub(crate) gap: bool,
    /// The strip latency terms, each at the larger of its last and its current figure, as the
    /// strip's latest sum counted them.
    pub(crate) terms: usize,
    /// The longest delay each key line before a keyed insert holds, summed, as the strip's latest
    /// processing left them.
    pub(crate) key_lines: usize,
    /// The longest delay any tap of the strip's post-fader line holds, plus the same for its
    /// pre-fader line, as the strip's latest routing left them.
    pub(crate) lines: usize,
}

impl StripHeard {
    /// The strip's flag (cleared) and its part of `S`. A strip that missed the sub-block keeps its
    /// last figures: the delays it holds still bound the age of what it emits next.
    pub(crate) fn take(&mut self) -> (bool, bool, usize) {
        let (changed, gap) = (std::mem::take(&mut self.changed), std::mem::take(&mut self.gap));
        (changed, gap, self.terms.saturating_add(self.key_lines).saturating_add(self.lines))
    }
}

/// A strip latency term's last counted figure (definition 4 (c)): kept by the term itself, apart
/// from a slot's raw latency (which stays the figure the plan request uses).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Term(Option<usize>);

impl Term {
    /// The figure last counted (`None`: never), read by the #614 observation.
    pub(crate) fn last(&self) -> Option<usize> {
        self.0
    }

    /// Observes the figure the strip's sum counts for this term: one compare and one store. A
    /// figure other than the last, or the first, is a change. Adds the larger of the last and the
    /// current figure to the strip's terms, and returns `fig`.
    pub(crate) fn see(&mut self, fig: usize, heard: &mut StripHeard) -> usize {
        let last = self.0.replace(fig);
        heard.changed |= last != Some(fig);
        heard.terms = heard.terms.saturating_add(last.map_or(fig, |l| l.max(fig)));
        fig
    }
}

/// What one host block observed (definition 4, rule 2.2), for the Player's interval and ring.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HeardBlock {
    /// One of the block's sub-blocks was a change (definition 4 (a) to (e)).
    pub changed: bool,
    /// A line resumed from a gap in one of the block's sub-blocks: the change's error is not
    /// bounded by `S` (rule 2.3, L4).
    pub gap: bool,
    /// How many strips (and key entries) resumed from a gap in the block, summed over its
    /// sub-blocks: two strips resuming in one block count two, so a consumer tells them from one
    /// (ADR 0073 rule 3.6, gap identity). One addition per strip.
    pub gaps: u32,
    /// The largest over the block's sub-blocks of the sum of every strip's terms and line holds
    /// (definition 4's `S`, at least: each strip's part is its latest, see [`StripHeard::take`]).
    pub s: usize,
    /// Main's compensation `A` of the block's last sub-block: the device latency with delay
    /// compensation on, the master chain's latency `M` with it off (rule 2.16).
    pub latency: usize,
    /// Delay compensation was on in the block's last sub-block.
    pub compensated: bool,
    /// The render ordinal of the block's first sample (ADR 0058 P.4's `k`; ADR 0072 rule 2.12 and
    /// section 4.2): the Player names the ordinal of the heard sample from it.
    pub ordinal: i64,
    /// The render position of the block's first sample.
    pub position: i64,
    /// The block played: it rendered with the transport moving, so its samples were counted.
    pub playing: bool,
}

/// One sub-block's gather over the strips and key lines.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct HeardSum {
    pub(crate) changed: bool,
    pub(crate) gap: bool,
    pub(crate) gaps: u32,
    pub(crate) s: usize,
}

impl HeardSum {
    /// One OR and one addition per strip (or key entry), and the gap flag's OR.
    pub(crate) fn add(&mut self, (changed, gap, s): (bool, bool, usize)) {
        self.changed |= changed;
        self.gap |= gap;
        self.gaps = self.gaps.saturating_add(u32::from(gap));
        self.s = self.s.saturating_add(s);
    }
}

/// The engine's part: the sub-block counter, `A` of the previous sub-block, a structural plan not
/// yet rendered, and the host block's report.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EngineHeard {
    sub: u64,
    /// No sub-block has rendered with a plan since the engine was made: every element is new
    /// and holds no samples (lines zeroed, instances fresh, nothing sent to outboard gear), so
    /// the first sub-block's first observations are seeds (ADR 0072 rule 2.3: a stream
    /// generation's first block opens no interval).
    fresh: bool,
    structural: bool,
    last: Option<usize>,
    block: HeardBlock,
}

impl Default for EngineHeard {
    fn default() -> Self {
        EngineHeard { sub: FIRST_SUB - 1, fresh: true, structural: false, last: None, block: HeardBlock::default() }
    }
}

impl EngineHeard {
    /// Audio thread: the next sub-block's number.
    pub(crate) fn next_sub(&mut self) -> u64 {
        self.sub = self.sub.saturating_add(1);
        self.sub
    }

    /// A structural plan was adopted: its first sub-block is a change (definition 4 (e)).
    pub(crate) fn structural(&mut self) {
        self.structural = true;
    }

    /// A host block starts.
    pub(crate) fn begin_block(&mut self) {
        self.block = HeardBlock::default();
    }

    /// The host block's first sub-block starts at render ordinal `ordinal` and render position
    /// `position`, playing or not (ADR 0072 rule 2.12 with ADR 0058 P.4).
    pub(crate) fn first(&mut self, ordinal: i64, position: i64, playing: bool) {
        self.block.ordinal = ordinal;
        self.block.position = position;
        self.block.playing = playing;
    }

    /// A sub-block rendered with the active plan ends: the strips' gather, its `A` (one compare
    /// with the previous sub-block's, definition 4 (d)) and the structural flag (e).
    pub(crate) fn end_sub(&mut self, sum: HeardSum, latency: usize, compensated: bool) {
        let a_moved = self.last != Some(latency);
        self.last = Some(latency);
        let structural = std::mem::take(&mut self.structural);
        let b = &mut self.block;
        // The engine's first sub-block seeds every element it observes.
        if !std::mem::take(&mut self.fresh) {
            b.changed |= sum.changed || a_moved || structural;
            b.gap |= sum.gap;
            b.gaps = b.gaps.saturating_add(sum.gaps);
        }
        b.s = b.s.max(sum.s);
        b.latency = latency;
        b.compensated = compensated;
    }

    pub(crate) fn block(&self) -> HeardBlock {
        self.block
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_term_marks_its_first_observation_and_each_change() {
        let mut h = StripHeard::default();
        let mut t = Term::default();
        assert_eq!(t.see(10, &mut h), 10);
        assert!(h.take().0, "the first observation is a change");
        h.terms = 0;
        t.see(10, &mut h);
        assert_eq!(h.take(), (false, false, 10));
        h.terms = 0;
        t.see(4, &mut h);
        assert_eq!(h.take(), (true, false, 10), "S counts the larger of the last and the current figure");
    }

    #[test]
    fn the_engine_marks_a_changed_total_and_a_structural_plan_once() {
        let mut e = EngineHeard::default();
        assert_eq!(e.next_sub(), FIRST_SUB);
        e.begin_block();
        e.end_sub(HeardSum { changed: true, gap: false, gaps: 0, s: 0 }, 0, true);
        assert!(!e.block().changed, "the engine's first sub-block seeds (a stream's first block opens no interval)");
        e.begin_block();
        e.end_sub(HeardSum::default(), 3, true);
        assert!(e.block().changed, "A moved");
        e.begin_block();
        e.end_sub(HeardSum::default(), 3, true);
        assert!(!e.block().changed);
        e.structural();
        e.begin_block();
        e.end_sub(HeardSum::default(), 3, true);
        e.end_sub(HeardSum::default(), 3, true);
        assert!(e.block().changed, "the structural plan's first sub-block");
        e.begin_block();
        e.end_sub(HeardSum::default(), 3, true);
        assert!(!e.block().changed, "only its first sub-block");
        e.begin_block();
        let mut two = HeardSum::default();
        two.add((true, true, 1));
        two.add((false, true, 2));
        e.end_sub(HeardSum { changed: false, gap: false, gaps: 0, s: 7 }, 5, true);
        e.end_sub(two, 5, true);
        assert_eq!(
            e.block(),
            HeardBlock { changed: true, gap: true, gaps: 2, s: 7, latency: 5, compensated: true, ..HeardBlock::default() },
            "two strips resumed: two gaps"
        );
    }
}
