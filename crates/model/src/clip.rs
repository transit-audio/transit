//! Clips: windows onto audio sources or MIDI sequences, placed on a playlist.

use crate::clip_map::MAX_ANCHOR;
use crate::fade_law::ClipFades;
use crate::gain_lane::{GainCursor, gain_value_at, is_sorted_by_time};
use crate::{ClipId, MAX_NAME_CHARS, SourceId, truncate_chars};
use transit_math::gain::{CLIP_CAP_DB, db_to_gain_f64_unrounded};
use transit_midi::Sequence;
use transit_time::{MAX_POSITION, Range, Samples};

/// Fade curve shapes (Pro Tools offers standard, equal-power, S-curve and custom presets).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub enum FadeShape {
    Linear,
    #[default]
    EqualPower,
    SCurve,
    Exponential,
    Logarithmic,
}

impl FadeShape {
    pub const ALL: [FadeShape; 5] = [FadeShape::Linear, FadeShape::EqualPower, FadeShape::SCurve, FadeShape::Exponential, FadeShape::Logarithmic];

    /// Fade-in gain at `t` ∈ [0,1] (fade-outs use `gain(1 - t)`).
    pub fn gain(self, t: f32) -> f32 {
        let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
        match self {
            FadeShape::Linear => t,
            FadeShape::EqualPower => (t * std::f32::consts::FRAC_PI_2).sin(),
            FadeShape::SCurve => 0.5 - 0.5 * (t * std::f32::consts::PI).cos(),
            FadeShape::Exponential => t * t * t,
            FadeShape::Logarithmic => 1.0 - (1.0 - t) * (1.0 - t) * (1.0 - t),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            FadeShape::Linear => "Linear",
            FadeShape::EqualPower => "Equal Power",
            FadeShape::SCurve => "S-Curve",
            FadeShape::Exponential => "Exponential",
            FadeShape::Logarithmic => "Logarithmic",
        }
    }

    pub fn from_id(s: &str) -> Option<FadeShape> {
        let s = s.to_ascii_lowercase().replace(['-', '_', ' '], "");
        FadeShape::ALL.into_iter().find(|f| f.label().to_ascii_lowercase().replace(['-', ' '], "") == s)
    }
}

/// A fade at a clip boundary, `len` samples long.
#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Fade {
    pub len: Samples,
    pub shape: FadeShape,
    /// Continuous bend (-1..1); zero preserves the original shape exactly.
    #[serde(default)]
    pub curvature: f32,
}

impl Fade {
    /// The fade's `f32` curve at `t` ∈ [0, 1], with fixed zero/unity endpoints. Not a clip gain
    /// evaluator: clip fades are rendered and drawn through [`crate::fade_law`] (ADR 0058, decision
    /// 13); this curve stays for what is defined by it (the curvature drag's inverse below and the
    /// built-in instruments' curve tables in `transit-dsp`).
    pub fn gain(self, t: f32) -> f32 {
        let base = self.shape.gain(t);
        let curvature = if self.curvature.is_finite() { self.curvature.clamp(-1.0, 1.0) } else { 0.0 };
        if curvature == 0.0 || base <= 0.0 || base >= 1.0 {
            return base;
        }
        let weighted = base * (curvature * 4.0).exp2();
        weighted / (weighted + 1.0 - base)
    }

    /// Invert the bend at the midpoint so a vertical drag follows the pointer.
    pub fn curvature_for_midpoint_gain(self, gain: f32) -> f32 {
        let gain = if gain.is_finite() { gain.clamp(0.001, 0.999) } else { self.gain(0.5) };
        let base = self.shape.gain(0.5);
        (((gain / (1.0 - gain)).log2() - (base / (1.0 - base)).log2()) / 4.0).clamp(-1.0, 1.0)
    }

    pub fn sanitize(&mut self) {
        self.curvature = if self.curvature.is_finite() { self.curvature.clamp(-1.0, 1.0) } else { 0.0 };
    }
}

/// What a clip plays.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ClipContent {
    /// Audio from `source`: source frame `offset` is read at clip time `anchor`, and the clip time
    /// around it at the clip's rate (ADR 0056 decision 5, [`Clip::source_pos`]). The anchor is 0 for
    /// every clip at rate 1 (the normal form) and is not written while 0, so a session without
    /// re-anchored clips saves as before.
    Audio {
        source: SourceId,
        offset: Samples,
        #[serde(default, skip_serializing_if = "is_zero")]
        anchor: Samples,
    },
    /// MIDI notes, with ticks relative to the clip start.
    Midi { sequence: Sequence },
}

/// A clip's loop range (ADR 0019): the part of the clip that repeats once playback reaches its
/// end. Samples from the clip start, the unit of [`Clip::length`]; `start` may be negative after
/// a start trim. A clip plays `0..end` once, then cycles `start..end` until its length runs out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClipLoop {
    pub start: Samples,
    pub end: Samples,
}

/// The shortest loop cycle (samples): about 1.3 ms at 48 kHz. A shorter one would spin thousands
/// of cycles per audio block for no musical purpose.
pub const MIN_CYCLE: Samples = 64;

/// The smallest stretch a clip plays at: ADR 0056 decision 5.2 bounds the rate `q = 1 / stretch` to
/// [1/32, 32], the clip reader's domain. The commands keep the stretch within 0.05..20; only a
/// hand-edited file can hold one outside, and [`Clip::sanitize`] clamps it.
pub const MIN_STRETCH: f64 = 1.0 / 32.0;
/// The largest stretch a clip plays at (decision 5.2, as [`MIN_STRETCH`]).
pub const MAX_STRETCH: f64 = 32.0;

/// A stretch within 1e-9 of 1 is exactly 1 (#604): arithmetic that should come back to 1 (Conform to
/// Tempo after a tempo change and its inverse) can land one ulp away, and only an exact 1 reads the
/// file directly. Every place that writes a stretch passes it through here.
pub fn snap_stretch(stretch: f64) -> f64 {
    if (stretch - 1.0).abs() < 1e-9 { 1.0 } else { stretch }
}

impl ClipLoop {
    /// One cycle's length (samples); a valid loop has `start < end`.
    pub fn cycle(self) -> Samples {
        self.end.saturating_sub(self.start)
    }

    pub fn is_valid(self) -> bool {
        self.end > 0 && self.cycle() >= MIN_CYCLE
    }
}

/// [`Clip::content_pos`] of a clip looping over `looping`: also what a disk-backed source's
/// streamer maps clip time with (ADR 0035), so both read the same content.
pub(crate) fn content_pos(looping: Option<ClipLoop>, rel: Samples) -> Samples {
    match looping {
        Some(l) if l.is_valid() && rel >= l.end => l.start.saturating_add((rel - l.start).rem_euclid(l.cycle())),
        _ => rel,
    }
}

/// A clip on a playlist.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Clip {
    pub id: ClipId,
    pub name: String,
    /// Timeline start (samples).
    pub start: Samples,
    /// Length (samples, > 0).
    pub length: Samples,
    pub content: ClipContent,
    /// Piano-roll view/editing aid; does not change the performed MIDI stream.
    #[serde(default)]
    pub scale_mode: transit_midi::scale::ScaleMode,
    /// Static clip gain in dB.
    #[serde(default)]
    pub gain_db: f32,
    /// Clip gain envelope breakpoints: (offset from clip start, dB). Empty = flat `gain_db`.
    #[serde(default)]
    pub gain_env: Vec<(Samples, f32)>,
    #[serde(default)]
    pub fade_in: Fade,
    #[serde(default)]
    pub fade_out: Fade,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub edit_locked: bool,
    #[serde(default)]
    pub time_locked: bool,
    #[serde(default)]
    pub rating: u8,
    /// Sync point offset from clip start.
    #[serde(default)]
    pub sync_point: Samples,
    /// Optional colour override (RGB).
    #[serde(default)]
    pub color: Option<[u8; 3]>,
    /// Elastic / Vari-speed ratio (1.0 = none) — applied by rendered processing.
    #[serde(default = "one")]
    pub stretch: f64,
    /// Reversed playback (AudioSuite Reverse renders into a new source; this is for previews).
    #[serde(default)]
    pub group: Option<u64>,
    /// Marks the clips made by `clip.loop` (the origin and its copies share one id), so
    /// `clip.unloop` still recognises the loop after the source's content is edited.
    #[serde(default)]
    pub loop_id: Option<u64>,
    /// The loop range inside the clip (ADR 0019); `None` plays the clip once. While set, `length`
    /// may exceed the source and the content cycles modulo the range.
    #[serde(default)]
    pub looping: Option<ClipLoop>,
    /// The take this clip belongs to when it is part of a take stack (#25, ADR 0039): shown as
    /// "Take n" on the track's take lanes, 1 for the first take. Recording writes it; a take
    /// command writes it for clips that had none. Not written while unset, so files without take
    /// stacks stay as older builds wrote them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take: Option<u32>,
    /// The fade lengths of the whole take this clip is a piece of, where a take cut clamped them
    /// (#25, ADR 0039). Choosing a shorter take inside a take cuts the take at the shorter one's
    /// edges, and a fade that crosses a cut is clamped to its piece; when the pieces are joined
    /// again (the take is chosen back), the joined clip gets these lengths back. Not written
    /// while unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whole_fades: Option<WholeFades>,
}

/// Fade lengths of a whole take, kept on its pieces ([`Clip::whole_fades`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct WholeFades {
    /// The take's fade-in length, measured from the start of its first piece.
    pub fade_in: Samples,
    /// The take's fade-out length, measured back from the end of its last piece.
    pub fade_out: Samples,
}

fn one() -> f64 {
    1.0
}

fn is_zero(v: &Samples) -> bool {
    *v == 0
}

impl Clip {
    pub fn audio(id: ClipId, name: impl Into<String>, source: SourceId, offset: Samples, start: Samples, length: Samples) -> Clip {
        Clip {
            id,
            name: name.into(),
            start,
            length: length.max(1),
            content: ClipContent::Audio { source, offset, anchor: 0 },
            scale_mode: Default::default(),
            gain_db: 0.0,
            gain_env: Vec::new(),
            fade_in: Fade::default(),
            fade_out: Fade::default(),
            muted: false,
            edit_locked: false,
            time_locked: false,
            rating: 0,
            sync_point: 0,
            color: None,
            stretch: 1.0,
            group: None,
            loop_id: None,
            looping: None,
            take: None,
            whole_fades: None,
        }
    }

    pub fn midi(id: ClipId, name: impl Into<String>, start: Samples, length: Samples, sequence: Sequence) -> Clip {
        let mut c = Clip::audio(id, name, SourceId(0), 0, start, length);
        c.content = ClipContent::Midi { sequence };
        c
    }

    pub fn end(&self) -> Samples {
        self.start.saturating_add(self.length)
    }

    pub fn range(&self) -> Range {
        Range { start: self.start, end: self.end() }
    }

    pub fn is_audio(&self) -> bool {
        matches!(self.content, ClipContent::Audio { .. })
    }

    /// The audio source this clip plays (None for MIDI clips).
    pub fn source(&self) -> Option<SourceId> {
        match self.content {
            ClipContent::Audio { source, .. } => Some(source),
            ClipContent::Midi { .. } => None,
        }
    }

    /// Offset into the audio file (0 for MIDI).
    pub fn source_offset(&self) -> Samples {
        match self.content {
            ClipContent::Audio { offset, .. } => offset,
            ClipContent::Midi { .. } => 0,
        }
    }

    /// Where in the clip's content `rel` samples of clip time play: `rel` until the loop's end,
    /// then the cycle. Integer math only, so the audio thread can call it every block.
    pub fn content_pos(&self, rel: Samples) -> Samples {
        content_pos(self.looping, rel)
    }

    /// The clip-time start of every cycle boundary in `from..to`: where cycle 1, 2, ... begin.
    /// Empty for an unlooped clip. Draws the divider ticks.
    pub fn cycle_starts(&self, from: Samples, to: Samples) -> impl Iterator<Item = Samples> + use<> {
        let l = self.looping.filter(|l| l.is_valid());
        let to = to.min(self.length);
        let (first, step) = l.map_or((Samples::MAX, 1), |l| (l.end, l.cycle()));
        let skip = if from > first { (from - first + step - 1) / step } else { 0 };
        let first = first.saturating_add(skip.saturating_mul(step));
        std::iter::successors(Some(first), move |x| x.checked_add(step)).take_while(move |x| *x < to)
    }

    /// Set the loop range, clamped to a valid one inside `0..length`; `None` clears it.
    pub fn set_loop(&mut self, range: Option<ClipLoop>) {
        self.looping = range.filter(|l| l.is_valid());
    }

    /// The clip's gain at clip sample `rel` (ADR 0058, decision 13): the static gain, the envelope and
    /// both fades, as the render applies it. A caller outside `0..length` gets the value at the
    /// nearest end. For many samples, prepare [`Clip::gain_eval`] once.
    pub fn gain_at(&self, rel: Samples) -> f32 {
        self.gain_eval().at(rel)
    }

    /// [`Clip::gain_at`] with temporary fades in place of the clip's own, keeping its gain and
    /// envelope: what a drag preview draws, without modifying the clip or rebuilding media.
    pub fn gain_at_with_fades(&self, rel: Samples, fade_in: Fade, fade_out: Fade) -> f32 {
        ClipGain::new(self, fade_in, fade_out, None).at(rel)
    }

    /// The clip's gain path with its own fades, prepared for many samples ([`ClipGain`]).
    pub fn gain_eval(&self) -> ClipGain<'_> {
        ClipGain::new(self, self.fade_in, self.fade_out, None)
    }

    /// The clip's gain in dB at clip sample `rel`: the static gain plus the envelope's value, summed
    /// in `f64` and rounded once to `f32` (ADR 0058, decision 13; no fades). What an edit stores when
    /// it writes the played gain as a point.
    pub fn gain_db_at(&self, rel: Samples) -> f32 {
        (f64::from(self.gain_db) + envelope_value(&self.gain_env, rel)) as f32
    }

    /// Move the start edge to `new_start` keeping material anchored (trim start).
    ///
    /// An audio clip's new clip time 0 is its old content time `phase`, so its anchor moves `phase`
    /// earlier and its offset stays (ADR 0056 decision 5.4): the same source positions at any rate.
    /// At rate 1 the normal form then folds the anchor back into the offset, as before (#554).
    pub fn trim_start_to(&mut self, new_start: Samples) {
        let new_start = new_start.min(self.end() - 1);
        let delta = new_start - self.start;
        // Trimming into a later cycle starts the clip at that cycle's phase, not further into the file.
        let phase = if delta > 0 { self.content_pos(delta) } else { delta };
        if let ClipContent::Audio { anchor, .. } = &mut self.content {
            // Outside i64 is outside the anchor's bound too: the command's domain check refuses it.
            *anchor = anchor.checked_sub(phase).unwrap_or(if phase > 0 { Samples::MIN } else { Samples::MAX });
        }
        self.normalize();
        // MIDI note ticks are re-anchored by the engine, which knows the tempo map.
        self.length -= delta;
        self.start = new_start;
        // Audio loops are in clip time, so they move with the start. A MIDI loop moves
        // when the engine re-anchors its notes (the loop and the notes must shift together).
        if !matches!(self.content, ClipContent::Midi { .. }) {
            self.shift_loop(phase);
        }
        if self.sync_point != 0 {
            self.sync_point = self.sync_point.saturating_sub(delta);
        }
        self.drop_stray_sync();
        self.clamp_fades();
        // Keep the gain at the cut when earlier breakpoints are dropped.
        if self.gain_env.iter().any(|&(t, _)| t < delta) && self.gain_env.iter().all(|&(t, _)| t != delta) {
            // The envelope's value at the cut, rounded once to f32 dB (ADR 0058, decision 13).
            self.gain_env.insert(0, (delta, envelope_db(&self.gain_env, delta)));
        }
        self.gain_env.retain(|&(t, _)| t >= delta);
        self.gain_env.iter_mut().for_each(|(t, _)| *t = t.saturating_sub(delta));
    }

    /// Whether the clip's left edge hides something it holds (ADR 0052 decision 17): a MIDI clip that
    /// is not validly looped with a note or controller at a stored tick before 0. Playback's rule is
    /// `transit_mix::left_hidden`; this is the same test for the session's `needs`.
    pub fn holds_left_hidden(&self) -> bool {
        let ClipContent::Midi { sequence } = &self.content else { return false };
        !self.looping.is_some_and(ClipLoop::is_valid) && (sequence.notes.iter().any(|n| n.start < 0) || sequence.ctrls.iter().any(|c| c.tick < 0))
    }

    /// Move the loop range `delta` samples earlier (a start trim of `delta`); clears it if the trim
    /// left no cycle.
    pub fn shift_loop(&mut self, delta: Samples) {
        if let Some(l) = &mut self.looping {
            l.start = l.start.saturating_sub(delta);
            l.end = l.end.saturating_sub(delta);
        }
        self.looping = self.looping.filter(|l| l.is_valid());
    }

    /// Move the end edge to `new_end`.
    pub fn trim_end_to(&mut self, new_end: Samples) {
        let new_end = new_end.max(self.start + 1);
        self.length = new_end - self.start;
        self.drop_stray_sync();
        self.clamp_fades();
    }

    /// Keep both fades within the clip.
    pub fn clamp_fades(&mut self) {
        self.fade_in.len = self.fade_in.len.clamp(0, self.length);
        self.fade_out.len = self.fade_out.len.clamp(0, self.length);
    }

    /// A sync point (0 means none) that a trim left outside the clip no longer marks anything.
    fn drop_stray_sync(&mut self) {
        if !(0..self.length).contains(&self.sync_point) {
            self.sync_point = 0;
        }
    }

    /// Repair a clip read from a file: positions and lengths within ±[`MAX_POSITION`], as commands
    /// keep theirs, fades within the clip, a name that can be drawn, and a usable gain and stretch.
    pub fn sanitize(&mut self) {
        // Take numbers start at 1; a 0 from a hand-edited file means no take.
        self.take = self.take.filter(|n| *n > 0);
        if let Some(w) = &mut self.whole_fades {
            w.fade_in = w.fade_in.clamp(0, MAX_POSITION);
            w.fade_out = w.fade_out.clamp(0, MAX_POSITION);
        }
        bound(&mut self.start);
        self.length = self.length.clamp(1, MAX_POSITION);
        bound(&mut self.sync_point);
        self.gain_env.iter_mut().for_each(|(at, _)| bound(at));
        // Sorted stably by time, so breakpoints sharing a time keep their order (ADR 0056 decision
        // 9.2): the gain evaluator reads only a sorted envelope (ADR 0058, decision 2).
        self.gain_env.sort_by_key(|&(at, _)| at);
        match &mut self.content {
            // An anchor past +-2^46 only comes from a hand edit (ADR 0056 decision 5.5): it is reset
            // and [`Clip::sanitize_noting`] says so.
            ClipContent::Audio { anchor, .. } if !(-MAX_ANCHOR..=MAX_ANCHOR).contains(anchor) => *anchor = 0,
            ClipContent::Audio { .. } => {}
            ClipContent::Midi { sequence } => bound_sequence(sequence),
        }
        self.clamp_fades();
        if let Some(l) = &mut self.looping {
            bound(&mut l.start);
            bound(&mut l.end);
        }
        self.looping = self.looping.filter(|l| l.is_valid());
        self.fade_in.sanitize();
        self.fade_out.sanitize();
        truncate_chars(&mut self.name, MAX_NAME_CHARS);
        if !self.gain_db.is_finite() {
            self.gain_db = 0.0;
        }
        if !self.stretch.is_finite() || self.stretch <= 0.0 {
            self.stretch = 1.0;
        }
        self.stretch = snap_stretch(self.stretch.clamp(MIN_STRETCH, MAX_STRETCH));
        // The normal form at rate 1 (ADR 0056 decision 5.3), then the offset's bound.
        self.normalize();
        if let ClipContent::Audio { offset, .. } = &mut self.content {
            bound(offset);
        }
    }

    /// [`Clip::sanitize`], and the load notes to show when it had to clamp the clip's stretch into
    /// [`MIN_STRETCH`]..[`MAX_STRETCH`] (ADR 0056 decision 5.2; a clip outside them could not play)
    /// or reset an anchor outside +-2^46 (decision 5.5).
    pub fn sanitize_noting(&mut self) -> Vec<String> {
        let before = self.stretch;
        let anchor = self.anchor();
        self.sanitize();
        let mut notes = Vec::new();
        if before.is_finite() && before > 0.0 && !(MIN_STRETCH..=MAX_STRETCH).contains(&before) {
            notes.push(format!(
                "clip \"{}\": its stretch {before} was outside what a clip can play (1/32 to 32, a speed of 1/32 to 32 times), so it was set to {}",
                self.name, self.stretch
            ));
        }
        if !(-MAX_ANCHOR..=MAX_ANCHOR).contains(&anchor) {
            notes.push(format!(
                "clip \"{}\": its anchor {anchor} was outside what a clip can hold (2^46 samples either way), so it was reset and its audio now starts from its source offset",
                self.name
            ));
        }
        notes
    }
}

/// The session load note for a clip on track `track` whose stretch or anchor [`Clip::sanitize_noting`]
/// repaired (`note` is its note).
pub fn clip_load_note(track: &str, note: &str) -> String {
    format!("track \"{track}\", {note}")
}

/// Whether `note`, a session load note, says a clip on track `track` had its stretch clamped or its
/// anchor reset ([`clip_load_note`]): what an import of that track passes on.
pub fn is_clip_load_note(note: &str, track: &str) -> bool {
    note.strip_prefix(&clip_load_note(track, "clip \"")).is_some_and(|rest| rest.contains("\": its stretch ") || rest.contains("\": its anchor "))
}

pub(crate) fn bound(at: &mut Samples) {
    *at = (*at).clamp(-MAX_POSITION, MAX_POSITION);
}

pub(crate) fn bound_sequence(s: &mut Sequence) {
    for n in &mut s.notes {
        bound(&mut n.start);
        n.length = n.length.clamp(1, MAX_POSITION);
    }
    s.ctrls.iter_mut().for_each(|c| bound(&mut c.tick));
}

/// The value in dB of the clip gain envelope `env` at clip sample `at` (ADR 0058, decisions 2 and 13),
/// in `f64`: the shared gain-lane evaluator with clip time as the position, 0 for an empty envelope.
/// An envelope whose points are not sorted by time is not read (0 dB): [`Clip::sanitize`] sorts every
/// envelope it loads and the edit commands keep them sorted, so only a hand-built clip can hold one.
fn envelope_value(env: &[(Samples, f32)], at: Samples) -> f64 {
    if !is_sorted_by_time(env) {
        return 0.0;
    }
    gain_value_at(env, at, false).unwrap_or(0.0)
}

/// [`envelope_value`] rounded once to `f32` dB: the value an edit stores when it inserts a point from
/// the envelope (a start trim's or a split's cut point, copy and paste of clip gain, the coalescing
/// commands and volume automation to clip gain), so an inserted point takes the played value.
pub fn envelope_db(env: &[(Samples, f32)], at: Samples) -> f32 {
    envelope_value(env, at) as f32
}

/// `E64`, a clip's envelope and static gain in dB converted unrounded (ADR 0058, decisions 3 and 13):
/// exactly 0.0 at or below −144 dB (and for NaN), capped at +48 dB.
#[inline]
fn envelope_gain(db: f64) -> f64 {
    db_to_gain_f64_unrounded(db, CLIP_CAP_DB)
}

/// `k0 + i`, saturating.
#[inline]
fn offset(k0: Samples, i: usize) -> Samples {
    k0.saturating_add(i64::try_from(i).unwrap_or(i64::MAX))
}

/// A clip's gain path prepared for many samples (ADR 0058, decision 13): the one evaluator the
/// renderer, the waveform, the fade overlay and drag previews read. For clip sample `k` (moved into
/// `0..length`) the gain is `((E64(k) · Fin(k)) · Fout(k))` in `f64`, rounded once to `f32`, where
/// `E64(k)` converts `gain_db + env(k)` (summed in `f64`; exactly 0.0 at or below −144 dB, capped at
/// +48 dB) and `Fin`, `Fout` are the closed fade law's factors ([`ClipFades`]). So 0 dB with no fade
/// and no envelope is exactly 1.0, and a fade's zero sample or the floor is exactly 0.0.
///
/// The envelope is evaluated per sample by the gain-lane evaluator ([`crate::gain_lane`]) with clip
/// time as the position, crossing a group of breakpoints sharing a time in one step through the
/// plan's group index when given one (the index changes cost, never a value). An envelope that is not
/// sorted by time is not read ([`envelope_db`]). Allocation-free: the audio thread builds one per
/// clip per block.
#[derive(Debug, Clone, Copy)]
pub struct ClipGain<'a> {
    /// The read's length: its fades run over `0..length` (the clip's own, or a continued read's).
    length: Samples,
    /// How much later the read's clip time is than the clip's at the same source position: the
    /// envelope is read at `k - shift` (0 for the clip as stored; ADR 0066 section 7).
    shift: Samples,
    /// The clip's last sample, where the envelope position is held past the clip's end.
    env_last: Samples,
    gain_db: f64,
    /// The envelope read: empty when the clip has none or its points are not sorted by time.
    env: &'a [(Samples, f32)],
    index: Option<&'a [u32]>,
    /// `E64` without an envelope: one constant per clip.
    fixed: f64,
    fades: ClipFades,
}

impl<'a> ClipGain<'a> {
    /// `clip`'s gain path with the fades `fade_in` and `fade_out`; `index` is the group index of the
    /// clip's envelope (the plan compiler's, which exists only for a sorted envelope), or `None`, and
    /// then the envelope's order is checked here once.
    pub fn new(clip: &'a Clip, fade_in: Fade, fade_out: Fade, index: Option<&'a [u32]>) -> Self {
        Self::shifted(clip, clip.length, 0, fade_in, fade_out, index)
    }

    /// A read of `clip` that runs `length` samples with the fades `fade_in` and `fade_out` over that
    /// length, and reads `clip`'s static gain and envelope at clip time `k - shift` (held inside the
    /// clip): a continued clip (ADR 0066 section 7), whose stream map and fades are the plan's it
    /// was made under. `shifted(clip, clip.length, 0, ..)` is [`Self::new`], sample for sample.
    pub fn shifted(clip: &'a Clip, length: Samples, shift: Samples, fade_in: Fade, fade_out: Fade, index: Option<&'a [u32]>) -> Self {
        let env = clip.gain_env.as_slice();
        let read = !env.is_empty() && (index.is_some() || is_sorted_by_time(env));
        let gain_db = f64::from(clip.gain_db);
        ClipGain {
            length: length.max(1),
            shift,
            env_last: clip.length.max(1) - 1,
            gain_db,
            env: if read { env } else { &[] },
            index: index.filter(|_| read),
            fixed: envelope_gain(gain_db),
            fades: ClipFades::new(length, fade_in, fade_out),
        }
    }

    /// The envelope's position for the read's clip sample `k`.
    #[inline]
    fn env_pos(&self, k: Samples) -> Samples {
        k.saturating_sub(self.shift).clamp(0, self.env_last)
    }

    #[inline]
    fn product(&self, e: f64, k: Samples) -> f32 {
        let (fin, fout) = self.fades.at(k);
        ((e * fin) * fout) as f32
    }

    /// The gain at clip sample `k` (moved into `0..length`): one binary search for the envelope.
    pub fn at(&self, k: Samples) -> f32 {
        let k = k.clamp(0, self.length - 1);
        let e = if self.env.is_empty() {
            self.fixed
        } else {
            envelope_gain(self.gain_db + gain_value_at(self.env, self.env_pos(k), false).unwrap_or(0.0))
        };
        self.product(e, k)
    }

    /// The gains of the consecutive clip samples `k0..k0 + out.len()` into `out`, each exactly
    /// [`Self::at`]: one binary search, then the envelope's cursor walks forward (at most one group
    /// crossing a sample). Without an envelope, a run outside both fades is one constant. Returns the
    /// most steps the envelope's cursor took for one sample (decision 2's bound, at most one: what a
    /// test counts; the render ignores it).
    pub fn fill(&self, k0: Samples, out: &mut [f32]) -> usize {
        let last = self.length - 1;
        let k1 = offset(k0, out.len());
        if self.env.is_empty() {
            if k0 >= self.fades.in_end() && k1 <= self.fades.out_start() {
                // Both factors are exactly 1 here: the product is `fixed` itself.
                out.fill(self.fixed as f32);
                return 0;
            }
            for (i, o) in out.iter_mut().enumerate() {
                *o = self.product(self.fixed, offset(k0, i).clamp(0, last));
            }
            return 0;
        }
        let mut cursor = GainCursor::seek(self.env, self.env_pos(k0.clamp(0, last)));
        let mut most = 0;
        for (i, o) in out.iter_mut().enumerate() {
            let k = offset(k0, i).clamp(0, last);
            let ke = self.env_pos(k);
            most = most.max(cursor.advance(self.env, self.index, ke));
            let db = self.gain_db + cursor.value(self.env, ke, false).unwrap_or(0.0);
            *o = self.product(envelope_gain(db), k);
        }
        most
    }
}

#[cfg(test)]
#[path = "clip_gain_tests.rs"]
mod gain_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use transit_math::gain::db_to_gain;

    fn looped(start: Samples, end: Samples, length: Samples) -> Clip {
        let mut c = Clip::audio(ClipId(1), "c", SourceId(1), 0, 0, length);
        c.set_loop(Some(ClipLoop { start, end }));
        c
    }

    #[test]
    fn content_position_wraps_modulo_the_loop_range() {
        let c = looped(100, 400, 2000);
        assert_eq!(c.content_pos(0), 0);
        assert_eq!(c.content_pos(399), 399);
        assert_eq!(c.content_pos(400), 100, "the seam");
        assert_eq!(c.content_pos(699), 399);
        assert_eq!(c.content_pos(700), 100);
        assert_eq!(c.content_pos(1999), 100 + (1999 - 100) % 300);
        let mut plain = c.clone();
        plain.set_loop(None);
        assert_eq!(plain.content_pos(1999), 1999);
        // An invalid range is no loop.
        plain.set_loop(Some(ClipLoop { start: 5, end: 5 }));
        assert!(plain.looping.is_none());
    }

    #[test]
    fn cycle_starts_lists_the_seams_inside_the_length() {
        let c = looped(0, 400, 1000);
        assert_eq!(c.cycle_starts(0, 1000).collect::<Vec<_>>(), vec![400, 800]);
        assert_eq!(c.cycle_starts(500, 1000).collect::<Vec<_>>(), vec![800]);
        assert_eq!(c.cycle_starts(0, 600).collect::<Vec<_>>(), vec![400]);
        let mut plain = c.clone();
        plain.set_loop(None);
        assert_eq!(plain.cycle_starts(0, 1000).count(), 0);
    }

    #[test]
    fn a_start_trim_moves_the_audio_loop_and_an_old_clip_loads_unlooped() {
        let mut c = looped(100, 400, 2000);
        c.trim_start_to(150);
        assert_eq!(c.looping, Some(ClipLoop { start: -50, end: 250 }));
        assert_eq!(c.content_pos(250), -50, "the cycle restarts at the loop start");
        c.trim_start_to(450);
        // 450 is a whole cycle and 50 more into the loop: the clip now starts at the phase of
        // content 150, not 300 further into the file.
        assert_eq!(c.looping, Some(ClipLoop { start: -50, end: 250 }));
        assert_eq!(c.source_offset(), 150);
        assert_eq!(c.content_pos(0), 0);
        let json = serde_json::to_value(Clip::audio(ClipId(2), "old", SourceId(1), 0, 0, 10)).unwrap();
        let mut old = json.clone();
        old.as_object_mut().unwrap().remove("looping");
        let c: Clip = serde_json::from_value(old).unwrap();
        assert_eq!(c.looping, None);
    }

    #[test]
    fn fade_shapes_hit_endpoints() {
        for s in FadeShape::ALL {
            assert!(s.gain(0.0).abs() < 1e-6, "{s:?}");
            assert!((s.gain(1.0) - 1.0).abs() < 1e-6, "{s:?}");
            assert_eq!(s.gain(f32::NAN), 0.0);
            assert_eq!(FadeShape::from_id(s.label()), Some(s));
        }
    }

    #[test]
    fn fade_curvature_is_bounded_monotonic_and_inverts_at_the_midpoint() {
        for shape in FadeShape::ALL {
            let original = Fade { len: 1000, shape, curvature: 0.0 };
            for i in 0..=128 {
                let t = i as f32 / 128.0;
                assert_eq!(original.gain(t), shape.gain(t), "legacy curves must be unchanged");
            }
            for curvature in [-1.0, -0.5, 0.0, 0.5, 1.0] {
                let fade = Fade { curvature, ..original };
                assert_eq!(fade.gain(0.0), 0.0);
                assert_eq!(fade.gain(1.0), 1.0);
                let mut previous = 0.0;
                for i in 0..=128 {
                    let gain = fade.gain(i as f32 / 128.0);
                    assert!(gain.is_finite() && (0.0..=1.0).contains(&gain));
                    assert!(gain >= previous, "{shape:?}, {curvature}");
                    previous = gain;
                }
                assert!((fade.curvature_for_midpoint_gain(fade.gain(0.5)) - curvature).abs() < 1e-5);
            }
            assert!((Fade { curvature: 0.5, ..original }).gain(0.5) > original.gain(0.5));
            assert!((Fade { curvature: -0.5, ..original }).gain(0.5) < original.gain(0.5));
        }
    }

    #[test]
    fn fade_curvature_loads_legacy_data_and_sanitizes_hostile_values() {
        let fade: Fade = serde_json::from_str(r#"{"len":100,"shape":"SCurve"}"#).unwrap();
        assert_eq!(fade.curvature, 0.0);
        for curvature in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -10.0, 10.0] {
            let mut fade = Fade { curvature, ..fade };
            assert!(fade.gain(0.5).is_finite());
            fade.sanitize();
            assert!(fade.curvature.is_finite() && (-1.0..=1.0).contains(&fade.curvature));
            let roundtrip: Fade = serde_json::from_str(&serde_json::to_string(&fade).unwrap()).unwrap();
            assert_eq!(roundtrip, fade);
        }
    }

    #[test]
    fn temporary_fades_keep_clip_gain_and_envelope_without_mutating_the_clip() {
        let mut clip = Clip::audio(ClipId(1), "preview", SourceId(1), 0, 0, 1000);
        clip.gain_db = -6.0;
        clip.gain_env = vec![(0, 0.0), (1000, 6.0)];
        clip.fade_in = Fade { len: 100, shape: FadeShape::SCurve, curvature: 0.25 };
        clip.fade_out = Fade { len: 100, shape: FadeShape::Logarithmic, curvature: -0.1 };
        let before = clip.clone();
        let fade_in = Fade { len: 1000, shape: FadeShape::Linear, curvature: 0.5 };
        let fade_out = Fade { len: 1000, shape: FadeShape::Linear, curvature: -0.5 };
        // The closed law at clip sample 500 of 1000 (ADR 0058, decision 13): the fade-in's argument is
        // 500/999 and the fade-out's 499/999, each weighted by 2^(4c) (4 and 1/4). Re-pinned in G3
        // from the half-open law's 0.5 and 0.5 (factors 0.8 and 0.2, product 0.16).
        let weighted = |b: f64, k: f64| b * k / ((b * k + 1.0) - b);
        let fades = weighted(500.0 / 999.0, 4.0) * weighted(499.0 / 999.0, 0.25);
        assert!((fades - 0.16).abs() < 1e-3, "{fades}");
        let expected = db_to_gain(-3.0) * fades as f32;
        assert!((clip.gain_at_with_fades(500, fade_in, fade_out) - expected).abs() < 1e-6);
        let mut committed = clip.clone();
        committed.fade_in = fade_in;
        committed.fade_out = fade_out;
        for rel in [0, 50, 500, 999, 1000] {
            assert_eq!(clip.gain_at_with_fades(rel, fade_in, fade_out), committed.gain_at(rel));
        }
        for rel in [i64::MIN, i64::MAX] {
            assert!(clip.gain_at(rel).is_finite());
            assert!(clip.gain_at_with_fades(rel, fade_in, fade_out).is_finite());
        }
        assert_eq!(clip, before);
        clip.gain_env = vec![(i64::MIN, 0.0), (i64::MAX, 6.0)];
        assert!((clip.gain_at(500) - db_to_gain(-3.0)).abs() < 1e-6);
        assert!((clip.gain_at_with_fades(500, fade_in, fade_out) - expected).abs() < 1e-6);
    }

    #[test]
    fn gain_with_fades() {
        let mut c = Clip::audio(ClipId(1), "a", SourceId(1), 0, 100, 1000);
        c.fade_in = Fade { len: 100, shape: FadeShape::Linear, curvature: 0.0 };
        c.fade_out = Fade { len: 100, shape: FadeShape::Linear, curvature: 0.0 };
        // The closed law (ADR 0058, decision 13), re-pinned in G3: sample 50 of a 100-sample linear
        // fade-in is 50/99 (the half-open law gave 0.5), sample 950 of the fade-out over 900..1000 is
        // 49/99 (was 0.5), the fade-in reaches exactly 1 on its last sample (99) and the fade-out
        // ends at exactly 0 on the clip's last sample (999; was 0.01).
        assert_eq!(c.gain_at(0), 0.0);
        assert_eq!(c.gain_at(50), (50.0f64 / 99.0) as f32);
        assert_eq!(c.gain_at(99), 1.0);
        assert_eq!(c.gain_at(500), 1.0);
        assert_eq!(c.gain_at(950), (49.0f64 / 99.0) as f32);
        assert_eq!(c.gain_at(999), 0.0);
    }

    #[test]
    fn gain_envelope_interpolates() {
        let mut c = Clip::audio(ClipId(1), "a", SourceId(1), 0, 0, 1000);
        c.gain_env = vec![(0, 0.0), (1000, -20.0)];
        assert!((c.gain_at(500) - db_to_gain(-10.0)).abs() < 1e-4);
    }

    #[test]
    fn trim_start_keeps_gain_envelope_at_cut() {
        for (env, cut, expected) in [
            (vec![(0, 0.0), (1000, -20.0)], 500, vec![(0, -10.0), (500, -20.0)]),
            (vec![(0, 0.0), (100, -20.0)], 500, vec![(0, -20.0)]),
            (vec![(0, 0.0), (500, -10.0), (1000, -20.0)], 500, vec![(0, -10.0), (500, -20.0)]),
            (vec![], 500, vec![]),
            (vec![(100, -3.0)], 0, vec![(100, -3.0)]),
            (vec![(100, -3.0)], -100, vec![(200, -3.0)]),
        ] {
            let mut clip = Clip::audio(ClipId(1), "a", SourceId(1), 100, 0, 1000);
            clip.gain_env = env;
            let gain_at_cut = clip.gain_at(cut);
            clip.trim_start_to(cut);
            assert_eq!(clip.gain_env, expected);
            if cut > 0 {
                assert!((clip.gain_at(0) - gain_at_cut).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn trims_keep_material_anchored() {
        let mut c = Clip::audio(ClipId(1), "a", SourceId(1), 1000, 100, 1000);
        c.trim_start_to(300);
        assert_eq!((c.start, c.length, c.source_offset()), (300, 800, 1200));
        c.trim_end_to(500);
        assert_eq!(c.length, 200);
        c.trim_end_to(-50);
        assert_eq!(c.length, 1);
        // Regression: trimming the start must not leave a fade-out longer than the clip.
        let mut c = Clip::audio(ClipId(2), "b", SourceId(1), 0, 0, 1000);
        c.fade_out = Fade { len: 800, shape: FadeShape::Linear, curvature: 0.0 };
        c.trim_start_to(900);
        assert!(c.fade_out.len <= c.length);
    }

    /// A session file's clip stretches as loading leaves them (#604, ADR 0056 decision 5.2): one ulp
    /// from 1 is exactly 1 (a direct read), and outside 1/32..32 is clamped with a load note naming the
    /// track and the clip, so no loaded clip is past the reader's rate and silent.
    #[test]
    fn a_loaded_stretch_near_one_is_one_and_one_outside_the_bounds_is_clamped_with_a_note() {
        let mut s = crate::Session::default();
        let t = s.add_track(crate::TrackKind::Audio, crate::ChannelFormat::Mono, Some("Loop"));
        let clip = |id: u64, stretch: f64| {
            let mut c = Clip::audio(ClipId(100 + id), format!("c{id}"), SourceId(1), 0, id as i64 * 1_000, 500);
            c.stretch = stretch;
            c
        };
        let stretches = [0.9999999999999999, 1.0000000000000002, 1.0 / 40.0, 40.0, 1.0 / 32.0, 32.0, 0.05, 1.25];
        let pl = s.track_mut(t).unwrap().playlist_mut().unwrap();
        for (i, &st) in stretches.iter().enumerate() {
            pl.clips.push(clip(i as u64, st));
        }
        let text = s.to_json().unwrap();
        assert!(text.contains("0.9999999999999999"), "the file holds the value exactly");
        let back = crate::Session::from_json(&text).unwrap();
        let got: Vec<u64> = back.track(t).unwrap().clips().iter().map(|c| c.stretch.to_bits()).collect();
        let want: Vec<u64> = [1.0, 1.0, 1.0 / 32.0, 32.0, 1.0 / 32.0, 32.0, 0.05, 1.25].iter().map(|x: &f64| x.to_bits()).collect();
        assert_eq!(got, want);
        assert_eq!(back.load_notes.len(), 2, "{:?}", back.load_notes);
        assert!(back.load_notes[0].starts_with("track \"Loop\", clip \"c2\": its stretch 0.025 was outside"), "{:?}", back.load_notes);
        assert!(back.load_notes[1].contains("clip \"c3\": its stretch 40 was outside"), "{:?}", back.load_notes);
    }
}
