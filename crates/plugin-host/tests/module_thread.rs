//! One host thread per plug-in module: VST3 and CLAP give a module one main thread, so every
//! creation of a module's plug-ins runs on one host thread, also across the slow-load handover
//! (issue #82) that moves queued creations to a fresh thread.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Fake, Log};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use std::time::{Duration, Instant};
use transit_plugin_host::{Config, Host, Pending, Status};

/// The app's shape (issue #82): a short request timeout and a long creation budget.
fn slow_host() -> Host {
    Host::new(Config { timeout: Duration::from_millis(200), creation_timeout: Duration::from_secs(30), inline: false, ..Config::default() })
}

/// Polls `pending` once per "frame" until `done` holds for its status, at most `limit` (a stall
/// bound; the result never depends on how long it took).
// timing: stall-bound the limit only ends a wait that never comes true; no assertion reads time
fn poll_until<T>(pending: &Pending<T>, limit: Duration, done: impl Fn(&Status<T>) -> bool) -> Status<T> {
    let deadline = Instant::now() + limit;
    loop {
        let status = pending.poll();
        if done(&status) || Instant::now() >= deadline {
            return status;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A creation job of one module: records its thread, then waits for `gate` (when given).
fn creation(seen: &Arc<Mutex<Option<ThreadId>>>, gate: Option<mpsc::Receiver<()>>) -> impl FnOnce(&mut transit_plugin_host::Ctx) + Send + 'static {
    let seen = Arc::clone(seen);
    move |_| {
        *seen.lock().unwrap() = Some(std::thread::current().id());
        if let Some(gate) = gate {
            let _ = gate.recv();
        }
    }
}

/// The handover moves the queued creations of a module that had not started yet (it made no call,
/// so any thread may start it). The fresh thread starts the first one and binds the module; the
/// slow thread still has the second one queued (a moved job stays in both queues until one thread
/// claims it). When the slow creation returns, the slow thread must not start the module's second
/// creation itself: it hands it to the module's thread, which makes it after the first.
#[test]
fn a_creation_of_a_module_another_thread_started_is_handed_to_that_thread() {
    let host = slow_host();
    let (release_slow, slow_gate) = mpsc::channel::<()>();
    let slow_log = Arc::new(Log::default());
    let l = Arc::clone(&slow_log);
    let slow = host.submit_for("clap:test.slow", move |ctx| {
        let _ = slow_gate.recv(); // a heavy instrument, until the test lets it finish
        ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))
    });
    assert!(matches!(
        poll_until(&slow, Duration::from_secs(5), |s| matches!(s, Status::Waiting { running: true })),
        Status::Waiting { running: true }
    ));
    let (first_seen, second_seen) = (Arc::new(Mutex::new(None)), Arc::new(Mutex::new(None)));
    let (release_first, first_gate) = mpsc::channel::<()>();
    let first = host.submit_for("clap:test.module", creation(&first_seen, Some(first_gate)));
    let second = host.submit_for("clap:test.module", creation(&second_seen, None));
    // Past the request timeout the two move to a fresh thread, which starts the first and holds.
    let status = poll_until(&first, Duration::from_secs(10), |s| matches!(s, Status::Waiting { running: true }));
    assert!(matches!(status, Status::Waiting { running: true }), "the first creation started after the handover");
    assert_eq!(host.wedged(), 0, "a slow creation does not wedge its thread");
    // The slow creation returns; dropping its instance queues its destruction on the slow thread
    // behind the second creation, so once it is destroyed the slow thread has dealt with the second.
    drop(release_slow);
    let Status::Ready(plugin) = poll_until(&slow, Duration::from_secs(10), |s| matches!(s, Status::Ready(_))) else {
        panic!("the slow creation is delivered")
    };
    let slow_thread = slow_log.thread_of("create").unwrap();
    drop(plugin);
    let deadline = Instant::now() + Duration::from_secs(10);
    // timing: stall-bound wait for the destroy job queued behind the second creation
    while slow_log.thread_of("destroy").is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(slow_log.thread_of("destroy"), Some(slow_thread), "the slow instance was destroyed on its thread");
    assert!(
        matches!(second.poll(), Status::Waiting { .. }) && second_seen.lock().unwrap().is_none(),
        "the second creation of the module ran on the slow thread while the module's first was held on another"
    );
    drop(release_first);
    assert!(matches!(poll_until(&second, Duration::from_secs(10), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    assert!(matches!(poll_until(&first, Duration::from_secs(10), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    let module_thread = first_seen.lock().unwrap().unwrap();
    assert_ne!(module_thread, slow_thread);
    assert_eq!(*second_seen.lock().unwrap(), Some(module_thread), "both creations of the module ran on one thread");
    assert!(host.shutdown(Duration::from_secs(5)));
}
