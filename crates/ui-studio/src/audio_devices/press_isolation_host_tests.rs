//! N7 (ADR 0073 rule 3.13, amendment 2026-12-13 part 7; the judgment's sections 2, 3 and 6) through
//! the host, on the placement harness's rig: a mixed punch's MIDI pass is kept, placed and reported
//! whatever its audio writer does, and the pass says its audio outcome once (one combined report
//! per pass, each reason once).
//!
//! The autosaver's test gate holds or fails every plan write; the audio lead never waits for it
//! (amendment 2026-12-13, part 6). No outcome depends on a thread's timing (the waits of
//! `press_host_tests`, a block every 100 host frames).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::press_host_tests::{press_lead, pump, wait};
use super::*;
use transit_engine::autosave::TestGate;
use transit_playback::record::press::PressLead;

/// What a mixed punch left once placed: the pass's report and the clips on Keys as (start, notes).
struct Placed {
    report: String,
    /// The clips on Take.
    take: usize,
    keys: Vec<(i64, usize)>,
    latch: i64,
}

/// A mixed punch on the degraded rig (the Take and Keys armed): Play, Record, every later plan
/// write held, the pass latched and its audio lead written, a note pressed 100 frames before the
/// latch (a press event) and released 50 after it.
fn mixed_punch(tag: &str) -> (Rig, i64) {
    let mut r = rig(Reference::Heard, true, Clock::Degraded, tag);
    r.t.app.test_watch = Some(crate::host::testing::WatchClock::default());
    pump(&mut r, 10);
    r.cmd("transport.play", json!({"from": 0}));
    pump(&mut r, 10);
    r.cmd("transport.record", json!({}));
    r.t.app.autosaver.as_ref().expect("Record wrote the plan").set_test_gate(TestGate::Held);
    // The pass latched, the writer wrote its lead and the host put it into its plan (the plan
    // write naming it queued, held).
    let planned = |r: &Rig| r.t.app.take_plan.as_ref().is_some_and(|p| !p.takes.is_empty() && p.takes.iter().all(|t| !t.press_lead.is_empty()));
    wait(&mut r, "the writer writes the lead and the host plans it", planned);
    assert!(matches!(press_lead(&r), PressLead::Written { .. }), "written while its plan has not landed: {:?}", press_lead(&r));
    let latch = r.t.app.player.as_ref().unwrap().midi_recording_latch().expect("the MIDI pass latched with the audio");
    use transit_mix::{Message, NoteId};
    let keys = r.keys.unwrap();
    let event = |frame, message, press| transit_playback::midi_capture::CapturedEvent {
        frame,
        track: keys,
        channel: 0,
        message,
        approximate: false,
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press,
        ticket: 0,
    };
    let player = r.t.app.player.as_ref().unwrap();
    player.inject_midi_capture(event(latch.output_frame - 100, Message::NoteOn { key: 60, velocity: 100, id: NoteId::NONE }, true));
    player.inject_midi_capture(event(latch.output_frame + 50, Message::NoteOff { key: 60, velocity: 0, id: NoteId::NONE }, false));
    (r, latch.position.sample)
}

/// Stop, the pass placed: its report and what Keys holds.
fn stopped(mut r: Rig, latch: i64) -> Placed {
    r.cmd("transport.stop", json!({}));
    pump(&mut r, 15);
    placed(&r, latch)
}

/// The pass placed: its report and what Keys holds.
fn placed(r: &Rig, latch: i64) -> Placed {
    assert!(r.t.app.take_plan.is_none(), "the pass was placed");
    let report = r.t.app.pass_report.clone().unwrap_or_default();
    let keys = r.keys.unwrap();
    let clips = r.t.app.engine.session().track(keys).unwrap().playlists.iter().flat_map(|p| p.clips.clone()).collect::<Vec<_>>();
    let keys = clips
        .iter()
        .filter_map(|c| match &c.content {
            transit_model::ClipContent::Midi { sequence } => Some((c.start, sequence.notes.len())),
            _ => None,
        })
        .collect();
    let take = r.t.app.engine.session().track(r.take).unwrap().playlists.iter().map(|p| p.clips.len()).sum();
    Placed { report, take, keys, latch }
}

/// The MIDI pass is placed with its pressed note, from the press (100 samples before the latch).
fn midi_kept_and_placed(p: &Placed) {
    assert_eq!(p.keys, vec![(p.latch - 100, 1)], "the MIDI pass placed from its press with its note: {}", p.report);
    assert_eq!(p.report.matches("MIDI clip").count(), 1, "the MIDI outcome said once: {}", p.report);
}

/// Piece 6(a) with the hold removed (part 6): the plan write naming the audio lead fails, and
/// nothing of the pass is lost: the audio lead stays written, the MIDI press of the same pass is
/// kept; at Stop both are placed, the audio outcome said once, no lost press said.
#[test]
fn a_failing_plan_write_in_a_mixed_punch_loses_neither_its_audio_lead_nor_its_midi() {
    let (mut r, latch) = mixed_punch("press-iso-refused");
    let autosaver = r.t.app.autosaver.as_ref().unwrap();
    autosaver.set_test_gate(TestGate::Failing);
    drop(autosaver.begin_flush());
    autosaver.set_test_gate(TestGate::Held);
    wait(&mut r, "the host reads the autosave's failure", |r| r.t.app.status.shown().starts_with("Autosave failed"));
    assert!(matches!(press_lead(&r), PressLead::Written { .. }), "the lead is kept: {:?}", press_lead(&r));
    let p = stopped(r, latch);
    midi_kept_and_placed(&p);
    audio_said_once_and_kept(&p);
    assert!(!p.report.contains("The earlier audio was unavailable"), "no lost press: {}", p.report);
    assert!(!p.report.contains("what you played from the Record press"), "the whole-take sentence is gone: {}", p.report);
}

/// The audio outcome said once: its clip named once beside the MIDI clip (a mixed pass's report
/// names both: N7), on this degraded rig its estimated start (the recording notice), once, and no
/// dropped lead. The MIDI press's estimate, at most once: on this rig the MIDI press has no output clock to map it, so its mapping
/// is truly missing.
fn audio_said_once_and_kept(p: &Placed) {
    assert_eq!(p.report.matches("Recorded 1 clip").count(), 1, "the audio clip named once beside the MIDI clip: {}", p.report);
    assert_eq!(p.report.matches("Recording start estimated from the audio device's timing").count(), 1, "the audio outcome said once: {}", p.report);
    assert!(!p.report.contains("not kept"), "nothing of the audio lead was dropped: {}", p.report);
    assert!(p.report.matches("Its timing was estimated").count() <= 1, "the MIDI press's estimate at most once: {}", p.report);
    assert_eq!(p.take, 1, "the audio take is placed: {}", p.report);
}

/// Piece 6(b): no plan write lands from Record to Stop (every one held): the MIDI is journaled and,
/// at Stop, placed from its press with its note; the audio, its lead written without any landing,
/// is placed and said once.
#[test]
fn a_mixed_punchs_midi_and_audio_are_kept_and_placed_when_no_plan_write_lands_before_stop() {
    let (mut r, latch) = mixed_punch("press-iso-undecided");
    r.t.frames(3);
    assert!(r.t.app.recorder.as_ref().unwrap().press_decision().is_some(), "the audio writer decided without any plan write landing");
    assert!(r.t.app.midi_journal.as_ref().is_some_and(transit_engine::midi_journal::Writer::started), "the MIDI journal began meanwhile");
    let p = stopped(r, latch);
    midi_kept_and_placed(&p);
    audio_said_once_and_kept(&p);
}

/// Piece 6(b): the plan write naming the audio lead lands late, after the MIDI was journaled and
/// the lead written: the MIDI is placed from its press, the audio with its lead, each said once.
#[test]
fn a_mixed_punchs_midi_is_kept_and_placed_when_its_plan_lands_late() {
    let (mut r, latch) = mixed_punch("press-iso-late");
    r.t.frames(3);
    r.t.app.midi_journal.as_mut().expect("the pass's journal").flush().expect("the journal flushes");
    let autosaver = r.t.app.autosaver.as_ref().unwrap();
    autosaver.set_test_gate(TestGate::Open);
    autosaver.flush().expect("the held plan write lands");
    autosaver.set_test_gate(TestGate::Held);
    assert!(matches!(press_lead(&r), PressLead::Written { .. }));
    let p = stopped(r, latch);
    midi_kept_and_placed(&p);
    audio_said_once_and_kept(&p);
}

/// Piece 6(b): a real take-writer failure (the write of the take file fails, through the writer's
/// own error path: `Recorder::fail_writes_for_test`) after the lead was written: the host ends the
/// pass on its disk trouble, keeping the take; the MIDI is placed from its press with its note, and
/// the failure is said once in the pass's report.
#[test]
fn a_mixed_punchs_midi_is_kept_and_placed_when_its_take_writer_fails() {
    let (mut r, latch) = mixed_punch("press-iso-failed");
    let autosaver = r.t.app.autosaver.as_ref().unwrap();
    autosaver.set_test_gate(TestGate::Open);
    autosaver.flush().expect("the held plan write lands");
    autosaver.set_test_gate(TestGate::Held);
    r.t.app.recorder.as_ref().unwrap().fail_writes_for_test();
    wait(&mut r, "the host ends the pass on the writer's failure", |r| r.t.app.take_plan.is_none());
    let p = placed(&r, latch);
    midi_kept_and_placed(&p);
    assert_eq!(p.report.matches("Recorded 1 clip").count(), 1, "the audio clip named once beside the MIDI clip: {}", p.report);
    // The failure is the input trouble's to say: the status line ends with it, once.
    let status = r.t.app.status.shown().to_string();
    assert_eq!(status.matches("test seam").count(), 1, "the writer's failure said once: {status}");
    assert!(status.starts_with("Recording stopped:"), "{status}");
    assert_eq!(p.take, 1, "the take is kept up to its failure: {status}");
}
