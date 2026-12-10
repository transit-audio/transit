//! ADR 0018, amendment 2026-12-09, installment G.1 (crates part): offline instances on the plug-in
//! main thread, the loop order of section F.1 and the inline main-thread queue of section F.2.
//!
//! - H.1 (crates part): an offline instance is created, restored, prepared, serviced and destroyed
//!   on its main thread; only `process` runs on the render's thread.
//! - H.8: a render's result stands when its instance's destruction then hangs; the stuck call names
//!   the plug-in and "being destroyed".
//! - H.13: on an inline host (macOS's mode, run on every platform here), a creation, an offline
//!   service and a drop submitted on another thread run on the thread that drains the main-thread
//!   queue, never on the submitting thread.
//! - H.14: between consecutive queued jobs the loop dispatches window messages, ticks and runs a
//!   waiting offline servicing entry; a render that keeps asking for entries does not hold jobs
//!   back.
//!
//! A fake plug-in records the thread of every call. Waits are handshakes (channels, the loop-step
//! recorder, polls to the end), bounded by a stall limit, never measured.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use std::time::{Duration, Instant};
use transit_dsp::{Category, OfflineService, OfflineServiced, Plugin, PluginInfo};
use transit_plugin_host::{Config, Host, OfflineInstance, RenderId, Status, StuckCall, call};

const STALL: Duration = Duration::from_secs(30);

static INFO: PluginInfo = PluginInfo {
    id: "clap:test.offline-fake",
    name: "Offline Fake",
    short_name: "Offline",
    category: Category::Other,
    params: &[],
    is_instrument: false,
    audiosuite: false,
    pages: &[],
};

/// What the fake did, on which thread, and whether a host call was on that thread's stack.
#[derive(Default)]
struct Log {
    calls: Mutex<Vec<(&'static str, ThreadId, bool)>>,
    /// The plug-in asked for main-thread work (set inside `process` with `ask`).
    pending: AtomicBool,
    /// The next `process` asks for main-thread work.
    ask: AtomicBool,
    /// The destructor waits on this until its sender is dropped.
    destroy_gate: Mutex<Option<mpsc::Receiver<()>>>,
}

impl Log {
    fn note(&self, call: &'static str) {
        self.calls.lock().unwrap().push((call, std::thread::current().id(), transit_dsp::host_call::active()));
    }
    fn threads(&self, call: &str) -> Vec<ThreadId> {
        self.calls.lock().unwrap().iter().filter(|(c, _, _)| *c == call).map(|(_, t, _)| *t).collect()
    }
    fn in_host_call(&self, call: &str) -> Vec<bool> {
        self.calls.lock().unwrap().iter().filter(|(c, _, _)| *c == call).map(|(_, _, h)| *h).collect()
    }
}

struct Fake {
    log: Arc<Log>,
}

impl Fake {
    fn make(log: &Arc<Log>) -> Box<dyn Plugin> {
        log.note("create");
        Box::new(Fake { log: Arc::clone(log) })
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let gate = self.log.destroy_gate.lock().unwrap().take();
        if let Some(rx) = gate {
            let _ = rx.recv();
        }
        self.log.note("destroy");
    }
}

impl Plugin for Fake {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {
        self.log.note("prepare");
    }
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.log.note("process");
        if self.log.ask.swap(false, Ordering::SeqCst) {
            self.log.pending.store(true, Ordering::SeqCst);
        }
        for c in io.iter_mut() {
            for x in c.iter_mut().take(frames) {
                *x *= 0.5;
            }
        }
    }
    fn load_state(&mut self, _: &[u8]) -> bool {
        self.log.note("restore");
        true
    }
    fn offline_service(&mut self) -> Option<Box<dyn OfflineService>> {
        self.log.note("offline_adopt");
        Some(Box::new(Service(Arc::clone(&self.log))))
    }
    fn main_thread_requests_pending(&self) -> bool {
        self.log.pending.load(Ordering::SeqCst)
    }
}

struct Service(Arc<Log>);

impl OfflineService for Service {
    fn service(&mut self) -> OfflineServiced {
        self.0.note("service");
        self.0.pending.store(false, Ordering::SeqCst);
        OfflineServiced::Done
    }
}

fn threaded(timeout: Duration) -> Host {
    Host::new(Config { timeout, creation_timeout: STALL, inline: false, tick: Duration::ZERO, ..Config::default() })
}

/// An offline fake made, restored and prepared in one job, as a render's creation job does.
fn make_offline(host: &Host, log: &Arc<Log>) -> transit_plugin_host::Pending<(Box<dyn Plugin>, OfflineInstance)> {
    let l = Arc::clone(log);
    host.submit(move |ctx| {
        let mut p = Fake::make(&l);
        assert!(p.load_state(b"stored"));
        p.prepare(48_000.0, 64, 2);
        let (p, inst) = ctx.adopt_offline(p);
        (p, inst.expect("adopted offline"))
    })
}

// timing: stall-bound a job on the real host thread (or the draining thread) under test; STALL (30 s) guard
fn ready<T>(pending: &transit_plugin_host::Pending<T>) -> T {
    let deadline = Instant::now() + STALL;
    loop {
        match pending.poll() {
            Status::Ready(v) => return v,
            Status::Waiting { .. } if Instant::now() < deadline => std::thread::yield_now(),
            _ => panic!("the job did not finish"),
        }
    }
}

// timing: stall-bound an offline servicing entry on the real host thread under test; STALL (30 s) guard
fn serviced(host: &Host, render: RenderId, insts: &[OfflineInstance]) -> Vec<OfflineServiced> {
    let mut s = host.service_offline(render, insts);
    let deadline = Instant::now() + STALL;
    loop {
        match s.poll() {
            Status::Ready(v) => return v,
            Status::Waiting { .. } if Instant::now() < deadline => std::thread::yield_now(),
            other => panic!("the offline service did not finish: {other:?}"),
        }
    }
}

fn block(p: &mut Box<dyn Plugin>) -> Vec<f32> {
    let mut io = vec![vec![1.0f32; 64]; 2];
    p.process(&mut io, 64);
    io.swap_remove(0)
}

/// H.1, crates part: creation, restore, prepare, offline service and destruction on the host
/// thread; process on the render's thread; the service outside any host call; no editor.
#[test]
fn an_offline_instance_lives_on_its_main_thread_and_processes_on_the_render_thread() {
    let host = threaded(Duration::from_secs(10));
    let log = Arc::new(Log::default());
    let (mut plugin, inst) = ready(&make_offline(&host, &log));
    let main = log.threads("create")[0];
    let render = std::thread::current().id();
    assert_ne!(main, render);
    // No editor (a tick's editor idle would service it), and the service stays on its thread.
    assert!(plugin.editor().is_none(), "no editor for an offline instance");
    assert!(plugin.offline_service().is_none(), "the service is not handed out again");
    let id = RenderId::new();
    log.ask.store(true, Ordering::SeqCst);
    let _ = block(&mut plugin);
    assert!(plugin.main_thread_requests_pending(), "the forwarder reports the plug-in's request");
    assert_eq!(serviced(&host, id, std::slice::from_ref(&inst)), vec![OfflineServiced::Done]);
    assert!(!plugin.main_thread_requests_pending());
    let _ = block(&mut plugin);
    drop(plugin);
    drop(inst);
    // A job behind the destruction: once it ran, the destruction ran.
    host.submit(|_| ()).wait(STALL).unwrap();
    for call in ["create", "restore", "prepare", "offline_adopt", "service", "destroy"] {
        assert_eq!(log.threads(call), vec![main], "{call} on the main thread");
    }
    assert_eq!(log.threads("process"), vec![render, render], "process on the render's thread");
    assert_eq!(log.in_host_call("service"), vec![false], "the entry runs outside the host-call scope");
    assert!(host.shutdown(STALL));
}

/// The servicing is split by the thread that made each instance and comes back in the order the
/// instances were given (judge's caution for G.2): two hosts stand in for two host threads.
#[test]
fn a_service_of_instances_from_two_threads_answers_each_on_its_own_thread() {
    let (a, b) = (threaded(Duration::from_secs(10)), threaded(Duration::from_secs(10)));
    let (la, lb) = (Arc::new(Log::default()), Arc::new(Log::default()));
    let (pa, ia) = ready(&make_offline(&a, &la));
    let (pb, ib) = ready(&make_offline(&b, &lb));
    assert_eq!(serviced(&a, RenderId::new(), &[ib.clone(), ia.clone()]), vec![OfflineServiced::Done, OfflineServiced::Done]);
    assert_eq!(la.threads("service"), la.threads("create"));
    assert_eq!(lb.threads("service"), lb.threads("create"));
    assert_ne!(la.threads("create"), lb.threads("create"));
    drop((pa, pb, ia, ib));
    a.submit(|_| ()).wait(STALL).unwrap();
    b.submit(|_| ()).wait(STALL).unwrap();
    assert_eq!(la.threads("destroy"), la.threads("create"), "each instance is destroyed by its own thread");
    assert_eq!(lb.threads("destroy"), lb.threads("create"));
    assert!(a.shutdown(STALL) && b.shutdown(STALL));
}

/// Runs the watchdog until `done` holds of what it reports (a stall bound; the hung call is held
/// by a channel the test releases).
fn watch(host: &Host, done: impl Fn(&[StuckCall]) -> bool) -> Vec<StuckCall> {
    let deadline = Instant::now() + Duration::from_secs(5);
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

/// H.8 (crates part): the render finished and delivered its result; then the destruction of its
/// instance hangs past the budget. The result stands, the render's thread did not wait for the
/// destruction, and the stuck call names the plug-in and "being destroyed".
#[test]
fn a_hung_destruction_does_not_revoke_a_finished_render() {
    let host = threaded(Duration::from_millis(200));
    let log = Arc::new(Log::default());
    let (mut plugin, inst) = ready(&make_offline(&host, &log));
    let result = block(&mut plugin);
    let (release, gate) = mpsc::channel::<()>();
    *log.destroy_gate.lock().unwrap() = Some(gate);
    drop(plugin);
    drop(inst);
    assert!(log.threads("destroy").is_empty(), "the drop returned without waiting for the destruction");
    let stuck = watch(&host, |s| !s.is_empty());
    let [s] = stuck.as_slice() else { panic!("one stuck call: {stuck:?}") };
    assert_eq!((&*s.plugin, s.call), ("Offline Fake", call::DESTROY), "{s:?}");
    assert!(s.line().contains("Offline Fake stuck in being destroyed"), "{}", s.line());
    assert!(result.iter().all(|&x| (x - 0.5).abs() < 1e-6), "the delivered result stands");
    drop(release);
    let after = watch(&host, <[StuckCall]>::is_empty);
    assert!(after.is_empty(), "{after:?}");
    assert!(host.shutdown(STALL));
}

/// H.13: on an inline host, the thread that adopted the main-thread role (the UI thread) is the
/// plug-in main thread. A creation, an offline service and a drop submitted on another thread are
/// queued and run there, never on the submitting thread.
#[test]
fn an_inline_host_runs_other_threads_jobs_drops_and_services_on_the_draining_thread() {
    let host = Host::new(Config { inline: true, ..Config::default() });
    assert!(host.is_inline());
    let (claimed_tx, claimed) = mpsc::channel::<ThreadId>();
    let stop = Arc::new(AtomicBool::new(false));
    let (h, s) = (host.clone(), Arc::clone(&stop));
    // The "UI thread": drains every "frame" until told to stop.
    let ui = std::thread::spawn(move || {
        assert!(h.adopt_main_thread(), "the first to adopt it is the plug-in main thread");
        claimed_tx.send(std::thread::current().id()).unwrap();
        while !s.load(Ordering::SeqCst) {
            let _ = h.run_main_thread_jobs();
            std::thread::yield_now();
        }
    });
    let ui_thread = claimed.recv_timeout(STALL).unwrap();
    let me = std::thread::current().id();
    assert!(!host.adopt_main_thread(), "designated once");
    assert_eq!(host.run_main_thread_jobs(), 0, "another thread runs nothing once the main thread is set");
    let log = Arc::new(Log::default());
    let (mut plugin, inst) = ready(&make_offline(&host, &log));
    log.ask.store(true, Ordering::SeqCst);
    let _ = block(&mut plugin);
    assert_eq!(serviced(&host, RenderId::new(), std::slice::from_ref(&inst)), vec![OfflineServiced::Done]);
    drop(plugin);
    drop(inst);
    ready(&host.submit(|_| ()));
    stop.store(true, Ordering::SeqCst);
    ui.join().unwrap();
    for call in ["create", "restore", "prepare", "service", "destroy"] {
        assert_eq!(log.threads(call), vec![ui_thread], "{call} on the draining thread");
    }
    assert_eq!(log.threads("process"), vec![me], "process on the render's thread");
    assert_eq!(log.in_host_call("create"), vec![true], "a queued job runs inside the host-call scope");
    assert_eq!(log.in_host_call("service"), vec![false], "an offline service runs outside it");
}

/// The loop's steps, recorded on the host thread.
fn recorder(host: &Host) -> Arc<Mutex<Vec<&'static str>>> {
    let thread = host.submit(|_| std::thread::current().id()).wait(STALL).unwrap();
    transit_plugin_host::record_loop_steps(thread)
}

/// Holds the host thread in a job until the returned sender is dropped; returns once it runs.
fn hold(host: &Host) -> (mpsc::Sender<()>, transit_plugin_host::Pending<()>) {
    let (release, gate) = mpsc::channel::<()>();
    let (started_tx, started) = mpsc::channel::<()>();
    let held = host.submit(move |_| {
        started_tx.send(()).unwrap();
        let _ = gate.recv();
    });
    started.recv_timeout(STALL).unwrap();
    (release, held)
}

/// The recording once it holds `n` jobs: a job's step is recorded after its result is delivered,
/// so the last one can still be on its way when the test has every result.
// timing: stall-bound the real host thread records its last step; STALL (30 s) guard
fn steps_with_jobs(steps: &Mutex<Vec<&'static str>>, n: usize) -> Vec<&'static str> {
    let deadline = Instant::now() + STALL;
    loop {
        let now = steps.lock().unwrap().clone();
        if now.iter().filter(|s| **s == "job").count() >= n {
            return now;
        }
        assert!(Instant::now() < deadline, "the host thread recorded {now:?}");
        std::thread::yield_now();
    }
}

/// The steps between the `n`-th and the `n+1`-th job, from a recording.
fn between_jobs(steps: &[&'static str], n: usize) -> Vec<&'static str> {
    let jobs: Vec<usize> = steps.iter().enumerate().filter(|(_, s)| **s == "job").map(|(i, _)| i).collect();
    steps[jobs[n] + 1..jobs[n + 1]].to_vec()
}

/// H.14: with a stream of jobs queued behind a held one, every pair of consecutive jobs has a
/// window-message pass and a tick between them, and an offline servicing entry queued behind
/// them runs before the next job, not after the stream.
#[test]
fn queued_jobs_take_one_turn_each_and_let_messages_ticks_and_offline_entries_through() {
    let host = threaded(Duration::from_secs(10));
    let log = Arc::new(Log::default());
    let (_plugin, inst) = ready(&make_offline(&host, &log));
    let steps = recorder(&host);
    let (release, held) = hold(&host);
    let jobs: Vec<_> = (0..4).map(|_| host.submit(|_| ())).collect();
    let mut entry = host.service_offline(RenderId::new(), std::slice::from_ref(&inst));
    steps.lock().unwrap().clear();
    drop(release);
    ready(&held);
    for j in &jobs {
        ready(j);
    }
    let deadline = Instant::now() + STALL;
    while !matches!(entry.poll(), Status::Ready(_)) {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let steps = steps_with_jobs(&steps, 5);
    // The held job's own turn ends first; then each queued job takes one turn.
    let first = between_jobs(&steps, 0);
    assert!(first.contains(&"offline"), "the entry ran right after the held job, before the next job: {steps:?}");
    for n in 0..4 {
        let gap = between_jobs(&steps, n);
        assert!(gap.contains(&"dispatch"), "a window-message pass between jobs {n} and {}: {steps:?}", n + 1);
        assert!(gap.contains(&"tick"), "a tick between jobs {n} and {}: {steps:?}", n + 1);
    }
    assert!(host.shutdown(STALL));
}

/// H.14: a render's entries do not hold queued jobs back. With three entries of one render and
/// three jobs queued behind a held job, the loop runs one entry of that render per turn, each
/// before that turn's job: entry, job, entry, job, entry, job.
#[test]
fn a_render_with_entries_waiting_gets_one_per_turn_and_jobs_run_between() {
    let host = threaded(Duration::from_secs(10));
    let log = Arc::new(Log::default());
    let (_plugin, inst) = ready(&make_offline(&host, &log));
    let steps = recorder(&host);
    let (release, held) = hold(&host);
    let render = RenderId::new();
    let mut entries: Vec<_> = (0..3).map(|_| host.service_offline(render, std::slice::from_ref(&inst))).collect();
    let jobs: Vec<_> = (0..3).map(|_| host.submit(|_| ())).collect();
    steps.lock().unwrap().clear();
    drop(release);
    ready(&held);
    for j in &jobs {
        ready(j);
    }
    for e in &mut entries {
        let deadline = Instant::now() + STALL;
        while !matches!(e.poll(), Status::Ready(_)) {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    }
    let steps = steps_with_jobs(&steps, 4);
    let order: Vec<&str> = steps.iter().copied().filter(|s| *s == "job" || *s == "offline").collect();
    assert_eq!(order, ["job", "offline", "job", "offline", "job", "offline", "job"], "one entry of the render per turn, a job after each: {steps:?}");
    assert!(host.shutdown(STALL));
}

/// With no plug-in main thread designated, a submission runs on the thread that holds the queue
/// at that moment: thread A runs a job; thread B's job, submitted meanwhile, stays queued and
/// runs on A when A's job returns, not on B (the main_thread module docs).
#[test]
fn an_undesignated_inline_host_runs_a_job_queued_while_another_thread_runs_one_on_that_thread() {
    let host = Host::new(Config { inline: true, ..Config::default() });
    let (release, gate) = mpsc::channel::<()>();
    let (started_tx, started) = mpsc::channel::<ThreadId>();
    let h = host.clone();
    let a = std::thread::spawn(move || {
        let held = h.submit(move |_| {
            started_tx.send(std::thread::current().id()).unwrap();
            let _ = gate.recv();
        });
        assert!(matches!(held.poll(), Status::Ready(())), "A ran its own job at once");
    });
    let a_thread = started.recv_timeout(STALL).unwrap();
    let b_job = host.submit(|_| std::thread::current().id());
    assert!(matches!(b_job.poll(), Status::Waiting { running: false }), "queued while A holds the queue");
    drop(release);
    a.join().unwrap();
    let Status::Ready(ran_on) = b_job.poll() else { panic!("A ran the queued job before it let go") };
    assert_eq!(ran_on, a_thread, "on A, not on the submitting thread");
    assert_ne!(ran_on, std::thread::current().id());
}
