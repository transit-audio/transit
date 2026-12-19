//! Issue #365, the acceptance case: a hosted instrument whose first activation already declares
//! nine extra stereo outputs (as a hardware drum machine's companion plug-in does), put on a track
//! of a real device-free Player and watched through the app's own frames (the device block, then
//! the app's logic and drawing): the engine's outputs list holds the nine and the instrument card
//! reads "9 extra outputs"; a layout the plug-in changes later (`kIoChanged`) updates both.
//!
//! The instance is made by the test's factory on a real plug-in host thread, as a hosted plug-in is
//! (every id goes to the factory: no real plug-in, no scan of the machine). The factory holds the
//! creation until the test lets go and says when it is done, so the creation finishes while frames
//! run, as a slow companion plug-in's does: the app notices it in a frame's own service.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Services, StudioApp};
use serde_json::json;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use transit_dsp::{DeclaredOutputs, OutputDesc, Plugin, PluginInfo};
use transit_model::{Insert, TrackId};
use transit_playback::PluginTestHooks;
use transit_plugin_host::{Config, Host};

/// A VST3 id, so the card is a VST3 instrument's and may draw the Outputs button.
const ID: &str = "vst3:0000000000000000000000000000365C";

fn outs(n: u32) -> Vec<OutputDesc> {
    (1..=n).map(|index| OutputDesc { index, id: None, name: format!("Track {index}"), channels: 2 }).collect()
}

/// The built-in synth playing, with the test's live outputs list (a format that hands it out).
struct Multi(Box<dyn Plugin>, Arc<DeclaredOutputs>);

impl Plugin for Multi {
    fn info(&self) -> &'static PluginInfo {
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
        self.0.process(io, frames);
    }
    fn outputs(&self) -> Vec<OutputDesc> {
        self.1.get()
    }
    fn declared_outputs(&self) -> Option<Arc<DeclaredOutputs>> {
        Some(Arc::clone(&self.1))
    }
}

/// The factory's hold: it waits until `open`.
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    opened: Condvar,
}

impl Gate {
    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.opened.notify_all();
    }
    fn wait(&self) {
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.opened.wait(open).unwrap();
        }
    }
}

struct T {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    t: TrackId,
    declared: Arc<DeclaredOutputs>,
    gate: Arc<Gate>,
    /// The factory's reports: "entered" once it holds the creation, then "made" or "failed".
    factory: Receiver<&'static str>,
}

/// How long the test waits for one report of the factory before it fails instead of hanging. The
/// creation is the built-in synth (milliseconds); this bounds a stall, it times nothing.
const STALL: Duration = Duration::from_secs(60);

impl Drop for T {
    fn drop(&mut self) {
        // A held creation returns, so its host thread finishes.
        self.gate.open();
    }
}

impl T {
    /// The app with a device-free Player, an instrument track focused with its device chain shown,
    /// and the hosted instrument put in its slot; it declares nine outputs from its creation on.
    fn new() -> T {
        let declared = Arc::new(DeclaredOutputs::default());
        declared.set(outs(9));
        let engine = transit_engine::Engine::default();
        let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
        let list = Arc::clone(&declared);
        let gate = Arc::new(Gate::default());
        let held = Arc::clone(&gate);
        let (report, factory) = channel();
        let report = Mutex::new(report);
        player.set_plugin_test_hooks(PluginTestHooks {
            host: Host::new(Config { inline: false, ..Config::default() }),
            factory: Arc::new(move |spec: &transit_mix::InstanceSpec| {
                let send = |what: &'static str| {
                    let _ = report.lock().unwrap().send(what);
                };
                send("entered");
                held.wait();
                // Reported whatever the outcome, so the test never waits on a creation that failed.
                let made = transit_mix::create_instance("macro_oscillator", None, 48_000.0, 512, spec.ch.max(1));
                send(if made.is_some() { "made" } else { "failed" });
                Some(transit_mix::NewInstance { plugin: Box::new(Multi(made?.plugin, Arc::clone(&list))), refused_state: false })
            }),
            deferred: Arc::new(|_: &str| true),
            clock: Arc::new(Instant::now),
            slow_after: Duration::from_secs(3600),
        });
        let mut app = StudioApp::new(engine, Some(player), Services::default());
        app.ui.show_mixer = true;
        app.ui.show_devices = true;
        let mut t = T { app, ctx: egui::Context::default(), time: 0.0, t: TrackId(0), declared, gate, factory };
        t.frames(3);
        let r = t.app.run("track.new", json!({"kind": "instrument"})).unwrap();
        t.t = TrackId(r["tracks"][0].as_u64().unwrap());
        t.app.focus(t.t);
        t.frames(3);
        t.app.engine.session_mut().track_mut(t.t).unwrap().instrument = Some(Insert::new(ID));
        // The creation is asked for and held across frames (the factory says it entered); then it
        // is let go and the test waits for the factory's report; the frames after it notice the
        // instance ready, in a frame's own service.
        t.frames(3);
        // timing: stall-bound (STALL turns a hang into a failure; nothing is measured)
        assert_eq!(t.factory.recv_timeout(STALL), Ok("entered"), "the creation was asked for and is held");
        assert!(!t.live(), "held: not taken yet");
        t.gate.open();
        // timing: stall-bound (as above)
        assert_eq!(t.factory.recv_timeout(STALL), Ok("made"), "the factory made the instance");
        t
    }

    /// Frames until the hosted instrument is taken into a plan, at most `n`.
    fn frames_until_live(&mut self, n: usize) {
        for _ in 0..n {
            if self.live() {
                return;
            }
            self.frames(1);
        }
        assert!(self.live(), "the hosted instrument was taken within {n} frames");
    }

    /// `n` app frames: the device's block, then the app's logic and drawing (no wall-clock wait).
    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.app.player.as_ref().unwrap().step_device_free();
            self.time += 1.0 / 60.0;
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))),
                time: Some(self.time),
                ..Default::default()
            };
            let app = &mut self.app;
            let mut out = self.ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            out.textures_delta.clear();
        }
    }

    fn button_text(&self) -> String {
        self.app.mixer.devices.cards.iter().find(|c| c.slot.is_none()).expect("the instrument card").outputs_text.clone()
    }

    /// The hosted instrument was taken into a plan (its load time is remembered).
    fn live(&self) -> bool {
        self.app.last_load_time(ID).is_some()
    }
}

#[test]
fn an_instrument_declaring_nine_outputs_at_its_first_activation_shows_them() {
    let mut t = T::new();
    t.frames_until_live(10_000);
    t.frames(4);
    assert_eq!(t.app.engine.plugin_outputs(t.t), outs(9), "the engine's list holds the nine");
    assert_eq!(t.button_text(), "9 extra outputs");
}

#[test]
fn a_layout_the_instrument_changes_later_updates_the_list_and_the_button() {
    let mut t = T::new();
    t.frames_until_live(10_000);
    t.frames(4);
    assert_eq!(t.button_text(), "9 extra outputs");
    // The plug-in asks for a re-read (`kIoChanged`) and its host re-prepares it with three.
    t.declared.set(outs(3));
    t.frames(4);
    assert_eq!(t.app.engine.plugin_outputs(t.t), outs(3));
    assert_eq!(t.button_text(), "3 extra outputs");
    t.declared.set(Vec::new());
    t.frames(4);
    assert_eq!(t.app.engine.plugin_outputs(t.t), vec![]);
    assert_eq!(t.button_text(), "", "no outputs: no button");
}
