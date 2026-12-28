//! A pass's parts from what was written down while it was recorded: the lines of the parts file beside the
//! takes ([`transit_model::parts_file`]) and the boundaries and events of the MIDI journal. Stop reads the
//! lines the recorder kept in memory, crash recovery those on disk, both here. The audio and the MIDI each
//! come from their own lines; a part's number is what joins them.

use super::{Edge, Part, PartAudio, PartEvent, PassParts};
use std::path::Path;
use transit_model::parts_file::{self, PassHeard, Played, Timing};
use transit_time::Samples;

/// `frames` at `from` a second as frames at `to` a second, to the nearest.
fn converted(frames: u64, from: u32, to: u32) -> Samples {
    let (from, to) = (u128::from(from.max(1)), u128::from(to));
    Samples::try_from((u128::from(frames) * to + from / 2) / from).unwrap_or(Samples::MAX)
}

/// The parts of a recording by the lines about its audio, no further into the file than its safe line
/// says ([`PassHeard::safe`]): what lies after it stays in the file ([`PassParts::rest_from`]).
pub fn audio_parts(heard: &PassHeard) -> PassParts {
    let Some(start) = heard.start else { return PassParts::default() };
    let session = |file: u64| converted(file, start.rate, start.session_rate);
    let limit = heard.safe.unwrap_or(0);
    // With no safe line nothing is known to be of the recording, and nothing has a place.
    let latch = match (heard.latched, heard.safe) {
        (Timing::At(input), Some(_)) => heard.file_frames_before(input),
        _ => None,
    };
    let of = |p: &parts_file::PartHeard| {
        let file = |input: u64| latch.zip(heard.file_frames_before(input)).map(|(_, f)| f.min(limit));
        let after_latch = |file: u64| session(file).saturating_sub(session(latch.unwrap_or(0)));
        let after = |seen: Option<u64>| after_latch(seen.and_then(file).unwrap_or(limit));
        // From where it was heard to begin, and how long after that the file has it.
        let begins = match p.begin.input {
            Timing::At(input) => file(input).map(|f| (f, heard.next_held(input) - input)),
            // Undecided when the recording was cut off: past the safe line, and so with the rest.
            Timing::Pending => latch.map(|_| (limit, 0)),
            Timing::Refused => None,
        };
        let Some((from, late)) = begins else { return PartAudio::NotKnown { after: after(p.begin.seen) } };
        let late = converted(late, start.rate, start.session_rate);
        let known = |to: u64, whole: Option<Samples>| {
            let (from, to) = (after_latch(from), after_latch(to.max(from)));
            PartAudio::Heard { from, to, late, unplaced: whole.map_or(0, |w| (w - late - (to - from)).max(0)) }
        };
        match p.end {
            None => known(limit, None),
            Some(Played { input: Timing::At(input), .. }) => file(input).map_or(known(from, None), |to| known(to, None)),
            Some(Played { input: Timing::Pending, seen, .. }) => known(seen.and_then(file).unwrap_or(from), None),
            // All that had been received when playback stopped was surely heard before it did.
            Some(Played { input: Timing::Refused, seen, frame, .. }) => match seen.and_then(file) {
                Some(to) => known(to, Some(converted(frame.saturating_sub(p.begin.frame), start.output_rate, start.session_rate))),
                None => PartAudio::NotKnown { after: after_latch(from) },
            },
        }
    };
    let parts = heard
        .parts
        .iter()
        .map(|p| {
            let audio = of(p);
            let begin = Edge { frame: p.begin.frame, position: p.begin.position };
            // Still playing as the lines end: as long as what is known to have been heard of it.
            let open = match audio {
                PartAudio::Heard { from, to, late, .. } => late + (to - from),
                PartAudio::NotKnown { .. } => 0,
            };
            let length = u64::try_from(open).unwrap_or(0);
            let end = p.end.map_or(Edge { frame: begin.frame.saturating_add(length), position: begin.position.saturating_add(open) }, |e| Edge {
                frame: e.frame,
                position: e.position,
            });
            Part { number: p.number, begin, end, audio }
        })
        .collect();
    PassParts { parts, rest_from: (!heard.closed).then(|| session(limit)), ..PassParts::default() }
}

/// The parts of a pass whose take files are `takes`, `midi` its journal's side; none: it has no parts.
pub fn of_pass<'a>(takes: impl Iterator<Item = &'a Path>, midi: Option<PassParts>) -> Option<PassParts> {
    let unread = |why| PassParts { unread: Some(why), ..PassParts::default() };
    joined(midi, crate::midi_journal::parts_file_beside(takes).map(|heard| heard.map_or_else(unread, |heard| audio_parts(&heard))))
}

/// One pass from its two sides, `midi` (the journal's boundaries and events) and `audio`
/// ([`audio_parts`]): each part's bounds are the MIDI side's where it has them, its audio the other's. A
/// part only one of them tells of has nothing on the other: what of its audio may be there is part of the rest
/// ([`PassParts::rest_from`]).
pub fn joined(midi: Option<PassParts>, audio: Option<PassParts>) -> Option<PassParts> {
    let (midi, audio) = match (midi, audio) {
        (Some(midi), Some(audio)) => (midi, audio),
        (midi, audio) => return midi.or(audio),
    };
    let mut parts: Vec<Part> = midi.parts;
    if let Some(last) = audio.parts.last() {
        let nothing = match last.audio {
            PartAudio::Heard { to, .. } => PartAudio::Heard { from: to, to, late: 0, unplaced: 0 },
            unknown @ PartAudio::NotKnown { .. } => unknown,
        };
        parts.iter_mut().for_each(|p| p.audio = nothing);
    }
    for p in audio.parts {
        match parts.iter_mut().find(|m| m.number == p.number) {
            Some(m) => {
                m.audio = p.audio;
                m.end = if m.end.frame < p.end.frame { p.end } else { m.end };
            }
            None => parts.push(p),
        }
    }
    parts.sort_by_key(|p| p.number);
    Some(PassParts { parts, events: midi.events, lost_from: midi.lost_from, rest_from: audio.rest_from, unread: audio.unread })
}

/// The MIDI side of a pass: its boundaries as `heard`, and its `events`. A part still playing as the lines
/// end lasts until a quarter of a second after its last event. Of their audio nothing is known here.
pub fn midi_parts(heard: &PassHeard, events: Vec<PartEvent>, lost_from: Option<u64>, session_rate: u32) -> PassParts {
    let parts = heard
        .parts
        .iter()
        .map(|p| {
            let begin = Edge { frame: p.begin.frame, position: p.begin.position };
            let last = events.iter().filter_map(|e| Some((e.instant, e.place.filter(|at| at.part == p.number)?.at))).max_by_key(|(_, at)| *at);
            let open = || {
                last.map_or(begin, |(instant, at)| Edge {
                    frame: u64::try_from(instant).unwrap_or(0).max(begin.frame).saturating_add(1),
                    position: at.max(begin.position).saturating_add(Samples::from(session_rate) / 4),
                })
            };
            let end = p.end.map_or_else(open, |e| Edge { frame: e.frame, position: e.position });
            Part { number: p.number, begin, end, audio: PartAudio::NotKnown { after: 0 } }
        })
        .collect();
    PassParts { parts, events, lost_from, ..PassParts::default() }
}

#[cfg(test)]
#[path = "take_parts_read_tests.rs"]
mod tests;
