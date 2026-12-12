//! Reproductions by test of findings from the static audit of 2026-12-12 (commit audited
//! fe652270). Each test asserts the correct behavior; one that fails today because the finding is
//! real is ignored with the audit id until the fix lands.
#![allow(clippy::unwrap_used)]

use serde_json::json;
use transit_engine::Engine;
use transit_engine::io::Recording;
use transit_engine::midi_take::{Msg, RecEvent, place_midi_recording_wrapping};
use transit_model::{ClipContent, TrackId};
use transit_time::Samples;

fn midi_engine() -> (Engine, TrackId) {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "midi"})).unwrap();
    let t = e.session().tracks[0].id;
    (e, t)
}

/// A non-looping pass latched at session sample zero, no punch, no count-in, its end `end`.
fn plan(end: Samples) -> Recording {
    Recording {
        start: 0,
        pass: None,
        punch: None,
        rate: 48_000,
        takes: Vec::new(),
        midi_journal: None,
        midi_placed: false,
        cycle: None,
        end: Some(end),
        count_in: None,
        pass_id: None,
        punch_in: false,
    }
}

/// Every note (pitch, start tick) and controller count on `t`, over all its MIDI clips.
fn placed(e: &Engine, t: TrackId) -> (Vec<u8>, usize) {
    let mut notes = Vec::new();
    let mut ctrls = 0;
    for c in e.session().track(t).unwrap().clips() {
        if let ClipContent::Midi { sequence } = &c.content {
            notes.extend(sequence.notes.iter().map(|n| n.pitch));
            ctrls += sequence.ctrls.len();
        }
    }
    (notes, ctrls)
}

// Audit 2026-12-12 A2-F4. A non-looping MIDI pass whose only event is stamped at offset 48,000
// (a live event 128 frames ahead of the consumed clock), finalized with the consumed endpoint
// 47,936 and the pass end the host computes from the event (48,001). The captured attack, or a
// controller in its place, is the user's and must be placed; the same with the consumed endpoint
// exactly 48,000.
#[test]
#[ignore = "audit 2026-12-12 A2-F4: reproduces a defect; unignore with the fix"]
fn a_last_event_stamped_at_the_pass_end_is_placed() {
    let mut lost = Vec::new();
    for stop in [47_936, 48_000] {
        for (what, msg) in [("note-on", Msg::NoteOn { pitch: 60, velocity: 100 }), ("controller", Msg::Cc { cc: 1, value: 64 })] {
            let (mut e, t) = midi_engine();
            let events = [RecEvent { track: t, channel: 0, offset: 48_000, msg }];
            let ids = place_midi_recording_wrapping(&mut e, &plan(48_001), &events, stop, None);
            let (notes, ctrls) = placed(&e, t);
            eprintln!("A2-F4 observed: stop {stop}, {what}: clips {}, notes {notes:?}, controllers {ctrls}", ids.len());
            let kept = match msg {
                Msg::NoteOn { .. } => notes == vec![60],
                _ => ctrls == 1,
            };
            if ids.len() != 1 || !kept {
                lost.push(format!("stop {stop}, {what}"));
            }
        }
    }
    assert!(lost.is_empty(), "the event at the pass end was not placed: {lost:?}");
}

/// The control for the A2-F4 reproduction: the same lone note-on or controller one sample before
/// the consumed endpoint is placed, so the fixture places what it is given.
#[test]
fn a_last_event_before_the_consumed_endpoint_is_placed() {
    for msg in [Msg::NoteOn { pitch: 60, velocity: 100 }, Msg::Cc { cc: 1, value: 64 }] {
        let (mut e, t) = midi_engine();
        let events = [RecEvent { track: t, channel: 0, offset: 47_935, msg }];
        let ids = place_midi_recording_wrapping(&mut e, &plan(47_936), &events, 47_936, None);
        let (notes, ctrls) = placed(&e, t);
        assert_eq!((ids.len(), notes.len() + ctrls), (1, 1), "{msg:?}");
    }
}
