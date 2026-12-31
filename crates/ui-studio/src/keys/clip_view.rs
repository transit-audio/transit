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
    /// The end can be 0, in a right half split on a bar line and saved by an earlier build: only repeats.
    pub(super) cycle: Option<(i64, i64)>,
    /// How playback repeats that cycle (ADR 0019): every fold and every repeat drawn asks this.
    pub(super) frame: Option<transit_mix::LoopFrame>,
    /// How early an event may be put: 0, or the cycle's start before it ([`transit_mix::first_tick`]).
    pub(super) first: i64,
    /// The last tick the loop's cycle plays ([`transit_mix::last_tick`]).
    pub(super) last: Option<i64>,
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
    let frame = c.looping.filter(|l| l.is_valid()).map(|l| transit_mix::loop_frame(s, c.start, l));
    // A cycle too short for the tick grid can round to no tick at all: shown one tick long.
    let cycle = frame.map(|f| f.cycle_ticks(s)).map(|(a, b)| (a, b.max(a + 1)));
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
        frame,
        first: transit_mix::first_tick(s, c),
        last: transit_mix::last_tick(s, c),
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

/// A position in the clip, in ticks from its start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Place {
    /// Where it is in the arrangement.
    pub(super) rel: i64,
    /// Where what plays there is stored: in a repeat, inside the editable cycle; else `rel`.
    pub(super) at: i64,
    /// In a repeat.
    pub(super) repeat: bool,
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

    /// Session sample `at` in this clip: in a repeat it is folded into the editable cycle as playback
    /// repeats it, outside the clip and in its first pass it is where it is.
    pub(super) fn place(&self, s: &Session, at: Samples) -> Place {
        let rel = s.tempo.samples_to_ticks(at, s.sample_rate) - self.c0;
        match self.frame.filter(|_| rel >= 0 && rel < self.full).map(|f| f.content_at(s, at)) {
            Some((k, tick)) if k > 0 => Place { rel, at: tick, repeat: true },
            _ => Place { rel, at: rel, repeat: false },
        }
    }

    /// Where the repeats after the first begin, in ticks from the clip start, up to its end.
    pub(super) fn dividers<'a>(&'a self, s: &'a Session) -> impl Iterator<Item = i64> + 'a {
        let cycle = self.frame.zip(self.cycle).into_iter();
        cycle.flat_map(move |(f, (start, _))| (2..).map(move |k| f.repeat_tick(s, start, k)).take_while(|t| *t < self.full))
    }

    /// The editable part of a clip with repeats (#966): from the clip's start, or the cycle's when a
    /// split or a start trim left that earlier, to the loop's end. `None` with no repeats.
    pub(super) fn editable_cycle(&self) -> Option<(i64, i64)> {
        self.cycle.filter(|&(_, end)| end < self.full).map(|(start, end)| (start.min(0), end))
    }

    /// What following keeps to while the playhead at `place` is inside a clip with repeats (#966).
    pub(super) fn follow_cycle(&self, place: Place) -> Option<crate::follow::Cycle> {
        let (lo, end) = self.editable_cycle()?;
        (place.rel >= 0 && place.rel < self.full).then_some(crate::follow::Cycle { at: place.at as f64, lo: lo as f64, end: end as f64 })
    }

    /// The repeats of a looped clip's cycle from `loop.end` to the arrangement length (ADR 0019): the
    /// notes that start inside the cycle, shifted one cycle per repeat, each cut at its seam and at the end.
    /// Only the repeats that touch the view `view.0..view.1` (ticks) are built, at most `MAX_GHOST_CYCLES`
    /// cycles and `MAX_GHOSTS` notes; the second value is the number of cycles walked.
    pub(super) fn ghosts(&self, s: &Session, view: (i64, i64)) -> (Vec<GhostNote>, usize) {
        let Some((frame, (start, end))) = self.frame.zip(self.cycle) else { return (Vec::new(), 0) };
        let (lo, hi) = (view.0.max(end), view.1.min(self.full));
        if lo >= hi {
            return (Vec::new(), 0);
        }
        let cycle_notes: Vec<&Note> = self.notes.iter().filter(|n| frame.repeats(s, n.start)).collect();
        let mut out = Vec::new();
        // Start at the first repeat in view.
        let first = frame.content_at(s, s.tempo.tick_to_samples(self.c0.saturating_add(lo), s.sample_rate)).0.max(1);
        let mut walked = 0;
        for k in first.. {
            if frame.repeat_tick(s, start, k) >= hi || walked >= MAX_GHOST_CYCLES {
                break;
            }
            walked += 1;
            let seam = frame.repeat_tick(s, start, k + 1);
            for n in &cycle_notes {
                let at = frame.repeat_tick(s, n.start, k);
                if at >= self.full {
                    continue;
                }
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
        let s = Session::default();
        // Four ticks at 120 BPM and 48 kHz.
        let looping = transit_model::ClipLoop { start: 0, end: 100 };
        let cv = ClipView {
            frame: Some(transit_mix::loop_frame(&s, 0, looping)),
            track: TrackId(1),
            c0: 0,
            len: 4,
            full: 600 * bar,
            cycle: Some((0, 4)),
            first: 0,
            last: Some(3),
            note_src: (0..notes.len()).collect(),
            notes,
            ctrls: Vec::new(),
            ctrl_src: Vec::new(),
            hidden_notes: 0,
            name: String::new(),
            sounds: true,
        };
        let (ghosts, walked) = cv.ghosts(&s, (0, 600 * bar));
        assert!(walked <= MAX_GHOST_CYCLES, "walked {walked} cycles");
        assert!(ghosts.len() <= MAX_GHOSTS);
        // Off screen (before the repeats or past the end): nothing is built.
        assert_eq!(cv.ghosts(&s, (0, 4)), (Vec::new(), 0));
        assert_eq!(cv.ghosts(&s, (600 * bar, 601 * bar)), (Vec::new(), 0));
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
