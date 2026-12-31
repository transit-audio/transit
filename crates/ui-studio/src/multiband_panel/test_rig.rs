//! The harness of Multiband Dynamics' panel tests: the app driven the way a user drives it,
//! synthetic input one frame at a time (no player, no sleeps, no wall clock: each frame advances a
//! fixed step, 1/60 s unless a test sets another).

use super::MultibandLayout;
use crate::builtin_editor::{EditorLayout, RowLayout};
use crate::{Services, StudioApp};
use serde_json::{Value, json};
use std::sync::Arc;
use transit_mix::{ScopeHub, ScopeTap};
use transit_model::TrackId;

pub struct T {
    pub app: StudioApp,
    pub ctx: egui::Context,
    pub time: f64,
    /// The seconds from one frame to the next (1/60 unless a test sets another rate).
    pub dt: f64,
    pub shapes: Vec<egui::epaint::ClippedShape>,
    /// The screen the frames run on (1400 by 900 unless a test sets another).
    pub screen: egui::Vec2,
    /// The inserts Low Latency bypasses in the adopted plan, as the player would report them (the
    /// headless app has no player, so its poll reports none).
    pub low_latency: Vec<u64>,
    /// How soon the last frame asked for the next one.
    pub repaint: std::time::Duration,
    /// The accessible names of the widgets the keyboard focus moved to.
    pub focused: Vec<String>,
}

pub fn mid(r: [f32; 4]) -> (f32, f32) {
    ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0)
}

pub fn info() -> &'static transit_dsp::PluginInfo {
    transit_dsp::plugin_info(super::MULTIBAND).unwrap()
}

/// The device's slot on its track.
pub const SLOT: usize = 0;

impl T {
    pub fn new() -> T {
        let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
        app.ui.show_mixer = true;
        app.ui.show_devices = true;
        let ctx = egui::Context::default();
        // The shipped fonts, as the app installs them (they apply from the next frame).
        ctx.set_fonts(crate::fonts::bundled_for_tests());
        let mut t = T {
            app,
            ctx,
            time: 0.0,
            dt: 1.0 / 60.0,
            shapes: Vec::new(),
            screen: egui::vec2(1400.0, 900.0),
            low_latency: Vec::new(),
            repaint: std::time::Duration::MAX,
            focused: Vec::new(),
        };
        t.frames(3);
        t
    }

    pub fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.time += self.dt;
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.screen)),
                time: Some(self.time),
                ..Default::default()
            };
            self.app.raw_input_hook(&mut raw);
            let app = &mut self.app;
            let bypassed = &self.low_latency;
            let mut out = self.ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                app.low_latency.bypass.extend(bypassed);
                app.ui(ui);
            });
            self.shapes = out.shapes;
            self.focused.extend(out.platform_output.events.iter().filter_map(|e| match e {
                egui::output::OutputEvent::FocusGained(info) => info.label.clone(),
                _ => None,
            }));
            self.repaint = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            out.textures_delta.clear();
        }
    }

    /// The device's scope tap in a headless hub, switched on by the open window as the app does;
    /// what is pushed into it is what the panel meters.
    pub fn tap(&mut self, t: TrackId) -> Arc<ScopeTap> {
        let uid = self.window(t).uid;
        let (hub, tap) = (Arc::new(ScopeHub::default()), Arc::new(ScopeTap::new()));
        hub.register(t, uid, &tap);
        self.app.builtin_editor.hub = Some(hub);
        self.frames(3);
        assert!(tap.enabled(), "the open window switches the tap on");
        tap
    }

    pub fn send(&mut self, id: &str, p: Value) {
        let (req, _rx) = crate::ControlRequest::new(id, p);
        let ctx = egui::Context::default();
        let _ = crate::control::handle_for_test(&mut self.app, &ctx, &req);
        self.frames(12);
    }

    pub fn click(&mut self, at: (f32, f32), count: u32) {
        self.send("ui.click", json!({"x": at.0, "y": at.1, "count": count}));
    }

    pub fn drag(&mut self, from: (f32, f32), to: (f32, f32), shift: bool) {
        self.send("ui.drag", json!({"x": from.0, "y": from.1, "to_x": to.0, "to_y": to.1, "shift": shift}));
    }

    /// Presses at `at` and holds.
    pub fn press(&mut self, at: (f32, f32)) {
        self.button(at, true);
    }

    pub fn release(&mut self, at: (f32, f32)) {
        self.button(at, false);
    }

    fn button(&mut self, at: (f32, f32), pressed: bool) {
        let (pos, button) = (egui::pos2(at.0, at.1), egui::PointerButton::Primary);
        self.app.synthetic.push(egui::Event::PointerMoved(pos));
        self.app.synthetic.push(egui::Event::PointerButton { pos, button, pressed, modifiers: egui::Modifiers::NONE });
        self.frames(3);
    }

    /// Moves the pointer to `at`, a held button with it.
    pub fn move_to(&mut self, at: (f32, f32)) {
        self.app.synthetic.push(egui::Event::PointerMoved(egui::pos2(at.0, at.1)));
        self.frames(2);
    }

    pub fn key(&mut self, key: &str) {
        self.send("ui.key", json!({"key": key}));
    }

    /// Replaces the focused field's text with `text` (Ctrl+A, then the text).
    pub fn retype(&mut self, text: &str) {
        self.send("ui.key", json!({"key": "A", "command": true}));
        self.send("ui.text", json!({"text": text}));
    }

    pub fn run(&mut self, id: &str, p: Value) {
        self.app.run(id, p).unwrap();
        self.frames(3);
    }

    /// Sets a parameter of the device on `t` through the command a control would send.
    pub fn set(&mut self, t: TrackId, id: &str, v: f32) {
        self.run("mix.insert_param", json!({"track": t.0, "slot": SLOT, "param": id, "value": v}));
    }

    /// An audio track with Multiband Dynamics in its first slot, focused.
    pub fn device_track(&mut self) -> TrackId {
        let r = self.app.run("track.new", json!({"kind": "audio"})).unwrap();
        let t = TrackId(r["tracks"][0].as_u64().unwrap());
        self.app.add_device(t, super::MULTIBAND).unwrap();
        self.app.focus(t);
        self.frames(4);
        t
    }

    /// A track with the device, its editor open (the device card's editor button).
    pub fn open() -> (T, TrackId) {
        let mut t = T::new();
        let tr = t.device_track();
        t.open_card(0);
        (t, tr)
    }

    /// Clicks the focused track's editor button on card `card`.
    pub fn open_card(&mut self, card: usize) {
        let at = mid(self.app.mixer.devices.cards[card].editor_button);
        self.click(at, 1);
    }

    pub fn undo_len(&mut self) -> usize {
        self.app.engine.execute("engine.history", &json!({})).unwrap()["undo"].as_array().unwrap().len()
    }

    pub fn window(&self, t: TrackId) -> EditorLayout {
        self.app.builtin_editor.windows.iter().find(|w| w.key.0 == t).cloned().expect("an editor window is open")
    }

    pub fn panel(&self, t: TrackId) -> MultibandLayout {
        *self.window(t).multiband.expect("Multiband Dynamics' panel")
    }

    pub fn row(&self, t: TrackId, param: &str) -> RowLayout {
        self.window(t).rows.into_iter().find(|r| r.param == param).unwrap_or_else(|| panic!("a row for `{param}`"))
    }

    pub fn param(&self, t: TrackId, id: &str) -> f32 {
        let ins = self.app.engine.session().track(t).unwrap().mixer.inserts[SLOT].clone().unwrap();
        ins.params.get(id).copied().unwrap_or_else(|| info().param(id).unwrap().default)
    }

    /// The bounds of every painted text reading `want`.
    pub fn painted(&self, want: &str) -> Vec<egui::Rect> {
        fn walk(shape: &egui::Shape, want: &str, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == want => out.push(egui::Rect::from_min_size(t.pos, t.galley.size())),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, want, out)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        self.shapes.iter().for_each(|s| walk(&s.shape, want, &mut found));
        found
    }
}
