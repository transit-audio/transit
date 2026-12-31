//! ADR 0073 with the HEARD switch on (the test seam; it is off in every product build): a HEARD
//! MIDI take (a MIDI track with an external destination) punched in on the fly with a MAPPED press
//! (rule 3.13): the press's host time is mapped to an output frame by a validated device clock, so
//! the press lead is walked back through the transport history by the track's own shift `D_L`
//! (`walk_shifted_press`), not placed linearly from the earliest pressed event.
//!
//! The rig is the scripted native ASIO driver (48 kHz, 256-frame blocks) on the stepped host clock
//! of `external_return_placement_tests` (stamps presenting the output 2 ms after each callback, the
//! input captured 1 ms before it), with `heard_midi_placement_tests`' fake external port on "Keys"
//! and a 20 ms plug-in on "Bed" (`D_L` = 960). The pressed note is injected once the pass latched,
//! between the press's mapped output frame and the latch.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use transit_audio_backend as ab;
use transit_model::TrackId;

/// The plug-in's delay: two compressors with 10 ms of lookahead at 48 kHz.
const A: i64 = 960;
const T0: u64 = 1_000_000_000;
/// The pressed note, in output frames after the press's mapped output frame (inside the lead).
const AFTER_PRESS: u64 = 40;

fn block_ns(block: u32) -> i64 {
    i64::from(block) * 256 * 1_000_000_000 / 48_000
}

/// The validated rig's stamps: output presented 2 ms after the callback, input captured 1 ms before.
fn stamp(block: u32, output: bool) -> ab::Stamp {
    let callback = block_ns(block);
    let frame = if output { callback + 2_000_000 } else { callback - 1_000_000 };
    ab::Stamp {
        host_callback_ns: T0 + u64::try_from(callback).unwrap_or(0),
        backend_callback_ns: callback,
        backend_frame_ns: frame,
        quality: ab::Quality::BackendEstimate,
        offset_uncertainty_ns: None,
        discontinuity: false,
    }
}

fn new_track(t: &mut T, kind: &str, name: &str) -> TrackId {
    TrackId(t.app.run("track.new", json!({"kind": kind, "name": name})).unwrap()["tracks"][0].as_u64().unwrap())
}

fn note(frame: u64, track: TrackId, on: bool, press: bool) -> transit_playback::midi_capture::CapturedEvent {
    let message = if on {
        transit_mix::Message::NoteOn { key: 60, velocity: 100, id: transit_mix::NoteId::NONE }
    } else {
        transit_mix::Message::NoteOff { key: 60, velocity: 0, id: transit_mix::NoteId::NONE }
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

/// What one pass left: the clip on Keys (start, the note's absolute tick), where the press and the
/// pressed note sat on the timeline as played (samples, from the latch's position walked back by
/// their output frames), and the heard delay the host read.
struct Pressed {
    clip_start: i64,
    note_tick: i64,
    press_at: i64,
    note_at: i64,
    lead: u64,
    heard: Option<u64>,
    tick: Box<dyn Fn(i64) -> i64>,
}

/// One pass: playing from 0, then Record pressed on the fly; the switch `apply`.
fn pass(tag: &str, apply: bool) -> Pressed {
    let host = transit_playback::device_clock::stepped::HostClock::new(T0);
    let _installed = transit_playback::device_clock::stepped::install(&host);
    let driver = scarlett_driver();
    let again = driver.clone();
    let mut t = asio_rig(&driver, move |session, cfg| transit_playback::Player::open_fake_native_asio(session, cfg, &again).unwrap());
    t.app.placement.test_apply = Some(apply);
    let dir = transit_test_support::TestDir::new(&format!("heard-midi-press-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    t.app.autosave_dir = Some(dir.join("Autosave"));
    let bed = new_track(&mut t, "audio", "Bed");
    {
        let s = t.app.engine.session_mut();
        s.edit.delay_compensation = true;
        let m = &mut s.track_mut(bed).unwrap().mixer;
        for slot in m.inserts.iter_mut().take(2) {
            let mut ins = transit_model::Insert::new("compressor");
            ins.params.insert("lookahead".into(), 10.0);
            ins.params.insert("threshold".into(), 0.0);
            *slot = Some(ins);
        }
    }
    let keys = new_track(&mut t, "midi", "Keys");
    t.app
        .run("midi.output", json!({"track": keys.0, "port": {"backend": "fake", "name": "Synth OUT", "ordinal": 0, "id": ""}, "channel": 1}))
        .unwrap();
    t.app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
    let mut block = 0u32;
    let mut pump = |t: &mut T| {
        host.set(T0 + u64::try_from(block_ns(block)).unwrap_or(0) + 1_000_000);
        std::thread::scope(|s| {
            s.spawn(|| {
                transit_playback::Player::present_device_free_by_frame(Some(T0 + 2_000_000));
                let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
                let data = [0.0f32; 512];
                assert!(driver.pump_capture(256, stamp(block, false), format, &mut ab::fake::SliceSource { data: &data, channels: 2 }));
                let mut out = [0.0f32; 512];
                driver.pump_render(256, stamp(block, true), &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
            })
            .join()
            .unwrap();
        });
        block += 1;
        if block >= 24 {
            let frames = u64::from(block) * 256;
            let player = t.app.player.as_ref();
            transit_rt::testing::stall::until("the validated device clock observes the block just pumped", || {
                player.and_then(transit_playback::Player::clock_report).and_then(|r| r.map).is_some_and(|m| *m.frame_range().end() >= frames + 4_800)
            });
        }
        t.frames(1);
    };
    for _ in 0..24 {
        pump(&mut t);
    }
    t.app.run("transport.play", json!({"from": 0})).unwrap();
    for _ in 0..8 {
        pump(&mut t);
    }
    t.app.run("transport.record", json!({})).unwrap();
    let mut latch = None;
    transit_rt::testing::stall::until("the MIDI pass latches", || {
        pump(&mut t);
        latch = t.app.player.as_ref().unwrap().midi_recording_latch();
        latch.is_some()
    });
    let latch = latch.unwrap();
    let reader = t.app.player.as_ref().unwrap().midi_recording_reader().unwrap();
    let press_output = reader.press_history().unwrap().press_output.unwrap_or_else(|| panic!("{tag}: the press is mapped by the output clock"));
    let lead = latch.output_frame - press_output;
    assert!(lead > AFTER_PRESS, "{tag}: the press lead {lead} holds the pressed note");
    let pressed = press_output + AFTER_PRESS;
    t.app.player.as_ref().unwrap().inject_midi_capture(note(pressed, keys, true, true));
    t.app.player.as_ref().unwrap().inject_midi_capture(note(latch.output_frame + 2_000, keys, false, false));
    let rate = t.app.engine.session().sample_rate.hz();
    transit_rt::testing::stall::until("past the note and, switch on, the heard delay on the host", || {
        pump(&mut t);
        t.app.player.as_ref().unwrap().samples_since(latch, rate).is_some_and(|s| s > 4_000) && (!apply || t.app.pass_heard_delay().is_some())
    });
    let heard = t.app.pass_heard_delay().map(|d| d.latency);
    t.app.run("transport.stop", json!({})).unwrap();
    for _ in 0..15 {
        pump(&mut t);
    }
    let s = t.app.engine.session();
    let sr = s.sample_rate;
    let clips: Vec<_> = s.track(keys).unwrap().playlists.iter().flat_map(|p| p.clips.iter()).collect();
    assert_eq!(clips.len(), 1, "one take on Keys: {tag}");
    let c = clips[0];
    let transit_model::ClipContent::Midi { sequence } = &c.content else { panic!("a MIDI take: {tag}") };
    assert_eq!(sequence.notes.len(), 1, "the pressed note: {tag}");
    let at = latch.position.sample;
    let tempo = s.tempo.clone();
    Pressed {
        clip_start: c.start,
        note_tick: s.tempo.samples_to_ticks(c.start, sr) + sequence.notes[0].start,
        press_at: at - i64::try_from(lead).unwrap(),
        note_at: at - i64::try_from(latch.output_frame - pressed).unwrap(),
        lead,
        heard,
        tick: Box::new(move |samples| tempo.samples_to_ticks(samples, sr)),
    }
}

/// Rule 3.13 with a mapped press (switch on): the HEARD take starts at the press's position as
/// played less `D_L` (the mapped walk; the linear fallback would start it at the pressed note,
/// 40 frames later) and its pressed note lies at its position as played less `D_L`. Control (the
/// switch off: shift 0): the clip and the note 960 late, measured.
#[test]
fn a_heard_midi_punch_with_a_mapped_press_walks_its_lead_back_by_its_shift() {
    let on = pass("mapped-on", true);
    assert_eq!(on.heard, Some(960), "D_L is the 20 ms plug-in's delay");
    assert_eq!(on.clip_start, on.press_at - A, "the take starts at the mapped press less D_L (lead {})", on.lead);
    assert_eq!(on.note_tick, (on.tick)(on.note_at - A), "the pressed note on its position as heard");
    let off = pass("mapped-off", false);
    assert_eq!(off.clip_start - (off.press_at - A), A, "control: the clip 960 late");
    assert_eq!(off.note_tick, (off.tick)(off.note_at), "control: the note where captured, 960 late");
}
