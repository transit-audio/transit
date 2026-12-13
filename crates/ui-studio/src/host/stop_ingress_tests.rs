//! Real MIDI ingress around a Stop inside one audio callback (ADR 0062 S2d). `Player::stop` takes
//! the MIDI cutoff (the count of raw events offered so far) and only then submits the Stop; at
//! dispatch the audio thread admits only events at or after the cutoff, and captures an admitted
//! event only while recording and playing (or during a count-in). Within one callback the actions
//! service, where the Stop is applied, runs before the MIDI service, so the one interleaving a
//! device-free step cannot produce is the Stop reaching the lane after a callback's actions service
//! and before its MIDI service: `skip_actions_once_for_test` reproduces it.
//!
//! Notes are played through the fake MIDI backend and reach the audio thread through the MIDI
//! thread (no injection). Each wait for that thread runs no audio block: the test waits until the
//! MIDI thread has put the events in the audio thread's lane (its `admitted` count), then runs
//! exactly the blocks it names, so which callback dispatches an event is chosen by the test, never
//! by the MIDI thread's timing: the frames, the take and the placed clips are reproducible, and
//! are pinned to what the base captured and placed with the same seam, except the placement of a
//! note captured as the pass's last event, which the base dropped (audit A2-F4; see (b)).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::Services;
use serde_json::json;
use std::rc::Rc;
use std::time::{Duration, Instant};
use transit_midi_io::fake::{Fake, FakeInputPort};

const PORT: &str = "Keys";

/// One frame of the app as the host runs it, then one block of the device-free Player.
fn frame(app: &mut StudioApp, ctx: &egui::Context, time: &mut f64) {
    *time += 1.0 / 60.0;
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))),
        time: Some(*time),
        ..Default::default()
    };
    let mut out = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    if let Some(player) = &app.player {
        player.step_device_free();
    }
}

/// Frames until `ready`, for states produced by the app and the audio side together.
fn until(app: &mut StudioApp, ctx: &egui::Context, time: &mut f64, what: &str, ready: impl Fn(&StudioApp) -> bool) {
    // timing: stall-bound ten seconds catches a stuck MIDI thread; success always requires the named state
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready(app) {
        assert!(Instant::now() < deadline, "did not reach: {what} (status: {})", app.status);
        frame(app, ctx, time);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn counts(player: &transit_playback::Player) -> (u64, u64) {
    player.midi_status().map_or((0, 0), |s| (s.counts.admitted, s.counts.cancelled))
}

/// Plays `messages` through the port, then waits, running no audio block, until the MIDI
/// thread has put every one of them in the audio thread's lane.
fn play_into_lane(player: &transit_playback::Player, port: &FakeInputPort, messages: &[[u8; 3]]) {
    let (admitted, cancelled) = counts(player);
    for m in messages {
        assert!(port.deliver(0, m), "the fake port is connected");
    }
    let want = admitted + messages.len() as u64;
    // timing: stall-bound ten seconds catches a stuck MIDI thread; success always requires the count
    let deadline = Instant::now() + Duration::from_secs(10);
    while counts(player).0 < want {
        assert!(Instant::now() < deadline, "the MIDI thread did not put {} messages in the lane", messages.len());
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(counts(player), (want, cancelled), "every message reached the lane; the MIDI thread cancelled none");
}

fn captured(player: &transit_playback::Player) -> usize {
    player.midi_recording_snapshot().map_or(0, |take| take.events.len())
}

/// Every clip on the tracks: start, end, and its notes (pitch, start, length), in ticks.
type Clips = Vec<(i64, i64, Vec<(u8, i64, i64)>)>;

fn clips(app: &StudioApp) -> Clips {
    let s = app.engine.session_arc();
    s.tracks
        .iter()
        .flat_map(|t| t.clips().iter())
        .filter_map(|c| match &c.content {
            transit_model::ClipContent::Midi { sequence } => {
                Some((c.start, c.end(), sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect()))
            }
            _ => None,
        })
        .collect()
}

/// The capture the finalization reads: each event's frame counted from the pass's latch (the
/// device-free output frame keeps running while stopped, so absolute frames depend on how long the
/// MIDI thread took to open the input before the pass), its key, and whether it is a note-on.
fn take(player: &transit_playback::Player) -> Vec<(u64, u8, bool)> {
    let take = player.midi_recording_snapshot().expect("a MIDI pass is open");
    let latch = take.start.expect("the pass latched").output_frame;
    take.events
        .iter()
        .filter_map(|e| match e.message {
            transit_mix::Message::NoteOn { key, .. } => Some((e.frame - latch, key, true)),
            transit_mix::Message::NoteOff { key, .. } => Some((e.frame - latch, key, false)),
            _ => None,
        })
        .collect()
}

/// What one Stop around real ingress produced.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Pass {
    /// In the block that dispatched the note played after the Stop's submission: events the audio
    /// thread decided (captured or not; a revoked event is never decided) and events it captured.
    decided: u64,
    captured: usize,
    /// The capture as the finalization reads it (no block runs between this read and it).
    take: Vec<(u64, u8, bool)>,
    /// The position the host had when it finalized.
    position: i64,
    /// What was placed.
    clips: Clips,
}

/// A recording MIDI pass on the fake backend with note 60 captured; then, when `before`, note 62
/// played into the lane and not dispatched; then the Stop command, and in its test hook (after the
/// Stop's submission, before the finalization) the note-on of 64 played into the lane and ONE
/// block, whose first actions service is skipped when `skip`; then one more block.
fn stop_around(before: bool, skip: bool) -> Pass {
    let fake = Fake::default();
    let key = fake.add_input(PORT);
    let port = fake.input_port(&key).unwrap();
    let engine = transit_engine::Engine::default();
    let mut player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    player.enable_midi_for_test(fake.io());
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    let dir = transit_test_support::TestDir::new("stop-ingress");
    app.autosave_dir = Some(dir.join("Autosave"));
    let (ctx, mut time) = (egui::Context::default(), 0.0);
    let t = app.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
    app.run("mix.record_arm", json!({"tracks": [t], "value": true})).unwrap();
    until(&mut app, &ctx, &mut time, "the armed track's input is open and routed", |a| {
        a.player.as_ref().and_then(|p| p.midi_status().ok()).is_some_and(|s| s.open_inputs == 1 && s.routes == 1)
    });
    app.run("transport.record", json!({})).unwrap();
    // The Player's own state, not the published readout (B9: `is_playing()` follows at the next
    // step), so the note is played in the block the test names.
    until(&mut app, &ctx, &mut time, "the pass latched", |a| {
        let p = a.player.as_ref().unwrap();
        p.is_playing() && p.midi_recording_latch().is_some()
    });
    play_into_lane(app.player.as_ref().unwrap(), &port, &[[0x90, 60, 100]]);
    until(&mut app, &ctx, &mut time, "the note-on of 60 is captured", |a| captured(a.player.as_ref().unwrap()) >= 1);
    for _ in 0..4 {
        frame(&mut app, &ctx, &mut time);
    }
    play_into_lane(app.player.as_ref().unwrap(), &port, &[[0x80, 60, 0]]);
    until(&mut app, &ctx, &mut time, "the note-off of 60 is captured", |a| captured(a.player.as_ref().unwrap()) >= 2);
    for _ in 0..4 {
        frame(&mut app, &ctx, &mut time);
    }
    if before {
        // Offered before the Stop's submission, in the lane, not yet dispatched.
        play_into_lane(app.player.as_ref().unwrap(), &port, &[[0x90, 62, 100], [0x80, 62, 0]]);
    }
    let seen = Rc::new(std::cell::RefCell::new(Pass::default()));
    let out = seen.clone();
    app.test_before_finish = Some(Box::new(move |app: &mut StudioApp| {
        let p = app.player.as_ref().unwrap();
        play_into_lane(p, &port, &[[0x90, 64, 100]]);
        let (decided, held) = (p.midi_capture_decided(), captured(p));
        if skip {
            p.skip_actions_once_for_test();
        }
        p.step_device_free();
        let mut pass = out.borrow_mut();
        pass.decided = p.midi_capture_decided() - decided;
        pass.captured = captured(p) - held;
        p.step_device_free();
        pass.take = take(p);
        pass.position = app.engine.transport.position;
    }));
    app.run("transport.stop", json!({})).unwrap();
    assert!(app.test_before_finish.is_none(), "the hook ran between the Stop's submission and the finalization");
    let mut pass = seen.take();
    pass.clips = clips(&app);
    pass
}

/// Note 60 as the capture holds it before the Stop (frames from the latch).
const BEFORE: [(u64, u8, bool); 2] = [(640, 60, true), (3200, 60, false)];
/// The note-on of 64 captured while the Stop was still unapplied, at the frame of that block.
const LATE: (u64, u8, bool) = (5760, 64, true);
/// The position the host had published when it finalized (the last frame's).
const POSITION: i64 = 5632;

/// (a) Notes offered before the Stop's submission and still in the lane are revoked at dispatch by
/// the cutoff, even when the block that dispatches them runs before the Stop is applied: in that
/// block the note played after the submission is captured (so recording was still on) and neither
/// message of the earlier note reaches the capture decision. The capture is the same on the base;
/// the placement is (b)'s, where the base dropped the note-on of 64 (audit A2-F4).
#[test]
fn midi_offered_before_the_stop_and_not_yet_dispatched_is_revoked() {
    let pass = stop_around(true, true);
    assert_eq!((pass.decided, pass.captured), (1, 1), "only the note-on of 64 reached the capture decision, and it was captured");
    assert_eq!(pass.take, [BEFORE[0], BEFORE[1], LATE], "note 62, offered before the Stop, is not in the take");
    assert_eq!(pass.position, POSITION);
    assert_eq!(
        pass.clips,
        vec![(0, 5775, vec![(60, 26, 102), (64, 230, 1)])],
        "the placed clip holds the captured note-on of 64 (ADR 0026 lap-limit amendment, item 3) and runs through its next tick, so it plays (ruling N-1)"
    );
}

/// (b) A note offered after the Stop's submission and dispatched while the Stop is still unapplied
/// (the Stop reached the lane after that block's actions service) is captured and is in the take
/// the finalization reads, and the placement places it: the pass's end is the furthest of the Stop
/// position, the take files and the last captured MIDI event (ADR 0026 lap-limit amendment, item
/// 3), so a captured event past the position the host finalized from is the pass's. Its note-off
/// was never played, so it is held to where the recording ended, one sample past its frame (one
/// tick), and the clip runs through that tick's end, 5,775, so the note plays (ruling N-1 (a)):
/// longer than in (c). The capture is the same on the base; the base placed the clip
/// to 5,760 without the note, dropping it as the last captured event (audit A2-F4, #808).
#[test]
fn midi_offered_after_the_stop_and_dispatched_before_it_applies_is_in_the_take() {
    let pass = stop_around(false, true);
    assert_eq!((pass.decided, pass.captured), (1, 1), "the note-on of 64 was captured");
    assert_eq!(pass.take, [BEFORE[0], BEFORE[1], LATE], "note 64 is in the take");
    assert_eq!(pass.position, POSITION);
    assert_eq!(
        pass.clips,
        vec![(0, 5775, vec![(60, 26, 102), (64, 230, 1)])],
        "the placed clip holds the captured note-on of 64 (ADR 0026 lap-limit amendment, item 3) and runs through its next tick, so it plays (ruling N-1)"
    );
}

/// (c) A note offered after the Stop's submission and dispatched by the block that applies the Stop
/// is admitted (it reaches the capture decision) and not captured: in that block the actions
/// service applied the Stop before the MIDI service ran. The same on the base.
#[test]
fn midi_offered_after_the_stop_and_dispatched_by_the_block_that_applies_it_is_not_captured() {
    let pass = stop_around(false, false);
    assert_eq!((pass.decided, pass.captured), (1, 0), "the note-on of 64 was decided and not captured");
    assert_eq!(pass.take, BEFORE, "note 64 is not in the take");
    assert_eq!(pass.position, POSITION);
    assert_eq!(pass.clips, vec![(0, 5120, vec![(60, 26, 102)])], "the placed clip, as the base places it");
}
