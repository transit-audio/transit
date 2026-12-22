//! #847: a session replaced under a running automation pass. The new document reuses the old one's
//! track ids, so nothing of the old pass may reach it; and what the old pass played is in the old
//! document before the question that asks to save it.

use super::*;
use crate::Dialog;
use crate::fine::Target;
use crate::host::lifecycle::TransportPhase;
use std::path::{Path, PathBuf};
use transit_mix::{SourceOrd, StampKind, StampLane, WriteStamp};
use transit_model::{Mapping, MidiSource, Session, SourceKind, TransportControl};

/// A flat curve: a hold written over it removes its points, and thinning over it does too.
const FLAT: f32 = -6.0;

fn flat() -> Vec<(i64, f32)> {
    (1..=100).map(|k| (k * 2_000, FLAT)).collect()
}

fn draw_flat(app: &mut StudioApp, a: TrackId) {
    for (at, v) in flat() {
        app.run("automation.set_point", json!({"track": a.0, "param": "volume", "at": at, "value": v})).unwrap();
    }
}

fn volume_points(s: &Session, a: TrackId) -> Vec<(i64, f32)> {
    s.track(a).unwrap().lane(&AutoParam::Volume).map_or(Vec::new(), |l| l.points.iter().map(|p| (p.at, p.value)).collect())
}

/// The session saved to `name`, and gone on with.
fn saved(app: &mut StudioApp, dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    app.run("session.save_as", json!({"path": path.to_string_lossy(), "replace": true})).unwrap();
    path
}

/// The opened session is as its file has it: the curve, no undo step, nothing to save; and the next
/// command is an undo step of its own.
fn assert_untouched(app: &mut StudioApp, a: TrackId, row: &str) {
    assert_eq!(volume_points(app.engine.session(), a), flat(), "{row}: the opened session's curve");
    assert!(app.engine.undo_history().is_empty(), "{row}: {:?}", app.engine.undo_history());
    assert!(!app.engine.is_dirty(), "{row}: nothing to save");
    let auto = &app.auto;
    assert!(!auto.writing && auto.last.is_empty() && auto.skipped.is_empty() && auto.spans.is_empty() && auto.passed.is_empty(), "{row}");
    app.run("track.rename", json!({"track": a.0, "name": "Renamed"})).unwrap();
    app.run("track.rename", json!({"track": a.0, "name": "Again"})).unwrap();
    assert_eq!(app.engine.undo_history().len(), 2, "{row}: the old pass's gesture is over");
}

/// Another session is opened while a pass runs, without a Stop; the track has the same id there.
///
/// Expected failure before the fix: Write and Latch write the open hold into the opened session (the
/// flat curve's points under it are gone), and Touch thins that session over what it had written in
/// the old one. Each leaves an undo step and a modified session.
#[test]
fn a_session_opened_during_a_pass_is_not_written() {
    for mode in [AutomationMode::Write, AutomationMode::Latch, AutomationMode::Touch] {
        let row = mode.label();
        let dir = Dir::new("swap-open");
        let mut t = T::new();
        let a = t.with_lane();
        draw_flat(&mut t.app, a);
        t.app.set_automation_mode(a, mode).unwrap();
        t.frames(3);
        let path = saved(&mut t.app, &dir.0, "b.transit");
        t.key("Space");
        for _ in 0..30 {
            let latched = t.app.auto.latched.iter().any(|k| k.0 == a);
            if mode == AutomationMode::Touch || (mode == AutomationMode::Latch && !latched) {
                t.app.auto.stamps.seam_touch.push((a, Lane::Volume));
            }
            t.frames(1);
        }
        assert!(t.app.auto.writing && t.app.is_playing(), "{row}: the pass runs");
        assert_ne!(volume_points(t.app.engine.session(), a), flat(), "{row}: and wrote");
        if mode != AutomationMode::Touch {
            assert!(!t.app.auto.skipped.is_empty(), "{row}: a hold is open");
        }
        t.app.run("session.open", json!({"path": path.to_string_lossy()})).unwrap();
        t.frames(20);
        assert_untouched(&mut t.app, a, row);
    }
}

/// One audio block and one host step.
fn step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host_pointer(false, 0.0, 0.0, std::time::Duration::ZERO);
}

/// A Write track with the flat curve, saved to a file, then a pass on the device-free Player that has
/// written. The app, the track and the file.
fn players_pass(dir: &Dir) -> (StudioApp, TrackId, PathBuf) {
    let engine = transit_engine::Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    app.state_guard.plan_wait = std::time::Duration::ZERO;
    let a = TrackId(app.run("track.new", json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap());
    draw_flat(&mut app, a);
    app.set_automation_mode(a, AutomationMode::Write).unwrap();
    for _ in 0..3 {
        step(&mut app);
    }
    let path = saved(&mut app, &dir.0, "b.transit");
    app.run("transport.play", json!({})).unwrap();
    // timing: a stall bound on device-free blocks; the written points are required by the tests.
    for _ in 0..200 {
        if app.auto.writing {
            break;
        }
        step(&mut app);
    }
    (app, a, path)
}

/// The same with a Player: the mix's reports of the old pass are still on their way when the session
/// is replaced.
///
/// Expected failure before the fix: the reports write Volume in the opened session.
#[test]
fn a_session_opened_during_a_players_pass_takes_no_late_report() {
    let dir = Dir::new("swap-player");
    let (mut app, a, path) = players_pass(&dir);
    for k in 0..6 {
        app.set_value_merged(Target::Fader(a), -12.0 - k as f32, None).unwrap();
        step(&mut app);
    }
    assert_ne!(volume_points(app.engine.session(), a), flat(), "the pass wrote: {}", app.status);
    app.set_value_merged(Target::Fader(a), -20.0, None).unwrap();
    step(&mut app);
    // Reports the interface has not read yet.
    for _ in 0..3 {
        app.player.as_ref().unwrap().step_device_free();
    }
    app.run("session.open", json!({"path": path.to_string_lossy()})).unwrap();
    for _ in 0..40 {
        step(&mut app);
    }
    assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
    assert_untouched(&mut app, a, "with a Player");
}

/// The old audio plays on until the reset's Stop reaches it, and the host can step several times before
/// the next audio block: a control taken in the opened session by then is not written at the old
/// audio's position.
///
/// Negative control: `write_pass` without `reset_stop_outstanding`: the opened session has a Pan point
/// and an undo step.
#[test]
fn a_control_taken_before_the_old_audio_stops_writes_nothing() {
    let dir = Dir::new("swap-early");
    let (mut app, a, path) = players_pass(&dir);
    assert!(app.auto.writing, "{}", app.status);
    app.run("session.open", json!({"path": path.to_string_lossy()})).unwrap();
    for _ in 0..3 {
        assert!(app.is_playing(), "the old audio still plays");
        app.auto.stamps.seam_touch.push((a, Lane::Pan));
        app.step_host_pointer(true, 0.0, 0.0, std::time::Duration::ZERO);
    }
    app.auto.stamps.seam_touch.clear();
    for _ in 0..40 {
        step(&mut app);
    }
    assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
    assert!(app.engine.session().track(a).unwrap().lane(&AutoParam::Pan(0)).is_none(), "no Pan point");
    assert_untouched(&mut app, a, "a control taken early");
}

/// Whether a question is on the screen.
fn asked(t: &T) -> bool {
    t.ctx.memory(|m| m.top_modal_layer().is_some())
}

/// The points of `a`'s Volume in the file at `path`.
fn in_file(path: &Path, a: TrackId) -> Vec<(i64, f32)> {
    let mut e = transit_engine::Engine::default();
    e.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
    volume_points(e.session(), a)
}

/// File > New during a pass whose fader has not moved since the last save: the pass is stopped and
/// written up to there, as one undo step, before the question shows; Save saves all of it.
///
/// Expected failure before the fix: no question (a still hold is no change yet), and the hold since
/// the save is gone with the session.
#[test]
fn leaving_a_session_during_a_pass_writes_the_pass_before_it_asks() {
    let dir = Dir::new("swap-ask");
    let mut t = T::new();
    t.app.ui.thin_after_write = false;
    let a = t.with_lane();
    draw_flat(&mut t.app, a);
    t.app.set_automation_mode(a, AutomationMode::Write).unwrap();
    t.frames(3);
    let path = saved(&mut t.app, &dir.0, "a.transit");
    let before = t.undo_len();
    t.key("Space");
    t.app.run("session.save", json!({})).unwrap();
    t.frames(30);
    assert!(!t.app.engine.is_dirty() && !t.app.auto.skipped.is_empty(), "a still hold since the save");
    let at = t.app.engine.transport.position;
    t.app.run_or_ask("session.new", json!({}));
    assert!(matches!(t.app.dialog, Some(Dialog::SaveChanges { .. })), "what the pass plays is a change");
    t.frames(4);
    assert!(asked(&t), "the question shows once the pass has ended");
    assert!(!t.app.is_playing() && !t.app.auto.writing);
    let h = t.app.engine.undo_history();
    assert_eq!((h.len(), h.last().map(String::as_str)), (before + 1, Some("Write Automation")), "one step: {h:?}");
    let written = t.points(a, &AutoParam::Volume);
    let under: Vec<_> = flat().into_iter().filter(|p| p.0 > 4_000 && p.0 < at - 2_000).collect();
    assert!(under.len() >= 8 && !under.iter().any(|p| written.contains(p)), "written up to the Stop near {at}: {written:?}");
    t.key("Enter");
    assert!(t.app.dialog.is_none() && t.app.engine.session().track(a).is_none(), "saved, and the new session is open: {}", t.app.status);
    assert_eq!(in_file(&path, a), written, "the file has the whole pass");
}

/// The same for a lane the mix stamps: the question waits for the report of where the hold ended.
///
/// Expected failure before the fix: the question is up at once, the pass still playing.
#[test]
fn the_save_question_waits_for_the_last_report_of_the_pass() {
    let dir = Dir::new("swap-report");
    let mut t = T::new();
    t.app.auto.stamps.seam = true;
    t.app.ui.thin_after_write = false;
    let a = t.with_lane();
    draw_flat(&mut t.app, a);
    t.app.set_automation_mode(a, AutomationMode::Write).unwrap();
    t.frames(3);
    let path = saved(&mut t.app, &dir.0, "a.transit");
    t.key("Space");
    let serial = *t.app.auto.stamps.pending_for(a).last().expect("Volume is named");
    t.app.auto.stamps.deliver_hand(WriteStamp::applied(serial, a, StampLane::Volume, 4_001));
    t.frames(2);
    t.app.run_or_ask("session.new", json!({}));
    t.frames(3);
    assert!(t.app.auto.stamps.is_waiting() && !t.app.is_playing(), "stopped, the report still to come");
    assert!(t.app.dialog.is_some() && !asked(&t), "not asked yet");
    let serial = t.app.engine.session().write_serial;
    for (kind, at) in [(StampKind::End, 20_001), (StampKind::Stopped, 0)] {
        t.app.auto.stamps.deliver_hand(WriteStamp::new(kind, serial, a, StampLane::Volume, at, SourceOrd::new(0)));
    }
    t.frames(4);
    assert!(asked(&t), "asked once the report is in");
    let written = t.points(a, &AutoParam::Volume);
    assert!(!written.iter().any(|p| p.1 == FLAT && p.0 > 4_002 && p.0 < 20_000), "the hold up to its end: {written:?}");
    t.key("Enter");
    assert_eq!(in_file(&path, a), written, "the file has the whole pass");
}

/// Song Position 16 (four beats at 120 bpm and 48 kHz), then a press of the button mapped to Play.
fn play_from_a_controller(t: &mut T) {
    let source = MidiSource { port: "Controller".into(), channel: None, kind: SourceKind::Cc, number: 74 };
    let play = Mapping::new(source, TransportControl::Play.target());
    t.app.ui.midi_transport.entry("Controller".into()).or_default().set(play).unwrap();
    let messages: [&[u8]; 3] = [&[0xf2, 16, 0], &[0xb0, 74, 127], &[0xb0, 74, 0]];
    let events = messages.iter().zip(1u64..).map(|(m, stamp)| {
        let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: m.len() as u8, host_arrival_ns: stamp, seq: stamp };
        raw.bytes[..m.len()].copy_from_slice(m);
        transit_playback::ButtonEvent { device: "Controller".into(), generation: 1, raw }
    });
    let events = events.collect();
    t.app.dispatch_midi_buttons(events);
}

/// New, Open or Quit during a pass stops it, and a mapped Play starts another before the question has
/// shown: that one is stopped and written too, so nothing plays under the question and Save saves
/// all of both.
///
/// Expected failure before the fix: the Stop was the first pass's only, so the second plays on until
/// the question gives up waiting and shows over it, its hold still open.
#[test]
fn a_play_while_the_save_question_waits_is_stopped_and_written_too() {
    const AGAIN: i64 = 96_000;
    for id in ["session.new", "session.open", "app.quit"] {
        let dir = Dir::new("swap-again");
        let mut t = T::new();
        t.app.ui.thin_after_write = false;
        let a = t.with_lane();
        draw_flat(&mut t.app, a);
        t.app.set_automation_mode(a, AutomationMode::Write).unwrap();
        t.frames(3);
        let path = saved(&mut t.app, &dir.0, "a.transit");
        t.key("Space");
        assert!(t.app.auto.writing, "{id}: the pass runs");
        t.app.run_or_ask(id, json!({"path": path.to_string_lossy()}));
        t.frames(1);
        assert!(!t.app.is_playing() && !asked(&t), "{id}: stopped, not asked yet");
        play_from_a_controller(&mut t);
        assert!(t.app.is_playing(), "{id}: the controller plays: {}", t.app.status);
        assert_eq!(t.app.engine.transport.position, AGAIN, "{id}");
        // Longer than the question ever waits, so a question that gave up is seen as well.
        for _ in 0..80 {
            if asked(&t) {
                break;
            }
            t.frames(1);
        }
        assert!(asked(&t), "{id}: the question shows");
        assert!(!t.app.is_playing(), "{id}: nothing plays under it");
        assert!(!t.app.auto.writing && t.app.auto.skipped.is_empty(), "{id}: no pass or hold is open");
        let written = t.points(a, &AutoParam::Volume);
        for (from, to) in [(0, AGAIN), (AGAIN, i64::MAX)] {
            assert!(written.iter().any(|p| p.0 >= from && p.0 < to && p.1 == 0.0), "{id}: what played from {from} is written: {written:?}");
        }
        if id == "app.quit" {
            // The same question; its Save alone, since going on would close the app.
            assert!(t.app.save(), "{id}: {}", t.app.status);
        } else {
            t.key("Enter");
            assert!(t.app.dialog.is_none(), "{id}: saved and gone on: {}", t.app.status);
        }
        assert_eq!(in_file(&path, a), written, "{id}: the file has both passes");
    }
}
