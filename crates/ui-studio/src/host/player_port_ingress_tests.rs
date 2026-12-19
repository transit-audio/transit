//! The Stop command and a direct call of the Stop-first port with real MIDI ingress (ADR 0062 S2d
//! staging (d)): notes played through the fake MIDI backend reach the device-free Player's capture
//! through the MIDI thread and the audio thread's own admission, not `inject_midi_capture`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::Services;
use crate::host::lifecycle::{Submission, Submitted};
use serde_json::json;
use std::time::{Duration, Instant};
use transit_midi_io::fake::{Fake, FakeInputPort};
use transit_model::TrackId;

const PORT: &str = "Keys";

/// One frame of the app as the host runs it, then one block of the device-free Player, a little
/// apart in real time so the MIDI thread can run.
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
    std::thread::sleep(Duration::from_millis(2));
}

/// Frames until `ready`; the state is produced by the MIDI thread, so it is waited for, never
/// assumed after some frames.
fn until(app: &mut StudioApp, ctx: &egui::Context, time: &mut f64, what: &str, ready: impl Fn(&StudioApp) -> bool) {
    // timing: stall-bound ten seconds catches a stuck MIDI thread; success always requires the named state
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready(app) {
        assert!(Instant::now() < deadline, "did not reach: {what} (status: {})", app.status);
        frame(app, ctx, time);
    }
}

fn captured(app: &StudioApp) -> usize {
    app.player.as_ref().and_then(transit_playback::Player::midi_recording_snapshot).map_or(0, |take| take.events.len())
}

fn placed_notes(app: &StudioApp) -> Vec<(u8, i64, i64)> {
    let s = app.engine.session_arc();
    let mut notes: Vec<_> = s
        .tracks
        .iter()
        .flat_map(|t| t.clips().iter())
        .filter_map(|c| match &c.content {
            transit_model::ClipContent::Midi { sequence } => Some(sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect::<Vec<_>>()),
            _ => None,
        })
        .flatten()
        .collect();
    notes.sort_unstable();
    notes
}

/// After the Stop's submission: one block (which applies the Stop on the audio thread), then a
/// note played through the port, then blocks until the audio thread has decided the capture of
/// both of its messages (the count is taken after the decision and any push, at the same point
/// in the audio thread's MIDI service where the capture gate is), so finalization never runs
/// before the note reached that decision.
fn after_stop(port: FakeInputPort) -> impl FnOnce(&mut StudioApp) {
    move |app: &mut StudioApp| {
        let p = app.player.as_ref().unwrap();
        p.step_device_free();
        let decided = p.midi_capture_decided();
        assert!(port.deliver(0, &[0x90, 62, 100]), "the fake port is connected for the note-on after the Stop");
        assert!(port.deliver(0, &[0x80, 62, 0]), "the fake port is connected for the note-off after the Stop");
        // timing: stall-bound ten seconds catches a stuck MIDI thread; success always requires both decisions
        let deadline = Instant::now() + Duration::from_secs(10);
        while p.midi_capture_decided() < decided + 2 {
            assert!(Instant::now() < deadline, "the audio thread did not decide the capture of the note played after the Stop");
            p.step_device_free();
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// A MIDI pass on the fake backend: a note played and captured before the Stop, a note played
/// after the Stop was applied, then the finalization, by the Stop command (through its test hook,
/// after the submission and before the finalization) or by calling the port directly.
fn ingress_pass(through_port: bool) -> (Vec<(u8, i64, i64)>, usize, usize) {
    let fake = Fake::default();
    let key = fake.add_input(PORT);
    let port = fake.input_port(&key).unwrap();
    let engine = transit_engine::Engine::default();
    let mut player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    player.enable_midi_for_test(fake.io());
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    let dir = transit_test_support::TestDir::new("port-ingress");
    app.autosave_dir = Some(dir.join("Autosave"));
    let (ctx, mut time) = (egui::Context::default(), 0.0);
    let t = TrackId(app.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    until(&mut app, &ctx, &mut time, "the armed track's input is open and routed", |a| {
        a.player.as_ref().and_then(|p| p.midi_status().ok()).is_some_and(|s| s.open_inputs == 1 && s.routes == 1)
    });
    app.run("transport.record", json!({})).unwrap();
    until(&mut app, &ctx, &mut time, "the pass latched", |a| a.is_playing() && a.player.as_ref().unwrap().midi_recording_latch().is_some());
    port.deliver(0, &[0x90, 60, 100]);
    until(&mut app, &ctx, &mut time, "the note-on before the Stop is captured", |a| captured(a) >= 1);
    for _ in 0..4 {
        frame(&mut app, &ctx, &mut time);
    }
    port.deliver(0, &[0x80, 60, 0]);
    until(&mut app, &ctx, &mut time, "the note-off before the Stop is captured", |a| captured(a) >= 2);
    let before = captured(&app);
    if through_port {
        let mut player_port = PlayerPort::new(&mut app);
        assert!(matches!(player_port.submit(Submission::Stop), Submitted::Tracked(_)));
        after_stop(port)(player_port.app);
        let after = captured(player_port.app);
        assert!(matches!(player_port.finish_pass(false, None, false), Some(Submitted::Tracked(_))));
        (placed_notes(&app), before, after)
    } else {
        let probe = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = probe.clone();
        let step = after_stop(port);
        app.test_before_finish = Some(Box::new(move |app: &mut StudioApp| {
            step(app);
            seen.set(captured(app));
        }));
        app.run("transport.stop", json!({})).unwrap();
        (placed_notes(&app), before, probe.get())
    }
}

/// Real ingress through the Stop command and through the port called directly: the note played
/// before the Stop is captured; once the Stop is applied (a block processed after its submission)
/// a note played reaches the audio thread's capture decision before finalization (waited for, by
/// count) and is not captured; the take holds only the first note. Both entries now run the same
/// port code, so they show the attached path behaves alike from either; what the base placed is
/// pinned by the injected comparison in `player_port_tests.rs`. Here the runs are separate apps fed
/// by the fake backend's real MIDI thread, so where a note lands within the blocks (its start and
/// length in ticks) depends on when that thread delivers it in real time: the takes are compared by
/// their notes' pitches and count, never by positions, which would not be reproducible.
#[test]
fn real_midi_after_the_stop_is_applied_is_not_captured_through_the_command_or_the_port() {
    let (command, command_before, command_after) = ingress_pass(false);
    let (port, port_before, port_after) = ingress_pass(true);
    assert_eq!(command_after, command_before, "command: nothing captured after the Stop was applied");
    assert_eq!(port_after, port_before, "port: nothing captured after the Stop was applied");
    let pitches = |notes: &[(u8, i64, i64)]| notes.iter().map(|n| n.0).collect::<Vec<_>>();
    assert_eq!(pitches(&command), vec![60], "command: the note before the Stop is placed, the one after its application is not");
    assert_eq!(pitches(&port), pitches(&command), "the same notes through the port");
}
