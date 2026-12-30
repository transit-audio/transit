//! ADR 0018, amendment 2026-12-09, tests H.6 and H.15 (the studio's half): a render started from
//! the UI never blocks a frame while the plug-in main thread makes its instances, shows what it
//! waits for in the progress window, applies its edit in one undo step when it completes, and ends
//! at once on Cancel with the document unchanged and no file. Frames are counted (each frame is one
//! `step_bounce` call), never timed; the plug-in main thread is held by channels.

use super::*;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use transit_mix::{InstanceSpec, NewInstance};
use transit_model::{ChannelFormat, Clip, Insert, SourceAudio, SourceId, TrackKind};
use transit_plugin_host::{Config, Hooks, Host};

/// A stall guard for every handshake: never a measurement.
const STALL: Duration = Duration::from_secs(30);
const ID: &str = "clap:test.ui-render";

/// A gain standing in for a hosted insert; when it has a sender, it says on which thread it drops.
struct Fake(Box<dyn transit_dsp::Plugin>, Option<mpsc::Sender<std::thread::ThreadId>>);

impl Drop for Fake {
    fn drop(&mut self) {
        if let Some(dropped) = &self.1 {
            let _ = dropped.send(std::thread::current().id());
        }
    }
}

impl transit_dsp::Plugin for Fake {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.0.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.0.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.0.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.0.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.0.process(io, frames);
    }
}

fn fake(ch: usize) -> NewInstance {
    told(ch, None)
}

/// [`fake`], saying on `dropped` the thread it drops on.
fn told(ch: usize, dropped: Option<mpsc::Sender<std::thread::ThreadId>>) -> NewInstance {
    let mut inner = transit_dsp::create("gain").unwrap();
    inner.prepare(48_000.0, 1024, ch);
    NewInstance { plugin: Box::new(Fake(inner, dropped)), refused_state: false }
}

/// The studio with one audio track ("Keys", a second of DC) carrying the fake hosted insert, and a
/// test host whose first creation waits for `release` after saying it `started`.
fn rig() -> (StudioApp, TrackId, Host, mpsc::Sender<()>, mpsc::Receiver<()>) {
    let host = Host::new(Config { inline: false, hooks: Hooks::default(), ..Config::default() });
    let (release, hold) = mpsc::channel::<()>();
    let (started_tx, started) = mpsc::channel::<()>();
    let hold = Mutex::new(Some((hold, started_tx)));
    transit_engine::io::offline_render::hooks::install(
        host.clone(),
        Arc::new(move |spec: &InstanceSpec, _, _| {
            if let Some((h, started)) = hold.lock().unwrap().take() {
                started.send(()).unwrap();
                let _ = h.recv_timeout(STALL);
            }
            Some(fake(spec.ch))
        }),
    );
    let mut app = crate::tests::app();
    let s = app.engine.session_mut();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Keys"));
    s.pool
        .insert(SourceId(900), Arc::new(SourceAudio::new(transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 48_000]] })));
    let clip = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(clip, "dc", SourceId(900), 0, 0, 48_000));
    tr.mixer.inserts[0] = Some(Insert::new(ID));
    (app, t, host, release, started)
}

/// H.6 (UI half): Freeze from the track header renders in the progress window. While the plug-in
/// main thread is held in the render's creation, every frame returns, the window says what it
/// waits for, and the document is untouched; when the creation returns the freeze completes over
/// frames and applies as one undo step, with the status line it always had.
/// Base failure: `toggle_freeze` ran `track.freeze` inside the click and blocked the frame until
/// the creation returned (here: the held creation would hold the test forever; stall guard).
/// Negative control: `start_render` running the job to completion (`PrintJob::run`) instead of
/// storing it: the first call never returns while the creation is held.
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn a_freeze_from_the_ui_never_blocks_a_frame_and_applies_one_undo_step() {
    let (mut app, t, host, release, started) = rig();
    let ctx = egui::Context::default();
    let before = app.engine.session_arc();
    let r = app.toggle_freeze(t).unwrap();
    assert_eq!(r["started"], "track.freeze");
    started.recv_timeout(STALL).unwrap();
    for _ in 0..10 {
        crate::finish::step_bounce(&mut app, &ctx);
        assert!(std::sync::Arc::ptr_eq(&before, &app.engine.session_arc()), "untouched while it renders");
        let (title, _, waiting) = app.finish.render.as_ref().expect("still rendering").shown();
        assert_eq!(title, "Freezing Keys");
        assert!(waiting.is_some_and(|w| w.starts_with("Waiting for ")), "the progress window says what it waits for");
    }
    release.send(()).unwrap();
    app.finish_render_now();
    transit_engine::io::offline_render::hooks::clear();
    assert!(app.engine.session().track(t).unwrap().freeze.is_some(), "{}", app.status);
    assert!(app.status.starts_with("Froze Keys"), "{}", app.status);
    app.run("edit.undo", serde_json::json!({})).unwrap();
    assert!(app.engine.session().track(t).unwrap().freeze.is_none(), "one undo step");
    assert!(host.shutdown(STALL));
}

/// H.15 (UI half) and H.7 from the UI: a render waiting behind the plug-in main thread ends at once
/// on Cancel (the progress window's button, `cancel_bounce`): the document is unchanged, the status
/// line says what was cancelled, and the late instance is destroyed on its host thread.
/// Negative control: `cancel_render` leaving `finish.render` in place: the next frame still renders.
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn cancel_while_waiting_ends_the_render_at_once_with_the_document_unchanged() {
    let (mut app, t, host, release, started) = rig();
    let ctx = egui::Context::default();
    let before = app.engine.session_arc();
    app.flatten_track(t).unwrap();
    started.recv_timeout(STALL).unwrap();
    crate::finish::step_bounce(&mut app, &ctx);
    app.cancel_bounce();
    assert!(app.finish.render.is_none(), "ended at once");
    assert_eq!(app.status, "Flattening Keys cancelled");
    assert!(std::sync::Arc::ptr_eq(&before, &app.engine.session_arc()), "the document is unchanged");
    crate::finish::step_bounce(&mut app, &ctx);
    release.send(()).unwrap();
    transit_engine::io::offline_render::hooks::clear();
    assert!(host.shutdown(STALL));
}

/// A render waits while a plug-in's own nested loop (its popup menu, macOS) runs the frames, and goes
/// on when it ends: its steps make, run and drop plug-ins on this thread.
/// Negative control: `step_bounce` without its nested-loop check: the freeze ends inside the loop.
// timing: host-timeout the handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn a_render_waits_while_a_plug_ins_nested_loop_runs_the_frames() {
    let (mut app, t, host, release, started) = rig();
    let ctx = egui::Context::default();
    let before = app.engine.session_arc();
    app.toggle_freeze(t).unwrap();
    started.recv_timeout(STALL).unwrap();
    release.send(()).unwrap();
    transit_plugin_host::force_nested_loop(true);
    for _ in 0..300 {
        crate::finish::step_bounce(&mut app, &ctx);
        assert!(app.finish.render.is_some() && std::sync::Arc::ptr_eq(&before, &app.engine.session_arc()), "it waits");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    transit_plugin_host::force_nested_loop(false);
    app.finish_render_now();
    transit_engine::io::offline_render::hooks::clear();
    assert!(app.engine.session().track(t).unwrap().freeze.is_some(), "{}", app.status);
    assert!(host.shutdown(STALL));
}

/// While a print renders, a command that would edit the document is refused (a print job runs its
/// command again on the document it started on); Quit cancels the render.
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn edits_wait_while_a_print_renders_and_quit_cancels_it() {
    let (mut app, t, host, release, started) = rig();
    app.toggle_freeze(t).unwrap();
    started.recv_timeout(STALL).unwrap();
    assert!(app.run("mix.volume", serde_json::json!({"tracks": [t.0], "db": -3.0})).is_err());
    assert_eq!(app.status, "Finish or cancel the render first");
    assert!(app.finish.render.is_some());
    assert!(!crate::finish::refuses(&mut app, "app.quit") && app.finish.render.is_none(), "Quit cancels the render");
    release.send(()).unwrap();
    transit_engine::io::offline_render::hooks::clear();
    assert!(host.shutdown(STALL));
}

/// Closing from any entry path ends a stepped render when it begins (#789 with ADR 0018 G.2). The
/// control channel's `app.quit` sets the quit flag directly, so closing begins without the run
/// path's `refuses`: the print is dropped there, before the close's plug-in host step, and its
/// instance, made late by a creation still held when closing began, is destroyed on the host thread
/// that made it (E.6), before hosting shuts down.
/// Base failure: `cancel_renders_for_close` did not end `finish.render`: the print is still there
/// once closing has begun (and every closing frame returns before `step_bounce`).
/// Negative control: drop `app.cancel_render()` and the `render` line from
/// `cancel_renders_for_close`.
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn closing_ends_a_stepped_render_before_plug_in_hosting_shuts_down() {
    let (mut app, t, host, release, _) = rig();
    drop(release);
    let (release, hold) = mpsc::channel::<()>();
    let (made_on_tx, made_on) = mpsc::channel::<std::thread::ThreadId>();
    let (dropped_tx, dropped_on) = mpsc::channel::<std::thread::ThreadId>();
    let held = Mutex::new(Some((hold, made_on_tx, dropped_tx)));
    transit_engine::io::offline_render::hooks::install(
        host.clone(),
        Arc::new(move |spec: &InstanceSpec, _, _| {
            let Some((h, made_on, dropped)) = held.lock().unwrap().take() else { return Some(fake(spec.ch)) };
            made_on.send(std::thread::current().id()).unwrap();
            let _ = h.recv_timeout(STALL);
            Some(told(spec.ch, Some(dropped)))
        }),
    );
    app.toggle_freeze(t).unwrap();
    let host_thread = made_on.recv_timeout(STALL).unwrap();
    // What the control channel's `app.quit` does, then the frame's first closing work.
    app.quit_requested = true;
    app.begin_close();
    assert!(app.closing());
    assert!(app.finish.render.is_none(), "closing ended the print before the plug-in host step");
    release.send(()).unwrap();
    assert_eq!(dropped_on.recv_timeout(STALL).unwrap(), host_thread, "the late instance is destroyed on its host thread");
    assert_ne!(host_thread, std::thread::current().id());
    transit_engine::io::offline_render::hooks::clear();
    assert!(host.shutdown(STALL));
}

/// Quit with unsaved changes while a print renders (File > Quit or the window's close button): one
/// question says the render is running and Quit cancels it, with the save choice; nothing is
/// cancelled while it is up. Save and Quit cancels the render first, so the Save writes the session
/// instead of being refused with "Finish or cancel the render first" (review N4), then quits.
/// Base failure: `request_close` cancelled the print before any question (review D9), and the
/// question was the plain save question.
/// Negative control: answering Save and Quit without the `cancel_renders_for_close` call: the Save
/// is refused and transit stays open.
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn quit_asks_before_cancelling_a_render_and_save_and_quit_cancels_saves_and_quits() {
    let (mut app, t, host, release, started) = rig();
    let dir = transit_test_support::TestDir::new("ui-render-quit-save");
    let path = dir.join("Quit.transit");
    app.engine.path = Some(path.to_string_lossy().into_owned());
    app.run("mix.volume", serde_json::json!({"tracks": [t.0], "db": -3.0})).unwrap();
    app.toggle_freeze(t).unwrap();
    started.recv_timeout(STALL).unwrap();
    app.request_close();
    assert!(app.finish.render.is_some(), "nothing is cancelled before the answer");
    assert!(matches!(app.dialog, Some(crate::Dialog::QuitRendering { dirty: true, .. })), "the one quit question is up");
    app.answer_quit_question(crate::chrome::Choice::Default);
    assert!(app.finish.render.is_none(), "Save and Quit cancelled the render");
    assert!(path.exists(), "Save and Quit wrote the session: {}", app.status);
    assert!(!app.engine.is_dirty());
    assert!(app.quit_requested, "then quit");
    release.send(()).unwrap();
    transit_engine::io::offline_render::hooks::clear();
    assert!(host.shutdown(STALL));
}

/// The quit question's Cancel, with and without unsaved changes: the render keeps running, the
/// document is the same one, its unsaved state is as it was, no file is written and transit stays
/// open; the dialog it covered comes back. Base failure: `request_close` had already cancelled the
/// render (review D9). Negative control: `cancel_renders_for_close` before the Cancel return in
/// `answer_quit_question`: the render is gone.
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn cancel_on_the_quit_question_leaves_the_render_running_and_the_session_untouched() {
    for dirty in [false, true] {
        let (mut app, t, host, release, started) = rig();
        let dir = transit_test_support::TestDir::new(if dirty { "ui-render-quit-cancel-dirty" } else { "ui-render-quit-cancel-clean" });
        let path = dir.join("Quit.transit");
        app.engine.path = Some(path.to_string_lossy().into_owned());
        if dirty {
            app.run("mix.volume", serde_json::json!({"tracks": [t.0], "db": -3.0})).unwrap();
        } else {
            app.engine.mark_clean();
        }
        app.toggle_freeze(t).unwrap();
        started.recv_timeout(STALL).unwrap();
        app.dialog = Some(crate::Dialog::Bounce);
        let before = app.engine.session_arc();
        app.request_close();
        assert!(matches!(app.dialog, Some(crate::Dialog::QuitRendering { dirty: d, .. }) if d == dirty), "dirty {dirty}");
        app.answer_quit_question(crate::chrome::Choice::Cancel);
        assert!(app.finish.render.is_some(), "the render keeps running (dirty {dirty})");
        assert!(matches!(app.dialog, Some(crate::Dialog::Bounce)), "the covered dialog is back");
        assert!(std::sync::Arc::ptr_eq(&before, &app.engine.session_arc()), "the document is untouched");
        assert_eq!(app.engine.is_dirty(), dirty);
        assert!(!path.exists(), "nothing saved");
        assert!(!app.quit_requested && !app.closing(), "transit stays open");
        // The render goes on to apply its freeze, as it would have without the question.
        release.send(()).unwrap();
        app.finish_render_now();
        assert!(app.engine.session().track(t).unwrap().freeze.is_some(), "{}", app.status);
        transit_engine::io::offline_render::hooks::clear();
        assert!(host.shutdown(STALL));
    }
}

/// Don't Save cancels the render and quits without writing; Quit on a clean session cancels it and
/// quits. Base failure: there was no such choice; the render was gone before the save question.
/// Negative control: the quitting branch of `answer_quit_question` without `cancel_renders_for_close`:
/// the render is still there.
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn dont_save_and_quit_cancel_the_render_and_quit() {
    for dirty in [true, false] {
        let (mut app, t, host, release, started) = rig();
        let dir = transit_test_support::TestDir::new(if dirty { "ui-render-quit-dont-save" } else { "ui-render-quit-clean" });
        let path = dir.join("Quit.transit");
        app.engine.path = Some(path.to_string_lossy().into_owned());
        if dirty {
            app.run("mix.volume", serde_json::json!({"tracks": [t.0], "db": -3.0})).unwrap();
        } else {
            app.engine.mark_clean();
        }
        app.toggle_freeze(t).unwrap();
        started.recv_timeout(STALL).unwrap();
        app.request_close();
        let choice = if dirty { crate::chrome::Choice::Third } else { crate::chrome::Choice::Default };
        app.answer_quit_question(choice);
        assert!(app.finish.render.is_none(), "the render is cancelled (dirty {dirty})");
        assert!(app.status.ends_with("cancelled"), "the status line says so: {}", app.status);
        assert!(!path.exists(), "nothing saved");
        assert!(app.quit_requested, "quit (dirty {dirty})");
        release.send(()).unwrap();
        transit_engine::io::offline_render::hooks::clear();
        assert!(host.shutdown(STALL));
    }
}

/// Save and Quit whose Save fails: the render was cancelled first (the Save needs it gone) and
/// cannot be brought back, so the status line says so with the reason, and transit stays open with
/// the changes unsaved. Base failure: the failed Save's line named only the write error.
/// Negative control: drop the `save_failed_text` line: the status is the bare save error.
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn a_failed_save_after_the_render_was_cancelled_says_so_and_stays_open() {
    let (mut app, t, host, release, started) = rig();
    let dir = transit_test_support::TestDir::new("ui-render-quit-save-fails");
    // A folder where the file should be: the write fails.
    let path = dir.join("Quit.transit");
    std::fs::create_dir_all(&path).unwrap();
    app.engine.path = Some(path.to_string_lossy().into_owned());
    app.run("mix.volume", serde_json::json!({"tracks": [t.0], "db": -3.0})).unwrap();
    app.toggle_freeze(t).unwrap();
    started.recv_timeout(STALL).unwrap();
    app.request_close();
    app.answer_quit_question(crate::chrome::Choice::Default);
    assert!(app.finish.render.is_none());
    assert!(!app.quit_requested && app.dialog.is_none(), "transit stays open");
    assert!(app.engine.is_dirty(), "the changes are still unsaved");
    assert!(app.status.starts_with("Not saved: "), "{}", app.status);
    assert!(app.status.ends_with("The freeze was cancelled; transit stays open."), "{}", app.status);
    assert_eq!(crate::closing::save_failed_text(None, "export"), "Not saved. The export was cancelled; transit stays open.");
    release.send(()).unwrap();
    transit_engine::io::offline_render::hooks::clear();
    assert!(host.shutdown(STALL));
}

/// Frames of the whole app at `zoom` pixels per point, `keys` pressed on the last one.
fn frames(app: &mut StudioApp, ctx: &egui::Context, time: &mut f64, n: usize, keys: &[egui::Key]) {
    for i in 0..n {
        *time += 1.0 / 60.0;
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))),
            time: Some(*time),
            ..Default::default()
        };
        if i + 1 == n {
            for key in keys {
                raw.events.push(egui::Event::Key { key: *key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
            }
        }
        app.raw_input_hook(&mut raw);
        let mut out = ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
    }
}

/// The quit question as drawn, at 1, 1.5 and 2 pixels per point, dirty and clean: its texts and
/// buttons (the save question's order: Don't Save alone left, Cancel, the default rightmost; Quit
/// and Cancel when clean), everything inside the modal's padding, no button over text or another
/// button; Escape is Cancel: the render runs on and transit stays open. The progress window is not
/// drawn under it. Base failure: there was no quit question.
/// Negative control: the question drawn with `chrome::modal_with(.., Primary::Plain)`: Enter and
/// the default style are gone (the `default` assertion fails).
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn the_quit_question_lays_out_inside_its_padding_and_escape_cancels() {
    use crate::layout_gate;
    for zoom in [1.0, 1.5, 2.0] {
        for dirty in [true, false] {
            let (mut app, t, host, release, started) = rig();
            app.engine.session_mut().name = "A session name long enough to wrap the question onto a second line".into();
            if dirty {
                app.run("mix.volume", serde_json::json!({"tracks": [t.0], "db": -3.0})).unwrap();
            } else {
                app.engine.mark_clean();
            }
            app.ui.ui_zoom = zoom;
            let ctx = egui::Context::default();
            let layer = layout_gate::modal_layer(crate::closing::quit_question_id());
            layout_gate::watch(&ctx, layer);
            let mut time = 0.0;
            frames(&mut app, &ctx, &mut time, 3, &[]);
            app.toggle_freeze(t).unwrap();
            started.recv_timeout(STALL).unwrap();
            let progress = crate::modal::layer_of(egui::Id::new("bounce_progress"));
            frames(&mut app, &ctx, &mut time, 3, &[]);
            assert!(ctx.memory(|m| m.areas().visible_last_frame(&progress)), "the progress window is up while it renders");
            app.request_close();
            frames(&mut app, &ctx, &mut time, 3, &[]);
            assert!(!ctx.memory(|m| m.areas().visible_last_frame(&progress)), "the question stands alone over the render");
            assert_eq!(ctx.pixels_per_point(), zoom);
            layout_gate::assert_clean(&ctx, layer);
            let l = crate::chrome::modal_layout(&ctx, crate::closing::quit_question_id()).expect("the quit question was drawn");
            let texts: Vec<&str> = l.buttons.iter().map(|b| b.text.as_str()).collect();
            if dirty {
                assert_eq!(texts, ["Don't Save", "Cancel", "Save and Quit"]);
                assert_eq!(
                    l.detail_text.as_deref(),
                    Some("Freezing Keys is running. Quitting cancels it. Your changes are lost if you don't save them.")
                );
            } else {
                assert_eq!(texts, ["Cancel", "Quit"]);
                assert_eq!(l.detail_text.as_deref(), Some("Freezing Keys is running. Quitting cancels it."));
            }
            assert!(l.buttons.last().unwrap().default, "the rightmost is the default (Enter)");
            let [top, side, bottom] = crate::tokens::chrome::MODAL_PADDING;
            let inner = [l.rect[0] + side, l.rect[1] + top, l.rect[2] - side, l.rect[3] - bottom];
            let mut parts = vec![l.question, l.detail.expect("the detail line")];
            parts.extend(l.buttons.iter().map(|b| b.rect));
            for r in parts {
                let inside = r[0] >= inner[0] - 1.5 && r[1] >= inner[1] - 1.5 && r[2] <= inner[2] + 1.5 && r[3] <= inner[3] + 1.5;
                assert!(inside, "{r:?} inside the padding {inner:?} at {zoom} ppp (dirty {dirty})");
            }
            frames(&mut app, &ctx, &mut time, 1, &[egui::Key::Escape]);
            assert!(app.dialog.is_none(), "Escape answered the question");
            assert!(app.finish.render.is_some(), "Escape cancelled nothing");
            assert!(!app.quit_requested && !app.closing(), "transit stays open");
            release.send(()).unwrap();
            app.finish_render_now();
            transit_engine::io::offline_render::hooks::clear();
            assert!(host.shutdown(STALL));
        }
    }
}

/// A print is not started while a real-time bounce runs: the frame loop steps the real-time render
/// alone, so the print would wait unstepped and hold every edit. The existing message, and nothing
/// is submitted or changed. Negative control: drop `realtime.running` from `start_render`'s busy
/// check (the freeze starts: `{"started": ...}`).
#[test]
fn a_print_is_refused_while_a_real_time_bounce_runs() {
    let mut app = crate::tests::app();
    let t = app.engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Keys"));
    app.finish.realtime.running = Some(crate::finish::Rendering {
        path: "mix.wav".into(),
        stems: Vec::new(),
        range: transit_time::Range::new(0, 48_000),
        tracks: Vec::new(),
        uncompensated: Vec::new(),
        sample_rate: transit_time::SampleRate::default(),
    });
    let before = app.engine.session_arc();
    assert_eq!(app.toggle_freeze(t), Err("Finish or cancel the render first".to_string()));
    assert_eq!(app.status, "Finish or cancel the render first");
    assert!(app.finish.render.is_none());
    assert!(std::sync::Arc::ptr_eq(&before, &app.engine.session_arc()));
}

/// E.4 in the studio: Export Stems by output path names a hosted insert that refused its stored
/// state in the status line it ends with (consolidated stems read their reply's entries the same
/// way). Base failure: the status line had no plug-in report (`PathBounced` carried none).
/// Negative control: drop the `plugin_issues` loop in `step_path_bounce`.
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn stems_by_output_path_name_a_plugin_that_refused_its_state_in_the_status_line() {
    let (mut app, _, host, release, _) = rig();
    drop(release);
    transit_engine::io::offline_render::hooks::install(
        host.clone(),
        Arc::new(|spec: &InstanceSpec, _, _| Some(NewInstance { refused_state: true, ..fake(spec.ch) })),
    );
    let dir = transit_test_support::TestDir::new("ui-render-path-report");
    let p = serde_json::json!({"dir": dir.to_string_lossy(), "paths": ["main"], "start": 0, "end": 4800});
    app.finish.path_job = Some(transit_engine::cmd::bounce_paths_job(&app.engine, &p).unwrap());
    let ctx = egui::Context::default();
    let mut frames = 0;
    while app.finish.path_job.is_some() {
        frames += 1;
        assert!(frames < 1_000_000, "the export never finished");
        crate::finish::step_bounce(&mut app, &ctx);
        std::thread::yield_now();
    }
    transit_engine::io::offline_render::hooks::clear();
    assert!(app.status.starts_with("Exported 1 stems to "), "{}", app.status);
    assert!(app.status.contains("Keys: clap:test.ui-render (insert 1) did not accept its stored state"), "{}", app.status);
    assert!(host.shutdown(STALL));
}

/// Starts stems by output path in `dir` (an export: its own copy of the session); the rig's held
/// creation keeps it running until `release`.
fn start_export(app: &mut StudioApp, dir: &std::path::Path) {
    let p = serde_json::json!({"dir": dir.to_string_lossy(), "paths": ["main"], "start": 0, "end": 4800});
    app.finish.path_job = Some(transit_engine::cmd::bounce_paths_job(&app.engine, &p).unwrap());
}

/// Steps the export to its end outside any frame (the frame loop's `step_bounce`).
fn finish_export(app: &mut StudioApp) {
    let ctx = egui::Context::default();
    let mut frames = 0;
    while app.finish.path_job.is_some() {
        frames += 1;
        assert!(frames < 1_000_000, "the export never finished");
        crate::finish::step_bounce(app, &ctx);
        std::thread::yield_now();
    }
}

fn quit_phase(app: &StudioApp) -> Option<(bool, crate::closing::QuitPhase)> {
    match &app.dialog {
        Some(crate::Dialog::QuitRendering { dirty, phase, .. }) => Some((*dirty, *phase)),
        _ => None,
    }
}

/// The render finishing under the quit question never quits: the question stays up, its detail
/// says the render finished (drawn first in the form it had, so an answer means what its button
/// said), and a finished freeze, which leaves unsaved changes, turns it into the save question in
/// place. Base failure: the question was withdrawn and Quit asked again (review Q4).
/// Negative control: withdraw the question in `quit_question` when the render is gone (the r1
/// code): the question is not up.
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn the_render_finishing_under_the_quit_question_keeps_it_up_and_says_so() {
    use crate::closing::QuitPhase;
    let (mut app, t, host, release, started) = rig();
    app.engine.mark_clean();
    let ctx = egui::Context::default();
    let mut time = 0.0;
    frames(&mut app, &ctx, &mut time, 2, &[]);
    app.toggle_freeze(t).unwrap();
    started.recv_timeout(STALL).unwrap();
    app.request_close();
    frames(&mut app, &ctx, &mut time, 3, &[]);
    assert_eq!(quit_phase(&app), Some((false, QuitPhase::Running)));
    release.send(()).unwrap();
    app.finish_render_now();
    frames(&mut app, &ctx, &mut time, 1, &[]);
    let l = crate::chrome::modal_layout(&ctx, crate::closing::quit_question_id()).expect("the question is up");
    assert_eq!(l.detail_text.as_deref(), Some("The freeze finished."), "said in the form it had");
    assert_eq!(l.buttons.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Cancel", "Quit"]);
    frames(&mut app, &ctx, &mut time, 2, &[]);
    assert_eq!(quit_phase(&app), Some((true, QuitPhase::Finished)), "the save question in place");
    let l = crate::chrome::modal_layout(&ctx, crate::closing::quit_question_id()).expect("the question is up");
    assert_eq!(l.detail_text.as_deref(), Some("The freeze finished. Your changes are lost if you don't save them."));
    assert_eq!(l.buttons.iter().map(|b| b.text.as_str()).collect::<Vec<_>>(), ["Don't Save", "Cancel", "Save and Quit"]);
    assert!(!app.quit_requested && !app.closing(), "transit never quits on an unanswered question");
    transit_engine::io::offline_render::hooks::clear();
    assert!(host.shutdown(STALL));
}

/// Escape (Cancel) in the frame the question finds its export finished is honored: nothing quits
/// and the covered dialog comes back; a Quit asked after that quits. Base failure: the question
/// was withdrawn before the answer was read and a clean session quit. Negative control: the r1
/// withdrawal in `quit_question`: `quit_requested` is set by the Escape frame.
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn cancel_in_the_frame_the_render_finishes_is_honored_and_then_quit_quits() {
    let (mut app, _, host, release, started) = rig();
    app.engine.mark_clean();
    let dir = transit_test_support::TestDir::new("ui-render-quit-finish-cancel");
    let ctx = egui::Context::default();
    let mut time = 0.0;
    frames(&mut app, &ctx, &mut time, 2, &[]);
    start_export(&mut app, &dir);
    started.recv_timeout(STALL).unwrap();
    app.dialog = Some(crate::Dialog::Bounce);
    app.request_close();
    frames(&mut app, &ctx, &mut time, 3, &[]);
    assert!(app.finish.path_job.is_some() && quit_phase(&app).is_some());
    release.send(()).unwrap();
    finish_export(&mut app);
    frames(&mut app, &ctx, &mut time, 1, &[egui::Key::Escape]);
    assert!(!app.quit_requested && !app.closing(), "Cancel in the finishing frame is honored");
    assert!(matches!(app.dialog, Some(crate::Dialog::Bounce)), "the covered dialog is back");
    app.request_close();
    assert!(app.quit_requested, "then Quit quits");
    transit_engine::io::offline_render::hooks::clear();
    assert!(host.shutdown(STALL));
}

/// Quit on a session with no recorded changes, when the full check after the cancel finds some (a
/// take that landed after the question was asked, here an edit): the save question that follows
/// says the export was cancelled, its Cancel reads Stay Open, and it keeps transit open with the
/// export gone. Base failure: the follow-up was the plain save question. Negative control: the
/// follow-up's phase `Finished` instead of `Cancelled`: its detail says "finished".
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn a_change_found_after_the_cancel_asks_to_save_saying_the_render_was_cancelled() {
    use crate::closing::QuitPhase;
    let (mut app, t, host, release, started) = rig();
    app.engine.mark_clean();
    let dir = transit_test_support::TestDir::new("ui-render-quit-late-change");
    start_export(&mut app, &dir);
    started.recv_timeout(STALL).unwrap();
    app.request_close();
    assert_eq!(quit_phase(&app), Some((false, QuitPhase::Running)));
    app.run("mix.volume", serde_json::json!({"tracks": [t.0], "db": -3.0})).unwrap();
    app.answer_quit_question(crate::chrome::Choice::Default);
    assert!(app.finish.path_job.is_none(), "Quit cancelled the export");
    assert_eq!(quit_phase(&app), Some((true, QuitPhase::Cancelled)));
    let ask = crate::closing::quit_question_ask(&app).expect("the save question follows");
    assert_eq!(ask.detail.as_deref(), Some("The export was cancelled. Your changes are lost if you don't save them."));
    assert_eq!((ask.third, ask.cancel, ask.default), (Some("Don't Save"), "Stay Open", "Save and Quit"));
    app.answer_quit_question(crate::chrome::Choice::Cancel);
    assert!(app.dialog.is_none() && !app.quit_requested && !app.closing(), "transit stays open");
    assert!(app.engine.is_dirty(), "the changes are kept");
    release.send(()).unwrap();
    transit_engine::io::offline_render::hooks::clear();
    assert!(host.shutdown(STALL));
}

/// A quitting answer given before a recording take's Stop has landed leaves the render running and
/// applies once the take has stopped: the render is cancelled then and Quit goes ahead (before,
/// `app.quit` was refused while recording and transit stayed open with the render cancelled).
/// Negative control: drop the take-stop wait in `answer_quit_question`: the render is cancelled at
/// once and nothing quits.
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn a_quit_answer_waits_for_the_take_to_stop_before_cancelling_the_render() {
    let (mut app, t, host, release, started) = rig();
    app.engine.mark_clean();
    app.toggle_freeze(t).unwrap();
    started.recv_timeout(STALL).unwrap();
    app.request_close();
    // The take's Stop has not landed yet when the answer comes.
    crate::host::testing::set_guard_recording(&mut app, true);
    app.answer_quit_question(crate::chrome::Choice::Default);
    assert!(app.finish.render.is_some(), "the render keeps running until the take has stopped");
    assert!(!app.quit_requested);
    app.retry_close_after_stop();
    assert!(app.finish.render.is_some() && !app.quit_requested, "still waiting");
    crate::host::testing::set_guard_recording(&mut app, false);
    app.retry_close_after_stop();
    assert!(app.finish.render.is_none(), "cancelled once the take stopped");
    assert!(app.quit_requested, "and Quit went ahead: {}", app.status);
    release.send(()).unwrap();
    transit_engine::io::offline_render::hooks::clear();
    assert!(host.shutdown(STALL));
}

/// A second close request while the quit question is up (the window's close button again) changes
/// nothing: the question and the dialog it covers stay as they were. Negative control: drop the
/// `QuitRendering` guard in `request_close`: the question covers itself.
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn a_second_close_request_while_the_quit_question_is_up_changes_nothing() {
    let (mut app, t, host, release, started) = rig();
    app.toggle_freeze(t).unwrap();
    started.recv_timeout(STALL).unwrap();
    app.dialog = Some(crate::Dialog::Bounce);
    app.request_close();
    app.request_close();
    let Some(crate::Dialog::QuitRendering { back, .. }) = &app.dialog else { panic!("the question is up") };
    assert!(matches!(back.as_deref(), Some(crate::Dialog::Bounce)), "it still covers the dialog it covered");
    assert!(app.finish.render.is_some());
    release.send(()).unwrap();
    transit_engine::io::offline_render::hooks::clear();
    assert!(host.shutdown(STALL));
}

/// What the quit question names for each kind of render, and its finished and cancelled lines.
/// Negative control: drop `path_job` from `running_render`'s exports: the stems export is not
/// named.
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn the_quit_question_names_each_render_kind() {
    use crate::closing::{QuitPhase, quit_question_text, running_render};
    let (mut app, t, host, release, started) = rig();
    let dir = transit_test_support::TestDir::new("ui-render-quit-kinds");
    start_export(&mut app, &dir);
    started.recv_timeout(STALL).unwrap();
    assert_eq!(running_render(&app), Some(("An export is running.".to_string(), "export")));
    app.finish.path_job = None;
    app.finish.realtime.running = Some(crate::finish::Rendering {
        path: "mix.wav".into(),
        stems: Vec::new(),
        range: transit_time::Range::new(0, 48_000),
        tracks: Vec::new(),
        uncompensated: Vec::new(),
        sample_rate: transit_time::SampleRate::default(),
    });
    assert_eq!(running_render(&app), Some(("An export is running.".to_string(), "export")), "real time");
    app.finish.realtime.running = None;
    release.send(()).unwrap();
    app.toggle_freeze(t).unwrap();
    assert_eq!(running_render(&app), Some(("Freezing Keys is running.".to_string(), "freeze")));
    app.cancel_render();
    app.flatten_track(t).unwrap();
    assert_eq!(running_render(&app), Some(("Flattening Keys is running.".to_string(), "flatten")));
    app.cancel_render();
    assert_eq!(running_render(&app), None);
    let d = |phase, dirty| quit_question_text("Song", "An export is running.", "bounce", dirty, phase).detail.unwrap();
    assert_eq!(d(QuitPhase::Finished, false), "The bounce finished.");
    assert_eq!(d(QuitPhase::Cancelled, true), "The bounce was cancelled. Your changes are lost if you don't save them.");
    assert_eq!(quit_question_text("Song", "", "export", false, QuitPhase::Finished).question, "Quit transit?");
    transit_engine::io::offline_render::hooks::clear();
    assert!(host.shutdown(STALL));
}

/// Save and Quit when the save location is not chosen (Save As dismissed): the status line is the
/// cancelled render's, not the cancel's own "Freezing Keys cancelled" taken for the Save's answer.
/// Negative control: read `said` before `cancel_renders_for_close`: the line becomes "Not saved:
/// Freezing Keys cancelled. ...".
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn save_and_quit_with_save_as_dismissed_says_the_render_was_cancelled() {
    let (mut app, t, host, release, started) = rig();
    app.engine.path = None;
    app.run("mix.volume", serde_json::json!({"tracks": [t.0], "db": -3.0})).unwrap();
    app.toggle_freeze(t).unwrap();
    started.recv_timeout(STALL).unwrap();
    app.request_close();
    app.answer_quit_question(crate::chrome::Choice::Default);
    assert!(app.finish.render.is_none());
    assert_eq!(app.status, "Not saved. The freeze was cancelled; transit stays open.");
    assert!(!app.quit_requested && app.engine.is_dirty());
    release.send(()).unwrap();
    transit_engine::io::offline_render::hooks::clear();
    assert!(host.shutdown(STALL));
}

/// Quit while an export runs and an automation pass is unfinished, its fader still since the last
/// save (#847): what the pass played is a change to save, though the document says there is none, and
/// the question shows only once playback has stopped and the pass is written.
///
/// Negative controls: `request_close` without `unfinished`: the question says there is nothing to
/// save. `quit_question` without `question_waits`: it is up at once, over the pass still playing.
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn quit_during_an_export_counts_an_unfinished_automation_pass_and_waits_for_it() {
    use crate::closing::QuitPhase;
    let (mut app, t, host, release, started) = rig();
    let dir = transit_test_support::TestDir::new("ui-render-quit-pass");
    let ctx = egui::Context::default();
    let mut time = 0.0;
    app.ui.thin_after_write = false;
    app.set_automation_mode(t, transit_model::AutomationMode::Write).unwrap();
    frames(&mut app, &ctx, &mut time, 2, &[]);
    start_export(&mut app, &dir);
    started.recv_timeout(STALL).unwrap();
    app.run("transport.play", serde_json::json!({})).unwrap();
    frames(&mut app, &ctx, &mut time, 10, &[]);
    app.engine.mark_clean();
    frames(&mut app, &ctx, &mut time, 10, &[]);
    assert!(app.auto.writing && !app.auto.skipped.is_empty(), "a still hold since the save: {}", app.status);
    assert!(!app.unsaved_changes(), "the document has no change");
    let volume = |app: &StudioApp| {
        let track = app.engine.session().track(t).unwrap();
        track.lane(&transit_model::AutoParam::Volume).map_or(0, |l| l.points.len())
    };
    let before = volume(&app);
    app.request_close();
    assert_eq!(quit_phase(&app), Some((true, QuitPhase::Running)), "what the pass played is a change");
    let shown = |ctx: &egui::Context| crate::chrome::modal_layout(ctx, crate::closing::quit_question_id()).is_some();
    frames(&mut app, &ctx, &mut time, 1, &[]);
    assert!(!shown(&ctx), "not asked while the pass is unfinished");
    assert!(!app.is_playing(), "playback is stopped first");
    frames(&mut app, &ctx, &mut time, 3, &[]);
    assert!(shown(&ctx), "asked once the pass has ended");
    assert!(!app.auto.writing && app.auto.skipped.is_empty(), "no pass or hold is open");
    assert!(volume(&app) > before && app.engine.is_dirty(), "the hold is written");
    assert!(app.finish.path_job.is_some(), "the export still runs");
    app.answer_quit_question(crate::chrome::Choice::Cancel);
    release.send(()).unwrap();
    finish_export(&mut app);
    transit_engine::io::offline_render::hooks::clear();
    assert!(host.shutdown(STALL));
}
