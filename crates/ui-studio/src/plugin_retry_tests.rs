//! Issue #82 (escape E48): what a hosted plug-in's slot says while it loads (no Retry since ADR 0018
//! amendment D.2; the file keeps its name for the records that cite it). A real
//! device-free Player whose hosted instances are made on a real plug-in host thread by a factory
//! the test holds (a heavy instrument on a loaded machine); the display budget runs on a manual
//! clock where the text is checked to the second.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Services, StudioApp};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use transit_model::{Insert, TrackId};
use transit_playback::{Clock, Factory, PluginTestHooks};
use transit_plugin_host::{Config, Host};

/// The id the session names: a CLAP id, so the card reads "CLAP instrument" once it is live and
/// the stored state reaches the factory. The factory makes the built-in synth for it.
const HOSTED: &str = "clap:transit.test.retry82";
const SLOT: usize = transit_mix::INSTRUMENT_SLOT;
/// A second hosted plug-in, made by the same factory, for a test that must tell two apart.
const WAITING: &str = "clap:transit.test.waiting";

#[derive(Default)]
struct Gate {
    calls: AtomicUsize,
    states: Mutex<Vec<Option<Vec<u8>>>>,
    open: Mutex<bool>,
    opened: Condvar,
    /// The plug-ins made from now on report their activation through `refused` (ADR 0018 E.4,
    /// live use).
    refuse: std::sync::atomic::AtomicBool,
    /// Their shared activation flag, as a format keeps it: set while the last activation was
    /// refused.
    refused: Arc<std::sync::atomic::AtomicBool>,
}

/// A made plug-in whose activation result is the test's flag (as a hosted plug-in whose `activate`
/// failed or later succeeded).
struct Refuses(Box<dyn transit_dsp::Plugin>, Arc<std::sync::atomic::AtomicBool>);

impl transit_dsp::Plugin for Refuses {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.0.info()
    }
    fn prepare(&mut self, sr: f32, max_block: usize, channels: usize) {
        self.0.prepare(sr, max_block, channels);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        self.0.set_param(id, value)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.0.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        for c in io.iter_mut() {
            c.iter_mut().take(frames).for_each(|s| *s = 0.0);
        }
    }
    fn refused_activation(&self) -> bool {
        self.1.load(Ordering::SeqCst)
    }
    fn activation_refusal(&self) -> Option<Arc<std::sync::atomic::AtomicBool>> {
        Some(Arc::clone(&self.1))
    }
}

impl Gate {
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.opened.notify_all();
    }
}

/// A factory whose first `hold` creations wait until the gate opens.
fn gated(gate: &Arc<Gate>, hold: usize) -> Factory {
    let gate = Arc::clone(gate);
    Arc::new(move |spec: &transit_mix::InstanceSpec| {
        let n = gate.calls.fetch_add(1, Ordering::SeqCst);
        gate.states.lock().unwrap().push(spec.state.as_deref().map(<[u8]>::to_vec));
        if n < hold {
            let mut open = gate.open.lock().unwrap();
            while !*open {
                open = gate.opened.wait(open).unwrap();
            }
        }
        let made = transit_mix::create_instance("macro_oscillator", None, 48_000.0, 512, spec.ch)?;
        if gate.refuse.load(Ordering::SeqCst) {
            return Some(transit_mix::NewInstance { plugin: Box::new(Refuses(made.plugin, Arc::clone(&gate.refused))), ..made });
        }
        Some(made)
    })
}

struct T {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    gate: Arc<Gate>,
}

impl Drop for T {
    fn drop(&mut self) {
        // Held creations return, so their host threads finish.
        self.gate.open();
    }
}

impl T {
    /// An app with a device-free player whose hosted plug-ins (`HOSTED`) are made by a factory
    /// holding its first `hold` creations, on a host with `timeout` and `creation`; the display
    /// budget is `slow_after` on `clock`.
    fn new(timeout: Duration, creation: Duration, clock: Clock, slow_after: Duration, hold: usize) -> T {
        let engine = transit_engine::Engine::default();
        let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
        let gate = Arc::new(Gate::default());
        player.set_plugin_test_hooks(PluginTestHooks {
            host: Host::new(Config { timeout, creation_timeout: creation, inline: false, ..Config::default() }),
            factory: gated(&gate, hold),
            deferred: Arc::new(|id: &str| id == HOSTED || id == WAITING),
            clock,
            slow_after,
        });
        let mut app = StudioApp::new(engine, Some(player), Services::default());
        app.ui.show_mixer = true;
        app.ui.show_devices = true;
        let mut t = T { app, ctx: egui::Context::default(), time: 0.0, gate };
        t.frames(3);
        t
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.app.player.as_ref().unwrap().step_device_free();
            self.time += 1.0 / 60.0;
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))),
                time: Some(self.time),
                ..Default::default()
            };
            self.app.raw_input_hook(&mut raw);
            let app = &mut self.app;
            let mut out = self.ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            out.textures_delta.clear();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Frames until `done`, at most `limit`; whether it came true.
    fn frames_until(&mut self, limit: Duration, done: impl Fn(&T) -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < limit {
            if done(self) {
                return true;
            }
            self.frames(1);
        }
        done(self)
    }

    fn send(&mut self, id: &str, p: Value) {
        let (req, _rx) = crate::ControlRequest::new(id, p);
        let ctx = egui::Context::default();
        let _ = crate::control::handle_for_test(&mut self.app, &ctx, &req);
        self.frames(8);
    }

    fn click(&mut self, r: [f32; 4], right: bool) {
        let (x, y) = ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
        self.send("ui.click", json!({"x": x, "y": y, "button": if right { "right" } else { "left" }}));
    }

    /// The not-responding message is a modal over everything (#770): Later answers it, so the
    /// card, the mixer row and the status line behind it take clicks again. One Later per stuck
    /// host thread: the message names one thread at a time.
    fn later(&mut self) {
        let mut answered = 0;
        while let Some(later) = self.app.host_hang.layout.later {
            assert!(answered < 4, "the message keeps coming back: {:?}", self.app.host_hang.layout.lines);
            self.click(later, false);
            self.frames(3);
            answered += 1;
        }
        assert!(answered > 0, "the not-responding message showed, with Later");
    }

    /// A new track of `kind`, focused (its device chain shows).
    fn track(&mut self, kind: &str) -> TrackId {
        let r = self.app.run("track.new", json!({"kind": kind})).unwrap();
        let t = TrackId(r["tracks"][0].as_u64().unwrap());
        self.app.focus(t);
        self.frames(3);
        t
    }

    /// Puts the hosted plug-in, with stored state `state`, in `t`'s instrument slot or insert
    /// `slot`, as a reopened session holds it.
    fn host_plugin(&mut self, t: TrackId, slot: Option<usize>, state: &[u8]) {
        self.host_plugin_as(HOSTED, t, slot, state);
    }

    /// [`Self::host_plugin`] for plug-in `id`.
    fn host_plugin_as(&mut self, id: &str, t: TrackId, slot: Option<usize>, state: &[u8]) {
        let mut insert = Insert::new(id);
        insert.state = Some(transit_model::b64::encode(state));
        let s = self.app.engine.session_mut();
        let tr = s.track_mut(t).unwrap();
        match slot {
            Some(i) => tr.mixer.inserts[i] = Some(insert),
            None => tr.instrument = Some(insert),
        }
    }

    /// The focused track's instrument card.
    fn card(&self) -> crate::mixer::DeviceCard {
        self.app.mixer.devices.cards.iter().find(|c| c.slot.is_none()).cloned().expect("an instrument card")
    }

    fn row(&self, t: TrackId, slot: usize) -> crate::mixer::InsertRow {
        let strip = self.app.mixer.layout.strips.iter().find(|s| s.track == t.0).expect("a strip");
        strip.inserts.iter().find(|r| r.slot == slot).cloned().expect("an insert row")
    }

    fn stuck(&self, t: TrackId, slot: usize) -> bool {
        self.app.player.as_ref().unwrap().stuck(t, slot)
    }

    fn bound(&self, t: TrackId, slot: usize) -> bool {
        self.app.player.as_ref().unwrap().live_name(t, slot).is_some()
    }

    /// Whether the hosted plug-in has been taken into a plan (its load time is remembered). Not
    /// `bound`: an instrument track starts with the built-in synth, which stays live in the slot
    /// while the hosted one loads (the compile waits for it, #56), so `bound` holds from the start.
    fn hosted_taken(&self) -> bool {
        self.app.last_load_time(HOSTED).is_some()
    }
}

/// A clock the test moves by hand.
#[derive(Clone)]
struct ManualClock {
    base: Instant,
    offset_ms: Arc<AtomicU64>,
}

impl ManualClock {
    fn new() -> ManualClock {
        ManualClock { base: Instant::now(), offset_ms: Arc::new(AtomicU64::new(0)) }
    }
    fn clock(&self) -> Clock {
        let c = self.clone();
        Arc::new(move || c.base + Duration::from_millis(c.offset_ms.load(Ordering::SeqCst)))
    }
    fn advance(&self, by: Duration) {
        self.offset_ms.fetch_add(u64::try_from(by.as_millis()).unwrap(), Ordering::SeqCst);
    }
}

/// Issue #82: the card reads "Loading…", then "Loading… (slow) 11 s" past the 10 s display
/// budget, then the plug-in's kind once the late instance is adopted; nothing reads "Not
/// responding" and nothing is made twice.
#[test]
fn the_slot_reads_loading_then_slow_then_the_plug_in_once_the_late_instance_is_adopted() {
    let clock = ManualClock::new();
    let mut t = T::new(Duration::from_millis(100), Duration::from_secs(60), clock.clock(), Duration::from_secs(10), 1);
    let track = t.track("instrument");
    t.host_plugin(track, None, &[3]);
    let mut seen: Vec<String> = Vec::new();
    let note = |t: &T, seen: &mut Vec<String>| {
        let status = t.card().status;
        if (!seen.is_empty() || status == crate::devices::LOADING) && seen.last() != Some(&status) {
            seen.push(status);
        }
    };
    let gate = Arc::clone(&t.gate);
    assert!(t.frames_until(Duration::from_secs(10), |t| t.card().status == crate::devices::LOADING && gate.calls() == 1));
    note(&t, &mut seen);
    clock.advance(Duration::from_secs(11));
    t.frames(2);
    note(&t, &mut seen);
    assert_eq!(t.card().status, "Loading… (slow) 11 s");
    assert!(!t.card().editor_enabled, "no editor while it loads");
    t.gate.open();
    assert!(t.frames_until(Duration::from_secs(10), |t| t.bound(track, SLOT) && t.card().status == "CLAP instrument"));
    note(&t, &mut seen);
    assert_eq!(seen, ["Loading…", "Loading… (slow) 11 s", "CLAP instrument"]);
    assert_eq!(t.gate.calls(), 1, "the late instance was adopted, not made again");
    assert!(!t.app.status.contains("not responding"), "{}", t.app.status);
}

/// Issue #82 and ADR 0018 amendment D.2: a creation past the host's creation budget reads "Not
/// responding" on the card and the status line names it, with no Retry anywhere (no button, no
/// context-menu entry, no "Retry all"); when the creation returns, the slot loads by itself with its
/// stored state, made once.
/// Base failure: the card had a Retry button and the status line said "Retry on its slot loads it
/// again". Negative control: put the card's Retry context entry back: the menu lists "Retry".
#[test]
fn a_not_responding_slot_has_no_retry_and_loads_when_its_creation_returns() {
    let mut t = T::new(Duration::from_millis(100), Duration::from_millis(400), Arc::new(Instant::now), Duration::from_millis(150), 1);
    let keys = t.track("instrument");
    t.host_plugin(keys, None, &[1]);
    t.app.focus(keys);
    assert!(t.frames_until(Duration::from_secs(10), |t| t.stuck(keys, SLOT)), "it reads Not responding");
    t.frames(2);
    let name = t.app.plugin_name(HOSTED, true);
    assert!(
        t.app.status.contains(&format!("{name} is not responding (it has not finished loading); it loads when the plug-in host returns")),
        "{}",
        t.app.status
    );
    let card = t.card();
    assert_eq!(card.status, crate::devices::NOT_RESPONDING);
    let history = |t: &mut T| t.app.engine.execute("engine.history", &json!({})).unwrap()["undo"].as_array().unwrap().len();
    let undo = history(&mut t);
    t.later();
    t.click(card.rect, true);
    assert!(!t.app.mixer.devices.menu.iter().chain(&t.app.mixer.layout.menu).any(|m| m.label == "Retry"), "no Retry entry anywhere");
    assert!(t.app.engine.execute("plugin.retry", &json!({"track": keys.0, "slot": "instrument"})).is_err(), "the command is gone");
    // The held creation returns: the slot loads by itself, with its stored state.
    t.gate.open();
    assert!(t.frames_until(Duration::from_secs(10), |t| t.hosted_taken() && !t.stuck(keys, SLOT)), "it loaded when the call returned");
    assert_eq!(t.card().status, "CLAP instrument");
    assert_eq!(t.gate.calls(), 1, "made once");
    assert_eq!(*t.gate.states.lock().unwrap(), vec![Some(vec![1])], "with its stored state");
    assert_eq!(history(&mut t), undo, "nothing was an undo step");
}

/// ADR 0018 E.4 in live use (ruling D1, 2026-12-12): a hosted plug-in that refused to activate when
/// it was made is said on its slot: the device card and the mixer row read "Could not start", and the
/// tip names the plug-in and says it renders silent.
/// Base failure: the slot read its kind ("CLAP instrument") and the row nothing; the refusal was only
/// logged. Negative control: `Handles::capture_stored` storing `could_not_start: false`: the card
/// reads "CLAP instrument".
#[test]
fn a_plug_in_that_refused_to_activate_reads_could_not_start_on_its_card_and_row() {
    let mut t = T::new(Duration::from_secs(10), Duration::from_secs(20), Arc::new(Instant::now), Duration::from_secs(10), 0);
    t.gate.refuse.store(true, Ordering::SeqCst);
    t.gate.refused.store(true, Ordering::SeqCst);
    let keys = t.track("instrument");
    t.host_plugin(keys, None, &[1]);
    let fx = t.track("audio");
    t.host_plugin(fx, Some(0), &[2]);
    t.app.ui.mixer_full = true;
    t.app.focus(keys);
    assert!(
        t.frames_until(Duration::from_secs(10), |t| {
            let p = t.app.player.as_ref().unwrap();
            p.could_not_start(keys, SLOT) && p.could_not_start(fx, 0)
        }),
        "both refused"
    );
    t.frames(3);
    assert_eq!(t.card().status, crate::devices::COULD_NOT_START);
    assert!(t.row(fx, 0).status.ends_with(crate::devices::COULD_NOT_START), "{}", t.row(fx, 0).status);
    let name = t.app.plugin_name(HOSTED, true);
    assert_eq!(
        crate::devices::could_not_start_tip(&name),
        format!(
            "{name} could not start: it refused to activate, so its slot renders silent. Remove or replace it, or reopen the session to try again."
        )
    );
}

/// Issue #75 follow-up: the Play button pulses only while the wait is on the normal path. A
/// pending request or a load inside the display budget pulses; a slow load turns it steady with
/// the plug-in named in the tooltip; the pulse is back, and then Play itself, once the load ends.
#[test]
fn play_pulses_while_loading_is_normal_and_goes_steady_once_the_load_is_slow() {
    let clock = ManualClock::new();
    let mut t = T::new(Duration::from_millis(100), Duration::from_secs(60), clock.clock(), Duration::from_secs(10), 1);
    let track = t.track("instrument");
    t.host_plugin(track, None, &[3]);
    let gate = Arc::clone(&t.gate);
    assert!(t.frames_until(Duration::from_secs(10), |t| t.card().status == crate::devices::LOADING && gate.calls() == 1));
    assert_eq!(t.app.transport_wait(), Some(("Waiting for plug-ins to load".to_string(), true)), "normal load: pulse");
    crate::host::testing::set_play_pending(&mut t.app, true);
    assert_eq!(t.app.transport_wait(), Some(("Play pending".to_string(), true)), "normal pending: pulse");
    crate::host::testing::set_play_pending(&mut t.app, false);
    clock.advance(Duration::from_secs(11));
    t.frames(2);
    let name = t.app.plugin_name(HOSTED, true);
    let slow = Some((format!("Waiting for {name} to load (slow)"), false));
    assert_eq!(t.app.transport_wait(), slow, "slow load: steady with the reason");
    crate::host::testing::set_play_pending(&mut t.app, true);
    assert_eq!(t.app.transport_wait(), slow, "slow load with Play pending: steady too");
    crate::host::testing::set_play_pending(&mut t.app, false);
    t.gate.open();
    assert!(t.frames_until(Duration::from_secs(10), |t| t.hosted_taken()));
    t.frames(2);
    assert_eq!(t.app.transport_wait(), None, "loaded: Play is ready again");
}

/// Issue #75 follow-up: with Play pending on a plug-in that is not responding, the button is
/// steady and the tooltip says it loads when the plug-in host returns (no Retry, ADR 0018 D.2);
/// once it has loaded, the wait is over.
#[test]
fn play_is_steady_with_the_not_responding_reason_until_the_plug_in_loads() {
    let mut t = T::new(Duration::from_millis(100), Duration::from_millis(400), Arc::new(Instant::now), Duration::from_millis(150), 1);
    let track = t.track("instrument");
    t.host_plugin(track, None, &[1]);
    assert!(t.frames_until(Duration::from_secs(10), |t| t.stuck(track, SLOT)));
    crate::host::testing::set_play_pending(&mut t.app, true);
    let name = t.app.plugin_name(HOSTED, true);
    assert_eq!(t.app.transport_wait(), Some((format!("{name} not responding: it loads when the plug-in host returns"), false)));
    crate::host::testing::set_play_pending(&mut t.app, false);
    t.gate.open();
    assert!(t.frames_until(Duration::from_secs(10), |t| t.hosted_taken() && !t.stuck(track, SLOT)));
    t.frames(2);
    assert_eq!(t.app.transport_wait(), None, "loaded: Play is ready");
}

/// Review G-1 of G.3: "Could not start" follows every activation result, not the one at creation:
/// a plug-in that loads fine and then refuses a reactivation (a restart, a route or rate change)
/// reads "Could not start", and one that later activates again clears it.
/// Base failure: `could_not_start` was a snapshot taken when the slot was bound: the card kept
/// reading "CLAP instrument". Negative control: `capture_stored` storing `Refusal::AtCreation`
/// whatever the plug-in offers: the card never reads "Could not start".
#[test]
fn could_not_start_follows_a_later_refused_reactivation_and_clears_when_it_activates() {
    let mut t = T::new(Duration::from_secs(10), Duration::from_secs(20), Arc::new(Instant::now), Duration::from_secs(10), 0);
    t.gate.refuse.store(true, Ordering::SeqCst);
    let keys = t.track("instrument");
    t.host_plugin(keys, None, &[1]);
    t.app.focus(keys);
    assert!(t.frames_until(Duration::from_secs(10), |t| t.hosted_taken()), "it loads");
    t.frames(3);
    assert_eq!(t.card().status, "CLAP instrument", "activated at creation");
    // A reactivation the plug-in refuses.
    t.gate.refused.store(true, Ordering::SeqCst);
    assert!(t.frames_until(Duration::from_secs(10), |t| t.card().status == crate::devices::COULD_NOT_START), "{}", t.card().status);
    // It activates again later.
    t.gate.refused.store(false, Ordering::SeqCst);
    assert!(t.frames_until(Duration::from_secs(10), |t| t.card().status == "CLAP instrument"), "{}", t.card().status);
}

/// Review G-2 of G.3: while a plug-in's creation hangs and another waits behind it on the one
/// plug-in main thread, Play is steady and its tooltip names the plug-in that is not responding,
/// instead of pulsing "Waiting for plug-ins to load".
/// The two plug-ins have distinct ids, so the reason is shown to name the stuck one, not the one
/// waiting (review T1).
/// Base failure: `load_trouble` counted only `Slow`, so the queued slot (`Behind`) gave the pulsing
/// generic reason. Negative control: drop the `Behind` arm of `load_trouble`: the reason is
/// "Waiting for plug-ins to load", pulsing.
#[test]
fn play_names_the_stuck_plug_in_while_another_waits_behind_it() {
    let mut t = T::new(Duration::from_millis(100), Duration::from_millis(400), Arc::new(Instant::now), Duration::from_secs(60), 1);
    let first = t.track("instrument");
    t.host_plugin(first, None, &[1]);
    let second = t.track("instrument");
    t.host_plugin_as(WAITING, second, None, &[2]);
    let behind = t.frames_until(Duration::from_secs(10), |t| {
        let p = t.app.player.as_ref().unwrap();
        p.stuck(first, SLOT) && matches!(p.slot_load(second, SLOT), Some(transit_playback::SlotLoad::Behind { .. }))
    });
    let reason = t.app.transport_wait();
    t.gate.open();
    assert!(behind, "the first reads Not responding and the second waits behind it");
    assert_eq!(reason, Some((format!("Waiting: {HOSTED} is not responding; plug-ins load when it returns"), false)));
    assert!(!reason.is_some_and(|(r, _)| r.contains(WAITING)), "the plug-in that waits is not the one named");
}

/// ADR 0062 B6 ("the plug-in loading override stays"): a Record from stopped is not a pending
/// Play, but while its receipt is outstanding a plug-in that is not responding still gives Play
/// its steady reason, as it did before the slice.
#[test]
fn a_stopped_record_keeps_the_not_responding_reason_until_its_receipt() {
    let mut t = T::new(Duration::from_millis(100), Duration::from_millis(400), Arc::new(Instant::now), Duration::from_millis(150), 1);
    let dir = transit_test_support::TestDir::new("retry-record-stuck");
    t.app.autosave_dir = Some(dir.join("Autosave"));
    let track = t.track("instrument");
    t.host_plugin(track, None, &[1]);
    assert!(t.frames_until(Duration::from_secs(10), |t| t.stuck(track, SLOT)));
    t.app.run("mix.record_arm", json!({"tracks": [track.0], "value": true})).unwrap();
    t.app.player.as_ref().unwrap().hold_notices(true);
    t.app.run("transport.record", json!({})).unwrap();
    assert!(crate::host::testing::record_tracked(&t.app), "the Record's receipt is outstanding");
    let name = t.app.plugin_name(HOSTED, true);
    assert_eq!(t.app.transport_wait(), Some((format!("{name} not responding: it loads when the plug-in host returns"), false)));
}

/// Issue #67: a load over 2 s is reported once in the status line when the plug-in binds, every
/// load updates the plug-in type's remembered load time, and a load under 2 s stays quiet.
#[test]
fn a_slow_load_is_reported_in_the_status_line_and_every_load_is_remembered() {
    let clock = ManualClock::new();
    let mut t = T::new(Duration::from_millis(100), Duration::from_secs(60), clock.clock(), Duration::from_secs(10), 1);
    let track = t.track("instrument");
    t.host_plugin(track, None, &[3]);
    let gate = Arc::clone(&t.gate);
    assert!(t.frames_until(Duration::from_secs(10), |t| t.card().status == crate::devices::LOADING && gate.calls() == 1));
    assert_eq!(t.app.last_load_time(HOSTED), None, "never loaded before");
    clock.advance(Duration::from_secs(3));
    t.gate.open();
    assert!(t.frames_until(Duration::from_secs(10), |t| t.hosted_taken()));
    t.frames(2);
    let name = t.app.player.as_ref().unwrap().live_name(track, SLOT).unwrap();
    assert_eq!(t.app.status, format!("{name} loaded in 3.0 s"));
    assert_eq!(t.app.last_load_time(HOSTED), Some(Duration::from_secs(3)), "remembered for the type");

    // A quick one (the gate is open): no status line, the remembered time is replaced.
    t.app.status.clear();
    let second = t.track("instrument");
    t.host_plugin(second, None, &[4]);
    assert!(t.frames_until(Duration::from_secs(10), |t| t.gate.calls() == 2 && t.app.player.as_ref().unwrap().slot_load(second, SLOT).is_none()));
    t.frames(2);
    assert!(!t.app.status.contains("loaded in"), "{}", t.app.status);
    assert!(t.app.last_load_time(HOSTED).unwrap() < Duration::from_secs(2), "updated on every successful load");
}

/// Issue #67: the loading readout carries how long the plug-in type took last time, next to the
/// "Loading…" and the "Loading… (slow) N s" text, and the tooltip names the phase.
#[test]
fn the_loading_readout_shows_the_last_load_time_and_the_tooltip_the_phase() {
    use transit_playback::LoadPhase;
    use transit_playback::SlotLoad;
    let clock = ManualClock::new();
    let mut t = T::new(Duration::from_millis(100), Duration::from_secs(60), clock.clock(), Duration::from_secs(10), 1);
    t.app.ui.plugin_load_ms.insert(HOSTED.to_string(), 14_100);
    let track = t.track("instrument");
    t.host_plugin(track, None, &[3]);
    let gate = Arc::clone(&t.gate);
    assert!(t.frames_until(Duration::from_secs(10), |t| t.card().status.starts_with("Loading…") && gate.calls() == 1));
    assert_eq!(t.card().status, "Loading… · last time 14 s");
    assert_eq!(t.app.player.as_ref().unwrap().slot_phase(track, SLOT), Some(LoadPhase::Creating));
    clock.advance(Duration::from_secs(11));
    t.frames(2);
    assert_eq!(t.card().status, "Loading… (slow) 11 s · last time 14 s");
    // The tooltip: elapsed, phase and the last time.
    let tip = crate::devices::load_tip(
        SlotLoad::Loading { elapsed: Duration::from_millis(12_300) },
        "Poly Eight",
        Some(LoadPhase::Creating),
        Some(Duration::from_secs(14)),
        None,
    );
    assert_eq!(tip, "Loading Poly Eight… 12.3 s (creating instance); last time 14 s");
    // Review N3 of G.3: a slot queued behind a call that is not responding names the stuck plug-in.
    let behind = SlotLoad::Behind { elapsed: Duration::from_secs(42) };
    assert_eq!(crate::devices::load_text(behind, None, Some("Tape Hiss Pro")), "Waiting: Tape Hiss Pro is not responding");
    assert_eq!(
        crate::devices::load_tip(behind, "Poly Eight", None, None, Some("Tape Hiss Pro")),
        "Poly Eight waits behind Tape Hiss Pro, which is not responding (42 s so far); it loads when that call returns"
    );
}
