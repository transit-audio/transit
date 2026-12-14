//! N7 (ADR 0073 rule 3.13, amendment 2026-12-13 part 7) for a MIDI-only pass with no audio device
//! at all, through the attached host on the device-free Player (the helpers of `gates_tests.rs`;
//! no recorder, no input, no driver): a punch in on the fly carries its press through Stop and
//! placement.
use super::*;
use transit_model::TrackId;

fn event(frame: u64, track: TrackId, key: u8, on: bool, press: bool) -> transit_playback::midi_capture::CapturedEvent {
    let message = if on {
        transit_mix::Message::NoteOn { key, velocity: 100, id: transit_mix::NoteId::NONE }
    } else {
        transit_mix::Message::NoteOff { key, velocity: 0, id: transit_mix::NoteId::NONE }
    };
    transit_playback::midi_capture::CapturedEvent { frame, track, channel: 0, message, approximate: false, lead: 0, unmapped: false, press }
}

/// The armed MIDI-only host, playing.
fn playing_armed() -> (StudioApp, TrackId, transit_test_support::TestDir) {
    let (mut app, dir) = armed();
    assert!(app.recorder.is_none(), "no audio input: the device-free host has no recorder");
    let t = app.engine.session().tracks[0].id;
    cmd(&mut app, "transport.play", json!({})).unwrap();
    until(&mut app, 200, |a| a.lifecycle.phase == TransportPhase::Playing);
    steps(&mut app, 3);
    (app, t, dir)
}

/// Record while playing, until the pass records: its press and its latch. `lose`: the press's
/// replay ring is marked as having lost MIDI before any block runs (as the audio thread marks it
/// at the replay, before the latch).
fn punch(app: &mut StudioApp, lose: bool) -> (transit_playback::record::start::Press, transit_playback::record::start::Point) {
    cmd(app, "transport.record", json!({})).unwrap();
    let reader = player(app).midi_recording_reader().expect("the MIDI pass is prepared");
    if lose {
        reader.mark_press_lost_for_test();
    }
    let press = reader.press().expect("a punch in on the fly is pressed");
    until(app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    (press, player(app).midi_recording_latch().expect("latched"))
}

/// The MIDI clips on `t`: (start, notes).
fn midi_clips(app: &StudioApp, t: TrackId) -> Vec<(i64, usize)> {
    let track = app.engine.session().track(t).unwrap();
    track
        .clips()
        .iter()
        .filter_map(|c| match &c.content {
            transit_model::ClipContent::Midi { sequence } => Some((c.start, sequence.notes.len())),
            _ => None,
        })
        .collect()
}

/// Piece 6(c): a full MIDI-only punch with no audio device open (no recorder, no input): pressed,
/// latched, a note played 100 frames before the latch (a press event) and released after it,
/// stopped, placed. The note is placed from the press, nothing is reported unrecorded, and the
/// plan and journal of the pass carried the press.
#[test]
fn a_midi_only_punch_with_no_audio_device_is_placed_from_its_press() {
    let (mut app, t, _dir) = playing_armed();
    let (_, latch) = punch(&mut app, false);
    player(&app).inject_midi_capture(event(latch.output_frame - 100, t, 60, true, true));
    player(&app).inject_midi_capture(event(latch.output_frame + 50, t, 60, false, false));
    steps(&mut app, 4);
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 200, |a| a.lifecycle.phase == TransportPhase::Stopped);
    let clips = midi_clips(&app, t);
    assert_eq!(clips.len(), 1, "one MIDI clip: {clips:?} ({})", app.status);
    assert!(clips[0].0 <= latch.position.sample - 100, "the clip starts at the press, before the pressed note: {clips:?}, latch {latch:?}");
    assert_eq!(clips[0].1, 1, "the pressed note is placed");
    let report = app.pass_report.clone().unwrap_or_default();
    assert!(!report.contains("not recorded"), "{report}");
    assert!(app.recorder.is_none(), "no audio device was opened");
}
