#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use transit_model::parts_file::{Line, Start, VERSION};

fn told(lines: &[Line]) -> PassHeard {
    let mut heard = PassHeard::default();
    for line in lines {
        assert!(heard.add(*line), "{line:?}");
    }
    heard
}

fn start(rate: u32, output_rate: u32, session_rate: u32) -> Line {
    Line::Start(Start { version: VERSION, pass: None, rate, output_rate, session_rate })
}
fn begin(part: u16, frame: u64, position: Samples) -> Line {
    Line::Begin { part, frame, position, seen: Some(frame) }
}
fn end(part: u16, frame: u64, position: Samples) -> Line {
    Line::End { part, frame, position, seen: Some(frame) }
}
fn timed(part: u16, end: bool, input: Option<u64>) -> Line {
    Line::Timed { part, end, input }
}
fn heard(p: &Part) -> (Samples, Samples, Samples, Samples) {
    let PartAudio::Heard { from, to, late, unplaced } = p.audio else { panic!("{:?}", p.audio) };
    (from, to, late, unplaced)
}

/// Two parts with a stop between them, the file begun 100 frames before the recording started: each part is
/// cut where it was heard, counted from the start.
#[test]
fn each_part_is_cut_where_it_was_heard() {
    let lines = [
        start(48_000, 48_000, 48_000),
        Line::Holds { input: 900, file: 0 },
        Line::Latched { input: Some(1_000) },
        begin(0, 5_000, 0),
        timed(0, false, Some(1_010)),
        end(0, 9_000, 3_990),
        timed(0, true, Some(5_010)),
        begin(1, 20_000, 0),
        timed(1, false, Some(16_010)),
        end(1, 22_000, 2_000),
        timed(1, true, Some(18_010)),
        Line::Close,
        Line::Safe { file: 30_000 },
    ];
    let parts = audio_parts(&told(&lines));
    assert_eq!(parts.parts.iter().map(heard).collect::<Vec<_>>(), vec![(10, 4_010, 0, 0), (15_010, 17_010, 0, 0)]);
    assert_eq!((parts.parts[1].begin, parts.rest_from), (Edge { frame: 20_000, position: 0 }, None));
}

/// The rates of the input, the output and the session all differ: the file's frames are the input's.
#[test]
fn the_parts_are_in_session_samples_at_unequal_rates() {
    let lines = [
        start(44_100, 96_000, 48_000),
        Line::Holds { input: 0, file: 0 },
        Line::Latched { input: Some(0) },
        begin(0, 0, 0),
        timed(0, false, Some(44_100)),
        end(0, 192_000, 96_000),
        Line::End { part: 9, frame: 0, position: 0, seen: None },
    ];
    let mut known = told(&lines[..6]);
    assert!(!known.add(lines[6]));
    known.safe = Some(200_000);
    let whole = |known: &PassHeard| heard(&audio_parts(known).parts[0]);
    let mut exact = known.clone();
    assert!(exact.add(timed(0, true, Some(132_300))));
    assert_eq!(whole(&exact), (48_000, 144_000, 0, 0));
    // Refused, with 88,200 frames received by then: two seconds were played, one is known to be of them.
    known.parts[0].end.as_mut().unwrap().seen = Some(88_200);
    assert!(known.add(timed(0, true, None)));
    assert_eq!(whole(&known), (48_000, 96_000, 0, 48_000));
    known.parts[0].end.as_mut().unwrap().seen = None;
    assert_eq!(audio_parts(&known).parts[0].audio, PartAudio::NotKnown { after: 48_000 });
}

/// What the file lacks: a part that begins in a gap is held from the gap's end on, and lies that much later.
#[test]
fn a_part_begun_in_a_gap_of_the_file_lies_as_much_later() {
    let lines = [
        start(48_000, 48_000, 48_000),
        Line::Holds { input: 0, file: 0 },
        Line::Latched { input: Some(0) },
        begin(0, 0, 0),
        timed(0, false, Some(0)),
        end(0, 5_000, 5_000),
        timed(0, true, Some(5_000)),
        Line::Holds { input: 9_000, file: 4_000 },
        begin(1, 8_000, 0),
        timed(1, false, Some(8_000)),
        end(1, 12_000, 4_000),
        timed(1, true, Some(12_000)),
        Line::Close,
        Line::Safe { file: 9_000 },
    ];
    let parts = audio_parts(&told(&lines)).parts;
    assert_eq!(parts.iter().map(heard).collect::<Vec<_>>(), vec![(0, 4_000, 0, 0), (4_000, 7_000, 1_000, 0)]);
}

/// A start whose timing gave no answer: the first one's leaves nothing with a place, a later one's only its
/// own part.
#[test]
fn a_start_without_an_answer_has_no_place() {
    let lines = |latched, second| {
        told(&[
            start(48_000, 48_000, 48_000),
            Line::Holds { input: 0, file: 0 },
            Line::Latched { input: latched },
            begin(0, 0, 0),
            timed(0, false, latched),
            end(0, 5_000, 5_000),
            timed(0, true, Some(5_000)),
            begin(1, 8_000, 0),
            timed(1, false, second),
            end(1, 12_000, 4_000),
            timed(1, true, Some(12_000)),
            Line::Close,
            Line::Safe { file: 20_000 },
        ])
    };
    assert!(audio_parts(&lines(None, Some(8_000))).no_audio());
    let parts = audio_parts(&lines(Some(0), None));
    assert!(!parts.no_audio());
    assert_eq!(parts.parts[1].audio, PartAudio::NotKnown { after: 8_000 });
}

/// Cut off after any line, nothing past the safe line is placed, nothing before it is lost, and what is placed
/// is where the whole file places it.
#[test]
fn a_recording_cut_off_after_any_line_is_placed_up_to_its_safe_line() {
    let lines = [
        start(48_000, 48_000, 48_000),
        Line::Holds { input: 500, file: 0 },
        begin(0, 1_000, 0),
        Line::Latched { input: Some(500) },
        timed(0, false, Some(500)),
        Line::Safe { file: 2_000 },
        end(0, 5_000, 4_000),
        Line::Safe { file: 4_400 },
        timed(0, true, Some(5_100)),
        begin(1, 9_000, 0),
        Line::Safe { file: 8_500 },
        timed(1, false, Some(9_100)),
        Line::Safe { file: 10_000 },
        end(1, 12_000, 3_000),
        timed(1, true, Some(12_100)),
        Line::Close,
        Line::Safe { file: 12_000 },
    ];
    let whole: Vec<_> = audio_parts(&told(&lines)).parts.iter().map(heard).collect();
    assert_eq!(whole, vec![(0, 4_600, 0, 0), (8_600, 11_600, 0, 0)]);
    for n in 0..=lines.len() {
        let cut = told(&lines[..n]);
        let parts = audio_parts(&cut);
        let Some(safe) = cut.safe.map(|safe| safe as Samples) else {
            assert!(parts.no_audio() || parts.parts.is_empty(), "{n} lines");
            continue;
        };
        assert_eq!(parts.rest_from, (!cut.closed).then_some(safe), "{n} lines");
        for (k, p) in parts.parts.iter().enumerate() {
            let (from, to, ..) = heard(p);
            assert!(to <= safe && from <= to, "{n} lines, part {k}: {from}..{to}, safe {safe}");
            // Held from where it was heard to begin, as far as the safe line or its own end.
            let known = whole[k].0.min(safe)..whole[k].1.min(safe).max(whole[k].0.min(safe));
            assert_eq!(from..to, known, "{n} lines, part {k}");
        }
    }
}

/// The two sides of one pass: the parts' numbers join them, and each side's gaps are its own.
#[test]
fn the_audio_and_the_midi_of_a_pass_are_joined_by_the_parts_numbers() {
    let part = |number: u16, frame, audio| {
        let edge = |frame: u64| Edge { frame, position: frame as Samples };
        Part { number, begin: edge(frame), end: edge(frame + 1_000), audio }
    };
    let some = |from| PartAudio::Heard { from, to: from + 1_000, late: 0, unplaced: 0 };
    let unknown = PartAudio::NotKnown { after: 0 };
    let side = |parts: Vec<Part>| PassParts { parts, ..PassParts::default() };
    let midi = side(vec![part(0, 0, unknown), part(1, 2_000, unknown)]);
    let audio = PassParts { rest_from: Some(1_000), ..side(vec![part(0, 0, some(0))]) };
    let both = joined(Some(midi.clone()), Some(audio)).unwrap();
    let empty = PartAudio::Heard { from: 1_000, to: 1_000, late: 0, unplaced: 0 };
    assert_eq!(both.parts, vec![part(0, 0, some(0)), part(1, 2_000, empty)]);
    assert_eq!(both.rest_from, Some(1_000));
    let later = joined(Some(side(vec![part(0, 0, unknown)])), Some(side(vec![part(0, 0, some(0)), part(1, 2_000, some(2_000))]))).unwrap();
    assert_eq!(later.parts, vec![part(0, 0, some(0)), part(1, 2_000, some(2_000))]);
    // The file beside the takes tells nothing: their audio is kept, and only the MIDI placed.
    assert!(joined(Some(midi.clone()), Some(audio_parts(&PassHeard::default()))).unwrap().no_audio());
    assert!(joined(Some(midi), None).unwrap().no_audio());
    assert_eq!(joined(None, None), None);
}
