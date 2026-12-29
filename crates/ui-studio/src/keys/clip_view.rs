//! A MIDI clip as the piano roll shows it: its notes and controllers with the sequence indices the
//! note commands address, its loop cycle, and the repeats it draws as ghosts.

use super::*;

/// The clip's track, start tick, length in ticks, notes and name. The notes and controllers are
/// the ones the roll may show and edit: an unlooped clip's events before its left edge (a stored
/// tick before 0) are hidden (ADR 0052 decision 17) and left out, so a view index is not the
/// sequence index note commands address; `note_src` and `ctrl_src` map one to the other.
pub(super) struct ClipView {
    pub(super) track: TrackId,
    pub(super) c0: i64,
    /// The span the roll edits: the arrangement length, or the first pass `0..loop.end` of a looped clip.
    pub(super) len: i64,
    /// The arrangement length in ticks (equal to `len` unless looped).
    pub(super) full: i64,
    /// The loop cycle `(start, end)` in ticks from the clip start, when the clip has a valid loop.
    pub(super) cycle: Option<(i64, i64)>,
    /// How early an event may be put: 0, or the cycle's start before it ([`transit_mix::first_tick`]).
    pub(super) first: i64,
    pub(super) notes: Vec<Note>,
    /// The sequence index of each of `notes`.
    pub(super) note_src: Vec<usize>,
    pub(super) ctrls: Vec<transit_midi::CtrlEvent>,
    /// The sequence index of each of `ctrls`.
    pub(super) ctrl_src: Vec<usize>,
    /// How many of the clip's notes its left edge hides (not in `notes`).
    pub(super) hidden_notes: usize,
    pub(super) name: String,
    /// Unmuted, on an active track: what the roll shows a moving playhead for and follows.
    pub(super) sounds: bool,
}

pub(super) fn clip_view(s: &Session, clip: ClipId) -> Option<ClipView> {
    let (track, c) = s.find_clip(clip)?;
    let ClipContent::Midi { sequence } = &c.content else { return None };
    let c0 = s.tempo.samples_to_ticks(c.start, s.sample_rate);
    let full = s.tempo.samples_to_ticks(c.end(), s.sample_rate) - c0;
    // A valid loop: the roll edits the first pass and the cycle (the tick frame playback and the arranger use).
    let cycle = c
        .looping
        .filter(|l| l.is_valid())
        .map(|l| {
            let frame = transit_mix::loop_frame(s, c.start, l);
            let (origin, f) = (frame.origin, frame.range);
            let o = s.tempo.samples_to_ticks(origin, s.sample_rate);
            let tick = |x: i64| s.tempo.samples_to_ticks(origin.saturating_add(x), s.sample_rate) - o;
            (tick(f.start), tick(f.end))
        })
        .filter(|(a, b)| b > a && *b > 0);
    let len = cycle.map_or(full, |(_, end)| end.min(full));
    let shown = |tick: i64| !transit_mix::left_hidden(c, tick);
    let (note_src, notes): (Vec<usize>, Vec<Note>) = sequence.notes.iter().enumerate().filter(|(_, n)| shown(n.start)).map(|(i, n)| (i, *n)).unzip();
    let (ctrl_src, ctrls) = sequence.ctrls.iter().enumerate().filter(|(_, e)| shown(e.tick)).map(|(i, e)| (i, *e)).unzip();
    let hidden_notes = sequence.notes.len() - note_src.len();
    Some(ClipView {
        track,
        c0,
        len,
        full,
        cycle,
        first: transit_mix::first_tick(s, c),
        notes,
        note_src,
        ctrls,
        ctrl_src,
        hidden_notes,
        name: c.name.clone(),
        sounds: !c.muted && s.track(track).is_some_and(|t| !t.inactive),
    })
}

/// Most ghost notes drawn for a clip's repeats (a degenerate cycle could ask for millions).
pub(super) const MAX_GHOSTS: usize = 4096;
/// Most repeat cycles one frame walks for the ghosts.
const MAX_GHOST_CYCLES: usize = 4096;
/// A ghost repeat is a faint fill with a thin outline. The arranger's `GHOST_ALPHA` reads dim over a dark clip
/// body but near full over the grid (a real note is never fainter than 0.45), so the roll uses its own.
const GHOST_FILL_ALPHA: f32 = 0.16;
const GHOST_LINE_ALPHA: f32 = 0.5;
/// The faintest fill a real note draws with (velocity 0 in `paint_notes`).
pub(super) const NOTE_MIN_ALPHA: f32 = 0.45;

/// The fill and outline of a ghost repeat.
pub(crate) fn ghost_colors() -> (egui::Color32, egui::Color32) {
    (TOKENS.accent.gamma_multiply(GHOST_FILL_ALPHA), TOKENS.accent.gamma_multiply(GHOST_LINE_ALPHA))
}

impl ClipView {
    /// The sequence indices of `want` (each note matched once): the indices note commands address.
    pub(super) fn sources(&self, want: &[Note]) -> Vec<usize> {
        resolve(&self.notes, want).into_iter().map(|i| self.note_src[i]).collect()
    }

    /// The controller at sequence index `index`, when the view shows it.
    pub(super) fn ctrl_at(&self, index: usize) -> Option<&transit_midi::CtrlEvent> {
        self.ctrl_src.iter().position(|i| *i == index).map(|k| &self.ctrls[k])
    }

    /// Which repeat of the loop cycle plays at `tick`: repeat `k` covers `end + (k - 1) * cycle ..
    /// end + k * cycle` up to the arrangement length and sounds the cycle's content `k` cycles later.
    /// 0 where no repeat plays: in the first pass, outside the clip, and for an unlooped clip.
    pub(super) fn repeat_at(&self, tick: i64) -> i64 {
        match self.cycle {
            Some((start, end)) if tick >= end && tick < self.full => (tick - end) / (end - start) + 1,
            _ => 0,
        }
    }

    /// `tick` folded into the editable cycle: in a repeat, the tick whose content it plays (the
    /// inverse of the shift [`ClipView::ghosts`] draws it with); anywhere else `tick` itself.
    pub(super) fn folded(&self, tick: i64) -> i64 {
        tick - self.repeat_at(tick) * self.cycle.map_or(0, |(start, end)| end - start)
    }

    /// The editable part of a clip with repeats (#966): from the clip's start, or the cycle's when a
    /// split or a start trim left that earlier, to the loop's end. `None` with no repeats.
    pub(super) fn editable_cycle(&self) -> Option<(i64, i64)> {
        self.cycle.filter(|&(_, end)| end < self.full).map(|(start, end)| (start.min(0), end))
    }

    /// What following keeps to while the playhead at `tick` is inside a clip with repeats (#966).
    pub(super) fn follow_cycle(&self, tick: i64) -> Option<crate::follow::Cycle> {
        let (lo, end) = self.editable_cycle()?;
        (tick >= 0 && tick < self.full).then(|| crate::follow::Cycle { at: self.folded(tick) as f64, lo: lo as f64, end: end as f64 })
    }

    /// The repeats of a looped clip's cycle from `loop.end` to the arrangement length (ADR 0019): the
    /// notes that start inside the cycle, shifted one cycle per repeat, each cut at its seam and at the end.
    /// Only the repeats that touch the view `view.0..view.1` (ticks) are built, at most `MAX_GHOST_CYCLES`
    /// cycles and `MAX_GHOSTS` notes; the second value is the number of cycles walked.
    pub(super) fn ghosts(&self, view: (i64, i64)) -> (Vec<GhostNote>, usize) {
        let Some((start, end)) = self.cycle else { return (Vec::new(), 0) };
        let cycle = end - start;
        let (lo, hi) = (view.0.max(end), view.1.min(self.full));
        if lo >= hi {
            return (Vec::new(), 0);
        }
        let cycle_notes: Vec<&Note> = self.notes.iter().filter(|n| n.start >= start && n.start < end).collect();
        let mut out = Vec::new();
        // Start at the first repeat in view.
        let first = self.repeat_at(lo);
        let mut walked = 0;
        for k in first.. {
            if end + (k - 1) * cycle >= hi || walked >= MAX_GHOST_CYCLES {
                break;
            }
            walked += 1;
            for n in &cycle_notes {
                let at = n.start + k * cycle;
                if at >= self.full {
                    continue;
                }
                let seam = end + k * cycle;
                out.push(GhostNote { pitch: n.pitch, start: at, length: n.length.min(seam - at).min(self.full - at).max(1) });
                if out.len() >= MAX_GHOSTS {
                    return (out, walked);
                }
            }
        }
        (out, walked)
    }
}

#[cfg(test)]
mod ghost_tests {
    use super::*;

    #[test]
    fn a_degenerate_cycle_on_a_long_clip_walks_a_bounded_number_of_cycles() {
        let bar = PPQ * 4;
        let notes: Vec<Note> =
            (0..500).map(|i| Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: i % 4, length: 1 }).collect();
        let cv = ClipView {
            track: TrackId(1),
            c0: 0,
            len: 4,
            full: 600 * bar,
            cycle: Some((0, 4)),
            first: 0,
            note_src: (0..notes.len()).collect(),
            notes,
            ctrls: Vec::new(),
            ctrl_src: Vec::new(),
            hidden_notes: 0,
            name: String::new(),
            sounds: true,
        };
        let (ghosts, walked) = cv.ghosts((0, 600 * bar));
        assert!(walked <= MAX_GHOST_CYCLES, "walked {walked} cycles");
        assert!(ghosts.len() <= MAX_GHOSTS);
        // Off screen (before the repeats or past the end): nothing is built.
        assert_eq!(cv.ghosts((0, 4)), (Vec::new(), 0));
        assert_eq!(cv.ghosts((600 * bar, 601 * bar)), (Vec::new(), 0));
    }
}

#[cfg(test)]
mod ghost_style_tests {
    use super::*;

    #[test]
    fn a_ghost_paints_fainter_and_outlined_next_to_the_faintest_real_note() {
        let (fill, line) = ghost_colors();
        let faintest_note = TOKENS.accent.gamma_multiply(NOTE_MIN_ALPHA);
        assert_ne!(fill, faintest_note);
        assert!(u32::from(fill.a()) * 2 < u32::from(faintest_note.a()), "the ghost fill is well under any real note's");
        assert!(line.a() > fill.a(), "outlined, so the repeat stays legible");
    }
}
