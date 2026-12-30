//! macOS: a frame that a plug-in's own nested run loop (its popup menu) runs leaves the plug-ins alone,
//! and still hands on what their editors report.

use crate::tests::*;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use transit_dsp::{Plugin, PluginEditor, host_call};
use transit_playback::{Player, PluginTestHooks};
use transit_plugin_host::{Config, Host, force_nested_loop};

/// What the editor was asked, and what its plug-in reports at the next idle.
#[derive(Default)]
struct Seen {
    /// Per idle: is plug-in code on the stack, and may only reported values be handed on.
    idles: Vec<(bool, bool)>,
    reports: Option<f32>,
}

struct Fixture {
    inner: Box<dyn Plugin>,
    seen: Arc<Mutex<Seen>>,
}
impl Plugin for Fixture {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, max: usize, ch: usize) {
        self.inner.prepare(sr, max, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        self.inner.set_param(id, value)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.inner.process(io, frames);
    }
    fn editor(&mut self) -> Option<Box<dyn PluginEditor>> {
        Some(Box::new(Editor { seen: Arc::clone(&self.seen) }))
    }
}

struct Editor {
    seen: Arc<Mutex<Seen>>,
}
impl PluginEditor for Editor {
    fn open(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn close(&mut self) {}
    fn is_open(&self) -> bool {
        true
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        let mut seen = self.seen.lock().unwrap();
        seen.idles.push((host_call::active(), host_call::edits_only()));
        // As the CLAP and VST3 editors do.
        if host_call::active() && !host_call::edits_only() {
            return Vec::new();
        }
        seen.reports.take().map(|v| ("gain".to_owned(), v)).into_iter().collect()
    }
}

/// A frame inside the loop tells every editor that only its reported values may go on, and each value
/// reaches the session in the frame it was reported in: a control the plug-in tracks the mouse for is
/// heard and recorded while it is dragged. An ordinary frame before and after says nothing of the kind.
/// Negative control: `enter` instead of `enter_nested_loop` in the frame: no value arrives.
#[test]
fn a_frame_in_a_plug_ins_nested_loop_hands_on_every_reported_value_and_calls_nothing_else() {
    let engine = transit_engine::Engine::default();
    let player = Player::prepare_device_free(engine.session_arc()).unwrap();
    let (now, seen) = (Instant::now(), Arc::new(Mutex::new(Seen::default())));
    let given = Arc::clone(&seen);
    player.set_plugin_test_hooks(PluginTestHooks {
        host: Host::new(Config { inline: true, ..Config::default() }),
        factory: Arc::new(move |spec: &transit_mix::InstanceSpec| {
            transit_mix::create_instance("gain", None, 48_000.0, 512, spec.ch)
                .map(|n| transit_mix::NewInstance { plugin: Box::new(Fixture { inner: n.plugin, seen: Arc::clone(&given) }), ..n })
        }),
        deferred: Arc::new(|id: &str| id == "gain"),
        clock: Arc::new(move || now),
        slow_after: Duration::from_secs(10),
    });
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    let r = app.run("track.new", json!({"kind": "audio"})).unwrap();
    let t = TrackId(r["tracks"][0].as_u64().unwrap());
    app.engine.session_mut().track_mut(t).unwrap().mixer.inserts[0] = Some(transit_model::Insert::new("gain"));
    let ctx = egui::Context::default();
    let frame = |app: &mut StudioApp| {
        app.player.as_ref().unwrap().step_device_free();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
    };
    for _ in 0..8 {
        frame(&mut app);
    }
    let last = |seen: &Mutex<Seen>| seen.lock().unwrap().idles.last().copied();
    assert_eq!(last(&seen), Some((false, false)), "an ordinary frame");
    let gain = |app: &StudioApp| app.engine.session().track(t).unwrap().mixer.inserts[0].as_ref().unwrap().params.get("gain").copied();
    force_nested_loop(true);
    for value in [-1.0_f32, -2.0, -3.0, -4.0] {
        seen.lock().unwrap().reports = Some(value);
        frame(&mut app);
        assert_eq!(last(&seen), Some((true, true)), "inside the loop");
        assert_eq!(gain(&app), Some(value), "each value, not only the last");
    }
    force_nested_loop(false);
    frame(&mut app);
    assert_eq!(last(&seen), Some((false, false)), "and it ends with the loop");
}
