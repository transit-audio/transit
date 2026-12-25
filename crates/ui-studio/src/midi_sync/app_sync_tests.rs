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
use std::time::Instant;
use transit_midi_io::PortKey;
use transit_midi_io::fake::Fake;
use transit_playback::player::SteppedMidiClock;

/// The host time output frame 0 presents at, and the MIDI output thread's stepped clock's start.
const T0: u64 = 1_000_000_000;
/// One device-free block's frames.
const BLOCK: u64 = 512;
const START: u8 = 0xfa;
const CONTINUE: u8 = 0xfb;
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
    /// When some: every block's left channel, appended by [`Self::step`].
    pub(super) out: Option<Vec<f32>>,
    /// Output frames the host's phase has been Stopped for, before the next block.
    stopped_for: u64,
    /// Consecutive blocks the callback played while the host's phase was Stopped.
    unadopted: u32,
    /// One [`Self::step`]'s output frames ([`BLOCK`] unless the rig was made with another).
    block: u64,
}

/// How long a stop may still sound (its own block and a decaying click blip) before the host's
/// Stopped phase requires silence: 0.1 s.
const STOP_SETTLE: u64 = 4_800;
/// Blocks a followed start may play before the host adopts it as Playing (it observes the
/// callback's published state at its next step).
const ADOPT_BLOCKS: u32 = 2;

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
        Self::with_engine(fake, name, transit_engine::Engine::default())
    }

    /// [`Self::new`] on `engine` (its session as the Player opens it).
    pub(super) fn with_engine(fake: Fake, name: &str, engine: transit_engine::Engine) -> Self {
        let dir = transit_test_support::TestDir::new(name);
        std::fs::create_dir_all(dir.join("Autosave")).unwrap();
        let mut player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
        let clock = player.enable_midi_stepped_for_test(fake.io(), T0);
        transit_playback::Player::present_device_free_by_frame(Some(T0));
        let mut app = StudioApp::new(engine, Some(player), Services::default());
        app.autosave_dir = Some(dir.join("Autosave"));
        Self { app, fake, clock, frames: 0, steps: 0, _dir: dir, out: None, stopped_for: 0, unadopted: 0, block: BLOCK }
    }

    /// [`Self::new`] whose [`Self::step`] renders `block` output frames (a device's callback size).
    pub(super) fn with_block(fake: Fake, name: &str, block: u64) -> Self {
        let mut rig = Self::new(fake, name);
        rig.block = block;
        rig
    }

    /// One audio block, then one host step, then the output thread's clock at the next frame's
    /// presentation time and one whole pass of it.
    pub(super) fn step(&mut self) {
        // The host and the callback never disagree audibly for long, while the output is recorded
        // (sessions of clips, no tails): (1) a host phase Stopped for longer than a stop's settle
        // while the callback is stopped means every sample the callback hands the device is
        // silent, whoever stopped the transport; (2) a callback the master started is adopted by
        // the host (Playing) within ADOPT_BLOCKS blocks: until then the host shows Stopped while
        // transit sounds (the observer's lag; the host submits nothing for a followed start).
        let stopped = self.app.lifecycle.phase == crate::host::lifecycle::TransportPhase::Stopped;
        if let Some(player) = &self.app.player {
            let block = player.step_device_free_output(self.block as usize);
            let callback_playing = player.is_playing();
            if let Some(out) = &mut self.out {
                let settled = stopped && self.stopped_for >= STOP_SETTLE && !callback_playing;
                let loud = block.iter().position(|x| *x != 0.0);
                if settled && let Some(i) = loud {
                    // The panic hook of the app may swallow the assertion's text: said here too.
                    eprintln!(
                        "STOPPED-BUT-SOUNDING: host Stopped {} frames, block at frame {}, sample {i} = {}",
                        self.stopped_for, self.frames, block[i]
                    );
                }
                assert!(
                    !settled || loud.is_none(),
                    "the host's phase is Stopped ({} frames) but the callback emits sound: sample {loud:?} of block at frame {}",
                    self.stopped_for,
                    self.frames
                );
                self.unadopted = if stopped && callback_playing { self.unadopted + 1 } else { 0 };
                if self.unadopted > ADOPT_BLOCKS {
                    eprintln!("UNADOPTED: the callback plays, the host shows Stopped for {} blocks (frame {})", self.unadopted, self.frames);
                }
                assert!(self.unadopted <= ADOPT_BLOCKS, "the callback plays but the host shows Stopped for {} blocks", self.unadopted);
                out.extend(block.iter().step_by(2));
            }
        }
        self.stopped_for = if stopped { self.stopped_for + self.block } else { 0 };
        self.frames += self.block;
        self.steps += 1;
        let now = crate::host::testing::FRAME * self.steps;
        self.app.step_host(now.as_secs_f64(), crate::host::testing::FRAME.as_secs_f64(), now);
        // Every record the block published is read before the clock moves on: at the presentation
        // time of the block's first frame, whenever the real output thread's own passes run.
        self.clock.settle();
        let at = host(self.frames).max(self.clock.now_ns());
        self.clock.step_to(at);
    }

    /// One audio block with no host step, the host being busy.
    pub(super) fn block_alone(&mut self) {
        self.app.player.as_ref().unwrap().step_device_free_frames(self.block as usize);
        self.frames += self.block;
        self.clock.settle();
        let at = host(self.frames).max(self.clock.now_ns());
        self.clock.step_to(at);
    }

    /// [`Self::step`], with the output thread's clock stepped through every deadline due up to the
    /// next frame's presentation time, so each message goes out at its own deadline.
    pub(super) fn step_through(&mut self) {
        if let Some(player) = &self.app.player {
            player.step_device_free();
        }
        self.frames += BLOCK;
        self.steps += 1;
        let now = crate::host::testing::FRAME * self.steps;
        self.app.step_host(now.as_secs_f64(), crate::host::testing::FRAME.as_secs_f64(), now);
        // Every record the block published is read before the clock moves on: at the presentation
        // time of the block's first frame, whenever the real output thread's own passes run.
        self.clock.settle();
        let at = host(self.frames).max(self.clock.now_ns());
        let mut passes = 0;
        while let Some(due) = self.clock.next_due().filter(|&d| d <= at) {
            passes += 1;
            assert!(passes < 256, "the output thread keeps a deadline due at {due} (now {})", self.clock.now_ns());
            self.clock.step_to(due.max(self.clock.now_ns()));
        }
        self.clock.step_to(at);
    }

    /// Output frames rendered so far.
    pub(super) fn frames(&self) -> u64 {
        self.frames
    }

    pub(super) fn steps(&mut self, n: usize) {
        for _ in 0..n {
            self.step();
        }
    }

    /// Steps until `ready`: the state is produced by the MIDI threads, so it is waited for by name.
    /// Only the shared stall bound ends the wait otherwise (`transit_rt::testing::stall`, minutes: a
    /// deadlock guard that a slow but healthy run on a loaded machine never reaches).
    pub(super) fn until(&mut self, what: &str, ready: impl Fn(&mut Self) -> bool) {
        // timing: stall-bound the shared stall bound catches a stuck MIDI thread; success always requires the named state
        let deadline = transit_rt::testing::stall::deadline();
        while !ready(self) {
            if Instant::now() >= deadline {
                transit_rt::testing::stall::stalled(&format!("did not reach: {what} (status: {})", self.app.status));
            }
            self.step();
            std::thread::yield_now();
        }
    }

    /// Steps until the callback plays the session as it now is. It takes a few blocks to adopt one, and
    /// the MIDI threads may have answered every other wait of a set-up before that. A rig's set-up ends
    /// here, so what a test does next (a save refuses until then) does not depend on their schedule.
    pub(super) fn until_session_plays(&mut self) {
        self.until("the callback plays the session", |r| r.app.player.as_ref().unwrap().plays(&r.app.engine.session_arc()));
    }

    /// Waits until the real ingress worker has taken a whole pass begun after this call (two
    /// completed passes past the count read here), so everything delivered to the fake inputs
    /// before it is scanned, followed and published before the next [`Self::step`] runs the
    /// callback. Without it, which block first sees a delivery depends on the worker thread's
    /// schedule (gq8, 2026-12-17: a loaded machine saw a followed Start, Stop and Continue 5 to
    /// 6 Clocks late). Only the shared stall bound ends the wait otherwise.
    pub(super) fn settle_ingress(&mut self) {
        let passes = || self.app.player.as_ref().and_then(transit_playback::Player::midi_ingress_passes_for_test);
        let Some(from) = passes() else { return };
        // timing: stall-bound the shared stall bound catches a stuck ingress worker; success requires the two passes
        let deadline = transit_rt::testing::stall::deadline();
        while passes().is_some_and(|now| now < from + 2) {
            if Instant::now() >= deadline {
                transit_rt::testing::stall::stalled("the MIDI ingress worker took no pass");
            }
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

/// The rig never steps the MIDI clock past records the output worker has not read: `step` settles
/// a whole pass of the worker before it moves the clock, so with the worker held (the test-hooks
/// seam) a step cannot finish and the clock stays where it was; let go, the same step goes through.
/// The held step is cut short by a short stall bound injected for this one wait (the shared stall
/// module's negative-control use), never by a bound of the test's own. Base: holds (the settle
/// added by the rig change). Control: the settle removed from `step` (the clock moves while held).
#[test]
fn the_rig_does_not_step_the_midi_clock_past_records_the_worker_has_not_read() {
    let fake = Fake::default();
    let _out = fake.add_output("Seq");
    let mut r = Rig::new(fake, "sync-rig-held");
    r.steps(2);
    r.app.player.as_ref().unwrap().hold_midi_output_for_test(true);
    transit_rt::testing::stall::until("the output worker held", || r.app.player.as_ref().unwrap().midi_output_held_for_test());
    let before = r.clock.now_ns();
    let held = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        transit_rt::testing::stall::with_bound(std::time::Duration::from_millis(200), || r.step());
    }));
    assert!(held.is_err(), "a step with the worker held does not finish");
    assert_eq!(r.clock.now_ns(), before, "the clock did not move past the records the worker has not read");
    r.app.player.as_ref().unwrap().hold_midi_output_for_test(false);
    r.step();
    assert!(r.clock.now_ns() > before, "let go, the step goes through");
}

/// Song Position `n` as its bytes.
fn spp(n: u16) -> Vec<u8> {
    vec![0xf2, (n & 0x7f) as u8, (n >> 7) as u8]
}

impl Rig {
    /// The guard in force holds `key` (the acknowledged guard-and-cutoff update covering it).
    fn in_force(&self, key: &PortKey) -> bool {
        self.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|v| v.in_force.iter().any(|o| o.same_port(&out_port(&sync_port!(key)))))
    }

    /// One step, asserting the safety rule on its way: while the acknowledged guard does not hold
    /// the port, nothing has been sent to it.
    fn guarded_step(&mut self, key: &PortKey) {
        let held = self.in_force(key);
        self.step();
        if !held && !self.in_force(key) {
            assert!(self.bytes(key).is_empty(), "a sync byte before the acknowledged guard held the port: {:?}", self.bytes(key));
        }
    }

    /// A Drum device (output and input of one device) whose input is open through an armed track's
    /// route, so every guard change is a change of the ingress worker's configuration.
    pub(super) fn drum(name: &str) -> (Self, PortKey) {
        let fake = Fake::default();
        let out = fake.add_output("Drum");
        fake.add_input("Drum");
        let mut r = Rig::new(fake, name);
        let t = r.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        r.run("mix.record_arm", json!({"tracks": [t], "value": true})).unwrap();
        r.until("the device's input is open and routed and its output listed", |r| {
            r.app.player.as_ref().unwrap().midi_status().is_ok_and(|s| s.open_inputs == 1 && s.routes == 1)
                && r.view().outputs.iter().any(|o| o.connected)
        });
        r.until_session_plays();
        (r, out)
    }

    /// Transport on for `key` through the command, then steps until the port is acknowledged.
    fn enable(&mut self, key: &PortKey) {
        self.run("midi.sync_output", json!({"port": port_json_of(key), "transport": true})).unwrap();
        self.until("the port is hosted and its guard acknowledged", |r| {
            r.in_force(key) && worker_port(r).is_some_and(|p| p.status == transit_playback::player::midi_out::sync::Status::Stopped)
        });
    }
}

/// The app, a real Player and the fake device (item 8, 1e integration; review r1, must-fix 3):
/// Transport switched on through the settings command while the guard-and-cutoff update is held
/// (the ingress refusing it): the row says it is being prepared, and playing and stopping send
/// nothing; the acknowledgment lets it act. Then the bytes and their order: a locate to bar 1 while
/// stopped (Song Position 0), play from bar 1 (Start), Stop, a locate to bar 2 while stopped (Song
/// Position 16), continue from there (Song Position 16, Continue), Stop. The step helper asserts on
/// every step that nothing reaches the device before the acknowledged guard holds the port.
#[test]
fn nothing_is_sent_before_the_acknowledged_guard_then_start_stop_and_continue_in_order() {
    let (mut r, out) = Rig::drum("sync-app-guard");
    r.app.player.as_ref().unwrap().refuse_midi_guard_for_test(true);
    r.run("midi.sync_output", json!({"port": port_json_of(&out), "transport": true})).unwrap();
    r.until("the worker hosts the port and requests the guard holding it", |r| {
        worker_port(r).is_some() && r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|v| v.unresolved)
    });
    r.run("transport.play", json!({})).unwrap();
    for _ in 0..30 {
        r.guarded_step(&out);
    }
    assert!(r.app.is_playing());
    r.run("transport.stop", json!({})).unwrap();
    for _ in 0..10 {
        r.guarded_step(&out);
    }
    assert!(r.bytes(&out).is_empty(), "nothing while the guard is unacknowledged: {:?}", r.bytes(&out));
    assert_eq!(worker_port(&r).map(|p| p.status), Some(transit_playback::player::midi_out::sync::Status::GuardPending));
    assert_eq!(Rig::output(&r.view(), &out).caption, Some(Caption::Text(CAPTION_PREPARING)));
    assert_eq!(r.view().inputs[0].route, "blocked", "the device's input is blocked while the change is unacknowledged");
    r.app.player.as_ref().unwrap().refuse_midi_guard_for_test(false);
    r.until("acknowledged", |r| r.in_force(&out));
    r.until("active", |r| worker_port(r).is_some_and(|p| p.status == transit_playback::player::midi_out::sync::Status::Stopped));
    assert_eq!(r.view().inputs[0].route, "suspended", "the device's buttons are suspended while transit sends to it");
    assert_eq!(Rig::output(&r.view(), &out).caption, None);
    r.run("transport.locate", json!({"at": 0})).unwrap();
    r.steps(4);
    r.run("transport.play", json!({})).unwrap();
    r.steps(30);
    r.run("transport.stop", json!({})).unwrap();
    r.steps(6);
    r.run("transport.locate", json!({"at": 96_000})).unwrap();
    r.steps(4);
    r.run("transport.play", json!({})).unwrap();
    r.steps(30);
    r.run("transport.stop", json!({})).unwrap();
    r.steps(6);
    assert_eq!(r.bytes(&out), [spp(0), vec![START], vec![STOP], spp(16), spp(16), vec![CONTINUE], vec![STOP]]);
    // Each message at its stepped instant, in order; none before the acknowledgment.
    let sent = r.clock.sent();
    assert!(sent.windows(2).all(|w| w[0].0 <= w[1].0), "{sent:?}");
}

/// A port switched off while the transport plays gets its owed Stop and nothing after it. The
/// settings command is refused while playing (the stop sentence, nothing changed, nothing sent), so
/// the stored switch is changed directly, as a change reaching the output worker while the device
/// runs: the app serves the port no more, the worker sends the owed Stop, frees the slot, and nothing
/// follows, also when transit stops and plays again.
#[test]
fn a_port_switched_off_while_playing_gets_its_owed_stop_and_nothing_after() {
    let (mut r, out) = Rig::drum("sync-app-off");
    r.enable(&out);
    r.run("transport.play", json!({})).unwrap();
    r.until("the device started", |r| r.bytes(&out) == [vec![START]]);
    assert_eq!(
        r.run("midi.sync_output", json!({"port": port_json_of(&out), "transport": false})).unwrap_err(),
        "Stop the transport and finish pending work before changing sync settings."
    );
    r.steps(4);
    assert_eq!(r.bytes(&out), [vec![START]], "the refused command changed nothing");
    r.app.ui.midi_sync.outputs.clear();
    r.until("the owed Stop went out and the slot is free", |r| r.bytes(&out) == [vec![START], vec![STOP]] && worker_port(r).is_none());
    r.steps(20);
    r.run("transport.stop", json!({})).unwrap();
    r.steps(6);
    r.run("transport.play", json!({})).unwrap();
    r.steps(20);
    assert_eq!(r.bytes(&out), [vec![START], vec![STOP]], "nothing after the owed Stop");
}

/// Session replacement while the device runs (hardware check 10): the replacement stops it once,
/// nothing jumps afterwards, the stored sync settings stay and the port stays served; the new
/// session's play starts it again from bar 1.
#[test]
fn a_session_replacement_stops_the_device_once_and_keeps_the_settings() {
    let (mut r, out) = Rig::drum("sync-app-session");
    r.enable(&out);
    r.run("transport.play", json!({})).unwrap();
    r.until("the device started", |r| r.bytes(&out) == [vec![START]]);
    r.steps(10);
    r.run("session.new", json!({})).unwrap();
    r.until("the replacement stopped the device", |r| r.bytes(&out).len() > 1);
    r.steps(20);
    assert!(!r.app.is_playing());
    assert_eq!(r.bytes(&out)[..2], [vec![START], vec![STOP]]);
    assert!(r.bytes(&out)[2..].iter().all(|m| m[0] == 0xf2), "after the Stop only a stopped Song Position may follow: {:?}", r.bytes(&out));
    assert!(r.app.ui.midi_sync.output(&sync_port!(&out)).is_some_and(|o| o.transport), "machine preferences are kept");
    assert!(Rig::output(&r.view(), &out).served);
    let before = r.bytes(&out).len();
    r.run("transport.play", json!({"from": 0})).unwrap();
    r.until("the new session starts the device", |r| r.bytes(&out).len() > before);
    r.steps(4);
    assert_eq!(r.bytes(&out)[before..], [vec![START]], "from bar 1");
}

/// A real-time render (faked writer, real transport): the render's Play starts the device (from
/// its lead-in before bar 1: held stopped, then Song Position and Continue at the first qualifying
/// sixteenth) and its capture-complete Stop stops it; while it runs and until it settles, sync changes and Resync are
/// refused with the render's text and change nothing; once settled nothing more is sent and sync
/// changes are accepted again.
#[test]
fn a_realtime_render_starts_and_stops_the_device_and_fences_sync_until_it_settles() {
    let (mut r, out) = Rig::drum("sync-app-render");
    r.enable(&out);
    // Something that needs real time: an external instrument (its MIDI port is not connected here)
    // with a clip, as the render tests use.
    r.app.engine.set_io_map(transit_model::IoMap::for_device("ASIO", "Focusrite USB ASIO", 2, 2));
    let track = r.run("track.new", json!({"kind": "instrument", "name": "Model D"})).unwrap()["tracks"][0].as_u64().unwrap();
    r.run("instrument.external", json!({"track": track, "port": {"backend": "winmm", "name": "MODEL D"}, "return": "In 1", "manual_ms": 20.0}))
        .unwrap();
    r.run("midi.new_clip", json!({"tracks": [track], "start": 0, "end": 192_000})).unwrap();
    r.steps(3);
    r.app.finish.realtime.fake = Some(crate::finish::FakeRender::default());
    let path = r._dir.join("mix.wav").to_string_lossy().into_owned();
    r.run("file.bounce_mix", json!({"path": path, "mode": "realtime"})).unwrap();
    // The render starts before bar 1 (its lead-in): the device is held stopped until transit
    // re-enters bar 1, then starts at the first qualifying sixteenth with Song Position, Continue.
    r.until("the render's Play started the device", |r| r.bytes(&out).len() >= 2);
    let started = r.bytes(&out);
    assert!(started.len() == 2 && started[0][0] == 0xf2 && started[1] == [CONTINUE], "{started:?}");
    let rendering = crate::finish::REALTIME_REFUSED_TRANSPORT;
    assert_eq!(r.run("midi.sync_output", json!({"port": port_json_of(&out), "delay_ms": 5.0})).unwrap_err(), rendering);
    assert_eq!(r.run("midi.sync_resync", json!({"port": port_json_of(&out)})).unwrap_err(), rendering);
    r.app.finish.realtime.fake.as_mut().unwrap().captured = true;
    r.until("the render's Stop stopped the device", |r| r.bytes(&out).len() > 2);
    assert_eq!(r.bytes(&out)[2..], [vec![STOP]]);
    assert_eq!(r.run("midi.sync_output", json!({"port": port_json_of(&out), "delay_ms": 5.0})).unwrap_err(), rendering, "until it settles");
    r.app.finish.realtime.fake.as_mut().unwrap().result =
        Some(Ok(transit_playback::realtime_render::Rendered { frames: 48_000, latency: 0, peak: 0.5 }));
    r.until("settled", |r| r.app.lifecycle.phase == crate::host::lifecycle::TransportPhase::Stopped);
    r.steps(10);
    assert_eq!(r.bytes(&out)[2..], [vec![STOP]], "nothing after the settlement");
    r.run("midi.sync_output", json!({"port": port_json_of(&out), "delay_ms": 5.0})).unwrap();
}
