//! ADR 0069 installment U1, punch out on the fly, through the attached host on the device-free
//! Player (on the helpers of `gates_tests.rs`): Record while recording ends the pass at the frame
//! the audio thread applied the record-off at, whatever the buffer size and however late its
//! receipt is collected; the take is placed while playback continues; commands arriving
//! meanwhile wait ("Finishing the take") and apply in order afterwards; two Records cancel each
//! other; tempo edits stay refused until the take is placed; a fault finalizes the pass.
use super::*;
use transit_model::TrackId;

fn note(frame: u64, track: TrackId, key: u8, on: bool) -> transit_playback::midi_capture::CapturedEvent {
    let message = if on {
        transit_mix::Message::NoteOn { key, velocity: 100, id: transit_mix::NoteId::NONE }
    } else {
        transit_mix::Message::NoteOff { key, velocity: 0, id: transit_mix::NoteId::NONE }
    };
    transit_playback::midi_capture::CapturedEvent { frame, track, channel: 0, message, approximate: false, lead: 0, unmapped: false }
}

/// One audio block of `frames` frames, then the host step; the invariants after it.
fn step_frames(app: &mut StudioApp, frames: usize) {
    player(app).step_device_free_frames(frames);
    let at = app.host_now;
    app.step_host(0.0, 0.0, at);
    invariants(app, "after a step");
}

/// Steps of `frames` until `done`. // timing: a stall bound on device-free blocks that only ends a
/// hung wait; success requires the named state.
fn until_frames(app: &mut StudioApp, frames: usize, limit: usize, done: impl Fn(&StudioApp) -> bool) {
    for _ in 0..limit {
        if done(app) {
            return;
        }
        step_frames(app, frames);
    }
    assert!(done(app), "not reached in {limit} steps: {:?} {}", app.lifecycle.phase, app.status);
}

fn ending(app: &StudioApp) -> bool {
    matches!(app.lifecycle.phase, TransportPhase::RecordEnding { .. })
}

/// Playing, then punched in on the fly at blocks of `frames`, with one note held from just after
/// the latch on the armed MIDI track: (app, track, the pass's latch, the test folder).
fn punched_in(frames: usize) -> (StudioApp, TrackId, transit_playback::record::start::Point, transit_test_support::TestDir) {
    let (mut app, dir) = armed();
    let t = app.engine.session().tracks[0].id;
    cmd(&mut app, "transport.play", json!({})).unwrap();
    until_frames(&mut app, frames, 200, |a| a.lifecycle.phase == TransportPhase::Playing);
    cmd(&mut app, "transport.record", json!({})).unwrap();
    until_frames(&mut app, frames, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    let latch = player(&app).midi_recording_latch().unwrap();
    player(&app).inject_midi_capture(note(latch.output_frame + 10, t, 60, true));
    for _ in 0..4 {
        step_frames(&mut app, frames);
    }
    (app, t, latch, dir)
}

/// The MIDI clips on `t`: (start, length, the notes' (pitch, start tick, length in ticks)).
fn midi_clips(app: &StudioApp, t: TrackId) -> Vec<(i64, i64, Vec<u8>)> {
    let track = app.engine.session().track(t).unwrap();
    track
        .clips()
        .iter()
        .filter_map(|c| match &c.content {
            transit_model::ClipContent::Midi { sequence } => Some((c.start, c.length, sequence.notes.iter().map(|n| n.pitch).collect())),
            _ => None,
        })
        .collect()
}

/// Section 1.5 and U1's test: the take's end equals the record-off's applied frame at buffer
/// sizes 32, 256 and 2048 when its receipt is collected three blocks late. The note still held
/// ends there, and a note stamped after the punch-out is not part of the take (the MIDI cut and
/// the audio cut use the one end; the audio cut is the engine's `punch_out_audio_tests.rs`).
#[test]
fn the_takes_end_is_the_record_offs_applied_frame_at_every_buffer_size() {
    for frames in [32usize, 256, 2048] {
        let (mut app, t, latch, _dir) = punched_in(frames);
        let rate = app.engine.session().sample_rate.hz();
        // The record-off applies before the next block renders, at the frame consumed to now.
        let want = player(&app).samples_since(latch, rate).unwrap();
        player(&app).hold_notices(true);
        cmd(&mut app, "transport.record", json!({})).unwrap();
        assert!(ending(&app), "{frames}: {:?}", app.lifecycle.phase);
        // Played after the punch-out (as the device stamps it): not captured into the take.
        player(&app).inject_midi_capture(note(latch.output_frame + want as u64 + 1, t, 64, true));
        for _ in 0..3 {
            step_frames(&mut app, frames);
        }
        assert!(ending(&app), "{frames}: waits for the record-off's receipt");
        assert!(player(&app).is_playing(), "{frames}: playback continues");
        player(&app).hold_notices(false);
        step_frames(&mut app, frames);
        assert_eq!(app.lifecycle.phase, TransportPhase::Playing, "{frames}: placed, playing on");
        assert_eq!(midi_clips(&app, t), vec![(latch.position.sample, want, vec![60])], "{frames}: the take ends at the applied frame");
        assert!(!app.take_resources() && !app.record_engaged(), "{frames}: nothing of the pass is left");
    }
}

/// Section 1.5: a record-off receipt naming another pass's ticket never sets this pass's end.
#[test]
fn a_receipt_naming_another_passs_ticket_never_sets_its_end() {
    let (mut app, _t, latch, _dir) = punched_in(512);
    let (mut control, _publisher) = transit_playback::record::start::pair(transit_mix::EngineEpoch(77));
    let other = control.prepare().unwrap().ticket();
    let mine = app.admission.pass_reader.as_ref().unwrap().ticket();
    assert_ne!(other, mine);
    app.note_record_off_applied(other, latch.output_frame + 1_000);
    assert_eq!(app.admission.pass_end, None, "another pass's receipt");
    app.note_record_off_applied(mine, latch.output_frame + 1_000);
    assert_eq!(app.admission.pass_end, Some(1_000), "this pass's receipt");
}

/// Section 9.5: PlayExact and a ruler click arriving while the take finishes wait, the status line
/// says so with the count, and they apply in order once the take is placed, each through the
/// ordinary cells in the phase the one before it left: the start from 96,000 (StartPending, its
/// retained position 96,000), then the click in StartPending (ADR 0062's C8 there: the cursor and
/// the retained position move to it, the start already submitted plays on). In the reverse order
/// the retained position would end at 96,000.
#[test]
fn play_exact_and_a_ruler_click_while_the_take_finishes_apply_in_order_after_placement() {
    let (mut app, _t, _latch, _dir) = punched_in(512);
    player(&app).hold_notices(true);
    cmd(&mut app, "transport.record", json!({})).unwrap();
    assert!(ending(&app));
    assert_eq!(cmd(&mut app, "transport.play", json!({"from": 96_000})).unwrap()["transport"], "deferred");
    // The state text; the line shows it under any note written earlier in the pass (ADR 0062
    // section 12, rule 1: here the device-free Player's "No audio input" note of the punch-in).
    assert_eq!(app.state_text_now(), Some("Finishing the take"));
    assert_eq!(app.status.state(), Some("Finishing the take"));
    app.click_ruler(480_000);
    assert_eq!(app.lifecycle.deferred.len(), 2);
    assert_eq!(app.state_text_now(), Some("Finishing the take: 2 commands waiting"));
    assert_eq!(app.status.state(), Some("Finishing the take: 2 commands waiting"));
    player(&app).hold_notices(false);
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Playing && a.lifecycle.deferred.is_empty() && a.lifecycle.requests.idle());
    assert_eq!((app.retained(), app.cursor()), (480_000, 480_000), "the click applied after the start");
    let at = player(&app).position();
    assert!((96_000..96_000 + 40 * 512).contains(&at), "playing from the PlayExact target: {at}");
}

/// Section 9.5: Record twice while the take finishes removes both ("Record cancelled"): playback
/// carries on and nothing records.
#[test]
fn two_records_while_the_take_finishes_cancel_each_other() {
    let (mut app, _t, _latch, _dir) = punched_in(512);
    player(&app).hold_notices(true);
    cmd(&mut app, "transport.record", json!({})).unwrap();
    assert_eq!(cmd(&mut app, "transport.record", json!({})).unwrap()["transport"], "deferred");
    cmd(&mut app, "transport.record", json!({})).unwrap();
    assert_eq!(app.status.shown(), crate::host::drive::RECORD_CANCELLED);
    assert!(app.lifecycle.deferred.is_empty());
    player(&app).hold_notices(false);
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Playing);
    steps(&mut app, 5);
    assert_eq!(app.lifecycle.phase, TransportPhase::Playing);
    assert!(!app.record_engaged() && !app.lifecycle.requests.tracked().record);
}

/// Section 9.3 (ADR 0066 section 1, rule 10): tempo edits stay refused from the punch-out until
/// the take is placed, then are accepted.
#[test]
fn tempo_edits_stay_refused_until_the_take_is_placed() {
    let (mut app, _t, _latch, _dir) = punched_in(512);
    player(&app).hold_notices(true);
    cmd(&mut app, "transport.record", json!({})).unwrap();
    assert!(ending(&app));
    assert!(!app.set_tempo_at(0, 90.0, None), "refused while the take finishes");
    assert_eq!(app.status.to_string(), transit_engine::tempo_lock::TEMPO_LOCKED_RECORDING);
    player(&app).hold_notices(false);
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Playing);
    assert!(app.set_tempo_at(0, 90.0, None), "accepted once placed");
}

/// Section 9.6: output trouble while the take finishes finalizes the pass: the take is placed,
/// nothing of it stays, the transport is Stopped. The device-free Player's runtime fault reaches
/// the host as output trouble (V1 in RE: STp!, deferred discarded), not as R13 (a fault proper:
/// covered by the RE column cell test); both finalize the pass.
#[test]
fn output_trouble_while_the_take_finishes_finalizes_the_pass() {
    let (mut app, t, _latch, _dir) = punched_in(512);
    player(&app).hold_notices(true);
    cmd(&mut app, "transport.record", json!({})).unwrap();
    assert!(ending(&app));
    player(&app).fault_runtime();
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Stopped);
    assert_eq!(midi_clips(&app, t).len(), 1, "the take is placed");
    assert!(!app.take_resources() && !app.record_engaged());
}
