//! ADR 0073 with the HEARD switch on (the test seam; it is off in every product build): a HEARD
//! MIDI take, a MIDI track with an external destination (rule 3.1's `Auto`), placed by the
//! arrival of each event less `D_L` (amendment 2026-12-12, Part 1.1: `Q(F − ℓ − F₀) − D_L`). A
//! 20 ms plug-in (960 samples at 48 kHz) sits on another track, so Main presents every beat 960
//! samples later than a session without it; a note played on the beat heard arrives 960 frames
//! later than the same note in the session without the plug-in, and its delivery stamp is the
//! ingress lookahead `ℓ` after its arrival. It must land where that one lands, exactly.
//!
//! The rig is the placement harness's scripted native ASIO driver (48 kHz, 256-frame blocks), as
//! `heard_placement_tests` drives it; the note is injected into the capture with production's
//! lookahead once the pass has latched.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use transit_audio_backend as ab;
use transit_model::TrackId;

/// The plug-in's delay: two compressors with 10 ms of lookahead at 48 kHz.
const A: u64 = 960;
/// Production's ingress lookahead (device frames).
const LEAD: u32 = 128;
/// Where the note is played, in samples after the latch as heard: tick 40 at 25 samples a tick.
const PLAYED: u64 = 1_000;

fn new_track(t: &mut T, kind: &str, name: &str) -> TrackId {
    TrackId(t.app.run("track.new", json!({"kind": kind, "name": name})).unwrap()["tracks"][0].as_u64().unwrap())
}

fn latent_inserts(t: &mut T, track: TrackId) {
    let s = t.app.engine.session_mut();
    s.edit.delay_compensation = true;
    let m = &mut s.track_mut(track).unwrap().mixer;
    for slot in m.inserts.iter_mut().take(2) {
        let mut ins = transit_model::Insert::new("compressor");
        ins.params.insert("lookahead".into(), 10.0);
        ins.params.insert("threshold".into(), 0.0);
        *slot = Some(ins);
    }
}

/// One MIDI-only pass on "Keys" (external destination) with the switch `apply`, the plug-in on
/// "Bed" when `latent`; the note arrives `PLAYED` plus the heard delay after the latch. Returns
/// the note's placed position less the latch's position (samples).
fn pass(tag: &str, latent: bool, apply: bool) -> i64 {
    let driver = scarlett_driver();
    let again = driver.clone();
    let mut t = asio_rig(&driver, move |session, cfg| transit_playback::Player::open_fake_native_asio(session, cfg, &again).unwrap());
    t.app.placement.test_apply = apply;
    let dir = transit_test_support::TestDir::new(&format!("heard-midi-placement-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    t.app.autosave_dir = Some(dir.join("Autosave"));
    let bed = new_track(&mut t, "audio", "Bed");
    if latent {
        latent_inserts(&mut t, bed);
    }
    let keys = new_track(&mut t, "midi", "Keys");
    t.app
        .run("midi.output", json!({"track": keys.0, "port": {"backend": "fake", "name": "Synth OUT", "ordinal": 0, "id": ""}, "channel": 1}))
        .unwrap();
    t.app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
    let mut block = 0u32;
    let mut pump = |t: &mut T| {
        std::thread::scope(|s| {
            s.spawn(|| {
                let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
                let data = [0.0f32; 512];
                assert!(driver.pump_capture(256, ab::Stamp::INVALID, format, &mut ab::fake::SliceSource { data: &data, channels: 2 }));
                let mut out = [0.0f32; 512];
                driver.pump_render(256, ab::Stamp::INVALID, &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
            })
            .join()
            .unwrap();
        });
        block += 1;
        t.frames(1);
    };
    for _ in 0..10 {
        pump(&mut t);
    }
    t.app.run("transport.record", json!({})).unwrap();
    // The note once the pass latched (waited for itself, pumping the device).
    let mut latch = None;
    transit_rt::testing::stall::until("the MIDI pass latches", || {
        pump(&mut t);
        latch = t.app.player.as_ref().unwrap().midi_recording_latch();
        latch.is_some()
    });
    let latch = latch.unwrap();
    let heard = if latent { A } else { 0 };
    let arrival = latch.output_frame + PLAYED + heard;
    for (frame, message) in [
        (arrival, transit_mix::Message::NoteOn { key: 60, velocity: 100, id: transit_mix::NoteId::NONE }),
        (arrival + 500, transit_mix::Message::NoteOff { key: 60, velocity: 0, id: transit_mix::NoteId::NONE }),
    ] {
        let ev = transit_playback::midi_capture::CapturedEvent {
            frame: frame + u64::from(LEAD),
            track: keys,
            channel: 0,
            message,
            approximate: false,
            lead: LEAD,
            unmapped: false,
            press: false,
            ticket: 0,
        };
        t.app.player.as_ref().unwrap().inject_midi_capture(ev);
    }
    for _ in 0..30 {
        pump(&mut t);
    }
    if apply {
        // The heard delay reaches the host once the audio thread published it: waited for itself.
        transit_rt::testing::stall::until("the heard delay is known on the host", || {
            pump(&mut t);
            t.app.pass_heard_delay().is_some()
        });
        // The journal a crash would leave now carries Keys' shift (in its header, or in the latched
        // line after a header written before `D_L` was known: rule 3.12) and places it by arrival.
        transit_rt::testing::stall::until("the journal carries Keys' shift", || {
            pump(&mut t);
            let path = t.app.midi_journal.as_ref().unwrap().path().to_path_buf();
            match transit_engine::midi_journal::read_journal(&path) {
                transit_engine::midi_journal::Reading::Complete(j) => {
                    j.header.pending.is_empty() && !j.header.shifts.is_empty() && j.header.arrival == vec![keys]
                }
                _ => false,
            }
        });
        let path = t.app.midi_journal.as_ref().unwrap().path().to_path_buf();
        let transit_engine::midi_journal::Reading::Complete(j) = transit_engine::midi_journal::read_journal(&path) else { panic!("{tag}") };
        let want = vec![transit_engine::take_placement::TrackShift { track: keys, shift: if latent { i64::try_from(A).unwrap() } else { 0 } }];
        assert_eq!(j.header.shifts, want, "the journal's shift for Keys: {tag}");
    }
    t.app.run("transport.stop", json!({})).unwrap();
    for _ in 0..15 {
        pump(&mut t);
    }
    let s = t.app.engine.session();
    let rate = s.sample_rate;
    let clips: Vec<_> = s.track(keys).unwrap().playlists.iter().flat_map(|p| p.clips.iter()).collect();
    assert_eq!(clips.len(), 1, "one take on Keys: {tag}");
    let c = clips[0];
    let transit_model::ClipContent::Midi { sequence } = &c.content else { panic!("a MIDI take: {tag}") };
    assert_eq!(sequence.notes.len(), 1, "the note: {tag}");
    let clip_ticks = s.tempo.samples_f_to_ticks_f(c.start as f64, rate);
    let at = s.tempo.ticks_f_to_samples_f(clip_ticks + sequence.notes[0].start as f64, rate).round() as i64;
    at - latch.position.sample
}

/// The note played on the beat heard with a 20 ms plug-in on another track lands where the same
/// note lands without the plug-in, exactly, and on the beat it was played to (`PLAYED`). Control
/// (the switch off: shift 0 and the delivery stamp, main's placement): late by `A + ℓ` = 1,088
/// samples, 1,100 on the 25-sample tick grid.
#[test]
fn a_heard_midi_note_played_to_the_presented_beat_lands_on_it() {
    let dry = pass("dry", false, true);
    let heard = pass("heard", true, true);
    let control = pass("heard-off", true, false);
    assert_eq!(dry, PLAYED as i64, "without the plug-in, on the beat played (arrival, not delivery)");
    assert_eq!(heard, dry, "on the beat heard ({} late)", heard - dry);
    assert_eq!(control - dry, 1_100, "control: the shift forced to zero and the delivery stamp land it A + lookahead late");
}
