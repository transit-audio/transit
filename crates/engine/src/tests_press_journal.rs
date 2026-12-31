//! ADR 0073 rules 3.12 and 3.13, the judge's section 8: with a press on the pass, the MIDI journal
//! keeps an event before the latch only when its record says it is press lead (membership by
//! arrival, never by a negative offset); after the latch every event is kept, and a journal
//! without a press keeps everything as before.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::midi_journal::{Header, Latch, Record, Writer};
use crate::midi_take::Msg;
use crate::take_placement::{LeadPiece, PassPress};
use transit_model::TrackId;

const T: TrackId = TrackId(7);

fn record(frame: u64, press: bool) -> Record {
    Record {
        frame,
        track: T,
        channel: 0,
        approximate: false,
        msg: Msg::NoteOn { pitch: 60, velocity: 90 },
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press,
    }
}

/// The offsets the journal gives back, written with a press (`pressed`) or without one.
fn offsets(tag: &str, pressed: bool) -> Vec<i64> {
    let dir = transit_test_support::TestDir::new(&format!("press-journal-{tag}"));
    std::fs::create_dir_all(&*dir).unwrap();
    let path = dir.join("Song.midijournal");
    let latch = Latch { output_frame: 10_000, position: 48_000, device_rate: 48_000, session_rate: 48_000 };
    let mut plan = Recording { count_in: Some(0), ..Recording::new(48_000) };
    if pressed {
        plan.press = Some(PassPress::new(vec![LeadPiece { at: 47_000, len: 1_000 }]));
    }
    let header = Header::new(latch, &plan, None, vec![T]);
    let mut w = Writer::new(path.clone());
    // Pressed before the latch, not pressed before the latch, after the latch.
    w.append(&header, &[record(9_500, true), record(9_700, false), record(10_200, false)], 3).unwrap();
    w.flush().unwrap();
    let pass = crate::midi_journal::read_pass(&path, Vec::new()).unwrap();
    pass.events.iter().map(|e| e.offset).collect()
}

#[test]
fn with_a_press_the_journal_keeps_before_the_latch_only_what_was_pressed() {
    assert_eq!(offsets("with", true), vec![-500, 200], "the pressed event kept, the unpressed one before the latch not");
    assert_eq!(offsets("without", false), vec![-500, -300, 200], "without a press nothing changes");
}

/// The amendment's part 7.7: a press's loss is written in the journal's header and read back with
/// the recovered pass's plan, so recovery says it as completion does.
#[test]
fn a_press_loss_in_the_journal_header_is_read_back_with_the_pass() {
    let dir = transit_test_support::TestDir::new("press-journal-lost");
    std::fs::create_dir_all(&*dir).unwrap();
    let path = dir.join("Song.midijournal");
    let latch = Latch { output_frame: 10_000, position: 48_000, device_rate: 48_000, session_rate: 48_000 };
    let press = PassPress { press_lost: true, ..PassPress::new(vec![LeadPiece { at: 47_000, len: 1_000 }]) };
    let plan = Recording { count_in: Some(0), press: Some(press.clone()), ..Recording::new(48_000) };
    let mut w = Writer::new(path.clone());
    w.append(&Header::new(latch, &plan, None, vec![T]), &[record(9_500, true)], 1).unwrap();
    w.flush().unwrap();
    let pass = crate::midi_journal::read_pass(&path, Vec::new()).unwrap();
    assert_eq!(pass.plan.press, Some(press), "the header's press, its loss included");
}

/// The amendment's part 7 (N7 ruling 2): the header carries the pass's identity and the transport
/// identity of its latch (the record start's ticket and the latch's output frame), and the pass
/// recovery reads back keeps both; a header written before them reads none.
#[test]
fn the_header_carries_the_pass_and_transport_identity_and_recovery_keeps_them() {
    let dir = transit_test_support::TestDir::new("press-journal-identity");
    std::fs::create_dir_all(&*dir).unwrap();
    let latch = Latch { output_frame: 10_000, position: 48_000, device_rate: 48_000, session_rate: 48_000 };
    let id = transit_model::PassId::from_bits(0x0073_0005_0000_0000_0000_0000_0000_0005);
    let latch_id = crate::take_placement::LatchId { transport: 8, output_frame: 10_000 };
    let read = |name: &str, header: Header| {
        let path = dir.join(name);
        let mut w = Writer::new(path.clone());
        w.append(&header, &[record(10_200, false)], 1).unwrap();
        w.flush().unwrap();
        let pass = crate::midi_journal::read_pass(&path, Vec::new()).unwrap();
        (pass.plan.pass_id, pass.plan.latch_id)
    };
    let plan = Recording { count_in: Some(0), pass_id: Some(id), ..Recording::new(48_000) };
    let header = Header::new(latch, &plan, None, vec![T]).with_latch(latch_id);
    assert_eq!(read("with.midijournal", header), (Some(id), Some(latch_id)), "the pass and its latch, read back with the pass");
    let older = Header::new(latch, &Recording { count_in: Some(0), ..Recording::new(48_000) }, None, vec![T]);
    assert_eq!(read("older.midijournal", older), (None, None), "a header without them: none");
}

/// The amendment's part 7.8, the journal found by its pass's identity (a plan that expects MIDI and
/// names no journal): it is the pass's journal for everything a named one is used for. The check
/// that keeps a leftover after a failed recovery finds it usable, and discarding the leftover
/// retires it as it retires a named journal; another pass's journal beside it stays.
#[test]
fn a_journal_found_by_its_pass_is_usable_and_retired_with_its_leftover() {
    let dir = transit_test_support::TestDir::new("press-journal-found-retired");
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let e = Engine::default();
    let takes = root.join(sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&takes).unwrap();
    let id = transit_model::PassId::from_bits(0x0073_0006_0000_0000_0000_0000_0000_0001);
    let other = transit_model::PassId::from_bits(0x0073_0006_0000_0000_0000_0000_0000_0002);
    let latch = Latch { output_frame: 10_000, position: 48_000, device_rate: 48_000, session_rate: 48_000 };
    let journal = |name: &str, pass: transit_model::PassId| {
        let path = takes.join(name);
        let plan = Recording { count_in: Some(0), pass_id: Some(pass), ..Recording::new(48_000) };
        let mut w = Writer::new(path.clone());
        w.append(&Header::new(latch, &plan, None, vec![T]), &[record(10_200, false)], 1).unwrap();
        w.flush().unwrap();
        path
    };
    let own = journal("Own.midijournal", id);
    let stray = journal("Other.midijournal", other);
    let plan = Recording { count_in: Some(0), pass_id: Some(id), midi_expected: true, ..Recording::new(48_000) };
    let a = Autosaver::new(root.clone());
    a.write(e.session_arc(), None, Some(plan));
    drop(a);
    let left = leftovers(&root);
    assert_eq!(left.len(), 1);
    assert!(left[0].midi_journal.is_none(), "the plan names no journal");
    assert!(midi_journal_usable(&left[0]), "the journal found by the pass's identity is usable");
    discard(&left[0]);
    assert!(!own.exists(), "retired with its leftover, as a named journal is");
    assert!(stray.exists(), "another pass's journal stays");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Item 3's row (iii) of the crash enumeration (ADR 0073 amendment 2026-12-13, 7.8 and test 8.1;
/// the N7 judgment's group 10, repeated recovery): the plan expects MIDI and names no journal (the
/// crash came after the journal's header and records reached the disk, before the plan naming it
/// landed); the journal is found by the pass's identity. Recovery places its note; a second crash
/// before the leftover is cleaned up (recovery never rewrites the plan to name the journal it
/// found) recovers the same leftover again: the journal is found again by identity, intact, and the
/// same clip and note are placed once, nothing said twice. Discarding the leftover then retires it;
/// another pass's journal beside it is never placed and stays.
#[test]
fn a_journal_found_by_identity_is_found_again_by_a_second_recovery_and_retired_only_at_cleanup() {
    let dir = transit_test_support::TestDir::new("press-journal-found-twice");
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let keys = TrackId(e.execute("track.new", &serde_json::json!({"name": "Keys", "kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    let takes = root.join(sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&takes).unwrap();
    let id = transit_model::PassId::from_bits(0x0073_0006_0000_0000_0000_0000_0000_0011);
    let other = transit_model::PassId::from_bits(0x0073_0006_0000_0000_0000_0000_0000_0012);
    let latch = Latch { output_frame: 10_000, position: 48_000, device_rate: 48_000, session_rate: 48_000 };
    let note = |frame, pitch, on: bool| Record {
        frame,
        track: keys,
        channel: 0,
        approximate: false,
        msg: if on { Msg::NoteOn { pitch, velocity: 90 } } else { Msg::NoteOff { pitch, velocity: 0 } },
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: false,
    };
    let journal = |name: &str, pass: transit_model::PassId, pitch: u8| {
        let path = takes.join(name);
        let plan = Recording { count_in: Some(0), pass_id: Some(pass), ..Recording::new(48_000) };
        let records = [note(10_200, pitch, true), note(10_700, pitch, false)];
        let mut w = Writer::new(path.clone());
        w.append(&Header::new(latch, &plan, None, vec![keys]), &records, records.len()).unwrap();
        w.flush().unwrap();
        path
    };
    let own = journal("Own.midijournal", id, 60);
    let stray = journal("Other.midijournal", other, 72);
    let bytes = std::fs::read(&own).unwrap();
    let plan = Recording { count_in: Some(0), pass_id: Some(id), midi_expected: true, ..Recording::new(48_000) };
    let a = Autosaver::new(root.clone());
    a.write(e.session_arc(), None, Some(plan));
    drop(a);
    // Each note as (position, pitch, length) in samples: 120 bpm at 48 kHz is 25 samples a tick.
    let notes = |r: &Engine| -> Vec<(i64, u8, i64)> {
        r.session()
            .tracks
            .iter()
            .flat_map(|t| t.clips().iter())
            .flat_map(|c| match &c.content {
                transit_model::ClipContent::Midi { sequence } => {
                    sequence.notes.iter().map(|n| (c.start + n.start * 25, n.pitch, n.length * 25)).collect()
                }
                transit_model::ClipContent::Audio { .. } => Vec::new(),
            })
            .collect()
    };
    for round in ["first recovery", "second recovery after a second crash"] {
        let left = leftovers(&root);
        assert_eq!(left.len(), 1, "{round}: the leftover is still there");
        assert!(left[0].midi_journal.is_none(), "{round}: the plan still names no journal");
        let mut r = Engine::default();
        let rec = recover(&mut r, &left[0]).unwrap();
        assert!(rec.refused.is_none() && rec.missing.is_empty(), "{round}: {rec:?}");
        assert_eq!(notes(&r), vec![(48_200, 60, 500)], "{round}: the pass's note, placed once where it was played; the other pass's never");
        let said = r.messages_since(0).to_vec();
        assert_eq!(said.len(), said.iter().collect::<std::collections::HashSet<_>>().len(), "{round}: nothing said twice: {said:?}");
        assert_eq!(std::fs::read(&own).unwrap(), bytes, "{round}: the journal kept intact until cleanup");
    }
    discard(&leftovers(&root)[0]);
    assert!(!own.exists(), "retired with its leftover at cleanup");
    assert!(stray.exists(), "another pass's journal stays");
    let _ = std::fs::remove_dir_all(&dir);
}
