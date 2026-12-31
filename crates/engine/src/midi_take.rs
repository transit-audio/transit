//! MIDI recording takes: live events captured during a recording pass become MIDI clips.
//!
//! The captured events arrive with the samples since the record-start latch (the same origin the
//! audio take is placed from), so a MIDI take lines up with an audio take of the same pass. This
//! module pairs note-ons with note-offs, converts to ticks through the session's tempo map, and
//! places the result as one undo step ("Record"):
//!
//! - **Overdub:** if exactly one MIDI clip already covers the recorded range on the track, the
//!   new notes are merged into it (Logic's default).
//! - **Several clips in the way:** the track's playlist is duplicated first, so the old clips stay
//!   as the previous take, as audio recording does.
//! - **Loop record:** each pass is its own clip on its own playlist (a take lane), as audio does.
//!   When the passes are placed, the track plays the playlist it played before, with the newest
//!   pass on it and the earlier passes as the other takes of the stack (#25, `crate::takes`).
//! - **Transport wrap:** a recording that started inside the cycle and ran past its end (Cycle on)
//!   is cut at each wrap the same way: a clip per pass, never discarded.
//!   A note held across the loop end is cut at each wrap and resumes at offset zero in the next
//!   pass with the same pitch and velocity until its release. Each loop lap stays loop-length.
//! - **Count-in:** a note played during the count-in opens the clip to the count-in start, before
//!   bar 1 too (ADR 0052 decision 8); without one, the count-in's controllers stay hidden before
//!   the clip's start.
//! - **Nothing played:** no clip.
//! - **The pass's boundary:** every event the capture admitted before the applied Stop belongs to
//!   the take, the last sample of the pass included: an attack or controller there lies inside
//!   its clip, and a note still held at the end of the pass ends there, never vanishes (#808).

use crate::Engine;
use crate::io::Recording;
use crate::recording_notice::{Reason, Said};
use crate::take_placement::Shifts;
use serde_json::json;
use transit_midi::{CtrlEvent, CtrlKind, Note, Sequence};
use transit_model::{Clip, ClipContent, ClipId, TrackId};
use transit_time::{Range, SampleRate, Samples, TempoMap};

#[path = "midi_take_extent.rs"]
mod extent;
use extent::{bound_end, clip_reach, overdub_end, play_early, playable_end};

#[path = "midi_take_press.rs"]
mod press;
use press::{press_pieces, press_taken};

#[path = "midi_take_parts.rs"]
mod parts;
pub use parts::one_note_a_key;

/// One captured channel message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Msg {
    NoteOn {
        pitch: u8,
        velocity: u8,
    },
    NoteOff {
        pitch: u8,
        velocity: u8,
    },
    Cc {
        cc: u8,
        value: u8,
    },
    /// 0..=16383, 8192 is the center.
    PitchBend {
        value: u16,
    },
    ChannelPressure {
        value: u8,
    },
    PolyPressure {
        pitch: u8,
        value: u8,
    },
    Program {
        program: u8,
    },
}

/// A captured event: where it happened, in session samples since the record-start latch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecEvent {
    pub track: TrackId,
    pub channel: u8,
    pub offset: Samples,
    /// Session samples it is placed before `offset` less its track's shift, on a track that has one:
    /// a clock was followed at another tempo than the session's, so the delay the shift stands for was
    /// a longer (or, below 0, shorter) stretch of the session. What the pass keeps is decided on
    /// `offset`, as for the shift.
    pub tempo_shift: Samples,
    pub msg: Msg,
}

impl RecEvent {
    /// How far before its offset the event is placed on a track shifted by `shift`.
    pub(crate) fn back(&self, shift: Samples) -> Samples {
        if shift > 0 { shift.saturating_add(self.tempo_shift) } else { 0 }
    }
}

/// One entry of the live controller snapshot (ADR 0069 section 4.3, S1): the last value `track`'s
/// live input sent for one controller kind on `channel` before the pass's capture started, and
/// the order it was sent in (larger is later). A record of its own, never a timed event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Held {
    pub track: TrackId,
    pub channel: u8,
    pub msg: Msg,
    pub order: u64,
}

/// What one recording pass is cut to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cut {
    /// Session sample of the latch (the take's start; the loop start when loop recording).
    pub start: Samples,
    /// Loop length when loop recording: each pass is a take.
    pub pass: Option<Samples>,
    /// The range a punch keeps.
    pub punch: Option<Range>,
    /// Samples from the latch to Stop. Notes still held then end here (ignored when looping,
    /// where a pass ends at its length).
    pub stop: Samples,
    /// The count-in before the latch ([`Recording::count_in`]): `Some(0)` without one, `None` for
    /// a journal written before the field existed (ADR 0052 decision 8).
    pub count_in: Option<Samples>,
}

/// One clip's worth of recorded material.
#[derive(Debug, Clone, PartialEq)]
pub struct Built {
    pub track: TrackId,
    /// 0 for the first (or only) pass.
    pub pass: usize,
    /// Where the clip lies on the timeline.
    pub range: Range,
    /// Ticks relative to the clip start.
    pub sequence: Sequence,
}

/// Pair and convert `events` into per-track, per-pass sequences. Events outside the cut are
/// dropped, a note held across a pass end is split and continued into each following pass until
/// its release, and a note still held at Stop ends there. Passes (or tracks) with no notes or controller events produce nothing.
pub fn build(tempo: &TempoMap, sr: SampleRate, events: &[RecEvent], cut: &Cut) -> Vec<Built> {
    build_wrapping(tempo, sr, events, cut, None)
}

/// One stretch of the pass that becomes one clip: the offsets it takes (`window`), where its clip
/// lies on the timeline (`range`) and the session sample at the window's first offset (`origin`).
struct Segment {
    window: Range,
    range: Range,
    origin: Samples,
    /// Where the notes still held at its end close: the range's end, or for an unlooped take
    /// where the recording ended, short of the extent added to play its last event (#808).
    hold: Samples,
    /// The right edge of the clip its events end up in (its own range's, or the clip it overdubs):
    /// a tick that edge excludes is played one tick early ([`play_early`]).
    edge: Samples,
}

/// One track's events as the take uses them.
struct Taken {
    /// Where the first stretch starts, in samples since the latch: 0, the count-in start when
    /// something was played during the count-in, or (a journal without a count-in) the earliest
    /// pickup.
    lead: Samples,
    /// The events kept from `lead` on, sorted by offset.
    events: Vec<RecEvent>,
    /// Events from a count-in where nothing was played, kept before `lead`: their controllers go
    /// into the first clip at negative ticks, hidden by its left edge (ADR 0052 decision 8).
    hidden: Vec<RecEvent>,
}

/// One track's events (`mine`) with the count-in placed (ADR 0052 decision 8, one rule at the
/// session start and later alike). With the count-in's length `n` (`cut.count_in`), a note-on in
/// `[-n, 0)` is a pickup: the first stretch then starts at the count-in start and keeps every
/// event from it on, where it was played, before bar 1 too. Without a pickup it starts at the
/// latch, and what came during the count-in is kept hidden before it. Events before the count-in
/// start are left out ([`played_before_count_in`] counts their notes for the status line). A
/// journal written before the count-in was recorded (`None`) starts at the earliest pickup, as
/// #327 did. A punch keeps its range: nothing before the latch.
fn taken(mine: Vec<&RecEvent>, cut: &Cut) -> Taken {
    let mut events: Vec<RecEvent> = mine.into_iter().copied().collect();
    events.sort_by_key(|e| e.offset);
    let none = Vec::new;
    if cut.punch.is_some() {
        events.retain(|e| e.offset >= 0);
        return Taken { lead: 0, events, hidden: none() };
    }
    let pickup = |e: &RecEvent| e.offset < 0 && matches!(e.msg, Msg::NoteOn { .. });
    let Some(n) = cut.count_in else {
        let earliest = events.iter().filter(|e| pickup(e)).map(|e| e.offset).min().unwrap_or(0);
        events.retain(|e| e.offset >= earliest);
        return Taken { lead: earliest, events, hidden: none() };
    };
    let from = n.max(0).saturating_neg();
    events.retain(|e| e.offset >= from);
    if events.iter().any(pickup) {
        return Taken { lead: from, events, hidden: none() };
    }
    let after = events.split_off(events.partition_point(|e| e.offset < 0));
    Taken { lead: 0, events: after, hidden: events }
}

/// How many note-ons a take of `events` recorded with `plan` leaves out because they came before
/// its count-in started (before its latch for a pass without a count-in), for the status line:
/// nothing recorded is dropped without a word. A punch keeps its range, and a journal written
/// before the count-in was recorded keeps every pickup, so neither counts any.
pub fn played_before_count_in(plan: &Recording, events: &[RecEvent]) -> usize {
    // With a press every event before the latch here is press lead, placed (N7 ruling 3).
    let Some(n) = plan.count_in.filter(|_| plan.punch.is_none() && plan.press.is_none()) else { return 0 };
    let from = n.max(0).saturating_neg();
    events.iter().filter(|e| e.offset < from && matches!(e.msg, Msg::NoteOn { .. })).count()
}

/// A captured controller as the clip keeps it at `tick`; `None` for a note or a channel mode
/// message (CC 120 and up), which a take does not keep.
fn ctrl_event(e: &RecEvent, tick: i64) -> Option<CtrlEvent> {
    let (kind, value) = match e.msg {
        Msg::Cc { cc, value } if cc < 120 => (CtrlKind::Cc(cc), i32::from(value)),
        Msg::PitchBend { value } => (CtrlKind::PitchBend, i32::from(value.min(16383)) - 8192),
        Msg::ChannelPressure { value } => (CtrlKind::ChannelPressure, i32::from(value)),
        Msg::PolyPressure { pitch, value } => (CtrlKind::PolyPressure(pitch), i32::from(value)),
        Msg::Program { program } => (CtrlKind::Program, i32::from(program)),
        Msg::Cc { .. } | Msg::NoteOn { .. } | Msg::NoteOff { .. } => return None,
    };
    Some(CtrlEvent { tick, channel: e.channel, kind, value })
}

/// As [`build`], for a recording the transport may have looped over `wrap` while it ran. Every
/// pass of the loop is its own clip, as with loop recording; the offsets are device time, which a
/// wrap does not reset, so the session position at Stop (which is back inside the loop) is never
/// used to decide what was played.
pub fn build_wrapping(tempo: &TempoMap, sr: SampleRate, events: &[RecEvent], cut: &Cut, wrap: Option<Range>) -> Vec<Built> {
    build_laps(tempo, sr, events, cut, wrap, events_end(events, cut.stop)).0
}

/// The end of a pass from what it captured: Stop (`stop`, samples since the latch) or just past
/// its last event, whichever is later.
fn events_end(events: &[RecEvent], stop: Samples) -> Samples {
    events.iter().map(|e| e.offset.saturating_add(1)).fold(stop, Samples::max)
}

/// As [`build_wrapping`], with `end` the pass's end (samples since the latch, the same for every
/// track). Also returns how many laps a final take holds past the lap limit (0: none, #522).
///
/// The pass's end is exclusive and exact: an event at `end` or later was not admitted before the
/// applied Stop and is not the pass's, in a looped pass as in an unlooped one (#808). Stop sets
/// the end past the last captured event (ADR 0026 amendment, item 3) and recovery reads it the
/// same way, so this leaves out nothing those passes captured.
fn build_laps(tempo: &TempoMap, sr: SampleRate, events: &[RecEvent], cut: &Cut, wrap: Option<Range>, end: Samples) -> (Vec<Built>, i64) {
    let (built, merged, _) = build_takes(tempo, sr, events, cut, wrap, end, None, Shifts::default(), &[]);
    (built.into_iter().map(|(b, _)| b).collect(), merged)
}

/// One track's take where it is placed (ADR 0073 rule 3.5): every event at `o - s` ([`RecEvent::back`]:
/// further back or less far while a clock at another tempo was followed), after [`taken`] decided on `o`
/// unshifted what is kept, dropped or a pickup. With a pickup the first stretch starts where the count-in start is placed; without one it starts at the latch, and
/// what is placed before it (the count-in's controllers, and the events with `0 <= o < s`, notes
/// included) is kept hidden before the clip's start, never dropped. A shift of 0 changes nothing.
fn shifted(t: Taken, s: Samples) -> Taken {
    if s <= 0 {
        return t;
    }
    let place = |e: RecEvent| RecEvent { offset: e.offset.saturating_sub(e.back(s)), ..e };
    let mut events: Vec<RecEvent> = t.events.into_iter().map(place).collect();
    // In placed order: the distances can differ by event.
    events.sort_by_key(|e| e.offset);
    let mut hidden: Vec<RecEvent> = t.hidden.into_iter().map(place).collect();
    if t.lead < 0 {
        // From the first event on when a followed tempo places it before the lead's start: never dropped.
        let first = events.first().map_or(0, |e| e.offset);
        return Taken { lead: t.lead.saturating_sub(s).min(first), events, hidden };
    }
    let after = events.split_off(events.partition_point(|e| e.offset < 0));
    // A pass whose every event lies in its lead holds only what was played before the latch where
    // it is placed: it is a visible clip from its first event, never an empty pass (ADR 0073 rule
    // 3.3, the author's ruling N7).
    if after.is_empty()
        && let Some(first) = events.first().map(|e| e.offset)
    {
        return Taken { lead: first, events, hidden };
    }
    hidden.append(&mut events);
    Taken { lead: 0, events: after, hidden }
}

/// The tracks whose events all lie in their lead once shifted (ADR 0073 rule 3.3, N7), with where
/// the first is placed (samples since the latch) and how long the events span: what the status
/// line says when such a pass is kept. `end`: the pass's end as captured ([`Recording::end`]).
fn lead_only(events: &[RecEvent], cut: &Cut, shifts: Shifts<'_>, end: Samples) -> Vec<(TrackId, Samples, Samples)> {
    let mut tracks: Vec<TrackId> = Vec::new();
    for e in events {
        if !tracks.contains(&e.track) {
            tracks.push(e.track);
        }
    }
    tracks
        .into_iter()
        .filter_map(|track| {
            let shift = shifts.of(track).samples;
            // Only what the pass keeps: before its end as captured, as `build_takes` filters (#808).
            let t = taken(events.iter().filter(|e| e.track == track && e.offset < end).collect(), cut);
            if shift <= 0 || t.lead < 0 || t.events.is_empty() || t.events.iter().any(|e| e.offset >= e.back(shift)) {
                return None;
            }
            let at = |e: &RecEvent| e.offset - e.back(shift);
            let (first, last) = (at(&t.events[0]), at(&t.events[t.events.len() - 1]));
            Some((track, first, last - first))
        })
        .collect()
}

/// As [`build_laps`], each clip with where its recording ends (its range's end, or short of it by
/// the extent that plays its last event), and how many events no tick of their clip can sound.
/// With `track_of`, the session the take is placed in: what its tracks hold bounds the extent and
/// decides the clip an overdub's events end up in ([`bound_end`], [`overdub_end`]). With each
/// track's placement shift (ADR 0073 rule 3.5; `shifts` empty: every track at 0, as before), held
/// notes end at Stop where it is placed, `stop - s`. `end` counts as captured ([`Recording::end`]):
/// membership is decided on unshifted offsets, and each track's laps run through `end - s`.
fn build_takes(
    tempo: &TempoMap,
    sr: SampleRate,
    events: &[RecEvent],
    cut: &Cut,
    wrap: Option<Range>,
    end: Samples,
    track_of: Option<&transit_model::Session>,
    shifts: Shifts<'_>,
    press: &[(TrackId, Vec<crate::take_placement::LeadPiece>)],
) -> (Vec<(Built, Samples)>, i64, usize) {
    let mut tracks: Vec<TrackId> = Vec::new();
    for e in events {
        if !tracks.contains(&e.track) {
            tracks.push(e.track);
        }
    }
    let mut out = Vec::new();
    let mut merged = 0;
    let mut unplayable = 0;
    for track in tracks {
        let shift = shifts.of(track).samples;
        let mine: Vec<&RecEvent> = events.iter().filter(|e| e.track == track).collect();
        // A punch's press lead (ADR 0073 rule 3.13): its pieces apart from the take come first; the
        // track's own pieces, walked back by its own shift (shifts are per track).
        let pieces = press.iter().find(|(t, _)| *t == track).map_or(&[][..], |(_, p)| p.as_slice());
        let (taken_track, apart) =
            if pieces.is_empty() || cut.punch.is_some() { (taken(mine, cut), Vec::new()) } else { press_taken(mine, pieces, cut, shift) };
        // An event at or past the pass's end is not the pass's (#808), decided on its offset
        // unshifted, as what is kept, dropped or a pickup is (ADR 0073 rule 3.5).
        let taken_track = Taken { events: taken_track.events.into_iter().filter(|e| e.offset < end).collect(), ..taken_track };
        // The press lead's events in pieces apart from the take stay visible in their own segments:
        // never the take's hidden lead, which is what was captured in `[0, s)` (S5-3).
        let (lead_apart, taken_track) = if apart.is_empty() || shift <= 0 {
            (Vec::new(), taken_track)
        } else {
            let (before, after): (Vec<RecEvent>, Vec<RecEvent>) = taken_track.events.into_iter().partition(|e| e.offset < 0);
            (
                before.into_iter().map(|e| RecEvent { offset: e.offset.saturating_sub(e.back(shift)), ..e }).collect(),
                Taken { events: after, ..taken_track },
            )
        };
        // The pass's end was heard as its last event was (the rate its shift was taken at).
        let end_shift = taken_track.events.last().or(taken_track.hidden.last()).map_or(shift, |e| e.back(shift));
        let Taken { lead, events: mut mine, hidden } = shifted(taken_track, shift);
        mine.splice(0..0, lead_apart);
        // Stop and the end where they are placed (`end` counts as captured: `Recording::end`).
        let (cut, placed_end) = (&Cut { stop: cut.stop.saturating_sub(end_shift), ..*cut }, end.saturating_sub(end_shift));
        let mine: Vec<&RecEvent> = mine.iter().collect();
        let last = mine.last().map_or(0, |e| e.offset);
        // Laps as an audio take of the same pass is cut (#567), through the track's placed end.
        let laps: Vec<Segment> = if let Some(cut_laps) = crate::take_laps::laps(cut.start, cut.pass, wrap, lead, last, placed_end) {
            merged = merged.max(cut_laps.merged);
            cut_laps
                .laps
                .into_iter()
                .map(|l| Segment { window: l.window, range: l.range, origin: l.range.start, hold: l.range.end, edge: l.range.end })
                .collect()
        } else {
            vec![straight(tempo, sr, &mine, cut, wrap, lead, track_of.map(|s| (s, track)))]
        };
        let segments: Vec<Segment> = apart.into_iter().chain(laps).collect();
        let (built, dropped) = fill(tempo, sr, track, &mine, &hidden, cut.start, segments);
        out.extend(built);
        unplayable += dropped;
    }
    (out, merged, unplayable)
}

/// The one stretch of a take that played straight through: `mine`, its events in order, from `lead` on.
/// With `track_of`, the session and track it is placed on, as [`build_takes`] reads them.
fn straight(
    tempo: &TempoMap,
    sr: SampleRate,
    mine: &[&RecEvent],
    cut: &Cut,
    wrap: Option<Range>,
    lead: Samples,
    track_of: Option<(&transit_model::Session, TrackId)>,
) -> Segment {
    // Stop never cuts off what was captured: the transport can halt at a punch end or
    // the end of the session before Stop, leaving the position behind the events.
    let stop = cut.stop.max(mine.last().map_or(0, |e| e.offset));
    let reach = cut.start.saturating_add(clip_reach(mine, cut.stop));
    let from = cut.start + lead;
    let at = |o: Samples| cut.start.saturating_add(o);
    // A free right edge plays its last event. A punch-out is a fixed boundary: a take that
    // stops before it extends up to it at most. The end of a cycle the pass did not reach
    // bounds it too, and no lap opens for it.
    // `recorded`: where the recording itself ends, inside the punch.
    let (start, recorded, bound) = match cut.punch {
        Some(p) => (p.start.max(cut.start), p.end.min(reach), Some(p.end)),
        None => (from, reach, wrap.filter(|w| !w.is_empty() && cut.start < w.end).map(|w| w.end)),
    };
    let free = playable_end(tempo, sr, mine, at, start, recorded, bound);
    let range = Range::new(start, track_of.map_or(free, |(s, track)| bound_end(s, track, start, recorded, free)));
    let hold = range.end.min(reach);
    let edge = track_of.and_then(|(s, track)| overdub_end(s, track, Range::new(range.start, hold))).map_or(range.end, |d| d.max(range.end));
    Segment { window: Range::new(lead, stop.saturating_add(1)), range, origin: from, hold, edge }
}

/// The clips of one track's `segments`, filled from its events in order (`mine`) and, in the first,
/// what is kept hidden before its start (`hidden`, offsets from `start`), each with where its recording
/// ends, and how many events no tick of their clip can sound.
fn fill(
    tempo: &TempoMap,
    sr: SampleRate,
    track: TrackId,
    mine: &[&RecEvent],
    hidden: &[RecEvent],
    start: Samples,
    segments: Vec<Segment>,
) -> (Vec<(Built, Samples)>, usize) {
    let (mut out, mut unplayable) = (Vec::new(), 0);
    // Held notes survive wraps: (channel, pitch, start offset, velocity, hidden before the
    // first clip's start: ADR 0073 rule 3.5's lead). The earliest matching note-on wins,
    // including notes carried from a previous lap.
    let mut held: Vec<(u8, u8, Samples, u8, bool)> = Vec::new();
    for (k, seg) in segments.into_iter().enumerate() {
        let Segment { window, range, origin, hold, edge } = seg;
        if range.is_empty() {
            continue;
        }
        let at = |offset: Samples| origin.saturating_add(offset - window.start);
        let base = tempo.samples_to_ticks(range.start, sr);
        let tick = |sample: Samples| tempo.samples_to_ticks(sample.clamp(range.start, range.end), sr) - base;
        let mut sequence = Sequence::default();
        // Before the clip's start (hidden lead), unclamped: at least a tick before it.
        let before = |sample: Samples| (tempo.samples_to_ticks(sample.min(range.end), sr) - base).min(-1);
        let close = |sequence: &mut Sequence, held_note: (u8, u8, Samples, u8, bool), end: Samples, release: u8| {
            let (channel, pitch, started, velocity, lead) = held_note;
            if lead {
                let (a, b) = (before(at(started)), tempo.samples_to_ticks(end.min(range.end), sr) - base);
                sequence.notes.push(Note { pitch, velocity, release_velocity: release, channel, start: a, length: (b - a).max(1) });
                return;
            }
            // A release exactly at the wrap closes the previous lap without a new note.
            if started < window.start && end == origin {
                return;
            }
            let (a, b) = (tick(at(started.max(window.start))), tick(end));
            sequence.notes.push(Note { pitch, velocity, release_velocity: release, channel, start: a, length: (b - a).max(1) });
        };
        // The first clip keeps what is placed before its start, hidden by its left edge: the
        // controllers of a count-in where nothing was played, and with a shift the lead's
        // notes and controllers (ADR 0073 rule 3.5), at least a tick before it.
        if k == 0 {
            for e in hidden {
                match e.msg {
                    Msg::NoteOn { pitch, velocity } => held.push((e.channel, pitch, e.offset, velocity.clamp(1, 127), true)),
                    Msg::NoteOff { pitch, velocity } => {
                        if let Some(i) = held.iter().position(|h| h.0 == e.channel && h.1 == pitch) {
                            let note = held.remove(i);
                            close(&mut sequence, note, at(e.offset), if velocity == 0 { 64 } else { velocity.min(127) });
                        }
                    }
                    _ => sequence.ctrls.extend(ctrl_event(e, before(start.saturating_add(e.offset)))),
                }
            }
        }
        // The events are sorted by offset: the window's are one run of them.
        let (lo, hi) = (mine.partition_point(|e| e.offset < window.start), mine.partition_point(|e| e.offset < window.end));
        for e in mine.get(lo..hi).unwrap_or_default() {
            let sample = at(e.offset);
            if !range.contains(sample) && !matches!(e.msg, Msg::NoteOff { .. }) {
                continue;
            }
            match e.msg {
                Msg::NoteOn { pitch, velocity } => held.push((e.channel, pitch, e.offset, velocity.clamp(1, 127), false)),
                Msg::NoteOff { pitch, velocity } => {
                    if let Some(i) = held.iter().position(|h| h.0 == e.channel && h.1 == pitch) {
                        let note = held.remove(i);
                        close(&mut sequence, note, sample.min(range.end), if velocity == 0 { 64 } else { velocity.min(127) });
                    }
                }
                _ => sequence.ctrls.extend(ctrl_event(e, tick(sample))),
            }
        }
        // Close this lap, retaining held notes so the next lap resumes them at offset zero (a
        // hidden lead note resumes as any held note does).
        for &note in &held {
            close(&mut sequence, note, hold, 64);
        }
        for h in &mut held {
            h.4 = false;
        }
        if sequence.notes.is_empty() && sequence.ctrls.is_empty() {
            continue;
        }
        unplayable += play_early(&mut sequence, range.start, edge, tempo, sr);
        sequence.sort();
        out.push((Built { track, pass: k, range, sequence }, hold));
    }
    (out, unplayable)
}

/// Place a finished MIDI recording as one undo step ("Record") and return the clips it created
/// or merged into. `stop` is the samples from the latch to Stop. The transport is taken to have
/// cycled over the session's cycle range while Cycle is on (a caller that doesn't know the take's own
/// loop; journal recovery does, and uses [`place_midi_recording_wrapping`]).
pub fn place_midi_recording(e: &mut Engine, plan: &Recording, events: &[RecEvent], stop: Samples) -> Vec<ClipId> {
    // The cycle range as Play loops it, from the session start (ADR 0052 decision 7).
    let wrap = crate::zone_read::cycle(e.session());
    place_midi_recording_wrapping(e, plan, events, stop, wrap)
}

/// The pass end of a MIDI pass: the plan's ([`crate::io::pass_end`]: Stop's, or what recovery
/// finds in the take files and journal), else Stop or its last event.
fn midi_pass_end(e: &Engine, plan: &Recording, events: &[RecEvent], stop: Samples) -> Samples {
    crate::io::pass_end(e, plan).unwrap_or_else(|| events_end(events, stop))
}

/// As [`place_midi_recording`], with `wrap` the loop the transport actually cycled over during the
/// pass (`None`: it played straight through). The host knows it: Cycle toggled or the region moved
/// while a take records does not change the loop that take was recorded with (#81). Numbered as a
/// pass of its own ([`crate::takes::pass`]); a refused pass places nothing.
pub fn place_midi_recording_wrapping(e: &mut Engine, plan: &Recording, events: &[RecEvent], stop: Samples, wrap: Option<Range>) -> Vec<ClipId> {
    let midi = crate::io::MidiPass { shifts: Default::default(), plan, events, stop, wrap, held: &[] };
    match crate::io::place_pass(e, plan, Vec::new(), false, Some(midi)).midi {
        crate::io::MidiOutcome::Placed(ids) => ids,
        crate::io::MidiOutcome::Empty | crate::io::MidiOutcome::Refused => Vec::new(),
    }
}

/// Where one track's clips of a prepared MIDI pass go.
struct TrackPlan {
    track: TrackId,
    /// One clip in the way of an unlooped take: the notes merge into it (overdub, no new take).
    merge_into: Option<ClipId>,
    /// Several clips in the way, or a loop over one: the playlist is duplicated first, and the old
    /// material stays as the previous take.
    duplicate: bool,
}

/// A finished MIDI pass, built and planned but not placed (ADR 0039 amendment, B.2).
pub struct PreparedMidi {
    built: Vec<Built>,
    /// Where each piece of `built` ends as recorded (before the extent that plays its last event):
    /// the end ADR 0069 S3 restores a merged piece's old state at.
    ends: Vec<Samples>,
    tracks: Vec<TrackPlan>,
    /// Takes of several parts ([`crate::take_parts`]): each may lie anywhere, over the others or apart.
    several: bool,
    journal: Option<std::path::PathBuf>,
    /// What to say of its laps once it is placed (a final take past the lap limit), never for a
    /// refused pass (#25).
    said: Vec<String>,
    /// The press's estimate and loss, one outcome per MIDI track of the pass (said with `said`).
    notices: Vec<crate::recording_notice::Said>,
}

impl PreparedMidi {
    /// Nothing was played: nothing to place.
    pub fn is_empty(&self) -> bool {
        self.built.is_empty()
    }

    /// The notes of all its takes.
    pub(crate) fn notes(&self) -> usize {
        self.built.iter().map(|b| b.sequence.notes.len()).sum()
    }

    /// What to say of its laps once the pass is placed.
    pub fn said(&self) -> &[String] {
        &self.said
    }

    /// The press's outcomes per MIDI track (see `notices`).
    pub fn notices(&self) -> &[crate::recording_notice::Said] {
        &self.notices
    }

    /// The journal its plan names (the MIDI's copy on disk while it is not placed).
    pub fn journal(&self) -> Option<std::path::PathBuf> {
        self.journal.clone()
    }

    /// Its new pieces and merge destinations, for the pass's numbering.
    pub fn description(&self) -> crate::takes::pass::Description {
        let mut d = crate::takes::pass::Description::default();
        for t in &self.tracks {
            if let Some(id) = t.merge_into {
                d.merges.push((t.track, id));
                continue;
            }
            if t.duplicate {
                d.preserving.push(t.track);
            }
            for b in self.built.iter().filter(|b| b.track == t.track) {
                d.pieces.push(crate::takes::pass::Piece { track: t.track, range: b.range, lap: i64::try_from(b.pass).unwrap_or(i64::MAX) });
            }
        }
        d
    }

    /// Can every track of the pass take its clips in `s` (ADR 0039 amendment, A.4)? Checked before
    /// anything of the pass is committed: each track is still there, each overdub's clip is still
    /// on it, each playlist the pass must copy to keep the old material as the previous take can be
    /// copied (a frozen track's cannot), and no track is frozen (#25: an overdub merged into a
    /// frozen track's clip or a clip placed on one would change what it renders). The reason when
    /// not.
    pub fn validate(&self, s: &transit_model::Session) -> Result<(), String> {
        for t in &self.tracks {
            let Some(track) = s.track(t.track) else { return Err(TRACK_GONE.into()) };
            if let Some(id) = t.merge_into
                && !track.clips().iter().any(|c| c.id == id)
            {
                return Err(overdub_gone(&track.name));
            }
            if t.duplicate && !copy_allowed(track) {
                return Err(copy_refused(&track.name, &crate::EngineError::TrackFrozen.to_string()));
            }
            if track.freeze.is_some() {
                return Err(frozen_refused(&track.name));
            }
        }
        Ok(())
    }
}

/// Why a pass is kept but not placed when a track it recorded MIDI on is gone.
pub const TRACK_GONE: &str = "a MIDI track it was recorded on was deleted";

/// What every [`unplayable_note`] holds, whatever its count: the host finds the engine's report of
/// a pass by it ([`is_unplayable_note`]) and ends Stop's and recovery's status line with it.
pub const UNPLAYABLE_NOTE_MARK: &str = " at a punch, loop or clip edge cannot play: no tick inside the clip fits";

/// Whether the engine message `m` is a pass's [`unplayable_note`].
pub fn is_unplayable_note(m: &str) -> bool {
    m.contains(UNPLAYABLE_NOTE_MARK)
}

/// What a placed pass says of `n` recorded note-ons or controllers kept where no tick of their clip
/// can sound them: a fixed edge (punch-out, loop end, following clip) leaves no playable tick inside
/// the recording interval (ADR 0026 amendment 2026-12-13). They stay in the clip, never moved out.
pub(crate) fn unplayable_note(n: usize) -> String {
    let (what, them, they) =
        if n == 1 { ("1 recorded MIDI event".to_string(), "it", "It is") } else { (format!("{n} recorded MIDI events"), "them", "They are") };
    format!("{what}{UNPLAYABLE_NOTE_MARK} {them}. {they} kept in the clip; extend the clip to hear {them}.")
}

/// Why a pass is kept but not placed when the clip it overdubs on `track` is gone.
fn overdub_gone(track: &str) -> String {
    format!("the MIDI clip it overdubs on {track} was deleted")
}

/// Why a pass is kept but not placed when `track`'s playlist could not be copied (`why`).
pub(crate) fn copy_refused(track: &str, why: &str) -> String {
    format!("the playlist of {track} could not be copied ({why})")
}

/// Why a pass is kept but not placed when it would place on the frozen `track` (#25): kept to be
/// placed again once the track is unfrozen, never unfrozen for it.
pub(crate) fn frozen_refused(track: &str) -> String {
    format!("{track} is frozen (unfreeze it to place this recording)")
}

/// Would `track.playlist_duplicate` copy `track`'s playlist? It refuses only an edit to a frozen
/// track's rendered material (`cmd::edits_frozen`), so the copy is tried on the track alone.
pub(crate) fn copy_allowed(track: &transit_model::Track) -> bool {
    if track.freeze.is_none() {
        return true;
    }
    let mut copy = track.clone();
    let clips: Vec<Clip> =
        track.clips().iter().enumerate().map(|(k, c)| Clip { id: ClipId(u64::MAX - u64::try_from(k).unwrap_or(0)), ..c.clone() }).collect();
    copy.playlists.push(transit_model::Playlist { name: String::new(), clips });
    copy.active_playlist = copy.playlists.len() - 1;
    track.same_freeze_inputs(&copy)
}

/// Build a finished MIDI pass and decide, from the session as it is, where each track's clips go,
/// placing and saying nothing. `stop` is the samples from the latch to Stop; `wrap` the loop the transport
/// cycled over; `held` the live controller snapshot, read only for a piece that starts at a punch
/// edge (ADR 0069 section 4.3, S2).
///
/// `shifts`: each track's placement shift (ADR 0073 rule 3.5), the journal header's for a recovered
/// pass; empty places every track as before.
pub fn prepare(
    e: &mut Engine,
    plan: &Recording,
    events: &[RecEvent],
    held: &[Held],
    stop: Samples,
    wrap: Option<Range>,
    shifts: Shifts<'_>,
) -> PreparedMidi {
    let cut = Cut { start: plan.start, pass: plan.pass, punch: plan.punch, stop, count_in: plan.count_in };
    let end = midi_pass_end(e, plan, events, stop);
    // Each track's press pieces, by its own shift (per track because shifts are).
    let mut estimated = false;
    let mut press: Vec<(TrackId, Vec<crate::take_placement::LeadPiece>)> = Vec::new();
    for e in events {
        if !press.iter().any(|(t, _)| *t == e.track) {
            let (pieces, linear) = press_pieces(plan.press.as_ref(), events, &cut, e.track, shifts.of(e.track).samples);
            estimated |= linear;
            press.push((e.track, pieces));
        }
    }
    let (mut built, merged) = {
        let s = e.session();
        let (takes, merged, unplayable) = build_takes(&s.tempo, s.sample_rate, events, &cut, wrap, end, Some(s), shifts, &press);
        let (built, ends): (Vec<Built>, Vec<Samples>) = takes.into_iter().unzip();
        (built, (merged, unplayable, ends))
    };
    let (merged, unplayable, ends) = merged;
    // S2 after the builder: the entry events it generates are never moved one tick early
    // (ADR 0026 amendment 2026-12-13: the move is for recorded events, never generated ones).
    crate::punch_edges::entry(&mut built, plan, events, held, shifts);
    // Said once the pass is placed, never for a refused one (#25).
    let mut said = if merged > 0 { vec![crate::take_laps::over_limit_note(merged)] } else { Vec::new() };
    if estimated {
        said.push(crate::take_origin::ESTIMATED.to_string());
    }
    // A press whose replay ring lost MIDI says so once per pass, whatever its timing (part 7.7).
    if plan.press.as_ref().is_some_and(|p| p.press_lost) {
        said.push(crate::take_origin::PRESS_LOST.to_string());
    }
    let lead_only: Vec<(TrackId, Samples, Samples)> =
        lead_only(events, &cut, shifts, end).into_iter().map(|(track, at, span)| (track, plan.start + at, span)).collect();
    let lead_only_notices = say_lead_only(e.session(), &lead_only, &mut said);
    if unplayable > 0 {
        said.push(unplayable_note(unplayable));
    }
    let tracks = track_plans(e.session(), &built, plan.pass.is_some() || built.iter().any(|b| b.pass > 0), false);
    let mut notices = pass_notices(plan, &tracks, estimated, shifts);
    notices.extend(lead_only_notices);
    PreparedMidi { built, ends, tracks, several: false, journal: plan.midi_journal.clone(), said, notices }
}

/// As [`prepare`], for a pass with parts ([`crate::take_parts`]): `plan`, `held` and `shifts` as there,
/// the events and where they lie from `parts`.
pub(crate) fn prepare_parts(e: &Engine, plan: &Recording, held: &[Held], shifts: Shifts<'_>, parts: &crate::take_parts::PassParts) -> PreparedMidi {
    let s = e.session();
    let press_of = |track| plan.press.as_ref().map_or(0, |p| crate::take_placement::press_lead(p.pieces_of(track)));
    let (takes, unplayable) = parts::build_parts(s, parts, plan.punch, press_of);
    let (mut built, ends): (Vec<Built>, Vec<Samples>) = takes.into_iter().unzip();
    let mut said = Vec::new();
    if plan.press.as_ref().is_some_and(|p| p.press_lost) {
        said.push(crate::take_origin::PRESS_LOST.to_string());
    }
    let lead_only_notices = say_lead_only(s, &parts::lead_only_parts(parts, &built), &mut said);
    parts::part_entries(&mut built, plan, parts, held);
    if unplayable > 0 {
        said.push(unplayable_note(unplayable));
    }
    let unknown = |e: &&crate::take_parts::PartEvent| e.place.is_some_and(|p| !parts.parts.iter().any(|part| part.number == p.part));
    match parts.events.iter().filter(unknown).count() {
        0 => {}
        1 => said.push("1 MIDI event of a part of the recording that is not known was not placed.".to_string()),
        n => said.push(format!("{n} MIDI events of parts of the recording that are not known were not placed.")),
    }
    let several = parts.several();
    let tracks = track_plans(s, &built, several, several);
    let mut notices = pass_notices(plan, &tracks, false, shifts);
    notices.extend(lead_only_notices);
    PreparedMidi { built, ends, tracks, several, journal: plan.midi_journal.clone(), said, notices }
}

/// Rule 3.3's notice, in the log (`said`) and as its track's own notice (review finding 6: the status
/// line reads the notices, never the engine's last 100 messages): each track's take that lies wholly
/// before its start, with where it begins on the timeline and how long it spans.
fn say_lead_only(s: &transit_model::Session, takes: &[(TrackId, Samples, Samples)], said: &mut Vec<String>) -> Vec<Said> {
    let mut notices = Vec::new();
    for &(track, at, span) in takes {
        let name = s.track(track).map_or_else(String::new, |t| t.name.clone());
        let note = crate::take_placement::lead_only_note(&name, s.sample_rate.seconds(span), &s.format_position(at, s.edit.main_counter));
        said.push(note.clone());
        notices.push(Said::new(track, Reason::LeadOnly(note)));
    }
    notices
}

/// Where each track's clips of a built pass go in `s`. `looped`: they are takes of their own, never an
/// overdub. `apart`: they need not follow one another, so only what lies under one of them is in the way.
fn track_plans(s: &transit_model::Session, built: &[Built], looped: bool, apart: bool) -> Vec<TrackPlan> {
    let mut tracks: Vec<TrackPlan> = Vec::new();
    for b in built {
        if tracks.iter().any(|t| t.track == b.track) {
            continue;
        }
        let track = b.track;
        let span = built.iter().filter(|b| b.track == track).map(|b| b.range).reduce(|a, b| Range::new(a.start.min(b.start), a.end.max(b.end)));
        let Some(span) = span else { continue };
        let spans: Vec<Range> = if apart { built.iter().filter(|b| b.track == track).map(|b| b.range).collect() } else { vec![span] };
        let covered: Vec<ClipId> = s
            .track(track)
            .map(|t| {
                t.clips()
                    .iter()
                    .filter(|c| matches!(c.content, ClipContent::Midi { .. }) && spans.iter().any(|span| c.range().intersect(span).is_some()))
                    .map(|c| c.id)
                    .collect()
            })
            .unwrap_or_default();
        // One clip in the way merges (overdub); several, a loop recording, or a looped clip keep
        // the old material as the previous take on a duplicated playlist (ADR 0069 section 4.1:
        // over a loop the take is a clip of its own). A looped clip is never merged into: its loop
        // would hide the take's events past the loop's end and repeat those inside it every cycle.
        let looped_clip = |id: ClipId| s.find_clip(id).is_some_and(|(_, c)| c.looping.is_some_and(|l| l.is_valid()));
        let merge_into = match (looped, covered.as_slice()) {
            (false, [only]) if !looped_clip(*only) => Some(*only),
            _ => None,
        };
        tracks.push(TrackPlan { track, merge_into, duplicate: merge_into.is_none() && !covered.is_empty() });
    }
    tracks
}

/// What a pass says of its MIDI tracks: its press's estimate and loss.
fn pass_notices(plan: &Recording, tracks: &[TrackPlan], estimated: bool, shifts: Shifts<'_>) -> Vec<Said> {
    // The estimate is said of every MIDI track the pass places; the loss of every MIDI track the
    // pass armed (the tracks its shifts list, every armed track's, ADR 0073 rule 3.12) and every
    // track it places: the replay ring may have evicted a track's only note-on, so a track with no
    // clip can be the one that lost MIDI (review finding 1). Each its own notice, never merged with
    // an audio take's (the recording-notice rulings of 2026-12-15).
    let mut notices: Vec<Said> = Vec::new();
    if estimated {
        notices.extend(tracks.iter().map(|t| Said::new(t.track, Reason::Estimated)));
    }
    if plan.press.as_ref().is_some_and(|p| p.press_lost) {
        let mut lost: Vec<TrackId> = shifts.0.iter().map(|s| s.track).collect();
        for t in tracks {
            if !lost.contains(&t.track) {
                lost.push(t.track);
            }
        }
        notices.extend(lost.into_iter().map(|track| Said::new(track, Reason::MidiPressLost)));
    }
    notices
}

/// Place a prepared MIDI pass with the pass's `numbers` (the caller makes the pass one undo step,
/// [`crate::io::place_pass`]). Returns the clips it created or merged into, and the lap of each new (not merged) clip. A clip counts as
/// placed only once it is found on its track, never because its id was allocated. `Err` with the
/// reason when a playlist could not be copied or a clip did not land: the session is then left part
/// way, and the caller rolls the whole pass back ([`crate::io::place_pass`]).
pub fn commit(e: &mut Engine, prepared: PreparedMidi, numbers: &crate::takes::pass::Numbers) -> Result<(Vec<ClipId>, Vec<i64>), String> {
    let PreparedMidi { built, ends, tracks, several, .. } = prepared;
    if built.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let mut ids = Vec::new();
    let mut laps = Vec::new();
    for TrackPlan { track, merge_into, duplicate } in tracks {
        let name = e.session().track(track).map(|t| t.name.clone()).ok_or_else(|| TRACK_GONE.to_string())?;
        // The track as it stood before the pass placed anything: the old state at each end (S3).
        let before = e.session().track(track).cloned();
        let mine: Vec<(&Built, Samples)> = built.iter().zip(ends.iter().copied()).filter(|(b, _)| b.track == track).collect();
        let coverage: Vec<Range> = mine.iter().map(|(b, _)| b.range).collect();
        if merge_into.is_none() {
            // The stacks' derived numbers, written before anything is duplicated or moved (B.3).
            crate::takes::materialize_over(e.session_mut(), track, &coverage);
        }
        if duplicate {
            let previous = e.session().track(track).map_or(0, |t| t.active_playlist);
            e.execute("track.playlist_duplicate", &json!({"track": track.0})).map_err(|err| copy_refused(&name, &err.to_string()))?;
            crate::takes::number_covered(e.session_mut(), track, &coverage, previous, numbers.baseline(track));
        }
        let base = e.session().track(track).map_or(0, |t| t.active_playlist);
        let mut new = Vec::new();
        let playlists = e.session().track(track).map_or(0, |t| t.playlists.len());
        let ranges = coverage.clone();
        // Each take after the track's first goes on a new playlist, as audio's do: the first one
        // goes where the track plays, so a pass whose first lap held nothing is still heard.
        for (k, (b, recorded)) in mine.into_iter().enumerate() {
            if k > 0
                && let Some(t) = e.session_mut().track_mut(track)
            {
                t.playlists.push(transit_model::Playlist::new(format!("{}.{:02}", t.name, t.playlists.len() + 1)));
                t.active_playlist = t.playlists.len() - 1;
            }
            let s = e.session_mut();
            let (sr, tempo) = (s.sample_rate, s.tempo.clone());
            if let Some(id) = merge_into {
                if !s.track(track).is_some_and(|t| t.clips().iter().any(|c| c.id == id)) {
                    return Err(overdub_gone(&name));
                }
                // An overdub writes into the clip: never into an edit-locked one (#819, S.12); a
                // time-locked clip takes it.
                if s.find_clip(id).is_some_and(|(_, c)| c.edit_locked) {
                    return Err(format!("{name} has a locked clip where this pass recorded"));
                }
                merge(s, id, b, &tempo, sr);
                // S3's `e` for a merged piece is where it ends as recorded, "min(p1, the pass's
                // end)" (ADR 0069 4.3), never the extent added to play its last event (#808).
                if let Some(before) = &before {
                    crate::punch_edges::exit(s, before, track, recorded, Some(id), None);
                }
                ids.push(id);
            } else {
                let cid = s.new_clip_id();
                let n = s.track(track).map_or(0, |t| t.playlists.iter().map(|p| p.clips.len()).sum::<usize>()) + 1;
                let clip_name = format!("{}_{n:02}", crate::io::sanitize_name(&name));
                // A locked clip under the take refuses the pass (#819, ADR 0039 S.12's reason).
                if crate::edit::try_place_clip(s, track, Clip::midi(cid, clip_name, b.range.start, b.range.len(), b.sequence.clone())).is_err() {
                    return Err(format!("{name} has a locked clip where this pass recorded"));
                }
                if !s.track(track).is_some_and(|t| t.clips().iter().any(|c| c.id == cid)) {
                    return Err(format!("the MIDI clip could not be placed on {name}"));
                }
                // Laps after the first go on playlists of their own, with no old material to resume.
                if k == 0
                    && !several
                    && let Some(before) = &before
                {
                    crate::punch_edges::exit(s, before, track, b.range.end, None, Some(cid));
                }
                ids.push(cid);
                let lap = i64::try_from(b.pass).unwrap_or(i64::MAX);
                laps.push(lap);
                new.push((cid, numbers.take(lap)));
            }
        }
        // The track plays what it played before the passes, with the newest pass on top (#25).
        if merge_into.is_none() {
            crate::takes::settle_new_takes(e.session_mut(), track, base, &new)
                .map_err(|_| format!("{name} has a locked clip where this pass recorded"))?;
        }
        if several {
            crate::takes::drop_new_empties(e.session_mut(), track, playlists);
            // Where the old material resumes after a part, its own state comes back (S3): after all of
            // them lie in place, and not where another part of the pass goes on there.
            let own: Vec<Option<u32>> = new.iter().map(|(_, n)| *n).collect();
            for r in ranges {
                let resumes = |c: &Clip| c.start == r.end && !own.contains(&c.take);
                if let Some(before) = &before
                    && e.session().track(track).is_some_and(|t| t.clips().iter().any(resumes))
                {
                    crate::punch_edges::exit(e.session_mut(), before, track, r.end, None, None);
                }
            }
        }
    }
    Ok((ids, laps))
}

/// Overdub: the new notes join the clip, which grows to cover the take (nothing else is in the
/// way: the caller found this the only clip in the range). Every event, existing or incoming, is
/// rebased onto the final clip start, so the final left edge decides what is hidden (ADR 0052
/// decisions 8 and 17.11): a hidden event the new start passes sounds, an incoming event before
/// the final start stays hidden. The controller state where the clip's own material resumes after
/// the take is the caller's ([`crate::punch_edges::exit`], ADR 0069 section 4.3, S3).
pub(crate) fn merge(s: &mut transit_model::Session, id: ClipId, built: &Built, tempo: &TempoMap, sr: SampleRate) {
    let Some(clip) = s.find_clip_mut(id) else { return };
    let old_start = clip.start;
    let start = old_start.min(built.range.start);
    let end = clip.end().max(built.range.end);
    let (old_base, new_base) = (tempo.samples_to_ticks(old_start, sr), tempo.samples_to_ticks(built.range.start, sr));
    let ClipContent::Midi { sequence } = &mut clip.content else { return };
    // Existing material moves with the clip start; the new material is relative to its own start.
    let shift = (old_base - tempo.samples_to_ticks(start, sr)).max(0);
    sequence.retime(|start, length| (start + shift, length), |tick| tick + shift);
    let delta = new_base - tempo.samples_to_ticks(start, sr);
    for n in &built.sequence.notes {
        sequence.notes.push(Note { start: n.start + delta, ..*n });
    }
    for c in &built.sequence.ctrls {
        sequence.ctrls.push(CtrlEvent { tick: c.tick + delta, ..*c });
    }
    sequence.sort();
    clip.start = start;
    clip.length = end - start;
}

#[cfg(test)]
#[path = "midi_take_boundary_tests.rs"]
mod boundary_tests;

#[cfg(test)]
#[path = "midi_take_playback_tests.rs"]
mod playback_tests;

#[cfg(test)]
#[path = "midi_take_fixed_edge_tests.rs"]
mod fixed_edge_tests;

#[cfg(test)]
#[path = "midi_take_edges_on_main_tests.rs"]
mod edges_on_main_tests;

#[cfg(test)]
#[path = "midi_take_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "midi_press_shift_tests.rs"]
mod midi_press_shift_tests;
#[cfg(test)]
#[path = "midi_press_tests.rs"]
mod midi_press_tests;
#[cfg(test)]
#[path = "midi_take_shift_tests.rs"]
mod shift_tests;
#[cfg(test)]
#[path = "midi_take_tempo_shift_tests.rs"]
mod tempo_shift_tests;
