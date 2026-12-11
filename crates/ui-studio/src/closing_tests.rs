//! Issue #789: closing runs its steps one per frame while the window paints, says it is closing
//! once it takes a moment, names the plug-in a stuck host thread is inside, gives up at the bound
//! as before, and writes nothing after the final save. Device-free: a device-free Player, a test
//! plug-in host of its own (never the process's), a counted driver release, a stepped clock.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::Services;
use serde_json::json;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc;
use transit_plugin_host::{Config as HostConfig, Host};

/// A frame on the stepped clock in the fast cases.
const FRAME: Duration = Duration::from_millis(16);

struct T {
    app: StudioApp,
    ctx: egui::Context,
    clock: Arc<AtomicU64>,
    step: Duration,
    drivers: Arc<AtomicUsize>,
    time: f64,
}

/// A test host with its own thread and budgets nothing here reaches.
fn threaded_host() -> Host {
    Host::new(HostConfig { timeout: Duration::from_secs(60), creation_timeout: Duration::from_secs(60), inline: false, ..HostConfig::default() })
}

impl T {
    /// An app (on a device-free Player when `player`) whose closing uses `host` and a counted
    /// driver release, on a stepped clock that moves `step` per frame.
    fn new(player: bool, host: Host, step: Duration) -> T {
        let engine = transit_engine::Engine::default();
        let p = player.then(|| transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap());
        let mut app = StudioApp::new(engine, p, Services::default());
        let clock = Arc::new(AtomicU64::new(0));
        let drivers = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&drivers);
        app.close.config = Config {
            host_bound: transit_engine::PLUGIN_HOST_SHUTDOWN_BOUND,
            begin_hosts: Box::new(move || PluginHostsShutdown::of_host(&host)),
            driver_bound: transit_playback::devices::DRIVER_RELEASE_BOUND,
            poll_drivers: Box::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                true
            }),
            release_drivers: Box::new(|| panic!("the staged close polls the drivers; it never blocks on them")),
            clock: Some(Arc::clone(&clock)),
        };
        let mut t = T { app, ctx: egui::Context::default(), clock, step, drivers, time: 0.0 };
        t.frames(3);
        t
    }

    fn frame(&mut self) {
        self.clock.fetch_add(u64::try_from(self.step.as_nanos()).unwrap(), Ordering::AcqRel);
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
    }

    /// Frames until the device-free Player plays the current document (an edit's plan applied),
    /// each frame running its audio side once, as the state-guard rig's `until_loaded` does.
    fn settle(&mut self) {
        for _ in 0..200 {
            if let Some(p) = &self.app.player {
                p.step_device_free();
                if p.plays(&self.app.engine.session_arc()) {
                    return;
                }
            }
            self.frame();
        }
        panic!("the Player did not take the document");
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame();
        }
    }

    /// Frames until the sequence is done, at most `limit`; how many it took. Only for a close with
    /// no real thread to wait for (no autosave writer): every step then takes exactly one frame.
    fn until_closed_within(&mut self, limit: usize) -> usize {
        for n in 1..=limit {
            self.frame();
            if self.app.closed().is_some() {
                return n;
            }
        }
        panic!("closing did not finish in {limit} frames: {:?}", self.app.close_steps());
    }

    /// Frames until the sequence is done, however many the autosave writer thread takes to answer
    /// the close's flushes (a frame count would be load-sensitive), under a give-up only a hang trips.
    fn until_closed(&mut self) {
        let give_up = std::time::Instant::now() + Duration::from_secs(30);
        // timing: stall-bound transit-autosave answers the close's flushes; the writer is a real thread, 30 s is a give-up
        while self.app.closed().is_none() {
            assert!(std::time::Instant::now() < give_up, "closing did not finish: {:?}", self.app.close_steps());
            self.frame();
            std::thread::yield_now();
        }
    }

    fn dialog(&self) -> Option<crate::chrome::ModalLayout> {
        crate::chrome::modal_layout(&self.ctx, dialog_id())
    }
}

/// An empty session closes in one frame per step, in order, the window painting between them; no
/// step stalls, the dialog never shows (the close is faster than its threshold), the Player is
/// gone, the drivers are released once and the result is clean.
#[test]
fn the_close_runs_each_step_in_order_one_frame_each() {
    let mut t = T::new(true, Host::new(HostConfig { inline: true, ..HostConfig::default() }), FRAME);
    t.app.run("app.quit", json!({})).unwrap();
    assert!(t.app.quit_requested && !t.app.closing(), "closing starts with the next frame");
    let took = t.until_closed_within(20);
    let steps = t.app.close_steps();
    let order: Vec<Step> = steps.iter().map(|f| f.step).collect();
    assert_eq!(order, [Step::Autosave, Step::StopAudio, Step::PluginHosts, Step::Drivers]);
    // One frame each, each on its own frame: a frame was painted between every two steps.
    assert!(steps.iter().all(|f| f.frames == 1), "{steps:?}");
    let frames: Vec<u64> = steps.iter().map(|f| f.frame).collect();
    assert_eq!(frames, [1, 2, 3, 4], "one step per closing frame");
    assert_eq!(took, 4);
    assert!(steps.iter().all(|f| f.took < STALL_AFTER), "no step waited past the stall threshold: {steps:?}");
    // The dialog is drawn only to name the blocking step, on the frame before it runs (painted
    // before the UI thread blocks); a close faster than the threshold shows it for nothing else.
    let stop = steps.iter().find(|f| f.step == Step::StopAudio).unwrap();
    let shown = t.app.close.active.as_ref().unwrap().shown.clone();
    assert!(shown.contains(&(stop.frame - 1, Step::StopAudio)), "the frame before the stop showed the dialog naming it: {shown:?}");
    assert!(shown.iter().all(|(_, step)| *step == Step::StopAudio), "nothing else was shown: {shown:?}");
    assert!(t.app.player.is_none(), "the Player was dropped");
    assert_eq!(t.drivers.load(Ordering::SeqCst), 1);
    assert_eq!(t.app.closed(), Some(ShutDown { clean: true, autosaved: false }));
    // Done stays done: more frames run no step again.
    t.frames(5);
    assert_eq!(t.drivers.load(Ordering::SeqCst), 1);
    assert_eq!(t.app.close_steps().len(), 4);
}

/// A host thread held inside a plug-in's creation: the dialog appears after its threshold, names
/// the plug-in once the step stalls, and the close completes at the (stepped) give-up bound with
/// the unclean verdict and the dialog saying so; the frames kept coming all along.
#[test]
// timing: held-worker the host thread is held inside the test's own creation until the test releases it; the close's bound runs on the stepped clock
fn a_stuck_plugin_is_named_and_the_close_completes_at_the_bound() {
    let host = threaded_host();
    let (release, hang) = mpsc::channel::<()>();
    let (started_tx, started) = mpsc::channel::<()>();
    let creating = host.submit_for("Stuck Synth", move |ctx| {
        ctx.name_job("Stuck Synth");
        let _ = started_tx.send(());
        let _ = hang.recv();
    });
    // timing: stall-bound plugin-host-0 runs the held creation; a real host thread is the subject, 30 s is a give-up
    started.recv_timeout(Duration::from_secs(30)).expect("the creation started");
    let step = Duration::from_millis(100);
    let mut t = T::new(false, host, step);
    t.app.close.config.host_bound = Duration::from_secs(2);
    t.app.run("app.quit", json!({})).unwrap();
    let mut seen = Vec::new();
    for _ in 0..60 {
        t.frame();
        if let Some(d) = t.dialog().and_then(|d| d.detail_text)
            && seen.last() != Some(&d)
        {
            seen.push(d);
        }
        if t.app.closed().is_some() {
            break;
        }
    }
    let waiting = "Waiting for a plug-in to finish loading: Stuck Synth".to_string();
    let gave_up = "Stuck Synth did not respond; transit is closing without it".to_string();
    assert!(seen.contains(&"Shutting down plug-ins".to_string()), "the step is named before it stalls: {seen:?}");
    assert!(seen.contains(&waiting), "the stalled step names the plug-in: {seen:?}");
    assert_eq!(t.app.closed(), Some(ShutDown { clean: false, autosaved: false }), "given up: unclean, as before");
    let hosts = t.app.close_steps().into_iter().find(|f| f.step == Step::PluginHosts).unwrap();
    assert!(hosts.took >= Duration::from_secs(2) && hosts.frames >= 20, "it waited out the bound, frame by frame: {hosts:?}");
    t.frame();
    assert_eq!(t.dialog().and_then(|d| d.detail_text), Some(gave_up), "the last word names the plug-in given up on");
    drop(release);
    drop(creating);
}

/// The closing dialog's layout (#735's scales): 380 wide, centered in the window, the title over
/// the detail, a long plug-in name wrapped inside the dialog, at 1 and 1.5 pixels per point.
#[test]
// timing: held-worker the host thread is held inside the test's own creation until the test releases it; the close's bound runs on the stepped clock
fn the_closing_dialog_is_centered_and_wraps_a_long_name_at_both_scales() {
    let long = "A Very Long Plug-in Name From A Vendor That Never Ends 0123456789 0123456789";
    for zoom in crate::layout_gate::SCALES {
        let host = threaded_host();
        let (release, hang) = mpsc::channel::<()>();
        let (started_tx, started) = mpsc::channel::<()>();
        let creating = host.submit_for(long, move |ctx| {
            ctx.name_job(long);
            let _ = started_tx.send(());
            let _ = hang.recv();
        });
        // timing: stall-bound plugin-host-0 runs the held creation; a real host thread is the subject, 30 s is a give-up
        started.recv_timeout(Duration::from_secs(30)).expect("the creation started");
        let mut t = T::new(false, host, Duration::from_millis(100));
        t.app.ui.ui_zoom = zoom;
        t.frames(2);
        assert_eq!(t.ctx.pixels_per_point(), zoom);
        t.app.run("app.quit", json!({})).unwrap();
        let mut layout = None;
        for _ in 0..40 {
            t.frame();
            if let Some(d) = t.dialog().filter(|d| d.detail_text.as_deref().is_some_and(|x| x.contains(long))) {
                layout = Some(d);
                break;
            }
        }
        let first = layout.unwrap_or_else(|| panic!("the stalled step named the plug-in at {zoom}"));
        // egui places a modal's area with the size it measured the frame before, so on the frame the
        // detail first wraps onto more lines the dialog still sits where the shorter one was centered
        // (every chrome modal does this). Measured on the next frame, with the same text.
        t.frame();
        let d = t.dialog().unwrap();
        assert_eq!(d.detail_text, first.detail_text, "the same text on the measured frame");
        let screen = t.ctx.content_rect();
        let [x0, y0, x1, y1] = d.rect;
        assert!((x1 - x0 - crate::tokens::chrome::MODAL_WIDTH).abs() <= 1.0, "380 wide at {zoom}: {:?}", d.rect);
        assert!(((x0 + x1) / 2.0 - screen.center().x).abs() <= 1.0, "centered across at {zoom}: {:?} in {screen:?}", d.rect);
        assert!(((y0 + y1) / 2.0 - screen.center().y).abs() <= 1.0, "centered down at {zoom}: {:?} in {screen:?}", d.rect);
        let q = d.question;
        let detail = d.detail.unwrap();
        let inside = |r: [f32; 4]| r[0] >= x0 && r[1] >= y0 && r[2] <= x1 && r[3] <= y1;
        assert!(inside(q) && inside(detail), "title and detail inside the dialog at {zoom}: {d:?}");
        assert!(detail[1] >= q[3], "the detail under the title at {zoom}: {d:?}");
        let line = q[3] - q[1];
        assert!(detail[3] - detail[1] > 1.5 * line, "the long name wraps onto more lines at {zoom}: {d:?}");
        drop(release);
        drop(creating);
    }
}

/// Don't Save on a modified session: the recovery folder goes, and nothing is written after it,
/// however many frames follow; an edit asked for while closing is refused.
#[test]
fn nothing_is_written_after_the_final_save() {
    let dir = transit_test_support::TestDir::new("closing-nothing-after");
    let mut t = T::new(true, Host::new(HostConfig { inline: true, ..HostConfig::default() }), FRAME);
    t.app.autosave_dir = Some(dir.join("Autosave"));
    t.app.run("track.new", json!({"kind": "audio"})).unwrap();
    // A frame autosaves the change: the folder exists, as after any edit.
    t.frames(3);
    assert!(t.app.engine.is_dirty());
    assert!(!t.app.checkpoints.is_empty(), "the change was autosaved");
    assert_eq!(transit_engine::autosave::leftovers(&dir.join("Autosave")).len(), 0, "an open session's folder is not a leftover");
    // Don't Save: the question's `run(then)`.
    t.app.run("app.quit", json!({})).unwrap();
    t.frame();
    assert!(t.app.closing());
    let written = t.app.checkpoints.len();
    let (rev, doc) = (t.app.engine.revision, t.app.engine.session_arc());
    t.until_closed();
    assert_eq!(t.app.run("track.new", json!({"kind": "audio"})), Err(REFUSED.into()), "no command while closing");
    t.frames(20);
    assert_eq!(t.app.checkpoints.len(), written, "no autosave was queued once closing began");
    assert_eq!(t.app.engine.revision, rev);
    assert!(Arc::ptr_eq(&doc, &t.app.engine.session_arc()), "the document was not touched");
    assert_eq!(t.app.closed().map(|r| r.autosaved), Some(false), "Don't Save keeps no autosave");
    assert_eq!(transit_engine::autosave::leftovers(&dir.join("Autosave")).len(), 0, "and leaves no recovery folder");
    assert!(std::fs::read_dir(dir.join("Autosave")).map_or(true, |mut d| d.next().is_none()), "the folder was removed and not written again");
}

/// Save, then close: the session file is exactly what the save wrote, after the close and every
/// frame after it.
#[test]
fn the_saved_file_is_not_written_again_while_closing() {
    let dir = transit_test_support::TestDir::new("closing-saved-file");
    let path = dir.join("Song.transit");
    let mut t = T::new(true, Host::new(HostConfig { inline: true, ..HostConfig::default() }), FRAME);
    t.app.autosave_dir = Some(dir.join("Autosave"));
    t.app.run("track.new", json!({"kind": "audio"})).unwrap();
    // A save right after an edit is refused until the audio side plays the edited document.
    t.settle();
    t.app.run("session.save_as", json!({"path": path.to_string_lossy(), "replace": true})).unwrap();
    let saved = std::fs::read(&path).unwrap();
    t.app.run("app.quit", json!({})).unwrap();
    t.until_closed();
    t.frames(20);
    assert_eq!(std::fs::read(&path).unwrap(), saved, "the file is the save's");
    assert_eq!(transit_engine::autosave::leftovers(&dir.join("Autosave")).len(), 0);
}

/// The texts the dialog takes from the host thread's busy label.
#[test]
fn the_waiting_text_names_the_plug_in_and_what_it_is_doing() {
    let w = |plugin: &str, call: &'static str| transit_plugin_host::Waiting {
        thread: "plugin-host-0".into(),
        plugin: plugin.into(),
        call,
        ran: Duration::ZERO,
    };
    use transit_plugin_host::call;
    assert_eq!(waiting_text(Some(&w("Synth", call::CREATING))), "Waiting for a plug-in to finish loading: Synth");
    assert_eq!(waiting_text(Some(&w("Synth", call::DESTROY))), "Waiting for a plug-in to close: Synth");
    assert_eq!(waiting_text(Some(&w("a plug-in", call::SHUTDOWN))), "Shutting down plug-ins", "no plug-in in particular");
    assert_eq!(waiting_text(None), "Shutting down plug-ins");
    assert_eq!(gave_up_text(Some(&w("Synth", call::DESTROY))), "Synth did not respond; transit is closing without it");
    assert_eq!(gave_up_text(None), "A plug-in did not respond; transit is closing without it");
}

/// #789 review N1: before the blocking step (stopping audio) a frame is painted showing the dialog
/// that names it, even long before the threshold; with no frame drawn (only `logic`, as a frame whose
/// paint never happened) the step does not run.
#[test]
fn the_blocking_step_waits_for_a_painted_dialog_naming_it() {
    let mut t = T::new(true, Host::new(HostConfig { inline: true, ..HostConfig::default() }), FRAME);
    t.app.run("app.quit", json!({})).unwrap();
    for _ in 0..5 {
        t.clock.fetch_add(u64::try_from(FRAME.as_nanos()).unwrap(), Ordering::AcqRel);
        let mut out = t.ctx.run_ui(egui::RawInput::default(), |ui| t.app.logic(ui.ctx()));
        out.textures_delta.clear();
    }
    let steps: Vec<Step> = t.app.close_steps().iter().map(|f| f.step).collect();
    assert_eq!(steps, [Step::Autosave], "the stop waits for its dialog to be painted");
    assert!(t.app.player.is_some(), "the Player is still there");
    assert_eq!(t.app.closing_text().map(|(_, d)| d).as_deref(), Some("Stopping audio"), "forced up long before the threshold");
    t.frame();
    t.frame();
    assert!(t.app.player.is_none(), "drawn, then the stop runs on the next frame");
}

/// #789 review N3: a panic in a closing frame's drawing writes no recovery folder after the close
/// (Don't Save deleted it), and closing goes on.
#[test]
fn a_panic_while_closing_writes_nothing() {
    let dir = transit_test_support::TestDir::new("closing-panic");
    let mut t = T::new(true, Host::new(HostConfig { inline: true, ..HostConfig::default() }), FRAME);
    t.app.autosave_dir = Some(dir.join("Autosave"));
    t.app.run("track.new", json!({"kind": "audio"})).unwrap();
    t.frames(3);
    t.app.run("app.quit", json!({})).unwrap();
    t.frame();
    assert!(t.app.closing() && t.app.engine.is_dirty());
    let written = t.app.checkpoints.len();
    t.app.guarded(|_| std::panic::panic_any("a drawing bug"));
    assert_eq!(t.app.checkpoints.len(), written, "no autosave queued by the panic guard while closing");
    t.until_closed();
    assert_eq!(transit_engine::autosave::leftovers(&dir.join("Autosave")).len(), 0, "no recovery folder after Don't Save");
}

/// #789 review N7: a kept autosave that cannot be written is said in the dialog, in a painted frame,
/// before closing goes on.
#[test]
fn a_failed_recovery_write_is_shown_before_closing_goes_on() {
    let dir = transit_test_support::TestDir::new("closing-autosave-fails");
    // The autosave root is a file: the writer cannot make the session's folder there.
    let root = dir.join("not a folder");
    std::fs::create_dir_all(root.parent().unwrap()).unwrap();
    std::fs::write(&root, b"x").unwrap();
    let mut t = T::new(true, Host::new(HostConfig { inline: true, ..HostConfig::default() }), FRAME);
    t.app.autosave_dir = Some(root);
    t.app.run("track.new", json!({"kind": "audio"})).unwrap();
    t.settle();
    // A close that keeps the changes (not Quit: the device-lost path's rule, staged here).
    t.app.begin_close();
    let mut details = Vec::new();
    let give_up = std::time::Instant::now() + Duration::from_secs(30);
    // timing: stall-bound transit-autosave answers the failed write's flush; the writer is a real thread, 30 s is a give-up
    while t.app.closed().is_none() {
        assert!(std::time::Instant::now() < give_up, "closing did not finish: {:?}", t.app.close_steps());
        t.frame();
        if let Some((_, d)) = t.app.closing_text() {
            details.push(d);
        }
        std::thread::yield_now();
    }
    assert!(details.iter().any(|d| d.starts_with("Recovery data could not be saved: ")), "{details:?}");
    let autosave = t.app.close_steps().into_iter().find(|f| f.step == Step::Autosave).unwrap();
    let shown = t.app.close.active.as_ref().unwrap().shown.clone();
    assert!(shown.iter().any(|(frame, step)| *step == Step::Autosave && *frame < autosave.frame), "painted before the step finished: {shown:?}");
    assert_eq!(t.app.closed().map(|r| r.autosaved), Some(false));
}
