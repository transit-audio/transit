//! N7 judgment 4.A, on the device-free Player: a MIDI pass's capture is begun before any ticket of
//! the pass is prepared, and attaching the pass to its ticket never clears what the capture took
//! after its begin (a press replayed by a callback between the two). A pass attached to a ticket
//! prepared before its capture was begun is refused, never silently cleared.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use transit_model::{ChannelFormat, Insert, Session, TrackId, TrackKind};
use transit_playback::Player;
use transit_playback::midi_capture::CapturedEvent;

fn player() -> (Player, TrackId) {
    let mut s = Session::default();
    let id = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let track = s.track_mut(id).unwrap();
    track.instrument = Some(Insert::new("macro_oscillator"));
    track.mixer.record_arm = true;
    (Player::prepare_device_free(Arc::new(s)).unwrap(), id)
}

fn note(track: TrackId, frame: u64) -> CapturedEvent {
    CapturedEvent {
        frame,
        track,
        channel: 0,
        message: transit_mix::Message::NoteOn { key: 60, velocity: 100, id: transit_mix::NoteId::NONE },
        approximate: false,
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: true,
        ticket: 0,
    }
}

#[test]
fn what_the_capture_took_after_its_begin_survives_attaching_the_pass_to_its_ticket() {
    let (p, track) = player();
    p.begin_midi_capture(&[track]).unwrap();
    // The audio thread's replay of a press, after the capture was begun and before the pass is
    // attached to its ticket (a stand-in for the callback in between).
    let replayed = note(track, 4_096);
    p.inject_midi_capture(replayed);
    p.prepare_midi_recording(vec![track], None).unwrap();
    let take = p.midi_recording_snapshot().expect("the pass is prepared");
    assert_eq!(take.events.iter().map(|e| (e.frame, e.press)).collect::<Vec<_>>(), vec![(4_096, true)], "the replayed press event is kept");
}

#[test]
fn a_pass_attached_to_a_ticket_prepared_before_its_capture_was_begun_is_refused() {
    let (p, track) = player();
    p.begin_midi_capture(&[track]).unwrap();
    p.prepare_midi_recording(vec![track], None).unwrap();
    let earlier = p.midi_recording_reader().expect("the first pass's ticket");
    p.finish_midi_recording().expect("the first pass ends");
    // The capture is begun after the ticket it would attach to was prepared: what a callback in
    // between replayed into that ticket's capture would be cleared.
    p.begin_midi_capture(&[track]).unwrap();
    let refused = p.prepare_midi_recording(vec![track], Some(earlier));
    assert!(refused.is_err(), "a pass whose capture was begun after its ticket is refused");
    assert!(!p.midi_recording_prepared(), "nothing is left prepared");
    // Never begun at all: refused too.
    let (p, track) = player();
    assert!(p.prepare_midi_recording(vec![track], None).is_err(), "a pass whose capture was never begun is refused");
}
