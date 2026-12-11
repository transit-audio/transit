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
    Host::new(Config { timeout: Duration::from_millis(200), creation_timeout: SETUP_BUDGET, inline: false, ..Config::default() })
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
        poll_until(&slow, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Waiting { running: true })),
        Status::Waiting { running: true }
    ));
    let (first_seen, second_seen) = (Arc::new(Mutex::new(None)), Arc::new(Mutex::new(None)));
    let (release_first, first_gate) = mpsc::channel::<()>();
    let first = host.submit_for("clap:test.module", creation(&first_seen, Some(first_gate)));
    let second = host.submit_for("clap:test.module", creation(&second_seen, None));
    // Past the request timeout the two move to a fresh thread, which starts the first and holds.
    let status = poll_until(&first, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Waiting { running: true }));
    assert!(matches!(status, Status::Waiting { running: true }), "the first creation started after the handover");
    assert_eq!(host.wedged(), 0, "a slow creation does not wedge its thread");
    // The slow creation returns; dropping its instance queues its destruction on the slow thread
    // behind the second creation, so once it is destroyed the slow thread has dealt with the second.
    drop(release_slow);
    let Status::Ready(plugin) = poll_until(&slow, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))) else {
        panic!("the slow creation is delivered")
    };
    let slow_thread = slow_log.thread_of("create").unwrap();
    drop(plugin);
    let deadline = transit_rt::testing::stall::deadline();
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
    assert!(matches!(poll_until(&second, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    assert!(matches!(poll_until(&first, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    let module_thread = first_seen.lock().unwrap().unwrap();
    assert_ne!(module_thread, slow_thread);
    assert_eq!(*second_seen.lock().unwrap(), Some(module_thread), "both creations of the module ran on one thread");
    assert!(host.shutdown(transit_rt::testing::stall::bound()));
}

/// The slow host's creation budget, while a test sets a situation up: creations are slow, never
/// stuck, however starved the machine is.
const SETUP_BUDGET: Duration = transit_rt::testing::stall::BOUND;

/// From now on every creation that is running is past its budget: the next check wedges the
/// threads that run one. A test calls it once the situation is set up (a handshake: no step of the
/// set-up races the budget).
fn wedge_running_creations(host: &Host) {
    host.set_creation_timeout(Duration::ZERO);
}

/// Back to the long budget, once the creation meant to wedge has wedged its thread (the mark stays
/// until that creation returns).
fn long_budget(host: &Host) {
    host.set_creation_timeout(SETUP_BUDGET);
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
    let status = poll_until(&pending, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Waiting { running: true }));
    assert!(matches!(status, Status::Waiting { running: true }), "the held creation started");
    (release, pending)
}

/// Submits a creation of plug-in `id` (a module of its own, so it goes to the current thread) and
/// waits until it is made. Its thread. While the current thread is held by a slow creation, the
/// slow-load handover moves it to a fresh thread, which becomes current. Once the current thread
/// is free it proves, by making this one, that it has nothing submitted before it still queued.
fn made_now(host: &Host, id: &str) -> ThreadId {
    let other = seen();
    let pending = host.submit_for(id, creation(&other, None));
    assert!(
        matches!(poll_until(&pending, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())),
        "the plug-in loads"
    );
    thread(&other).unwrap()
}

/// [`made_now`] while the current thread is held: the handover makes another thread current.
fn handed_over(host: &Host, id: &str) -> ThreadId {
    made_now(host, id)
}

/// Review M1 of the module-thread fix: the first creation of a module hangs on a thread that the
/// slow-load handover made non-current, and a second creation of the module waits behind it there.
/// When the first passes the creation budget its thread is wedged, and the queued creation must not
/// be stranded on it: it moves to the current thread (ADR 0018 section 5, "creations that had not
/// started move to it"), which takes the module over and makes it.
#[test]
fn a_creation_queued_behind_its_modules_hung_first_moves_when_that_thread_wedges() {
    let host = slow_host();
    let first_seen = seen();
    let (release_first, first) = held(&host, "clap:test.hung", &first_seen);
    let second_seen = seen();
    let second = host.submit_for("clap:test.hung", creation(&second_seen, None));
    let current = handed_over(&host, "clap:test.unrelated");
    let hung = thread(&first_seen).unwrap();
    assert_ne!(current, hung, "the handover made another thread current");
    assert_eq!(made_now(&host, "clap:test.after"), current);
    assert!(thread(&second_seen).is_none(), "the second creation waits behind the first on the module's thread while it is slow");
    wedge_running_creations(&host);
    let status = poll_until(&second, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_)));
    assert!(matches!(status, Status::Ready(())), "the creation queued on the wedged module thread was stranded: {status:?}");
    assert_eq!(thread(&second_seen), Some(current), "made on the current thread, which took the module over");
    let first_status = poll_until(&first, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Stuck));
    assert!(matches!(first_status, Status::Stuck), "the hung creation reads not responding");
    assert_eq!(host.wedged(), 1);
    long_budget(&host);
    drop(release_first);
    assert!(
        matches!(poll_until(&first, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())),
        "a late creation is adopted"
    );
    assert!(host.shutdown(transit_rt::testing::stall::bound()));
}

/// Review M1, the Give up variant and the "unrelated slow load" root: a module was made on a thread
/// that then holds an unrelated creation; the handover makes another thread current; a new
/// creation of the module is queued on its (slow, still responsive) thread. That thread wedges and
/// the user gives up on it: the queued creation is made on the current thread (the check that
/// marks the thread moves it; Give up only quarantines), never quarantined with the given-up
/// thread, and the given-up creation's late result is not delivered.
#[test]
fn a_creation_queued_on_a_thread_given_up_on_is_made_on_the_current_thread() {
    let host = slow_host();
    let made = seen();
    let early = host.submit_for("clap:test.given.module", creation(&made, None));
    assert!(matches!(poll_until(&early, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    let slow_seen = seen();
    let (release_slow, slow) = held(&host, "clap:test.given.slow", &slow_seen);
    let module_thread = thread(&made).unwrap();
    assert_eq!(thread(&slow_seen), Some(module_thread));
    let current = handed_over(&host, "clap:test.given.unrelated");
    let queued_seen = seen();
    let queued = host.submit_for("clap:test.given.module", creation(&queued_seen, None));
    assert_eq!(made_now(&host, "clap:test.given.after"), current);
    assert!(thread(&queued_seen).is_none(), "the creation of the module waits on the module's thread, behind the slow one");
    assert_eq!(host.wedged(), 0, "queued on the module's thread while it was slow, not wedged");
    wedge_running_creations(&host);
    let _ = poll_until(&slow, transit_rt::testing::stall::bound(), |_| !host.stuck().is_empty());
    long_budget(&host);
    assert_eq!(host.wedged(), 1, "the unrelated creation wedges its thread");
    let gave = host.give_up();
    assert_eq!(gave.plugins.len(), 1, "{gave:?}");
    let status = poll_until(&queued, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_)));
    assert!(matches!(status, Status::Ready(())), "the creation queued on the thread given up on was stranded: {status:?}");
    assert_eq!(thread(&queued_seen), Some(current), "made on the current thread");
    drop(release_slow);
    assert!(slow.wait(Duration::from_secs(5)).is_none(), "the given-up creation's late result is not delivered");
    assert!(host.shutdown(transit_rt::testing::stall::bound()));
}

/// Review M1, the parameter-table read (`engine` `hosted_info`): a read of a module's description
/// queued on the module's thread behind an unrelated creation that wedges it is answered by the
/// current thread, not left waiting (it would keep the plug-in "still loading" for every command
/// that needs its description).
#[test]
fn a_parameter_table_read_queued_on_a_thread_that_wedges_is_answered() {
    let host = slow_host();
    let made = seen();
    let early = host.submit_for("clap:test.read.module", creation(&made, None));
    assert!(matches!(poll_until(&early, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    let slow_seen = seen();
    let (release_slow, slow) = held(&host, "clap:test.read.slow", &slow_seen);
    let current = handed_over(&host, "clap:test.read.unrelated");
    let read_seen = seen();
    let read = host.submit_for("clap:test.read.module", answer(&read_seen, None, 42_u32));
    assert_eq!(made_now(&host, "clap:test.read.after"), current);
    assert!(thread(&read_seen).is_none(), "the read waits on the module's thread, behind the slow creation");
    wedge_running_creations(&host);
    let status = poll_until(&read, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_)));
    assert!(matches!(status, Status::Ready(42)), "the read queued on the wedged thread was stranded: {status:?}");
    assert_eq!(thread(&read_seen), Some(current));
    assert!(matches!(poll_until(&slow, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Stuck)), Status::Stuck));
    long_budget(&host);
    drop(release_slow);
    assert!(matches!(poll_until(&slow, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    assert!(host.shutdown(transit_rt::testing::stall::bound()));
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
    assert!(matches!(poll_until(&one, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    assert!(matches!(poll_until(&two, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    assert_eq!(thread(&two_seen), thread(&one_seen), "both plug-ins of the binary were made on one thread");
    assert!(host.shutdown(transit_rt::testing::stall::bound()));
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
    assert!(matches!(poll_until(&b, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    drop(release_a);
    assert!(matches!(poll_until(&a, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    let (thread_a, thread_b) = (thread(&a_seen).unwrap(), thread(&b_seen).unwrap());
    assert_ne!(thread_a, thread_b, "bound apart before the scan");
    let binary = std::path::Path::new("plug-ins/test-shared-two.clap");
    transit_clap_host::remember_listing("clap:test.converge.a", binary);
    transit_clap_host::remember_listing("clap:test.converge.b", binary);
    let again_a = seen();
    let a2 = host.submit_for("clap:test.converge.a", creation(&again_a, None));
    assert!(matches!(poll_until(&a2, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    let again_b = seen();
    let b2 = host.submit_for("clap:test.converge.b", creation(&again_b, None));
    assert!(matches!(poll_until(&b2, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    assert_eq!(thread(&again_a), Some(thread_a));
    assert_eq!(thread(&again_b), Some(thread_a), "the second plug-in of the binary is made on the binary's thread");
    assert!(host.shutdown(transit_rt::testing::stall::bound()));
}

/// A creation of plug-in `id` that records its thread and adopts a fake instance, which the
/// caller keeps alive.
fn live_instance(host: &Host, id: &str, log: &Arc<Log>) -> (ThreadId, Box<dyn transit_dsp::Plugin>) {
    let made = seen();
    let (l, m) = (Arc::clone(log), Arc::clone(&made));
    let pending = host.submit_for(id, move |ctx| {
        *m.lock().unwrap() = Some(std::thread::current().id());
        ctx.adopt(Fake::make(&l, Duration::ZERO, Duration::ZERO))
    });
    let Status::Ready(plugin) = poll_until(&pending, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))) else {
        panic!("the plug-in is made")
    };
    (thread(&made).unwrap(), plugin)
}

/// Holds the current thread with a slow creation of an unrelated plug-in until the handover makes
/// another thread current, then lets it finish. The new current thread.
fn move_current_off(host: &Host, slow_id: &str, unrelated_id: &str) -> ThreadId {
    let slow_seen = seen();
    let (release_slow, slow) = held(host, slow_id, &slow_seen);
    let current = handed_over(host, unrelated_id);
    assert_ne!(Some(current), thread(&slow_seen), "the handover made another thread current");
    drop(release_slow);
    assert!(matches!(poll_until(&slow, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    current
}

/// Review of the module-thread fix (sibling first): plug-in X of a binary with two plug-ins was made
/// before any scan listed the binary, so it is bound by its id; its instance lives on. After the
/// scan names the binary, its sibling Y, never made before, is created while X's thread is not
/// current. Y must not bind the binary to the current thread: the next X would follow the binary
/// there and X would have instances on two threads. The unbound binary takes X's thread.
#[test]
fn a_sibling_first_made_after_the_scan_joins_its_binarys_plug_in_made_before() {
    let host = slow_host();
    let log = Arc::new(Log::default());
    let (x_thread, x_instance) = live_instance(&host, "clap:test.sibling.x", &log);
    let current = move_current_off(&host, "clap:test.sibling.slow", "clap:test.sibling.unrelated");
    assert_ne!(current, x_thread);
    let binary = std::path::Path::new("plug-ins/test-sibling.clap");
    transit_clap_host::remember_listing("clap:test.sibling.x", binary);
    transit_clap_host::remember_listing("clap:test.sibling.y", binary);
    let y_seen = seen();
    let y = host.submit_for("clap:test.sibling.y", creation(&y_seen, None));
    assert!(matches!(poll_until(&y, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    assert_eq!(thread(&y_seen), Some(x_thread), "the sibling was made on another thread than its binary's live plug-in");
    let x_again = seen();
    let x2 = host.submit_for("clap:test.sibling.x", creation(&x_again, None));
    assert!(matches!(poll_until(&x2, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    assert_eq!(thread(&x_again), Some(x_thread), "the plug-in has instances on two threads");
    drop(x_instance);
    assert!(host.shutdown(transit_rt::testing::stall::bound()));
}

/// Review of the module-thread fix: a plug-in made before the scan named its binary is bound by
/// its id to its thread, where its instance lives on; a sibling bound the binary to another
/// thread. When the binary's thread stops responding, a new creation of the plug-in goes to its own
/// thread, which responds, not to the current thread: the module is moved off a thread only when
/// none of its threads responds.
#[test]
fn a_plug_in_stays_on_its_own_thread_when_its_binarys_thread_stops_responding() {
    let host = slow_host();
    let log = Arc::new(Log::default());
    let (x_thread, x_instance) = live_instance(&host, "clap:test.split.x", &log);
    // Y, not listed yet either, is queued behind a slow creation on X's thread and moves on with
    // the handover: bound by its id to the fresh thread.
    let slow_seen = seen();
    let (release_slow, slow) = held(&host, "clap:test.split.slow", &slow_seen);
    let (y_thread, y_instance) = live_instance(&host, "clap:test.split.y", &log);
    assert_ne!(y_thread, x_thread);
    drop(release_slow);
    assert!(matches!(poll_until(&slow, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    let binary = std::path::Path::new("plug-ins/test-split.clap");
    transit_clap_host::remember_listing("clap:test.split.x", binary);
    transit_clap_host::remember_listing("clap:test.split.y", binary);
    // A creation of Y binds the binary to Y's thread, and hangs there until that thread wedges.
    let hung_seen = seen();
    let (release_hung, hung) = held(&host, "clap:test.split.y", &hung_seen);
    assert_eq!(thread(&hung_seen), Some(y_thread));
    wedge_running_creations(&host);
    let _ = poll_until(&hung, transit_rt::testing::stall::bound(), |_| !host.stuck().is_empty());
    long_budget(&host);
    assert_eq!(host.wedged(), 1, "the binary's thread does not respond");
    let x_again = seen();
    let x2 = host.submit_for("clap:test.split.x", creation(&x_again, None));
    assert!(matches!(poll_until(&x2, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    assert_eq!(thread(&x_again), Some(x_thread), "the plug-in was moved off its own thread, which responds");
    drop(release_hung);
    assert!(matches!(poll_until(&hung, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    drop((x_instance, y_instance));
    assert!(host.shutdown(transit_rt::testing::stall::bound()));
}

/// Review of the module-thread fix (the unconditional failure mark): a creation of a module is
/// routed to the module's thread, which is not current. Before it is sent there, that thread wedges,
/// the check moves the creation to the current thread, which starts it, and the user gives up on
/// the module's thread, so the send fails. The slot must not read failed: the creation is running.
/// (The current thread is held in a modal dialog meanwhile, whose budget the test leaves long, so
/// the check that wedges the module's thread cannot catch the current one; it starts the moved
/// creation once the dialog closes.)
#[test]
fn a_creation_moved_and_started_before_its_own_send_fails_does_not_read_failed() {
    let host = slow_host();
    let made = seen();
    let early = host.submit_for("clap:test.send.module", creation(&made, None));
    assert!(matches!(poll_until(&early, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    let slow_seen = seen();
    let (release_slow, slow) = held(&host, "clap:test.send.slow", &slow_seen);
    assert_eq!(thread(&slow_seen), thread(&made));
    let current = handed_over(&host, "clap:test.send.unrelated");
    let (in_dialog_tx, in_dialog) = mpsc::channel::<()>();
    let (close_dialog, dialog_gate) = mpsc::channel::<()>();
    let dialog = host.submit(move |ctx| {
        transit_plugin_host::act_as_modal_dialog(ctx);
        let _ = in_dialog_tx.send(());
        let _ = dialog_gate.recv();
    });
    // timing: stall-bound the limit only ends a wait for the dialog that never opens
    in_dialog.recv_timeout(transit_rt::testing::stall::bound()).expect("the current thread holds a modal dialog");
    let (started_tx, started) = mpsc::channel::<()>();
    let (release_moved, moved_gate) = mpsc::channel::<()>();
    let h = host.clone();
    transit_plugin_host::before_creation_send(Box::new(move || {
        wedge_running_creations(&h);
        h.check();
        long_budget(&h);
        assert_eq!(h.wedged(), 1, "only the module's thread is wedged");
        assert_eq!(h.give_up().plugins.len(), 1, "the module's thread is given up on");
        drop(close_dialog);
        // timing: stall-bound the limit only ends a wait for the moved creation that never starts
        started.recv_timeout(transit_rt::testing::stall::bound()).expect("the moved creation started on the current thread");
    }));
    let moved_seen = seen();
    let moved = host.submit_for("clap:test.send.module", {
        let seen = Arc::clone(&moved_seen);
        move |_| {
            *seen.lock().unwrap() = Some(std::thread::current().id());
            let _ = started_tx.send(());
            let _ = moved_gate.recv();
        }
    });
    let status = moved.poll();
    assert!(matches!(status, Status::Waiting { running: true }), "a creation running on the current thread reads {status:?}");
    assert_eq!(thread(&moved_seen), Some(current));
    drop(release_moved);
    assert!(matches!(poll_until(&moved, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    assert!(matches!(poll_until(&dialog, transit_rt::testing::stall::bound(), |s| matches!(s, Status::Ready(_))), Status::Ready(())));
    drop(release_slow);
    assert!(slow.wait(Duration::from_secs(5)).is_none(), "the given-up creation's late result is not delivered");
    assert!(host.shutdown(transit_rt::testing::stall::bound()));
}
