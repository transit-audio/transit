//! Unit tests of the host thread's bookkeeping (moved from `lib.rs`).
#![allow(clippy::unwrap_used)]
use super::*;
use crate::host_loop::tick;

fn worker(queue: &MessageQueue) -> Worker {
    let (tx, _) = mpsc::channel();
    Worker {
        name: "plugin-host-test".into(),
        tx: Mutex::new(Some(tx)),
        waker: Some(queue.waker()),
        epoch: Instant::now(),
        busy_since: AtomicU64::new(0),
        section: AtomicU64::new(0),
        dispatching: AtomicBool::new(false),
        creating: AtomicBool::new(false),
        wedged: AtomicU64::new(0),
        running: AtomicBool::new(true),
        movable: Mutex::new(Vec::new()),
        thread: OnceLock::new(),
        label: Mutex::new(Busy::any(call::START)),
        logged: Mutex::new((0, Duration::ZERO)),
        abandoned: AtomicBool::new(false),
        os_thread: AtomicU32::new(0),
        hosted: AtomicUsize::new(0),
    }
}

/// An editor that counts its `idle` calls.
struct Counting(Arc<AtomicUsize>);

impl PluginEditor for Counting {
    fn open(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn close(&mut self) {}
    fn is_open(&self) -> bool {
        true
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Vec::new()
    }
    fn set_param(&mut self, _: &str, _: f32) {}
}

/// Issue #205: a tick reached from inside a host call into plug-in code (a plug-in's preset
/// load that pumps the message loop) services nothing and idles no editor; the next tick does.
#[test]
fn a_tick_inside_a_host_call_is_deferred_to_the_next_one() {
    let idles = Arc::new(AtomicUsize::new(0));
    let serviced = Arc::new(AtomicUsize::new(0));
    let s = Arc::clone(&serviced);
    let config = Config {
        hooks: Hooks {
            tick: Some(Arc::new(move || {
                s.fetch_add(1, Ordering::SeqCst);
            })),
            ..Hooks::default()
        },
        ..Config::default()
    };
    let mut ctx = Ctx {
        worker: None,
        host: Weak::new(),
        timeout: DEFAULT_TIMEOUT,
        clock: Arc::new(Instant::now),
        entries: HashMap::new(),
        next_key: 1,
        exit: false,
        open_editors: Arc::from(stuck::NO_EDITOR),
    };
    let editor: Box<dyn PluginEditor> = Box::new(Counting(Arc::clone(&idles)));
    ctx.entries.insert(
        0,
        Local { editor: Some(editor), state: None, shared: Arc::new(EditorShared::default()), name: Arc::from("Fake Tape Echo"), offline: None },
    );
    let deferred = transit_dsp::host_call::deferred();
    {
        let _load = transit_dsp::host_call::enter();
        tick(&config, &mut ctx);
        assert_eq!((serviced.load(Ordering::SeqCst), idles.load(Ordering::SeqCst)), (0, 0), "nothing ran inside the call");
        assert!(transit_dsp::host_call::deferred() > deferred, "the deferral is counted");
    }
    tick(&config, &mut ctx);
    assert_eq!((serviced.load(Ordering::SeqCst), idles.load(Ordering::SeqCst)), (1, 1), "the next tick runs both");
    assert_eq!(&*ctx.open_editors, "Fake Tape Echo", "a dispatch now names the open editor");
}

/// Issue #56 (c), the race the review found, in a fixed order: the check sees a section past
/// its budget, the call returns, then the check marks it. The thread is idle: it must not
/// read wedged, and the check must not count a wedge (no takeover thread starts).
#[test]
fn a_check_that_marks_a_section_after_it_returned_does_not_wedge_the_thread() {
    let queue = MessageQueue::attach();
    let w = worker(&queue);
    let section = w.enter(Section::Job, Busy::any(call::REQUEST));
    let seen = w.overdue(Duration::ZERO);
    assert_eq!(seen, Some(section), "the check sees the section past its budget");
    w.leave(section);
    assert!(!w.mark_wedged(section), "the section ended: the mark is taken back");
    assert!(!w.is_wedged() && w.responsive(), "an idle thread is not wedged");
    assert_eq!(w.wedged.load(Ordering::SeqCst), 0);
    // The next section is not wedged by the stale observation either.
    let next = w.enter(Section::Job, Busy::any(call::REQUEST));
    assert!(!w.is_wedged());
    w.leave(next);
}

/// The other orders: marked while the section runs, the thread reads wedged until the call
/// returns; a mark that lands just after the end reads idle even before it is taken back.
#[test]
fn a_mark_holds_while_its_section_runs_and_ends_with_it() {
    let queue = MessageQueue::attach();
    let w = worker(&queue);
    let section = w.enter(Section::Dispatch, Busy::any(call::WINDOW_MESSAGE));
    let seen = w.overdue(Duration::ZERO).unwrap();
    assert!(w.mark_wedged(seen));
    assert!(w.is_wedged() && !w.responsive());
    assert_eq!(w.overdue(Duration::ZERO), None, "marked once");
    w.leave(section);
    assert!(!w.is_wedged() && w.responsive(), "the call returned");
    assert_eq!(w.wedged.load(Ordering::SeqCst), 0, "the end cleared its mark");
    // The window between a late store and its take-back: a stale mark on an ended section.
    w.wedged.store(section, Ordering::SeqCst);
    assert!(!w.is_wedged(), "a mark on a section that ended never reads wedged");
    assert_eq!(w.busy_section(), None);
}

fn probe() -> Arc<JobCell> {
    Arc::new(JobCell { job: Mutex::new(Some(Box::new(|_: &mut Ctx| ()))), creation: false, busy: Busy::any(call::START), module: None })
}

/// Issue #420: the shutdown job closes the job gate before it runs the shutdown hook (the
/// module exits) and before it reports done, so once `shutdown` returns true a job sent to
/// the thread is refused and leaked by its sender; it never reaches a receiver that would
/// drop it, and the plug-in it owns, on the thread after the modules exited. The hook runs
/// inside the shutdown job, so its probe sees the gate as the job leaves it: no timing.
#[test]
fn the_shutdown_job_closes_the_gate_before_it_reports_done() {
    let current: Arc<OnceLock<Arc<Worker>>> = Arc::default();
    let in_hook: Arc<Mutex<Option<bool>>> = Arc::default();
    let (c, h) = (Arc::clone(&current), Arc::clone(&in_hook));
    let hook = move || *lock(&h) = Some(c.get().is_some_and(|w| w.send(probe()).is_ok()));
    let hooks = Hooks { shutdown: Some(Arc::new(hook)), ..Hooks::default() };
    let host = Host::new(Config { inline: false, hooks, ..Config::default() });
    let worker = lock(&host.inner.current).clone().unwrap();
    assert!(current.set(Arc::clone(&worker)).is_ok());
    assert!(host.shutdown(Duration::from_secs(5)));
    assert_eq!(*lock(&in_hook), Some(false), "the gate was open while the shutdown hook ran");
    assert!(worker.send(probe()).is_err(), "a job sent after shutdown returned was accepted");
    assert!(!worker.responsive());
}

/// The gate's check and its queueing are one step against `close`: a send either lands
/// before the close (in the receiver, for the drain) or is refused; none lands after it.
#[test]
fn a_send_after_the_close_is_refused_and_one_before_it_is_queued() {
    let queue = MessageQueue::attach();
    let (tx, rx) = mpsc::channel();
    let w = Worker { tx: Mutex::new(Some(tx)), ..worker(&queue) };
    assert!(w.send(probe()).is_ok());
    w.close();
    assert!(w.send(probe()).is_err());
    assert!(rx.try_recv().is_ok(), "the job sent before the close is there to drain");
    assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected)), "nothing after it, and the gate let go of its sender");
    w.close();
    assert!(w.send(probe()).is_err(), "closing twice keeps it closed");
}
