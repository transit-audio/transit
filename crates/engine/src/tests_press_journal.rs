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
    Record { frame, track: T, channel: 0, approximate: false, msg: Msg::NoteOn { pitch: 60, velocity: 90 }, lead: 0, unmapped: false, press }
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
