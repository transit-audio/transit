use super::*;
use transit_midi::CtrlEvent;

/// The track's MIDI Track Offset (`midi.offset.<id>` in the edit values), in samples. Looked up
/// without formatting the key, since this runs on the audio thread every block.
pub(crate) fn midi_offset(s: &Session, t: &Track) -> i64 {
    const PREFIX: &str = "midi.offset.";
    s.edit
        .values
        .range::<str, _>((std::ops::Bound::Included(PREFIX), std::ops::Bound::Unbounded))
        .take_while(|(k, _)| k.starts_with(PREFIX))
        .find(|(k, _)| k.get(PREFIX.len()..).and_then(|id| id.parse::<u64>().ok()) == Some(t.id.0))
        .map(|(_, v)| *v)
        .filter(|v| v.is_finite())
        .map_or(0, |v| v as i64)
}

/// Send note on/offs and controllers for MIDI clips overlapping the block.
/// Plan mode routes them through the instrument's note and pedal table as [`Source::CLIP`].
/// With `internal` false (the track sends to an external port) only note-offs reach the instrument.
///
/// A member of a rack (ADR 0034) also plays the rack's clips, merged in time with its own: a
/// note-on the member's zones exclude is dropped and one inside a fade range has its velocity
/// scaled ([`transit_model::RackMember::velocity`]); offs and controllers pass, and an off reaches
/// the instrument only when its on did (the rack's notes are a source of their own in the table).
///
/// The events come through the track's [`MidiOwnership`] (ADR 0066 section 3): today's events
/// while it holds no cursors, the owned ones across a tempo re-anchor.
///
/// `span` (clock follow): the block covers that many session samples instead of
/// `frames`; each event is delivered at the frame of its musical place in it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn schedule_notes(
    s: &Session,
    t: &Track,
    pos: Samples,
    frames: usize,
    span: Option<i64>,
    render_frame: u64,
    inst: &mut PluginSlot,
    internal: bool,
    own: &mut MidiOwnership,
) {
    let rack = s.rack_of(t);
    let warp = span.filter(|n| *n != frames as i64 && *n > 0 && frames > 0).map(|n| n as f64 / frames as f64);
    let scan = warp.and(span).map_or(frames, |n| usize::try_from(n).unwrap_or(frames));
    crate::midi_own::owned_events(s, t, own, pos, scan, render_frame, &mut |at, from_rack, event| {
        let at = warp.map_or(at, |w| ((at as f64 / w) as usize).min(frames.saturating_sub(1)));
        let event = match (from_rack, event, rack) {
            (true, ClipEvent::On(key, velocity, release, channel), Some((_, member))) => match member.velocity(key, velocity) {
                Some(v) => ClipEvent::On(key, v, release, channel),
                None => return,
            },
            (_, e, _) => e,
        };
        if internal || matches!(event, ClipEvent::Off(..)) {
            deliver_clip_event(inst, render_frame, at, event, from_rack);
        }
    });
}

/// The clip events of the block in delivery order: by sample offset, and at one offset in the
/// same-time order of ADR 0071 C1 ([`same_time_rank`]). Allocation-free.
pub(crate) fn sorted_clip_events(s: &Session, t: &Track, pos: Samples, frames: usize, mut deliver: impl FnMut(usize, ClipEvent)) {
    sorted_events(s, t, None, pos, frames, |at, _, event| deliver(at, event));
}

/// [`sorted_clip_events`] of `t` merged with those of its rack (flagged `true`, ADR 0034): at one
/// offset, by [`same_time_rank`], and within one rank the track's own events first.
pub(crate) fn sorted_track_events(s: &Session, t: &Track, pos: Samples, frames: usize, deliver: impl FnMut(usize, bool, ClipEvent)) {
    sorted_events(s, t, s.rack_of(t).map(|(r, _)| r), pos, frames, deliver);
}

/// [`sorted_clip_events`] of `t` merged with those of `rack` (flagged `true`): at one offset, by
/// [`same_time_rank`], and within one rank the track's own events first. The rack's clips reach the
/// member's instrument, so their clip-end releases are tested on an internal destination.
fn sorted_events(s: &Session, t: &Track, rack: Option<&Track>, pos: Samples, frames: usize, mut deliver: impl FnMut(usize, bool, ClipEvent)) {
    // Sort before touching the identity/holder tables: sorting only in the plug-in is too late.
    // Fixed scratch bounds memory, not event count. If a range overflows, split its time span
    // and rescan; a single sample that still overflows streams rank by rank.
    // Usually the entire block fits and needs just one visit and one allocation-free sort.
    let mut scratch = [(0usize, 0u8, 0usize, false, ClipEvent::Off(0, 0, 0)); 256];
    let tracks = [(Some(t), false, Destination::of(t)), (rack, true, Destination::INTERNAL)];
    let (mut from, mut until) = (0, frames);
    while from < frames {
        let mut used = 0usize;
        let mut overflow = false;
        for (track, from_rack, dest) in tracks {
            let Some(track) = track else { continue };
            visit_ranked_clip_events(s, track, dest, pos, frames, |at, rank, event| {
                if at < from || at >= until {
                    return;
                }
                if let Some(slot) = scratch.get_mut(used) {
                    *slot = (at, rank, used, from_rack, event);
                    used += 1;
                } else {
                    overflow = true;
                }
            });
        }
        if overflow && until - from > 1 {
            until = from + (until - from) / 2;
            continue;
        }
        if overflow {
            // One sample holds more events than the scratch: stream it rank by rank, each rank in
            // visit order (the delivery order within a rank). One visit per rank and track: with
            // the failed fill, at most 1 + 7 x 2 = 15 visits of the block, only for such a sample.
            for rank in 0..=RANK_LAST {
                for (track, from_rack, dest) in tracks {
                    let Some(track) = track else { continue };
                    visit_ranked_clip_events(s, track, dest, pos, frames, |at, r, event| {
                        if at == from && r == rank {
                            deliver(at, from_rack, event);
                        }
                    });
                }
            }
        } else if let Some(events) = scratch.get_mut(..used) {
            // The traversal index keeps the visit order within a rank: a note whose duration
            // rounds to zero samples keeps on-then-off, controllers keep their stored order. No
            // stable-sort allocation.
            events.sort_unstable_by_key(|&(at, rank, order, _, _)| (at, rank, order));
            for &(at, _, _, from_rack, event) in events.iter() {
                deliver(at, from_rack, event);
            }
        }
        from = until;
        until = frames;
    }
}

/// Same-time ranks (ADR 0071 C1): at one sample, note-offs and clip-end releases, then bank select
/// (CC 0, then CC 32), then program changes, then every other controller, then note-ons, then
/// polyphonic key pressure (it belongs to a sounding note, so it follows the note's on). A note
/// whose on and off round to the same sample has both in the note-on rank, on first.
pub(crate) const RANK_OFF: u8 = 0;
/// The note-on rank.
pub(crate) const RANK_ON: u8 = 5;
/// The last rank: polyphonic key pressure.
pub(crate) const RANK_LAST: u8 = 6;

/// The rank of a clip controller message at its sample (see [`RANK_OFF`]).
fn same_time_rank(msg: [u8; 3]) -> u8 {
    match (msg[0] & 0xF0, msg[1] & 0x7F) {
        (0xB0, 0) => 1,
        (0xB0, 32) => 2,
        (0xC0, _) => 3,
        (0xA0, _) => RANK_LAST,
        _ => 4,
    }
}

/// The channel each recorded channel reaches at a track's destination (ADR 0071): an internal
/// instrument drops the recorded channel, so every channel arrives as channel 1; an external
/// destination gets the channel its [`transit_model::MidiOutChannel`] resolves.
#[derive(Clone, Copy)]
pub(crate) struct Destination(Option<transit_model::MidiOutChannel>);

impl Destination {
    pub(crate) const INTERNAL: Self = Self(None);

    pub(crate) fn of(t: &Track) -> Self {
        match &t.midi_output {
            transit_model::MidiOutput::External { channel, .. } => Self(Some(*channel)),
            transit_model::MidiOutput::Internal => Self::INTERNAL,
        }
    }

    /// The zero-based destination channel of a recorded channel.
    pub(crate) fn channel(self, recorded: u8) -> u8 {
        self.0.map_or(0, |c| c.resolve(recorded))
    }
}

/// The session content end after every MIDI track's positive real-time delay and track offset.
/// Audio stems and exported clip sequences use the same end, so a transformed tail is not cut off.
pub fn playback_content_end(s: &Session) -> Samples {
    let mut end = s.content_end().max(1);
    for t in s.tracks.iter().filter(|t| t.kind.is_midi()) {
        let rtp = Rtp::of(s, t);
        let offset = midi_offset(s, t);
        let rack_clips = s.rack_of(t).map_or(&[][..], |(rack, _)| rack.clips());
        for clip in t.clips().iter().chain(rack_clips) {
            let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
            let delay = s.tempo.tick_to_samples(base.saturating_add(rtp.delay), s.sample_rate).saturating_sub(clip.start);
            end = end.max(clip.end().saturating_add(offset).saturating_add(delay));
        }
    }
    end.max(1)
}

/// The clip-level performance of `t` over `range` as a plain sequence: rack clips and zones,
/// real-time properties, track offset, clip edges and loop repetitions all follow playback. MIDI
/// effects are device processing, not clip content, and are not regenerated here.
pub fn sequence_as_played(s: &Session, t: &Track, range: Range) -> Option<transit_midi::Sequence> {
    const MAX_EVENTS: usize = 2_000_000;
    let membership = s.rack_of(t);
    let rack = membership.map(|(rack, _)| rack);
    let member = membership.map(|(_, member)| member);
    let mut out = transit_midi::Sequence::default();
    let mut open: std::collections::BTreeMap<(bool, u8, u8), std::collections::VecDeque<transit_midi::Note>> = std::collections::BTreeMap::new();
    let mut events = 0usize;
    let mut pos = range.start;
    while pos < range.end {
        let frames = usize::try_from((range.end - pos).min(1024)).unwrap_or(1024);
        sorted_events(s, t, rack, pos, frames, |at, from_rack, event| {
            let event = match (from_rack, event, member) {
                (true, ClipEvent::On(key, velocity, release, channel), Some(member)) => match member.velocity(key, velocity) {
                    Some(velocity) => ClipEvent::On(key, velocity, release, channel),
                    None => return,
                },
                (_, event, _) => event,
            };
            events = events.saturating_add(1);
            if events > MAX_EVENTS {
                return;
            }
            let tick = s.tempo.samples_to_ticks(pos.saturating_add(at as i64), s.sample_rate);
            match event {
                ClipEvent::On(pitch, velocity, release_velocity, channel) => {
                    open.entry((from_rack, pitch, channel)).or_default().push_back(transit_midi::Note {
                        pitch,
                        velocity,
                        release_velocity,
                        channel,
                        start: tick,
                        length: 1,
                    });
                }
                ClipEvent::Off(pitch, release_velocity, channel) => {
                    if let Some(mut note) = open.get_mut(&(from_rack, pitch, channel)).and_then(std::collections::VecDeque::pop_front) {
                        note.release_velocity = release_velocity;
                        note.length = tick.saturating_sub(note.start).max(1);
                        out.notes.push(note);
                    }
                }
                ClipEvent::Control(msg, channel) => {
                    let kind = match msg[0] & 0xf0 {
                        0xa0 => CtrlKind::PolyPressure(msg[1]),
                        0xb0 => CtrlKind::Cc(msg[1]),
                        0xc0 => CtrlKind::Program,
                        0xd0 => CtrlKind::ChannelPressure,
                        0xe0 => CtrlKind::PitchBend,
                        _ => return,
                    };
                    let value = match kind {
                        CtrlKind::PitchBend => ((u16::from(msg[1]) | (u16::from(msg[2]) << 7)) as i32) - 8192,
                        CtrlKind::Program | CtrlKind::ChannelPressure => i32::from(msg[1]),
                        _ => i32::from(msg[2]),
                    };
                    out.ctrls.push(CtrlEvent { tick, channel, kind, value });
                }
            }
        });
        pos = pos.saturating_add(frames as i64);
        if events > MAX_EVENTS {
            return None;
        }
    }
    let end = s.tempo.samples_to_ticks(range.end, s.sample_rate);
    for note in open.into_values().flatten() {
        let mut note = note;
        note.length = end.saturating_sub(note.start).max(1);
        out.notes.push(note);
    }
    out.sort();
    Some(out)
}

#[derive(Clone, Copy)]
pub(crate) enum ClipEvent {
    /// Pitch, velocity, release velocity and recorded channel (zero-based).
    On(u8, u8, u8, u8),
    /// Pitch, release velocity and recorded channel.
    Off(u8, u8, u8),
    /// A channel-1 message and the recorded channel; the instrument path ignores the channel.
    Control([u8; 3], u8),
}

/// A clip event's place among the clip's events at one sample (ADR 0066 section 3, "clip order"):
/// its same-time rank (ADR 0071 C1, [`same_time_rank`]), then its kind and index in the order
/// [`visit_clip`] visits that rank: note-offs by note, then clip-end pedal releases (rank 0); each
/// controller rank in stored order (ranks 1 to 4 and 6); notes by index, an on before its
/// zero-length off (rank 5). The event's tick from its clip's start in front of it makes its key in
/// clip order ([`crate::midi_own::ClipKey`]), the order in which the walk sends a clip's events.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub(crate) struct Seed {
    rank: u8,
    kind: u8,
    index: u64,
}

impl Seed {
    pub(crate) const fn note_on(note: u32) -> Self {
        Self { rank: RANK_ON, kind: 0, index: 2 * note as u64 }
    }
    /// A note's off: in the note-off rank, or right after its on for a zero-length note (`zero`).
    pub(crate) const fn note_off(note: u32, zero: bool) -> Self {
        if zero { Self { rank: RANK_ON, kind: 0, index: 2 * note as u64 + 1 } } else { Self { rank: RANK_OFF, kind: 0, index: note as u64 } }
    }
    /// A clip-end release of a pedal slot: after the note-offs, in their rank.
    pub(crate) const fn release(slot: usize) -> Self {
        Self { rank: RANK_OFF, kind: 1, index: slot as u64 }
    }
    /// The controller at `index` in the clip's stored order, sending `msg`.
    pub(crate) fn ctrl(index: u32, msg: [u8; 3]) -> Self {
        Self { rank: same_time_rank(msg), kind: 0, index: u64::from(index) }
    }
    /// After every event at its sample.
    pub(crate) const MAX: Self = Self { rank: u8::MAX, kind: u8::MAX, index: u64::MAX };
    /// Its same-time rank.
    pub(crate) const fn rank(self) -> u8 {
        self.rank
    }
}

fn deliver_clip_event(inst: &mut PluginSlot, render_frame: u64, at: usize, event: ClipEvent, rack: bool) {
    if let Some(e) = inst.events.as_deref_mut() {
        // Only earlier live events: at a tie, chase and clips precede live events. Applying
        // a future clip pedal first could otherwise absorb an earlier live pedal release.
        e.deliver(&mut *inst.plugin, render_frame, at);
        let offset = u32::try_from(at).unwrap_or(u32::MAX);
        match event {
            ClipEvent::On(key, velocity, _, _) => e.clip_on(&mut *inst.plugin, offset, key, velocity, rack),
            ClipEvent::Off(key, _, _) => e.clip_off(&mut *inst.plugin, offset, key, rack),
            ClipEvent::Control(msg, _) => e.clip_ctrl(&mut *inst.plugin, offset, msg, rack),
        }
    } else {
        match event {
            ClipEvent::On(key, velocity, _, _) => inst.plugin.note_on(at, key, velocity),
            ClipEvent::Off(key, _, _) => inst.plugin.note_off(at, key),
            ClipEvent::Control(msg, _) => inst.plugin.midi(at, msg),
        }
    }
}

/// MIDI Real-Time Properties of a track (non-destructive velocity/transpose/duration/delay).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rtp {
    pub(crate) velocity: i64,
    pub(crate) transpose: i64,
    pub(crate) duration: f64,
    pub(crate) delay: i64,
}

impl Rtp {
    pub(crate) fn of(s: &Session, t: &Track) -> Self {
        if s.edit.values.is_empty() {
            return Self { velocity: 0, transpose: 0, duration: 1.0, delay: 0 };
        }
        let rtp = |name: &str, d: f64| Key::new(format_args!("rtp.{}.{name}", t.id.0)).map_or(d, |k| s.edit.value(k.as_str(), d));
        Self {
            velocity: rtp("velocity", 0.0).clamp(-127.0, 127.0) as i64,
            transpose: rtp("transpose", 0.0).clamp(-127.0, 127.0) as i64,
            duration: rtp("duration", 100.0).clamp(1.0, 1000.0) / 100.0,
            delay: rtp("delay", 0.0).clamp(-1e7, 1e7) as i64,
        }
    }
}

/// A clip note as it plays: real-time properties applied, its on and off in session samples (the
/// off clamped to `last`, the clip's [`grid_end`], which the caller takes once per clip). `None`
/// when it starts at or after the grid end, or when the clip's left edge hides it.
///
/// `hides` is [`left_edge_hides`] of the clip, taken once per clip: a note stored before tick 0 in
/// such a clip is hidden whole, even when its release is after the edge (ADR 0052 decision 17.3),
/// and a visible note the track's Delay moves before tick 0 sounds at tick 0. A looped clip keeps
/// negative ticks: they are loop material its cycles play. Allocation-free: runs on the audio thread.
pub(crate) fn played_note(
    s: &Session,
    last: Samples,
    base: i64,
    rtp: Rtp,
    n0: &transit_midi::Note,
    hides: bool,
) -> Option<(transit_midi::Note, Samples, Samples)> {
    if hides && n0.start < 0 {
        return None;
    }
    let sr = s.sample_rate;
    let mut n = *n0;
    n.velocity = (i64::from(n.velocity) + rtp.velocity).clamp(1, 127) as u8;
    n.pitch = (i64::from(n.pitch) + rtp.transpose).clamp(0, 127) as u8;
    n.length = ((n.length as f64 * rtp.duration) as i64).max(1);
    n.start = n.start.saturating_add(rtp.delay);
    if hides {
        n.start = n.start.max(0);
    }
    let on = s.tempo.tick_to_samples(base.saturating_add(n.start), sr);
    let off = s.tempo.tick_to_samples(base.saturating_add(n.start).saturating_add(n.length), sr).min(last);
    (on < last).then_some((n, on, off))
}

/// Every span `(on, off)` a note sounds in a clip, as playback and the external chase both need it,
/// for the cycles that touch `pos..end` (the first pass is always visited). `on`/`off` are the
/// note's first-pass times from [`played_note`]; each span is cut at `last`, the clip's grid end.
///
/// A looped clip (ADR 0019): the first pass plays what starts before the loop end; later cycles
/// play what starts inside the range. A note crossing the seam ends at it and sounds again at its
/// own position in the next cycle. One implementation, so playback and the chase cannot drift.
#[allow(clippy::too_many_arguments)]
pub(crate) fn note_spans(
    s: &Session,
    last: Samples,
    looping: Option<LoopFrame>,
    on: Samples,
    off: Samples,
    pos: Samples,
    end: Samples,
    mut f: impl FnMut(Samples, Samples),
) {
    let mut emit = |on: Samples, off: Samples| {
        let off = off.min(last);
        if on < last {
            f(on, off);
        }
    };
    let Some(frame) = looping else {
        emit(on, off);
        return;
    };
    let (origin, l) = (frame.origin, frame.range);
    let (rel_on, seam) = (on.saturating_sub(origin), origin.saturating_add(l.end));
    if rel_on >= l.end {
        return;
    }
    // A note the start trim cut off the front (negative position) only sounds in later cycles.
    if rel_on >= 0 {
        emit(on, off.min(seam));
    }
    if rel_on >= l.start {
        // The off as a content point too, so each cycle's off is placed the way its on is.
        let rel_off = off.min(seam).saturating_sub(origin).max(rel_on);
        for k in frame.cycles_touching(s, rel_on, rel_off, pos, end) {
            emit(frame.cycle_at(s, rel_on, k), frame.cycle_at(s, rel_off, k));
        }
    }
}

/// The notes of `t` that sound across `pos` as playback plays them (MIDI Track Offset, real-time
/// properties, muted clips, loop cycles, seam cuts, the negative-tick rule): started before `pos`,
/// with their off after it, or with `ending` also at it (an off due at `pos` itself is still to be
/// sent by the block that starts there). `visit` gets pitch, velocity, release velocity and recorded channel.
/// No allocation, no lock: runs on the audio thread.
pub(crate) fn notes_across(s: &Session, t: &Track, pos: Samples, ending: bool, mut visit: impl FnMut(u8, u8, u8, u8)) {
    notes_at(s, t, pos, |on, off, n| {
        if on < pos && (off > pos || (ending && off == pos)) {
            visit(n.pitch, n.velocity, n.release_velocity, n.channel);
        }
    });
}

/// The notes of `t` as playback plays them ([`notes_across`]) that began at `pos` or before it and end
/// at it or after: `visit` gets each one's first and last sample and the note. No allocation, no lock:
/// runs on the audio thread.
pub(crate) fn notes_at(s: &Session, t: &Track, pos: Samples, mut visit: impl FnMut(Samples, Samples, &transit_midi::Note)) {
    let o = midi_offset(s, t);
    let pos = pos.saturating_sub(o);
    let rtp = Rtp::of(s, t);
    for clip in t.clips() {
        let start = clip.start.min(grid_start(s, clip));
        if clip.muted || start > pos || clip.end() < pos {
            continue;
        }
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
        let looping = midi_loop_frame(s, clip);
        let last = grid_end(s, clip);
        let hides = left_edge_hides(clip);
        for n0 in &sequence.notes {
            let Some((n, on, off)) = played_note(s, last, base, rtp, n0, hides) else { continue };
            // The same spans playback plays, looked up for the one sample `pos`.
            note_spans(s, last, looping, on, off, pos, pos.saturating_add(1), |on, off| {
                if (on == pos || (on < pos && start < pos)) && off >= pos {
                    visit(on.saturating_add(o), off.saturating_add(o), &n);
                }
            });
        }
    }
}

/// An edit was adopted (the session changed under a playing instrument): every clip note the
/// instrument holds that the track's clips (or its rack's, ADR 0034) no longer sound across `pos`
/// is released now, at offset 0, before the block's own clip events (#556). Clip scheduling is
/// stateless, so an edit that deletes, mutes, re-pitches, shortens or moves a sounding note (or
/// moves its clip, its track's real-time properties or offset, or the tempo) would otherwise take
/// its note-off with it. A note the new session still sounds keeps sounding and gets its off from
/// the clips as always; the released entry is gone, so a later clip off for it finds nothing.
///
/// While the track holds cursors (ADR 0066 section 3), a note whose off a cursor still owes keeps
/// sounding too: its off comes in order, owed or on time, so it ends on its beat.
pub(crate) fn release_edited_clip_notes(s: &Session, t: &Track, pos: Samples, inst: &mut PluginSlot, owned: &MidiOwnership) {
    let Some(e) = inst.events.as_deref_mut() else { return };
    let keys = |track: &Track| {
        let mut keys = 0u128;
        notes_across(s, track, pos, true, |pitch, _, _, _| keys |= 1u128 << (pitch & 0x7F));
        keys
    };
    let (mut own, mut rack) = (keys(t), s.rack_of(t).map_or(0, |(r, _)| keys(r)));
    crate::midi_own::owed_offs(s, t, owned, |from_rack, pitch, _| {
        let keys = if from_rack { &mut rack } else { &mut own };
        *keys |= 1u128 << (pitch & 0x7F);
    });
    e.release_clip_notes_except(&mut *inst.plugin, own, rack);
}

/// Visit candidates without mutating delivery state, for the track's own destination, in no
/// particular order at one offset: the same-time order is [`same_time_rank`]'s, applied by the sort
/// ([`sorted_clip_events`]).
pub(crate) fn visit_clip_events(s: &Session, t: &Track, pos: Samples, frames: usize, mut visit: impl FnMut(usize, ClipEvent)) {
    visit_ranked_clip_events(s, t, Destination::of(t), pos, frames, |at, _, event| visit(at, event));
}

/// [`visit_clip_events`] with each event's [`same_time_rank`], clip-end releases tested on `dest`.
/// Within one rank at one offset the visit order is the delivery order: clips in track order, a
/// clip's controllers in stored order, and a note whose on and off share a sample on-then-off.
fn visit_ranked_clip_events(s: &Session, t: &Track, dest: Destination, pos: Samples, frames: usize, mut visit: impl FnMut(usize, u8, ClipEvent)) {
    // MIDI Track Offsets: the track's notes sound `offset` samples later (earlier if negative), so
    // the block looks that far back into the clips.
    let offset = midi_offset(s, t);
    let pos = pos.saturating_sub(offset);
    let end = pos.saturating_add(frames as i64);
    // One pass; the ranks order a sample (ADR 0071 C1): every note-off precedes every controller
    // and every controller every note-on. A clip that ends where the next begins (or a repeated
    // pitch) must not have its new note killed by the old one's release, and a program, bend or
    // pedal on a note's own tick reaches the instrument before the note. Allocation-free.
    for clip in t.clips() {
        visit_clip(s, t, clip, dest, pos, end, &mut |at, _, seed, event| visit(usize::try_from(at - pos).unwrap_or(0), seed.rank(), event));
    }
}

/// One clip's events in `pos..end` (clip time, before the track's MIDI Track Offset) for
/// [`visit_ranked_clip_events`], clip-end releases tested on `dest`. `visit` gets each event's
/// sample (clip time), the sample of its note's other edge (its own sample for anything but a note
/// edge), and its [`Seed`]: its same-time rank and its place in the clip's order at that sample.
/// Within one rank the visit order is the seed order.
pub(crate) fn visit_clip(
    s: &Session,
    t: &Track,
    clip: &Clip,
    dest: Destination,
    pos: Samples,
    end: Samples,
    visit: &mut impl FnMut(Samples, Samples, Seed, ClipEvent),
) {
    if clip.muted {
        return;
    }
    let ClipContent::Midi { sequence } = &clip.content else { return };
    // A note-off is clamped to the grid end (at most `clip.end()`), which the half-open
    // range excludes: when that sample is the first of this block the clip still has to be visited
    // or the off is never sent and the note holds forever.
    if clip.end() < pos || clip.start.min(grid_start(s, clip)) >= end {
        return;
    }
    let sr = s.sample_rate;
    let base = s.tempo.samples_to_ticks(clip.start, sr);
    let rtp = Rtp::of(s, t);
    let (dp, delay) = (rtp.transpose, rtp.delay);
    let looping = midi_loop_frame(s, clip);
    // The clip's grid end, once per clip: every point is tested against it.
    let last = grid_end(s, clip);
    let hides = left_edge_hides(clip);
    for (i, n0) in (0u32..).zip(&sequence.notes) {
        let Some((n, on, off)) = played_note(s, last, base, rtp, n0, hides) else { continue };
        note_spans(s, last, looping, on, off, pos, end, |on, off| {
            if on >= pos && on < end {
                visit(on, off, Seed::note_on(i), ClipEvent::On(n.pitch, n.velocity, n.release_velocity, n.channel));
            }
            if off >= pos && off < end {
                // The zero-sample exception: an off on its own on's sample stays right after
                // that on, in the note-on rank.
                visit(off, on, Seed::note_off(i, off == on), ClipEvent::Off(n.pitch, n.release_velocity, n.channel));
            }
        });
    }
    // A pedal the clip leaves held is released at its end, in the note-off rank, so a
    // pedal-down at the same sample (the next clip's) follows it. Its own state is what
    // it sounded: its points before its grid end. Pedals are compared per destination
    // channel (ADR 0071): writes on two recorded channels that reach one destination
    // channel are one pedal there.
    let t_end = clip.end();
    if t_end >= pos && t_end < end {
        let mine = pedal_state_before(s, clip, rtp, last, dest);
        for (slot, held) in mine.iter().enumerate() {
            let Some((at, true, recorded)) = *held else { continue };
            // The destination's pedal belongs to whichever clip wrote it last: only
            // that clip's end releases it. Otherwise a later write (an up, or a down
            // some overlapping clip will release itself) already decided the state.
            let superseded = t.clips().iter().any(|other| {
                let other_midi = matches!(other.content, ClipContent::Midi { .. });
                // A clip whose tick grid starts at or after this end (its events sit on the grid, up to half a
                // tick before `start`), or that ended before the press, cannot
                // have written the pedal after it: not scanned. A scanned clip counts
                // with what it sounds: its points before its grid end.
                !std::ptr::eq(other, clip) && !other.muted && other_midi && grid_start(s, other) < t_end && other.end() > at && {
                    let theirs = pedal_state_before(s, other, rtp, t_end.min(grid_end(s, other)), dest);
                    matches!(theirs.get(slot), Some(Some((a, _, _))) if *a > at)
                }
            });
            if !superseded {
                // Sent on the recorded channel of the clip's last write to this
                // destination pedal, which resolves back to the same destination channel.
                visit(t_end, t_end, Seed::release(slot), ClipEvent::Control([0xB0, pedal_slot_cc(slot), 0], recorded));
            }
        }
    }
    let near = s.tempo.samples_to_ticks(pos, sr).saturating_sub(base).saturating_sub(1)
        ..=s.tempo.samples_to_ticks(end, sr).saturating_sub(base).saturating_add(1);
    // Events before tick 0 are what a start trim hid: they don't play, except in a looped
    // clip, where later cycles do (the left-edge rule, ADR 0052 decision 17).
    for (j, c) in (0u32..).zip(&sequence.ctrls).filter(|(_, c)| !left_hidden(clip, c.tick)) {
        let tick = c.tick.saturating_add(delay);
        let tick = if looping.is_some() { tick } else { tick.max(0) };
        if let Some(frame) = looping {
            let at = s.tempo.tick_to_samples(base.saturating_add(tick), sr);
            let rel = at.saturating_sub(frame.origin);
            if rel >= frame.range.end {
                continue;
            }
            let msg = ctrl_message(c.kind, c.value, dp);
            let seed = Seed::ctrl(j, msg);
            if rel >= 0 && at >= pos && at < end && at < last {
                visit(at, at, seed, ClipEvent::Control(msg, c.channel));
            }
            if rel >= frame.range.start {
                for k in frame.cycles_touching(s, rel, rel, pos, end) {
                    let at = frame.cycle_at(s, rel, k);
                    if at >= pos && at < end && at < last {
                        visit(at, at, seed, ClipEvent::Control(msg, c.channel));
                    }
                }
            }
            continue;
        }
        if !near.contains(&tick) {
            continue;
        }
        let at = s.tempo.tick_to_samples(base.saturating_add(tick), sr);
        if at >= pos && at < end && at < last {
            let msg = ctrl_message(c.kind, c.value, dp);
            visit(at, at, Seed::ctrl(j, msg), ClipEvent::Control(msg, c.channel));
        }
    }
}

// Test hooks: how many clips the clip-end release scanned, and how many times a clip's grid end
// was computed (the cost bounds are counts, not times).
#[cfg(test)]
thread_local! {
    pub(crate) static PEDAL_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static GRID_ENDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The sample a clip's tick grid starts at: its events sit there, up to half a tick before `start`.
pub(crate) fn grid_start(s: &Session, clip: &Clip) -> Samples {
    let sr = s.sample_rate;
    s.tempo.tick_to_samples(s.tempo.samples_to_ticks(clip.start, sr), sr)
}

/// The sample a clip's tick grid ends at: its end rounded to a tick, never past the end. A clip
/// sounds the points of its grid in `grid_start..grid_end` (half-open, in samples): a tick belongs
/// to the clip whose start and end round around it, so two clips butted at a sample between ticks
/// (the halves of a split) split the ticks between them, and a point on the tick the shared edge
/// rounds down to sounds once, in the later clip (#422).
pub(crate) fn grid_end(s: &Session, clip: &Clip) -> Samples {
    #[cfg(test)]
    GRID_ENDS.with(|n| n.set(n.get() + 1));
    let (sr, end) = (s.sample_rate, clip.end());
    s.tempo.tick_to_samples(s.tempo.samples_to_ticks(end, sr), sr).min(end)
}

/// Whether a clip's left edge hides events (ADR 0052 decision 17): a MIDI clip that is not validly
/// looped. Its events before tick 0 (the tick [`grid_start`] sits on) are hidden by the left edge,
/// as its events from [`grid_end`] on are hidden by the right edge. A looped clip's negative ticks
/// are loop material that later cycles play, never hidden.
pub fn left_edge_hides(clip: &Clip) -> bool {
    matches!(clip.content, ClipContent::Midi { .. }) && !clip.looping.is_some_and(|l| l.is_valid())
}

/// The left-edge rule (ADR 0052 decision 17): an event of `clip` at stored tick `tick` is hidden
/// when the clip is a MIDI clip that is not validly looped and the tick is before 0. Hidden events
/// stay in the clip; the walkers that act on what the clip holds skip them.
pub fn left_hidden(clip: &Clip, tick: i64) -> bool {
    tick < 0 && left_edge_hides(clip)
}

/// The earliest tick an edit may put an event of `clip` at: where the material the clip plays
/// begins (#988). That is the clip's start, or the start of its loop when a split or a start trim
/// left the loop starting before the clip: the notes there have negative ticks and every later cycle
/// plays them. An event already earlier than this is where it is stored; editing it does not move it.
pub fn first_tick(s: &Session, clip: &Clip) -> i64 {
    midi_loop_frame(s, clip).map_or(0, |frame| frame.cycle_ticks(s).0.min(0))
}

/// The last tick of `clip`'s loop cycle at which an event is still in it, `None` with no loop: an edit
/// that moves a note for the user, as Quantize does, puts it no later, for from the cycle's end on
/// nothing plays it (#991).
pub fn last_tick(s: &Session, clip: &Clip) -> Option<i64> {
    midi_loop_frame(s, clip).map(|frame| frame.last_tick(s))
}

/// Pedal controllers the clip-end release covers: 16 channels times sustain, sostenuto, soft, hold
/// 2. The clip-end release indexes them by destination channel, the chase by controller only.
const PEDAL_SLOTS: usize = 64;

pub(crate) fn pedal_slot_of(cc: u8, channel: u8) -> Option<usize> {
    let kind = match cc {
        CC_SUSTAIN => 0,
        CC_SOSTENUTO => 1,
        CC_SOFT => 2,
        CC_HOLD2 => 3,
        _ => return None,
    };
    (channel < 16).then(|| usize::from(channel) * 4 + kind)
}

/// The controller number of a pedal slot.
pub(crate) fn pedal_slot_cc(slot: usize) -> u8 {
    [CC_SUSTAIN, CC_SOSTENUTO, CC_SOFT, CC_HOLD2].get(slot % 4).copied().unwrap_or(CC_SUSTAIN)
}

/// Per pedal slot of `dest` (the pedal on a destination channel, ADR 0071), the clip's last pedal
/// event strictly before `until` (a session sample) on any recorded channel that reaches that
/// destination channel: its time, whether it holds (value >= 64), and its recorded channel. Looped
/// cycles count, so a loop that ends on a held pedal is seen at the clip end. Fixed-size and
/// allocation-free: runs on the audio thread.
pub(crate) fn pedal_state_before(
    s: &Session,
    clip: &Clip,
    rtp: Rtp,
    until: Samples,
    dest: Destination,
) -> [Option<(Samples, bool, u8)>; PEDAL_SLOTS] {
    #[cfg(test)]
    PEDAL_SCANS.with(|n| n.set(n.get() + 1));
    let mut last = [None; PEDAL_SLOTS];
    let ClipContent::Midi { sequence } = &clip.content else { return last };
    let sr = s.sample_rate;
    let base = s.tempo.samples_to_ticks(clip.start, sr);
    let looping = midi_loop_frame(s, clip);
    for c in sequence.ctrls.iter().filter(|c| !left_hidden(clip, c.tick)) {
        let CtrlKind::Cc(cc) = c.kind else { continue };
        if c.channel >= 16 {
            continue;
        }
        let Some(slot) = pedal_slot_of(cc & 0x7F, dest.channel(c.channel)) else { continue };
        let tick = c.tick.saturating_add(rtp.delay);
        let tick = if looping.is_some() { tick } else { tick.max(0) };
        let first = s.tempo.tick_to_samples(base.saturating_add(tick), sr);
        // The latest time this event sounds before `until`.
        let mut latest: Option<Samples> = None;
        match looping {
            None => latest = (first < until).then_some(first),
            Some(frame) => {
                let rel = first.saturating_sub(frame.origin);
                if rel < frame.range.end {
                    if rel >= 0 && first < until {
                        latest = Some(first);
                    }
                    if rel >= frame.range.start {
                        latest = latest.max(frame.latest_before(s, rel, until));
                    }
                }
            }
        }
        if let (Some(at), Some(entry)) = (latest, last.get_mut(slot))
            && entry.is_none_or(|(prev, _, _)| at >= prev)
        {
            *entry = Some((at, c.value >= 64, c.channel));
        }
    }
    last
}

/// The note-ons a track's clips play in `pos..pos + frames`, as (absolute sample, key): what the
/// audio thread would send. Support for tests of edits that must not change how a clip sounds.
pub fn clip_note_ons(s: &Session, track: TrackId, pos: Samples, frames: usize) -> Vec<(Samples, u8)> {
    let mut out = Vec::new();
    if let Some(t) = s.track(track) {
        visit_clip_events(s, t, pos, frames, |at, e| {
            if let ClipEvent::On(key, _, _, _) = e {
                out.push((pos + at as Samples, key));
            }
        });
    }
    out.sort();
    out
}

/// A looped MIDI clip written out as it sounds: every cycle's notes and controllers as plain
/// events, ticks from the clip start, cut at the clip end (ADR 0019). `None` for an unlooped or
/// non-MIDI clip, or when the result would be unreasonably large.
pub fn unroll_midi_loop(s: &Session, clip: &Clip) -> Option<transit_midi::Sequence> {
    let frame = midi_loop_frame(s, clip)?;
    let (origin, l) = (frame.origin, frame.range);
    let ClipContent::Midi { sequence } = &clip.content else { return None };
    let sr = s.sample_rate;
    let base = s.tempo.samples_to_ticks(clip.start, sr);
    let end = grid_end(s, clip);
    let cycles = clip.length / l.cycle().max(1) + 2;
    if cycles.saturating_mul((sequence.notes.len() + sequence.ctrls.len()) as i64) > 2_000_000 {
        return None;
    }
    let tick = |at: Samples| s.tempo.samples_to_ticks(at, sr) - base;
    let mut out = transit_midi::Sequence::default();
    // Every sounding position of a content point `rel` samples in, with that of a point `till`
    // carried along the same cycles (a note's off): the first pass, then each cycle.
    let places = |rel: Samples, till: Samples| {
        let first = (0..l.end).contains(&rel).then_some((origin + rel, origin + till));
        let later = (rel >= l.start && rel < l.end)
            .then(|| (1..).map(move |k| (frame.cycle_at(s, rel, k), frame.cycle_at(s, till, k))).take_while(|(at, _)| *at < end));
        first.into_iter().chain(later.into_iter().flatten()).filter(|(at, _)| *at >= origin).collect::<Vec<_>>()
    };
    for n in &sequence.notes {
        let on = s.tempo.tick_to_samples(base.saturating_add(n.start), sr);
        let off = s.tempo.tick_to_samples(base.saturating_add(n.start).saturating_add(n.length), sr);
        let rel = on - origin;
        let till = (off.min(origin + l.end) - origin).max(rel);
        for (at, to) in places(rel, till) {
            let to = to.min(end);
            let mut m = *n;
            m.start = tick(at);
            m.length = (tick(to) - m.start).max(1);
            out.notes.push(m);
        }
    }
    for c in &sequence.ctrls {
        let at = s.tempo.tick_to_samples(base.saturating_add(c.tick), sr);
        for (at, _) in places(at - origin, at - origin) {
            let mut m = *c;
            m.tick = tick(at);
            out.ctrls.push(m);
        }
    }
    out.sort();
    Some(out)
}

/// A MIDI clip's own events as playback sounds them (ADR 0052 decision 10): ticks from the clip
/// start, only what plays between its grid start and its grid end, each note-off cut at the grid
/// end, and a looped clip's repetitions written out ([`unroll_midi_loop`]). The notes go through
/// [`played_note`] and the controllers through [`left_hidden`], so what the left edge hides is left
/// out, as in playback. The track's
/// real-time properties, MIDI Track Offset and MIDI effects are not applied. `None` for a clip that
/// is not MIDI, or a loop that would unroll to too many events.
pub fn clip_as_played(s: &Session, clip: &Clip) -> Option<transit_midi::Sequence> {
    let ClipContent::Midi { sequence } = &clip.content else { return None };
    let sr = s.sample_rate;
    let base = s.tempo.samples_to_ticks(clip.start, sr);
    let last = grid_end(s, clip);
    let tick = |at: Samples| s.tempo.samples_to_ticks(at, sr).saturating_sub(base);
    if midi_loop_frame(s, clip).is_some() {
        // The unrolled first pass keeps points at or after the grid end when the loop end lies past
        // the clip end; playback does not sound them, so they are dropped here.
        let mut out = unroll_midi_loop(s, clip)?;
        let end = tick(last);
        out.notes.retain(|n| n.start < end);
        out.ctrls.retain(|c| c.tick < end);
        return Some(out);
    }
    let neutral = Rtp { velocity: 0, transpose: 0, duration: 1.0, delay: 0 };
    let hides = left_edge_hides(clip);
    let mut out = transit_midi::Sequence::default();
    for n0 in &sequence.notes {
        let Some((mut n, on, off)) = played_note(s, last, base, neutral, n0, hides) else { continue };
        n.start = tick(on);
        n.length = tick(off).saturating_sub(n.start).max(1);
        out.notes.push(n);
    }
    // As playback: the left edge hides a controller before tick 0 in a clip that is not looped.
    out.ctrls.extend(sequence.ctrls.iter().filter(|c| !left_hidden(clip, c.tick) && s.tempo.tick_to_samples(base.saturating_add(c.tick), sr) < last));
    out.sort();
    Some(out)
}

/// A looped MIDI clip's frame (ADR 0019): the sample its tick grid starts at, the loop range
/// measured from there, and how its cycles repeat. Notes sound on the tick grid
/// (`tick_to_samples(base + tick)`), and `base` is `clip.start` rounded to a tick, so a clip that
/// starts between ticks has its grid origin up to half a tick away from `clip.start`. Cycles stepped
/// from `clip.start` with the cycle measured there let every cycle slip by that gap against the
/// grid; stepping from the grid origin with the loop edges rounded to ticks keeps every cycle on the
/// first cycle's grid offset.
///
/// On the grid a cycle is a whole number of ticks, and a cycle's position is its tick converted
/// once: the conversion every note, the clip length and the arrangement loop end come from. A cycle
/// is never a rounded sample count added `k` times, which let repeat `k` slip `k` times the rounding
/// against its tick, so a repeat due exactly at the clip end or the loop end sounded inside the
/// range, right before the wrap played the same note again (#422).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopFrame {
    /// The sample the cycles are measured from: the clip's tick-grid origin, or `clip.start` when
    /// the range rounds under the minimum cycle on the grid.
    pub origin: Samples,
    /// The loop range from `origin`, in samples (edges on ticks when the frame is on the grid).
    pub range: ClipLoop,
    /// The frame in session ticks, when it is on the tick grid.
    grid: Option<GridTicks>,
}

/// A grid frame's ticks: its origin (the clip start rounded to a tick) and its loop edges, each
/// the stored edge converted once at its absolute position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GridTicks {
    origin: i64,
    start: i64,
    end: i64,
}

impl LoopFrame {
    /// A frame of whole-sample cycles (`range` from `origin`), as a loop off the tick grid repeats.
    #[cfg(test)]
    pub(crate) fn of_samples(origin: Samples, range: ClipLoop) -> Self {
        LoopFrame { origin, range, grid: None }
    }

    /// A start trim of the clip this frame belongs to, to `to` (`tempo` and `sr` are the session's),
    /// on the grid: the cut's cycle phase in ticks, which the clip's notes and controllers move
    /// earlier by, and the new loop range from `to`. The phase is the cut's tick from the grid
    /// origin, reduced into the loop range by whole cycles once it is at or past the loop end, and
    /// the new edges are that cycle's edges in ticks, converted once, so the trimmed clip's frame
    /// comes back to the same ticks: what remains sounds exactly what the untrimmed clip sounded
    /// there, at a constant tempo and across tempo changes. `None` off the grid (the caller keeps
    /// the sample phase of the stored range).
    pub fn trim_to(&self, tempo: &transit_time::TempoMap, sr: transit_time::SampleRate, to: Samples) -> Option<(i64, ClipLoop)> {
        let g = self.grid?;
        let cycle = g.end.saturating_sub(g.start).max(1);
        let cut = tempo.samples_to_ticks(to, sr);
        let phase = if cut < g.end {
            cut.saturating_sub(g.origin)
        } else {
            g.start.saturating_sub(g.origin).saturating_add(cut.saturating_sub(g.start).rem_euclid(cycle))
        };
        // The cut's tick is the trimmed clip's grid origin; its cycle's edges, as ticks from there.
        let start = cut.saturating_sub(phase).saturating_add(g.start.saturating_sub(g.origin));
        let edge = |tick: i64| tempo.tick_to_samples(tick, sr).saturating_sub(to);
        Some((phase, ClipLoop { start: edge(start), end: edge(start.saturating_add(cycle)) }))
    }

    /// Where cycle `k` (1 is the first repeat) of a content point `rel` samples from `origin` lands:
    /// the point must lie inside the loop range. On the grid the point's tick moves by `k` cycles of
    /// ticks and is converted once; a point on a tick (a note, a controller, a loop edge) comes back
    /// to its own tick from `rel`, as long as a tick is longer than a sample.
    pub fn cycle_at(&self, s: &Session, rel: Samples, k: i64) -> Samples {
        match self.grid.map(|g| g.end - g.start) {
            Some(cycle) => {
                let sr = s.sample_rate;
                let tick = s.tempo.samples_to_ticks(self.origin.saturating_add(rel), sr);
                s.tempo.tick_to_samples(tick.saturating_add(k.saturating_mul(cycle)), sr)
            }
            None => self.origin.saturating_add(rel).saturating_add(k.saturating_mul(self.range.cycle())),
        }
    }

    /// The cycle's edges in ticks from the origin's tick, the clip's stored ticks: on the grid the
    /// frame's own, off it the ticks its sample edges round to (which can be the same tick).
    pub fn cycle_ticks(&self, s: &Session) -> (i64, i64) {
        let edge = |x: Samples| self.tick_from_origin(s, self.origin.saturating_add(x));
        self.grid.map_or_else(|| (edge(self.range.start), edge(self.range.end)), |g| (g.start - g.origin, g.end - g.origin))
    }

    /// The last tick before the cycle's end: on the grid the one before it, off it the last one that
    /// falls on an earlier sample.
    fn last_tick(&self, s: &Session) -> i64 {
        let (start, end) = self.cycle_ticks(s);
        if self.grid.is_some() {
            return end - 1;
        }
        // Rounded edges, so the last tick is at most one off.
        (start..=end.saturating_add(1)).rev().find(|t| self.repeats(s, *t)).unwrap_or(end)
    }

    /// The tick of session sample `at`, from the origin's tick.
    fn tick_from_origin(&self, s: &Session, at: Samples) -> i64 {
        s.tempo.samples_to_ticks(at, s.sample_rate).saturating_sub(self.tick_of_origin(s))
    }

    /// Whether the event stored at `tick` (from the origin's tick) is in the cycle the repeats play.
    pub fn repeats(&self, s: &Session, tick: i64) -> bool {
        let base = self.tick_of_origin(s);
        let rel = s.tempo.tick_to_samples(base.saturating_add(tick), s.sample_rate).saturating_sub(self.origin);
        rel >= self.range.start && rel < self.range.end
    }

    fn tick_of_origin(&self, s: &Session) -> i64 {
        self.grid.map_or_else(|| s.tempo.samples_to_ticks(self.origin, s.sample_rate), |g| g.origin)
    }

    /// Where the event stored at `tick` lands in cycle `k` (1 is the first repeat), both from the
    /// origin's tick: [`LoopFrame::cycle_at`] of it, as a tick. Exact on the grid.
    pub fn repeat_tick(&self, s: &Session, tick: i64, k: i64) -> i64 {
        if let Some(g) = self.grid {
            return tick.saturating_add(k.saturating_mul(g.end.saturating_sub(g.start)));
        }
        let rel = s.tempo.tick_to_samples(self.tick_of_origin(s).saturating_add(tick), s.sample_rate).saturating_sub(self.origin);
        self.tick_from_origin(s, self.cycle_at(s, rel, k))
    }

    /// What plays at session sample `at`: the repeat (0 in the first pass, whatever its length) and
    /// the tick, from the origin's tick, whose content sounds there. The other way round of
    /// [`LoopFrame::cycle_at`]: repeat `k` begins at the sample `cycle_at` puts the cycle's start on.
    /// The caller knows whether `at` is inside the clip.
    pub fn content_at(&self, s: &Session, at: Samples) -> (i64, i64) {
        let repeat = |past: i64, cycle: i64| if past < 0 { 0 } else { past / cycle.max(1) + 1 };
        match self.grid {
            Some(g) => {
                let cycle = g.end.saturating_sub(g.start);
                let tick = s.tempo.samples_to_ticks(at, s.sample_rate);
                let k = repeat(tick.saturating_sub(g.end), cycle);
                // Up to half a tick before a repeat rounds to the tick it begins on. A clip with no
                // first pass is in its first repeat from its start.
                let least = i64::from(g.end <= g.origin);
                let begins = s.tempo.tick_to_samples(g.start.saturating_add(k.saturating_mul(cycle)), s.sample_rate);
                let k = if k > least && begins > at { k - 1 } else { k };
                (k, tick.saturating_sub(k.saturating_mul(cycle)).saturating_sub(g.origin))
            }
            None => {
                let cycle = self.range.cycle();
                let k = repeat(at.saturating_sub(self.origin).saturating_sub(self.range.end), cycle);
                (k, self.tick_from_origin(s, at.saturating_sub(k.saturating_mul(cycle))))
            }
        }
    }

    /// The repeat cycles (`k >= 1`) in which a point `rel` samples into the clip, sounding until a
    /// point `till` (`till >= rel`, carried along the same cycles), touches the block `pos..end`.
    /// A handful at most; capped against a degenerate loop. On the grid the range is found in
    /// fractional ticks and may hold one cycle more at either end: callers test each position.
    pub fn cycles_touching(&self, s: &Session, rel: Samples, till: Samples, pos: Samples, end: Samples) -> std::ops::RangeInclusive<i64> {
        let (k_min, last) = match self.grid.map(|g| g.end - g.start) {
            Some(cycle) => {
                let sr = s.sample_rate;
                let ticks = |at: Samples| s.tempo.samples_to_ticks_f(at, sr);
                let cycle = cycle.max(1) as f64;
                let (on, off) = (ticks(self.origin.saturating_add(rel)), ticks(self.origin.saturating_add(till)));
                // A position rounds to the nearest sample and a tick is longer than a sample: one
                // tick of margin on each side covers the rounding.
                let last = ((ticks(end) + 1.0 - on) / cycle).floor();
                let k_min = ((ticks(pos) - 1.0 - off) / cycle).ceil();
                (transit_time::to_samples(k_min).max(1), transit_time::to_samples(last))
            }
            None => {
                let cycle = self.range.cycle().max(1);
                let first = self.cycle_at(s, rel, 1);
                // The last cycle that starts before `end`, and the first still sounding at `pos`.
                let last = end.saturating_sub(1).saturating_sub(first).div_euclid(cycle) + 1;
                let ahead = first.saturating_add(till.saturating_sub(rel)).saturating_sub(pos);
                ((1 - ahead.div_euclid(cycle)).max(1), last)
            }
        };
        k_min..=last.min(k_min.saturating_add(4096))
    }

    /// The frame's grid in session ticks, when it is on the grid: its origin and loop edges.
    pub(crate) fn grid_ticks(&self) -> Option<(i64, i64, i64)> {
        self.grid.map(|g| (g.origin, g.start, g.end))
    }

    /// The latest repeat (`k >= 1`) of a point `rel` samples into the clip that sounds before
    /// `until`, for chase; `None` when the first repeat is not before it.
    pub fn latest_before(&self, s: &Session, rel: Samples, until: Samples) -> Option<Samples> {
        // The top of the range is the answer or at most a cycle past it on the grid.
        let last = *self.cycles_touching(s, rel, rel, until, until).end();
        (1..=last).rev().take(3).map(|k| self.cycle_at(s, rel, k)).find(|at| *at < until)
    }
}

/// [`loop_frame`] of a validly looped clip; `None` for an unlooped one.
pub(crate) fn midi_loop_frame(s: &Session, clip: &Clip) -> Option<LoopFrame> {
    let l = clip.looping.filter(|l| l.is_valid())?;
    Some(loop_frame(s, clip.start, l))
}

/// The [`LoopFrame`] of a clip starting at `start` with loop `l`: playback, consolidate and the
/// arranger's drawing all take their cycles from this one function, so what is drawn is what is heard.
pub fn loop_frame(s: &Session, start: Samples, l: ClipLoop) -> LoopFrame {
    loop_frame_in(&s.tempo, s.sample_rate, start, l)
}

/// [`loop_frame`] under a tempo map and rate, for edits that hold those rather than a session.
pub fn loop_frame_in(tempo: &transit_time::TempoMap, sr: transit_time::SampleRate, start: Samples, l: ClipLoop) -> LoopFrame {
    let base = tempo.samples_to_ticks(start, sr);
    let origin = tempo.tick_to_samples(base, sr);
    let tick = |x: Samples| tempo.samples_to_ticks(start.saturating_add(x), sr);
    let snap = |x: Samples| tempo.tick_to_samples(tick(x), sr).saturating_sub(origin);
    let snapped = ClipLoop { start: snap(l.start), end: snap(l.end) };
    // Only a cycle that rounds to under the minimum keeps the sample frame. A snapped end at or
    // before the grid origin is still a grid frame (an empty first pass, then the cycles): a start
    // trim at the stored range's sample phase leaves such a loop, `{-103,258, 1}` for a split on a
    // bar line at 44.1 kHz and 102.5 BPM.
    if snapped.cycle() >= transit_model::MIN_CYCLE {
        let grid = GridTicks { origin: base, start: tick(l.start), end: tick(l.end) };
        LoopFrame { origin, range: snapped, grid: Some(grid) }
    } else {
        LoopFrame { origin: start, range: l, grid: None }
    }
}

/// A controller event as a MIDI 1.0 message on channel 1 (where the notes go), with `transpose`
/// applied to a poly-pressure key.
pub(crate) fn ctrl_message(kind: CtrlKind, value: i32, transpose: i64) -> [u8; 3] {
    let v7 = value.clamp(0, 127) as u8;
    match kind {
        CtrlKind::Cc(n) => [0xB0, n & 0x7F, v7],
        CtrlKind::PitchBend => {
            let v = value.saturating_add(8192).clamp(0, 16383);
            [0xE0, (v & 0x7F) as u8, (v >> 7) as u8]
        }
        CtrlKind::ChannelPressure => [0xD0, v7, 0],
        CtrlKind::PolyPressure(k) => [0xA0, (i64::from(k) + transpose).clamp(0, 127) as u8, v7],
        CtrlKind::Program => [0xC0, v7, 0],
    }
}

/// Before an instrument plays from `pos`: reset its controllers, then send each one the last value
/// it had on this track before `pos`.
pub(crate) fn chase_controllers(s: &Session, t: &Track, pos: Samples, inst: &mut PluginSlot) {
    clip_midi(inst, 0, [0xB0, 121, 0]);
    let pos = pos.saturating_sub(midi_offset(s, t));
    const BEND: usize = 128;
    const PRESSURE: usize = 129;
    const PROGRAM: usize = 130;
    // The last write per controller: time, value, and whether the clip that wrote it ended at or
    // before `pos`. A pedal such a clip leaves held was released at its end, so it is restored up.
    let mut last = [(i64::MIN, 0i32, false); 131];
    let sr = s.sample_rate;
    for clip in t.clips() {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        if clip.muted || clip.start.min(grid_start(s, clip)) >= pos {
            continue;
        }
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        let until = pos.min(grid_end(s, clip));
        let looping = midi_loop_frame(s, clip);
        for c in sequence.ctrls.iter().filter(|c| !left_hidden(clip, c.tick)) {
            let slot = match c.kind {
                CtrlKind::Cc(n) => usize::from(n & 0x7F),
                CtrlKind::PitchBend => BEND,
                CtrlKind::ChannelPressure => PRESSURE,
                CtrlKind::Program => PROGRAM,
                CtrlKind::PolyPressure(_) => continue,
            };
            let mut at = Some(s.tempo.tick_to_samples(base.saturating_add(c.tick), sr));
            if let (Some(frame), Some(first_pass)) = (looping, at) {
                // The latest cycle that sounds before `until` (ADR 0019); a controller a start trim
                // moved before the clip start only sounds in the cycles.
                let rel = first_pass.saturating_sub(frame.origin);
                if rel >= frame.range.end {
                    continue;
                }
                if rel < 0 {
                    at = None;
                }
                if rel >= frame.range.start
                    && let Some(repeat) = frame.latest_before(s, rel, until)
                {
                    at = Some(repeat);
                }
            }
            if let Some(at) = at
                && at < until
                && let Some(l) = last.get_mut(slot)
                && at >= l.0
            {
                *l = (at, c.value, clip.end() <= pos);
            }
        }
    }
    for (slot, &(at, value, ended)) in last.iter().enumerate() {
        let value = if ended && value >= 64 && pedal_slot_of(slot as u8, 0).is_some() { 0 } else { value };
        let kind = match slot {
            BEND => CtrlKind::PitchBend,
            PRESSURE => CtrlKind::ChannelPressure,
            PROGRAM => CtrlKind::Program,
            n => CtrlKind::Cc(u8::try_from(n).unwrap_or(0)),
        };
        if at != i64::MIN {
            clip_midi(inst, 0, ctrl_message(kind, value, 0));
        }
    }
}

/// A clip controller: in plan mode through the instrument's pedal table (as [`Source::CLIP`],
/// keeping live sources' pedals), else straight to the plug-in.
fn clip_midi(inst: &mut PluginSlot, offset: usize, msg: [u8; 3]) {
    match inst.events.as_deref_mut() {
        Some(e) => e.clip_ctrl(&mut *inst.plugin, u32::try_from(offset).unwrap_or(u32::MAX), msg, false),
        None => inst.plugin.midi(offset, msg),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{PlanRig, render_block};
    use transit_model::Insert;

    struct Ears {
        inner: Box<dyn Plugin>,
        heard: Arc<std::sync::Mutex<Vec<(usize, [u8; 3])>>>,
    }

    impl Plugin for Ears {
        fn info(&self) -> &'static transit_dsp::PluginInfo {
            self.inner.info()
        }
        fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
            self.inner.prepare(sr, mb, ch);
        }
        fn reset(&mut self) {
            self.inner.reset();
        }
        fn set_param(&mut self, id: &str, v: f32) -> bool {
            self.inner.set_param(id, v)
        }
        fn param(&self, id: &str) -> Option<f32> {
            self.inner.param(id)
        }
        fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
            self.inner.process(io, frames);
        }
        fn midi(&mut self, offset: usize, msg: [u8; 3]) {
            self.heard.lock().unwrap().push((offset, msg));
        }
    }

    #[test]
    fn controllers_play_at_their_offsets_and_are_chased_after_a_seek() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.ears"));
        let cc = |tick, kind, value| transit_midi::CtrlEvent { tick, channel: 0, kind, value };
        let ctrls = vec![cc(4, CtrlKind::Cc(64), 127), cc(960, CtrlKind::PitchBend, -8192), cc(1920, CtrlKind::Cc(64), 0)];
        let seq = transit_midi::Sequence { ctrls, ..Default::default() };
        let cid = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, 48_000 * 4, seq));
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ears = Ears { inner: transit_dsp::create("gain").unwrap(), heard: Arc::clone(&heard) };
        let mut rig = PlanRig::new(512).fake(t, INSTRUMENT_SLOT, ears);
        rig.publish(&s);
        render_block(&mut rig, 0);
        assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), vec![(0, [0xB0, 121, 0]), (100, [0xB0, 64, 127])]);
        render_block(&mut rig, 36_000);
        assert_eq!(
            std::mem::take(&mut *heard.lock().unwrap()),
            vec![(0, [0xB0, 64, 0]), (0, [0xB0, 121, 0]), (0, [0xB0, 64, 127]), (0, [0xE0, 0, 0])]
        );
        render_block(&mut rig, 36_512);
        assert!(heard.lock().unwrap().is_empty());
    }

    /// Chase on a seek into a looped clip that starts between ticks measures cycles from the tick
    /// grid origin, like playback: a controller whose next cycle lands a few samples after the seek
    /// is not yet in effect (the clip start is 7 samples into tick 0; 25 samples per tick).
    #[test]
    fn controller_chase_in_a_looped_clip_that_starts_between_ticks_measures_from_the_grid_origin() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.ears"));
        let q = transit_time::TICKS_PER_QUARTER;
        let bar = 4 * s.tempo.tick_to_samples(q, s.sample_rate);
        let cc = |tick, value| transit_midi::CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(1), value };
        // Value 10 at beat 1, value 20 two ticks (50 samples) later.
        let seq = transit_midi::Sequence { ctrls: vec![cc(q, 10), cc(q + 2, 20)], ..Default::default() };
        let cid = s.new_clip_id();
        let mut c = Clip::midi(cid, "m", 7, 5 * bar - 7, seq);
        c.looping = Some(ClipLoop { start: 0, end: bar - 7 });
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(c);
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ears = Ears { inner: transit_dsp::create("gain").unwrap(), heard: Arc::clone(&heard) };
        let mut rig = PlanRig::new(512).fake(t, INSTRUMENT_SLOT, ears);
        rig.publish(&s);
        render_block(&mut rig, 0);
        heard.lock().unwrap().clear();
        // The value-10 event's second sounding is at bar + 24000; seek 4 samples before it.
        let seek = bar + 24_000 - 4;
        render_block(&mut rig, seek);
        let got = std::mem::take(&mut *heard.lock().unwrap());
        assert!(got.contains(&(0, [0xB0, 1, 20])), "the latest value before the seek is 20: {got:?}");
        assert!(!got.contains(&(0, [0xB0, 1, 10])), "10 sounds 4 samples after the seek, not before: {got:?}");
    }

    struct Keys {
        inner: Box<dyn Plugin>,
        heard: Arc<std::sync::Mutex<Vec<(u8, u8)>>>,
    }

    impl Plugin for Keys {
        fn info(&self) -> &'static transit_dsp::PluginInfo {
            self.inner.info()
        }
        fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
            self.inner.prepare(sr, mb, ch);
        }
        fn reset(&mut self) {
            self.inner.reset();
        }
        fn set_param(&mut self, id: &str, v: f32) -> bool {
            self.inner.set_param(id, v)
        }
        fn param(&self, id: &str) -> Option<f32> {
            self.inner.param(id)
        }
        fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
            self.inner.process(io, frames);
        }
        fn note_on(&mut self, _offset: usize, note: u8, velocity: u8) {
            self.heard.lock().unwrap().push((note, velocity));
        }
    }

    #[test]
    fn real_time_properties_reach_the_instrument() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.keys"));
        let mut seq = transit_midi::Sequence::default();
        seq.notes.push(transit_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 480 });
        let cid = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, 48_000, seq));
        s.edit.values.insert(format!("rtp.{}.transpose", t.0), 12.0);
        s.edit.values.insert(format!("rtp.{}.velocity", t.0), -20.0);
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        let keys = Keys { inner: transit_dsp::create("gain").unwrap(), heard: Arc::clone(&heard) };
        let mut rig = PlanRig::new(512).fake(t, INSTRUMENT_SLOT, keys);
        rig.publish(&s);
        render_block(&mut rig, 0);
        assert_eq!(*heard.lock().unwrap(), vec![(72, 80)]);
    }

    struct Ears2 {
        inner: Box<dyn Plugin>,
        heard: Arc<std::sync::Mutex<Vec<(&'static str, usize, u8)>>>,
    }

    impl Plugin for Ears2 {
        fn info(&self) -> &'static transit_dsp::PluginInfo {
            self.inner.info()
        }
        fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
            self.inner.prepare(sr, mb, ch);
        }
        fn reset(&mut self) {
            self.inner.reset();
        }
        fn set_param(&mut self, id: &str, v: f32) -> bool {
            self.inner.set_param(id, v)
        }
        fn param(&self, id: &str) -> Option<f32> {
            self.inner.param(id)
        }
        fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
            self.inner.process(io, frames);
        }
        fn note_on(&mut self, offset: usize, note: u8, _velocity: u8) {
            self.heard.lock().unwrap().push(("on", offset, note));
        }
        fn note_off(&mut self, offset: usize, note: u8) {
            self.heard.lock().unwrap().push(("off", offset, note));
        }
    }

    #[test]
    fn a_note_off_on_the_clip_end_block_boundary_is_sent() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.ears2"));
        let mut seq = transit_midi::Sequence::default();
        // Far longer than the clip, so the off is clamped to the clip end (sample 1024).
        seq.notes.push(transit_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 480 });
        let cid = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, 1024, seq));
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ears = Ears2 { inner: transit_dsp::create("gain").unwrap(), heard: Arc::clone(&heard) };
        let mut rig = PlanRig::new(512).fake(t, INSTRUMENT_SLOT, ears);
        rig.publish(&s);
        for pos in [0, 512, 1024] {
            render_block(&mut rig, pos);
        }
        assert_eq!(*heard.lock().unwrap(), vec![("on", 0, 60), ("off", 0, 60)]);
        // Past the clip nothing more is sent.
        render_block(&mut rig, 1536);
        assert_eq!(heard.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_note_off_at_a_clip_boundary_precedes_the_next_clips_note_on() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.ears2"));
        let note = || {
            let mut seq = transit_midi::Sequence::default();
            seq.notes.push(transit_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 });
            seq
        };
        // The later clip is first in the playlist, so playlist order alone would send its on first.
        let (late, early) = (s.new_clip_id(), s.new_clip_id());
        let clips = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips;
        clips.push(Clip::midi(late, "b", 24_000, 24_000, note()));
        clips.push(Clip::midi(early, "a", 0, 24_000, note()));
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ears = Ears2 { inner: transit_dsp::create("gain").unwrap(), heard: Arc::clone(&heard) };
        let mut rig = PlanRig::new(512).fake(t, INSTRUMENT_SLOT, ears);
        rig.publish(&s);
        // One beat at 120 bpm / 48 kHz is 24 000 samples, so the boundary sits on a tick and lands
        // at offset 256 of the block starting 256 samples before it.
        for pos in (0..23_552).step_by(512) {
            render_block(&mut rig, pos);
        }
        rig.eng.render_active(23_552, 192, &mut vec![vec![0.0; 512]; 2]);
        heard.lock().unwrap().clear();
        render_block(&mut rig, 23_744);
        assert_eq!(*heard.lock().unwrap(), vec![("off", 256, 60), ("on", 256, 60)]);
    }
}
