//! F10 (ADR 0012 G5), VST3 side: the fixture's events synth ("Fixture Events")
//! writes every event and parameter point it receives into its output, so these tests see the
//! channel, voice id, offset and order of each one as the plug-in does.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use transit_dsp::Plugin;
use transit_dsp::event::{Message, NoteId, PluginEvent};

mod common;
use common::fixture_dir;

/// The fixture's events synth, prepared for blocks of `block` frames.
fn synth(block: usize) -> Box<dyn Plugin> {
    let found = transit_vst3_host::scan_paths(&[fixture_dir().to_path_buf()]);
    let id = found.into_iter().find(|d| d.name == "Fixture Events").unwrap().id;
    let mut p = transit_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, block, 2);
    p
}

/// Runs one block and decodes the fixture's records: (code, offset, a, b).
fn records(p: &mut Box<dyn Plugin>, frames: usize) -> Vec<(u32, u32, u32, i64)> {
    let mut io = vec![vec![0.0f32; frames], vec![0.0f32; frames]];
    p.process(&mut io, frames);
    io[0].chunks(4).take_while(|r| r[0] != 0.0).map(|r| (r[0] as u32, r[1] as u32, r[2] as u32, r[3] as i64)).collect()
}

fn ev(channel: u8, note_id: i32, message: Message) -> PluginEvent {
    PluginEvent { channel, note_id, message }
}

/// The pedal's press and release are admitted in time order (press, then its release). Admitted
/// the other way round (the up at 32 first, then the press at 0), the up is a value change of a
/// pedal with no press, untied, and delivery discards it while the press it would lift is active
/// (ADR 0059, Decision 1, "Pedals"; the base delivered it, lifting a press the ledger still held).
#[test]
fn two_parameter_edges_per_block_reach_the_plug_in_in_order() {
    let mut p = synth(256);
    assert!(p.event(0, &ev(3, -1, Message::Control { cc: 64, value: 127 })));
    assert!(p.event(32, &ev(3, -1, Message::Control { cc: 64, value: 0 })));
    assert!(p.set_param_at(40, "5", 0.8));
    assert!(p.set_param_at(5, "5", 0.2));
    let r = records(&mut p, 256);
    let points = |id: u32| r.iter().filter(|x| x.0 == 4 && x.2 == id).map(|x| (x.1, x.3)).collect::<Vec<_>>();
    assert_eq!(points(103), vec![(0, 1_000_000), (32, 0)], "CC 64 on channel 4 drives its own channel's mapping: {r:?}");
    assert_eq!(points(5), vec![(5, 200_000), (40, 800_000)], "each set_param_at point, ascending");
    assert!(points(100).is_empty(), "channel 1's mapping is another parameter");
    let mut p = synth(256);
    assert!(p.event(32, &ev(3, -1, Message::Control { cc: 64, value: 0 })));
    assert!(p.event(0, &ev(3, -1, Message::Control { cc: 64, value: 127 })));
    let r = records(&mut p, 256);
    let points = |id: u32| r.iter().filter(|x| x.0 == 4 && x.2 == id).map(|x| (x.1, x.3)).collect::<Vec<_>>();
    assert_eq!(points(103), vec![(0, 1_000_000)], "the untied up admitted before the press is discarded: {r:?}");
}

/// #117: past the timed points a block holds, a point still lands: the parameter's latest queued
/// point takes its value (the last point wins).
#[test]
fn a_timed_point_past_the_cap_overwrites_the_latest() {
    let mut p = synth(1024);
    assert!(p.set_param_at(1, "5", 0.25));
    for _ in 1..1024 {
        assert!(p.set_param_at(2, "5", 0.5));
    }
    assert!(p.set_param_at(40, "5", 0.75), "absorbed by the latest point");
    let r = records(&mut p, 1024);
    let points: Vec<_> = r.iter().filter(|x| x.0 == 4 && x.2 == 5).map(|x| (x.1, x.3)).collect();
    assert_eq!(points, vec![(1, 250_000), (2, 750_000)]);
}

/// #117 review: a block the plug-in is not called for (here: the early return of a block with no
/// frames) folds its timed points into the next block's start values, the latest per parameter,
/// so the next processed block does not replay them at the old offsets. Not an unprepared
/// instance: `create` already prepares it (48 kHz, 1024 frames), so a `process` there delivers the
/// points, and a `prepare` before the checked block re-sends the host's last value at offset 0
/// either way; neither would show the fold.
#[test]
fn timed_points_of_a_skipped_block_fold_into_the_next_block_start() {
    let mut p = synth(256);
    assert!(p.set_param_at(5, "5", 0.25));
    assert!(p.set_param_at(40, "5", 0.75));
    let mut io = vec![vec![0.0f32; 256], vec![0.0f32; 256]];
    p.process(&mut io, 0);
    let r = records(&mut p, 256);
    let points: Vec<_> = r.iter().filter(|x| x.0 == 4 && x.2 == 5).map(|x| (x.1, x.3)).collect();
    assert_eq!(points, vec![(0, 750_000)], "{r:?}");
}

/// #78: a block the plug-in is not called for (here: no frames) keeps the host's value and says so
/// (`params_pending`), so the mix keeps a sleeping insert awake; the next processed block delivers
/// it, once, with nothing sent again.
#[test]
fn a_value_a_skipped_block_kept_is_pending_until_a_block_delivers_it() {
    let mut p = synth(256);
    assert!(!p.params_pending());
    assert!(p.set_param("5", 0.8));
    let mut io = vec![vec![0.0f32; 256], vec![0.0f32; 256]];
    p.process(&mut io, 0);
    assert!(p.params_pending(), "the skipped block kept it");
    let r = records(&mut p, 256);
    assert!(r.contains(&(4, 0, 5, 800_000)), "{r:?}");
    assert!(!p.params_pending(), "delivered");
    let r = records(&mut p, 256);
    assert!(!r.iter().any(|x| x.0 == 4 && x.2 == 5), "sent once: {r:?}");
}

/// A value the host sets (the mixer applying the session, a mapped controller, automation) reaches
/// the processor in the next block with the parameter's own id, normalized, and the controller
/// (what the plug-in's editor shows) is told on the main thread, as VST3 has hosts do.
#[test]
fn a_host_set_value_reaches_the_processor_and_then_the_editor() {
    let mut p = synth(256);
    assert!(p.set_param("5", 0.8));
    let r = records(&mut p, 256);
    assert!(r.contains(&(4, 0, 5, 800_000)), "the processor got ParamID 5 = 0.8: {r:?}");
    assert!(!r.iter().any(|x| x.0 == 5), "the controller is told on the main thread, not from the audio side: {r:?}");
    transit_vst3_host::service_requests(); // the frame loop's service, on the instance's main thread
    let r = records(&mut p, 256);
    assert_eq!(r.iter().filter(|x| x.0 == 5).copied().collect::<Vec<_>>(), vec![(5, 0, 5, 800_000)], "the controller has 0.8: {r:?}");
}

/// ADR 0059, Decision 1: each note goes out with its ledger entry's own native `noteId`, its
/// release and its poly pressure with the same one.
#[test]
fn notes_carry_their_channel_and_their_entrys_note_id() {
    let mut p = synth(256);
    let n = NoteId::NONE;
    p.event(10, &ev(2, 7, Message::NoteOn { key: 60, velocity: 100, id: n }));
    p.event(10, &ev(9, 8, Message::NoteOn { key: 60, velocity: 100, id: n }));
    p.event(20, &ev(2, 7, Message::NoteOff { key: 60, velocity: 0, id: n }));
    p.event(30, &ev(9, 8, Message::PolyPressure { key: 60, value: 64, id: n }));
    let r = records(&mut p, 256);
    let (a, b) = (r[0].3, r[1].3);
    assert_ne!(a, b, "every entry has its own native id");
    assert_eq!(r, vec![(1, 10, 2060, a), (1, 10, 9060, b), (2, 20, 2060, a), (3, 30, 9060, b)]);
}

#[test]
fn a_note_off_survives_an_overfull_queue() {
    // ADR 0059: starts take ledger entries beside a busy ordinary allowance (filled to its end on
    // a second instance, since the fixture records at most 1,024 events a block), and every owned
    // release is admitted.
    let mut full = synth(256);
    let n = NoteId::NONE;
    let mut ordinary = 0u32;
    while full.event(1, &ev((ordinary % 16) as u8, -1, Message::PolyPressure { key: (ordinary % 128) as u8, value: 1, id: n })) {
        ordinary += 1;
    }
    assert_eq!(ordinary, 1024, "ordinary events stop at their allowance");
    assert!(full.event(2, &ev(0, 1, Message::NoteOn { key: 60, velocity: 90, id: n })), "a start beside a full allowance");
    let mut p = synth(4096);
    for i in 0..300u32 {
        assert!(p.event(1, &ev((i % 16) as u8, -1, Message::PolyPressure { key: (i % 128) as u8, value: 1, id: n })));
    }
    let admitted: Vec<i32> =
        (0..300).filter(|&i| p.event(2, &ev((i % 16) as u8, i, Message::NoteOn { key: (i % 128) as u8, velocity: 90, id: n }))).collect();
    assert_eq!(admitted.len(), 300, "starts take ledger entries, not the ordinary allowance");
    for &i in &admitted {
        assert!(p.event(3, &ev((i % 16) as u8, i, Message::NoteOff { key: (i % 128) as u8, velocity: 0, id: n })), "the off of admitted note {i}");
    }
    let r = records(&mut p, 4096);
    let offs: Vec<(u32, i64)> = r.iter().filter(|x| x.0 == 2).map(|x| (x.2, x.3)).collect();
    let ons: Vec<(u32, i64)> = r.iter().filter(|x| x.0 == 1).map(|x| (x.2, x.3)).collect();
    assert_eq!(ons.len(), 300);
    assert_eq!(offs, ons, "every admitted note-on got its off, with its own note id");
}

/// What `MixEngine::reset` does at Stop: the mix hands over the pedal-up and the note-off, then
/// `all_notes_off` and `reset`. The plug-in must still get both on the next block (review
/// F10-1: the reset cleared every controller point, so CC 64 0 was dropped and sustain stuck).
#[test]
fn a_reset_keeps_the_pedal_up_and_the_note_off() {
    let mut p = synth(256);
    let n = NoteId::NONE;
    assert!(p.event(0, &ev(0, -1, Message::Control { cc: 64, value: 127 })));
    assert!(p.event(0, &ev(0, 5, Message::NoteOn { key: 60, velocity: 100, id: n })));
    let r = records(&mut p, 256);
    let id = r.iter().find(|x| x.0 == 1).map(|x| x.3).unwrap();
    // ADR 0059, 3b: a pedal edge and a note event of one channel at one frame go on successive
    // frames at VST3, in arrival order.
    assert!(r.contains(&(4, 0, 100, 1_000_000)) && r.contains(&(1, 1, 60, id)), "down at 0 and on at 1 reached: {r:?}");
    assert!(p.event(0, &ev(0, -1, Message::Control { cc: 64, value: 0 })));
    assert!(p.event(0, &ev(0, 5, Message::NoteOff { key: 60, velocity: 0, id: n })));
    assert!(p.event(0, &ev(1, -1, Message::Control { cc: 64, value: 127 })), "a non-release, dropped by the reset");
    p.all_notes_off();
    p.reset();
    let r = records(&mut p, 256);
    assert!(r.contains(&(4, 0, 100, 0)), "the pedal-up survives the reset: {r:?}");
    assert!(r.contains(&(2, 1, 60, id)), "the note-off survives the reset, one frame after the pedal-up: {r:?}");
    assert!(!r.iter().any(|x| x.0 == 4 && x.2 == 101), "non-releases do not: {r:?}");
}

/// Review finding 4: a velocity-0 note-on is the release the ledger matched it as, so the plug-in
/// gets a note-off with the entry's id, through `event` and through the public `note_on`.
#[test]
fn a_velocity_zero_note_on_reaches_the_plug_in_as_its_note_off() {
    let mut p = synth(256);
    let n = NoteId::NONE;
    assert!(p.event(0, &ev(2, 5, Message::NoteOn { key: 60, velocity: 100, id: n })));
    let r = records(&mut p, 256);
    let id = r[0].3;
    assert!(p.event(10, &ev(2, 5, Message::NoteOn { key: 60, velocity: 0, id: n })));
    assert_eq!(records(&mut p, 256), vec![(2, 10, 2060, id)]);
    p.note_on(0, 61, 100);
    let r = records(&mut p, 256);
    let id = r[0].3;
    p.note_on(7, 61, 0);
    assert_eq!(records(&mut p, 256), vec![(2, 7, 61, id)]);
    assert!(records(&mut p, 256).is_empty(), "nothing more");
}

/// ADR 0059, Decision 1 at the VST3 boundary, on ONE instance: the ordinary allowance full, 300
/// starts still admitted, every owned release admitted, and each off delivered with its on's id.
#[test]
fn a_saturated_instance_admits_and_delivers_every_owned_release() {
    let mut p = synth(8192);
    let n = NoteId::NONE;
    let mut ordinary = 0u32;
    while p.event(1, &ev((ordinary % 16) as u8, -1, Message::PolyPressure { key: (ordinary % 128) as u8, value: 1, id: n })) {
        ordinary += 1;
    }
    assert_eq!(ordinary, 1024, "ordinary events stop at their allowance");
    for i in 0..300i32 {
        assert!(p.event(2, &ev((i % 16) as u8, i, Message::NoteOn { key: (i % 128) as u8, velocity: 90, id: n })), "start {i}");
    }
    for i in 0..300i32 {
        assert!(p.event(3, &ev((i % 16) as u8, i, Message::NoteOff { key: (i % 128) as u8, velocity: 0, id: n })), "release {i}");
    }
    let r = records(&mut p, 8192);
    assert_eq!(r.iter().filter(|x| x.0 == 3).count(), 1024, "every ordinary event");
    let mut ons: Vec<(u32, i64)> = r.iter().filter(|x| x.0 == 1).map(|x| (x.2, x.3)).collect();
    let mut offs: Vec<(u32, i64)> = r.iter().filter(|x| x.0 == 2).map(|x| (x.2, x.3)).collect();
    assert_eq!(ons.len(), 300);
    ons.sort_unstable();
    offs.sort_unstable();
    assert_eq!(offs, ons, "every off with its on's id");
    assert_eq!(transit_vst3_host::UNTRANSLATED.load(std::sync::atomic::Ordering::Relaxed), 0, "nothing dropped in translation");
}

/// ADR 0059, Decision 2 at the VST3 boundary: a `process` that returns an error is counted, its
/// call and the rest of the block are silent, the start it handed owes its off (delivered at the
/// next call with its id), and a start it never handed (a later sub-call) is cancelled.
#[test]
fn a_processing_error_owes_the_release_of_every_handed_start() {
    let mut p = synth(64);
    let n = NoteId::NONE;
    assert!(p.event(10, &ev(0, -1, Message::NoteOn { key: 60, velocity: 100, id: n })));
    assert!(p.event(100, &ev(0, -1, Message::NoteOn { key: 62, velocity: 100, id: n })), "in the second sub-call");
    assert!(p.set_param("5", 0.125)); // the fixture fails the call that reads this value
    let mut io = vec![vec![0.5f32; 128], vec![0.5f32; 128]];
    p.process(&mut io, 128);
    assert_eq!(p.process_errors(), 1);
    assert!(io.iter().flatten().all(|v| *v == 0.0), "the failed call and the rest of the block are silent");
    let r = records(&mut p, 64);
    let notes: Vec<_> = r.iter().filter(|x| x.0 == 1 || x.0 == 2).copied().collect();
    assert_eq!(notes.len(), 1, "only the owed off; the never-handed start was cancelled: {r:?}");
    assert_eq!((notes[0].0, notes[0].1, notes[0].2), (2, 0, 60));
    assert_eq!(p.process_errors(), 1);
}

/// ADR 0059, 3b at the VST3 boundary: with the pedal up, CC 64 = 127, note-off A, CC 64 = 100 at one
/// frame reach the plug-in as the press at that frame and the off and the value one frame later,
/// so A sustains whether the plug-in reads a frame's points before or after its events.
#[test]
fn a_press_an_off_and_a_value_at_one_frame_sustain_the_note_in_either_reading_order() {
    let mut p = synth(256);
    let n = NoteId::NONE;
    assert!(p.event(0, &ev(0, -1, Message::NoteOn { key: 60, velocity: 100, id: n })));
    assert!(p.event(8, &ev(0, -1, Message::Control { cc: 64, value: 127 })));
    assert!(p.event(8, &ev(0, -1, Message::NoteOff { key: 60, velocity: 0, id: n })));
    assert!(p.event(8, &ev(0, -1, Message::Control { cc: 64, value: 100 })));
    let r = records(&mut p, 256);
    let id = r.iter().find(|x| x.0 == 1).unwrap().3;
    let notes: Vec<_> = r.iter().filter(|x| x.0 <= 2).copied().collect();
    let pedal: Vec<(u32, i64)> = r.iter().filter(|x| x.0 == 4 && x.2 == 100).map(|x| (x.1, x.3)).collect();
    assert_eq!(notes, vec![(1, 0, 60, id), (2, 9, 60, id)], "the off one frame after the press");
    assert_eq!(pedal, vec![(8, 1_000_000), (9, 787_402)], "the press at 8, the value with the off at 9");
    // The pedal's value when the off is read: points first sees the value at 9, notes first the
    // press at 8. Both are down, so A sustains either way.
    let at = |upto: u32| pedal.iter().rev().find(|(f, _)| *f <= upto).map(|x| x.1);
    assert!(at(9).unwrap() >= 500_000 && at(8).unwrap() >= 500_000);
}

/// The panic at the VST3 boundary (replacing the old held-flag reset test): two voices of one key
/// and a pedal, then All MIDI Notes Off with no reset: each voice gets its own off and the pedal its
/// release; a start still queued is cancelled.
#[test]
fn the_panic_releases_both_voices_of_one_key_and_the_pedal() {
    let mut p = synth(256);
    let n = NoteId::NONE;
    assert!(p.event(0, &ev(0, -1, Message::NoteOn { key: 60, velocity: 100, id: n })));
    assert!(p.event(1, &ev(0, -1, Message::NoteOn { key: 60, velocity: 100, id: n })));
    assert!(p.event(2, &ev(0, -1, Message::Control { cc: 64, value: 127 })));
    let r = records(&mut p, 256);
    let mut ids: Vec<i64> = r.iter().filter(|x| x.0 == 1).map(|x| x.3).collect();
    assert_eq!(ids.len(), 2);
    assert!(p.event(5, &ev(0, -1, Message::NoteOn { key: 64, velocity: 100, id: n })), "queued, then cancelled");
    p.all_notes_off();
    let r = records(&mut p, 256);
    let mut offs: Vec<i64> = r.iter().filter(|x| x.0 == 2).map(|x| x.3).collect();
    offs.sort_unstable();
    ids.sort_unstable();
    assert_eq!(offs, ids, "each voice its own off: {r:?}");
    assert!(!r.iter().any(|x| x.0 == 1), "the queued start was cancelled");
    assert!(r.iter().any(|x| x.0 == 4 && x.2 == 100 && x.3 == 0), "the pedal released: {r:?}");
    assert!(records(&mut p, 256).is_empty());
}
