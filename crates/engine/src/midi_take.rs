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
    pub msg: Msg,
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

/// One track's take where it is placed (ADR 0073 rule 3.5): every event at `o - s`, after
/// [`taken`] decided on `o` unshifted what is kept, dropped or a pickup. With a pickup the first
/// stretch starts where the count-in start is placed; without one it starts at the latch, and
/// what is placed before it (the count-in's controllers, and the events with `0 <= o < s`, notes
/// included) is kept hidden before the clip's start, never dropped. A shift of 0 changes nothing.
fn shifted(t: Taken, s: Samples) -> Taken {
    if s <= 0 {
        return t;
    }
    let place = |e: RecEvent| RecEvent { offset: e.offset.saturating_sub(s), ..e };
    let mut events: Vec<RecEvent> = t.events.into_iter().map(place).collect();
    let mut hidden: Vec<RecEvent> = t.hidden.into_iter().map(place).collect();
    if t.lead < 0 {
        return Taken { lead: t.lead.saturating_sub(s), events, hidden };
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
            if shift <= 0 || t.lead < 0 || t.events.is_empty() || t.events.iter().any(|e| e.offset >= shift) {
                return None;
            }
            let (first, last) = (t.events[0].offset, t.events[t.events.len() - 1].offset);
            Some((track, first - shift, last - first))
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
    press: &[crate::take_placement::LeadPiece],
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
        // A punch's press lead (ADR 0073 rule 3.13): its pieces apart from the take come first.
        let (taken_track, apart) =
            if press.is_empty() || cut.punch.is_some() { (taken(mine, cut), Vec::new()) } else { press_taken(mine, press, cut, shift) };
        // An event at or past the pass's end is not the pass's (#808), decided on its offset
        // unshifted, as what is kept, dropped or a pickup is (ADR 0073 rule 3.5).
        let taken_track = Taken { events: taken_track.events.into_iter().filter(|e| e.offset < end).collect(), ..taken_track };
        let Taken { lead, events: mine, hidden } = shifted(taken_track, shift);
        // Stop and the end where they are placed (`end` counts as captured: `Recording::end`).
        let (cut, placed_end) = (&Cut { stop: cut.stop.saturating_sub(shift), ..*cut }, end.saturating_sub(shift));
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
            // Stop never cuts off what was captured: the transport can halt at a punch end or
            // the end of the session before Stop, leaving the position behind the events.
            let stop = cut.stop.max(last);
            let reach = cut.start.saturating_add(clip_reach(&mine, cut.stop));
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
            let free = playable_end(tempo, sr, &mine, at, start, recorded, bound);
            let range = Range::new(start, track_of.map_or(free, |s| bound_end(s, track, start, recorded, free)));
            let hold = range.end.min(reach);
            let edge = track_of.and_then(|s| overdub_end(s, track, Range::new(range.start, hold))).map_or(range.end, |d| d.max(range.end));
            vec![Segment { window: Range::new(lead, stop.saturating_add(1)), range, origin: from, hold, edge }]
        };
        let segments: Vec<Segment> = apart.into_iter().chain(laps).collect();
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
                for e in &hidden {
                    match e.msg {
                        Msg::NoteOn { pitch, velocity } => held.push((e.channel, pitch, e.offset, velocity.clamp(1, 127), true)),
                        Msg::NoteOff { pitch, velocity } => {
                            if let Some(i) = held.iter().position(|h| h.0 == e.channel && h.1 == pitch) {
                                let note = held.remove(i);
                                close(&mut sequence, note, at(e.offset), if velocity == 0 { 64 } else { velocity.min(127) });
                            }
                        }
                        _ => sequence.ctrls.extend(ctrl_event(e, before(cut.start.saturating_add(e.offset)))),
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
    }
    (out, merged, unplayable)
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
    let (press, estimated) = press_pieces(plan.press.as_ref(), events, &cut);
    let (mut built, merged) = {
        let s = e.session();
        let (takes, merged, unplayable) = build_takes(&s.tempo, s.sample_rate, events, &cut, wrap, end, Some(s), shifts, &press);
        let (built, ends): (Vec<Built>, Vec<Samples>) = takes.into_iter().unzip();
        (built, (merged, unplayable, ends))
    };
    let (merged, unplayable, ends) = merged;
    // S2 after the builder: the entry events it generates are never moved one tick early
    // (ADR 0026 amendment 2026-12-13: the move is for recorded events, never generated ones).
    crate::punch_edges::entry(&mut built, plan, events, held);
    // Said once the pass is placed, never for a refused one (#25).
    let mut said = if merged > 0 { vec![crate::take_laps::over_limit_note(merged)] } else { Vec::new() };
    if estimated {
        said.push(crate::take_origin::ESTIMATED.to_string());
    }
    // A press whose replay ring lost MIDI says so once per pass, whatever its timing (part 7.7).
    if plan.press.as_ref().is_some_and(|p| p.press_lost) {
        said.push(crate::take_origin::PRESS_LOST.to_string());
    }
    // Rule 3.3's notice, in the log and as its track's own notice (review finding 6: the status
    // line reads the notices, never the engine's last 100 messages).
    let mut lead_only_notices: Vec<Said> = Vec::new();
    for (track, at, span) in lead_only(events, &cut, shifts, end) {
        let s = e.session();
        let name = s.track(track).map_or_else(String::new, |t| t.name.clone());
        let note =
            crate::take_placement::lead_only_note(&name, s.sample_rate.seconds(span), &s.format_position(plan.start + at, s.edit.main_counter));
        said.push(note.clone());
        lead_only_notices.push(Said::new(track, Reason::LeadOnly(note)));
    }
    if unplayable > 0 {
        said.push(unplayable_note(unplayable));
    }
    let mut tracks: Vec<TrackPlan> = Vec::new();
    let looped = plan.pass.is_some() || built.iter().any(|b| b.pass > 0);
    for b in &built {
        if tracks.iter().any(|t| t.track == b.track) {
            continue;
        }
        let track = b.track;
        let span = built.iter().filter(|b| b.track == track).map(|b| b.range).reduce(|a, b| Range::new(a.start.min(b.start), a.end.max(b.end)));
        let Some(span) = span else { continue };
        let covered: Vec<ClipId> = e
            .session()
            .track(track)
            .map(|t| {
                t.clips()
                    .iter()
                    .filter(|c| matches!(c.content, ClipContent::Midi { .. }) && c.range().intersect(&span).is_some())
                    .map(|c| c.id)
                    .collect()
            })
            .unwrap_or_default();
        // One clip in the way merges (overdub); several, a loop recording, or a looped clip keep
        // the old material as the previous take on a duplicated playlist (ADR 0069 section 4.1:
        // over a loop the take is a clip of its own). A looped clip is never merged into: its loop
        // would hide the take's events past the loop's end and repeat those inside it every cycle.
        let looped_clip = |id: ClipId| e.session().find_clip(id).is_some_and(|(_, c)| c.looping.is_some_and(|l| l.is_valid()));
        let merge_into = match (looped, covered.as_slice()) {
            (false, [only]) if !looped_clip(*only) => Some(*only),
            _ => None,
        };
        tracks.push(TrackPlan { track, merge_into, duplicate: merge_into.is_none() && !covered.is_empty() });
    }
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
        for t in &tracks {
            if !lost.contains(&t.track) {
                lost.push(t.track);
            }
        }
        notices.extend(lost.into_iter().map(|track| Said::new(track, Reason::MidiPressLost)));
    }
    notices.extend(lead_only_notices);
    PreparedMidi { built, ends, tracks, journal: plan.midi_journal.clone(), said, notices }
}

/// Place a prepared MIDI pass with the pass's `numbers` (the caller makes the pass one undo step,
/// [`crate::io::place_pass`]). Returns the clips it created or merged into, and the lap of each new (not merged) clip. A clip counts as
/// placed only once it is found on its track, never because its id was allocated. `Err` with the
/// reason when a playlist could not be copied or a clip did not land: the session is then left part
/// way, and the caller rolls the whole pass back ([`crate::io::place_pass`]).
pub fn commit(e: &mut Engine, prepared: PreparedMidi, numbers: &crate::takes::pass::Numbers) -> Result<(Vec<ClipId>, Vec<i64>), String> {
    let PreparedMidi { built, ends, tracks, .. } = prepared;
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
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use serde_json::json;
    use transit_time::TICKS_PER_QUARTER;

    const T: TrackId = TrackId(1);

    // The default session: 120 bpm, 4/4, 48 kHz, so a quarter note is 24,000 samples and
    // 960 ticks.
    fn ev(offset: Samples, msg: Msg) -> RecEvent {
        RecEvent { track: T, channel: 0, offset, msg }
    }
    fn on(offset: Samples, pitch: u8) -> RecEvent {
        ev(offset, Msg::NoteOn { pitch, velocity: 90 })
    }
    fn off(offset: Samples, pitch: u8) -> RecEvent {
        ev(offset, Msg::NoteOff { pitch, velocity: 0 })
    }
    fn tempo() -> (TempoMap, SampleRate) {
        let s = transit_model::Session::default();
        (s.tempo.clone(), s.sample_rate)
    }
    fn cut(start: Samples, stop: Samples) -> Cut {
        Cut { start, pass: None, punch: None, stop, count_in: Some(0) }
    }
    /// A pass latched at `start` after a count-in of `n` samples.
    fn cut_in(start: Samples, stop: Samples, n: Samples) -> Cut {
        Cut { count_in: Some(n), ..cut(start, stop) }
    }

    #[test]
    fn notes_pair_and_convert_to_ticks_from_the_latch() {
        let (tempo, sr) = tempo();
        let events = [on(0, 60), off(24_000, 60), on(24_000, 64), off(60_000, 64)];
        let built = build(&tempo, sr, &events, &cut(96_000, 96_000));
        assert_eq!(built.len(), 1);
        assert_eq!(built[0].range, Range::new(96_000, 192_000));
        let q = TICKS_PER_QUARTER;
        let notes: Vec<_> = built[0].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length, n.velocity, n.release_velocity)).collect();
        assert_eq!(notes, vec![(60, 0, q, 90, 64), (64, q, q * 3 / 2, 90, 64)]);
    }

    #[test]
    fn a_note_held_at_stop_ends_at_the_stop_sample_and_a_stray_release_is_ignored() {
        let (tempo, sr) = tempo();
        let events = [off(100, 50), on(48_000, 60)];
        let built = build(&tempo, sr, &events, &cut(0, 72_000));
        let n = built[0].sequence.notes[0];
        assert_eq!((n.start, n.length), (TICKS_PER_QUARTER * 2, TICKS_PER_QUARTER));
        assert_eq!(built[0].sequence.notes.len(), 1);
    }

    #[test]
    fn controllers_are_kept_with_or_without_notes_and_nothing_played_makes_nothing() {
        let (tempo, sr) = tempo();
        let events = [
            ev(0, Msg::Cc { cc: 64, value: 127 }),
            on(12_000, 60),
            ev(18_000, Msg::PitchBend { value: 8192 + 100 }),
            ev(20_000, Msg::Cc { cc: 123, value: 0 }),
            off(24_000, 60),
            ev(24_000, Msg::Cc { cc: 64, value: 0 }),
        ];
        let built = build(&tempo, sr, &events, &cut(0, 48_000));
        let kinds: Vec<_> = built[0].sequence.ctrls.iter().map(|c| (c.tick, c.kind, c.value)).collect();
        assert_eq!(
            kinds,
            vec![(0, CtrlKind::Cc(64), 127), (TICKS_PER_QUARTER * 3 / 4, CtrlKind::PitchBend, 100), (TICKS_PER_QUARTER, CtrlKind::Cc(64), 0)]
        );
        let pedal = build(&tempo, sr, &[ev(0, Msg::Cc { cc: 64, value: 127 })], &cut(0, 48_000));
        assert_eq!(pedal.len(), 1);
        assert!(pedal[0].sequence.notes.is_empty());
        assert_eq!(pedal[0].sequence.ctrls, vec![CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::Cc(64), value: 127 }]);
        assert!(build(&tempo, sr, &[], &cut(0, 48_000)).is_empty());
    }

    #[test]
    fn loop_passes_split_by_the_loop_length_and_a_note_crossing_the_wrap_continues() {
        let (tempo, sr) = tempo();
        // Loop of two beats (48,000 samples) starting at 96,000; two passes.
        let events = [on(0, 60), off(24_000, 60), on(40_000, 62), off(60_000, 62), on(60_000, 64), off(72_000, 64)];
        let c = Cut { start: 96_000, pass: Some(48_000), punch: None, stop: 0, count_in: None };
        let built = build(&tempo, sr, &events, &c);
        assert_eq!(
            built.iter().map(|b| (b.pass, b.range)).collect::<Vec<_>>(),
            vec![(0, Range::new(96_000, 144_000)), (1, Range::new(96_000, 144_000))]
        );
        let first: Vec<_> = built[0].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
        assert_eq!(
            first,
            vec![(60, 0, TICKS_PER_QUARTER), (62, TICKS_PER_QUARTER * 40_000 / 24_000, TICKS_PER_QUARTER * 2 - TICKS_PER_QUARTER * 40_000 / 24_000)]
        );
        let second: Vec<_> = built[1].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
        assert_eq!(second, vec![(62, 0, TICKS_PER_QUARTER / 2), (64, TICKS_PER_QUARTER / 2, TICKS_PER_QUARTER / 2)]);
    }

    fn assert_held_note_laps(release: Samples, expected: &[(i64, i64)]) {
        let (tempo, sr) = tempo();
        let events = [ev(36_000, Msg::NoteOn { pitch: 67, velocity: 103 }), off(release, 67)];
        // Exercise both explicit loop recording and ordinary recording across transport wraps.
        for pass in [Some(48_000), None] {
            let c = Cut { start: 96_000, pass, punch: None, stop: 0, count_in: None };
            let built = build_wrapping(&tempo, sr, &events, &c, Some(Range::new(96_000, 144_000)));
            assert_eq!(built.len(), expected.len(), "pass={pass:?}, release={release}");
            for (k, (b, &(start, length))) in built.iter().zip(expected).enumerate() {
                assert_eq!((b.track, b.pass, b.range), (T, k, Range::new(96_000, 144_000)));
                assert_eq!(b.sequence.notes.len(), 1);
                let n = b.sequence.notes[0];
                assert_eq!((n.pitch, n.velocity, n.channel, n.start, n.length), (67, 103, 0, start, length));
            }
        }
    }

    #[test]
    fn a_note_held_across_one_wrap_resumes_at_zero_in_the_next_lap() {
        let q = TICKS_PER_QUARTER;
        assert_held_note_laps(60_000, &[(q * 3 / 2, q / 2), (0, q / 2)]);
    }

    #[test]
    fn a_note_held_across_two_wraps_resumes_in_both_following_laps() {
        let q = TICKS_PER_QUARTER;
        assert_held_note_laps(108_000, &[(q * 3 / 2, q / 2), (0, q * 2), (0, q / 2)]);
    }

    #[test]
    fn a_note_released_exactly_at_a_loop_end_has_no_remainder() {
        let q = TICKS_PER_QUARTER;
        assert_held_note_laps(48_000, &[(q * 3 / 2, q / 2)]);
        assert_held_note_laps(96_000, &[(q * 3 / 2, q / 2), (0, q * 2)]);
    }

    #[test]
    fn journal_recovery_resumes_a_held_note_across_two_wraps() {
        use crate::midi_journal::{Header, Latch, Record, Writer, recover};

        for pass in [Some(48_000), None] {
            let (mut e, t) = midi_engine();
            let range = Range::new(96_000, 144_000);
            e.session_mut().edit.loop_playback = true;
            e.session_mut().edit.loop_range = range;
            let latch = Latch { output_frame: 10_000, position: range.start, device_rate: 48_000, session_rate: 48_000 };
            let header = Header::new(latch, &plan(range.start, pass), Some(range), vec![t]);
            let path = transit_test_support::TestDir::file("midi-wrap", "midijournal");
            let mut writer = Writer::new(path.to_path_buf());
            let records = [
                Record {
                    frame: 46_000,
                    track: t,
                    channel: 2,
                    approximate: false,
                    msg: Msg::NoteOn { pitch: 67, velocity: 103 },
                    lead: 0,
                    unmapped: false,
                    press: false,
                },
                Record {
                    frame: 118_000,
                    track: t,
                    channel: 2,
                    approximate: false,
                    msg: Msg::NoteOff { pitch: 67, velocity: 75 },
                    lead: 0,
                    unmapped: false,
                    press: false,
                },
            ];
            writer.append(&header, &records, records.len()).unwrap();
            writer.flush().unwrap();
            let ids = recover(&mut e, &path).unwrap();
            writer.discard();
            assert_eq!(ids.len(), 3);
            let q = TICKS_PER_QUARTER;
            for (id, (start, length, release)) in ids.iter().zip([(q * 3 / 2, q / 2, 64), (0, q * 2, 64), (0, q / 2, 75)]) {
                let clip = e.session().track(t).unwrap().playlists.iter().flat_map(|p| &p.clips).find(|c| c.id == *id).unwrap();
                assert_eq!(clip.range(), range);
                let ClipContent::Midi { sequence } = &clip.content else { panic!("not MIDI") };
                assert_eq!(sequence.notes.len(), 1);
                let n = sequence.notes[0];
                assert_eq!((n.pitch, n.velocity, n.channel, n.start, n.length, n.release_velocity), (67, 103, 2, start, length, release));
            }
        }
    }

    #[test]
    fn a_punch_keeps_only_its_range() {
        let (tempo, sr) = tempo();
        let events = [on(0, 60), off(24_000, 60), on(30_000, 62), off(40_000, 62), on(60_000, 64), off(66_000, 64)];
        let c = Cut { start: 0, pass: None, punch: Some(Range::new(24_000, 48_000)), stop: 72_000, count_in: None };
        let built = build(&tempo, sr, &events, &c);
        assert_eq!(built[0].range, Range::new(24_000, 48_000));
        assert_eq!(built[0].sequence.notes.iter().map(|n| n.pitch).collect::<Vec<_>>(), vec![62]);
    }

    fn midi_engine() -> (Engine, TrackId) {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "midi"})).unwrap();
        let t = e.session().tracks[0].id;
        (e, t)
    }
    fn plan(start: Samples, pass: Option<Samples>) -> Recording {
        Recording {
            start,
            pass,
            punch: None,
            rate: 48_000,
            takes: Vec::new(),
            midi_journal: None,
            midi_placed: false,
            cycle: None,
            end: None,
            count_in: None,
            pass_id: None,
            punch_in: false,
            press: None,
            latch_id: None,
            press_format: false,
            midi_expected: false,
            midi_tracks: Vec::new(),
        }
    }
    fn two_notes(t: TrackId) -> Vec<RecEvent> {
        let mut v = vec![on(0, 60), off(24_000, 60), on(24_000, 64), off(48_000, 64)];
        for e in &mut v {
            e.track = t;
        }
        v
    }
    fn notes_of(e: &Engine, id: ClipId) -> Vec<(u8, i64, i64)> {
        let clip = e.session().tracks.iter().flat_map(|t| t.playlists.iter()).flat_map(|p| p.clips.iter()).find(|c| c.id == id).unwrap();
        match &clip.content {
            ClipContent::Midi { sequence } => sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect(),
            _ => panic!("not a MIDI clip"),
        }
    }

    #[test]
    fn two_played_notes_become_one_clip_in_one_undo_step_that_survives_undo_redo_and_save() {
        let (mut e, t) = midi_engine();
        let undo = e.undo_history().len();
        let ids = place_midi_recording(&mut e, &plan(96_000, None), &two_notes(t), 96_000);
        assert_eq!(ids.len(), 1);
        let clip = e.session().find_clip(ids[0]).unwrap().1.clone();
        assert_eq!((clip.start, clip.length), (96_000, 96_000));
        assert!(clip.name.ends_with("_01"), "{}", clip.name);
        let q = TICKS_PER_QUARTER;
        assert_eq!(notes_of(&e, ids[0]), vec![(60, 0, q), (64, q, q)]);
        assert_eq!(e.undo_history().len(), undo + 1);
        assert_eq!(e.undo_history().last().map(String::as_str), Some("Record"));
        // Saved and loaded again, the clip is the same.
        let json = serde_json::to_string(e.session()).unwrap();
        let loaded: transit_model::Session = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.find_clip(ids[0]).unwrap().1, &clip);
        e.undo();
        assert!(e.session().track(t).unwrap().clips().is_empty(), "undo removes the clip");
        e.redo();
        assert_eq!(notes_of(&e, ids[0]).len(), 2);
    }

    #[test]
    fn nothing_played_places_nothing_and_adds_no_undo_step() {
        let (mut e, t) = midi_engine();
        let undo = e.undo_history().len();
        assert!(place_midi_recording(&mut e, &plan(0, None), &[], 96_000).is_empty());
        let ignored_mode = [RecEvent { track: t, ..ev(0, Msg::Cc { cc: 123, value: 0 }) }];
        assert!(place_midi_recording(&mut e, &plan(0, None), &ignored_mode, 96_000).is_empty());
        assert_eq!(e.undo_history().len(), undo);
        assert!(e.session().track(t).unwrap().clips().is_empty());
    }

    #[test]
    fn overdub_merges_into_the_clip_under_the_take_as_one_undo_step() {
        let (mut e, t) = midi_engine();
        let first = place_midi_recording(&mut e, &plan(0, None), &two_notes(t), 192_000)[0];
        let undo = e.undo_history().len();
        // Played again from the third beat, inside the same clip.
        let ids = place_midi_recording(&mut e, &plan(48_000, None), &two_notes(t), 96_000);
        assert_eq!(ids, vec![first]);
        assert_eq!(e.session().track(t).unwrap().clips().len(), 1);
        let q = TICKS_PER_QUARTER;
        assert_eq!(notes_of(&e, first), vec![(60, 0, q), (64, q, q), (60, 2 * q, q), (64, 3 * q, q)]);
        assert_eq!(e.undo_history().len(), undo + 1);
        e.undo();
        assert_eq!(notes_of(&e, first).len(), 2, "undo takes only the overdub back");
    }

    /// An overdub never writes into an edit-locked clip (#819, ADR 0039 S.12): the pass is not
    /// placed and the reason names the lock. A time-locked clip takes the overdub.
    #[test]
    fn an_overdub_into_an_edit_locked_clip_is_refused_and_a_time_locked_one_takes_it() {
        for edit_lock in [false, true] {
            let (mut e, t) = midi_engine();
            let first = place_midi_recording(&mut e, &plan(0, None), &two_notes(t), 192_000)[0];
            let name = e.session().track(t).unwrap().name.clone();
            let c = e.session_mut().find_clip_mut(first).unwrap();
            (c.edit_locked, c.time_locked) = (edit_lock, !edit_lock);
            let mark = e.message_pushes();
            let ids = place_midi_recording(&mut e, &plan(48_000, None), &two_notes(t), 96_000);
            if edit_lock {
                assert!(ids.is_empty(), "not placed");
                assert_eq!(notes_of(&e, first).len(), 2, "the edit-locked clip keeps its notes");
                let said = format!("{name} has a locked clip where this pass recorded");
                assert!(e.messages_since(mark).iter().any(|m| m.contains(&said)), "{:?}", e.messages_since(mark));
            } else {
                assert_eq!(ids, vec![first]);
                assert_eq!(notes_of(&e, first).len(), 4, "a time-locked clip takes the overdub");
            }
        }
    }

    #[test]
    fn overdub_before_and_past_the_clip_grows_it_and_keeps_the_old_notes_in_place() {
        let (mut e, t) = midi_engine();
        let first = place_midi_recording(&mut e, &plan(48_000, None), &two_notes(t), 48_000)[0];
        // From one beat before the clip, running a beat past its end.
        let ids = place_midi_recording(&mut e, &plan(24_000, None), &two_notes(t), 96_000);
        assert_eq!(ids, vec![first]);
        let clip = e.session().find_clip(first).unwrap().1.clone();
        assert_eq!((clip.start, clip.end()), (24_000, 120_000));
        let q = TICKS_PER_QUARTER;
        // The old notes sit a beat later in the grown clip; the new ones start at its start.
        assert_eq!(notes_of(&e, first), vec![(60, 0, q), (60, q, q), (64, q, q), (64, 2 * q, q)]);
    }

    #[test]
    fn a_take_across_several_clips_keeps_them_as_the_previous_take_on_a_duplicated_playlist() {
        let (mut e, t) = midi_engine();
        let a = place_midi_recording(&mut e, &plan(0, None), &two_notes(t), 48_000)[0];
        let b = place_midi_recording(&mut e, &plan(96_000, None), &two_notes(t), 48_000)[0];
        let undo = e.undo_history().len();
        let ids = place_midi_recording(&mut e, &plan(0, None), &two_notes(t), 144_000);
        assert_eq!(ids.len(), 1);
        assert!(ids[0] != a && ids[0] != b);
        assert_eq!(e.undo_history().len(), undo + 1, "the duplicate and the placement are one step");
        let tr = e.session().track(t).unwrap();
        assert_eq!(tr.playlists.len(), 2);
        assert_eq!(tr.clips().len(), 1);
        assert_eq!(tr.playlists[0].clips.len(), 2, "the old clips stay as the previous take");
    }

    #[test]
    fn loop_recording_makes_each_pass_a_take_on_its_own_playlist() {
        let (mut e, t) = midi_engine();
        let mut events = vec![on(0, 60), off(12_000, 60), on(48_000 + 24_000, 62), off(48_000 + 36_000, 62)];
        for ev in &mut events {
            ev.track = t;
        }
        let undo = e.undo_history().len();
        let ids = place_midi_recording(&mut e, &plan(96_000, Some(48_000)), &events, 0);
        assert_eq!(ids.len(), 2);
        let tr = e.session().track(t).unwrap();
        assert_eq!(tr.playlists.len(), 2);
        // The newest pass plays, on the playlist the track played before (#25).
        assert_eq!(tr.active_playlist, 0);
        assert_eq!(tr.playlists[0].clips[0].id, ids[1]);
        assert_eq!(tr.playlists[1].clips[0].id, ids[0]);
        assert_eq!(tr.playlists[0].clips[0].range(), Range::new(96_000, 144_000));
        assert_eq!(tr.playlists[1].clips[0].range(), Range::new(96_000, 144_000));
        assert_eq!(tr.take_stacks()[0].active(), Some(2));
        assert_eq!(e.undo_history().len(), undo + 1);
        assert_eq!(notes_of(&e, ids[0]), vec![(60, 0, TICKS_PER_QUARTER / 2)]);
        assert_eq!(notes_of(&e, ids[1]), vec![(62, TICKS_PER_QUARTER, TICKS_PER_QUARTER / 2)]);
    }

    fn on_track(t: TrackId, mut v: Vec<RecEvent>) -> Vec<RecEvent> {
        for e in &mut v {
            e.track = t;
        }
        v
    }

    /// Issue #18: Record pressed while the transport cycles. The position at Stop is back inside
    /// the loop, so the stop sample is behind the events; the notes of every pass must survive.
    #[test]
    fn recording_across_a_transport_wrap_commits_each_pass_as_a_take_and_never_discards() {
        let (mut e, t) = midi_engine();
        e.session_mut().edit.loop_playback = true;
        e.session_mut().edit.loop_range = Range::new(96_000, 144_000);
        // Started at 120,000 (inside the loop): 24,000 samples to the loop end, then whole passes.
        let events = on_track(
            t,
            vec![
                on(0, 60),
                off(12_000, 60),
                on(24_000 + 12_000, 62),
                off(24_000 + 24_000, 62),
                on(24_000 + 48_000 + 6_000, 64),
                off(24_000 + 48_000 + 12_000, 64),
            ],
        );
        // Stop reports a position behind the events (the playhead wrapped), here 0.
        let ids = place_midi_recording(&mut e, &plan(120_000, None), &events, 0);
        assert_eq!(ids.len(), 3, "one take per pass, the partial last pass included");
        let tr = e.session().track(t).unwrap();
        assert_eq!(tr.playlists.len(), 3);
        // The last pass plays; the partial first pass and the second are the other takes (#25).
        assert_eq!(tr.playlists[0].clips[0].range(), Range::new(96_000, 144_000));
        assert_eq!(tr.playlists[1].clips[0].range(), Range::new(120_000, 144_000));
        assert_eq!(tr.playlists[2].clips[0].range(), Range::new(96_000, 144_000));
        assert_eq!(tr.playlists[0].clips[0].id, ids[2]);
        assert_eq!(notes_of(&e, ids[0]), vec![(60, 0, TICKS_PER_QUARTER / 2)]);
        assert_eq!(notes_of(&e, ids[1]), vec![(62, TICKS_PER_QUARTER / 2, TICKS_PER_QUARTER / 2)]);
        assert_eq!(notes_of(&e, ids[2]), vec![(64, TICKS_PER_QUARTER / 4, TICKS_PER_QUARTER / 4)]);
    }

    /// B3 (#819): the MIDI pass latched inside the loop places its second lap over the whole loop,
    /// over a locked clip before the latch: settle refuses to make it play, the pass is rolled back
    /// and the take kept.
    #[test]
    fn a_cycle_pass_latched_inside_the_loop_over_a_locked_clip_is_refused() {
        for edit_lock in [false, true] {
            let (mut e, t) = midi_engine();
            e.session_mut().edit.loop_playback = true;
            e.session_mut().edit.loop_range = Range::new(96_000, 144_000);
            let id = e.session_mut().new_clip_id();
            let mut l = Clip::midi(id, "Locked", 96_000, 12_000, transit_midi::Sequence::default());
            (l.edit_locked, l.time_locked) = (edit_lock, !edit_lock);
            e.session_mut().track_mut(t).unwrap().playlists[0].clips.push(l);
            let before = e.session().track(t).unwrap().clone();
            let events = on_track(t, vec![on(0, 60), off(12_000, 60), on(24_000 + 12_000, 62), off(24_000 + 24_000, 62)]);
            // A refused MIDI pass is kept through its journal, listed as an unplaced take (A.4).
            let journal = std::path::PathBuf::from(format!("locked-cycle-{edit_lock}.midi-journal"));
            let commands = e.journal.len();
            let ids = place_midi_recording(&mut e, &Recording { midi_journal: Some(journal), ..plan(120_000, None) }, &events, 0);
            assert!(ids.is_empty(), "nothing placed: {ids:?}");
            assert_eq!(e.journal.len(), commands, "no playlist copy was journaled");
            assert_eq!(e.session().track(t).unwrap(), &before, "the track is as it was");
            assert_eq!(e.session().unplaced_takes.len(), 1, "the take is kept");
            assert!(e.messages.iter().any(|m| m.contains("has a locked clip where this pass recorded")), "{:?}", e.messages);
        }
    }

    /// Record on the fly with the playhead before the loop: the player wraps at the loop end all
    /// the same, so the second lap's notes belong at the loop start, not past the loop end.
    #[test]
    fn a_take_latched_before_the_loop_still_splits_at_the_wrap() {
        let (mut e, t) = midi_engine();
        e.session_mut().edit.loop_playback = true;
        e.session_mut().edit.loop_range = Range::new(96_000, 144_000);
        let events = on_track(t, vec![on(10_000, 60), off(11_000, 60), on(108_000, 62), off(109_000, 62)]);
        let ids = place_midi_recording(&mut e, &plan(48_000, None), &events, 0);
        assert_eq!(ids.len(), 2, "the lap before the wrap and the lap after it");
        let tr = e.session().track(t).unwrap();
        // The second lap plays over the loop, the first lap before it; the first lap's part in
        // the loop is the other take (#25, Live's main lane).
        let played: Vec<(ClipId, Range)> = tr.playlists[0].clips.iter().map(|c| (c.id, c.range())).collect();
        assert_eq!(played, vec![(ids[0], Range::new(48_000, 96_000)), (ids[1], Range::new(96_000, 144_000))]);
        assert_eq!(tr.playlists[1].clips[0].range(), Range::new(96_000, 144_000));
        let tick = |samples: Samples| e.session().tempo.samples_to_ticks(samples, e.session().sample_rate);
        assert_eq!(notes_of(&e, ids[1])[0].1, tick(96_000 + 12_000) - tick(96_000), "the second note sits 12,000 samples into the loop");
    }

    #[test]
    fn stopping_mid_pass_of_a_wrapped_recording_commits_the_partial_pass() {
        let (mut e, t) = midi_engine();
        e.session_mut().edit.loop_playback = true;
        e.session_mut().edit.loop_range = Range::new(0, 48_000);
        let events = on_track(t, vec![on(1_000, 60), off(2_000, 60), on(48_000 + 1_000, 62)]);
        let ids = place_midi_recording(&mut e, &plan(0, None), &events, 5_000);
        assert_eq!(ids.len(), 2);
        assert_eq!(notes_of(&e, ids[0]).len(), 1);
        assert_eq!(notes_of(&e, ids[1]).len(), 1, "the note held at Stop is closed, not dropped");
    }

    /// The transport halts at a punch end before Stop is pressed, leaving the position behind
    /// the captured events; the notes are still the user's.
    #[test]
    fn a_stop_position_behind_the_captured_events_never_discards_them() {
        let (mut e, t) = midi_engine();
        let ids = place_midi_recording(&mut e, &plan(10_000, None), &two_notes(t), 0);
        assert_eq!(ids.len(), 1);
        assert_eq!(notes_of(&e, ids[0]).len(), 2);
    }

    #[test]
    fn without_a_wrap_the_loop_region_changes_nothing() {
        let (mut e, t) = midi_engine();
        e.session_mut().edit.loop_playback = true;
        e.session_mut().edit.loop_range = Range::new(0, 480_000);
        let ids = place_midi_recording(&mut e, &plan(0, None), &two_notes(t), 48_000);
        assert_eq!(ids.len(), 1);
        assert_eq!(e.session().track(t).unwrap().playlists.len(), 1);
    }

    /// ADR 0052 decision 8: a note-on played over the count-in opens the clip to the count-in
    /// start, wherever the record start is; every note keeps its absolute position. A journal
    /// written before the count-in was recorded starts the clip at the pickup, as #327 did.
    #[test]
    fn a_pickup_before_the_latch_starts_the_clip_at_the_count_in_start_with_every_note_where_it_was_played() {
        let (tempo, sr) = tempo();
        let q = TICKS_PER_QUARTER;
        // A stray release from before the pickup, the pickup a beat early, the downbeat note.
        let events = [off(-30_000, 50), on(-24_000, 59), off(-12_000, 59), on(0, 60), off(24_000, 60)];
        let built = build(&tempo, sr, &events, &cut_in(96_000, 48_000, 48_000));
        assert_eq!(built.len(), 1);
        assert_eq!(built[0].range, Range::new(48_000, 144_000), "the clip covers the whole two-beat count-in");
        let notes: Vec<_> = built[0].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
        assert_eq!(notes, vec![(59, q, q / 2), (60, 2 * q, q)]);
        let legacy = build(&tempo, sr, &events, &Cut { count_in: None, ..cut(96_000, 48_000) });
        assert_eq!(legacy[0].range, Range::new(72_000, 144_000), "no recorded count-in: from the pickup");
        let notes: Vec<_> = legacy[0].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
        assert_eq!(notes, vec![(59, 0, q / 2), (60, q, q)]);
    }

    /// Decision 8, Events kept: without a pickup the clip starts at the latch with the same
    /// audible notes, and a controller from the count-in stays hidden before the left edge.
    #[test]
    fn without_a_pickup_nothing_before_the_latch_is_kept_and_the_clip_starts_at_the_latch() {
        let (tempo, sr) = tempo();
        let plain = build(&tempo, sr, &[on(0, 60), off(24_000, 60)], &cut_in(96_000, 48_000, 24_000));
        // Releases and controllers before the latch are not pickups.
        let stray = [ev(-500, Msg::Cc { cc: 64, value: 127 }), off(-200, 48), on(0, 60), off(24_000, 60)];
        let built = build(&tempo, sr, &stray, &cut_in(96_000, 48_000, 24_000));
        assert_eq!(plain[0].range, Range::new(96_000, 144_000));
        assert_eq!((built[0].range, &built[0].sequence.notes), (plain[0].range, &plain[0].sequence.notes));
        // 500 samples before the latch is 20 ticks before it.
        assert_eq!(built[0].sequence.ctrls, vec![CtrlEvent { tick: -20, channel: 0, kind: CtrlKind::Cc(64), value: 127 }]);
    }

    /// The pickup of a take latched 1,000 samples into the session lands before bar 1, where it
    /// was played (it used to be clamped at sample 0).
    #[test]
    fn a_pickup_before_bar_1_is_placed_in_the_zone_where_it_was_played() {
        let (tempo, sr) = tempo();
        let events = [on(-4_800, 59), off(500, 59), on(1_000, 60), off(2_000, 60)];
        let built = build(&tempo, sr, &events, &cut_in(1_000, 2_000, 9_600));
        assert_eq!(built[0].range, Range::new(-8_600, 3_000), "the clip starts at the count-in start, before bar 1");
        let notes: Vec<_> = built[0].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
        // 25 samples a tick: the pickup at sample -3,800 is 192 ticks into the clip.
        assert_eq!(notes, vec![(59, 192, 212), (60, 424, 40)]);
    }

    /// The count-in of a take recorded from the session start (the latch at sample 0, a one-bar
    /// count-in of 96,000 samples), as the capture delivers it: two notes played and released in
    /// the count-in, one held across bar 1 (released half a beat in), two after.
    fn count_in_at_the_session_start(t: TrackId) -> Vec<RecEvent> {
        on_track(
            t,
            vec![
                on(-90_000, 55),
                off(-80_000, 55),
                on(-60_000, 57),
                off(-50_000, 57),
                on(-30_000, 59),
                off(12_000, 59),
                on(24_000, 60),
                off(48_000, 60),
                on(48_000, 62),
                off(60_000, 62),
            ],
        )
    }

    /// Recorded from the session start, every count-in note is in the take before bar 1 with its
    /// full length (#440's stopgap left the two released ones out).
    #[test]
    fn count_in_notes_played_wholly_before_bar_1_are_kept_with_their_lengths() {
        let (tempo, sr) = tempo();
        let built = build(&tempo, sr, &count_in_at_the_session_start(T), &cut_in(0, 72_000, 96_000));
        assert_eq!(built.len(), 1);
        assert_eq!(built[0].range, Range::new(-96_000, 72_000));
        let notes: Vec<_> = built[0].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
        assert_eq!(notes, vec![(55, 240, 400), (57, 1_440, 400), (59, 2_640, 1_680), (60, 4_800, 960), (62, 5_760, 480)]);
    }

    /// Loop recording from the session start: the count-in notes are in the first lap, which
    /// starts at the count-in start; the second lap is one loop as before.
    #[test]
    fn loop_recording_from_the_session_start_puts_every_count_in_note_in_the_first_lap() {
        let (tempo, sr) = tempo();
        let mut events = count_in_at_the_session_start(T);
        events.extend([on(48_000 + 24_000, 64), off(48_000 + 36_000, 64)]);
        let c = Cut { start: 0, pass: Some(48_000), punch: None, stop: 0, count_in: Some(96_000) };
        let built = build(&tempo, sr, &events, &c);
        let laps: Vec<_> =
            built.iter().map(|b| (b.pass, b.range, b.sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect::<Vec<_>>())).collect();
        assert_eq!(
            laps,
            vec![
                (0, Range::new(-96_000, 48_000), vec![(55, 240, 400), (57, 1_440, 400), (59, 2_640, 1_680), (60, 4_800, 960)]),
                (1, Range::new(0, 48_000), vec![(62, 0, 480), (64, 960, 480)])
            ]
        );
    }

    /// Journal recovery of the same count-in, with the count-in in its header, gives the clip the
    /// live take gives, before bar 1.
    #[test]
    fn journal_recovery_places_the_same_count_in_notes_as_the_live_take() {
        use crate::midi_journal::{Header, Latch, Record, Writer, recover};
        let counted = Recording { count_in: Some(96_000), ..plan(0, None) };
        let (mut live, t) = midi_engine();
        let ids = place_midi_recording(&mut live, &counted, &count_in_at_the_session_start(t), 72_000);
        let (mut e, t2) = midi_engine();
        assert_eq!(t, t2);
        // The latch at device frame 100,000 is the session start; the count-in is the bar before it.
        let latch = Latch { output_frame: 100_000, position: 0, device_rate: 48_000, session_rate: 48_000 };
        let header = Header::new(latch, &counted, None, vec![t]);
        assert_eq!(header.count_in, Some(96_000));
        let path = transit_test_support::TestDir::file("midi-zone", "midijournal");
        let mut writer = Writer::new(path.to_path_buf());
        let records: Vec<Record> = count_in_at_the_session_start(t)
            .iter()
            .map(|r| Record {
                frame: u64::try_from(100_000 + r.offset).unwrap(),
                track: t,
                channel: 0,
                approximate: false,
                msg: r.msg,
                lead: 0,
                unmapped: false,
                press: false,
            })
            .collect();
        writer.append(&header, &records, records.len()).unwrap();
        writer.flush().unwrap();
        let recovered = recover(&mut e, &path).unwrap();
        writer.discard();
        assert_eq!((ids.len(), recovered.len()), (1, 1));
        let content = |e: &Engine, id: ClipId| {
            let (_, c) = e.session().find_clip(id).unwrap();
            (c.start, c.content.clone())
        };
        assert_eq!(content(&e, recovered[0]), content(&live, ids[0]), "the recovered clip is the live one");
        assert_eq!(content(&e, recovered[0]).0, -96_000);
        assert_eq!(notes_of(&e, recovered[0]).len(), 5);
    }

    #[test]
    fn pickups_join_the_first_lap_only_and_later_laps_are_unchanged() {
        let (tempo, sr) = tempo();
        let q = TICKS_PER_QUARTER;
        let lap = Range::new(96_000, 144_000);
        // A one-beat count-in with a pickup in its second half, then a note in each of two laps.
        let events = [on(-12_000, 59), off(-6_000, 59), on(0, 60), off(12_000, 60), on(48_000 + 24_000, 62), off(48_000 + 36_000, 62)];
        // Loop recording after a count-in (the pass starts at the cycle start), and a wrapped one.
        for pass in [Some(48_000), None] {
            let c = Cut { start: 96_000, pass, punch: None, stop: 0, count_in: Some(24_000) };
            let built = build_wrapping(&tempo, sr, &events, &c, Some(lap));
            assert_eq!(built.iter().map(|b| (b.pass, b.range)).collect::<Vec<_>>(), vec![(0, Range::new(72_000, 144_000)), (1, lap)], "{pass:?}");
            let first: Vec<_> = built[0].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
            assert_eq!(first, vec![(59, q / 2, q / 4), (60, q, q / 2)]);
            let second: Vec<_> = built[1].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
            assert_eq!(second, vec![(62, q, q / 2)]);
        }
    }

    #[test]
    fn a_punch_keeps_its_range_and_takes_no_pickup() {
        let (tempo, sr) = tempo();
        for count_in in [None, Some(24_000)] {
            let c = Cut { start: 96_000, pass: None, punch: Some(Range::new(96_000, 144_000)), stop: 48_000, count_in };
            let built = build(&tempo, sr, &[on(-12_000, 59), off(-6_000, 59), on(0, 60), off(12_000, 60)], &c);
            assert_eq!(built[0].range, Range::new(96_000, 144_000));
            assert_eq!(built[0].sequence.notes.iter().map(|n| n.pitch).collect::<Vec<_>>(), vec![60]);
        }
    }

    /// ADR 0071 C1: a take that recorded a note, then a modulation value and a program change on
    /// the same sample plays them back program first, then the controller, then the note.
    #[test]
    fn a_recorded_controller_and_note_on_one_tick_play_the_controllers_first() {
        let (tempo, sr) = tempo();
        let events = [on(12_000, 60), ev(12_000, Msg::Cc { cc: 1, value: 80 }), ev(12_000, Msg::Program { program: 4 }), off(24_000, 60)];
        let built = build(&tempo, sr, &events, &cut(0, 48_000));
        assert_eq!(built.len(), 1);
        let mut s = transit_model::Session::default();
        let t = s.add_track(transit_model::TrackKind::Midi, transit_model::ChannelFormat::Mono, None);
        let cid = s.new_clip_id();
        let range = built[0].range;
        let clip = transit_model::Clip::midi(cid, "take", range.start, range.len(), built[0].sequence.clone());
        let track = s.track_mut(t).unwrap();
        track.playlist_mut().unwrap().clips.push(clip);
        track.midi_output = transit_model::MidiOutput::External {
            port: transit_model::MidiOutPort::default(),
            channel: transit_model::MidiOutChannel::AsRecorded,
            offset_ms: 0.0,
        };
        // The note sounds 12,000 samples after the latch: offset 224 of the block below.
        let block = range.start + 12_000 - 224;
        let mut got = Vec::new();
        transit_mix::external_midi_events(&s, s.track(t).unwrap(), block, 512, false, |e| got.push((e.offset, e.message().to_vec())));
        assert_eq!(got, [(224, vec![0xC0, 4]), (224, vec![0xB0, 1, 80]), (224, vec![0x90, 60, 90])]);
    }
}

#[cfg(test)]
#[path = "midi_press_tests.rs"]
mod midi_press_tests;
#[cfg(test)]
#[path = "midi_take_shift_tests.rs"]
mod shift_tests;
