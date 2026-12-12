#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! ADR 0066 section 8, the clock acceptance case "while recording" until T4: the app, the real
//! Player on the fake MIDI backend and the bytes at the fake device, with time injected as in
//! [`super::app_sync_tests`]. A 50 to 250 BPM sweep through the tempo field's drag while a take
//! records is refused at every step (rule 1.10), and the device following transit's clock stays on
//! transit's beats: one 120 BPM grid from the Start to the Stop, nothing else on the wire between.
use super::app_sync_tests::{Rig, port_json_of};
use crate::host::lifecycle::TransportPhase;
use serde_json::json;
use transit_engine::tempo_lock::TEMPO_LOCKED_RECORDING;
use transit_midi_io::fake::Fake;
use transit_playback::player::midi_out::sync::Status;

const CLOCK: u8 = 0xf8;
const START: u8 = 0xfa;
const STOP: u8 = 0xfc;
/// One output frame of the rig's device (48 kHz), nanoseconds.
const FRAME_NS: f64 = 1e9 / 48_000.0;
/// One clock period at 120 BPM, nanoseconds.
const PERIOD: f64 = 60e9 / (24.0 * 120.0);

/// The sweep while recording: refused at every step, the receiver on one grid throughout. Base
/// failure: none on this branch's base (it guards T1's refusal through the sender); without the
/// refusal (control: `TempoLock` check in the engine's execute returning no lock) the drag
/// re-anchors the transport and the clock's period changes inside the take, which the grid check
/// fails, and the take's map changes, which the tempo check fails.
#[test]
fn a_sweep_while_recording_is_refused_and_the_receiver_stays_on_beat() {
    let fake = Fake::default();
    let out = fake.add_output("Seq");
    let mut r = Rig::new(fake, "sync-record-sweep");
    r.app.ui.midi_sync = serde_json::from_value(json!({"outputs": [{"port": port_json_of(&out),
        "clock": true, "transport": true, "song_position": false, "idle_clock": false, "output_delay_ms": 0.0}]}))
    .unwrap();
    r.until("the port is hosted and acknowledged", |r| {
        r.app.player.as_ref().unwrap().midi_sync_status().ports.first().is_some_and(|p| p.status == Status::Stopped)
    });
    let t = r.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
    r.run("mix.record_arm", json!({"tracks": [t], "value": true})).unwrap();
    r.app.ui.count_in = false;
    r.steps(3);
    r.run("transport.record", json!({})).unwrap();
    r.until("recording", |r| matches!(r.app.lifecycle.phase, TransportPhase::Recording { .. }));
    r.until("the device started", |r| r.bytes(&out).first().is_some_and(|m| m[..] == [START]));
    for _ in 0..20 {
        r.step_through();
    }
    let swept = r.clock.now_ns();
    // The sweep: one drag gesture from 50 to 250 BPM in 4 BPM steps, a frame between steps.
    r.app.status.clear();
    for (i, bpm) in (50..=250).step_by(4).enumerate() {
        assert!(!r.app.set_tempo_at(0, f64::from(bpm), Some("tempo:drag:0")), "step {i}: refused");
        if i == 0 {
            assert_eq!(r.app.status.to_string(), TEMPO_LOCKED_RECORDING, "the gesture says why");
        }
        r.step_through();
    }
    r.app.engine.end_merge();
    assert_eq!(r.app.engine.session().tempo.tempos().iter().map(|e| e.bpm).collect::<Vec<_>>(), vec![120.0], "the map is unchanged");
    assert!(matches!(r.app.lifecycle.phase, TransportPhase::Recording { .. }), "the take records on");
    // More of the take (150 blocks of 512 frames, 1.6 s), so the grid holds over several beats.
    for _ in 0..150 {
        r.step_through();
    }
    r.run("transport.stop", json!({})).unwrap();
    r.until("the device stopped", |r| r.bytes(&out).iter().any(|m| m[..] == [STOP]));
    // The wire: Start, then only Clock bytes, then Stop (no Song Position, no restart).
    let sent = r.clock.sent();
    let start = sent.iter().position(|(_, m)| m[..] == [START]).expect("a Start");
    let stop = sent.iter().position(|(_, m)| m[..] == [STOP]).expect("a Stop");
    assert!(sent[start + 1..stop].iter().all(|(_, m)| m[..] == [CLOCK]), "only Clock between Start and Stop: {:?}", &sent[start..=stop]);
    // One 120 BPM grid from the last Clock before the sweep to the Stop: every Clock within a device
    // frame of the exact crossing, so the receiver's count of clocks equals transit's crossings at
    // every beat and every interval is one period. (The first Clocks after the Record's Start come
    // closer together than a period, before the sweep: a start behavior, not a tempo one, left out.)
    let all: Vec<u64> = sent[start + 1..stop].iter().map(|(t, _)| *t).collect();
    let from = all.iter().rposition(|&t| t < swept).expect("a Clock before the sweep");
    let ticks = &all[from..];
    assert!(ticks.len() > 24 * 4, "at least four beats of Clock through and after the sweep: {}", ticks.len());
    for (k, tick) in ticks.iter().enumerate() {
        let off = (tick - ticks[0]) as f64 - k as f64 * PERIOD;
        assert!(off.abs() <= FRAME_NS + 2.0, "Clock {k} is {off} ns off the 120 BPM grid");
    }
}
