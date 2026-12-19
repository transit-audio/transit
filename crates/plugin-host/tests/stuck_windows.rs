//! ADR 0018 amendment 2026-12-09, section F.6 (issue #205): "Hide <plug-in>'s windows" for a host
//! thread stuck inside a plug-in. It asks the stuck thread's windows to hide without waiting for
//! it and sends it no job; the thread is not quarantined, keeps counting as not responding while
//! the call runs, and when the call returns it serves every plug-in again, its queued requests in
//! order. Fake plug-ins block on channels the test releases (E49).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Fake, Log};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use transit_plugin_host::{Config, HiddenWindows, Host, StuckCall, call};
use transit_rt::testing::stall;

fn host() -> Host {
    let timeout = Duration::from_millis(200);
    Host::new(Config { timeout, creation_timeout: timeout, inline: false, ..Config::default() })
}

/// Runs the watchdog once per 5 ms frame until `done` holds (a 5 s stall bound).
fn watch(host: &Host, done: impl Fn(&[StuckCall]) -> bool) -> Vec<StuckCall> {
    let deadline = stall::deadline();
    loop {
        host.check();
        let stuck = host.stuck();
        if done(&stuck) || Instant::now() > deadline {
            return stuck;
        }
        // timing: stall-bound frame pacing while the fake plug-in is held by its channel
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Whether recorded step `i` is an idle turn: a window pass that follows the previous turn's pass
/// or tick, not a job.
fn idle_at(steps: &[&'static str], i: usize) -> bool {
    i > 0 && steps[i] == "dispatch" && steps[i - 1] != "job"
}

/// Where the recording's first idle turn ends, once there is one. A job's result is delivered
/// before its thread records the job's step, so a recording started right after a result can still
/// receive that job's step; by the first idle turn every job taken before the recording started has
/// recorded its step.
fn first_idle(steps: &std::sync::Mutex<Vec<&'static str>>) -> Option<usize> {
    let steps = steps.lock().unwrap();
    (0..steps.len()).find(|&i| idle_at(&steps, i)).map(|i| i + 1)
}

/// The jobs the recorded loop ran from step `from` to its first idle turn after at least `after`
/// jobs, once there is one. The loop takes at most one job per turn (section F.1), so every job
/// queued before that idle turn has run by then.
fn jobs_before_idle(steps: &std::sync::Mutex<Vec<&'static str>>, from: usize, after: usize) -> Option<usize> {
    let steps = steps.lock().unwrap();
    let mut jobs = 0;
    for (i, step) in steps.iter().enumerate().skip(from) {
        if *step == "job" {
            jobs += 1;
        } else if jobs >= after && idle_at(&steps, i) {
            return Some(jobs);
        }
    }
    None
}

/// F.6: hiding sends the stuck thread no job and quarantines nothing. While the call runs the
/// thread still counts as not responding and is still listed; once the call returns, the request
/// queued behind it runs there and the plug-ins answer again.
/// Base failure: `hide_stuck_windows` does not exist (on the base, `give_up` quarantined the thread:
/// the queued request never ran and the state reader stayed unavailable). Negative control: make
/// `hide_stuck_windows` send each stuck thread a no-op job (`send_or_leak`): the thread runs three
/// jobs before its first idle turn, not two.
/// The jobs are counted from an idle turn recorded before the open: the creation's result arrives
/// before its thread records the creation's job step, so a count from the start of the recording
/// could include the creation (a Windows gate under load read three jobs that way).
#[test]
fn hiding_a_stuck_threads_windows_sends_no_job_and_its_plug_ins_come_back_when_the_call_returns() {
    let host = host();
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let mut plugin = host.submit(move |ctx| ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))).wait(stall::bound()).unwrap();
    let thread = log.thread_of("create").unwrap();
    assert_eq!(host.hide_stuck_windows(), HiddenWindows::default(), "nothing is stuck: nothing to hide");
    // Its editor open never returns until the test says so (a preset browse that hangs inside it).
    let (release, gate) = mpsc::channel::<()>();
    *log.open_gate.lock().unwrap() = Some(gate);
    let mut editor = plugin.editor().unwrap();
    let steps = transit_plugin_host::record_loop_steps(thread);
    stall::until("the thread idle before the open", || first_idle(&steps).is_some());
    let from = first_idle(&steps).unwrap();
    editor.open().unwrap();
    let stuck = watch(&host, |s| !s.is_empty());
    assert_eq!(stuck.len(), 1, "{stuck:?}");
    assert_eq!((&*stuck[0].plugin, stuck[0].call), ("Fake", call::EDITOR_OPEN));
    // A request queued behind the stuck call.
    editor.set_param("gain", 0.5);
    let hidden = host.hide_stuck_windows();
    assert_eq!(hidden.plugins.iter().map(|p| &**p).collect::<Vec<_>>(), ["Fake"]);
    assert_eq!(hidden.windows, 0, "the fake has no window");
    assert_eq!(host.wedged(), 1, "still not responding: hiding quarantines nothing");
    assert_eq!(host.stuck().len(), 1, "still listed while the call runs");
    // The call returns: the thread serves its plug-ins again, the queued request first.
    drop(release);
    let after = watch(&host, <[StuckCall]>::is_empty);
    assert!(after.is_empty(), "{after:?}");
    stall::until("the thread going idle after the queued request", || jobs_before_idle(&steps, from, 2).is_some());
    assert_eq!(jobs_before_idle(&steps, from, 2), Some(2), "the open and the queued request: hiding sent no job");
    assert_eq!(log.thread_of("editor_set_param"), Some(thread), "the request queued behind the call ran, on its thread");
    assert_eq!(*log.editor_params.lock().unwrap(), [("gain".to_owned(), 0.5)], "the queued request ran once");
    let reader = plugin.state_reader().unwrap();
    assert!(reader.available().is_ok(), "its plug-ins answer again (nothing quarantined)");
    drop((reader, editor, plugin));
    assert!(host.shutdown(stall::bound()));
    assert_eq!(log.thread_of("destroy"), Some(thread), "destroyed on its thread, not leaked");
}

/// A hung creation: the stuck call names the plug-in it was making; hiding its thread's windows
/// changes nothing for it, and when it returns its instance is delivered (not discarded).
/// Base failure: on the base a Give up quarantined the thread and the late instance was never
/// delivered. Negative control: `submit_on` forgetting a value made while its thread is wedged (the
/// old quarantine branch): `hung.wait` returns `None`.
#[test]
fn a_hung_creation_is_named_and_delivered_when_it_returns_after_its_windows_were_hidden() {
    let host = host();
    let (release, gate) = mpsc::channel::<()>();
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let hung = host.submit(move |ctx| {
        ctx.name_job("Tape Hiss Pro");
        let _ = gate.recv();
        ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))
    });
    let stuck = watch(&host, |s| !s.is_empty());
    assert_eq!((&*stuck[0].plugin, stuck[0].call), ("Tape Hiss Pro", call::CREATING));
    let hidden = host.hide_stuck_windows();
    assert_eq!(hidden.plugins.iter().map(|p| &**p).collect::<Vec<_>>(), ["Tape Hiss Pro"]);
    drop(release);
    let plugin = hung.wait(stall::bound());
    assert!(plugin.is_some(), "the late instance is delivered");
    // The result arrives before the thread has left the creation; a shutdown sent while it is still
    // inside would skip it by design, and the destroy below would run only later.
    common::returned(&host);
    drop(plugin);
    assert!(host.shutdown(stall::bound()));
    assert_eq!(log.thread_of("destroy"), log.thread_of("create"), "and destroyed on the thread that made it");
}

/// Windows and Linux: the stuck thread's editor window is asked to hide from the calling thread,
/// without waiting for the stuck one (on Windows the hide itself waits for that thread's next
/// message; on X11 another connection hides it at once; the mechanics are tested in
/// `transit_rt::editor_window` and its `editor_x11` test). Linux needs an X server (CI runs it
/// under `xvfb-run -a`) and skips without one.
#[cfg(any(windows, target_os = "linux"))]
#[test]
fn hiding_asks_the_stuck_threads_windows_to_hide() {
    if cfg!(target_os = "linux") && std::env::var_os("DISPLAY").is_none() {
        eprintln!("hiding_asks_the_stuck_threads_windows_to_hide: skipped: no DISPLAY (run under `xvfb-run -a`)");
        return;
    }
    let host = host();
    let shown = host
        .submit(|_| {
            let win = transit_rt::editor_window::EditorWindow::new("Tape Hiss Pro", 200.0, 100.0, None).unwrap();
            // A plug-in's editor window, owned by the host thread from now on (the handle has no
            // destructor: when it goes, the window stays open).
            win.raise();
        })
        .wait(stall::bound());
    assert!(shown.is_some());
    let (release, gate) = mpsc::channel::<()>();
    let _hung = host.submit(move |_| {
        let _ = gate.recv();
    });
    let _ = watch(&host, |s| !s.is_empty());
    // Returning at all shows the call did not wait: the stuck thread retrieves no message.
    let hidden = host.hide_stuck_windows();
    assert_eq!(hidden.windows, 1, "{hidden:?}");
    drop(release);
}
