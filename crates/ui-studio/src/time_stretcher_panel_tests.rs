//! The Time Stretcher insert's panel (#199), driven the way a user drives it: it is in the insert
//! picker, its fixed window lists every parameter with the credit under it, Freeze latches on a
//! click and Trigger holds only while the pointer holds it down, wherever the pointer goes
//! meanwhile; a Trigger held on from elsewhere is left alone.

use crate::{Services, StudioApp};
use serde_json::json;
use transit_model::TrackId;

struct T {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
}

impl T {
    fn new() -> T {
        let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
        app.ui.show_mixer = true;
        app.ui.show_devices = true;
        let mut t = T { app, ctx: egui::Context::default(), time: 0.0 };
        t.frames(3);
        t
    }

    /// Runs `n` frames; the first one carries `events`.
    fn frames_with(&mut self, n: usize, mut events: Vec<egui::Event>) {
        for _ in 0..n {
            self.time += 1.0 / 60.0;
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))),
                time: Some(self.time),
                events: std::mem::take(&mut events),
                ..Default::default()
            };
            self.app.raw_input_hook(&mut raw);
            let app = &mut self.app;
            let mut out = self.ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            out.textures_delta.clear();
        }
    }

    fn frames(&mut self, n: usize) {
        self.frames_with(n, Vec::new());
    }

    fn click(&mut self, at: (f32, f32)) {
        let (req, _rx) = crate::ControlRequest::new("ui.click", json!({"x": at.0, "y": at.1, "count": 1}));
        let ctx = egui::Context::default();
        let _ = crate::control::handle_for_test(&mut self.app, &ctx, &req);
        self.frames(12);
    }

    fn pointer(&mut self, at: (f32, f32), pressed: bool) {
        let pos = egui::pos2(at.0, at.1);
        let button = egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        self.frames_with(4, vec![egui::Event::PointerMoved(pos), button]);
    }

    /// Moves the pointer to `at` in steps over a few frames (the button stays as it is).
    fn drag_to(&mut self, from: (f32, f32), at: (f32, f32)) {
        for k in 1..=6 {
            let f = k as f32 / 6.0;
            let pos = egui::pos2(from.0 + (at.0 - from.0) * f, from.1 + (at.1 - from.1) * f);
            self.frames_with(2, vec![egui::Event::PointerMoved(pos)]);
        }
    }

    fn window(&self, t: TrackId) -> crate::builtin_editor::EditorLayout {
        self.app.builtin_editor.windows.iter().find(|w| w.key.0 == t).cloned().expect("an editor window is open")
    }

    fn control(&self, t: TrackId, param: &str) -> (f32, f32) {
        let r = self.window(t).rows.into_iter().find(|r| r.param == param).unwrap_or_else(|| panic!("a row for `{param}`")).control;
        ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0)
    }

    fn param(&self, t: TrackId, id: &str) -> f32 {
        let ins = self.app.engine.session().track(t).unwrap().mixer.inserts[0].clone().unwrap();
        ins.params.get(id).copied().unwrap_or_else(|| transit_dsp::plugin_info("time_stretcher").unwrap().param(id).unwrap().default)
    }
}

#[test]
fn the_time_stretcher_panel_lists_every_control_credits_the_original_and_plays_freeze_and_trigger() {
    let mut t = T::new();
    let picker = t.app.builtin_plugins();
    assert!(picker.iter().any(|p| p.id == "time_stretcher" && p.name == "Time Stretcher" && !p.instrument), "an insert effect");
    let r = t.app.run("track.new", json!({"kind": "audio"})).unwrap();
    let tr = TrackId(r["tracks"][0].as_u64().unwrap());
    t.app.focus(tr);
    t.frames(4);
    t.app.add_device(tr, "time_stretcher").unwrap();
    t.frames(4);
    let at = t.app.mixer.devices.cards[0].editor_button;
    t.click(((at[0] + at[2]) / 2.0, (at[1] + at[3]) / 2.0));
    let w = t.window(tr);
    assert_eq!(w.title.rsplit(" · ").next(), Some("Time Stretcher"));
    assert_eq!(w.credit, crate::time_stretcher_panel::CREDIT);
    assert!(w.credit.contains("Émilie Gillet"));
    let mut got: Vec<&str> = w.rows.iter().map(|r| r.param.as_str()).collect();
    got.sort_unstable();
    let mut want: Vec<&str> = transit_dsp::plugin_info("time_stretcher").unwrap().params.iter().map(|p| p.id).collect();
    want.sort_unstable();
    assert_eq!(got, want, "every parameter has a control");
    assert!(w.preset != [0.0; 4], "the preset dropdown");
    // A fixed window that fits a 1280 x 720 screen (#232).
    let (ww, wh) = (w.rect[2] - w.rect[0], w.rect[3] - w.rect[1]);
    println!("Time Stretcher window {ww} x {wh}");
    assert!(ww > 300.0 && ww < 1000.0 && wh > 200.0 && wh < 640.0, "{ww} x {wh}");
    assert_eq!(t.window(tr).rows.iter().find(|r| r.param == "quality").unwrap().value, "Stereo (1 s)", "the module's default quality");

    // Freeze latches on a click.
    let freeze = t.control(tr, "freeze");
    t.click(freeze);
    assert_eq!(t.param(tr, "freeze"), 1.0);
    // Trigger is on while held and off once let go.
    let trigger = t.control(tr, "trigger");
    t.pointer(trigger, true);
    assert_eq!(t.param(tr, "trigger"), 1.0, "held down");
    t.pointer(trigger, false);
    assert_eq!(t.param(tr, "trigger"), 0.0, "let go");
    // Held, the pointer can wander off the button: the hold lasts until the button comes up.
    let away = (trigger.0 + 150.0, trigger.1 + 90.0);
    t.pointer(trigger, true);
    t.drag_to(trigger, away);
    assert_eq!(t.param(tr, "trigger"), 1.0, "still held off the button");
    t.pointer(away, false);
    assert_eq!(t.param(tr, "trigger"), 0.0, "let go off the button");
    // A Trigger held on from elsewhere (automation, MIDI Learn) stays on while the panel is idle
    // (#778: the button writes only on its own press and release).
    t.app.run("mix.insert_param", json!({"track": tr.0, "slot": 0, "param": "trigger", "value": 1.0})).unwrap();
    t.frames(12);
    assert_eq!(t.param(tr, "trigger"), 1.0, "held from elsewhere, the idle panel leaves it on");
}

/// Every factory preset sounds on a fresh instance fed with input (recalled before the first
/// block, as when it is inserted with the preset or a session reopens): none relies on a recording
/// the instance does not have yet.
#[test]
fn every_time_stretcher_preset_sounds_on_a_fresh_instance() {
    let info = transit_dsp::plugin_info("time_stretcher").unwrap();
    let factory = crate::presets::factory_for("time_stretcher");
    assert_eq!(factory.len(), 3);
    for (name, preset) in factory {
        let mut p = transit_dsp::create("time_stretcher").unwrap();
        let sr = 48_000usize;
        p.prepare(sr as f32, 512, 2);
        for (id, v) in crate::presets::recall_values(info, &preset) {
            assert!(p.set_param(&id, v), "{name}: {id}");
        }
        let mut io = vec![vec![0.0f32; 512]; 2];
        let mut tail = 0.0f64;
        let mut count = 0usize;
        for k in 0..(4 * sr / 512) {
            let (left, right) = io.split_at_mut(1);
            for (n, (l, r)) in left[0].iter_mut().zip(right[0].iter_mut()).enumerate() {
                let t = (k * 512 + n) as f32 / sr as f32;
                *l = 0.3 * (std::f32::consts::TAU * 220.0 * t).sin();
                *r = 0.3 * (std::f32::consts::TAU * 330.0 * t).sin();
            }
            p.process(&mut io, 512);
            if k * 512 >= 2 * sr {
                tail += io[0].iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>();
                count += 512;
            }
        }
        let rms = (tail / count as f64).sqrt();
        println!("{name}: RMS {rms:.4} over the last 2 s");
        assert!(rms > 0.01, "{name} is silent on a fresh instance (RMS {rms})");
    }
}
