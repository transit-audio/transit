//! #847: Stop ends the latches, and the pass, however soon the transport plays again. A sequencer that
//! restarts sends Stop, Song Position and Continue together, so the write pass can run next only when
//! the transport plays again.

use super::*;
use crate::fine::Target;
use crate::host::Cause;
use crate::host::lifecycle::TransportPhase;

/// Where the transport plays on from: Song Position 16, four beats at 120 bpm and 48 kHz.
const AGAIN: i64 = 96_000;

/// Points of `hand` from two write steps after [`AGAIN`] to two before `to`.
fn after(hand: &[(i64, f32)], to: i64) -> Vec<(i64, f32)> {
    hand.iter().copied().filter(|p| p.0 > AGAIN + 2_000 && p.0 < to - 2_000).collect()
}

/// Stop, Song Position and Continue from a controller in one batch, on the simulated transport: the
/// lanes latched before the Stop are not written after it, the next touch latches again, and the
/// stretch after the Stop is an undo step of its own.
///
/// Expected failure before the fix: the latched lanes go on being written from the new position (the
/// old points after it are gone), in the undo step of the pass before the Stop.
#[test]
fn a_restart_in_one_batch_ends_the_latches_and_the_pass() {
    let mut t = T::new();
    t.app.ui.thin_after_write = false;
    let a = t.with_lane();
    t.app.set_automation_mode(a, AutomationMode::Latch).unwrap();
    write_track(&mut t, "Other");
    let hand = comb(&mut t, a);
    let before = t.undo_len();
    t.key("Space");
    t.app.auto.stamps.seam_touch.push((a, Lane::Volume));
    t.frames(10);
    assert!(t.app.auto.latched.iter().any(|k| k.0 == a), "latched before the Stop");
    assert_eq!(t.undo_len(), before + 1);
    let messages: [&[u8]; 3] = [&[0xfc], &[0xf2, 16, 0], &[0xfb]];
    let events = messages.iter().zip(1u64..).map(|(m, stamp)| {
        let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: m.len() as u8, host_arrival_ns: stamp, seq: stamp };
        raw.bytes[..m.len()].copy_from_slice(m);
        transit_playback::ButtonEvent { device: "Controller".into(), generation: 1, raw }
    });
    let events = events.collect();
    t.app.dispatch_midi_buttons(events);
    assert!(t.app.is_playing(), "stopped and playing again before the next frame: {}", t.app.status);
    assert_eq!(t.app.engine.transport.position, AGAIN);
    t.frames(20);
    let touched = t.app.engine.transport.position;
    let pts = t.points(a, &AutoParam::Volume);
    let kept = after(&hand, touched);
    assert!(kept.len() >= 4, "old points after the restart: {kept:?}");
    assert!(kept.iter().all(|p| pts.contains(p)), "nothing is written without a new touch: {pts:?}");
    t.app.auto.stamps.seam_touch.push((a, Lane::Volume));
    t.frames(2);
    assert!(t.app.auto.latched.iter().any(|k| k.0 == a), "a new touch latches");
    t.key("Space");
    t.frames(3);
    assert_eq!(t.undo_len(), before + 2, "the pass before the Stop and the one after it: {:?}", t.app.engine.undo_history());
}

/// One audio block, then only what the host does at every transport message: no write pass.
fn messages_only(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    let _ = app.admit(Cause::Refresh);
}

/// One audio block and one host step, a pointer button down when `held`.
fn step(app: &mut StudioApp, held: bool) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host_pointer(held, 0.0, 0.0, std::time::Duration::ZERO);
}

/// `each` until the transport reaches `phase`.
fn until(app: &mut StudioApp, phase: TransportPhase, each: impl Fn(&mut StudioApp)) {
    // timing: a stall bound on device-free blocks; the phase is required below.
    for _ in 0..200 {
        if app.lifecycle.phase == phase {
            break;
        }
        each(app);
    }
    assert_eq!(app.lifecycle.phase, phase, "{}", app.status);
}

/// The same with a Player: the Stop completes and the next start is under way before the write pass
/// runs again (no host step falls between them).
///
/// Expected failure before the fix: Pan is still latched and written from the new position.
#[test]
fn a_player_restarted_between_two_write_passes_ends_the_latches() {
    let engine = transit_engine::Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    app.ui.thin_after_write = false;
    let a = TrackId(app.run("track.new", json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap());
    let hand: Vec<(i64, f32)> = (1..=100).map(|k| (k * 2_000, if k % 2 == 0 { 0.5 } else { -0.5 })).collect();
    for (at, v) in &hand {
        app.run("automation.set_point", json!({"track": a.0, "param": "pan", "at": at, "value": v})).unwrap();
    }
    app.set_automation_mode(a, AutomationMode::Latch).unwrap();
    for _ in 0..3 {
        step(&mut app, false);
    }
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, TransportPhase::Playing, |a| step(a, false));
    assert!(crate::mixer::begin_drag(&mut app, Target::Pan(a), 100.0), "{}", app.status);
    for k in 0..6 {
        app.set_value_merged(Target::Pan(a), 0.1 + 0.02 * k as f32, None).unwrap();
        step(&mut app, true);
    }
    app.mixer.gesture = None;
    step(&mut app, false);
    assert!(app.auto.latched.iter().any(|k| k.0 == a), "latched before the Stop");
    app.run("transport.stop", json!({})).unwrap();
    until(&mut app, TransportPhase::Stopped, messages_only);
    app.run("transport.play", json!({"from": AGAIN})).unwrap();
    until(&mut app, TransportPhase::Playing, messages_only);
    assert!(app.is_playing());
    for _ in 0..40 {
        step(&mut app, false);
    }
    let to = app.engine.transport.position;
    let pan: Vec<(i64, f32)> =
        app.engine.session().track(a).unwrap().lane(&AutoParam::Pan(0)).map_or(Vec::new(), |l| l.points.iter().map(|p| (p.at, p.value)).collect());
    let kept = after(&hand, to);
    assert!(kept.len() >= 4, "old points after the restart: {kept:?}");
    assert!(kept.iter().all(|p| pan.contains(p)), "nothing is written without a new touch: {pan:?}");
    assert!(app.auto.latched.is_empty());
}
