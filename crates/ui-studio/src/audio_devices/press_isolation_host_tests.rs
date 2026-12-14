//! N7 (ADR 0073 rule 3.13, amendment 2026-12-13 part 7; the judgment's sections 2, 3 and 6) through
//! the host, on the placement harness's rig: a mixed punch's MIDI pass is kept, placed and reported
//! whatever its audio writer does, and the pass says its audio outcome once (one combined report
//! per pass, each reason once).
//!
//! The autosaver's test gate decides the audio lead (held: undecided; failing: refused); no outcome
//! depends on a thread's timing (the waits of `press_host_tests`, a block every 100 host frames).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::press_host_tests::{press_lead, pump, wait};
use super::*;
use transit_engine::autosave::TestGate;
use transit_playback::record::press::{DropReason, PressLead};

/// What a mixed punch left once placed: the pass's report and the clips on Keys as (start, notes).
struct Placed {
    report: String,
    keys: Vec<(i64, usize)>,
    latch: i64,
}

/// A mixed punch on the degraded rig (the Take and Keys armed): Play, Record, every later plan
/// write held (the audio lead stays undecided), the pass latched, a note pressed 100 frames before
/// the latch (a press event) and released 50 after it.
fn mixed_punch(tag: &str) -> (Rig, i64) {
    let mut r = rig(Reference::Heard, true, Clock::Degraded, tag);
    r.t.app.test_watch = Some(crate::host::testing::WatchClock::default());
    pump(&mut r, 10);
    r.cmd("transport.play", json!({"from": 0}));
    pump(&mut r, 10);
    r.cmd("transport.record", json!({}));
    r.t.app.autosaver.as_ref().expect("Record wrote the plan").set_test_gate(TestGate::Held);
    // The pass latched and the host put the lead the writer holds into its plan (the plan write
    // naming it queued, held): the audio lead is undecided.
    let planned = |r: &Rig| r.t.app.take_plan.as_ref().is_some_and(|p| !p.takes.is_empty() && p.takes.iter().all(|t| !t.press_lead.is_empty()));
    wait(&mut r, "the host plans the press lead the writer holds", |r| {
        planned(r) || !matches!(press_lead(r), PressLead::None | PressLead::Holding { .. })
    });
    assert!(matches!(press_lead(&r), PressLead::Holding { .. }) && planned(&r), "held while its plan has not landed: {:?}", press_lead(&r));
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
        unmapped: false,
        press,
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
    Placed { report, keys, latch }
}

/// The MIDI pass is placed with its pressed note, from the press (100 samples before the latch).
fn midi_kept_and_placed(p: &Placed) {
    assert_eq!(p.keys, vec![(p.latch - 100, 1)], "the MIDI pass placed from its press with its note: {}", p.report);
    assert_eq!(p.report.matches("MIDI clip").count(), 1, "the MIDI outcome said once: {}", p.report);
}

/// Piece 6(a), the combined notice: the plan write naming the audio lead fails, so the writer
/// refuses the lead; the MIDI press of the same pass is kept. The status says which audio was not
/// kept (on Take) and why, and that the MIDI from the press was kept; at Stop the pass's report says
/// it once, and never the whole-take sentence that said everything from the press was lost.
#[test]
fn a_refused_audio_lead_in_a_mixed_punch_is_said_once_naming_the_track_and_the_midi_kept() {
    let (mut r, latch) = mixed_punch("press-iso-refused");
    let autosaver = r.t.app.autosaver.as_ref().unwrap();
    autosaver.set_test_gate(TestGate::Failing);
    drop(autosaver.begin_flush());
    autosaver.set_test_gate(TestGate::Held);
    wait(&mut r, "the host refuses and the writer drops the lead", |r| matches!(press_lead(r), PressLead::Dropped(_)));
    assert_eq!(press_lead(&r), PressLead::Dropped(DropReason::Refused));
    r.t.frames(1);
    let notice = "The audio on Take starts at the punch: the audio from the Record press was not kept (the recovery plan could not be written). \
                  The MIDI from the Record press was kept.";
    assert_eq!(r.t.app.status.shown(), notice, "the live notice");
    let p = stopped(r, latch);
    midi_kept_and_placed(&p);
    assert_eq!(p.report.matches(notice).count(), 1, "the pass's report says it once: {}", p.report);
    assert_eq!(p.report.matches("not kept").count(), 1, "one reason, once: {}", p.report);
    assert!(!p.report.contains("what you played from the Record press"), "the whole-take sentence is gone: {}", p.report);
}
