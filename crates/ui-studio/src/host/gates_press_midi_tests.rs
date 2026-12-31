//! N7 (ADR 0073 rule 3.13, amendment 2026-12-13 part 7) for a MIDI-only pass with no audio device
//! at all, through the attached host on the device-free Player (the helpers of `gates_tests.rs`;
//! no recorder, no input, no driver): a punch in on the fly carries its press through Stop and
//! placement; the judgment's capture-table rows for the MIDI-only path: consecutive punches and a
//! cancel then a rearm each take their own press and inherit no loss; a stopped start, a count-in,
//! an Autopunch pass and a resumed pass carry none.
use super::*;
use transit_model::TrackId;

fn event(frame: u64, track: TrackId, key: u8, on: bool, press: bool) -> transit_playback::midi_capture::CapturedEvent {
    let message = if on {
        transit_mix::Message::NoteOn { key, velocity: 100, id: transit_mix::NoteId::NONE }
    } else {
        transit_mix::Message::NoteOff { key, velocity: 0, id: transit_mix::NoteId::NONE }
    };
    transit_playback::midi_capture::CapturedEvent {
        frame,
        track,
        channel: 0,
        message,
        approximate: false,
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press,
        ticket: 0,
    }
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

/// The judgment's row "cancel, rearm and consecutive punches" (MIDI-only, host level): a first
/// punch whose press lost MIDI; a punch out on the fly and a second punch: the second takes its own
/// press time and inherits no loss, so its report says none; a third punch cancelled by Stop at once
/// (before any block latches it) places nothing, and a rearm after it takes its own press.
#[test]
fn consecutive_and_cancelled_midi_only_punches_take_their_own_press_and_inherit_no_loss() {
    let (mut app, t, _dir) = playing_armed();
    let (first, latch) = punch(&mut app, true);
    player(&app).inject_midi_capture(event(latch.output_frame + 10, t, 60, true, false));
    steps(&mut app, 4);
    // Punch out on the fly: playback continues, the pass is placed.
    cmd(&mut app, "transport.record", json!({})).unwrap();
    until(&mut app, 200, |a| a.lifecycle.phase == TransportPhase::Playing && a.take_plan.is_none());
    let report = app.pass_report.clone().unwrap_or_default();
    assert_eq!(report.matches("may be missing").count(), 1, "the first pass's loss said once: {report}");
    steps(&mut app, 3);
    let (second, latch) = punch(&mut app, false);
    assert!(second.host_ns > first.host_ns, "the second punch's own press: {first:?} then {second:?}");
    assert!(!player(&app).midi_recording_reader().unwrap().press_lost(), "no loss inherited by the second pass");
    player(&app).inject_midi_capture(event(latch.output_frame + 10, t, 62, true, false));
    steps(&mut app, 4);
    cmd(&mut app, "transport.record", json!({})).unwrap();
    until(&mut app, 200, |a| a.lifecycle.phase == TransportPhase::Playing && a.take_plan.is_none());
    let report = app.pass_report.clone().unwrap_or_default();
    assert!(!report.contains("may be missing"), "the second pass inherits no loss: {report}");
    assert_eq!(midi_clips(&app, t).len(), 2, "both passes placed");
    // Cancel: Record, then Stop before any block ran.
    cmd(&mut app, "transport.record", json!({})).unwrap();
    let cancelled = player(&app).midi_recording_reader().unwrap().press().expect("pressed");
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 200, |a| a.lifecycle.phase == TransportPhase::Stopped);
    assert_eq!(midi_clips(&app, t).len(), 2, "the cancelled pass placed nothing");
    // Rearm: Play, Record.
    cmd(&mut app, "transport.play", json!({})).unwrap();
    until(&mut app, 200, |a| a.lifecycle.phase == TransportPhase::Playing);
    steps(&mut app, 3);
    let (rearmed, _) = punch(&mut app, false);
    assert!(rearmed.host_ns > cancelled.host_ns, "the rearmed punch's own press: {cancelled:?} then {rearmed:?}");
    assert!(!player(&app).midi_recording_reader().unwrap().press_lost(), "nothing inherited");
}

/// The judgment's row "stopped start, count-in, Autopunch and resume" (MIDI-only): none of these
/// passes is a punch in on the fly, so none carries a press.
#[test]
fn a_stopped_start_a_count_in_an_autopunch_and_a_resumed_midi_pass_carry_no_press() {
    let press = |app: &StudioApp| player(app).midi_recording_reader().and_then(|r| r.press());
    // A stopped start.
    let (mut app, _dir) = armed();
    cmd(&mut app, "transport.record", json!({})).unwrap();
    assert_eq!(press(&app), None, "a start from stop");
    until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    // An Autopunch pass: the host's plan given a punch range while it records (as the placement
    // harness does); the pass is still the start from stop's.
    if let Some(plan) = app.take_plan.as_mut() {
        plan.punch = Some(transit_time::Range::new(24_000, 48_000));
    }
    steps(&mut app, 3);
    assert_eq!(press(&app), None, "an Autopunch pass");
    // A resumed pass: a take-safe locate while recording.
    cmd(&mut app, "transport.locate", json!({"at": 96_000})).unwrap();
    until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }) && a.take_plan.is_some());
    assert!(player(&app).midi_recording_prepared(), "the resumed pass is prepared");
    assert_eq!(press(&app), None, "a resumed pass");
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 400, |a| a.lifecycle.phase == TransportPhase::Stopped);
    // A count-in start.
    let (mut app, _dir) = armed();
    app.ui.count_in = true;
    cmd(&mut app, "transport.record", json!({})).unwrap();
    assert!(
        app.count_in_state().is_some() || app.sim_count_in.is_some() || app.take_plan.as_ref().is_some_and(|p| p.count_in.is_some_and(|c| c > 0)),
        "a count-in"
    );
    assert_eq!(press(&app), None, "a count-in start");
}

/// Review finding 1 (part 7.7): the press's replay ring lost MIDI while Keys kept its notes and
/// Bass played nothing that survived (its only note-on evicted): the loss is said of every armed
/// MIDI track of the pass, Bass by name, not only of the tracks that built a clip; and a pass where
/// no track built a clip still says it, never discarded with the empty MIDI side.
#[test]
fn a_midi_press_loss_is_said_of_every_armed_track_even_one_with_no_clip() {
    use transit_engine::recording_notice::MIDI_PRESS_LOST;
    for keys_plays in [true, false] {
        let (mut app, _dir) = armed();
        let keys = app.engine.session().tracks[0].id;
        let bass = TrackId(app.run("track.new", json!({"kind": "midi", "name": "Bass"})).unwrap()["tracks"][0].as_u64().unwrap());
        app.run("mix.record_arm", json!({"tracks": [bass.0], "value": true})).unwrap();
        let keys_name = app.engine.session().track(keys).unwrap().name.clone();
        cmd(&mut app, "transport.play", json!({})).unwrap();
        until(&mut app, 200, |a| a.lifecycle.phase == TransportPhase::Playing);
        steps(&mut app, 3);
        let (_, latch) = punch(&mut app, true);
        if keys_plays {
            player(&app).inject_midi_capture(event(latch.output_frame + 10, keys, 60, true, false));
            player(&app).inject_midi_capture(event(latch.output_frame + 50, keys, 60, false, false));
        }
        steps(&mut app, 4);
        let from = app.engine.notices().mark();
        cmd(&mut app, "transport.stop", json!({})).unwrap();
        until(&mut app, 200, |a| a.lifecycle.phase == TransportPhase::Stopped);
        let report = app.pass_report.clone().unwrap_or_default();
        let mut named: Vec<String> =
            app.engine.notices().since(from).filter(|e| e.class.id == MIDI_PRESS_LOST.id).map(|e| e.subject.name().to_string()).collect();
        named.sort();
        let mut want = vec![keys_name, "Bass".to_string()];
        want.sort();
        assert_eq!(named, want, "Keys plays: {keys_plays}; report: {report}");
        assert_eq!(report.matches("may be missing").count(), 1, "Keys plays: {keys_plays}; said once: {report}");
    }
}
