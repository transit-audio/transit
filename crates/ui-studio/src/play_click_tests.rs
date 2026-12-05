//! The transport's Play button, clicked through egui (ADR 0062 slice S2f, B6): a Record start
//! from stopped no longer presents as a pending Play, but the button still ignores a click while
//! that Record's receipt is outstanding, as before (B6 changes the display, not what a click
//! does). The real app on a device-free Player; the audio side is stepped only where a test says
//! so. Only commands, egui input and seams that exist on the base the slice changes, so the same
//! file builds there.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::host::lifecycle::TransportPhase;
use crate::{Services, StudioApp};
use egui::{Event, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};
use serde_json::json;
use transit_model::TrackId;

struct T {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
}

impl T {
    /// An armed MIDI track and a one-bar count-in: Record from stopped counts in for 2 s.
    fn counting_in(dir: &transit_test_support::TestDir) -> T {
        let engine = transit_engine::Engine::default();
        let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
        let mut t = T { app: StudioApp::new(engine, Some(player), Services::default()), ctx: egui::Context::default(), time: 0.0 };
        t.app.autosave_dir = Some(dir.join("Autosave"));
        let track = TrackId(t.app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
        t.app.run("mix.record_arm", json!({"tracks": [track.0], "value": true})).unwrap();
        t.app.ui.count_in = true;
        t.app.ui.count_in_bars = 1;
        for _ in 0..3 {
            t.step();
        }
        t
    }

    /// One egui frame (the app's logic, its host step included, and its interface); the audio
    /// side is not stepped.
    fn frame(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 800.0))),
            time: Some(self.time),
            events,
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

    /// One audio block, then a frame.
    fn step(&mut self) {
        self.app.player.as_ref().unwrap().step_device_free();
        self.frame(Vec::new());
    }

    /// Steps until `done`, at most `limit`.
    fn until(&mut self, limit: usize, done: impl Fn(&StudioApp) -> bool) {
        for _ in 0..limit {
            if done(&self.app) {
                return;
            }
            self.step();
        }
        assert!(done(&self.app), "not reached in {limit} steps: {:?}", self.app.lifecycle.phase);
    }

    /// A left click on the Play button as laid out by the last frame; no audio block runs.
    fn click_play(&mut self) {
        let r = *self.app.arrange.layout.transport.get("play").expect("the Play button is laid out");
        let p = pos2((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
        let button = |pressed| Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        self.frame(vec![Event::PointerMoved(p)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
        self.frame(Vec::new());
    }
}

fn in_count_in(app: &StudioApp) -> bool {
    matches!(app.lifecycle.phase, TransportPhase::CountIn { .. })
}

/// A Play click during a stopped Record's count-in, before the Record's receipt, is ignored: the
/// count-in goes on and no Play is submitted, while the button shows no pending Play. Once the
/// receipt has arrived, the same click is taken (it cancels the count-in, C1 in CountIn), so the
/// first click reached the button and was ignored by its gate.
#[test]
fn a_play_click_before_a_stopped_records_receipt_is_ignored() {
    let dir = transit_test_support::TestDir::new("play-click-count-in");
    let mut t = T::counting_in(&dir);
    t.app.player.as_ref().unwrap().hold_notices(true);
    t.app.run("transport.record", json!({})).unwrap();
    t.until(50, in_count_in);
    assert!(crate::host::testing::record_tracked(&t.app), "the Record's receipt is held");
    t.click_play();
    assert!(in_count_in(&t.app), "the click was ignored: still counting in, {:?}", t.app.lifecycle.phase);
    assert!(!crate::host::testing::play_tracked(&t.app), "no Play was submitted");
    // The receipt arrives; the count-in still runs, and a click is now a Play.
    t.app.player.as_ref().unwrap().hold_notices(false);
    t.until(5, |a| !crate::host::testing::record_tracked(a));
    assert!(in_count_in(&t.app), "still counting in after the receipt");
    t.click_play();
    assert!(!in_count_in(&t.app), "after the receipt the click is taken and cancels the count-in");
}
