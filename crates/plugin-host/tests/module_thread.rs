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

/// The app's shape with a creation budget short enough for a test: a creation past it wedges its
/// thread (the "Not responding" of ADR 0018 section 5).
fn wedging_host() -> Host {
    Host::new(Config { timeout: Duration::from_millis(200), creation_timeout: Duration::from_millis(1500), inline: false, ..Config::default() })
}

/// A creation that records its thread and answers `value`, once `gate` (when given) lets it.
fn answer<T: Send + 'static>(
    seen: &Arc<Mutex<Option<ThreadId>>>,
    gate: Option<mpsc::Receiver<()>>,
    value: T,
) -> impl FnOnce(&mut transit_plugin_host::Ctx) -> T + Send + 'static {
    let job = creation(seen, gate);
    move |ctx| {
        job(ctx);
        value
    }
}

fn seen() -> Arc<Mutex<Option<ThreadId>>> {
    Arc::new(Mutex::new(None))
}

fn thread(seen: &Arc<Mutex<Option<ThreadId>>>) -> Option<ThreadId> {
    *seen.lock().unwrap()
}

/// Starts a creation of plug-in `id` that holds its thread until the returned sender is dropped,
/// and waits until it runs.
fn held(host: &Host, id: &str, seen: &Arc<Mutex<Option<ThreadId>>>) -> (mpsc::Sender<()>, Pending<()>) {
    let (release, gate) = mpsc::channel::<()>();
    let pending = host.submit_for(id, creation(seen, Some(gate)));
    let status = poll_until(&pending, Duration::from_secs(5), |s| matches!(s, Status::Waiting { running: true }));
    assert!(matches!(status, Status::Waiting { running: true }), "the held creation started");
    (release, pending)
}

/// Submits a creation of an unrelated plug-in and waits until it is made: past the request
/// timeout the slow-load handover moves it to a fresh thread, which becomes current. Its thread.
fn handed_over(host: &Host, id: &str) -> ThreadId {
    let other = seen();
    let pending = host.submit_for(id, creation(&other, None));
    assert!(
        matches!(poll_until(&pending, Duration::from_secs(10), |s| matches!(s, Status::Ready(_))), Status::Ready(())),
        "the unrelated plug-in loads"
    );
    thread(&other).unwrap()
}

/// Review M1 of the module-thread fix: the first creation of a module hangs on a thread that the
/// slow-load handover made non-current, and a second creation of the module waits behind it there.
/// When the first passes the creation budget its thread is wedged, and the queued creation must not
/// be stranded on it: it moves to the current thread (ADR 0018 section 5, "creations that had not
/// started move to it"), which takes the module over and makes it.
#[test]
fn a_creation_queued_behind_its_modules_hung_first_moves_when_that_thread_wedges() {
    let host = wedging_host();
    let first_seen = seen();
    let (release_first, first) = held(&host, "clap:test.hung", &first_seen);
    let second_seen = seen();
    let second = host.submit_for("clap:test.hung", creation(&second_seen, None));
    let current = handed_over(&host, "clap:test.unrelated");
    let hung = thread(&first_seen).unwrap();
    assert_ne!(current, hung, "the handover made another thread current");
    assert!(thread(&second_seen).is_none(), "the second creation waits behind the first on the module's thread while it is slow");
    let status = poll_until(&second, Duration::from_secs(10), |s| matches!(s, Status::Ready(_)));
    assert!(matches!(status, Status::Ready(())), "the creation queued on the wedged module thread was stranded: {status:?}");
    assert_eq!(thread(&second_seen), Some(current), "made on the current thread, which took the module over");
    let first_status = poll_until(&first, Duration::from_secs(10), |s| matches!(s, Status::Stuck));
    assert!(matches!(first_status, Status::Stuck), "the hung creation reads not responding");
    assert_eq!(host.wedged(), 1);
    drop(release_first);
    assert!(
        matches!(poll_until(&first, Duration::from_secs(10), |s| matches!(s, Status::Ready(_))), Status::Ready(())),
        "a late creation is adopted"
    );
    assert!(host.shutdown(Duration::from_secs(5)));
}

/// Review M1, the Give up variant and the "unrelated slow load" root: a module was made on a thread
/// that then holds an unrelated creation; the handover makes another thread current; a new
/// creation of the module is queued on its (slow, still responsive) thread. That thread wedges and
/// the user gives up on it: the queued creation is made on the current thread, never quarantined
/// with the given-up thread, and the given-up creation's late result is not delivered.
#[test]
fn a_creation_queued_on_a_thread_given_up_on_is_made_on_the_current_thread() {
    let host = wedging_host();
    let made = seen();
    let early = host.submit_for("clap:test.given.module", creation(&made, None));
    assert!(matches!(poll_until(&early, Duration::from_secs(5), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    let slow_seen = seen();
    let (release_slow, slow) = held(&host, "clap:test.given.slow", &slow_seen);
    let module_thread = thread(&made).unwrap();
    assert_eq!(thread(&slow_seen), Some(module_thread));
    let current = handed_over(&host, "clap:test.given.unrelated");
    let queued_seen = seen();
    let queued = host.submit_for("clap:test.given.module", creation(&queued_seen, None));
    assert_eq!(host.wedged(), 0, "queued on the module's thread while it was slow, not wedged");
    let _ = poll_until(&slow, Duration::from_secs(10), |_| !host.stuck().is_empty());
    assert_eq!(host.wedged(), 1, "the unrelated creation wedges its thread");
    let gave = host.give_up();
    assert_eq!(gave.plugins.len(), 1, "{gave:?}");
    let status = poll_until(&queued, Duration::from_secs(10), |s| matches!(s, Status::Ready(_)));
    assert!(matches!(status, Status::Ready(())), "the creation queued on the thread given up on was stranded: {status:?}");
    assert_eq!(thread(&queued_seen), Some(current), "made on the current thread");
    drop(release_slow);
    assert!(slow.wait(Duration::from_secs(5)).is_none(), "the given-up creation's late result is not delivered");
    assert!(host.shutdown(Duration::from_secs(5)));
}

/// Review M1, the parameter-table read (`engine` `hosted_info`): a read of a module's description
/// queued on the module's thread behind an unrelated creation that wedges it is answered by the
/// current thread, not left waiting (it would keep the plug-in "still loading" for every command
/// that needs its description).
#[test]
fn a_parameter_table_read_queued_on_a_thread_that_wedges_is_answered() {
    let host = wedging_host();
    let made = seen();
    let early = host.submit_for("clap:test.read.module", creation(&made, None));
    assert!(matches!(poll_until(&early, Duration::from_secs(5), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    let slow_seen = seen();
    let (release_slow, slow) = held(&host, "clap:test.read.slow", &slow_seen);
    let current = handed_over(&host, "clap:test.read.unrelated");
    let read_seen = seen();
    let read = host.submit_for("clap:test.read.module", answer(&read_seen, None, 42_u32));
    let status = poll_until(&read, Duration::from_secs(10), |s| matches!(s, Status::Ready(_)));
    assert!(matches!(status, Status::Ready(42)), "the read queued on the wedged thread was stranded: {status:?}");
    assert_eq!(thread(&read_seen), Some(current));
    assert!(matches!(poll_until(&slow, Duration::from_secs(10), |s| matches!(s, Status::Stuck)), Status::Stuck));
    drop(release_slow);
    assert!(matches!(poll_until(&slow, Duration::from_secs(10), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    assert!(host.shutdown(Duration::from_secs(5)));
}

/// Two plug-ins of one binary, listed by a scan before either is made: they share one module, so
/// a creation of the second waits behind the first's on its thread, also across the slow-load
/// handover that moves an unrelated plug-in away.
#[test]
fn two_plug_ins_of_one_listed_binary_share_a_thread() {
    let binary = std::path::Path::new("plug-ins/test-shared-one.clap");
    transit_clap_host::remember_listing("clap:test.binary.one", binary);
    transit_clap_host::remember_listing("clap:test.binary.two", binary);
    let host = slow_host();
    let one_seen = seen();
    let (release_one, one) = held(&host, "clap:test.binary.one", &one_seen);
    let two_seen = seen();
    let two = host.submit_for("clap:test.binary.two", creation(&two_seen, None));
    let current = handed_over(&host, "clap:test.binary.unrelated");
    assert_ne!(Some(current), thread(&one_seen));
    assert!(thread(&two_seen).is_none(), "the second plug-in of the binary was made on another thread while the first was held");
    drop(release_one);
    assert!(matches!(poll_until(&one, Duration::from_secs(10), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    assert!(matches!(poll_until(&two, Duration::from_secs(10), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    assert_eq!(thread(&two_seen), thread(&one_seen), "both plug-ins of the binary were made on one thread");
    assert!(host.shutdown(Duration::from_secs(5)));
}

/// Two plug-ins of one binary made before any scan listed it are keyed by id only and can be bound
/// to two threads. Once the scan names the binary, new creations of both converge on one thread:
/// the binary's binding wins over a plug-in id's.
#[test]
fn plug_ins_of_one_binary_bound_apart_converge_once_the_binary_is_known() {
    let host = slow_host();
    let a_seen = seen();
    let (release_a, a) = held(&host, "clap:test.converge.a", &a_seen);
    // Not listed yet: the second id is a module of its own, which the handover moves on.
    let b_seen = seen();
    let b = host.submit_for("clap:test.converge.b", creation(&b_seen, None));
    assert!(matches!(poll_until(&b, Duration::from_secs(10), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    drop(release_a);
    assert!(matches!(poll_until(&a, Duration::from_secs(10), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    let (thread_a, thread_b) = (thread(&a_seen).unwrap(), thread(&b_seen).unwrap());
    assert_ne!(thread_a, thread_b, "bound apart before the scan");
    let binary = std::path::Path::new("plug-ins/test-shared-two.clap");
    transit_clap_host::remember_listing("clap:test.converge.a", binary);
    transit_clap_host::remember_listing("clap:test.converge.b", binary);
    let again_a = seen();
    let a2 = host.submit_for("clap:test.converge.a", creation(&again_a, None));
    assert!(matches!(poll_until(&a2, Duration::from_secs(10), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    let again_b = seen();
    let b2 = host.submit_for("clap:test.converge.b", creation(&again_b, None));
    assert!(matches!(poll_until(&b2, Duration::from_secs(10), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    assert_eq!(thread(&again_a), Some(thread_a));
    assert_eq!(thread(&again_b), Some(thread_a), "the second plug-in of the binary is made on the binary's thread");
    assert!(host.shutdown(Duration::from_secs(5)));
}
