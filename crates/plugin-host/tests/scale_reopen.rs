//! Issue #153: a Scale setting the open editor can take only by opening again (the Windows
//! stretch turned on or off) makes the plug-in host thread close the editor and open it again, once,
//! through the same close and open the UI's requests run. The fakes record every call in order; the
//! waits are completion signals (a job queued behind the header has run), never the clock. The
//! host thread here never ticks, so no editor idle lands in the record between the test's jobs.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Fake, Log};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::Duration;
use transit_dsp::EditorHeader;
use transit_plugin_host::{Config, Host};

/// Every wait for the host thread: the shared stall bound, a deadlock guard only (E49).
const WAIT: Duration = transit_rt::testing::stall::BOUND;

/// A host thread without ticks. The tick idles every open editor on a wall-clock period
/// ([`Config::tick`]), between jobs; the fake's first idle while open is a recorded call, so a
/// tick that fell between the open and the next job (a loaded machine, a test thread descheduled
/// past one period) put an `editor_idle` into the sequences below. Nothing here needs a tick:
/// the open state, the errors and the window places come from the jobs themselves.
fn host() -> Host {
    Host::new(Config { inline: false, tick: Duration::MAX, ..Config::default() })
}

/// The calls the fake saw, in order.
fn calls(log: &Log) -> Vec<&'static str> {
    log.calls.lock().unwrap().iter().map(|(c, _)| *c).collect()
}

/// Waits until every job sent so far has run on the host thread (one queue, in order): a completion
/// signal with a stall bound, never a measured time.
fn settle(host: &Host) {
    assert!(host.submit(|_| ()).wait(transit_rt::testing::stall::bound()).is_some(), "the host thread ran the queue");
}

fn header(title: &str) -> EditorHeader {
    EditorHeader { title: title.into(), ..EditorHeader::default() }
}

/// The editor asks for a reopen after its header: the host thread runs its close and then the
/// reopen's open (`open_again`, which keeps the queued edits; never the user's `open`), once each,
/// on the thread that made it, right after the header; the editor is open afterwards and the UI
/// saw no error. A header that asks for nothing closes nothing.
#[test]
fn a_reopen_runs_the_editors_close_then_its_open_once_on_its_host_thread() {
    let host = host();
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let mut plugin = host.submit(move |ctx| ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))).wait(WAIT).unwrap();
    let mut editor = plugin.editor().unwrap();
    editor.open().unwrap();
    settle(&host);
    log.reopen.store(true, Ordering::SeqCst);
    editor.set_header(&header("picked"));
    settle(&host);
    assert_eq!(calls(&log), ["create", "editor_open", "set_header", "take_reopen", "editor_close", "editor_open_again"]);
    let threads: Vec<_> = log.calls.lock().unwrap().iter().map(|(_, t)| *t).collect();
    assert!(threads.iter().all(|t| *t == threads[0]), "all on the host thread");
    assert!(editor.is_open());
    assert_eq!(editor.take_error(), None);
    editor.set_header(&header("nothing to reopen"));
    settle(&host);
    assert_eq!(calls(&log).iter().filter(|c| **c == "editor_close").count(), 1, "no second close");
    assert_eq!(calls(&log).iter().filter(|c| c.starts_with("editor_open")).count(), 2, "no third open");
    editor.close();
    drop((editor, plugin));
    assert!(host.shutdown(WAIT));
}

/// The UI closes the editor while the header is still queued (the user closed it, or a reconnect
/// closes every editor): its close wins, the reopen is not run and not even asked for (the
/// editor's next open applies the setting), and nothing opens behind the user's back.
#[test]
fn a_close_queued_behind_the_header_wins_over_the_reopen() {
    let host = host();
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let mut plugin = host.submit(move |ctx| ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))).wait(WAIT).unwrap();
    let mut editor = plugin.editor().unwrap();
    editor.open().unwrap();
    settle(&host);
    // Hold the host thread so the header and the close are both queued before either runs.
    let (release, held) = mpsc::channel::<()>();
    let hold = host.submit(move |_| {
        let _ = held.recv();
    });
    log.reopen.store(true, Ordering::SeqCst);
    editor.set_header(&header("picked"));
    editor.close();
    drop(release);
    assert!(hold.wait(WAIT).is_some());
    settle(&host);
    assert_eq!(calls(&log), ["create", "editor_open", "set_header", "editor_close"]);
    assert!(log.reopen.load(Ordering::SeqCst), "not asked: the closing editor drops it");
    assert!(!editor.is_open());
    drop((editor, plugin));
    assert!(host.shutdown(WAIT));
}

/// The UI closes the editor while the reopen runs, after the header job asked for it (here from
/// inside the reopen's close): the editor is not opened again, and the UI's queued close finds it
/// closed. A close requested once the reopen's open has begun is not caught (`reopen_here`): the
/// editor opens, and the queued close then closes it.
#[test]
fn a_close_requested_during_the_reopen_keeps_the_editor_closed() {
    let host = host();
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let mut plugin = host.submit(move |ctx| ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))).wait(WAIT).unwrap();
    let mut editor = plugin.editor().unwrap();
    editor.open().unwrap();
    settle(&host);
    // The UI's handle of the same editor, closing it from inside the reopen's close.
    let mut ui = plugin.editor().unwrap();
    let (queued, close_queued) = mpsc::channel::<()>();
    *log.on_close.lock().unwrap() = Some(Box::new(move || {
        ui.close();
        let _ = queued.send(());
    }));
    log.reopen.store(true, Ordering::SeqCst);
    editor.set_header(&header("picked"));
    // The UI's close is queued from inside the header job: wait until it is in the queue before
    // settling, or the settling job could be queued ahead of it and return before it has run.
    assert!(close_queued.recv_timeout(WAIT).is_ok(), "the reopen's close ran the UI's close");
    settle(&host);
    assert_eq!(calls(&log), ["create", "editor_open", "set_header", "take_reopen", "editor_close", "editor_close"], "not opened again");
    assert!(!editor.is_open());
    assert_eq!(editor.take_error(), None);
    drop((editor, plugin));
    assert!(host.shutdown(WAIT));
}

/// The plug-in does not open its editor the second time: no window is left open, the editor
/// reads closed, and the UI gets the failure as for any failed open (its status line shows it and
/// the editor is no longer wanted), saying that it was the reopen after the Scale change.
#[test]
fn an_editor_that_does_not_open_again_is_reported_as_a_failed_open() {
    let host = host();
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let mut plugin = host.submit(move |ctx| ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))).wait(WAIT).unwrap();
    let mut editor = plugin.editor().unwrap();
    editor.open().unwrap();
    settle(&host);
    log.open_fails.store(true, Ordering::SeqCst);
    log.reopen.store(true, Ordering::SeqCst);
    editor.set_header(&header("picked"));
    settle(&host);
    assert_eq!(calls(&log), ["create", "editor_open", "set_header", "take_reopen", "editor_close", "editor_open_again"], "one try, no loop");
    assert!(!editor.is_open());
    assert_eq!(editor.take_error().as_deref(), Some("it did not open again after the Scale change: no window today"));
    assert_eq!(editor.take_open_report(), None, "a failed open is not reported as an open");
    drop((editor, plugin));
    assert!(host.shutdown(WAIT));
}

#[cfg(windows)]
mod windows {
    //! The reopened window keeps the place of the one it replaces: a fake whose editor is an editor
    //! window of ours (no plug-in code), on the host thread.
    use super::*;
    use std::sync::Mutex;
    use transit_dsp::{Category, Plugin, PluginEditor, PluginInfo};
    use transit_rt::editor_window::{self as window, EditorWindow};

    static INFO: PluginInfo = PluginInfo {
        id: "clap:test.placed",
        name: "Placed",
        short_name: "Placed",
        category: Category::Other,
        params: &[],
        is_instrument: false,
        audiosuite: false,
        pages: &[],
    };

    /// Where each window its editor opened was made, its handle, whether it asks for a reopen,
    /// and whether the reopen's open fails once its window is made.
    #[derive(Default)]
    struct Seen {
        places: Mutex<Vec<Option<(i32, i32)>>>,
        windows: Mutex<Vec<usize>>,
        reopen: std::sync::atomic::AtomicBool,
        again_fails: std::sync::atomic::AtomicBool,
    }

    struct Placed(Arc<Seen>);

    impl Plugin for Placed {
        fn info(&self) -> &'static PluginInfo {
            &INFO
        }
        fn prepare(&mut self, _: f32, _: usize, _: usize) {}
        fn reset(&mut self) {}
        fn set_param(&mut self, _: &str, _: f32) -> bool {
            false
        }
        fn param(&self, _: &str) -> Option<f32> {
            None
        }
        fn process(&mut self, _: &mut [Vec<f32>], _: usize) {}
        fn editor(&mut self) -> Option<Box<dyn PluginEditor>> {
            Some(Box::new(PlacedEditor { window: None, seen: Arc::clone(&self.0) }))
        }
    }

    /// The first window is made at a place of the test's choosing (as if the user had moved it
    /// there); later ones where the host thread asks.
    struct PlacedEditor {
        window: Option<EditorWindow>,
        seen: Arc<Seen>,
    }

    const MOVED_TO: (i32, i32) = (611, 377);

    impl PluginEditor for PlacedEditor {
        fn open(&mut self) -> Result<(), String> {
            let first = self.seen.places.lock().unwrap().is_empty();
            if first {
                window::place_next(Some(MOVED_TO));
            }
            let w = EditorWindow::new("Placed", 200.0, 100.0, None);
            if first {
                window::place_next(None);
            }
            let w = w?;
            self.seen.places.lock().unwrap().push(window::place_of(w.raw() as usize));
            self.seen.windows.lock().unwrap().push(w.raw() as usize);
            if !first && self.seen.again_fails.load(Ordering::SeqCst) {
                w.close();
                return Err("no window today".into());
            }
            w.raise();
            self.window = Some(w);
            Ok(())
        }
        fn close(&mut self) {
            if let Some(w) = self.window.take() {
                w.close();
            }
        }
        fn is_open(&self) -> bool {
            self.window.as_ref().is_some_and(EditorWindow::is_visible)
        }
        fn idle(&mut self) -> Vec<(String, f32)> {
            Vec::new()
        }
        fn take_reopen(&mut self) -> bool {
            self.seen.reopen.swap(false, Ordering::SeqCst)
        }
    }

    /// The reopened window is made where the old one was, so it opens on the same monitor at the
    /// same place; a window made on that thread afterwards goes where Windows puts it again.
    #[test]
    fn the_reopened_window_keeps_the_old_windows_place() {
        let host = host();
        let seen = Arc::new(Seen::default());
        let s = Arc::clone(&seen);
        let mut plugin = host.submit(move |ctx| ctx.adopt(Box::new(Placed(s)))).wait(WAIT).unwrap();
        let mut editor = plugin.editor().unwrap();
        editor.open().unwrap();
        settle(&host);
        assert_eq!(*seen.places.lock().unwrap(), [Some(MOVED_TO)]);
        seen.reopen.store(true, Ordering::SeqCst);
        editor.set_header(&header("picked"));
        settle(&host);
        assert_eq!(*seen.places.lock().unwrap(), [Some(MOVED_TO), Some(MOVED_TO)], "reopened in place");
        assert!(editor.is_open());
        // The placement was for the reopen only.
        let later = host.submit(|_| {
            let w = EditorWindow::new("later", 200.0, 100.0, None).unwrap();
            let at = window::place_of(w.raw() as usize);
            w.close();
            at
        });
        assert_ne!(later.wait(WAIT).unwrap(), Some(MOVED_TO));
        editor.close();
        drop((editor, plugin));
        assert!(host.shutdown(WAIT));
    }

    /// A window made on the host thread after a job: where Windows puts a new one, or not.
    fn later_window_place(host: &Host) -> Option<(i32, i32)> {
        host.submit(|_| {
            let w = EditorWindow::new("later", 200.0, 100.0, None).unwrap();
            let at = window::place_of(w.raw() as usize);
            w.close();
            at
        })
        .wait(WAIT)
        .unwrap()
    }

    /// A reopen whose open fails after its window was made there leaves no placement behind: a
    /// window made on that thread afterwards goes where Windows puts it.
    #[test]
    fn a_failed_reopen_leaves_no_placement_behind() {
        let host = host();
        let seen = Arc::new(Seen::default());
        let s = Arc::clone(&seen);
        let mut plugin = host.submit(move |ctx| ctx.adopt(Box::new(Placed(s)))).wait(WAIT).unwrap();
        let mut editor = plugin.editor().unwrap();
        editor.open().unwrap();
        settle(&host);
        seen.again_fails.store(true, Ordering::SeqCst);
        seen.reopen.store(true, Ordering::SeqCst);
        editor.set_header(&header("picked"));
        settle(&host);
        assert_eq!(*seen.places.lock().unwrap(), [Some(MOVED_TO), Some(MOVED_TO)], "the failed open's window was made in place");
        assert!(!editor.is_open());
        assert!(editor.take_error().is_some_and(|e| e.starts_with("it did not open again after the Scale change")));
        assert_ne!(later_window_place(&host), Some(MOVED_TO), "no placement left for later windows");
        drop((editor, plugin));
        assert!(host.shutdown(WAIT));
    }

    /// A minimized editor is reopened at its restored position and is minimized again after
    /// opening. (Its restored position, not where Windows parks minimized windows; the final state
    /// is checked, not what shows while it opens.)
    #[test]
    fn a_minimized_editor_is_reopened_at_its_restored_place_and_minimized_again() {
        let host = host();
        let seen = Arc::new(Seen::default());
        let s = Arc::clone(&seen);
        let mut plugin = host.submit(move |ctx| ctx.adopt(Box::new(Placed(s)))).wait(WAIT).unwrap();
        let mut editor = plugin.editor().unwrap();
        editor.open().unwrap();
        settle(&host);
        let first = seen.windows.lock().unwrap()[0];
        let minimized = host.submit(move |_| (window::minimize_window(first), window::window_state(first), window::place_of(first)));
        assert_eq!(minimized.wait(WAIT).unwrap(), (true, Some(window::WindowState::Minimized), Some(MOVED_TO)), "minimized; its restored place");
        seen.reopen.store(true, Ordering::SeqCst);
        editor.set_header(&header("picked"));
        settle(&host);
        assert_eq!(*seen.places.lock().unwrap(), [Some(MOVED_TO), Some(MOVED_TO)], "made at the restored place");
        let again = seen.windows.lock().unwrap()[1];
        let state = host.submit(move |_| (window::window_state(again), window::place_of(again)));
        assert_eq!(state.wait(WAIT).unwrap(), (Some(window::WindowState::Minimized), Some(MOVED_TO)), "minimized again, restoring to the place");
        editor.close();
        drop((editor, plugin));
        assert!(host.shutdown(WAIT));
    }
}
