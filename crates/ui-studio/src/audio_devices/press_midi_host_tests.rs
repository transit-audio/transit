//! N7 (the judgment of the MIDI press, ADR 0073 rule 3.13 and amendment 2026-12-13 part 7) through
//! the host, on the placement harness's rig: the capture order of a mixed punch.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

/// N7 judgment 4.A: a mixed punch (an audio track and a MIDI track armed) begins its MIDI capture
/// before the audio take's ticket is published, and prepares its MIDI pass on that ticket, its
/// press on it.
#[test]
fn a_mixed_punch_prepares_its_midi_pass_on_the_audio_takes_ticket_and_press() {
    let mut r = rig(Reference::Heard, true, Clock::Degraded, "press-midi-mixed");
    r.run(10);
    r.cmd("transport.play", json!({"from": 0}));
    r.run(10);
    r.cmd("transport.record", json!({}));
    let player = r.t.app.player.as_ref().unwrap();
    let midi = player.midi_recording_reader().expect("the MIDI pass is prepared");
    let audio = r.t.app.recorder.as_ref().and_then(transit_playback::record::Recorder::start_reader).expect("the audio take is prepared");
    assert_eq!(midi.ticket(), audio.ticket(), "one ticket for the pass");
    assert!(midi.press().is_some(), "the punch's press is on it");
    r.cmd("transport.stop", json!({}));
    r.run(15);
}
