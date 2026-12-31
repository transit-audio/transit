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

/// The journal's first line (its header as written, before any latched line joins it) and how many
/// latched lines follow it.
fn journal_on_disk(t: &T) -> (transit_engine::midi_journal::Header, usize) {
    let text = std::fs::read_to_string(t.app.midi_journal.as_ref().unwrap().path()).unwrap();
    let header = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    (header, text.lines().filter(|l| l.contains("\"latched\"")).count())
}

/// One MIDI-only pass on "Keys" (external destination) with the switch `apply`, the plug-in on
/// "Bed" when `latent`; the note arrives `PLAYED` plus the heard delay after the latch. With
/// `late`, `D_L` reaches the host only after the journal took both note events (the seam holds it
/// back), and a controller played after that is journaled with it known. Returns the note's placed
/// position less the latch's position (samples).
fn pass(tag: &str, latent: bool, apply: bool, late: bool) -> i64 {
    pass_as(tag, latent, apply, late, None)
}

/// [`pass`] with "Keys"' recording timing set to `placement` when given.
fn pass_as(tag: &str, latent: bool, apply: bool, late: bool, placement: Option<&str>) -> i64 {
    pass_to(tag, latent, apply, late, placement, false)
}

/// [`pass_as`]; with `internal`, "Keys" keeps its internal output (it sends to no external port and,
/// a MIDI track being no route source, reaches no instrument) instead of sending to an external port.
fn pass_to(tag: &str, latent: bool, apply: bool, late: bool, placement: Option<&str>, internal: bool) -> i64 {
    let driver = scarlett_driver();
    let again = driver.clone();
    let mut t = asio_rig(&driver, move |session, cfg| transit_playback::Player::open_fake_native_asio(session, cfg, &again).unwrap());
    t.app.placement.test_apply = Some(apply);
    t.app.placement.test_withhold_heard = late;
    let dir = transit_test_support::TestDir::new(&format!("heard-midi-placement-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    t.app.autosave_dir = Some(dir.join("Autosave"));
    let bed = new_track(&mut t, "audio", "Bed");
    if latent {
        latent_inserts(&mut t, bed);
    }
    let keys = new_track(&mut t, "midi", "Keys");
    if !internal {
        t.app
            .run("midi.output", json!({"track": keys.0, "port": {"backend": "fake", "name": "Synth OUT", "ordinal": 0, "id": ""}, "channel": 1}))
            .unwrap();
    }
    if let Some(value) = placement {
        t.app.run("mix.placement", json!({"track": keys.0, "value": value})).unwrap();
    }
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
            tempo_shift: 0,
            unmapped: false,
            press: false,
            ticket: 0,
        };
        t.app.player.as_ref().unwrap().inject_midi_capture(ev);
    }
    if late {
        // The journal took both notes while `D_L` was unknown on the host: its header names Keys
        // pending, with no shift for it, and no latched line follows yet (rule 3.12).
        let journaled = |t: &T, n: usize| t.app.midi_journal.as_ref().is_some_and(|j| j.consumed() >= n);
        transit_rt::testing::stall::until("the journal takes both notes", || {
            pump(&mut t);
            journaled(&t, 2)
        });
        let (header, lines) = journal_on_disk(&t);
        assert_eq!(header.pending, vec![keys], "{tag}: the header written before D_L names Keys pending");
        assert!(header.shifts.iter().all(|s| s.track != keys), "{tag}: no shift for Keys in that header: {:?}", header.shifts);
        assert_eq!(header.arrival, vec![keys], "{tag}");
        assert_eq!(lines, 0, "{tag}: no latched line before D_L");
        // D_L reaches the host; a controller played after it is journaled with it known.
        t.app.placement.test_withhold_heard = false;
        let ev = transit_playback::midi_capture::CapturedEvent {
            frame: arrival + 700 + u64::from(LEAD),
            track: keys,
            channel: 0,
            message: transit_mix::Message::Control { cc: 1, value: 64 },
            approximate: false,
            lead: LEAD,
            tempo_shift: 0,
            unmapped: false,
            press: false,
            ticket: 0,
        };
        t.app.player.as_ref().unwrap().inject_midi_capture(ev);
        transit_rt::testing::stall::until("the journal takes the controller played after D_L", || {
            pump(&mut t);
            journaled(&t, 3)
        });
        let (header, lines) = journal_on_disk(&t);
        assert_eq!(header.pending, vec![keys], "{tag}: the header is never rewritten");
        assert_eq!(lines, 1, "{tag}: one latched line once D_L is known");
    } else {
        for _ in 0..30 {
            pump(&mut t);
        }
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
                transit_engine::midi_journal::Reading::Complete(j) => j.header.pending.is_empty() && !j.header.shifts.is_empty(),
                _ => false,
            }
        });
        let path = t.app.midi_journal.as_ref().unwrap().path().to_path_buf();
        let transit_engine::midi_journal::Reading::Complete(j) = transit_engine::midi_journal::read_journal(&path) else { panic!("{tag}") };
        // Keys is HEARD unless its output is internal or it is set as monitored.
        let heard = !internal && placement != Some("monitored");
        let want =
            vec![transit_engine::take_placement::TrackShift { track: keys, shift: if latent && heard { i64::try_from(A).unwrap() } else { 0 } }];
        assert_eq!(j.header.shifts, want, "the journal's shift for Keys: {tag}");
        let arrival = if internal { Vec::new() } else { vec![keys] };
        assert_eq!(j.header.arrival, arrival, "the journal places Keys by arrival (recovery too) unless internal: {tag}");
        if internal {
            let outlook = t.app.placement_outlook(keys);
            assert_eq!(outlook, transit_engine::shifted_writing::ShiftedTake::default(), "known unshifted: automation writing allowed: {tag}");
        }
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
    let dry = pass("dry", false, true, false);
    let heard = pass("heard", true, true, false);
    let control = pass("heard-off", true, false, false);
    assert_eq!(dry, PLAYED as i64, "without the plug-in, on the beat played (arrival, not delivery)");
    assert_eq!(heard, dry, "on the beat heard ({} late)", heard - dry);
    assert_eq!(control - dry, 1_100, "control: the shift forced to zero and the delivery stamp land it A + lookahead late");
}

/// The host's pending path end to end (rule 3.12): `D_L` reaches the host after the journal's first
/// update, so the header is written with Keys `pending`; once `D_L` is known the host appends the
/// one latched line, the journal a crash would leave reads back with Keys' shift (960), and Stop
/// places the note on the beat heard as when `D_L` was known at once. Control: the host never
/// writes the latched line: no latched line on disk.
#[test]
fn a_heard_midi_journal_written_before_the_heard_delay_gets_its_latched_line() {
    let late = pass("heard-late", true, true, true);
    assert_eq!(late, PLAYED as i64, "on the beat heard with D_L late to the host");
}

/// A MIDI track sending to an external port set As monitored (ADR 0073 Part 1.1 and Part 2.8,
/// amended 2026-12-13) is echoed at once, so its notes are placed at their arrival, with
/// shift 0: the note played `PLAYED` after the latch lands there (tick 40), in the live take and in
/// the journal a crash would leave. Control (the delivery stamp, `ℓ` = 128 frames later): 1,128,
/// 1,125 on the 25-sample tick grid.
#[test]
fn a_monitored_external_midi_note_is_placed_at_its_arrival() {
    let monitored = pass_as("monitored-echo", false, true, false, Some("monitored"));
    assert_eq!(monitored, PLAYED as i64, "at its arrival, not its delivery stamp ({} late)", monitored - PLAYED as i64);
}

/// Rule 3.1 as amended 2026-12-18: "Keys" with its internal output resolves on `Auto` to MONITORED,
/// which changes where nothing lands: with the 20 ms plug-in on "Bed" its note is placed at its
/// delivery stamp with shift 0, exactly where main places it (the switch off) and where the same
/// track set As monitored places it: `PLAYED + A + ℓ` = 2,088 samples, 2,100 on the 25-sample tick
/// grid. Its journal says shift 0 and nothing placed by arrival, and the automation refusal's seam
/// answers it known unshifted.
#[test]
fn a_midi_track_with_an_internal_output_keeps_its_notes_at_their_delivery() {
    let auto = pass_to("internal-auto", true, true, false, None, true);
    let monitored = pass_to("internal-monitored", true, true, false, Some("monitored"), true);
    let main = pass_to("internal-off", true, false, false, None, true);
    assert_eq!(main, 2_100, "main's placement: the delivery stamp, shift 0");
    assert_eq!(auto, main, "on Auto: where main places it");
    assert_eq!(monitored, main, "set As monitored: the same");
}
