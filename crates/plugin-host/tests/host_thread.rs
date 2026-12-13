//! ADR 0018: the caller (standing in for the UI frame loop) never waits for plug-in code. Each test
//! polls once per "frame" while a fake plug-in is held in its creation, destruction, or forever
//! ([`common::Hold`]): a frame that returns while the hold is still held did not wait for it (E49:
//! a handshake, not a frame-time ceiling). Waits for the host thread use the shared stall bound.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Fake, Hold, Log};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use transit_dsp::{Plugin, PluginInfo};
use transit_plugin_host::{Config, Host, Status};
use transit_rt::testing::stall;

/// A poll may take this long at most in the preset-job test, the one left on a ceiling: its wedge
/// comes from a hung request, and the request timeout has no seam to cut it (only the creation
/// budget does). Load-tolerant: a starved runner can stall a poll for a while.
// timing: stall-bound a poll that waited for the plug-in waits its full 400 ms request timeout or the hang
const FRAME_BUDGET: Duration = Duration::from_millis(400);

/// A host whose requests and creations both wedge their thread after `timeout` (the wedge
/// mechanics; [`slow_host`] gives creations their own, longer budget, as the app's host does).
fn host(timeout: Duration) -> Host {
    Host::new(Config { timeout, creation_timeout: timeout, inline: false, ..Config::default() })
}

/// The app's shape (issue #82): a short request timeout and a longer creation budget.
fn slow_host(timeout: Duration, creation_timeout: Duration) -> Host {
    Host::new(Config { timeout, creation_timeout, inline: false, ..Config::default() })
}

/// Issue #82 (E48): a creation that runs past the request timeout is slow, not stuck. It never
/// reads stuck within its own budget, the thread is not marked wedged, and the slow instance is
/// delivered when it returns; the creation queued behind it waits on the same thread (ADR 0018
/// F.1: no slow-load handover) and is made there after it.
#[test]
fn a_creation_slower_than_the_request_timeout_is_delivered_and_the_one_behind_it_waits() {
    let host = slow_host(Duration::from_millis(200), stall::bound());
    let (release, gate) = mpsc::channel::<()>();
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let slow = host.submit(move |ctx| {
        let _ = gate.recv(); // the heavy instrument, until the test lets it finish
        ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))
    });
    let deadline = stall::deadline();
    // timing: stall-bound five seconds for the gated creation to start; its creation timeout is 30 seconds
    while !matches!(slow.poll(), Status::Waiting { running: true }) {
        assert!(Instant::now() < deadline, "the gated creation never started");
        std::thread::sleep(Duration::from_millis(1));
    }
    let behind_log = Arc::new(Log::default());
    let b = Arc::clone(&behind_log);
    let behind = host.submit(move |ctx| ctx.adopt(Fake::make(&b, Duration::ZERO, Duration::ZERO)));
    // Well past the request timeout: still loading, never stuck, nothing wedged.
    let until = Instant::now() + Duration::from_millis(800);
    // timing: stall-bound observe past the 200 ms request timeout; the gated creation has a separate 30-second budget
    while Instant::now() < until {
        assert!(matches!(slow.poll(), Status::Waiting { running: true }), "a slow creation is not stuck");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!((host.wedged(), host.wedges()), (0, 0), "a slow creation does not wedge its thread");
    assert!(matches!(behind.poll(), Status::Waiting { running: false }), "the creation queued behind it waits");
    // It finishes late: the instance is delivered, then the one behind it is made on the same thread.
    drop(release);
    let status = frames(&slow);
    let Status::Ready(plugin) = status else { panic!("the late instance is delivered") };
    let Status::Ready(other) = frames(&behind) else { panic!("the one behind it is made") };
    assert_eq!(log.thread_of("create"), behind_log.thread_of("create"), "one thread");
    drop((plugin, other));
    assert!(host.shutdown(stall::bound()));
}

/// Issue #82: a creation past its own budget reads stuck (its thread is wedged), and if it returns
/// after all, the next poll delivers its instance: nothing is discarded by the host.
#[test]
fn a_creation_that_returns_after_reading_stuck_is_still_delivered() {
    let host = slow_host(Duration::from_millis(100), Duration::from_millis(300));
    let (release, gate) = mpsc::channel::<()>();
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    // Before the submit: the creation's budget counts from its start, which is never earlier.
    let started = Instant::now();
    let late = host.submit(move |ctx| {
        let _ = gate.recv();
        ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))
    });
    let status = frames(&late);
    assert!(matches!(status, Status::Stuck), "past the creation budget it reads stuck");
    assert!(started.elapsed() >= Duration::from_millis(250), "not before the creation budget ({:?})", started.elapsed());
    assert_eq!(host.wedged(), 1);
    drop(release);
    let deadline = stall::deadline();
    // timing: stall-bound five seconds for delivery after releasing the gate; the creation timeout has already fired
    let plugin = loop {
        match late.poll() {
            Status::Ready(p) => break p,
            Status::Stuck | Status::Waiting { .. } if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => panic!("the late instance is delivered"),
        }
    };
    // timing: stall-bound five seconds for the released thread to return; no short expiry determines success
    while host.wedged() > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(host.wedged(), 0, "its thread returned");
    drop(plugin);
    assert!(host.shutdown(stall::bound()));
}

/// Polls `pending` once per 5 ms frame until it is not waiting, at most the shared stall bound (a
/// deadlock guard, E49); returns the status.
fn frames<T>(pending: &transit_plugin_host::Pending<T>) -> Status<T> {
    // Polled only inside the wait: a ready result is handed out once.
    let mut last = None;
    stall::until_every(Duration::from_millis(5), "the host thread finishing the job", || {
        let status = pending.poll();
        let done = !matches!(status, Status::Waiting { .. });
        last = Some(status);
        done
    });
    last.unwrap_or(Status::Failed)
}

/// Wedges the host thread on a job the test holds (E49: no step races the clock). The budgets are
/// the shared stall bound until the held job runs; the creation budget is then cut to zero through
/// the host's seam until the job reads stuck, and restored before anything else polls. A call that
/// answers while the hold is still held provably did not wait for the wedged thread: one that did
/// would return only once the hold ran out. Releasing the hold lets the thread return.
fn wedge(host: &Host) -> (Arc<Hold>, transit_plugin_host::Pending<()>) {
    let hold = Hold::new();
    let h = Arc::clone(&hold);
    let stuck = host.submit(move |_| h.wait());
    stall::until("the host thread entering the held job", || hold.inside());
    host.set_creation_timeout(Duration::ZERO);
    let status = frames(&stuck);
    host.set_creation_timeout(stall::bound());
    assert!(matches!(status, Status::Stuck), "the held job reads stuck, got {status:?}");
    (hold, stuck)
}

/// Holds the host thread on a job (not wedged: its budget is the stall bound) and returns once
/// the job is running.
fn busy(host: &Host) -> (Arc<Hold>, transit_plugin_host::Pending<()>) {
    let hold = Hold::new();
    let h = Arc::clone(&hold);
    let job = host.submit(move |_| h.wait());
    stall::until("the host thread entering the held job", || hold.inside());
    (hold, job)
}

/// A creation the test holds on the host thread: frames poll it and each returns while it is still
/// held (E49: a handshake, not a frame-time ceiling); a poll that waited for it would return only
/// once the hold ran out, with the instance made.
#[test]
fn frames_advance_while_a_slow_instance_is_created_on_the_host_thread() {
    let host = host(stall::bound());
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let hold = Hold::new();
    let h = Arc::clone(&hold);
    let pending = host.submit(move |ctx| {
        h.wait();
        ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))
    });
    assert!(matches!(pending.poll(), Status::Waiting { .. }), "the first frame sees it loading");
    stall::until("the host thread entering the held creation", || hold.inside());
    for _ in 0..2 {
        assert!(matches!(pending.poll(), Status::Waiting { running: true }), "a frame sees it loading");
        assert!(hold.inside() && !hold.ran_out(), "a frame returned only after the creation it waited for ran out its hold");
    }
    hold.release();
    let Status::Ready(plugin) = frames(&pending) else { panic!("not made") };
    assert!(!hold.ran_out(), "no frame waited for the creation");
    assert_ne!(log.thread_of("create"), Some(std::thread::current().id()), "made on the host thread");
    drop(plugin);
    assert!(host.shutdown(stall::bound()));
}

#[test]
fn a_slow_destruction_runs_on_the_host_thread_and_the_drop_returns_at_once() {
    let host = host(stall::bound());
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let plugin = host.submit(move |ctx| ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))).wait(stall::bound()).unwrap();
    // The destruction is held (E49: a handshake, not a ceiling): a drop that waited for it would
    // return only once the hold ran out, with the destruction noted.
    let hold = Hold::new();
    *log.destroy_hold.lock().unwrap() = Some(Arc::clone(&hold));
    drop(plugin);
    assert_eq!(log.thread_of("destroy"), None, "the drop returned before the held destruction ended");
    assert!(!hold.ran_out(), "the drop waited for the plug-in");
    hold.release();
    stall::until("the destruction on the host thread", || log.thread_of("destroy").is_some());
    assert!(!hold.ran_out());
    assert_eq!(log.thread_of("destroy"), log.thread_of("create"), "destroyed on the thread that made it");
    assert!(host.shutdown(stall::bound()));
}

#[test]
fn a_creation_that_never_returns_is_stuck_after_the_timeout_and_never_blocks_a_frame() {
    // The budgets are the shared stall bound while the frames are watched; the creation budget is
    // then cut to zero through the host's seam, so no step races the clock (E49).
    let host = host(stall::bound());
    let hold = Hold::new(); // "never" returns: until the test ends
    let h = Arc::clone(&hold);
    let stuck = host.submit(move |_| h.wait());
    // Queued behind the stuck one: it waits there (ADR 0018 F.1), not started and not failed.
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let behind = host.submit(move |ctx| ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO)));
    // "Never blocks a frame": frames poll while the creation is held, each returning with it
    // still held. A frame that blocked until the creation's timeout would return only once the
    // hold ran out (the timeout is the stall bound here).
    stall::until("the host thread entering the held creation", || hold.inside());
    for _ in 0..2 {
        assert!(matches!(stuck.poll(), Status::Waiting { running: true }), "within its budget it is loading");
        assert!(hold.inside() && !hold.ran_out(), "a frame returned only after the creation it waited for ran out its hold");
    }
    host.set_creation_timeout(Duration::ZERO);
    let status = frames(&stuck);
    // Back to the long budget before anything else polls: the creations that follow must not wedge.
    host.set_creation_timeout(stall::bound());
    assert!(matches!(status, Status::Stuck), "the hung creation reads as stuck, got {status:?}");
    assert!(hold.inside() && !hold.ran_out(), "it read stuck while the creation was still held");
    assert_eq!(host.wedged(), 1);
    assert!(matches!(behind.poll(), Status::Waiting { running: false }), "the request queued behind it stays queued");
    assert_eq!(host.host_threads(), 1, "no thread takes over");
    // The call returns: the queued request runs on the same thread.
    hold.release();
    let status = frames(&behind);
    let Status::Ready(made) = status else { panic!("the queued request ran once the call returned") };
    let main = host.submit(|_| std::thread::current().id()).wait(stall::bound()).unwrap();
    assert_eq!(Some(main), log.thread_of("create"), "on the one thread");
    assert!(!hold.ran_out());
    drop(made);
    assert!(host.shutdown(stall::bound()));
}

#[test]
fn state_restore_and_save_round_trip_through_the_host_thread() {
    let host = host(stall::bound());
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let mut plugin = host
        .submit(move |ctx| {
            let mut p = Fake::make(&l, Duration::ZERO, Duration::ZERO);
            assert!(p.load_state(b"stored"));
            ctx.adopt(p)
        })
        .wait(stall::bound())
        .unwrap();
    let mut reader = plugin.state_reader().expect("a state reader");
    assert_eq!(reader.save_state().as_deref(), Some(&b"stored"[..]));
    let host_thread = log.thread_of("create");
    assert_eq!(log.thread_of("load_state"), host_thread);
    assert_eq!(log.thread_of("save_state"), host_thread, "the state was read on the host thread");
    assert_ne!(host_thread, Some(std::thread::current().id()));
    drop((reader, plugin));
    assert!(host.shutdown(stall::bound()));
}

#[test]
fn a_state_read_from_a_wedged_thread_answers_at_once() {
    let host = host(stall::bound());
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let mut plugin = host.submit(move |ctx| ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))).wait(stall::bound()).unwrap();
    // A hang on the instance's own thread (another job, a window message, a tick).
    let (hold, _stuck) = wedge(&host);
    assert_eq!(plugin.state_reader().unwrap().save_state(), None);
    assert!(!hold.ran_out(), "the wedged thread was waited for");
    // A save's read (issue #56) gives up at once too, however long it may wait for a dialog (here
    // longer than the hold: a read that waited would see the thread return).
    assert_eq!(plugin.state_reader().unwrap().save_state_within(stall::bound() * 2), Err(transit_dsp::StateBusy));
    assert!(!hold.ran_out(), "the wedged thread was waited for by a save");
    let mut editor = plugin.editor().unwrap();
    assert!(editor.open().unwrap_err().contains("not responding"));
    assert!(hold.inside() && !hold.ran_out());
    hold.release();
    common::returned(&host);
    drop((editor, plugin));
    assert!(host.shutdown(stall::bound()));
}

#[test]
fn editor_requests_run_on_the_host_thread_and_report_back() {
    let host = host(stall::bound());
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let mut plugin = host.submit(move |ctx| ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))).wait(stall::bound()).unwrap();
    let mut editor = plugin.editor().expect("an editor");
    // The open is queued behind a job the test holds: it returns while that job is held (E49: a
    // handshake, not a ceiling), so it did not wait for the host thread.
    let (hold, _job) = busy(&host);
    editor.open().unwrap();
    assert!(hold.inside() && !hold.ran_out(), "the open waited for the host thread");
    assert!(editor.is_open(), "reads open while the request is on its way");
    hold.release();
    // The host thread's tick idles the editor; its edit comes back through `idle`.
    let deadline = stall::deadline();
    let mut edits = Vec::new();
    while edits.is_empty() && Instant::now() < deadline {
        edits = editor.idle();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(edits, vec![("gain".to_string(), 0.25)]);
    editor.set_param("gain", 0.5);
    editor.close();
    assert!(!editor.is_open());
    let host_thread = log.thread_of("create");
    let deadline = stall::deadline();
    while log.thread_of("editor_close").is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    for call in ["editor_open", "editor_idle", "editor_set_param", "editor_close"] {
        assert_eq!(log.thread_of(call), host_thread, "{call} ran on the host thread");
    }
    assert_eq!(*log.editor_params.lock().unwrap(), vec![("gain".to_string(), 0.5)]);
    assert!(!editor.is_open(), "a tick does not reopen a closed editor");
    drop((editor, plugin));
    assert!(host.shutdown(stall::bound()));
}

/// Issue #67: an editor open is timed on the host's clock, request to window. A clock that moves
/// one second per reading makes the figures exact without a sleep: the request is read once, the
/// host thread reads the start and the end.
#[test]
fn an_editor_open_reports_its_queue_and_window_time_on_the_host_clock() {
    let base = Instant::now();
    let ticks = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let t = Arc::clone(&ticks);
    let clock: transit_plugin_host::Clock = Arc::new(move || base + Duration::from_secs(t.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    let host = Host::new(Config { clock, inline: false, ..Config::default() });
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let mut plugin = host.submit(move |ctx| ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))).wait(stall::bound()).unwrap();
    let mut editor = plugin.editor().unwrap();
    assert_eq!(editor.take_open_report(), None, "nothing before an open");
    editor.open().unwrap();
    let deadline = stall::deadline();
    let mut report = None;
    while report.is_none() && Instant::now() < deadline {
        report = editor.take_open_report();
        std::thread::sleep(Duration::from_millis(2));
    }
    let report = report.expect("the open finished");
    assert_eq!((report.queued, report.opening), (Duration::from_secs(1), Duration::from_secs(1)));
    assert_eq!(editor.take_open_report(), None, "reported once");
    assert_eq!(editor.opening_for(), None, "no open is pending");
    drop((editor, plugin));
    assert!(host.shutdown(stall::bound()));
}

/// The Opening state counts up while the open waits behind a busy host thread, and the wait shows
/// as the queued time.
#[test]
fn an_open_waiting_behind_a_busy_host_thread_counts_up_on_the_clock() {
    let base = Instant::now();
    let now = Arc::new(Mutex::new(base));
    let n = Arc::clone(&now);
    let clock: transit_plugin_host::Clock = Arc::new(move || *n.lock().unwrap());
    let host = Host::new(Config { clock, inline: false, ..Config::default() });
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let mut plugin = host.submit(move |ctx| ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))).wait(stall::bound()).unwrap();
    let mut editor = plugin.editor().unwrap();
    // The thread is held by an earlier job until the test lets it go.
    let (release, held) = mpsc::channel::<()>();
    let blocker = host.submit(move |_| held.recv().is_ok());
    editor.open().unwrap();
    assert_eq!(editor.opening_for(), Some(Duration::ZERO));
    *now.lock().unwrap() = base + Duration::from_millis(4_500);
    assert_eq!(editor.opening_for(), Some(Duration::from_millis(4_500)));
    release.send(()).unwrap();
    let deadline = stall::deadline();
    let mut report = None;
    while report.is_none() && Instant::now() < deadline {
        report = editor.take_open_report();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(report.expect("the open finished").queued, Duration::from_millis(4_500));
    drop(blocker);
    drop((editor, plugin));
    assert!(host.shutdown(stall::bound()));
}

/// A failed open reports no "opened" time; its error is what the status line gets.
#[test]
fn a_failed_open_has_no_open_report_and_keeps_its_error() {
    let host = host(stall::bound());
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let mut plugin = host
        .submit(move |ctx| ctx.adopt(Box::new(Fake { log: l, destroy: Duration::ZERO, editor_fails: true, no_editor: false })))
        .wait(stall::bound())
        .unwrap();
    let mut editor = plugin.editor().unwrap();
    editor.open().unwrap();
    let deadline = stall::deadline();
    let mut error = None;
    while error.is_none() && Instant::now() < deadline {
        error = editor.take_error();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(error.as_deref(), Some("no window today"));
    assert_eq!(editor.take_open_report(), None);
    drop((editor, plugin));
    assert!(host.shutdown(stall::bound()));
}

/// A host thread that wedges while an open waits behind its job leaves no "Opening… N s" counting.
#[test]
fn opening_for_stops_when_the_host_thread_wedges() {
    let base = Instant::now();
    let now = Arc::new(Mutex::new(base));
    let n = Arc::clone(&now);
    let clock: transit_plugin_host::Clock = Arc::new(move || *n.lock().unwrap());
    let host = Host::new(Config {
        timeout: Duration::from_millis(100),
        creation_timeout: Duration::from_millis(100),
        clock,
        inline: false,
        ..Config::default()
    });
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let mut plugin = host.submit(move |ctx| ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))).wait(stall::bound()).unwrap();
    let mut editor = plugin.editor().unwrap();
    let (release, held) = mpsc::channel::<()>();
    let blocker = host.submit(move |_| held.recv().is_ok());
    editor.open().unwrap();
    assert_eq!(editor.opening_for(), Some(Duration::ZERO));
    let deadline = stall::deadline();
    while editor.opening_for().is_some() && Instant::now() < deadline {
        host.check();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(editor.opening_for(), None, "the wedged thread's open is not counted");
    release.send(()).unwrap();
    common::returned(&host);
    drop(blocker);
    drop((editor, plugin));
    assert!(host.shutdown(stall::bound()));
}

#[test]
fn an_editor_that_fails_to_open_reports_why_once() {
    let host = host(stall::bound());
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let mut plugin = host
        .submit(move |ctx| {
            let p = Box::new(Fake { log: l, destroy: Duration::ZERO, editor_fails: true, no_editor: false });
            ctx.adopt(p)
        })
        .wait(stall::bound())
        .unwrap();
    let mut editor = plugin.editor().unwrap();
    editor.open().unwrap();
    let deadline = stall::deadline();
    let mut error = None;
    while error.is_none() && Instant::now() < deadline {
        error = editor.take_error();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(error.as_deref(), Some("no window today"));
    assert!(!editor.is_open());
    assert_eq!(editor.take_error(), None, "reported once");
    drop((editor, plugin));
    assert!(host.shutdown(stall::bound()));
}

#[test]
fn a_request_dropped_before_it_starts_never_runs() {
    let host = host(stall::bound());
    let (release, hang) = mpsc::channel::<()>();
    let busy = host.submit(move |_| {
        let _ = hang.recv();
    });
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let cancelled = host.submit(move |ctx| ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO)));
    drop(cancelled);
    drop(release);
    assert!(matches!(frames(&busy), Status::Ready(())));
    host.submit(|_| ()).wait(stall::bound()).unwrap();
    assert_eq!(log.thread_of("create"), None, "the cancelled creation never ran");
    assert!(host.shutdown(stall::bound()));
}

/// With no plug-in main thread designated, an inline host creates the instance, opens its editor
/// (the plug-in's own handle) and destroys the wrapped instance on the calling thread (ADR 0018
/// F.2, F.3).
#[test]
fn inline_mode_creates_opens_and_destroys_on_the_calling_thread() {
    let host = Host::new(Config { inline: true, ..Config::default() });
    assert!(host.is_inline());
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let pending = host.submit(move |ctx| ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO)));
    let Status::Ready(mut plugin) = pending.poll() else { panic!("inline jobs finish at once") };
    assert_eq!(log.thread_of("create"), Some(std::thread::current().id()));
    plugin.editor().unwrap().open().unwrap();
    assert_eq!(log.thread_of("editor_open"), Some(std::thread::current().id()), "the editor is the plug-in's own");
    drop(plugin);
    assert_eq!(log.thread_of("destroy"), Some(std::thread::current().id()));
}

/// Issue #36: closing the app while a plug-in is being created does not hang. The creation is
/// not stuck yet (the timeout is long), and shutdown still returns within its own bound.
#[test]
fn shutdown_during_a_creation_returns_within_its_bound() {
    let host = host(stall::bound());
    let (release, hang) = mpsc::channel::<()>();
    let creating = host.submit(move |_| {
        let _ = hang.recv();
    });
    while !matches!(creating.poll(), Status::Waiting { running: true }) {
        // timing: sleep-ok polls until the creation is running; the 2 s shutdown bound is a stall bound
        std::thread::sleep(Duration::from_millis(1));
    }
    let t = Instant::now();
    assert!(!host.shutdown(Duration::from_millis(500)), "the busy thread did not finish");
    assert!(t.elapsed() < Duration::from_secs(2), "shutdown waited {:?}", t.elapsed());
    assert!(matches!(host.submit(|_| ()).poll(), Status::Failed), "no new requests after shutdown");
    drop(release);
}

/// B1 of the ADR 0018 review: a thread that was slow, not stuck (a 12 s sampler restore, a modal
/// dialog), is responsive again when its call returns. Its instances' live states are read and
/// their editors open; new creations run on it too (there is no other thread, ADR 0018 F.1).
/// The slow call is a job the test holds ([`wedge`]: E49, no step races the clock): a real sleep
/// past a real budget read Ready instead of Stuck when the test thread was descheduled for longer
/// than the sleep. Negative control: a wedge mark that outlives the call's return (`Worker::leave`
/// keeps it and `is_wedged` ignores the section): `wedged()` reads 1 after the thread returned.
#[test]
fn a_thread_that_returns_after_the_timeout_serves_its_instances_again() {
    let host = host(stall::bound());
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let mut plugin = host
        .submit(move |ctx| {
            let mut p = Fake::make(&l, Duration::ZERO, Duration::ZERO);
            assert!(p.load_state(b"live"));
            ctx.adopt(p)
        })
        .wait(stall::bound())
        .unwrap();
    let old = log.thread_of("create");
    // Past its budget: `wedge` asserts the held job reads stuck.
    let (hold, long) = wedge(&host);
    assert_eq!(host.wedged(), 1);
    hold.release();
    assert_eq!(long.wait(stall::bound()), Some(()), "the slow call returns");
    // New creations go to the same thread; this one runs only after the thread has left the call.
    let same = host.submit(|_| std::thread::current().id()).wait(stall::bound()).unwrap();
    assert_eq!(Some(same), old);
    assert_eq!(host.wedged(), 0, "the thread returned: it is no longer wedged");
    assert_eq!(host.wedges(), 1);
    // The live state, read on the old thread (a save after this carries it, not the stored one).
    *log.state.lock().unwrap() = b"edited after the stall".to_vec();
    assert_eq!(plugin.state_reader().unwrap().save_state().as_deref(), Some(&b"edited after the stall"[..]));
    assert_eq!(log.calls.lock().unwrap().iter().rev().find(|(c, _)| *c == "save_state").map(|(_, t)| *t), old);
    let mut editor = plugin.editor().unwrap();
    editor.open().expect("the editor opens again");
    stall::until("the editor open running", || log.thread_of("editor_open").is_some());
    assert_eq!(log.thread_of("editor_open"), old);
    assert!(editor.is_open());
    drop((editor, plugin));
    assert!(host.shutdown(stall::bound()));
}

/// An editor open queued behind a call that then wedges its thread does not read open forever;
/// it opens once the thread returns.
#[test]
fn an_open_queued_on_a_thread_that_wedges_is_not_reported_open_until_it_runs() {
    let host = host(Duration::from_millis(300));
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let mut plugin = host.submit(move |ctx| ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))).wait(stall::bound()).unwrap();
    let (release, hang) = mpsc::channel::<()>();
    let stuck = host.submit(move |_| {
        let _ = hang.recv();
    });
    while !matches!(stuck.poll(), Status::Waiting { running: true }) {
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut editor = plugin.editor().unwrap();
    editor.open().unwrap();
    assert!(editor.is_open(), "on its way");
    assert!(matches!(frames(&stuck), Status::Stuck));
    assert!(!editor.is_open(), "a wedged thread's pending open does not read open");
    drop(release);
    let deadline = stall::deadline();
    while !editor.is_open() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(editor.is_open(), "it opens when the thread returns");
    drop((editor, plugin));
    assert!(host.shutdown(stall::bound()));
}

/// Issue #56 (b) and #420: a destroy job sent after `shutdown` returned true is refused by the
/// host thread's closed gate, so the instance is leaked by its sender, inside the drop, and is
/// never destroyed later on the host thread (whose plug-in modules have exited). The refusal is
/// synchronous, so the check needs no wait.
#[test]
fn a_job_sent_after_shutdown_is_never_run() {
    let host = host(stall::bound());
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let plugin = host.submit(move |ctx| ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))).wait(stall::bound()).unwrap();
    assert!(host.shutdown(stall::bound()));
    drop(plugin);
    assert_eq!(log.thread_of("destroy"), None, "the destroy job sent after shutdown never ran");
    assert_eq!(Arc::strong_count(&log), 2, "the leaked instance still holds the log: nothing will destroy it");
    assert!(matches!(host.submit(|_| ()).poll(), Status::Failed), "no job runs after shutdown");
}

/// A plug-in whose destructor panics (issue #425). Its processing is a no-op, as far as the host
/// thread is concerned.
struct PanicOnDrop;

impl Plugin for PanicOnDrop {
    fn info(&self) -> &'static PluginInfo {
        &common::INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _: &mut [Vec<f32>], _: usize) {}
}

impl Drop for PanicOnDrop {
    fn drop(&mut self) {
        panic!("the destructor panics");
    }
}

/// Issue #425: a plug-in destructor that panics on the host thread ends at its job boundary. The
/// thread keeps serving, so a job queued behind the panicking destroy still runs. Before the fix
/// the panic unwound out of the thread's loop and the receiver's drop destroyed the queued plug-ins.
#[test]
fn a_panicking_destruction_does_not_end_the_host_thread() {
    let host = host(stall::bound());
    let good = Arc::new(Log::default());
    let bad_plugin = host.submit(|ctx| ctx.adopt(Box::new(PanicOnDrop))).wait(stall::bound()).unwrap();
    let g = Arc::clone(&good);
    let good_plugin = host.submit(move |ctx| ctx.adopt(Fake::make(&g, Duration::ZERO, Duration::ZERO))).wait(stall::bound()).unwrap();
    // Holds the thread until the two destroys are queued behind it.
    let (release, gate) = mpsc::channel::<()>();
    let _held = host.submit(move |_| {
        let _ = gate.recv();
    });
    drop(bad_plugin);
    drop(good_plugin);
    drop(release);
    let later = host.submit(|_| 7).wait(stall::bound());
    assert_eq!(later, Some(7), "a job queued after a panicking destructor still runs");
    // The job queued before `later` destroyed the good plug-in, on the thread that made it.
    assert_eq!(good.thread_of("destroy"), good.thread_of("create"), "the queued plug-in is destroyed on its own thread");
    assert!(host.shutdown(stall::bound()));
}

/// Issue #68: the header strip's model goes to the editor on the host thread, only when it
/// changes, and what the user did there comes back through the proxy; a wedged thread disables it.
#[test]
fn the_header_reaches_the_editor_on_the_host_thread_and_its_actions_come_back() {
    use transit_dsp::{EditorHeader, HeaderAction};
    let host = host(stall::bound());
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let mut plugin = host.submit(move |ctx| ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))).wait(stall::bound()).unwrap();
    let mut editor = plugin.editor().unwrap();
    assert_eq!(editor.available(), Ok(()));
    let header = EditorHeader { title: "Drums · Insert A · Fake".into(), user: vec!["Kit".into()], ..EditorHeader::default() };
    // Sent while the host thread is held by a job: both return with it still held.
    let (hold, _job) = busy(&host);
    editor.set_header(&header);
    editor.set_header(&header);
    assert!(hold.inside() && !hold.ran_out(), "never waits for the plug-in");
    hold.release();
    let deadline = stall::deadline();
    while log.thread_of("set_header").is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(log.thread_of("set_header"), log.thread_of("create"), "on the host thread");
    assert_eq!(*log.headers.lock().unwrap(), vec![header.clone()], "sent once: the second was the same");
    log.actions.lock().unwrap().push(HeaderAction::User(0));
    let deadline = stall::deadline();
    let mut actions = Vec::new();
    while actions.is_empty() && Instant::now() < deadline {
        actions = editor.take_header_actions();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(actions, vec![HeaderAction::User(0)], "taken from the editor by the host thread's tick");
    // A wedged thread: the strip is disabled with the reason, at once.
    let (hold, _stuck) = wedge(&host);
    let why = editor.available().unwrap_err();
    assert!(why.contains("not responding"), "{why}");
    assert!(!hold.ran_out(), "the wedged thread was waited for");
    hold.release();
    let deadline = stall::deadline();
    while editor.available().is_err() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(editor.available(), Ok(()), "available again once the thread returns");
    drop((editor, plugin));
    assert!(host.shutdown(stall::bound()));
}

/// Issue #213: the state reader says whether its plug-in can be reached: yes, no while the host
/// thread is wedged (the unresponsive marker's host-thread cause), yes again once it returns.
#[test]
fn the_state_reader_reports_a_wedged_host_thread_and_its_return() {
    let host = host(stall::bound());
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let mut plugin = host.submit(move |ctx| ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))).wait(stall::bound()).unwrap();
    let reader = plugin.state_reader().unwrap();
    assert_eq!(reader.available(), Ok(()));
    let (hold, _stuck) = wedge(&host);
    assert!(reader.available().unwrap_err().contains("not responding"));
    assert!(!hold.ran_out(), "the wedged thread was waited for");
    hold.release();
    let deadline = stall::deadline();
    while reader.available().is_err() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(reader.available(), Ok(()), "reachable again once the thread returns");
    drop((reader, plugin));
    assert!(host.shutdown(stall::bound()));
}

/// Issue #68: a preset save reads the state and a preset load loads it into the live instance,
/// both on the host thread and polled once per frame; a wedged thread fails them at once.
#[test]
fn preset_state_jobs_run_on_the_host_thread_and_never_block_a_frame() {
    use transit_dsp::JobPoll;
    fn finish<T>(job: &mut transit_dsp::StateJob<T>) -> (JobPoll<T>, Duration) {
        let (deadline, mut worst) = (stall::deadline(), Duration::ZERO);
        loop {
            let t = Instant::now();
            let r = job.poll();
            worst = worst.max(t.elapsed());
            if !matches!(r, JobPoll::Waiting) || Instant::now() > deadline {
                return (r, worst);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    let host = host(Duration::from_millis(400));
    let log = Arc::new(Log::default());
    let l = Arc::clone(&log);
    let mut plugin = host
        .submit(move |ctx| {
            let mut p = Fake::make(&l, Duration::ZERO, Duration::ZERO);
            assert!(p.load_state(b"before"));
            ctx.adopt(p)
        })
        .wait(stall::bound())
        .unwrap();
    let mut reader = plugin.state_reader().unwrap();
    let (saved, worst) = finish(&mut reader.begin_save());
    assert_eq!(saved, JobPoll::Ready(Some(b"before".to_vec())));
    assert!(worst < FRAME_BUDGET, "a poll took {worst:?}");
    let (loaded, _) = finish(&mut reader.begin_load(b"my kit".to_vec()));
    assert_eq!(loaded, JobPoll::Ready(Some(vec![("len".to_string(), 6.0)])), "the values after the load come back");
    assert_eq!(*log.state.lock().unwrap(), b"my kit");
    assert_eq!(log.thread_of("live_load"), log.thread_of("create"), "loaded on the host thread");
    let (refused, _) = finish(&mut reader.begin_load(b"refuse".to_vec()));
    assert_eq!(refused, JobPoll::Ready(None), "a refused load says so");
    // Wedged: both fail at once, with the reason.
    let (release, hang) = mpsc::channel::<()>();
    let stuck = host.submit(move |_| {
        let _ = hang.recv();
    });
    assert!(matches!(frames(&stuck), Status::Stuck));
    let t = Instant::now();
    assert!(matches!(reader.begin_save().poll(), JobPoll::Failed(e) if e.contains("not responding")));
    assert!(matches!(reader.begin_load(b"x".to_vec()).poll(), JobPoll::Failed(e) if e.contains("not responding")));
    assert!(t.elapsed() < FRAME_BUDGET);
    drop(release);
    // A load queued behind one that hangs (on the instance's own thread) fails as soon as the
    // thread is wedged, and is cancelled: it does not load later behind the UI's back.
    let deadline = stall::deadline();
    while host.wedged() > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let (release, hang) = mpsc::channel::<()>();
    *log.hang.lock().unwrap() = Some(hang);
    let mut hanging = reader.begin_load(b"hang".to_vec());
    let mut queued = reader.begin_load(b"late".to_vec());
    let (r, worst) = finish(&mut queued);
    assert!(matches!(&r, JobPoll::Failed(e) if e.contains("not responding")), "{r:?}");
    assert!(worst < FRAME_BUDGET);
    assert!(matches!(finish(&mut hanging).0, JobPoll::Failed(_)), "the hung load reads failed too");
    drop((queued, hanging));
    drop(release);
    let deadline = stall::deadline();
    while host.wedged() > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let (after, _) = finish(&mut reader.begin_save());
    assert_eq!(after, JobPoll::Ready(Some(b"hang".to_vec())), "the cancelled load never ran");
    drop((reader, plugin));
    assert!(host.shutdown(stall::bound()));
}

/// Review B1 of #82: a save during a slow load. Five instances already live on the host thread,
/// then a heavy instrument's creation holds it (past the request timeout, within its creation
/// budget). The save's reads share one deadline (#56): the save gives up within about one
/// request timeout in all, not one per instance, and each plug-in keeps its stored state.
#[test]
fn a_save_during_a_slow_creation_waits_about_one_timeout_not_one_per_instance() {
    let timeout = Duration::from_millis(300);
    let host = slow_host(timeout, stall::bound());
    let log = Arc::new(Log::default());
    let mut plugins: Vec<_> = (0..5)
        .map(|_| {
            let l = Arc::clone(&log);
            host.submit(move |ctx| {
                let mut p = Fake::make(&l, Duration::ZERO, Duration::ZERO);
                assert!(p.load_state(b"stored"));
                ctx.adopt(p)
            })
            .wait(stall::bound())
            .unwrap()
        })
        .collect();
    let (release, gate) = mpsc::channel::<()>();
    let l = Arc::clone(&log);
    let slow = host.submit(move |ctx| {
        let _ = gate.recv();
        ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))
    });
    while !matches!(slow.poll(), Status::Waiting { running: true }) {
        std::thread::sleep(Duration::from_millis(1));
    }
    // A save: each live instance read with what is left of the shared 500 ms deadline.
    let deadline = Instant::now() + Duration::from_millis(500);
    let t = Instant::now();
    let results: Vec<_> =
        plugins.iter_mut().map(|p| p.state_reader().unwrap().save_state_within(deadline.saturating_duration_since(Instant::now()))).collect();
    let took = t.elapsed();
    assert!(results.iter().all(|r| *r == Err(transit_dsp::StateBusy)), "the held thread cannot answer: {results:?}");
    assert!(took < timeout * 3, "the save waited {took:?}: one request timeout per instance would be {:?}", timeout * 5);
    drop(release);
    assert!(slow.wait(stall::bound()).is_some(), "the slow creation is still delivered");
    drop(plugins);
    assert!(host.shutdown(stall::bound()));
}
