//! A pass with parts recovered after a crash, its two files cut off after every line: what is placed lies
//! where the whole pass has it, never more than the lines account for, and the more lines the more of it.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::tests::{Rig, cc, note, rig};
use super::*;
use crate::io::{Recording, Take};
use crate::midi_journal::parts::PartsLine;
use crate::midi_journal::{Header, Latch, Writer};
use crate::midi_take::{Held, Msg};
use transit_model::parts_file::{self, Line, Start, VERSION};
use transit_test_support::TestDir;

const FRAMES: usize = 100_000;

/// Two parts: from 0 to 40,000 heard from the file's first frame on, and from 10,000 to 30,000 heard from 60,000 on.
fn audio_lines() -> Vec<Line> {
    let edge = |begin: bool, part, frame, position| {
        let seen = Some(frame + 100);
        if begin { Line::Begin { part, frame, position, seen } } else { Line::End { part, frame, position, seen } }
    };
    let timed = |part, end, input| Line::Timed { part, end, input: Some(input) };
    vec![
        Line::Start(Start { version: VERSION, pass: None, rate: 48_000, output_rate: 48_000, session_rate: 48_000 }),
        Line::Holds { input: 10_000, file: 0 },
        edge(true, 0, 8_000, 0),
        Line::Latched { input: Some(10_000) },
        timed(0, false, 10_000),
        Line::Safe { file: 20_000 },
        edge(false, 0, 48_000, 40_000),
        Line::Safe { file: 38_100 },
        timed(0, true, 50_000),
        Line::Safe { file: 55_000 },
        edge(true, 1, 68_000, 10_000),
        timed(1, false, 70_000),
        Line::Safe { file: 70_000 },
        edge(false, 1, 88_000, 30_000),
        timed(1, true, 90_000),
        Line::Close,
        Line::Safe { file: 90_000 },
    ]
}

fn midi_lines(keys: TrackId) -> Vec<PartsLine> {
    let part = |number, frame, position, length: Samples| Part {
        number,
        begin: Edge { frame, position },
        end: Edge { frame: frame + length as u64, position: position + length },
        audio: PartAudio::NotKnown { after: 0 },
    };
    let (a, b) = (part(0, 8_000, 0, 40_000), part(1, 68_000, 10_000, 20_000));
    let events = |events: Vec<PartEvent>| events.into_iter().map(PartsLine::Event).collect::<Vec<_>>();
    let boundary = |line: Line| PartsLine::Boundary(line);
    let lines = audio_lines();
    let mut out = vec![boundary(lines[0]), boundary(lines[2])];
    out.extend(events(note(keys, &a, 5_000, 60, 1_000).to_vec()));
    out.extend(events(vec![cc(keys, 20_000, Some((0, 12_000)), 1, 77)]));
    out.extend(events(note(keys, &a, 30_000, 62, 1_000).to_vec()));
    out.push(boundary(lines[6]));
    out.push(boundary(lines[10]));
    out.extend(events(note(keys, &b, 5_000, 72, 1_000).to_vec()));
    out.push(boundary(lines[13]));
    out.push(boundary(Line::Close));
    out
}

/// What the host leaves of a pass on `r`'s tracks that crashed, with the first lines of each file.
fn crashed(root: &TestDir, r: &Rig, audio: Option<&[Line]>, midi: Option<&[PartsLine]>) -> crate::autosave::Leftover {
    let takes = root.join(crate::io::sanitize_name(&r.e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&takes).unwrap();
    let vox = takes.join("Vox_01.wav");
    std::fs::copy(&r.file, &vox).unwrap();
    if let Some(lines) = audio {
        parts_file::write(&mut std::fs::File::create(parts_file::parts_file(&vox)).unwrap(), lines).unwrap();
    }
    let journal = takes.join("Song_1.midijournal");
    let mut plan = Recording { rate: 48_000, count_in: Some(0), takes: vec![Take::new(r.vox, vox, 1)], ..Recording::new(0) };
    if let Some(lines) = midi {
        plan.midi_journal = Some(journal.clone());
        let latch = Latch { output_frame: 8_000, position: 0, device_rate: 48_000, session_rate: 48_000 };
        let header = Header::new(latch, &plan, None, vec![r.keys]);
        let mut writer = Writer::new(journal);
        writer.snapshot(&header, &[Held { track: r.keys, channel: 0, msg: Msg::Cc { cc: 7, value: 100 }, order: 1 }]).unwrap();
        writer.append_parts(&header, lines).unwrap();
        writer.flush().unwrap();
    }
    let w = crate::autosave::Autosaver::new(root.to_path_buf());
    w.write(std::sync::Arc::new(r.e.session().clone()), None, Some(plan));
    drop(w);
    let mut left = crate::autosave::leftovers(root);
    assert_eq!(left.len(), 1);
    left.remove(0)
}

/// Recover, and say what lies on the timeline: of the audio (take, start, end, file frame), of the MIDI (take, start, end, notes).
type Lies = Vec<(Option<u32>, Samples, Samples, Vec<i64>)>;
fn recovered(audio: Option<&[Line]>, midi: Option<&[PartsLine]>) -> (Rig, Lies, Lies) {
    let mut r = rig("parts-crash", FRAMES);
    let root = TestDir::new("parts-crash-root");
    let left = crashed(&root, &r, audio, midi);
    r.e = crate::Engine::default();
    let done = crate::autosave::recover(&mut r.e, &left).unwrap();
    assert_eq!(done.refused, None);
    let lies = |track| {
        let mut all: Lies =
            [r.plays(track), r.others(track)].concat().into_iter().map(|(start, end, holds, take)| (take, start, end, holds)).collect();
        all.sort();
        all
    };
    let (vox, keys) = (lies(r.vox), lies(r.keys));
    (r, vox, keys)
}

fn whole_audio() -> Lies {
    vec![
        (Some(1), 0, 10_000, vec![0]),
        (Some(1), 10_000, 30_000, vec![10_000]),
        (Some(1), 30_000, 40_000, vec![30_000]),
        (Some(2), 10_000, 30_000, vec![60_000]),
    ]
}

/// With both files whole the pass lies as Stop places it, the second take over the first.
#[test]
fn a_whole_pass_is_recovered_as_it_was_played() {
    let r = rig("parts-lines", 10);
    let (r, vox, keys) = recovered(Some(&audio_lines()), Some(&midi_lines(r.keys)));
    assert_eq!(vox, whole_audio());
    assert_eq!(
        keys,
        vec![
            (Some(1), 0, 10_000, vec![60]),
            (Some(1), 10_000, 30_000, vec![]),
            (Some(1), 30_000, 40_000, vec![62]),
            (Some(2), 10_000, 30_000, vec![72]),
        ]
    );
    let entry: Vec<_> = r.sequence(2).ctrls.iter().map(|c| (c.tick, c.value)).collect();
    assert_eq!(entry, vec![(0, 100), (0, 77)], "the later take begins with the controllers as they were");
    assert!(!r.notices().iter().any(|n| n.contains("not on the timeline")), "{:?}", r.notices());
}

/// How much of the pass's audio is on the timeline, each frame of it where the whole pass has it.
fn placed_right(vox: &Lies) -> Samples {
    for (take, start, end, from) in vox {
        let (begin, heard, length) = if *take == Some(2) { (10_000, 60_000, 20_000) } else { (0, 0, 40_000) };
        assert_eq!(start - begin, from[0] - heard, "{vox:?}");
        assert!(*start >= begin && *end <= begin + length, "{vox:?}");
    }
    vox.iter().map(|(_, start, end, _)| end - start).sum()
}

/// The audio's file cut off after each line: nothing is placed until a line says how far the file is known,
/// then all of the parts up to there, and the rest is said.
#[test]
fn the_audio_is_recovered_as_far_as_its_lines_go() {
    let lines = audio_lines();
    let mut placed = Vec::new();
    for n in 0..=lines.len() {
        let (r, vox, _) = recovered(Some(&lines[..n]), None);
        placed.push(placed_right(&vox));
        let said = r.notices().iter().any(|n| n.contains("not on the timeline"));
        assert_eq!(said, (6..16).contains(&n), "{n} lines: {:?}", r.notices());
        assert_eq!(r.e.session().unplaced_takes.len(), usize::from(n < 6), "{n} lines");
    }
    let expected = [0, 0, 0, 0, 0, 0, 20_000, 20_000, 38_100, 38_100, 40_000, 40_000, 40_000, 50_000, 50_000, 50_000, 50_000, 60_000];
    assert_eq!(placed, expected);
}

/// The journal cut off after each line: every note whose line is there is placed, in its take and place.
#[test]
fn the_midi_is_recovered_as_far_as_its_lines_go() {
    let keys = rig("parts-lines", 10).keys;
    let lines = midi_lines(keys);
    let all = [(Some(1), 5_000, 60), (Some(1), 30_000, 62), (Some(2), 15_000, 72)];
    for n in 0..=lines.len() {
        let (r, vox, _) = recovered(Some(&audio_lines()), Some(&lines[..n]));
        assert_eq!(placed_right(&vox), 60_000, "{n} lines: the audio does not depend on the journal");
        let there =
            |pitch: u8| lines[..n].iter().any(|l| matches!(l, PartsLine::Event(PartEvent { msg: Msg::NoteOn { pitch: p, .. }, .. }) if *p == pitch));
        let expected: Vec<_> = all.iter().copied().filter(|(_, _, pitch)| there(*pitch)).collect();
        let t = r.e.session().track(r.keys).unwrap();
        let mut found = Vec::new();
        for c in t.playlists.iter().flat_map(|p| &p.clips) {
            let transit_model::ClipContent::Midi { sequence } = &c.content else { panic!("MIDI") };
            found.extend(sequence.notes.iter().filter(|x| x.start >= 0).map(|x| (c.take, c.start + x.start * 25, x.pitch)));
        }
        found.sort();
        assert_eq!(found, expected, "{n} lines");
    }
}

/// A pass whose parts file is lost, and one whose journal tells of parts beside takes with none: where the audio
/// lies is not known. It is listed, never placed as a straight take, and the MIDI is placed.
#[test]
fn without_the_parts_file_the_audio_is_kept_and_not_placed() {
    let keys = rig("parts-lines", 10).keys;
    for audio in [None, Some(&[][..])] {
        let (r, vox, midi) = recovered(audio, Some(&midi_lines(keys)));
        assert!(vox.is_empty(), "{vox:?}");
        assert_eq!((r.e.session().unplaced_takes.len(), midi.len()), (1, 4));
    }
}

/// A parts file with a damaged line, or of another version, is no file cut off by the crash: nothing of the audio is
/// placed by the lines before it. The take is listed with the reason and says it, and the MIDI is placed.
#[test]
fn a_damaged_parts_file_is_refused_with_the_reason() {
    let keys = rig("parts-lines", 10).keys;
    let whole = audio_lines();
    let mut newer = whole.clone();
    let Line::Start(start) = &mut newer[0] else { panic!() };
    start.version = VERSION + 1;
    // A second start in the middle of the file.
    let out_of_place = [&whole[..8], &whole[..1], &whole[8..]].concat();
    let version = format!("it has format version {}, and this version of transit reads version {VERSION}", VERSION + 1);
    for (lines, why) in [(newer, version), (out_of_place, "line 9 does not follow from those before it".to_string())] {
        let (r, vox, midi) = recovered(Some(&lines), Some(&midi_lines(keys)));
        assert!(vox.is_empty(), "{vox:?}");
        assert_eq!(midi.len(), 4);
        let why = format!("Vox_01.wav.parts could not be read: {why}");
        let [transit_model::UnplacedTake::File { reason, .. }] = &r.e.session().unplaced_takes[..] else { panic!("one take is listed") };
        assert_eq!(*reason, why);
        let said = r.notices();
        assert!(said.iter().any(|n| n.starts_with(&format!("Recording kept but not placed: {why}. The audio is in "))), "{said:?}");
    }
}

/// An event of a part the journal does not have is not placed, and said.
#[test]
fn an_event_of_an_unknown_part_is_said() {
    let keys = rig("parts-lines", 10).keys;
    let mut lines = midi_lines(keys);
    let PartsLine::Event(mut lost) = lines[2] else { panic!() };
    lost.place = Some(Place { part: 7, at: 5_000 });
    lines.insert(2, PartsLine::Event(lost));
    let mark = "of a part of the recording that is not known";
    let (r, ..) = recovered(Some(&audio_lines()), Some(&lines));
    assert_eq!(r.e.messages_since(0).iter().filter(|m| m.contains(mark)).count(), 1);
}
