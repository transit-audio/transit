//! ADR 0073 amendment 2026-12-13, test 8.1, the MIDI journal's remaining line kinds and record
//! classes (the N7 judgment's groups 3 and 4 and the press-only pass, crossed with group 2's cuts):
//! the controller snapshot applied at a punch entry, overrun marks between the records, an eligible
//! arrival before the latch whose delivery falls after it, and a pass whose every record is press
//! lead. Each journal is written by the REAL `midi_journal::Writer` in the host's order (the
//! snapshot creating the file with its header, then each record and each overrun mark as it comes),
//! cut at every line boundary and torn inside every line, and recovered through the real autosave
//! recovery under a plan naming it and under one expecting MIDI and naming none (found by the pass's
//! identity). The oracle is absolute: each note's position, pitch and length, the snapshot's value
//! and position (at most once), the number of MIDI clips, the cut-off said once with its count.
//!
//! Placement in this stage is by the delivery stamp (`Record::frame`); the record's arrival
//! (`frame - lead`) decides membership through the capture's `press` flag and is carried, unused,
//! for S6 (N7 judgment section 3, "Lookahead"; the staging requirement).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::crash_enum_audio_tests::{LATCH, LEAD, OUTPUT_FRAME, PASS, RATE, TRANSPORT};
use crate::crash_enum_journal_tests::{Plan, Recovered, VOLUME, cuts, ids, recover_with};
use std::path::Path;
use transit_engine::io::Recording;
use transit_engine::midi_journal::{EXTENSION, Header, Latch, Record, Writer, cut_off_note};
use transit_engine::midi_take::{Held, Msg};
use transit_engine::take_placement::{LatchId, LeadPiece, PassPress};
use transit_model::{PassId, TrackId};

/// One line the pass writes after its header and snapshot: a note event `at` samples from the
/// latch (its delivery), given `lead` frames of lookahead (its arrival is `at - lead`), flagged
/// `press` when it arrived at or after the press; or an overrun mark.
#[derive(Debug, Clone, Copy)]
enum Line {
    Note { at: i64, pitch: u8, on: bool, lead: u32, press: bool },
    Mark,
}

fn on(at: i64, pitch: u8) -> Line {
    Line::Note { at, pitch, on: true, lead: 0, press: false }
}

fn off(at: i64, pitch: u8) -> Line {
    Line::Note { at, pitch, on: false, lead: 0, press: false }
}

fn pressed(line: Line) -> Line {
    match line {
        Line::Note { at, pitch, on, lead, .. } => Line::Note { at, pitch, on, lead, press: true },
        Line::Mark => Line::Mark,
    }
}

/// A pass's journal: a punch-in while playing (the latch is a punch edge), the press lead's
/// pieces when the pass has a press, the live controller snapshot, and its lines.
struct Pass {
    name: &'static str,
    punch_in: bool,
    press: bool,
    snapshot: bool,
    lines: Vec<Line>,
}

/// The press lead every pressed pass here carries: one piece ending at the latch.
fn press() -> PassPress {
    PassPress::new(vec![LeadPiece { at: LATCH - LEAD as i64, len: LEAD as i64 }])
}

/// What one line after the header is, in file order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Snapshot,
    Record,
    Mark,
}

/// The whole journal the real writer writes for `p` on `keys`, where each line ends, and what each
/// line after the header is.
fn journal_bytes(dir: &Path, keys: TrackId, p: &Pass) -> (Vec<u8>, Vec<usize>, Vec<Kind>) {
    let path = dir.join(format!("{}.{EXTENSION}", p.name));
    let latch = Latch { output_frame: OUTPUT_FRAME, position: LATCH, device_rate: RATE, session_rate: RATE };
    let plan = Recording {
        count_in: Some(0),
        pass_id: Some(PassId::from_bits(PASS)),
        punch_in: p.punch_in,
        press: p.press.then(press),
        ..Recording::new(LATCH)
    };
    let header = Header::new(latch, &plan, None, vec![keys]).with_latch(LatchId { transport: TRANSPORT, output_frame: OUTPUT_FRAME });
    let frame = |at: i64| u64::try_from(i64::try_from(OUTPUT_FRAME).unwrap() + at).unwrap();
    let mut w = Writer::new(path.clone());
    let mut kinds = Vec::new();
    if p.snapshot {
        let held = [Held { track: keys, channel: 0, msg: Msg::Cc { cc: 7, value: VOLUME }, order: 0 }];
        w.snapshot(&header, &held).unwrap();
        kinds.push(Kind::Snapshot);
    }
    let mut marks: Vec<(u64, u32)> = Vec::new();
    for (i, line) in p.lines.iter().enumerate() {
        match *line {
            Line::Note { at, pitch, on, lead, press } => {
                let msg = if on { Msg::NoteOn { pitch, velocity: 90 } } else { Msg::NoteOff { pitch, velocity: 0 } };
                let r = Record { frame: frame(at), track: keys, channel: 0, approximate: false, msg, lead, tempo_shift: 0, unmapped: false, press };
                w.append(&header, &[r], i + 1).unwrap();
                kinds.push(Kind::Record);
            }
            Line::Mark => {
                marks.push((frame(i64::try_from(i).unwrap() * 256), 2));
                w.mark(&header, marks.clone()).unwrap();
                kinds.push(Kind::Mark);
            }
        }
    }
    w.flush().unwrap();
    drop(w);
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let ends: Vec<usize> = bytes.iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(i, _)| i + 1).collect();
    assert_eq!(ends.len(), 1 + kinds.len(), "{}: the header and one line per snapshot, record and mark", p.name);
    (bytes, ends, kinds)
}

/// The notes the whole note lines `kept` place: those the press keeps (with a press, a record
/// before the latch only when it arrived at or after the press), each at its delivery; a note whose
/// release is not among them ends where the journal's held notes end (its last placed event plus a
/// quarter second).
fn expected_notes(p: &Pass, kept: &[Line]) -> Vec<(i64, u8, i64)> {
    let placed: Vec<(i64, u8, bool)> = kept
        .iter()
        .filter_map(|l| match *l {
            Line::Note { at, pitch, on, press, .. } if !p.press || press || at >= 0 => Some((at, pitch, on)),
            _ => None,
        })
        .collect();
    let stop = placed.iter().map(|n| n.0).max().map_or(0, |m| m + i64::from(RATE) / 4);
    let mut v: Vec<_> = placed
        .iter()
        .filter(|n| n.2)
        .map(|&(at, pitch, _)| {
            let end = placed.iter().find(|m| !m.2 && m.1 == pitch && m.0 > at).map_or(stop, |m| m.0);
            (LATCH + at, pitch, end - at)
        })
        .collect();
    v.sort_unstable();
    v
}

/// Every cut of `p`'s journal under the plans that associate it with the pass, checked.
fn enumerate(p: &Pass) -> usize {
    let probe = transit_test_support::TestDir::new(&format!("crash-enum-lines-{}-probe", p.name));
    std::fs::create_dir_all(&*probe).unwrap();
    let (keys, _) = ids();
    let (whole, ends, kinds) = journal_bytes(&probe, keys, p);
    let mut n = 0;
    for (kept, lines, torn) in cuts(&ends) {
        let torn = torn && kept > 0;
        for kind in [Plan::Named, Plan::Found] {
            let tag = format!("{}-{kept}-{kind:?}", p.name);
            let r = recover_with(&tag, kind, &whole[..kept], None);
            check(&tag, p, kind, &whole, kept, lines, torn, &kinds, &r);
            n += 1;
        }
    }
    n
}

/// How many cuts a journal with `body` lines after its header has: empty, the header torn, the
/// header without its line break, the header whole, then each line torn and whole.
fn cut_count(body: usize) -> usize {
    4 + 2 * body
}

#[allow(clippy::too_many_arguments)]
fn check(tag: &str, p: &Pass, kind: Plan, whole: &[u8], kept: usize, lines: usize, torn: bool, kinds: &[Kind], r: &Recovered) {
    let ctx = format!("{tag}: {kept} bytes, {lines} whole lines, torn {torn}: {r:?}");
    let ctx = ctx.as_str();
    assert_eq!(r.journal_after.as_ref().map(|b| b.0.as_slice()), Some(&whole[..kept]), "the journal is never changed by recovery: {ctx}");
    // The header without its line break still reads (the writer's own reader takes it).
    let header = lines > 0 || (kept > 0 && kept == whole.iter().position(|b| *b == b'\n').unwrap());
    if !header {
        // No readable header: nothing placed (a named journal refuses the pass; one found by
        // identity has no identity to be found by: the enumeration's earlier pinned class).
        assert!(r.notes.is_empty() && r.midi_clips == 0, "{ctx}");
        assert_eq!(r.refused.is_some(), kind == Plan::Named, "{ctx}");
        return;
    }
    assert!(r.refused.is_none(), "a readable journal's pass is not refused: {ctx}");
    let body = &kinds[..lines.saturating_sub(1)];
    let records = body.iter().filter(|k| **k == Kind::Record).count();
    let kept_notes: Vec<Line> = p.lines.iter().filter(|l| matches!(l, Line::Note { .. })).take(records).copied().collect();
    let expected = expected_notes(p, &kept_notes);
    assert_eq!(r.notes, expected, "every complete record the press keeps, placed at its delivery: {ctx}");
    assert_eq!(r.midi_clips, usize::from(!expected.is_empty()), "one clip when a note is placed, none invented otherwise: {ctx}");
    // The snapshot is the punch's entry state: applied once at the latch (the punch edge) when the
    // snapshot line is whole and a clip is made; never as a timed event, never twice.
    let entry = p.punch_in && body.contains(&Kind::Snapshot) && !expected.is_empty();
    assert_eq!(r.volume_at, if entry { vec![LATCH] } else { Vec::new() }, "the snapshot once at the punch entry: {ctx}");
    let once = |s: &str| r.said.iter().filter(|m| m.as_str() == s).count();
    assert_eq!(once(&cut_off_note(records)), usize::from(torn), "the cut-off said once with its count exactly when the last line is torn: {ctx}");
    assert_eq!(r.said.len(), usize::from(torn), "nothing else said: {ctx}");
}

/// Group 3 at a punch entry: a punch-in while playing, its snapshot (volume 100) whole, torn or
/// absent, crossed with every cut of the four records after it.
#[test]
fn a_punch_entrys_controller_snapshot_is_applied_once_at_the_latch_for_every_prefix_that_keeps_it_whole() {
    let p =
        Pass { name: "entry", punch_in: true, press: false, snapshot: true, lines: vec![on(200, 60), off(700, 60), on(1_000, 64), off(1_500, 64)] };
    assert_eq!(enumerate(&p), 2 * cut_count(5), "the header's cuts and each line whole and torn, under two plans");
}

/// Overrun marks between the records (ADR 0029): every cut, including inside a mark, places the
/// complete records exactly as without the marks; a torn mark is a cut-off like a torn record.
#[test]
fn overrun_marks_between_the_records_change_no_placement_at_any_prefix() {
    let p = Pass {
        name: "marks",
        punch_in: false,
        press: false,
        snapshot: false,
        lines: vec![on(200, 60), Line::Mark, off(700, 60), on(1_000, 64), Line::Mark, off(1_500, 64)],
    };
    assert_eq!(enumerate(&p), 2 * cut_count(6));
}

/// Group 4: a punch with a press 1,000 frames before its latch. Records that arrived before the
/// press (delivered before the latch, not flagged) are never members; pressed records before the
/// latch are; a record that ARRIVED 75 frames before the latch with 150 frames of lookahead is
/// delivered 75 frames after it, flagged pressed by its arrival, and placed once at its delivery.
#[test]
fn an_arrival_before_the_latch_delivered_after_it_is_one_member_placed_at_its_delivery_at_every_prefix() {
    let lines = vec![
        on(-1_200, 50),
        off(-1_100, 50),
        pressed(on(-100, 55)),
        pressed(off(-50, 55)),
        Line::Note { at: 75, pitch: 60, on: true, lead: 150, press: true },
        pressed(off(500, 60)),
        pressed(on(1_000, 64)),
        pressed(off(1_500, 64)),
    ];
    let p = Pass { name: "arrival", punch_in: true, press: true, snapshot: false, lines };
    assert_eq!(enumerate(&p), 2 * cut_count(8));
}

/// The same arrival in an ordinary pass (no press): delivered after the latch, it is the pass's,
/// placed once at its delivery.
#[test]
fn an_arrival_before_an_ordinary_latch_delivered_after_it_is_placed_at_its_delivery_at_every_prefix() {
    let lines = vec![Line::Note { at: 75, pitch: 60, on: true, lead: 150, press: false }, off(500, 60)];
    let p = Pass { name: "arrival-plain", punch_in: false, press: false, snapshot: false, lines };
    assert_eq!(enumerate(&p), 2 * cut_count(2));
}

/// A press-only MIDI pass: every record is press lead, before the latch (the crash or Stop came
/// before anything was played after it). Every complete pair is placed where it was played, before
/// the latch; nothing is placed from a pass with no complete record.
#[test]
fn a_press_only_passs_records_are_placed_before_the_latch_at_every_prefix() {
    let lines = vec![pressed(on(-800, 60)), pressed(off(-600, 60)), pressed(on(-300, 64)), pressed(off(-100, 64))];
    let p = Pass { name: "press-only", punch_in: true, press: true, snapshot: false, lines };
    assert_eq!(enumerate(&p), 2 * cut_count(4));
}
