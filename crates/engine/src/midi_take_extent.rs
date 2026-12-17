//! Where an unlooped MIDI take's clip ends and how its last events play at a fixed edge (#808):
//! the clip-extent helpers of [`super::build_takes`].

use super::*;

/// Where an unlooped take's clip ends, in samples since the latch: at Stop (`stop`) or later, so
/// that it holds every event of the pass: past each attack and controller, which must lie inside
/// the clip (a note-on or controller on the last sample of a pass included, #808), and at or past
/// each release, which may end its note on the clip's end.
pub(super) fn clip_reach(mine: &[&RecEvent], stop: Samples) -> Samples {
    let need = |e: &&RecEvent| if matches!(e.msg, Msg::NoteOff { .. }) { e.offset } else { e.offset.saturating_add(1) };
    mine.iter().map(need).fold(stop, Samples::max)
}

/// Where an unlooped take's clip ends so that its last attacks and controllers play (#808, ruling
/// N-1 (a); ADR 0026 lap-limit amendment, item 3): through the tick after every note-on and kept
/// controller placed in `from..reach` (`at` maps an offset to its session sample), never before
/// `reach` (where the recording itself ends) and never past `bound` (the end of a cycle the pass did
/// not reach). A note-off needs no tick of its own: it may end its note on the clip's end. The
/// ticks are the session's (absolute, signed samples), as playback's grid is (ADR 0052 decision 17).
pub(super) fn playable_end(
    tempo: &TempoMap,
    sr: SampleRate,
    mine: &[&RecEvent],
    at: impl Fn(Samples) -> Samples,
    from: Samples,
    reach: Samples,
    bound: Option<Samples>,
) -> Samples {
    let plays = |e: &&&RecEvent| matches!(e.msg, Msg::NoteOn { .. }) || ctrl_event(e, 0).is_some();
    let need = mine
        .iter()
        .filter(plays)
        .map(|e| at(e.offset))
        .filter(|s| (from..reach).contains(s))
        .map(|s| s.saturating_add(1).max(tempo.tick_to_samples(tempo.samples_to_ticks(s, sr).saturating_add(1), sr)))
        .fold(reach, Samples::max);
    bound.map_or(need, |b| need.min(b)).max(reach)
}

/// A take's recorded note-ons and controllers at a fixed right edge (ADR 0026 amendment
/// 2026-12-13; the maintainer decided: "One tick early. Preserve the performance rather than
/// silently dropping the note. This applies only to events genuinely performed before the
/// boundary."). `sequence` is relative to the tick of `start`, and `edge` is the right edge of the
/// clip it ends up in. An event whose ordinarily rounded tick that edge's grid excludes (ADR 0052
/// decision 17.1) is stored on the preceding tick when that tick plays inside the recording
/// interval; a note keeps its length, so it ends on the edge. An already playable tick never
/// moves, nothing moves more than one tick, and the events are only ever those recorded inside
/// the interval, so nothing at or past the boundary is pulled in. Controllers keep their order
/// (the sort is stable), so the later write still wins. Returns how many events no tick can sound:
/// they stay where they round, and the pass says so.
pub(super) fn play_early(sequence: &mut Sequence, start: Samples, edge: Samples, tempo: &TempoMap, sr: SampleRate) -> usize {
    let base = tempo.samples_to_ticks(start, sr);
    let grid_end = tempo.tick_to_samples(tempo.samples_to_ticks(edge, sr), sr).min(edge);
    let plays = |t: i64| tempo.tick_to_samples(base.saturating_add(t), sr) < grid_end;
    let mut unplayable = 0;
    let mut place = |t: &mut i64| {
        if *t < 0 || plays(*t) {
            return;
        }
        if *t >= 1 && plays(*t - 1) {
            *t -= 1;
        } else {
            unplayable += 1;
        }
    };
    // Notes change only through `edit_notes` (poly pressure follows its note; it is then on a
    // playable tick and the controller pass below leaves it).
    transit_midi::ops::edit_notes(sequence, |notes| {
        for n in notes.iter_mut() {
            place(&mut n.start);
        }
    });
    for c in &mut sequence.ctrls {
        place(&mut c.tick);
    }
    unplayable
}

/// Where an unlooped take on `track`, recorded over `from..recorded`, ends when the extent that
/// plays its last event reaches `end` ([`playable_end`]), bounded by what the track holds (ADR 0026
/// amendment 2026-12-13): a clip the recording itself leaves untouched is a fixed boundary, its
/// start bounds the extent, so the padding never merges into it, clears it or copies the playlist
/// for it; and when the take overdubs the one clip it covers, the extent stops short of that clip's
/// right-hidden material, which stays hidden (ADR 0052 decision 17). Never before `recorded`.
pub(super) fn bound_end(s: &transit_model::Session, track: TrackId, from: Samples, recorded: Samples, end: Samples) -> Samples {
    let Some(t) = s.track(track).filter(|_| end > recorded) else { return end };
    let own = Range::new(from, recorded);
    let mut end = end;
    for c in t.clips().iter().filter(|c| c.range().intersect(&own).is_none() && c.start >= recorded) {
        end = end.min(c.start);
    }
    if let Some(dest) = overdub(s, track, own)
        && let ClipContent::Midi { sequence } = &dest.content
        && end > dest.end()
    {
        let (tempo, sr) = (&s.tempo, s.sample_rate);
        let merged = dest.end().max(recorded);
        let shown = tempo.tick_to_samples(tempo.samples_to_ticks(merged, sr), sr).min(merged);
        let base = tempo.samples_to_ticks(dest.start, sr);
        let hidden = sequence.notes.iter().map(|n| n.start).chain(sequence.ctrls.iter().map(|c| c.tick)).map(|t| tempo.tick_to_samples(base + t, sr));
        for at in hidden.filter(|at| *at >= shown) {
            end = end.min(at.max(merged));
        }
    }
    end.max(recorded)
}

/// The one MIDI clip on `track` an unlooped take recorded over `own` overdubs, as [`prepare`]
/// decides it: exactly one MIDI clip in the way, and not a validly looped one, which is never
/// merged into (ADR 0069 4.1: over a loop the take is a clip of its own).
fn overdub(s: &transit_model::Session, track: TrackId, own: Range) -> Option<&Clip> {
    let t = s.track(track)?;
    let mut covered = t.clips().iter().filter(|c| matches!(c.content, ClipContent::Midi { .. }) && c.range().intersect(&own).is_some());
    match (covered.next(), covered.next()) {
        (Some(only), None) if !only.looping.is_some_and(|l| l.is_valid()) => Some(only),
        _ => None,
    }
}

/// Where the clip an unlooped take overdubs ends, when it overdubs one: the merged clip's right
/// edge is the later of that and the take's own.
pub(super) fn overdub_end(s: &transit_model::Session, track: TrackId, own: Range) -> Option<Samples> {
    overdub(s, track, own).map(Clip::end)
}
