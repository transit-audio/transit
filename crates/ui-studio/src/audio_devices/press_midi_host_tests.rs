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

/// A punch with only the MIDI track armed, on the validated rig (the stepped host clock), `arrival`
/// the mapped controller's Record arrival time when a controller pressed it, and the input taken
/// away first when `no_input`: the pass's press as its ticket carries it.
fn midi_only_press(tag: &str, arrival: Option<u64>, no_input: bool) -> (Option<transit_playback::record::start::Press>, u64, bool) {
    let mut r = rig(Reference::Heard, true, Clock::Validated, tag);
    r.cmd("mix.record_arm", json!({"tracks": [r.take.0], "value": false}));
    r.run(30);
    r.cmd("transport.play", json!({"from": 0}));
    r.run(10);
    if no_input {
        r.t.app.recorder = None;
    }
    let now = r.host.as_ref().expect("the validated rig's stepped host clock").0.now_ns();
    r.t.app.press_pass.controller_arrival = arrival;
    r.cmd("transport.record", json!({}));
    let player = r.t.app.player.as_ref().unwrap();
    let press = player.midi_recording_reader().expect("the MIDI pass is prepared").press();
    let audio = r.t.app.recorder.as_ref().is_some_and(transit_playback::record::Recorder::has_pending_take);
    // With the input taken away the rig's duplex driver has no capture side to pump: stop only
    // when it has one.
    if !no_input {
        r.cmd("transport.stop", json!({}));
        r.run(5);
    }
    (press, now, audio)
}

/// N7 ruling 4: a MIDI-only punch carries its press in the host clock domain: the interface's
/// admission (host time now), a mapped controller's arrival, a zero controller stamp falling back
/// to the admission; no input-clock fallback frame (MIDI needs none); with no audio input open
/// at all as with one open.
#[test]
fn a_midi_only_punch_carries_its_press_in_host_time_with_or_without_an_audio_input() {
    for no_input in [false, true] {
        let tag = if no_input { "press-midi-only-noinput" } else { "press-midi-only" };
        let (press, now, audio) = midi_only_press(&format!("{tag}-ui"), None, no_input);
        assert!(!audio, "no audio take in a MIDI-only pass");
        assert_eq!(press, Some(transit_playback::record::start::Press { host_ns: now, fallback: None }), "the admission's host time");
        let (press, _, _) = midi_only_press(&format!("{tag}-ctl"), Some(123_456_789), no_input);
        assert_eq!(press.map(|p| p.host_ns), Some(123_456_789), "a mapped controller's arrival");
        let (press, now, _) = midi_only_press(&format!("{tag}-zero"), Some(0), no_input);
        assert_eq!(press.map(|p| p.host_ns), Some(now), "a zero stamp is the admission, never the beginning of the runtime");
    }
}
