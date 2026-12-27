#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;

fn begin(part: u16, frame: u64) -> Line {
    Line::Begin { part, frame, position: 0, seen: Some(frame) }
}
fn end(part: u16, frame: u64) -> Line {
    Line::End { part, frame, position: 1_000, seen: Some(frame) }
}
fn timed(part: u16, end: bool, input: Option<u64>) -> Line {
    Line::Timed { part, end, input }
}
fn start() -> Line {
    Line::Start(Start { version: VERSION, pass: None, rate: 48_000, output_rate: 48_000, session_rate: 48_000 })
}
fn told(lines: &[Line]) -> PassHeard {
    let mut heard = PassHeard::default();
    for line in lines {
        assert!(heard.add(*line), "{line:?}");
    }
    heard
}

/// A whole recording of two parts, with an origin that is not zero and a stretch the file does not hold.
fn whole() -> Vec<Line> {
    vec![
        start(),
        Line::Latched { input: Some(900) },
        Line::Holds { input: 900, file: 0 },
        begin(0, 1_000),
        timed(0, false, Some(900)),
        end(0, 5_000),
        Line::Safe { file: 4_000 },
        timed(0, true, Some(4_900)),
        begin(1, 9_000),
        Line::Holds { input: 7_000, file: 5_100 },
        timed(1, false, None),
        end(1, 12_000),
        timed(1, true, Some(11_900)),
        Line::Close,
        Line::Safe { file: 9_000 },
    ]
}

/// Cut off anywhere, in a line or between two, the file tells what the whole lines before the cut do, and
/// never more.
#[test]
fn a_file_cut_off_anywhere_tells_its_whole_lines() {
    let lines = whole();
    let mut bytes = Vec::new();
    let mut ends = vec![0];
    for line in &lines {
        write(&mut bytes, &[*line]).unwrap();
        ends.push(bytes.len());
    }
    for cut in 0..=bytes.len() {
        let n = ends.iter().rposition(|e| *e <= cut).unwrap();
        assert_eq!(read(&bytes[..cut]).unwrap(), told(&lines[..n]), "cut at byte {cut}");
    }
}

/// Nothing after a line that cannot be read, or that does not follow, is believed.
#[test]
fn what_follows_a_broken_line_is_not_read() {
    let mut bytes = Vec::new();
    write(&mut bytes, &[start(), begin(0, 1_000)]).unwrap();
    let before = read(&bytes[..]).unwrap();
    bytes.extend(b"{\"begin\":7}\n");
    write(&mut bytes, &[end(0, 2_000)]).unwrap();
    assert_eq!(read(&bytes[..]).unwrap(), before);
    for line in [start(), begin(0, 3_000), begin(1, 3_000), end(1, 3_000), timed(0, true, Some(1)), timed(3, false, Some(1))] {
        let mut heard = before.clone();
        assert!(!heard.add(line), "{line:?} does not follow");
        assert_eq!(heard, before);
    }
    assert!(!PassHeard::default().add(Line::Close), "nothing before the start");
}

/// A start that leaves out its version or a rate tells nothing, and neither does what follows it.
#[test]
fn a_start_without_its_version_or_a_rate_is_refused() {
    let whole = serde_json::to_value(start()).unwrap();
    for field in ["version", "rate", "output_rate", "session_rate"] {
        let mut left_out = whole.clone();
        left_out["start"].as_object_mut().unwrap().remove(field).unwrap();
        let mut bytes = serde_json::to_vec(&left_out).unwrap();
        bytes.push(b'\n');
        write(&mut bytes, &[begin(0, 1_000)]).unwrap();
        assert_eq!(read(&bytes[..]).unwrap(), PassHeard::default(), "without {field}");
    }
}

/// Input frames and file frames are told apart: the file begins at its own origin, and an input frame it does
/// not hold counts as the beginning of the gap.
#[test]
fn an_input_frame_is_turned_into_a_file_frame_by_what_the_file_holds() {
    let heard = told(&whole());
    let before = |input| heard.file_frames_before(input).unwrap();
    assert_eq!([0, 900, 901, 5_999, 6_000, 6_999, 7_000, 7_010].map(before), [0, 0, 1, 5_099, 5_100, 5_100, 5_100, 5_110]);
    assert_eq!([0, 900, 5_999, 6_000, 6_999, 7_000].map(|input| heard.next_held(input)), [900, 900, 5_999, 7_000, 7_000, 7_000]);
    assert_eq!([0, 5_099, 5_100].map(|file| heard.input_at(file).unwrap()), [900, 5_999, 7_000]);
    assert_eq!(told(&[start()]).file_frames_before(1_000), None, "nothing says where the file begins");
}

/// The first undecided boundary is found, a beginning or an end, with what had been received by then.
#[test]
fn the_first_undecided_boundary_is_known() {
    let lines = whole();
    let pending = |n: usize| told(&lines[..n]).first_pending();
    assert_eq!([4, 5, 6, 8, 9, 15].map(pending), [Some(Some(1_000)), None, Some(Some(5_000)), None, Some(Some(9_000)), None]);
    assert_eq!(told(&[start(), Line::Begin { part: 0, frame: 1, position: 0, seen: None }]).first_pending(), Some(None));
}
