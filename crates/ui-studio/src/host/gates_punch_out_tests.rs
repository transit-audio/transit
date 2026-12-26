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
    transit_playback::midi_capture::CapturedEvent {
        frame,
        track,
        channel: 0,
        message,
        approximate: false,
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: false,
        ticket: 0,
    }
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

/// #808 through the host's own planning (review L-1.4): a pass punched out on the fly ends at the
/// record-off's applied frame `F` (section 1.5). A MIDI clip already starting at `F`, which the
/// take leaves untouched, is a fixed boundary (ADR 0026 amendment 2026-12-13). The take's last
/// attack and controller, played before `F` and rounding onto `F`'s tick, play one tick early in
/// the placed take (the maintainer decided: "One tick early"), and the clip at `F` is untouched.
/// The placement reference is this base's: the capture offset from the latch, placed as is.
#[test]
fn a_last_event_before_a_punch_out_onto_a_following_clip_plays_one_tick_early() {
    let frames = 512;
    let (mut app, t, latch, _dir) = punched_in(frames);
    let (sr, tempo) = {
        let s = app.engine.session();
        (s.sample_rate, s.tempo.clone())
    };
    let l = latch.position.sample;
    // timing: a stall bound on device-free blocks; success requires a record-off frame whose tick
    // holds a sample before it (an event there rounds onto the frame's tick).
    let mut found = None;
    for _ in 0..50 {
        let want = player(&app).samples_since(latch, sr.hz()).unwrap();
        let tick = tempo.samples_to_ticks(l + want, sr);
        if let Some(o) = (want - 24..want).find(|o| tempo.samples_to_ticks(l + o, sr) == tick) {
            found = Some((want, o, tick));
            break;
        }
        step_frames(&mut app, frames);
    }
    let (want, o, tick) = found.expect("a record-off frame with a sample of its tick before it");
    let f = l + want;
    let next = {
        let s = app.engine.session_mut();
        let id = s.new_clip_id();
        let n = transit_midi::Note { pitch: 72, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 240 };
        let seq = transit_midi::Sequence { notes: vec![n].into(), ctrls: Vec::new() };
        assert!(transit_engine::edit::place_clip(s, t, transit_model::Clip::midi(id, "next", f, 48_000, seq)));
        id
    };
    let at = latch.output_frame + u64::try_from(o).unwrap();
    player(&app).inject_midi_capture(note(at, t, 64, true));
    let control = transit_mix::Message::Control { cc: 1, value: 77 };
    player(&app).inject_midi_capture(transit_playback::midi_capture::CapturedEvent {
        frame: at,
        track: t,
        channel: 0,
        message: control,
        approximate: false,
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: false,
        ticket: 0,
    });
    cmd(&mut app, "transport.record", json!({})).unwrap();
    until_frames(&mut app, frames, 400, |a| a.lifecycle.phase == TransportPhase::Playing && !a.take_resources());
    let track = app.engine.session().track(t).unwrap();
    let spans: Vec<(i64, i64)> = track.clips().iter().map(|c| (c.start, c.end())).collect();
    assert_eq!(spans, vec![(l, f), (f, f + 48_000)], "the take ends at the record-off frame; the clip there is untouched");
    assert!(track.clips().iter().any(|c| c.id == next));
    // What the track plays around the record-off frame, sent to an external port.
    let mut copy = app.engine.session().clone();
    copy.track_mut(t).unwrap().midi_output = transit_model::MidiOutput::External {
        port: transit_model::MidiOutPort::default(),
        channel: transit_model::MidiOutChannel::AsRecorded,
        offset_ms: 0.0,
    };
    let mut got = Vec::new();
    let mut pos = f - 4_096;
    while pos < f + 512 {
        transit_mix::external_midi_events(&copy, copy.track(t).unwrap(), pos, 512, false, |m| {
            got.push((pos + i64::try_from(m.offset).unwrap(), m.message().to_vec()));
        });
        pos += 512;
    }
    let early = tempo.tick_to_samples(tick - 1, sr);
    let ons: Vec<i64> = got.iter().filter(|(_, m)| m[0] & 0xF0 == 0x90 && m[1] == 64 && m[2] > 0).map(|g| g.0).collect();
    let ccs: Vec<i64> = got.iter().filter(|(_, m)| m[0] & 0xF0 == 0xB0 && m[1] == 1 && m[2] == 77).map(|g| g.0).collect();
    assert_eq!((ons, ccs), (vec![early], vec![early]), "the last attack and controller play one tick early: {got:?}");
}

/// #808, review N-A: a recorded MIDI event that no playable tick of its clip fits is kept in the
/// clip but not heard (ADR 0026 amendment 2026-12-13), and Stop says so on the status line, not
/// only in the log. Reachable through the host's own planning without a punch range only as a
/// punch-out on the fly onto a following clip, in a take shorter than a tick: the take is placed
/// as `[latch, F)`, the clip at `F` is untouched (a fixed edge), and an attack inside the take
/// rounds onto the take's first tick, which `F`'s grid excludes. Blocks of 8 frames make such a
/// take; the pre-roll is varied until the latch and `F` share a tick.
#[test]
fn a_recorded_event_no_tick_fits_is_said_on_the_status_line_at_stop() {
    let frames = 8;
    let mut said = None;
    // timing: a bound on device-free pre-roll blocks; success requires the sub-tick take below.
    for pre in 0..16 {
        let (mut app, dir) = armed();
        let t = app.engine.session().tracks[0].id;
        cmd(&mut app, "transport.play", json!({})).unwrap();
        until_frames(&mut app, frames, 4_000, |a| a.lifecycle.phase == TransportPhase::Playing);
        for _ in 0..pre {
            step_frames(&mut app, frames);
        }
        cmd(&mut app, "transport.record", json!({})).unwrap();
        until_frames(&mut app, frames, 4_000, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
        let latch = player(&app).midi_recording_latch().unwrap();
        let (sr, tempo) = {
            let s = app.engine.session();
            (s.sample_rate, s.tempo.clone())
        };
        let l = latch.position.sample;
        let want = player(&app).samples_since(latch, sr.hz()).unwrap();
        if want < 1 || tempo.samples_to_ticks(l, sr) != tempo.samples_to_ticks(l + want, sr) {
            continue;
        }
        let f = l + want;
        {
            let s = app.engine.session_mut();
            let id = s.new_clip_id();
            let n = transit_midi::Note { pitch: 72, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 240 };
            let seq = transit_midi::Sequence { notes: vec![n].into(), ctrls: Vec::new() };
            assert!(transit_engine::edit::place_clip(s, t, transit_model::Clip::midi(id, "next", f, 48_000, seq)));
        }
        player(&app).inject_midi_capture(note(latch.output_frame, t, 64, true));
        cmd(&mut app, "transport.record", json!({})).unwrap();
        until_frames(&mut app, frames, 4_000, |a| a.lifecycle.phase == TransportPhase::Playing && !a.take_resources());
        let spans: Vec<(i64, i64)> = app.engine.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.end())).collect();
        assert_eq!(spans, vec![(l, f), (f, f + 48_000)], "the take ends at the record-off frame; the clip there is untouched");
        said = Some(app.status.to_string());
        drop(dir);
        break;
    }
    let said = said.expect("a pre-roll after which the latch and the record-off frame share a tick");
    assert!(
        said.contains(
            "1 recorded MIDI event at a punch, loop or clip edge cannot play: no tick inside the clip fits it. It is kept in the clip; extend the clip to hear it."
        ),
        "the status line says what cannot play: {said}"
    );
}
