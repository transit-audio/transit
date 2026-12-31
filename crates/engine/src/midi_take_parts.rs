//! The MIDI side of a pass with parts ([`crate::take_parts`]): each part of each track built as a
//! straight take of its own, from the positions the events carry.

use super::*;
use crate::take_parts::{Part, PartEvent, PassParts};

/// One part's events on one track, in the order played, with every release on the note it ends. MIDI does not say
/// which attack a release belongs to, so a key holds one note at a time: its last attack. A note ends at the
/// next release on its key, at the next attack there, or where the part does. So an attack is never given up
/// for a release that has not come, and a release with no note to end, whose note belongs to the part before
/// or to a pause, is left out.
///
/// This is the one place that pairs them, by track, channel and key, for a take placed at Stop, one recovered and
/// one drawn while it records.
pub fn one_note_a_key(events: impl IntoIterator<Item = RecEvent>) -> Vec<RecEvent> {
    let mut sounding: Vec<(u8, u8)> = Vec::new();
    let mut out = Vec::new();
    for e in events {
        match e.msg {
            Msg::NoteOn { pitch, .. } => {
                if sounding.contains(&(e.channel, pitch)) {
                    out.push(RecEvent { msg: Msg::NoteOff { pitch, velocity: 0 }, ..e });
                } else {
                    sounding.push((e.channel, pitch));
                }
            }
            Msg::NoteOff { pitch, .. } => {
                let Some(at) = sounding.iter().position(|key| *key == (e.channel, pitch)) else { continue };
                sounding.swap_remove(at);
            }
            _ => {}
        }
        out.push(e);
    }
    out
}

/// One track's events of `part`, as offsets from its begin, the earliest instant first: the pickups
/// (before the begin) and the rest.
fn of_part(parts: &PassParts, track: TrackId, part: &Part) -> (Vec<RecEvent>, Vec<RecEvent>) {
    let mut mine: Vec<(i64, RecEvent)> = Vec::new();
    for e in parts.events.iter().filter(|e| e.track == track) {
        let Some(place) = e.place.filter(|p| p.part == part.number) else { continue };
        let offset = place.at.saturating_sub(part.begin.position);
        mine.push((e.instant, RecEvent { track, channel: e.channel, offset, tempo_shift: 0, msg: e.msg }));
    }
    mine.sort_by_key(|(instant, _)| *instant);
    let mut mine: Vec<RecEvent> = mine.into_iter().map(|(_, e)| e).collect();
    mine.sort_by_key(|e| e.offset);
    let mut mine = one_note_a_key(mine);
    let after = mine.split_off(mine.partition_point(|e| e.offset < 0));
    (mine, after)
}

/// The events of `part` as its take uses them. A pickup is kept hidden before the clip's start, unless
/// the part holds nothing else (then the clip begins with the first of them, never an empty take) or
/// the first part has a press lead, which is visible: `press`, where that begins, from the part's begin.
fn taken_part(parts: &PassParts, track: TrackId, part: &Part, punch: bool, press: Option<Samples>) -> Taken {
    let (before, after) = of_part(parts, track, part);
    if punch {
        return Taken { lead: 0, events: after, hidden: Vec::new() };
    }
    let first = before.first().map(|e| e.offset);
    match (first, press) {
        (Some(first), press) if press.is_some() || after.is_empty() => {
            let lead = press.map_or(first, |p| p.min(first));
            Taken { lead, events: before.into_iter().chain(after).collect(), hidden: Vec::new() }
        }
        _ => Taken { lead: 0, events: after, hidden: before },
    }
}

/// The clips of a pass with parts, one per part and track that has notes or controllers in it, each
/// with where its recording ends, and how many events no tick of their clip can sound. `press_of`: a
/// track's press lead, which belongs to the first part.
pub(super) fn build_parts(
    s: &transit_model::Session,
    parts: &PassParts,
    punch: Option<Range>,
    press_of: impl Fn(TrackId) -> Samples,
) -> (Vec<(Built, Samples)>, usize) {
    let (tempo, sr) = (&s.tempo, s.sample_rate);
    let mut tracks: Vec<TrackId> = Vec::new();
    for e in &parts.events {
        if !tracks.contains(&e.track) {
            tracks.push(e.track);
        }
    }
    let (mut out, mut unplayable) = (Vec::new(), 0);
    for track in tracks {
        for part in parts.heard() {
            let begin = part.begin.position;
            if punch.is_some_and(|p| !Range::new(begin, part.end.position).overlaps(&p)) {
                continue;
            }
            let press = Some(press_of(track)).filter(|len| part.number == 0 && *len > 0).map(|len| -len);
            let taken = taken_part(parts, track, part, punch.is_some(), press);
            let cut = Cut { start: begin, pass: None, punch, stop: part.end.position - begin, count_in: Some(0) };
            let mine: Vec<&RecEvent> = taken.events.iter().collect();
            let segment = straight(tempo, sr, &mine, &cut, None, taken.lead, Some((s, track)));
            let (built, dropped) = fill(tempo, sr, track, &mine, &taken.hidden, begin, vec![segment]);
            unplayable += dropped;
            out.extend(built.into_iter().map(|(b, end)| (Built { pass: usize::from(part.number), ..b }, end)));
        }
    }
    (out, unplayable)
}

/// The tracks' parts that hold only what was played before their begin, with where the first event of
/// each lies and how long they span ([`crate::take_placement::lead_only_note`]).
pub(super) fn lead_only_parts(parts: &PassParts, built: &[Built]) -> Vec<(TrackId, Samples, Samples)> {
    let mut out = Vec::new();
    for b in built {
        let Some(part) = parts.heard().find(|p| usize::from(p.number) == b.pass) else { continue };
        let (before, after) = of_part(parts, b.track, part);
        if let (true, Some(first), Some(last)) = (after.is_empty(), before.first(), before.last()) {
            out.push((b.track, part.begin.position + first.offset, last.offset - first.offset));
        }
    }
    out
}

/// Give each take of a later part the controller state it began with: the pass's snapshot, then every
/// controller of the pass played before the part's begin, in the order played (positions may go back at
/// a restart, so never by position). The first part has it only at a punch edge, as every pass. From
/// where captured MIDI was lost on the state is not known, and none is written.
pub(super) fn part_entries(built: &mut [Built], plan: &Recording, parts: &PassParts, held: &[Held]) {
    for b in built.iter_mut() {
        let Some(part) = parts.heard().find(|p| usize::from(p.number) == b.pass) else { continue };
        let first = parts.heard().next().is_some_and(|p| p.number == part.number);
        let from = b.range.start.max(part.begin.position);
        let at_edge = plan.punch.is_some() || plan.punch_in && b.range.start == part.begin.position;
        if first && !at_edge || parts.lost_from.is_some_and(|lost| part.begin.frame > lost) {
            continue;
        }
        let begin = i64::try_from(part.begin.frame).unwrap_or(i64::MAX);
        let mut played: Vec<&PartEvent> = parts
            .events
            .iter()
            .filter(|e| e.track == b.track)
            .filter(|e| e.instant < begin || e.place.is_some_and(|p| p.part == part.number && p.at < from))
            .collect();
        played.sort_by_key(|e| e.instant);
        crate::punch_edges::write_entry(b, held, played.into_iter().map(|e| (e.channel, e.msg)));
    }
}
