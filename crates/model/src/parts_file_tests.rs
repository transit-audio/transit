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

/// Why `bytes` are refused.
fn refused(bytes: &[u8]) -> Unreadable {
    read(bytes).unwrap_err()
}

/// A whole line that cannot be read is not what a crash leaves: the file is refused, whatever is before or after
/// that line, and says which line it was. The same bytes without the line's end are a line cut off.
#[test]
fn a_damaged_line_refuses_the_file_and_one_cut_off_does_not() {
    let mut whole = Vec::new();
    write(&mut whole, &[start(), begin(0, 1_000)]).unwrap();
    let before = read(&whole[..]).unwrap();
    for damaged in [&b"{\"begin\":7}"[..], b"", b"{\"loop\":{\"part\":1}}", b"\xff\xfe", b"{\"end\":{\"part\":0}}"] {
        let mut bytes = [&whole[..], damaged].concat();
        assert_eq!(read(&bytes[..]).unwrap(), before, "{damaged:?} without its end");
        bytes.push(b'\n');
        assert!(matches!(refused(&bytes), Unreadable::Malformed { line: 3, .. }), "{damaged:?} at the end");
        write(&mut bytes, &[end(0, 2_000)]).unwrap();
        let why = refused(&bytes);
        assert!(matches!(why, Unreadable::Malformed { line: 3, .. }), "{damaged:?} before another line");
        assert_eq!(why.to_string(), "line 3 is damaged");
    }
}

/// So is a line that does not follow from those before it.
#[test]
fn a_line_out_of_place_refuses_the_file() {
    let before = told(&[start(), begin(0, 1_000)]);
    for line in [start(), begin(0, 3_000), begin(1, 3_000), end(1, 3_000), timed(0, true, Some(1)), timed(3, false, Some(1))] {
        let mut heard = before.clone();
        assert!(!heard.add(line), "{line:?} does not follow");
        assert_eq!(heard, before);
        let mut bytes = Vec::new();
        write(&mut bytes, &[start(), begin(0, 1_000), line]).unwrap();
        let why = refused(&bytes);
        assert!(matches!(why, Unreadable::OutOfPlace { line: 3 }), "{line:?}: {why:?}");
        assert_eq!(why.to_string(), "line 3 does not follow from those before it");
    }
    assert!(!PassHeard::default().add(Line::Close), "nothing before the start");
}

/// A file of another version is refused as that, one whose start lacks a rate as damaged.
#[test]
fn a_start_of_another_version_or_without_a_rate_is_refused() {
    let whole = serde_json::to_value(start()).unwrap();
    let with = |field: &str, value: Option<u32>| {
        let mut changed = whole.clone();
        let start = changed["start"].as_object_mut().unwrap();
        match value {
            Some(value) => drop(start.insert(field.to_string(), value.into())),
            None => drop(start.remove(field).unwrap()),
        }
        let mut bytes = serde_json::to_vec(&changed).unwrap();
        bytes.push(b'\n');
        write(&mut bytes, &[begin(0, 1_000)]).unwrap();
        refused(&bytes)
    };
    for (value, version) in [(Some(VERSION + 1), VERSION + 1), (None, 0)] {
        let why = with("version", value);
        assert!(matches!(why, Unreadable::Version(v) if v == version), "{why:?}");
        assert_eq!(why.to_string(), format!("it has format version {version}, and this version of transit reads version {VERSION}"));
    }
    for field in ["rate", "output_rate", "session_rate"] {
        for value in [None, Some(0)] {
            let why = with(field, value);
            assert!(matches!(why, Unreadable::Malformed { line: 1, .. }), "{field} {value:?}: {why:?}");
        }
    }
}

/// A file that cannot be read to its end is refused with that error.
#[test]
fn a_read_error_refuses_the_file() {
    struct Fails;
    impl std::io::Read for Fails {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("the disk is gone"))
        }
    }
    let mut bytes = Vec::new();
    write(&mut bytes, &[start()]).unwrap();
    let why = read(std::io::BufReader::new(std::io::Read::chain(&bytes[..], Fails))).unwrap_err();
    assert!(matches!(why, Unreadable::Io(_)) && why.to_string() == "the disk is gone", "{why:?}");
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
