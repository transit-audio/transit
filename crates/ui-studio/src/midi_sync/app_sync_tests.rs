#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Output sync end to end (ADR 0043 amendment 2026-12-07 (2), item 8, 1e integration): the app's
//! own settings commands, the real Player on the fake MIDI backend, and the bytes at the fake
//! device. Time is injected: the device-free Player presents output frame `f` at `T0 + f / 48 kHz`
//! (`Player::present_device_free_by_frame`) and the MIDI output thread runs on a host time this
//! test steps (`Player::enable_midi_stepped_for_test`), kept at the presentation time of the next
//! frame to render, so nothing waits on a real instant. The MIDI threads are real threads: a state
//! they produce is waited for by name through explicit handshakes (a whole output-thread pass, or
//! a named state within a stall bound), never assumed after some frames.
use super::*;
use crate::Services;
use serde_json::json;
use std::time::{Duration, Instant};
use transit_midi_io::PortKey;
use transit_midi_io::fake::Fake;
use transit_playback::player::SteppedMidiClock;

/// The host time output frame 0 presents at, and the MIDI output thread's stepped clock's start.
const T0: u64 = 1_000_000_000;
/// One device-free block's frames.
const BLOCK: u64 = 512;
const START: u8 = 0xfa;
const STOP: u8 = 0xfc;

pub(super) struct Rig {
    pub(super) app: StudioApp,
    pub(super) fake: Fake,
    pub(super) clock: SteppedMidiClock,
    /// Output frames rendered so far.
    frames: u64,
    /// Host steps so far.
    steps: u32,
    /// The settings folder's parent (kept for the rig's life).
    _dir: transit_test_support::TestDir,
}

impl Drop for Rig {
    fn drop(&mut self) {
        transit_playback::Player::present_device_free_by_frame(None);
    }
}

/// The host time presenting output frame `frame` (rounded up to whole nanoseconds).
pub(super) fn host(frame: u64) -> u64 {
    T0 + (frame * 1_000_000_000).div_ceil(48_000)
}

pub(super) fn port_json_of(key: &PortKey) -> Value {
    json!({"backend": key.backend.as_str(), "name": key.name, "ordinal": key.ordinal, "id": key.id})
}

impl Rig {
    /// The app on the device-free Player with MIDI on `fake` (its ports already added) and its
    /// settings folder in a fresh test folder.
    pub(super) fn new(fake: Fake, name: &str) -> Self {
        let dir = transit_test_support::TestDir::new(name);
        std::fs::create_dir_all(dir.join("Autosave")).unwrap();
        let engine = transit_engine::Engine::default();
        let mut player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
        let clock = player.enable_midi_stepped_for_test(fake.io(), T0);
        transit_playback::Player::present_device_free_by_frame(Some(T0));
        let mut app = StudioApp::new(engine, Some(player), Services::default());
        app.autosave_dir = Some(dir.join("Autosave"));
        Self { app, fake, clock, frames: 0, steps: 0, _dir: dir }
    }

    /// One audio block, then one host step, then the output thread's clock at the next frame's
    /// presentation time and one whole pass of it.
    pub(super) fn step(&mut self) {
        if let Some(player) = &self.app.player {
            player.step_device_free();
        }
        self.frames += BLOCK;
        self.steps += 1;
        let now = crate::host::testing::FRAME * self.steps;
        self.app.step_host(now.as_secs_f64(), crate::host::testing::FRAME.as_secs_f64(), now);
        let at = host(self.frames).max(self.clock.now_ns());
        self.clock.step_to(at);
    }

    pub(super) fn steps(&mut self, n: usize) {
        for _ in 0..n {
            self.step();
        }
    }

    /// Steps until `ready`: the state is produced by the MIDI threads, so it is waited for by name.
    pub(super) fn until(&mut self, what: &str, ready: impl Fn(&mut Self) -> bool) {
        // timing: stall-bound ten seconds catches a stuck MIDI thread; success always requires the named state
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready(self) {
            assert!(Instant::now() < deadline, "did not reach: {what} (status: {})", self.app.status);
            self.step();
            std::thread::yield_now();
        }
    }

    pub(super) fn run(&mut self, id: &str, params: Value) -> Result<Value, String> {
        self.app.run(id, params)
    }

    pub(super) fn view(&self) -> SyncView {
        let world = self.app.sync_world();
        self.app.sync_view(&world)
    }

    pub(super) fn output<'a>(view: &'a SyncView, key: &PortKey) -> &'a OutputView {
        view.outputs.iter().find(|o| o.port.same_port(&sync_port!(key))).unwrap_or_else(|| panic!("no row for {key:?}: {:?}", view.outputs))
    }

    /// The status bytes the fake device `key` received, in order.
    pub(super) fn bytes(&self, key: &PortKey) -> Vec<Vec<u8>> {
        self.fake.sent(key)
    }
}

/// The worker's status of the one hosted sync port.
fn worker_port(r: &Rig) -> Option<transit_playback::player::SyncPortStatus> {
    r.app.player.as_ref().unwrap().midi_sync_status().ports.first().cloned()
}

/// Review r1, must-fix 2: a saved output `{backend, id: X, name: "Old"}` now enumerated as `{backend,
/// id: X, name: "New"}` is one port everywhere. It is served with its stored identity and actually
/// sends; its row reads its real state (not "waiting for MIDI output"); a fault it takes (its owed
/// Stop failing while unplugged) shows on its row once it is back, and Resync through the command
/// reaches the worker and is answered (recovered: the sticky Stop, nothing else while stopped).
#[test]
fn a_renamed_identified_port_sends_shows_its_fault_and_is_resynced() {
    let fake = Fake::default();
    let new = fake.add_output_with_id("New", "dev-x");
    let mut r = Rig::new(fake.clone(), "sync-app-renamed");
    r.app.ui.midi_sync =
        serde_json::from_value(json!({"outputs": [{"port": {"backend": "fake", "name": "Old", "id": "dev-x"}, "transport": true}]})).unwrap();
    r.until("the renamed port is hosted and acknowledged", |r| {
        worker_port(r).is_some_and(|p| p.status == transit_playback::player::midi_out::sync::Status::Stopped)
    });
    let view = r.view();
    assert_eq!(view.outputs.len(), 1, "one row for the stored and the enumerated identity: {:?}", view.outputs);
    let row = Rig::output(&view, &new);
    assert_eq!((row.display.as_str(), row.served, row.hosted, row.caption), ("New", true, true, None), "its real state: {row:?}");
    r.run("transport.play", json!({})).unwrap();
    r.until("the device started", |r| r.bytes(&new) == [vec![START]]);
    assert_eq!(Rig::output(&r.view(), &new).caption, None, "running, nothing to say");
    // Unplugged while playing: no longer served, its owed Stop fails, the port faults.
    fake.remove_output(&new);
    r.until("the owed Stop failed and the fault is recorded", |r| {
        r.app.player.as_ref().unwrap().midi_sync_status().records.iter().any(|rec| rec.unresolved)
    });
    r.run("transport.stop", json!({})).unwrap();
    r.until("stopped", |r| !r.app.is_playing());
    let back = fake.add_output_with_id("New", "dev-x");
    r.until("back, served again, its kept fault on the card", |r| Rig::output(&r.view(), &back).caption == Some(Caption::FaultCard));
    let row = Rig::output(&r.view(), &back).clone();
    let (worker, count) = row.fault.expect("the fault identity");
    assert_eq!(row.resync_block, None, "Resync is ready");
    assert_eq!(r.bytes(&back), [vec![STOP]], "the faulted port's sticky Stop, after its guard (the last message it sent was a Start)");
    let reply = r.run("midi.sync_resync", json!({"port": port_json_of(&back)})).unwrap();
    assert_eq!(reply["resync"], json!("requested"));
    r.until("the worker answered the request", |r| Rig::output(&r.view(), &back).last_resync.is_some());
    let row = Rig::output(&r.view(), &back).clone();
    let answered = row.last_resync.unwrap();
    assert_eq!((answered.worker, answered.count, answered.result), (worker, count, ResyncResult::Recovered));
    assert_eq!((row.fault, row.caption), (None, None), "resolved: the card goes");
    r.steps(4);
    assert_eq!(r.bytes(&back), [vec![STOP]], "while stopped nothing more is sent: no Start or Continue");
}
