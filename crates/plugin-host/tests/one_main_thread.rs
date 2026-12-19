//! ADR 0018 amendment 2026-12-09, section F.1 (installment G.3): one plug-in main thread per
//! process, never replaced. No takeover, no slow-load handover, no rehome and no module routing: a
//! slow or hung call holds every plug-in's work behind it on the one thread, and when it returns the
//! queue runs there in order. Tests H.9 and H.10. Fake plug-ins are held by handshakes (E49); the
//! budgets are the host's seams, never an assertion on time.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Fake, Hold, Log};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use transit_plugin_host::{Config, Host, Pending, Status, call};
use transit_rt::testing::stall;

/// A creation of a fake plug-in named `name` (the session id the busy label shows) that notes its
/// name in `order` when it runs, after `hold` (if any) lets it go.
fn creation(
    host: &Host,
    name: &'static str,
    log: &Arc<Log>,
    order: &Arc<Mutex<Vec<&'static str>>>,
    hold: Option<Arc<Hold>>,
) -> Pending<Box<dyn transit_dsp::Plugin>> {
    let (log, order) = (Arc::clone(log), Arc::clone(order));
    host.submit(move |ctx| {
        ctx.name_job(name);
        if let Some(h) = hold {
            h.wait();
        }
        order.lock().unwrap().push(name);
        ctx.adopt(Fake::make(&log, Duration::ZERO, Duration::ZERO))
    })
}

/// Polls `pending` (one frame each, with the watchdog's check) until it is not waiting.
fn frames<T>(host: &Host, pending: &Pending<T>) -> Status<T> {
    let mut last = None;
    stall::until_every(Duration::from_millis(5), "the job finishing", || {
        host.check();
        let status = pending.poll();
        let done = !matches!(status, Status::Waiting { .. });
        last = Some(status);
        done
    });
    last.unwrap_or(Status::Failed)
}

/// The jobs the recorded loop ran before its first idle turn after at least `after` jobs (see
/// `stuck_windows.rs`): every job queued before that idle turn has run by then.
fn jobs_before_idle(steps: &Mutex<Vec<&'static str>>, after: usize) -> Option<usize> {
    let steps = steps.lock().unwrap();
    let mut jobs = 0;
    for (i, step) in steps.iter().enumerate() {
        match *step {
            "job" => jobs += 1,
            "dispatch" if jobs >= after && i > 0 && steps[i - 1] != "job" => return Some(jobs),
            _ => {}
        }
    }
    None
}

/// H.9: two unrelated plug-ins, the first held past the request timeout (here zero, so the old
/// slow-load handover fires at the first check): the second waits on the same thread, behind the
/// first, and no second host thread starts.
/// Base failure: the check hands the queued creation to a fresh thread (`host_threads() == 2`)
/// and it is made there while the first is held. Negative control: restore `take_over(.., true)` in
/// `Host::check` for a creation past the request timeout: `host_threads()` reads 2.
#[test]
fn a_second_plug_in_waits_on_the_same_thread_behind_a_slow_first_and_no_thread_starts() {
    let host = Host::new(Config { timeout: Duration::ZERO, creation_timeout: stall::bound(), inline: false, ..Config::default() });
    let order = Arc::new(Mutex::new(Vec::new()));
    let (slow_log, quick_log) = (Arc::new(Log::default()), Arc::new(Log::default()));
    let hold = Hold::new();
    let slow = creation(&host, "Slow Strings", &slow_log, &order, Some(Arc::clone(&hold)));
    stall::until("the first creation running", || hold.inside());
    let quick = creation(&host, "Quick Comp", &quick_log, &order, None);
    for _ in 0..20 {
        host.check();
        assert!(matches!(quick.poll(), Status::Waiting { running: false }), "the second waits, not started");
        assert!(matches!(slow.poll(), Status::Waiting { running: true }), "the first is slow, not stuck");
    }
    assert_eq!(host.host_threads(), 1, "no second host thread starts");
    assert_eq!(host.wedged(), 0, "a creation within its own budget wedges nothing");
    hold.release();
    let Status::Ready(first) = frames(&host, &slow) else { panic!("the first is delivered") };
    let Status::Ready(second) = frames(&host, &quick) else { panic!("the second is made once the first returns") };
    assert_eq!(*order.lock().unwrap(), ["Slow Strings", "Quick Comp"], "in order, on the one thread");
    assert_eq!(quick_log.thread_of("create"), slow_log.thread_of("create"), "the same thread made both");
    assert_eq!(host.host_threads(), 1);
    drop((first, second));
    assert!(host.shutdown(stall::bound()));
}

/// H.10: the one thread held past the creation budget. No thread starts; the creations queued
/// behind it stay queued (not started, not failed); the stuck call names the plug-in; Hide windows
/// sends no job; once the call returns, the queue runs there in order.
/// The request timeout is zero, so the held creation is also past it from the start: the slow-load
/// handover (#82) would move the queue at once, as the takeover at the wedge would later.
/// Base failure: the wedge starts a fresh thread that takes the queued creations and makes them
/// while the first is held. Negative controls: restore `take_over(.., false)` for a wedged current
/// thread in `Host::check` (`host_threads()` reads 2 and the queued creations run first), or the
/// slow-load handover at the request timeout (`take_over(.., true)`): the queued creations run on
/// the fresh thread ("every call on the one thread" fails).
#[test]
fn the_one_thread_held_past_the_creation_budget_keeps_its_queue_and_runs_it_in_order_when_it_returns() {
    let host = Host::new(Config { timeout: Duration::ZERO, creation_timeout: stall::bound(), inline: false, ..Config::default() });
    let order = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::new(Log::default());
    let hold = Hold::new();
    let (tell, told) = std::sync::mpsc::channel();
    let held = {
        let (log, order, hold) = (Arc::clone(&log), Arc::clone(&order), Arc::clone(&hold));
        host.submit(move |ctx| {
            ctx.name_job("Slow Strings");
            let _ = tell.send(std::thread::current().id());
            hold.wait();
            order.lock().unwrap().push("Slow Strings");
            ctx.adopt(Fake::make(&log, Duration::ZERO, Duration::ZERO))
        })
    };
    // Recorded from inside the held creation on: its own job step and the queued ones count.
    let thread = told.recv_timeout(stall::bound()).unwrap();
    let steps = transit_plugin_host::record_loop_steps(thread);
    stall::until("the held creation running", || hold.inside());
    let first = creation(&host, "First Queued", &log, &order, None);
    let second = creation(&host, "Second Queued", &log, &order, None);
    // Past its budget: the seam cuts it to zero until the held creation reads stuck.
    host.set_creation_timeout(Duration::ZERO);
    let status = frames(&host, &held);
    host.set_creation_timeout(stall::bound());
    assert!(matches!(status, Status::Stuck), "the held creation reads stuck");
    assert_eq!(host.wedged(), 1);
    assert_eq!(host.host_threads(), 1, "no thread starts");
    for queued in [&first, &second] {
        assert!(matches!(queued.poll(), Status::Waiting { running: false }), "the queued creations stay queued");
    }
    let stuck = host.stuck();
    assert_eq!(stuck.iter().map(|s| (&*s.plugin, s.call)).collect::<Vec<_>>(), [("Slow Strings", call::CREATING)], "{stuck:?}");
    let hidden = host.hide_stuck_windows();
    assert_eq!(hidden.plugins.iter().map(|p| &**p).collect::<Vec<_>>(), ["Slow Strings"]);
    assert!(order.lock().unwrap().is_empty(), "nothing ran while it was held");
    // The call returns: the queue runs on the same thread, in order, and nothing else was sent.
    hold.release();
    let made: Vec<_> = [&held, &first, &second].into_iter().map(|p| frames(&host, p)).collect();
    assert!(made.iter().all(|s| matches!(s, Status::Ready(_))), "every creation is delivered");
    assert_eq!(*order.lock().unwrap(), ["Slow Strings", "First Queued", "Second Queued"]);
    assert!(log.calls.lock().unwrap().iter().all(|(_, t)| *t == thread), "every call on the one thread");
    stall::until("the thread going idle after its queue", || jobs_before_idle(&steps, 3).is_some());
    assert_eq!(jobs_before_idle(&steps, 3), Some(3), "the three creations: Hide windows sent no job");
    assert_eq!(host.host_threads(), 1);
    // A zero request timeout can mark a tick for the moment it runs: wait for the thread idle.
    stall::until("the thread answering again", || {
        host.check();
        host.wedged() == 0
    });
    drop(made);
    assert!(host.shutdown(stall::bound()));
}
