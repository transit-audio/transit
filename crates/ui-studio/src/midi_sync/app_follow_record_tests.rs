#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Recording while following (S7; rig builds; elsewhere these tests say so and check nothing),
//! through the real host frame loop beside the real callback: a MIDI track armed, the drum machine
//! followed under Transport and Clock (the master owns transport), its Clock at 120 BPM against the
//! 120 BPM session (a Clock is 1,000 saved samples).
use super::app_follow_recovery_tests::run_loop;
use super::app_follow_rig_tests::{frame_loop, rig_build};
use super::app_follow_tests::{START, STOP};
use super::app_sync_tests::{Rig, port_json_of};
use crate::host::lifecycle::TransportPhase;
use serde_json::json;
use transit_midi_io::PortKey;
use transit_midi_io::fake::Fake;

/// The rig: one armed MIDI track, the count-in on (so a test sees it is not requested), the drum
/// machine followed and its port open.
fn follow_recording(name: &str) -> (Rig, PortKey) {
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let mut r = Rig::new(fake, name);
    r.until("the input is enumerated", |r| r.app.sync_world().inputs.iter().any(|p| p.name == "Drum"));
    let t = r.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
    r.run("mix.record_arm", json!({"tracks": [t], "value": true})).unwrap();
    r.app.ui.count_in = true;
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport_and_clock"})).unwrap();
    r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    (r, drum)
}

/// What the host and the callback showed before Clock `n`: (Clock, playing, the phase is
/// Recording, the phase waits for its start (WaitingForClock), the state text, the pass's latch
/// position in saved samples).
type Seen = (u64, bool, bool, bool, Option<&'static str>, Option<i64>);

fn seen_now(n: u64, r: &Rig) -> Seen {
    (
        n,
        r.app.is_playing(),
        matches!(r.app.lifecycle.phase, TransportPhase::Recording { .. }),
        matches!(r.app.lifecycle.phase, TransportPhase::WaitingForClock { .. }),
        r.app.status.state(),
        r.app.player.as_ref().unwrap().midi_recording_latch().map(|p| p.position.sample),
    )
}

fn span(seen: &[Seen], from: u64, to: u64, what: &str, ok: &dyn Fn(&Seen) -> bool) {
    let bad: Vec<_> = seen.iter().filter(|s| (from..to).contains(&s.0) && !ok(s)).collect();
    assert!(seen.iter().any(|s| (from..to).contains(&s.0)), "{what}: no step in Clocks {from}..{to}");
    assert!(bad.is_empty(), "{what} in Clocks {from}..{to}: (Clock, playing, recording, waiting, state, latch) {:?}", &bad[..bad.len().min(6)]);
}

/// B4: Record in transit while it follows a stopped drum machine does not start transit (the master
/// owns the transport): the pass waits visibly ("Waiting for external start", Record pending, no
/// count-in) and the device's Start begins playback and the recording together, latched at the
/// followed start (the session's top). A local Stop then ends it.
#[test]
fn record_from_stopped_while_following_waits_for_the_devices_start_and_latches_with_it() {
    if !rig_build() {
        return;
    }
    let (mut r, drum) = follow_recording("rig-follow-record-wait");
    let mut seen: Vec<Seen> = Vec::new();
    let port = drum.clone();
    run_loop(&mut r, 900, &|| port.clone(), &|_| true, &mut |n, r| {
        seen.push(seen_now(n, r));
        match n {
            50 => {
                r.run("transport.record", json!({})).unwrap();
                Vec::new()
            }
            150 => vec![START],
            320 => {
                r.run("transport.stop", json!({})).unwrap();
                Vec::new()
            }
            _ => Vec::new(),
        }
    });
    assert!(seen.last().unwrap().0 > 380, "the loop reached Clock {}", seen.last().unwrap().0);
    span(&seen, 55, 150, "Record while following a stopped device waits for its Start", &|s| {
        !s.1 && s.3 && s.4 == Some("Waiting for external start") && s.5.is_none()
    });
    assert!(seen.iter().all(|s| s.4 != Some("Count-in")), "a count-in was requested while following");
    span(&seen, 156, 320, "the device's Start began playback and the recording together", &|s| s.1 && s.2);
    let latch = seen.iter().find(|s| s.0 == 200).and_then(|s| s.5).expect("no latch");
    assert!((0..2_000).contains(&latch), "the pass latched at {latch}, not at the followed start (the top)");
    span(&seen, 326, 380, "the local Stop ended it", &|s| !s.1 && !s.2 && !s.3);
}

/// B1: a punch on the fly while following plays latches on the followed timeline. The drum machine
/// at 150 BPM against the 120 BPM session: transit plays the master's bars (a Clock is 1,000 saved
/// samples), so Record pressed at the master's Clock 250 latches where the master is then, near
/// (250 - 25) x 1,000 saved samples, not where the elapsed time at one saved sample per frame
/// would put it (four fifths of that).
#[test]
fn a_punch_while_following_latches_at_the_followed_position() {
    if !rig_build() {
        return;
    }
    let (mut r, drum) = follow_recording("rig-follow-record-punch");
    let mut seen: Vec<Seen> = Vec::new();
    let master = drum.clone();
    frame_loop(&mut r, &drum, 900, 150.0, &mut |n, r| {
        seen.push(seen_now(n, r));
        match n {
            24 => vec![(master.clone(), -1_000_000, START)],
            250 => {
                r.run("transport.record", json!({})).unwrap();
                Vec::new()
            }
            _ => Vec::new(),
        }
    });
    span(&seen, 30, 250, "the master's Start plays", &|s| s.1 && !s.2);
    span(&seen, 260, 400, "the punch records while following plays", &|s| s.1 && s.2);
    let latch = seen.iter().find(|s| s.0 == 300).and_then(|s| s.5).expect("no latch");
    let musical = (250 - 25) * 1_000;
    let elapsed = musical * 4 / 5;
    eprintln!("latched at {latch}; the master at {musical}; elapsed time would say {elapsed}");
    assert!((latch - musical).abs() < 4_800, "the punch latched at {latch}, the master was at {musical} (elapsed time: {elapsed})");
}

/// The master's Stop while the pass waits changes nothing (it waits on); a local Stop cancels the
/// wait and nothing is recorded: the device's next Start then starts playback alone.
#[test]
fn a_local_stop_cancels_a_record_waiting_for_the_devices_start() {
    if !rig_build() {
        return;
    }
    let (mut r, drum) = follow_recording("rig-follow-record-cancel");
    let mut seen: Vec<Seen> = Vec::new();
    let port = drum.clone();
    run_loop(&mut r, 700, &|| port.clone(), &|_| true, &mut |n, r| {
        seen.push(seen_now(n, r));
        match n {
            40 => {
                r.run("transport.record", json!({})).unwrap();
                Vec::new()
            }
            80 => vec![STOP],
            120 => {
                r.run("transport.stop", json!({})).unwrap();
                Vec::new()
            }
            200 => vec![START],
            _ => Vec::new(),
        }
    });
    span(&seen, 45, 120, "the pass waits, the master's Stop changing nothing", &|s| !s.1 && s.3 && s.5.is_none());
    span(&seen, 126, 200, "the local Stop cancelled the wait", &|s| !s.1 && !s.3 && s.4 != Some("Waiting for external start"));
    span(&seen, 206, 280, "the device's Start plays, recording nothing", &|s| s.1 && !s.2 && s.5.is_none());
}

/// The rig with a keyboard: one armed MIDI track, the drum machine `Drum` followed under Transport
/// and Clock, and `Keys`, a second input the musician plays (every input reaches the armed track).
fn follow_recording_with_keys(name: &str) -> (Rig, PortKey, PortKey, transit_model::TrackId) {
    follow_recording_with_keys_in(name, None)
}

/// [`follow_recording_with_keys`] with `block` output frames per callback (`None`: the rig's).
fn follow_recording_with_keys_in(name: &str, block: Option<u64>) -> (Rig, PortKey, PortKey, transit_model::TrackId) {
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let keys = fake.add_input("Keys");
    let mut r = match block {
        Some(block) => Rig::with_block(fake, name, block),
        None => Rig::new(fake, name),
    };
    r.until("the inputs are enumerated", |r| r.app.sync_world().inputs.len() >= 2);
    let t = r.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
    r.run("mix.record_arm", json!({"tracks": [t], "value": true})).unwrap();
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport_and_clock"})).unwrap();
    r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    r.until("every input is open", |r| r.app.player.as_ref().unwrap().midi_status().is_ok_and(|s| s.open_inputs == 2));
    (r, drum, keys, transit_model::TrackId(t))
}

/// How the master's part of a [`notes_loop`] ends: Clocks run on, they stop at Clock `n` (a cable
/// pulled: no Clock from `n` on), or the device's Stop at Clock `n` (its Clocks run on).
#[derive(Clone, Copy, PartialEq)]
enum Master {
    Runs,
    ClockStopsAt(u64),
    StopAt(u64),
}

/// The host frame loop beside the callback for `steps` steps with the master's Clock at `bpm` on
/// `drum`: its Start just before Clock 24 (so Clock `24 + n` is the master's position `n` Clocks
/// from the top), each `(clock, bytes)` of `keys_at` delivered on `keys` at the same host time as
/// that Clock, and `act(n, rig)` run when Clock `n` is due (transport commands). The trace: (Clocks
/// due, playing, recording, the latch's saved sample) after every step.
fn notes_loop(
    r: &mut Rig,
    (drum, keys): (&PortKey, &PortKey),
    (steps, bpm, master): (usize, f64, Master),
    keys_at: &[(u64, [u8; 3])],
    act: &mut dyn FnMut(u64, &mut Rig),
) -> Vec<Seen> {
    let period = 60e9 / (24.0 * bpm);
    let mut next = super::app_sync_tests::host(r.frames()) as f64;
    let mut clocks = 0u64;
    let mut seen = Vec::with_capacity(steps);
    for _ in 0..steps {
        let now = super::app_sync_tests::host(r.frames()) as f64;
        while next <= now {
            act(clocks, r);
            let drum_in = r.fake.input_port(drum).unwrap();
            if clocks == 24 {
                assert!(drum_in.deliver_at(0, next as u64 - 1_000_000, &[START]));
            }
            if master == Master::StopAt(clocks) {
                assert!(drum_in.deliver_at(0, next as u64 - 1_000_000, &[STOP]));
            }
            if !matches!(master, Master::ClockStopsAt(n) if clocks >= n) {
                assert!(drum_in.deliver_at(0, next as u64, &[0xf8]));
            }
            for (_, bytes) in keys_at.iter().filter(|(c, _)| *c == clocks) {
                assert!(r.fake.input_port(keys).unwrap().deliver_at(0, next as u64, bytes), "Keys is not open");
            }
            clocks += 1;
            next += period;
        }
        r.settle_ingress();
        r.step();
        seen.push(seen_now(clocks, r));
    }
    seen
}

/// The note-ons placed on track `t`: (pitch, the saved session sample of the note's start).
fn placed_starts(r: &Rig, t: transit_model::TrackId) -> Vec<(u8, i64)> {
    let s = r.app.engine.session_arc();
    let (tempo, sr) = (&s.tempo, s.sample_rate);
    let track = s.track(t).unwrap();
    let mut out: Vec<(u8, i64)> = track
        .clips()
        .iter()
        .filter_map(|c| match &c.content {
            transit_model::ClipContent::Midi { sequence } => {
                let base = tempo.samples_to_ticks(c.start, sr);
                Some(sequence.notes.iter().map(|n| (n.pitch, tempo.tick_to_samples(base + n.start, sr))).collect::<Vec<_>>())
            }
            _ => None,
        })
        .flatten()
        .collect();
    out.sort_by_key(|n| n.1);
    out
}

/// A Clock at the 120 BPM session in saved samples (48 kHz: a beat is 24,000).
const CLOCK_SAMPLES: i64 = 1_000;
/// The follow bound (Round 14: the follower's phase error is under 1 ms; 2 ms at 48 kHz) plus a
/// sample of rounding.
const NOTE_BOUND: i64 = 97;
/// A recorded event keeps the frame the instrument is given it at (ADR 0073 amendment A1, main's
/// rule): its arrival plus the ingress lookahead, 128 output frames, which while following at 150
/// against 120 BPM the followed timeline crosses at 1.25 saved samples a frame.
const LEAD_AT_150: i64 = 160;

/// B2: MIDI notes recorded while following land at the master's beats at a master tempo other than
/// the session's. The drum machine at 150 BPM against the 120 BPM session: a punch at the master's
/// Clock 100 (bar 1, beat 4 or so), then a note on each of the master's downbeats of bars 3 to 6
/// (Clocks 24 + 192, 288, 384, 480), each released 12 Clocks later; a local Stop at Clock 600.
/// Each note's placed start is the master's position at its Clock, `(clock - 24) x 1,000` saved
/// samples, plus the ingress lookahead at the followed rate ([`LEAD_AT_150`], as main places a
/// note: where the instrument was given it), within the follow bound; placed by elapsed time from
/// the latch (the defect) each note lands 0.8 beat early per bar after the latch (thousands of
/// samples).
#[test]
fn midi_notes_recorded_while_following_land_on_the_masters_beats() {
    if !rig_build() {
        return;
    }
    let (mut r, drum, keys, t) = follow_recording_with_keys("rig-follow-record-notes");
    let downbeats = [216u64, 312, 408, 504];
    let mut keys_at: Vec<(u64, [u8; 3])> = Vec::new();
    for (i, &c) in downbeats.iter().enumerate() {
        let key = 60 + i as u8;
        keys_at.push((c, [0x90, key, 100]));
        keys_at.push((c + 12, [0x80, key, 0]));
    }
    let seen = notes_loop(&mut r, (&drum, &keys), (1_400, 150.0, Master::Runs), &keys_at, &mut |n, r| match n {
        100 => {
            r.run("transport.record", json!({})).unwrap();
        }
        600 => {
            r.run("transport.stop", json!({})).unwrap();
        }
        _ => {}
    });
    span(&seen, 130, 600, "the punch records while following plays", &|s| s.1 && s.2);
    r.until("the take is placed", |r| !placed_starts(r, t).is_empty());
    let placed = placed_starts(&r, t);
    let expected: Vec<(u8, i64)> =
        downbeats.iter().enumerate().map(|(i, &c)| (60 + i as u8, (c as i64 - 24) * CLOCK_SAMPLES + LEAD_AT_150)).collect();
    eprintln!("placed {placed:?}; the master's beats {expected:?}");
    assert_eq!(placed.len(), expected.len(), "placed {placed:?}, expected {expected:?}");
    for (got, want) in placed.iter().zip(&expected) {
        assert!(
            got.0 == want.0 && (got.1 - want.1).abs() <= NOTE_BOUND,
            "note {} placed at {}, the master's beat is at {} (placed {placed:?})",
            want.0,
            got.1,
            want.1
        );
    }
}

/// The MIDI clips placed on track `t`: (start, end) in saved samples.
fn clip_spans(r: &Rig, t: transit_model::TrackId) -> Vec<(i64, i64)> {
    let s = r.app.engine.session_arc();
    s.track(t).unwrap().clips().iter().filter(|c| matches!(c.content, transit_model::ClipContent::Midi { .. })).map(|c| (c.start, c.end())).collect()
}

/// How far the MIDI clip's end and the live draw may be from where transit stopped or plays: a few
/// steps' frames at the followed rate (a step is one block; the host observes once per step).
const REACH_BOUND: i64 = 2_500;

/// B3, F4 and F5: a take recorded while following at 150 BPM against the 120 BPM session, ended by
/// the master (`master`, from Clock 400): a punch at Clock 100, notes on the downbeats of bars 3
/// and 4 (Clocks 216 and 312). While it records, the live draw reaches where the published playhead
/// is (B3). After the master ends it: transit stopped, the pass is finished (no recording, nothing
/// latched or waiting), the take is kept and placed (its notes on the master's beats) and the MIDI
/// clip ends where transit stopped (B3), not at the elapsed time from the latch.
fn a_take_ended_by_the_master(name: &str, master: Master) {
    let (mut r, drum, keys, t) = follow_recording_with_keys(name);
    let downbeats = [216u64, 312];
    let mut keys_at: Vec<(u64, [u8; 3])> = Vec::new();
    for (i, &c) in downbeats.iter().enumerate() {
        keys_at.push((c, [0x90, 60 + i as u8, 100]));
        keys_at.push((c + 12, [0x80, 60 + i as u8, 0]));
    }
    let mut live: Option<(i64, i64)> = None;
    let seen = notes_loop(&mut r, (&drum, &keys), (1_400, 150.0, master), &keys_at, &mut |n, r| match n {
        100 => {
            r.run("transport.record", json!({})).unwrap();
        }
        350 => live = r.app.midi_live.as_ref().map(|m| (m.end, r.app.player.as_ref().unwrap().position())),
        _ => {}
    });
    span(&seen, 130, 400, "the punch records while following plays", &|s| s.1 && s.2);
    span(&seen, 460, 600, "the master ended the take: stopped, the pass finished, nothing latched", &|s| !s.1 && !s.2 && !s.3 && s.5.is_none());
    let (drawn, playhead) = live.expect("no live draw while recording");
    eprintln!("live draw to {drawn}, the playhead at {playhead}");
    assert!((drawn - playhead).abs() <= REACH_BOUND, "the live draw reaches {drawn}, the followed playhead is at {playhead}");
    r.until("the take is placed", |r| !placed_starts(r, t).is_empty());
    let placed = placed_starts(&r, t);
    let expected: Vec<(u8, i64)> =
        downbeats.iter().enumerate().map(|(i, &c)| (60 + i as u8, (c as i64 - 24) * CLOCK_SAMPLES + LEAD_AT_150)).collect();
    assert_eq!(placed.len(), expected.len(), "the take is kept whole: placed {placed:?}, expected {expected:?}");
    for (got, want) in placed.iter().zip(&expected) {
        assert!(got.0 == want.0 && (got.1 - want.1).abs() <= NOTE_BOUND, "placed {placed:?}, the master's beats {expected:?}");
    }
    let stopped = r.app.player.as_ref().unwrap().position();
    let clips = clip_spans(&r, t);
    eprintln!("clips {clips:?}; transit stopped at {stopped}");
    assert_eq!(clips.len(), 1, "one MIDI clip: {clips:?}");
    assert!((clips[0].1 - stopped).abs() <= REACH_BOUND, "the MIDI clip ends at {}, transit stopped at {stopped}", clips[0].1);
}

/// F4: Clock Lost (no Clock from the master's Clock 400) ends the take cleanly.
#[test]
fn clock_lost_ends_a_take_recorded_while_following() {
    if !rig_build() {
        return;
    }
    a_take_ended_by_the_master("rig-follow-record-lost", Master::ClockStopsAt(400));
}

/// F5: the device's Stop (at the master's Clock 400) ends the take cleanly.
#[test]
fn the_devices_stop_ends_a_take_recorded_while_following() {
    if !rig_build() {
        return;
    }
    a_take_ended_by_the_master("rig-follow-record-device-stop", Master::StopAt(400));
}

/// A punch-out on the fly while following (the coordinator's ruling, Round 17): the MIDI's end,
/// and which notes belong to the take, are decided at the FOLLOWED position of the record-off
/// (where the published playhead is when Record is pressed again), not at the time elapsed since
/// the latch. The drum machine at `bpm` against the 120 BPM session: a punch at the master's Clock
/// 100, notes on the master's beats at Clocks 216, 312, 408 and 480 (each released 12 Clocks
/// later), Record pressed again at Clock 500, a local Stop at Clock 560. Every note is kept on its
/// beat (the ingress lookahead at the followed rate added, as [`LEAD_AT_150`] says) and the one
/// MIDI clip ends where the playhead was at the record-off.
fn a_punch_out_while_following(name: &str, bpm: f64, steps: usize) {
    let (mut r, drum, keys, t) = follow_recording_with_keys(name);
    let beats = [216u64, 312, 408, 480];
    let mut keys_at: Vec<(u64, [u8; 3])> = Vec::new();
    for (i, &c) in beats.iter().enumerate() {
        keys_at.push((c, [0x90, 60 + i as u8, 100]));
        keys_at.push((c + 12, [0x80, 60 + i as u8, 0]));
    }
    let mut out_at: Option<i64> = None;
    let seen = notes_loop(&mut r, (&drum, &keys), (steps, bpm, Master::Runs), &keys_at, &mut |n, r| match n {
        100 => {
            r.run("transport.record", json!({})).unwrap();
        }
        500 => {
            out_at = Some(r.app.player.as_ref().unwrap().position());
            r.run("transport.record", json!({})).unwrap();
        }
        560 => {
            r.run("transport.stop", json!({})).unwrap();
        }
        _ => {}
    });
    span(&seen, 130, 500, "the punch records while following plays", &|s| s.1 && s.2);
    span(&seen, 510, 560, "the punch-out ended the recording, playback goes on", &|s| s.1 && !s.2);
    r.until("the take is placed", |r| !placed_starts(r, t).is_empty());
    let lead = (128.0 * bpm / 120.0).round() as i64;
    let placed = placed_starts(&r, t);
    let expected: Vec<(u8, i64)> = beats.iter().enumerate().map(|(i, &c)| (60 + i as u8, (c as i64 - 24) * CLOCK_SAMPLES + lead)).collect();
    let out_at = out_at.expect("no punch-out");
    let clips = clip_spans(&r, t);
    eprintln!("punch-out at playhead {out_at}; placed {placed:?}; the master's beats {expected:?}; clips {clips:?}");
    assert_eq!(placed.len(), expected.len(), "no note played before the punch-out is dropped: placed {placed:?}, expected {expected:?}");
    for (got, want) in placed.iter().zip(&expected) {
        assert!(got.0 == want.0 && (got.1 - want.1).abs() <= NOTE_BOUND, "placed {placed:?}, the master's beats {expected:?}");
    }
    assert_eq!(clips.len(), 1, "one MIDI clip: {clips:?}");
    assert!((clips[0].1 - out_at).abs() <= REACH_BOUND, "the MIDI clip ends at {}, the playhead was at {out_at} at the punch-out", clips[0].1);
}

/// The master faster than the session (150 against 120): every note kept, the clip not cut short.
#[test]
fn a_punch_out_while_following_a_faster_master_keeps_every_note_and_ends_at_the_playhead() {
    if !rig_build() {
        return;
    }
    a_punch_out_while_following("rig-follow-punch-out-faster", 150.0, 1_400);
}

/// The master slower than the session (100 against 120): the clip does not run past the punch-out.
#[test]
fn a_punch_out_while_following_a_slower_master_ends_the_clip_at_the_playhead() {
    if !rig_build() {
        return;
    }
    a_punch_out_while_following("rig-follow-punch-out-slower", 100.0, 1_600);
}

/// Waits for the pass's report ("Recorded ...", notes or none): the take is finished either way,
/// so the caller asserts its notes directly.
fn take_reported(r: &mut Rig) {
    r.until("the take is reported", |r| r.app.status.to_string().starts_with("Recorded"));
}

/// B3: Record pressed while the followed device is stopped, then the device's Start, its first Clock
/// and a note on Keys all arriving before the next callback: the note is in the take (the callback
/// services MIDI before the followed start latches the held Record; the note's scheduled frame is
/// after the latch).
#[test]
fn a_note_arriving_with_the_devices_start_after_record_from_stopped_is_in_the_take() {
    if !rig_build() {
        return;
    }
    let (mut r, drum, keys, t) = follow_recording_with_keys("rig-follow-record-first-note");
    let keys_at = [(24u64, [0x90, 60, 100]), (36, [0x80, 60, 0])];
    let seen = notes_loop(&mut r, (&drum, &keys), (700, 120.0, Master::Runs), &keys_at, &mut |n, r| match n {
        10 => {
            r.run("transport.record", json!({})).unwrap();
        }
        150 => {
            r.run("transport.stop", json!({})).unwrap();
        }
        _ => {}
    });
    span(&seen, 30, 150, "the device's Start began playback and the recording together", &|s| s.1 && s.2);
    take_reported(&mut r);
    let placed = placed_starts(&r, t);
    eprintln!("placed {placed:?}; clips {:?}", clip_spans(&r, t));
    assert!(
        placed.len() == 1 && placed[0].0 == 60 && (0..=128 + NOTE_BOUND).contains(&placed[0].1),
        "the note played with the device's Start is not in the take at its start: placed {placed:?}"
    );
}

/// B2: Transport and Clock selected and the master unplugged (the source missing): Record from
/// stopped waits for the device's Start ("Waiting for external start", Record lit) and never starts
/// transit locally, as Play does. The device then comes back (the same port) and sends Start: the
/// recording starts with it, latched at the followed start, as in the normal Record-from-stopped
/// wait.
#[test]
fn record_while_the_followed_device_is_missing_waits_for_its_start() {
    if !rig_build() {
        return;
    }
    let (mut r, drum) = follow_recording("rig-follow-record-missing");
    r.fake.remove_input(&drum);
    r.until("the source is missing", |r| r.app.follow_view(&r.app.sync_world()).state == "missing");
    r.run("transport.record", json!({})).unwrap();
    let mut seen = Vec::new();
    for n in 0..200 {
        r.settle_ingress();
        r.step();
        seen.push(seen_now(n, &r));
    }
    span(&seen, 0, 200, "Record with the followed device missing waits for its Start", &|s| {
        !s.1 && !s.2 && s.3 && s.4 == Some("Waiting for external start") && s.5.is_none()
    });
    let back = r.fake.add_input_with_id(&drum.name, &drum.id);
    r.until("the device is back and followed", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    let mut seen = Vec::new();
    run_loop(&mut r, 400, &|| back.clone(), &|_| true, &mut |n, r| {
        seen.push(seen_now(n, r));
        if n == 24 { vec![START] } else { Vec::new() }
    });
    span(&seen, 0, 24, "the device back, Record still waits for its Start", &|s| !s.1 && s.3 && s.4 == Some("Waiting for external start"));
    span(&seen, 30, 300, "the device's Start began playback and the recording together", &|s| s.1 && s.2);
    let latch = seen.iter().find(|s| s.0 == 100).and_then(|s| s.5).expect("no latch");
    assert!((0..2_000).contains(&latch), "the pass latched at {latch}, not at the followed start (the top)");
}

/// Today's behavior, characterized (B2's question): Play with the followed device missing waits for
/// its Start ("Waiting for external start"), nothing submitted, transit stays stopped.
#[test]
fn play_while_the_followed_device_is_missing_waits_for_its_start() {
    if !rig_build() {
        return;
    }
    let (mut r, drum) = follow_recording("rig-follow-play-missing");
    r.fake.remove_input(&drum);
    r.until("the source is missing", |r| r.app.follow_view(&r.app.sync_world()).state == "missing");
    r.run("transport.play", json!({})).unwrap();
    let mut seen = Vec::new();
    for n in 0..200 {
        r.settle_ingress();
        r.step();
        seen.push(seen_now(n, &r));
    }
    span(&seen, 20, 200, "Play with the followed device missing waits for its Start", &|s| !s.1 && !s.2 && s.4 == Some("Waiting for external start"));
}

/// B4: a punch-out during a capped clock hold keeps a note played in the hold before the press. The
/// drum machine at 300 BPM against the 120 BPM session steps to 30 BPM (its next Clock 83 ms away):
/// the follower reaches its cap and holds; notes on Keys 40 and 55 ms after the last fast Clock (in
/// the hold), Record pressed again 70 ms after it and a third note at 75 ms (all before the next
/// Clock, so all at one held position): the two notes before the punch-out are in the take, the one
/// after it is not.
#[test]
fn a_punch_out_during_a_clock_hold_keeps_the_note_played_in_the_hold() {
    if !rig_build() {
        return;
    }
    let (mut r, drum, keys, t) = follow_recording_with_keys("rig-follow-record-hold");
    let (fast, slow) = (60e9 / (24.0 * 300.0), 60e9 / (24.0 * 30.0));
    let step_at = 300u64;
    let mut next = super::app_sync_tests::host(r.frames()) as f64;
    let mut clocks = 0u64;
    let mut last_fast = 0.0;
    let (mut noted, mut second, mut punched_out, mut after) = (false, false, false, false);
    let mut seen = Vec::new();
    for _ in 0..1_600 {
        let now = super::app_sync_tests::host(r.frames()) as f64;
        while next <= now {
            let drum_in = r.fake.input_port(&drum).unwrap();
            if clocks == 24 {
                assert!(drum_in.deliver_at(0, next as u64 - 1_000_000, &[START]));
            }
            assert!(drum_in.deliver_at(0, next as u64, &[0xf8]));
            if clocks == 100 {
                r.run("transport.record", json!({})).unwrap();
            }
            if clocks == step_at {
                last_fast = next;
            }
            next += if clocks >= step_at { slow } else { fast };
            clocks += 1;
        }
        if clocks == step_at + 1 && !noted && now >= last_fast + 40e6 {
            assert!(r.fake.input_port(&keys).unwrap().deliver_at(0, now as u64, &[0x90, 64, 100]));
            noted = true;
        }
        if clocks == step_at + 1 && noted && !second && now >= last_fast + 55e6 {
            assert!(r.fake.input_port(&keys).unwrap().deliver_at(0, now as u64, &[0x90, 65, 100]));
            second = true;
        }
        if clocks == step_at + 1 && noted && !punched_out && now >= last_fast + 70e6 {
            r.run("transport.record", json!({})).unwrap();
            punched_out = true;
        }
        if clocks == step_at + 1 && punched_out && !after && now >= last_fast + 75e6 {
            assert!(r.fake.input_port(&keys).unwrap().deliver_at(0, now as u64, &[0x90, 67, 100]));
            after = true;
        }
        if clocks == step_at + 6 {
            r.run("transport.stop", json!({})).unwrap();
        }
        r.settle_ingress();
        r.step();
        seen.push(seen_now(clocks, &r));
        if clocks > step_at + 8 {
            break;
        }
    }
    assert!(noted && second && punched_out && after, "the notes and the punch-out fell in the hold ({noted}, {second}, {punched_out}, {after})");
    span(&seen, 130, step_at, "the punch records while following plays", &|s| s.1 && s.2);
    take_reported(&mut r);
    let placed = placed_starts(&r, t);
    eprintln!("placed {placed:?}; clips {:?}", clip_spans(&r, t));
    let pitches: Vec<u8> = placed.iter().map(|n| n.0).collect();
    assert!(
        pitches.contains(&64) && pitches.contains(&65) && !pitches.contains(&67),
        "the take keeps the two notes played in the hold before the punch-out and not the one after it: placed {placed:?}"
    );
}

/// B4, the review's variation: 64-frame callbacks; the drum machine at 300 BPM against the 120 BPM
/// session steps to 30 BPM (its next Clock 83 ms away) and the follower holds at its cap. From the
/// last fast Clock a key (70, 71, ...) is played in every callback until the playhead stops (the
/// hold): the last of them is serviced in the callback that reaches the cap, its followed stamp
/// extrapolated by the ingress lookahead (128 frames, two callbacks) at the fast rate, past the held
/// position. Then note 64 40 ms after the last fast Clock (in the hold), Record pressed again at
/// 70 ms and note 67 at 75 ms (all before the next Clock). Every note played before the punch-out
/// is in the take (the pass stops capturing at the record-off); note 67 is not.
#[test]
fn a_punch_out_during_a_clock_hold_keeps_a_note_stamped_past_the_hold() {
    if !rig_build() {
        return;
    }
    let (mut r, drum, keys, t) = follow_recording_with_keys_in("rig-follow-record-hold-64", Some(64));
    let (fast, slow) = (60e9 / (24.0 * 300.0), 60e9 / (24.0 * 30.0));
    let step_at = 120u64;
    let mut next = super::app_sync_tests::host(r.frames()) as f64;
    let mut clocks = 0u64;
    let mut last_fast = 0.0;
    let (mut held, mut inside, mut punched_out, mut after) = (false, false, false, false);
    let mut played: Vec<u8> = Vec::new();
    let mut shown = None;
    let mut seen = Vec::new();
    for _ in 0..4_000 {
        let now = super::app_sync_tests::host(r.frames()) as f64;
        while next <= now {
            let drum_in = r.fake.input_port(&drum).unwrap();
            if clocks == 24 {
                assert!(drum_in.deliver_at(0, next as u64 - 1_000_000, &[START]));
            }
            assert!(drum_in.deliver_at(0, next as u64, &[0xf8]));
            if clocks == 40 {
                r.run("transport.record", json!({})).unwrap();
            }
            if clocks == step_at {
                last_fast = next;
            }
            next += if clocks >= step_at { slow } else { fast };
            clocks += 1;
        }
        let hold = clocks == step_at + 1;
        // One key per callback from the last fast Clock until the playhead holds.
        if hold && !held && played.len() < 40 {
            let key = 70 + played.len() as u8;
            assert!(r.fake.input_port(&keys).unwrap().deliver_at(0, now as u64, &[0x90, key, 100]));
            played.push(key);
        }
        if hold && !inside && now >= last_fast + 40e6 {
            assert!(r.fake.input_port(&keys).unwrap().deliver_at(0, now as u64, &[0x90, 64, 100]));
            inside = true;
        }
        if hold && inside && !punched_out && now >= last_fast + 70e6 {
            r.run("transport.record", json!({})).unwrap();
            punched_out = true;
        }
        if hold && punched_out && !after && now >= last_fast + 75e6 {
            assert!(r.fake.input_port(&keys).unwrap().deliver_at(0, now as u64, &[0x90, 67, 100]));
            after = true;
        }
        if clocks == step_at + 2 {
            r.run("transport.stop", json!({})).unwrap();
        }
        r.settle_ingress();
        r.step();
        seen.push(seen_now(clocks, &r));
        let position = r.app.player.as_ref().unwrap().position();
        if hold && !played.is_empty() && shown == Some(position) {
            held = true;
        }
        shown = Some(position);
        if clocks > step_at + 3 {
            break;
        }
    }
    assert!(held && inside && punched_out && after, "the keys and the punch-out fell in the hold ({held}, {inside}, {punched_out}, {after})");
    span(&seen, 60, step_at, "the punch records while following plays", &|s| s.1 && s.2);
    take_reported(&mut r);
    let placed = placed_starts(&r, t);
    eprintln!("played {played:?} before the hold; placed {placed:?}; clips {:?}", clip_spans(&r, t));
    let pitches: Vec<u8> = placed.iter().map(|n| n.0).collect();
    let missing: Vec<u8> = played.iter().chain([&64]).filter(|k| !pitches.contains(k)).copied().collect();
    assert!(
        missing.is_empty() && !pitches.contains(&67),
        "the take keeps every note played before the punch-out (missing {missing:?}) and not the one after it: placed {placed:?}"
    );
}

/// The drawn playhead while following a master at `bpm` against the 120 BPM session: a punch at the
/// master's Clock 100, a note on bar 3's downbeat (Clock 216), a local Stop at Clock 600. At Clocks
/// 300, 400 and 500 the playhead transit draws (`heard_position`, which the bar readout, the paging
/// and the commands at the playhead also read) is where the master is, `(clock - 24) x 1,000` saved
/// samples, the same as the published followed position and the recording clip's growing edge; read
/// from the unit-rate timeline instead it runs at 120 / `bpm` of that (at 150: 0.8, a bar behind
/// after five). After the Stop the one MIDI clip ends where transit stopped.
fn the_playhead_while_following(name: &str, bpm: f64) {
    let (mut r, drum, keys, t) = follow_recording_with_keys(name);
    let keys_at: Vec<(u64, [u8; 3])> = vec![(216, [0x90, 60, 100]), (228, [0x80, 60, 0])];
    let mut drawn: Vec<(u64, i64, i64, Option<i64>)> = Vec::new();
    let seen = notes_loop(&mut r, (&drum, &keys), (1_400, bpm, Master::Runs), &keys_at, &mut |n, r| match n {
        100 => {
            r.run("transport.record", json!({})).unwrap();
        }
        300 | 400 | 500 => {
            drawn.push((n, r.app.heard_position(), r.app.player.as_ref().unwrap().position(), r.app.midi_live.as_ref().map(|m| m.end)))
        }
        600 => {
            r.run("transport.stop", json!({})).unwrap();
        }
        _ => {}
    });
    span(&seen, 130, 600, "the punch records while following plays", &|s| s.1 && s.2);
    eprintln!("(Clock, drawn playhead, followed position, clip edge) {drawn:?}");
    assert_eq!(drawn.len(), 3, "{drawn:?}");
    for &(n, heard, followed, edge) in &drawn {
        let master = (n as i64 - 24) * CLOCK_SAMPLES;
        assert!((heard - master).abs() <= REACH_BOUND, "Clock {n}: the playhead is drawn at {heard}, the master is at {master} ({drawn:?})");
        assert!((heard - followed).abs() <= REACH_BOUND, "Clock {n}: the playhead is drawn at {heard}, the followed position is {followed}");
        let edge = edge.expect("no live draw while recording");
        assert!((heard - edge).abs() <= REACH_BOUND, "Clock {n}: the playhead is drawn at {heard}, the clip's edge at {edge}");
    }
    r.until("the take is placed", |r| !placed_starts(r, t).is_empty());
    let stopped = r.app.player.as_ref().unwrap().position();
    let clips = clip_spans(&r, t);
    eprintln!("clips {clips:?}; transit stopped at {stopped}");
    assert_eq!(clips.len(), 1, "one MIDI clip: {clips:?}");
    assert!((clips[0].1 - stopped).abs() <= REACH_BOUND, "the MIDI clip ends at {}, transit stopped at {stopped}", clips[0].1);
}

/// [`the_playhead_while_following`] with the master faster than the session.
#[test]
fn the_playhead_is_drawn_at_the_followed_position_with_a_faster_master() {
    if !rig_build() {
        return;
    }
    the_playhead_while_following("rig-follow-playhead-150", 150.0);
}

/// [`the_playhead_while_following`] with the master slower than the session.
#[test]
fn the_playhead_is_drawn_at_the_followed_position_with_a_slower_master() {
    if !rig_build() {
        return;
    }
    the_playhead_while_following("rig-follow-playhead-100", 100.0);
}
