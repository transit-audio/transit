//! ADR 0073 with the HEARD switch on (the test seam; off in every product build): a HEARD MIDI
//! take (a MIDI track with an external destination) punched in and out on the fly while a 20 ms
//! plug-in on another track delays what Main presents (`D_L` = 960 at 48 kHz), through the
//! attached host on the device-free Player (on the helpers of `gates_tests.rs`).
//!
//! The punch-out on the fly is a transport boundary: capture ends at the frame the record-off was
//! applied at (ADR 0069 section 1.5), and under HEARD it is placed shifted by `D_L` alone, as Stop
//! is (amendment 2026-12-12, Part 1.4: "a note held at Stop ends at `stop − D_L`, and the pass
//! reach, a punch-out and the press position are shifted by `D_L` alone").
use super::*;
use transit_model::TrackId;

/// The plug-in's delay: two compressors with 10 ms of lookahead at 48 kHz.
const A: i64 = 960;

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

fn step_frames(app: &mut StudioApp, frames: usize) {
    player(app).step_device_free_frames(frames);
    let at = app.host_now;
    app.step_host(0.0, 0.0, at);
    invariants(app, "after a step");
}

/// Steps until `done`. // timing: a stall bound on device-free blocks that only ends a hung wait;
/// success requires the named state.
fn until_frames(app: &mut StudioApp, frames: usize, limit: usize, done: impl Fn(&mut StudioApp) -> bool) {
    for _ in 0..limit {
        if done(app) {
            return;
        }
        step_frames(app, frames);
    }
    assert!(done(app), "not reached in {limit} steps: {:?} {}", app.lifecycle.phase, app.status);
}

/// "Bed" with the 20 ms plug-in, "Keys" a MIDI track to an external port (HEARD under `Auto`),
/// armed; the switch `apply`.
pub(super) fn heard_rig(tag: &str, apply: bool) -> (StudioApp, TrackId, transit_test_support::TestDir) {
    let dir = transit_test_support::TestDir::new(&format!("heard-punch-{tag}"));
    let mut app = app();
    app.autosave_dir = Some(dir.join("Autosave"));
    app.placement.test_apply = Some(apply);
    let bed = TrackId(app.run("track.new", json!({"kind": "audio", "name": "Bed"})).unwrap()["tracks"][0].as_u64().unwrap());
    {
        let s = app.engine.session_mut();
        s.edit.delay_compensation = true;
        let m = &mut s.track_mut(bed).unwrap().mixer;
        for slot in m.inserts.iter_mut().take(2) {
            let mut ins = transit_model::Insert::new("compressor");
            ins.params.insert("lookahead".into(), 10.0);
            ins.params.insert("threshold".into(), 0.0);
            *slot = Some(ins);
        }
    }
    let keys = TrackId(app.run("track.new", json!({"kind": "midi", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("midi.output", json!({"track": keys.0, "port": {"backend": "fake", "name": "Synth OUT", "ordinal": 0, "id": ""}, "channel": 1})).unwrap();
    app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
    (app, keys, dir)
}

/// Playing, then punched in on the fly: (the pass's latch).
pub(super) fn punch_in(app: &mut StudioApp, frames: usize) -> transit_playback::record::start::Point {
    cmd(app, "transport.play", json!({})).unwrap();
    until_frames(app, frames, 400, |a| a.lifecycle.phase == TransportPhase::Playing);
    cmd(app, "transport.record", json!({})).unwrap();
    until_frames(app, frames, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    player(app).midi_recording_latch().unwrap()
}

/// MIDI clips: (start, length, each note's (pitch, its start as an absolute tick)).
pub(super) type Clips = Vec<(i64, i64, Vec<(u8, i64)>)>;

/// The MIDI clips on `t`.
pub(super) fn midi_clips(app: &StudioApp, t: TrackId) -> Clips {
    let s = app.engine.session();
    let rate = s.sample_rate;
    s.track(t)
        .unwrap()
        .clips()
        .iter()
        .filter_map(|c| match &c.content {
            transit_model::ClipContent::Midi { sequence } => {
                let base = s.tempo.samples_to_ticks(c.start, rate);
                Some((c.start, c.length, sequence.notes.iter().map(|n| (n.pitch, base + n.start)).collect()))
            }
            _ => None,
        })
        .collect()
}

/// One HEARD MIDI pass punched in and out on the fly with the switch `apply`: a note on at 2,000
/// samples after the latch, still held at the punch-out, and a note stamped just past the record-off
/// (not captured). Returns (latch position, the record-off's applied offset, the heard delay the
/// host read, the ticks of the note's position as heard (2,000 − 960) and as captured (2,000), the
/// clips on Keys).
fn punched_out(tag: &str, apply: bool) -> (i64, i64, Option<u64>, [i64; 2], Clips) {
    let frames = 256;
    let (mut app, keys, _dir) = heard_rig(tag, apply);
    let latch = punch_in(&mut app, frames);
    player(&app).inject_midi_capture(note(latch.output_frame + 2_000, keys, 60, true));
    let rate = app.engine.session().sample_rate.hz();
    // Past the note and the shift, and (switch on) until the host has read `D_L`: waited for itself.
    until_frames(&mut app, frames, 400, |a| {
        player(a).samples_since(latch, rate).is_some_and(|s| s > 4_000) && (!apply || a.pass_heard_delay().is_some())
    });
    let heard = app.pass_heard_delay().map(|d| d.latency);
    let want = player(&app).samples_since(latch, rate).unwrap();
    cmd(&mut app, "transport.record", json!({})).unwrap();
    player(&app).inject_midi_capture(note(latch.output_frame + want as u64 + 1, keys, 64, true));
    until_frames(&mut app, frames, 400, |a| a.lifecycle.phase == TransportPhase::Playing);
    let s = app.engine.session();
    let ticks = [2_000 - A, 2_000].map(|o| s.tempo.samples_to_ticks(latch.position.sample + o, s.sample_rate));
    (latch.position.sample, want, heard, ticks, midi_clips(&app, keys))
}

/// Part 1.4, absolute: the HEARD take punched out on the fly ends at the record-off's applied
/// position less `D_L` (latch + applied − 960), its held note closes there, and the note played at
/// 2,000 lies at latch + 2,000 − 960, as ticks of the session's tempo map. The note stamped after
/// the record-off is not the take's. Control (the switch off: shift 0): the end and the note 960
/// late, measured.
#[test]
fn a_heard_midi_take_punched_out_on_the_fly_ends_at_the_record_off_less_its_shift() {
    let (latch, applied, heard, [heard_at, _], clips) = punched_out("on", true);
    assert_eq!(heard, Some(A as u64), "D_L is the 20 ms plug-in's delay");
    assert_eq!(clips.len(), 1, "one take: {clips:?}");
    let (start, length, notes) = &clips[0];
    assert_eq!(start + length, latch + applied - A, "the take ends at the punch-out placed by D_L: {clips:?}");
    assert_eq!(notes, &vec![(60, heard_at)], "the held note, on its heard position; the late note left out");
    let (latch, applied, _, [heard_at, captured_at], control) = punched_out("off", false);
    assert_eq!(control.len(), 1, "one take: {control:?}");
    let (start, length, notes) = &control[0];
    assert_eq!(start + length - (latch + applied - A), A, "control: the end 960 late");
    assert_eq!(notes, &vec![(60, captured_at)], "control: the note where captured, {} ticks late", captured_at - heard_at);
}

/// Rule 3.13 with the coordinator's ruling 2 (2026-12-18): a punch in on the fly over "Keys"
/// (HEARD, `D_L` = 960) and "Pads" (a MIDI track with no external destination: unresolved, shift 0)
/// with the switch `apply`, a note pressed 100 frames before the latch on each. Returns (the latch
/// position, the press lead in frames, the clips on Keys, the clips on Pads, the tick of each
/// note's captured position less `shift`).
fn pressed(tag: &str, apply: bool) -> (i64, i64, Clips, Clips, impl Fn(i64) -> i64) {
    let frames = 256;
    let (mut app, keys, _dir) = heard_rig(tag, apply);
    let pads = TrackId(app.run("track.new", json!({"kind": "midi", "name": "Pads"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [pads.0], "value": true})).unwrap();
    let latch = punch_in(&mut app, frames);
    // The device-free Player has no output clock at the press: the lead runs linearly from the
    // earliest press event (the engine's fallback, per track, less each track's shift: S5-5).
    assert_eq!(player(&app).midi_recording_reader().unwrap().press_history().unwrap().press_output, None, "no output clock at the press");
    let lead = 100;
    for (t, key) in [(keys, 60), (pads, 62)] {
        player(&app)
            .inject_midi_capture(transit_playback::midi_capture::CapturedEvent { press: true, ..note(latch.output_frame - 100, t, key, true) });
        player(&app).inject_midi_capture(note(latch.output_frame + 2_000, t, key, false));
    }
    let rate = app.engine.session().sample_rate.hz();
    until_frames(&mut app, frames, 400, |a| {
        player(a).samples_since(latch, rate).is_some_and(|s| s > 4_000) && (!apply || a.pass_heard_delay().is_some())
    });
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until_frames(&mut app, frames, 400, |a| a.lifecycle.phase == TransportPhase::Stopped);
    let s = app.engine.session();
    let (tempo, sr, at) = (s.tempo.clone(), s.sample_rate, latch.position.sample);
    (at, lead, midi_clips(&app, keys), midi_clips(&app, pads), move |shift: i64| tempo.samples_to_ticks(at - 100 - shift, sr))
}

/// Item 3 (switch on): the HEARD track's press lead is placed by its own `D_L` (here the linear
/// fallback from the earliest press event, as the rig has no output clock at the press): its clip
/// starts at that event's position less 960 and its pressed note lies at its captured position less 960;
/// the other track's lead, in the same pass, by its own shift 0 (per-track pieces). Control (switch
/// off): Keys' clip and note 960 late, measured; Pads unchanged.
#[test]
fn a_heard_midi_punch_on_the_fly_walks_its_press_lead_back_by_its_own_shift() {
    let (at, lead, keys, pads, tick) = pressed("press-on", true);
    assert_eq!(keys.len(), 1, "one take on Keys: {keys:?}");
    assert_eq!(keys[0].0, at - lead - A, "Keys from the press, less D_L: {keys:?}");
    assert_eq!(keys[0].2, vec![(60, tick(A))], "the pressed note where it was played as heard");
    assert_eq!(pads.len(), 1, "one take on Pads: {pads:?}");
    assert_eq!(pads[0].0, at - lead, "Pads from the press, by its own shift 0: {pads:?}");
    assert_eq!(pads[0].2, vec![(62, tick(0))], "Pads' note where it was captured");
    let (at, lead, keys_off, pads_off, tick) = pressed("press-off", false);
    assert_eq!(keys_off[0].0 - (at - lead - A), A, "control: Keys' clip 960 late");
    assert_eq!(keys_off[0].2, vec![(60, tick(0))], "control: the note {} ticks late", tick(0) - tick(A));
    assert_eq!((pads_off[0].0, &pads_off[0].2), (at - lead, &vec![(62, tick(0))]), "control: Pads unchanged");
}
