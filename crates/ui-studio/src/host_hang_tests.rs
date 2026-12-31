//! Issue #205 and ADR 0018 F.6: a plug-in host thread stuck inside a plug-in shows a message naming
//! the plug-in, with Save now, Hide <plug-in>'s windows and Later. A real device-free Player whose plug-in host the test holds;
//! the stuck call is a job that blocks on a channel the test releases (E49).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Services, StudioApp};
use serde_json::json;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use transit_playback::PluginTestHooks;
use transit_plugin_host::{Config, Host};

struct T {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    host: Host,
    release: Option<mpsc::Sender<()>>,
}

impl Drop for T {
    fn drop(&mut self) {
        // The held call returns, so its host thread goes on.
        self.release.take();
    }
}

impl T {
    /// An app whose plug-in host (request and creation timeout 200 ms) has a call into
    /// "Tape Hiss Pro" that does not return until the test releases it.
    fn stuck() -> T {
        T::stuck_named("Tape Hiss Pro", 1.0)
    }

    /// [`T::stuck`] with the plug-in called `name`, at interface scale `zoom`.
    fn stuck_named(name: &'static str, zoom: f32) -> T {
        T::stuck_with(name, zoom, |_| {})
    }

    /// [`T::stuck_named`], with `before` run on the app before its first frame (a dialog it has open
    /// when the plug-in stops answering).
    fn stuck_with(name: &'static str, zoom: f32, before: impl FnOnce(&mut StudioApp)) -> T {
        let engine = transit_engine::Engine::default();
        let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
        let timeout = Duration::from_millis(200);
        let host = Host::new(Config { timeout, creation_timeout: timeout, inline: false, ..Config::default() });
        player.set_plugin_test_hooks(PluginTestHooks {
            host: host.clone(),
            factory: Arc::new(|_: &transit_mix::InstanceSpec| None),
            deferred: Arc::new(|_: &str| false),
            clock: Arc::new(Instant::now),
            slow_after: Duration::from_secs(10),
        });
        let mut app = StudioApp::new(engine, Some(player), Services::default());
        app.ui.ui_zoom = zoom;
        before(&mut app);
        let (release, gate) = mpsc::channel::<()>();
        let _hung = host.submit(move |ctx| {
            ctx.name_job(name);
            let _ = gate.recv();
        });
        let mut t = T { app, ctx: egui::Context::default(), time: 0.0, host, release: Some(release) };
        let shown = t.frames_until(Duration::from_secs(5), |t| !t.app.host_hang.layout.lines.is_empty());
        assert!(shown, "the message shows once the call is past its budget");
        // The centered window settles its size over its first frames.
        t.frames(10);
        t
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame(Vec::new());
        }
    }

    /// One frame carrying `events`.
    fn frame(&mut self, events: Vec<egui::Event>) {
        {
            self.app.player.as_ref().unwrap().step_device_free();
            self.time += 1.0 / 60.0;
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))),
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
            // timing: stall-bound frame pacing; the stuck call is held by its channel
            std::thread::sleep(Duration::from_millis(5));
        }
    }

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

    fn click(&mut self, r: [f32; 4]) {
        let (x, y) = ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
        let (req, _rx) = crate::ControlRequest::new("ui.click", json!({"x": x, "y": y, "button": "left"}));
        let ctx = egui::Context::default();
        let _ = crate::control::handle_for_test(&mut self.app, &ctx, &req);
        self.frames(8);
    }
}

/// F.6: the message names the plug-in and the call and says every plug-in waits; "Hide
/// <plug-in>'s windows" closes it for that call and quarantines nothing: the thread still counts as
/// not responding, and when the call returns the status line says the plug-ins answer again.
/// Base failure: the button read "Give up on Tape Hiss Pro" and quarantined the thread
/// (`given_up() == 1`). Negative control: `Act::Hide` pushing no dismissal: the message is still
/// up after the click.
#[test]
fn the_message_names_the_plug_in_and_hide_closes_it_without_quarantine() {
    let mut t = T::stuck();
    let layout = t.app.host_hang.layout.clone();
    assert!(layout.lines[0].starts_with("Tape Hiss Pro has not returned from creating it"), "{:?}", layout.lines);
    assert!(layout.lines[1].starts_with("Every plug-in waits until it returns"), "{:?}", layout.lines);
    assert!(layout.lines.iter().any(|l| l.contains("Audio keeps playing")), "{:?}", layout.lines);
    assert_eq!(layout.lines.iter().any(|l| l.contains("End Task")), cfg!(windows), "End Task is a Windows sentence: {:?}", layout.lines);
    assert_eq!(layout.hide_label, "Hide Tape Hiss Pro's windows");
    let report = t.app.diagnostics_report(0.0).render(&crate::diagnostics::Redaction::default());
    assert!(report.contains("Plug-in host: Tape Hiss Pro stuck in creating it"), "{report}");
    t.click(layout.hide.expect("the Hide button"));
    assert!(t.app.status.starts_with("Asked the plug-in windows to hide; transit keeps waiting for Tape Hiss Pro"), "{}", t.app.status);
    assert!(t.app.host_hang.layout.lines.is_empty(), "the message is gone");
    t.frames(5);
    assert!(t.app.host_hang.layout.lines.is_empty(), "and stays gone while the call runs");
    assert_eq!(t.host.wedged(), 1, "nothing is quarantined: the thread still counts as not responding");
    // The call returns: the host answers again and the status line says so.
    t.release.take();
    let back = t.frames_until(Duration::from_secs(5), |t| t.host.wedged() == 0);
    assert!(back, "the thread returned");
    t.frames(3);
    assert!(t.app.status.starts_with("The plug-in that was not responding has returned"), "{}", t.app.status);
}

#[test]
fn later_hides_the_message_for_that_thread_and_save_now_saves() {
    let mut t = T::stuck();
    let dir = transit_test_support::TestDir::new("host-hang");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("hang.transit");
    t.app.run("session.save_as", json!({"path": path, "replace": true})).unwrap();
    std::fs::remove_file(&path).unwrap();
    let save = t.app.host_hang.layout.save.expect("Save now");
    t.click(save);
    assert!(path.exists(), "Save now saved the session");
    assert!(t.app.status.starts_with("Saved; Tape Hiss Pro and the plug-ins waiting for it keep"), "{}", t.app.status);
    let later = t.app.host_hang.layout.later.expect("Later");
    t.click(later);
    assert!(t.app.host_hang.layout.lines.is_empty(), "Later hides it");
    t.frames(5);
    assert!(t.app.host_hang.layout.lines.is_empty(), "and it stays hidden for that thread");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Save now with the audio output dead too: the line gives both reasons why plug-in settings may be missing.
#[test]
fn save_now_on_a_dead_output_keeps_what_it_says_of_the_output() {
    let mut t = T::stuck();
    let dir = transit_test_support::TestDir::new("host-hang-dead");
    std::fs::create_dir_all(&dir).unwrap();
    t.app.run("session.save_as", json!({"path": dir.join("hang.transit"), "replace": true})).unwrap();
    let track = t.app.run("track.new", json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap();
    let mut texture = transit_model::Insert::new("texture");
    texture.params.insert("freeze".into(), 1.0);
    t.app.engine.session_mut().track_mut(transit_model::TrackId(track)).unwrap().mixer.inserts[0] = Some(texture);
    t.frames(5);
    t.app.player.as_ref().unwrap().fault_runtime();
    t.frames(3);
    t.app.run("track.new", json!({"kind": "audio"})).unwrap();
    t.frames(1);
    let save = t.app.host_hang.layout.save.expect("Save now");
    t.click(save);
    let line = t.app.status.last_text();
    assert!(line.starts_with("Saved; Tape Hiss Pro and the plug-ins waiting for it keep"), "{line}");
    assert!(line.contains(crate::host::SAVED_WITH_STORED_STATES), "{line}");
}

/// The dialog layout gate (#735) on the plug-in-not-responding window, at 1x and 1.5x, with a
/// plug-in name long enough to wrap every line of the message and the Hide label.
#[test]
fn the_message_keeps_its_buttons_whole_with_the_longest_plug_in_name() {
    let layer = crate::layout_gate::modal_window(crate::host_hang::TITLE);
    for zoom in crate::layout_gate::SCALES {
        let name = "Tape Hiss Pro With A Very Long Plug-in Name That Wraps Over Several Lines Of The Message 7";
        let mut t = T::stuck_named(name, zoom);
        crate::layout_gate::watch(&t.ctx, layer);
        t.frames(10);
        assert_eq!(t.ctx.pixels_per_point(), zoom);
        assert!(t.app.host_hang.layout.hide_label.contains(name));
        crate::layout_gate::assert_clean(&t.ctx, layer);
    }
}

/// #770 round 2: the message is a modal above any other dialog. With About open when the plug-in
/// stops answering, its buttons work; Later returns to About, which still holds the app.
#[test]
fn the_message_sits_over_an_open_dialog_and_its_buttons_work() {
    let mut t = T::stuck_with("Tape Hiss Pro", 1.0, |app| app.about.open = true);
    assert!(t.app.about.open, "About is open under the message");
    let top = crate::theme::modal_window_layer(crate::host_hang::TITLE);
    assert!(crate::modal::is_top(&t.ctx, top), "the message is the top dialog");
    let later = t.app.host_hang.layout.later.expect("Later");
    t.click(later);
    assert!(t.app.host_hang.layout.lines.is_empty(), "Later, clicked over About, hides the message");
    assert!(t.app.about.open, "About is still open");
    t.frames(3);
    assert!(crate::modal::is_top(&t.ctx, crate::theme::modal_window_layer("About transit")), "About holds the app again");
}

/// Hide works over an open dialog too.
#[test]
fn hide_works_over_an_open_dialog() {
    let mut t = T::stuck_with("Tape Hiss Pro", 1.0, |app| app.about.open = true);
    let hide = t.app.host_hang.layout.hide.expect("Hide");
    t.click(hide);
    assert!(t.app.status.starts_with("Asked the plug-in windows to hide"), "Hide, clicked over About, ran: {}", t.app.status);
    assert!(t.app.host_hang.layout.lines.is_empty());
    assert!(t.app.about.open);
}

/// #770 round 3: the message coming back over About and a save question is the dialog that owns
/// the keys from the frame it is raised: neither on that frame nor the next does Escape close About
/// or cancel the question, nor Enter answer it.
#[test]
fn the_message_owns_the_keys_from_the_frame_it_comes_back() {
    let mut t = T::stuck_with("Tape Hiss Pro", 1.0, |_| {});
    let later = t.app.host_hang.layout.later.expect("Later");
    t.click(later);
    assert!(t.app.host_hang.layout.lines.is_empty(), "Later hid the message");
    t.app.about.open = true;
    t.frames(3);
    t.app.dialog = Some(crate::Dialog::SaveChanges { then: ("session.new".into(), json!({})) });
    t.frames(3);
    t.app.host_hang.forget_later();
    let keys = || {
        vec![
            egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE },
            egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE },
        ]
    };
    t.frame(keys());
    assert!(!t.app.host_hang.layout.lines.is_empty(), "the message is back");
    t.frame(keys());
    t.frames(2);
    assert!(t.app.about.open, "About stays open under the message");
    assert!(matches!(t.app.dialog, Some(crate::Dialog::SaveChanges { .. })), "the save question is neither cancelled nor answered");
}

/// #771: the message holds the import queue as any dialog does. A file queued while it is up is
/// prepared but not placed until Later lets the app go; then it lands, nothing lost.
#[test]
fn an_import_waits_while_the_message_is_up_and_lands_after_later() {
    let mut t = T::stuck();
    let dir = transit_test_support::TestDir::new("host-hang-import");
    std::fs::create_dir_all(&dir).unwrap();
    // A mono 16-bit WAV of 4800 frames at 48 kHz.
    let mut wav = Vec::new();
    for v in [0x4646_4952u32, 36 + 4_800 * 2, 0x4556_4157, 0x2074_6d66, 16, 0x0001_0001, 48_000, 48_000 * 2, 0x0010_0002, 0x6174_6164, 4_800 * 2] {
        wav.extend(v.to_le_bytes());
    }
    wav.extend(std::iter::repeat_n([0x00u8, 0x20], 4_800).flatten());
    let path = dir.join("Held.wav");
    std::fs::write(&path, wav).unwrap();
    let track = transit_model::TrackId(t.app.run("track.new", json!({"kind": "audio", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
    t.app.queue_imports(std::slice::from_ref(&path), Some(track), 0, 0).unwrap();
    let ready = t.frames_until(Duration::from_secs(5), |t| t.app.imports.items.first().is_some_and(|i| i.state == "done"));
    t.frames(30);
    assert!(ready, "the file is prepared behind the message: {}", t.app.status);
    let clips = |t: &T| t.app.engine.session().track(track).unwrap().clips().len();
    assert_eq!(clips(&t), 0, "nothing is placed while the message is up");
    assert!(t.app.imports.active(), "the import still waits");
    let later = t.app.host_hang.layout.later.expect("Later");
    t.click(later);
    let landed = t.frames_until(Duration::from_secs(5), |t| !t.app.imports.active());
    assert!(landed && clips(&t) == 1, "the import lands once the message is gone: {}", t.app.status);
}
