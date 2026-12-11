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

/// Quit with unsaved changes while a print renders (File > Quit or the window's close button):
/// the render ends before the save question goes up, so the Save that answers it writes the
/// session instead of being refused with "Finish or cancel the render first" (review N4).
/// Base failure: `request_close` left the print running; `save()` was refused and returned false.
/// Negative control: drop the `cancel_renders_for_close` call from `request_close`.
// timing: host-timeout every handshake gives up after STALL (30 s), past the 10 s request timeout
#[test]
fn quit_ends_a_render_before_the_save_question_and_save_writes() {
    let (mut app, t, host, release, started) = rig();
    let dir = transit_test_support::TestDir::new("ui-render-quit-save");
    let path = dir.join("Quit.transit");
    app.engine.path = Some(path.to_string_lossy().into_owned());
    app.run("mix.volume", serde_json::json!({"tracks": [t.0], "db": -3.0})).unwrap();
    app.toggle_freeze(t).unwrap();
    started.recv_timeout(STALL).unwrap();
    assert!(app.finish.render.is_some());
    app.request_close();
    assert!(app.finish.render.is_none(), "Quit ended the render first");
    assert!(matches!(app.dialog, Some(crate::Dialog::SaveChanges { .. })), "the save question is up");
    assert!(app.save(), "Save in the quit flow writes: {}", app.status);
    assert!(path.exists());
    release.send(()).unwrap();
    transit_engine::io::offline_render::hooks::clear();
    assert!(host.shutdown(STALL));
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
