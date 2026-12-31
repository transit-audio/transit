#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Idle clock's tempo end to end (ADR 0043 section 5, "Idle grid"; slice 2): the app, the real
//! Player on the fake MIDI backend and the clock bytes at the fake device, with time injected as in
//! [`super::app_sync_tests`]. With the transport stopped and Clock and Idle clock on, the device
//! receives Clock bytes, and a tempo edited through the tempo field's own path changes their period
//! to the new tempo's from the next tick, from a fresh launch and after a Play then Stop.
use super::app_sync_tests::{Rig, port_json_of};
use serde_json::json;
use transit_midi_io::PortKey;
use transit_midi_io::fake::Fake;
use transit_playback::player::midi_out::sync::Status;

const CLOCK: u8 = 0xf8;
const START: u8 = 0xfa;
const STOP: u8 = 0xfc;

/// One clock period at `bpm`, nanoseconds.
fn period(bpm: f64) -> f64 {
    60e9 / (24.0 * bpm)
}

impl Rig {
    /// A device with an output only, every sync switch on (the settings file of the report:
    /// Clock, Transport, Song Position on locate and Idle clock, delay 0), hosted and acknowledged.
    fn sync_all(name: &str) -> (Self, PortKey) {
        let fake = Fake::default();
        let out = fake.add_output("Seq");
        let mut r = Rig::new(fake, name);
        r.app.ui.midi_sync = serde_json::from_value(json!({"outputs": [{"port": port_json_of(&out),
            "clock": true, "transport": true, "song_position": true, "idle_clock": true, "output_delay_ms": 0.0}]}))
        .unwrap();
        r.until("the port is hosted and acknowledged", |r| {
            r.app.player.as_ref().unwrap().midi_sync_status().ports.first().is_some_and(|p| p.status == Status::Stopped)
        });
        r.until_session_plays();
        (r, out)
    }

    /// The tempo field's edit: the tempo event in effect at the playhead set to `bpm`, one undo step.
    fn type_tempo(&mut self, bpm: f64) {
        let g = crate::tempo_edit::governing_tempo(&self.app);
        assert!(self.app.set_tempo_at(g.tick, bpm, None), "the tempo changed");
    }

    /// Steps `n` frames, each message at its own deadline.
    fn through(&mut self, n: usize) {
        for _ in 0..n {
            self.step_through();
        }
    }

    /// The stepped instants of every Clock byte sent after `after`.
    fn clocks_after(&self, after: u64) -> Vec<u64> {
        self.clock.sent().into_iter().filter(|(t, m)| *t > after && m[..] == [CLOCK]).map(|(t, _)| t).collect()
    }

    /// The stepped instant of the last message sent (0 when none).
    fn last_sent(&self) -> u64 {
        self.clock.sent().last().map_or(0, |(t, _)| *t)
    }
}

/// One output frame of the rig's device (48 kHz), nanoseconds.
const FRAME_NS: f64 = 1e9 / 48_000.0;

/// Every Clock is on one grid at `bpm` with nothing accumulated: each instant is within one device
/// frame of the exact crossing `ticks[0] + k` periods, so every interval is one period within a
/// frame (with the device clock observed, an idle deadline is the first device frame at or after
/// its exact crossing, mapped to host time and rounded up: ADR 0043 amendment 2026-12-09 (3), item
/// 2), plus 2 ns for the mapping's rounding.
fn assert_periods(ticks: &[u64], bpm: f64, what: &str) {
    assert!(ticks.len() >= 4, "{what}: at least four Clock bytes, got {ticks:?}");
    let want = period(bpm);
    for w in ticks.windows(2) {
        let got = (w[1] - w[0]) as f64;
        assert!((got - want).abs() <= FRAME_NS + 2.0, "{what}: interval {got} ns, want {want} ns at {bpm} BPM; ticks {ticks:?}");
    }
    for (k, t) in ticks.iter().enumerate() {
        let off = (t - ticks[0]) as f64 - k as f64 * want;
        assert!(off.abs() <= FRAME_NS + 2.0, "{what}: Clock {k} is {off} ns off the grid at {bpm} BPM; ticks {ticks:?}");
    }
}

/// From a fresh launch with no Play yet: stopped, Idle clock sends Clock bytes at the session tempo
/// (120 BPM), and a tempo typed while stopped changes their period to the new tempo's.
#[test]
fn idle_clock_follows_a_tempo_edit_while_stopped_from_a_fresh_launch() {
    let (mut r, out) = Rig::sync_all("sync-idle-tempo-fresh");
    r.through(20);
    let mark = r.last_sent();
    r.through(20);
    assert_periods(&r.clocks_after(mark), 120.0, "idle at the session tempo");
    r.type_tempo(90.0);
    // One frame for the edit to reach the worker and the tick after it to latch the new period.
    r.through(10);
    let mark = r.last_sent();
    r.through(20);
    assert_periods(&r.clocks_after(mark), 90.0, "idle after the tempo edit");
    assert!(r.bytes(&out).iter().all(|m| m[..] == [CLOCK] || m[0] == 0xf2), "only Clock (and a stopped Song Position) while stopped");
}

/// After a Play then Stop: the idle clock after the Stop is at the session tempo, and a tempo typed
/// while stopped changes its period.
#[test]
fn idle_clock_follows_a_tempo_edit_after_a_play_and_stop() {
    let (mut r, out) = Rig::sync_all("sync-idle-tempo-after-stop");
    r.through(4);
    r.run("transport.play", json!({})).unwrap();
    r.until("the device started", |r| r.bytes(&out).iter().any(|m| m[..] == [START]));
    r.through(30);
    r.run("transport.stop", json!({})).unwrap();
    r.until("the device stopped", |r| r.bytes(&out).iter().any(|m| m[..] == [STOP]));
    r.through(10);
    let mark = r.last_sent();
    r.through(20);
    assert_periods(&r.clocks_after(mark), 120.0, "idle after the Stop");
    r.type_tempo(150.0);
    r.through(10);
    let mark = r.last_sent();
    r.through(20);
    assert_periods(&r.clocks_after(mark), 150.0, "idle after the tempo edit");
}

/// A tempo typed while stopped, then Play for a few ticks, then Stop: every Clock after the Start
/// is at the new tempo, and so is the idle clock after the Stop.
#[test]
fn a_tempo_typed_while_stopped_times_the_next_run_and_the_idle_clock_after_it() {
    let (mut r, out) = Rig::sync_all("sync-idle-tempo-run");
    r.through(10);
    r.type_tempo(100.0);
    r.through(10);
    r.run("transport.play", json!({})).unwrap();
    r.until("the device started", |r| r.bytes(&out).iter().any(|m| m[..] == [START]));
    let start = r.clock.sent().iter().rev().find(|(_, m)| m[..] == [START]).unwrap().0;
    r.through(30);
    r.run("transport.stop", json!({})).unwrap();
    r.until("the device stopped", |r| r.bytes(&out).iter().any(|m| m[..] == [STOP]));
    let stop = r.clock.sent().iter().rev().find(|(_, m)| m[..] == [STOP]).unwrap().0;
    let running: Vec<u64> = r.clocks_after(start).into_iter().filter(|&t| t < stop).collect();
    // This rig has no output latency, so every start is late by up to a block: the run's first
    // ticks catch up (each held half a period after the one before) and are on their deadlines
    // from the third on. None is at the old tempo's period.
    assert!(running.windows(2).all(|w| ((w[1] - w[0]) as f64 - period(120.0)).abs() > 1.0), "an old-tempo interval: {running:?}");
    assert_periods(&running[2..], 100.0, "running after the Start");
    r.through(10);
    let mark = r.last_sent();
    r.through(20);
    assert_periods(&r.clocks_after(mark), 100.0, "idle after the Stop");
}

impl Rig {
    /// Lets a change settle (10 frames), then asserts the idle Clock bytes of the next 20 frames are
    /// at `bpm`.
    fn idle_at(&mut self, bpm: f64, what: &str) {
        self.through(10);
        let mark = self.last_sent();
        self.through(20);
        assert_periods(&self.clocks_after(mark), bpm, what);
    }
}

/// Neighbors of a tempo edit while stopped: a stopped locate into a region of another tempo and
/// back, undo and redo of a tempo edit, and a session replaced while stopped.
#[test]
fn idle_clock_follows_locates_undo_redo_and_a_new_session_while_stopped() {
    let (mut r, _out) = Rig::sync_all("sync-idle-tempo-neighbors");
    r.idle_at(120.0, "fresh");
    // 90 BPM from bar 3 (two 4/4 bars at 120 BPM are 192000 samples).
    r.run("event.tempo", json!({"bpm": 90.0, "at": 192_000})).unwrap();
    r.idle_at(120.0, "a tempo change after the stopped position leaves it");
    r.run("transport.locate", json!({"at": 200_000})).unwrap();
    r.idle_at(90.0, "a stopped locate into the 90 BPM region");
    r.run("transport.locate", json!({"at": 0})).unwrap();
    r.idle_at(120.0, "a stopped locate back to bar 1");
    r.type_tempo(140.0);
    r.idle_at(140.0, "typed");
    r.run("edit.undo", json!({})).unwrap();
    r.idle_at(120.0, "undo");
    r.run("edit.redo", json!({})).unwrap();
    r.idle_at(140.0, "redo");
    r.run("session.new", json!({})).unwrap();
    r.idle_at(120.0, "a new session");
}

/// Clock switched on while stopped through the settings command (Idle clock already on): idle
/// Clock bytes at the session tempo at once, and a tempo typed then changes their period.
#[test]
fn idle_clock_starts_when_clock_is_turned_on_while_stopped_and_follows_a_tempo_edit() {
    let fake = Fake::default();
    let out = fake.add_output("Seq");
    let mut r = Rig::new(fake, "sync-idle-tempo-clock-on");
    r.app.ui.midi_sync = serde_json::from_value(json!({"outputs": [{"port": port_json_of(&out), "transport": true, "idle_clock": true}]})).unwrap();
    r.until("the port is hosted and acknowledged", |r| {
        r.app.player.as_ref().unwrap().midi_sync_status().ports.first().is_some_and(|p| p.status == Status::Stopped)
    });
    r.through(20);
    assert!(r.clocks_after(0).is_empty(), "no Clock while Clock is off");
    r.run("midi.sync_output", json!({"port": port_json_of(&out), "clock": true})).unwrap();
    r.idle_at(120.0, "Clock turned on while stopped");
    r.type_tempo(75.0);
    r.idle_at(75.0, "typed");
}

/// A tempo gesture (wheel or drag: several edits merged into one undo step, one per frame) while
/// stopped: the idle clock ends at the gesture's last tempo.
#[test]
fn idle_clock_follows_a_tempo_gesture_while_stopped() {
    let (mut r, _out) = Rig::sync_all("sync-idle-tempo-gesture");
    r.idle_at(120.0, "fresh");
    let g = crate::tempo_edit::governing_tempo(&r.app);
    for bpm in [121.0, 123.0, 126.0, 130.0] {
        assert!(r.app.set_tempo_at(g.tick, bpm, Some("tempo:wheel:0")));
        r.through(1);
    }
    r.app.engine.end_merge();
    r.idle_at(130.0, "the gesture's last tempo");
}

/// A device whose input is open through an armed track's route (its buttons suspended while transit
/// sends to it), every sync switch on: idle Clock while stopped follows a typed tempo.
#[test]
fn idle_clock_follows_a_tempo_edit_on_a_device_with_its_input_open() {
    let (mut r, out) = Rig::drum("sync-idle-tempo-drum");
    r.run("midi.sync_output", json!({"port": port_json_of(&out), "transport": true, "song_position": true, "clock": true, "idle_clock": true}))
        .unwrap();
    r.until("the port is hosted and acknowledged", |r| {
        r.app.player.as_ref().unwrap().midi_sync_status().ports.first().is_some_and(|p| p.status == Status::Stopped)
    });
    r.idle_at(120.0, "fresh");
    r.type_tempo(96.0);
    r.idle_at(96.0, "typed");
}
