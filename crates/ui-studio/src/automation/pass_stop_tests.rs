//! #847: Stop ends the latches, and the pass, however soon the transport plays again. A sequencer that
//! restarts sends Stop, Song Position and Continue together, so the write pass can run next only when
//! the transport plays again.

use super::*;
use crate::fine::Target;
use crate::host::Cause;
use crate::host::lifecycle::TransportPhase;
use transit_mix::{SourceOrd, StampKind, StampLane, WriteStamp};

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
/// Expected failure before the fix: the hold that went on from the new position is written when the
/// new touch or the last Stop closes it, so the old points under it are gone, all in the undo step of
/// the pass before the Stop. (While it is open it writes nothing, so the points are compared at the
/// end.)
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
    t.app.auto.stamps.seam_touch.push((a, Lane::Volume));
    t.frames(2);
    assert!(t.app.auto.latched.iter().any(|k| k.0 == a), "a new touch latches");
    t.key("Space");
    t.frames(3);
    let pts = t.points(a, &AutoParam::Volume);
    let kept = after(&hand, touched);
    assert!(kept.len() >= 4, "old points after the restart: {kept:?}");
    assert!(kept.iter().all(|p| pts.contains(p)), "nothing is written before the new touch at {touched}: {pts:?}");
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
#[track_caller]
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

/// A Latch track on the device-free Player, playing from the start, with a square wave drawn on Pan
/// and on Volume. The app, the track and the two lanes' points as drawn.
fn latch_player() -> (StudioApp, TrackId, Vec<(i64, f32)>, Vec<(i64, f32)>) {
    let engine = transit_engine::Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    app.ui.thin_after_write = false;
    let a = TrackId(app.run("track.new", json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap());
    let square = |low: f32, high: f32| -> Vec<(i64, f32)> { (1..=100).map(|k| (k * 2_000, if k % 2 == 0 { high } else { low })).collect() };
    let (pan, volume) = (square(-0.5, 0.5), square(-9.0, -3.0));
    for (param, points) in [("pan", &pan), ("volume", &volume)] {
        for (at, v) in points {
            app.run("automation.set_point", json!({"track": a.0, "param": param, "at": at, "value": v})).unwrap();
        }
    }
    app.set_automation_mode(a, AutomationMode::Latch).unwrap();
    for _ in 0..3 {
        step(&mut app, false);
    }
    (app, a, pan, volume)
}

/// Six moves of `target` with the button down, then let go: its lane is latched at the last value.
fn ride(app: &mut StudioApp, target: Target, value: impl Fn(usize) -> f32) {
    assert!(crate::mixer::begin_drag(app, target, 100.0), "{}", app.status);
    for k in 0..6 {
        app.set_value_merged(target, value(k), None).unwrap();
        step(app, true);
    }
    crate::automation::grab::let_go(app);
    step(app, false);
}

fn drawn(app: &StudioApp, a: TrackId, param: &AutoParam) -> Vec<(i64, f32)> {
    app.engine.session().track(a).unwrap().lane(param).map_or(Vec::new(), |l| l.points.iter().map(|p| (p.at, p.value)).collect())
}

/// Stops and lets the last reports in.
fn stop_and_settle(app: &mut StudioApp) {
    app.run("transport.stop", json!({})).unwrap();
    until(app, TransportPhase::Stopped, |a| step(a, false));
    for _ in 0..20 {
        step(app, false);
    }
}

/// The same with a Player: the Stop completes and the next start is under way before the write pass
/// runs again (no host step falls between them). Pan is a lane the interface gives positions, Volume
/// one the mix reports.
///
/// Expected failure before the fix: Pan's hold goes on from the new position and is written at the
/// last Stop, over the old points there.
#[test]
fn a_player_restarted_between_two_write_passes_ends_the_latches() {
    let (mut app, a, pan, volume) = latch_player();
    app.run("transport.play", json!({})).unwrap();
    until(&mut app, TransportPhase::Playing, |a| step(a, false));
    ride(&mut app, Target::Pan(a), |k| 0.1 + 0.02 * k as f32);
    ride(&mut app, Target::Fader(a), |k| -20.0 - k as f32);
    // The Player has the ride's last session before the Stop: a start waits for it, and only a host
    // step hands it over (`messages_only` does not).
    for _ in 0..5 {
        step(&mut app, false);
    }
    assert_eq!(app.auto.latched.iter().filter(|k| k.0 == a).count(), 2, "both latched before the Stop: {:?}", app.auto.latched);
    app.run("transport.stop", json!({})).unwrap();
    until(&mut app, TransportPhase::Stopped, messages_only);
    app.run("transport.play", json!({"from": AGAIN})).unwrap();
    until(&mut app, TransportPhase::Playing, messages_only);
    assert!(app.is_playing());
    for _ in 0..40 {
        step(&mut app, false);
    }
    assert!(app.auto.latched.is_empty());
    let to = app.engine.transport.position;
    stop_and_settle(&mut app);
    for (param, hand) in [(AutoParam::Pan(0), &pan), (AutoParam::Volume, &volume)] {
        let now = drawn(&app, a, &param);
        let kept = after(hand, to);
        assert!(kept.len() >= 4, "{param:?}: old points after the restart: {kept:?}");
        assert!(kept.iter().all(|p| now.contains(p)), "{param:?}: nothing is written without a new touch: {now:?}");
    }
}

/// Volume held still up to a Stop that a new start follows before the write pass runs: the hold is
/// written up to where the mix reports it ended, and nothing at all from the new position on.
///
/// Expected failure before the fix: on the track with a delay before its fader, the report of the new
/// playback's first read writes the held value at the new position. (With no delay the mix reports no
/// first read at the start of a playback, so that row holds without the fix.)
#[test]
fn a_still_fader_is_written_up_to_a_stop_that_playback_follows_at_once() {
    for lookahead_ms in [0, 10] {
        let (mut app, a, _, volume) = latch_player();
        if lookahead_ms > 0 {
            app.add_device(a, "compressor").unwrap();
            app.run("mix.insert_param", json!({"track": a.0, "slot": 0, "param": "lookahead", "value": lookahead_ms})).unwrap();
            for _ in 0..3 {
                step(&mut app, false);
            }
        }
        app.run("transport.play", json!({})).unwrap();
        until(&mut app, TransportPhase::Playing, |a| step(a, false));
        ride(&mut app, Target::Fader(a), |k| -20.0 - k as f32);
        for _ in 0..5 {
            step(&mut app, false);
        }
        let still = app.engine.transport.position;
        for _ in 0..30 {
            step(&mut app, false);
        }
        let stopped = app.engine.transport.position;
        let held = app.engine.session().track(a).unwrap().mixer.volume_db;
        app.run("transport.stop", json!({})).unwrap();
        until(&mut app, TransportPhase::Stopped, messages_only);
        app.run("transport.play", json!({"from": AGAIN})).unwrap();
        until(&mut app, TransportPhase::Playing, messages_only);
        for _ in 0..40 {
            step(&mut app, false);
        }
        stop_and_settle(&mut app);
        let now = drawn(&app, a, &AutoParam::Volume);
        let under: Vec<_> = volume.iter().filter(|p| p.0 > still && p.0 < stopped - 2_000).collect();
        assert!(
            under.len() >= 4 && !under.iter().any(|p| now.contains(p)),
            "lookahead {lookahead_ms}: replaced up to the Stop ({still}..{stopped}): {now:?}"
        );
        let last = now.iter().filter(|p| (p.1 - held).abs() < 0.01).map(|p| p.0).max();
        assert!(
            last.is_some_and(|at| at >= stopped - 2_000 && at < AGAIN - 2_000),
            "lookahead {lookahead_ms}: held up to the Stop near {stopped}: {last:?} {now:?}"
        );
        let old: Vec<_> = volume.iter().copied().filter(|p| p.0 > AGAIN - 2_000).collect();
        let new: Vec<_> = now.iter().copied().filter(|p| p.0 > AGAIN - 2_000).collect();
        assert_eq!(new, old, "lookahead {lookahead_ms}: nothing from the new position on");
    }
}

/// One audio block, then what a host step does before its write pass.
fn before_the_write_pass(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.admission_frame_boundary();
    app.step_host_receipts();
    app.step_host_clock();
    app.handle_transport(0.0);
}

/// `each` until the transport records.
#[track_caller]
fn until_recording(app: &mut StudioApp, each: impl Fn(&mut StudioApp)) {
    // timing: a stall bound on device-free blocks; the phase is required below.
    for _ in 0..400 {
        if matches!(app.lifecycle.phase, TransportPhase::Recording { .. }) {
            break;
        }
        each(app);
    }
    assert!(matches!(app.lifecycle.phase, TransportPhase::Recording { .. }), "{:?} {}", app.lifecycle.phase, app.status);
}

/// A locate while recording stops playback and records again from the new position, without the
/// transport ever being Stopped. Here the new pass records before a write pass has seen playback
/// stand still: the latch ended all the same.
///
/// Expected failure before the fix: Pan is still latched, and its hold is written from the new
/// position.
#[test]
fn a_locate_while_recording_ends_the_latches() {
    let dir = Dir::new("locate-record");
    let (mut app, a, pan, _) = latch_player();
    app.autosave_dir = Some(dir.0.join("Autosave"));
    let midi = app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
    app.run("mix.record_arm", json!({"tracks": [midi], "value": true})).unwrap();
    for _ in 0..3 {
        step(&mut app, false);
    }
    app.run("transport.record", json!({})).unwrap();
    until_recording(&mut app, |a| step(a, false));
    ride(&mut app, Target::Pan(a), |k| 0.1 + 0.02 * k as f32);
    assert!(app.auto.latched.iter().any(|k| k.0 == a), "latched while recording");
    app.run("transport.locate", json!({"at": AGAIN})).unwrap();
    assert!(!matches!(app.lifecycle.phase, TransportPhase::Recording { .. }), "stopping to record again: {:?}", app.lifecycle.phase);
    until_recording(&mut app, before_the_write_pass);
    // timing: a stall bound on device-free blocks; playback is required below.
    for _ in 0..20 {
        if app.is_playing() {
            break;
        }
        before_the_write_pass(&mut app);
    }
    assert!(app.is_playing());
    for _ in 0..40 {
        step(&mut app, false);
    }
    assert!(app.auto.latched.is_empty(), "the latch ended with the pass before the locate");
    let to = app.engine.transport.position;
    stop_and_settle(&mut app);
    let now = drawn(&app, a, &AutoParam::Pan(0));
    let kept = after(&pan, to);
    assert!(kept.len() >= 4, "old points after the locate: {kept:?}");
    assert!(kept.iter().all(|p| now.contains(p)), "nothing is written without a new touch: {now:?}");
}

/// Play pressed while a stopped pass still waits for the mix's last reports: a fader held still up to
/// the Stop is written up to where the mix reports its hold ended, as it is without the Play, and the
/// old automation under it is replaced.
///
/// Today `write_pass` ends the waiting pass as soon as playback runs again, so the reports that come
/// after that find no pass and the old points since the fader's last report stay. The same happens
/// without this issue's changes; it is a task on #847.
#[test]
#[ignore = "witness (#847): Play during a stopped pass's wait for its last reports still drops the hold since the last one"]
fn a_play_during_the_wait_for_the_last_reports_keeps_the_hold_before_the_stop() {
    let mut t = T::new();
    t.app.auto.stamps.seam = true;
    t.app.ui.thin_after_write = false;
    let a = t.with_lane();
    for k in 1..=20 {
        set_point(&mut t, a, k * 2_000, -6.0);
    }
    t.app.set_automation_mode(a, AutomationMode::Write).unwrap();
    t.frames(3);
    t.key("Space");
    let serial = *t.app.auto.stamps.pending_for(a).last().expect("Volume is named");
    t.app.auto.stamps.deliver_hand(WriteStamp::applied(serial, a, StampLane::Volume, 4_001));
    t.frames(2);
    t.app.run("transport.stop", json!({})).unwrap();
    t.frames(1);
    assert!(t.app.auto.stamps.is_waiting(), "stopped, the last reports still to come");
    let serial = t.app.engine.session().write_serial;
    t.app.run("transport.play", json!({"from": AGAIN})).unwrap();
    t.frames(1);
    assert!(t.app.is_playing(), "{}", t.app.status);
    for (kind, at) in [(StampKind::End, 20_001), (StampKind::Stopped, 0)] {
        t.app.auto.stamps.deliver_hand(WriteStamp::new(kind, serial, a, StampLane::Volume, at, SourceOrd::new(0)));
    }
    t.frames(4);
    let now = t.points(a, &AutoParam::Volume);
    assert!(!now.iter().any(|p| p.1 == -6.0 && p.0 > 4_002 && p.0 < 20_000), "the hold is written up to its end: {now:?}");
    assert!(now.contains(&(22_000, -6.0)), "and no further: {now:?}");
}
