//! The plug-in host thread (ADR 0018).
//!
//! Hosted plug-ins (CLAP, VST3) are created, restored, edited and destroyed on a thread of their
//! own, which is their main thread in every SDK's sense. The UI submits a job ([`Host::submit`])
//! and polls the returned [`Pending`] once per frame; it never waits for plug-in code for more
//! than a frame. The host thread pumps the OS message queue (`transit_rt::gui_thread`) between
//! jobs, and every [`Config::tick`] runs the formats' request servicing and each editor's `idle`.
//!
//! An instance made in a job goes through [`Ctx::adopt`]: it is wrapped in a forwarder that the
//! render graph holds like any other plug-in (no allocation, one extra virtual call per method)
//! and whose drop sends the instance back to its host thread to be destroyed there. Its editor
//! and state reader stay on the host thread; the wrapper hands out proxies that send requests.
//!
//! **Stuck plug-ins.** A job or tick that runs longer than [`Config::timeout`], a creation that
//! runs longer than [`Config::creation_timeout`], or a window message (a plug-in's modal dialog
//! runs inside one) that runs longer than [`Config::dispatch_timeout`], wedges its thread:
//! [`Host::check`] marks it, starts a fresh host thread for new creations, and moves the
//! creations that had not started to it.
//!
//! **Slow creations are not stuck** (issue #82). A heavy instrument on a loaded machine can take
//! longer than the request timeout to make; that is work, not a hang, so a creation has the long
//! budget. Once it has run past the request timeout, the creations queued behind it move to a
//! fresh thread (it is not marked wedged), except creations of a plug-in module that thread has
//! started: every creation of one module runs on one thread ([`Host::submit_for`], module
//! `module_thread`). Its result is delivered whenever it returns, even after it was reported
//! stuck. A wedged
//! thread is never joined. **When the call returns, the thread is responsive again** and goes on
//! serving its own instances (state reads, editors, destruction); only new creations stay on the
//! fresh thread. A thread that never returns keeps its instances, leaked rather than destroyed
//! elsewhere.
//!
//! **A stuck call is named** (issue #205). Every busy section carries the plug-in and the call it
//! runs ([`Busy`]); the watchdog logs both when the section first runs past its budget and every
//! [`RELOG_EVERY`] while it stays stuck, and [`Host::stuck`] lists them for the UI and the
//! diagnostics report.
//!
//! **Giving up on a stuck thread** (issue #205). [`Host::give_up`] quarantines the threads that are
//! stuck: their plug-ins are never called, freed or reused again, their windows are asked to hide
//! without waiting for them, and a thread that returns later parks (module `give_up`).
//!
//! **Inline mode.** On macOS (AppKit wants editors on the process main thread, and both SDKs want
//! the editor and the instance on one thread) the plug-in main thread is the UI thread (ADR 0018,
//! amendment section F.2): a job submitted there runs at once, and a job, a drop or an offline
//! service submitted on any other thread is queued and run by the UI thread at its next frame
//! ([`Host::adopt_main_thread`], [`Host::run_main_thread_jobs`], module `main_thread`), never on
//! the submitting thread.
//! [`Ctx::adopt`] wraps the instance in this mode too (section F.3), so every drop goes back to
//! the main thread.
//!
//! **Offline instances** (ADR 0018, amendment section E.3). An instance an offline render
//! processes is adopted with [`Ctx::adopt_offline`]: the live servicing leaves it alone, and the
//! render asks for its main-thread requests to be answered between two slices
//! ([`Host::service_offline`]), which the host thread runs at the top of its loop, outside any
//! host call (module `offline`). The loop takes, in this order, the offline servicing entries
//! waiting (at most one per render), one queued job, one window-message pass and the tick when it
//! is due (section F.1, module `host_loop`).

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod editor_windows;
mod give_up;
mod host_loop;
mod hosted;
mod main_thread;
mod module_thread;
mod offline;
mod phases;
mod seams;
mod stuck;

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};
use transit_dsp::{OfflineService, Plugin, PluginEditor, PluginStateReader};
use transit_rt::gui_thread::{MessageQueue, QueueWaker};

pub use give_up::{GaveUp, Quarantined};
use hosted::EditorShared;
pub use main_thread::{adopt_main_thread, run_main_thread_jobs};
pub use offline::{OfflineInstance, OfflineServicing, RenderId};
pub use phases::{Clock, LoadPhase, PhaseLog, loading_text, log_lines, open_log_line, report_phase, scope as phase_scope, seconds_text};
#[cfg(feature = "testing")]
#[doc(hidden)]
pub use seams::{before_creation_send, record_loop_steps};
pub use stuck::{Busy, RELOG_EVERY, StuckCall, call};

/// How long a request may run before its host thread counts as wedged (ADR 0018).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long one window-message dispatch (a modal dialog) may run before its thread counts as
/// wedged.
pub const DEFAULT_DISPATCH_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a creation (a [`Host::submit`] job: module entry, instance creation, state restore)
/// may run before its thread counts as wedged: the dispatch budget. A heavy instrument on a
/// loaded machine can take longer than [`DEFAULT_TIMEOUT`]; only a creation past this reads as
/// not responding (issue #82).
pub const DEFAULT_CREATION_TIMEOUT: Duration = DEFAULT_DISPATCH_TIMEOUT;
/// A window-message dispatch that has run this long holds a modal dialog (a plug-in's file
/// dialog or message box): a save stops waiting for the plug-ins on that thread after its short
/// deadline instead of the request timeout (issue #56).
pub const MODAL_AFTER: Duration = Duration::from_millis(100);
/// How often the host thread services plug-in requests and editor `idle` calls.
pub const DEFAULT_TICK: Duration = Duration::from_millis(15);

/// Code the host thread runs at its start, every tick and at shutdown (the format hosts' hooks:
/// [`Hooks::formats`]).
#[derive(Clone, Default)]
pub struct Hooks {
    /// On each host thread, before its first job.
    pub start: Option<Arc<dyn Fn() + Send + Sync>>,
    /// On each host thread, every [`Config::tick`].
    pub tick: Option<Arc<dyn Fn() + Send + Sync>>,
    /// On each host thread at [`Host::shutdown`], after its instances' handles are gone.
    pub shutdown: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Hooks {
    /// The CLAP and VST3 hosts: the thread adopts the VST3 main-thread role, services both
    /// formats' requests every tick and runs the VST3 module exits at shutdown.
    #[must_use]
    pub fn formats() -> Hooks {
        Hooks {
            start: Some(Arc::new(transit_vst3_host::adopt_main_thread)),
            tick: Some(Arc::new(|| {
                transit_clap_host::service_requests();
                transit_vst3_host::service_requests();
            })),
            shutdown: Some(Arc::new(transit_vst3_host::shutdown)),
        }
    }
}

/// Whether hosts run inline unless told otherwise ([`Config::inline`]): on macOS (AppKit wants
/// editors on the process main thread). Tests of host-thread behavior through the
/// default host ([`shared`]) branch on this, so they follow the runtime's own choice.
pub const INLINE_BY_DEFAULT: bool = cfg!(target_os = "macos");

/// How a [`Host`] runs.
#[derive(Clone)]
pub struct Config {
    /// Longest a job or tick may run before the thread counts as wedged. A creation that runs
    /// longer is slow: the creations queued behind it move to a fresh thread.
    pub timeout: Duration,
    /// Longest a creation ([`Host::submit`]) may run before its thread counts as wedged and the
    /// creation reads [`Status::Stuck`].
    pub creation_timeout: Duration,
    /// Longest one window-message dispatch may run before the thread counts as wedged. Longer
    /// than `timeout`: a plug-in's modal file dialog or message box runs inside a dispatch for as
    /// long as the user leaves it open.
    pub dispatch_timeout: Duration,
    /// Period of the request servicing and editor `idle` calls.
    pub tick: Duration,
    pub hooks: Hooks,
    /// The time load and editor-open phases are measured on ([`Instant::now`]; a test sets a
    /// manual one, so it never sleeps).
    pub clock: Clock,
    /// Run every job on the calling thread (macOS, or a failed thread start).
    pub inline: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            timeout: DEFAULT_TIMEOUT,
            creation_timeout: DEFAULT_CREATION_TIMEOUT,
            dispatch_timeout: DEFAULT_DISPATCH_TIMEOUT,
            tick: DEFAULT_TICK,
            hooks: Hooks::default(),
            clock: Arc::new(Instant::now),
            inline: INLINE_BY_DEFAULT,
        }
    }
}

type Job = Box<dyn FnOnce(&mut Ctx) + Send>;

/// What a host thread's queue carries: a job, or an offline servicing entry (module `offline`),
/// which the loop runs before jobs (ADR 0018, amendment section F.1).
pub(crate) enum Msg {
    Job(Arc<JobCell>),
    Offline(Arc<offline::Entry>),
}

/// One queued job. Taking it claims it, so a job that was moved to a fresh thread runs once.
struct JobCell {
    job: Mutex<Option<Job>>,
    /// A creation ([`Host::submit`]): it runs on the creation budget.
    creation: bool,
    /// What it runs, for the watchdog (issue #205).
    busy: Busy,
    /// A creation's plug-in module ([`Host::submit_for`]): every creation of one module runs on
    /// one thread (`module_thread`).
    module: Option<module_thread::Module>,
}

impl JobCell {
    fn take(&self) -> Option<Job> {
        lock(&self.job).take()
    }
    fn claimed(&self) -> bool {
        lock(&self.job).is_none()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The lock if nobody holds it (a poisoned one too).
fn try_lock<T>(m: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match m.try_lock() {
        Ok(g) => Some(g),
        Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

/// One host thread.
pub(crate) struct Worker {
    /// The thread's name (`plugin-host-0`), for the log.
    name: String,
    /// The job gate: `None` once the thread has closed it ([`Worker::close`]). Sending holds
    /// this lock, so a send either lands before the close (and the thread drains it) or is
    /// refused (issue #420).
    tx: Mutex<Option<mpsc::Sender<Msg>>>,
    /// Wakes the thread's message queue; `None` for the main-thread queue of an inline host,
    /// which the UI frame drains (module `main_thread`).
    waker: Option<QueueWaker>,
    epoch: Instant,
    /// Milliseconds since `epoch` plus one when the current job, tick or dispatch began. Valid
    /// only for the section `section` names (read with [`Worker::busy_section`]).
    busy_since: AtomicU64,
    /// Busy sections so far, counted twice: odd while a job, tick or dispatch runs, even idle.
    /// Its value while busy names the section, so a check and the section's end agree on which
    /// section was marked (issue #56).
    section: AtomicU64,
    /// The current busy section is a window-message dispatch (its own, longer budget).
    dispatching: AtomicBool,
    /// The current busy section is a creation (the creation budget).
    creating: AtomicBool,
    /// The section (a `section` value) found busy past its budget; 0 none. The thread is wedged
    /// only while that section still runs ([`Worker::is_wedged`]), so a mark that lands just
    /// after the call returned never reads as wedged.
    wedged: AtomicU64,
    /// The thread accepts jobs (false once it has closed its gate or been parked).
    running: AtomicBool,
    /// Jobs that may move to a fresh thread if this one wedges (creation jobs).
    movable: Mutex<Vec<Arc<JobCell>>>,
    thread: OnceLock<std::thread::ThreadId>,
    /// What the current (or last) busy section runs (issue #205).
    label: Mutex<Busy>,
    /// The section last logged as stuck and how long it had run then: it is logged again every
    /// [`RELOG_EVERY`] while it stays stuck.
    logged: Mutex<(u64, Duration)>,
    /// The user gave up on this thread ([`Host::give_up`]): it is never sent a job again.
    abandoned: AtomicBool,
    /// The thread's id as the OS knows it (Windows: for hiding its windows from another thread).
    os_thread: AtomicU32,
    /// How many adopted instances this thread hosts (their handles live in its `Ctx`), for the
    /// give-up message (#205 review): kept in step by the thread itself.
    hosted: AtomicUsize,
}

impl Worker {
    fn new(name: String, tx: mpsc::Sender<Msg>, waker: Option<QueueWaker>) -> Worker {
        Worker {
            name,
            tx: Mutex::new(Some(tx)),
            waker,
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

    fn now_ms(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX - 1)
    }

    /// The current busy section and how long it has run (`None` while idle, or when the section
    /// changed while it was read).
    fn busy_section(&self) -> Option<(u64, Duration)> {
        let section = self.section.load(Ordering::SeqCst);
        if section.is_multiple_of(2) {
            return None;
        }
        let since = self.busy_since.load(Ordering::Acquire);
        if self.section.load(Ordering::SeqCst) != section {
            return None;
        }
        Some((section, Duration::from_millis(self.now_ms().saturating_sub(since.saturating_sub(1)))))
    }

    /// How long the current job has run (`None` while idle).
    fn busy_for(&self) -> Option<Duration> {
        self.busy_section().map(|(_, ran)| ran)
    }

    /// Runs `f` on the clock, on the budget of `kind`, labeled `busy`. A thread marked wedged
    /// meanwhile is responsive again once `f` returns: it was slow, not stuck.
    fn busy_as<R>(&self, kind: Section, busy: Busy, f: impl FnOnce() -> R) -> R {
        let section = self.enter(kind, busy);
        let r = f();
        self.leave(section);
        r
    }

    /// What the current (or last) busy section runs.
    fn busy_label(&self) -> Busy {
        lock(&self.label).clone()
    }

    /// Names what the current section runs from inside it (a creation that learns its plug-in, a
    /// tick moving from one editor to the next).
    fn relabel(&self, busy: Busy) {
        *lock(&self.label) = busy;
    }

    /// Starts a busy section labeled `busy`; returns its name (odd).
    fn enter(&self, kind: Section, busy: Busy) -> u64 {
        *lock(&self.label) = busy;
        self.dispatching.store(kind == Section::Dispatch, Ordering::Release);
        self.creating.store(kind == Section::Creation, Ordering::Release);
        self.busy_since.store(self.now_ms() + 1, Ordering::Release);
        self.section.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Ends busy section `section`, and the wedge mark on it if there is one.
    fn leave(&self, section: u64) {
        self.section.store(section + 1, Ordering::SeqCst);
        if self.wedged.compare_exchange(section, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            log::warn!("plug-in host: a host thread that was not responding has returned; its plug-ins are reachable again");
        }
    }

    /// The section running past `budget`, if one is and it is not marked yet.
    fn overdue(&self, budget: Duration) -> Option<u64> {
        let (section, ran) = self.busy_section()?;
        (ran >= budget && self.wedged.load(Ordering::SeqCst) != section).then_some(section)
    }

    /// Marks `section` wedged. False when it ended meanwhile: the check and the section's end
    /// raced, and the mark is taken back (or the end already cleared it), so an idle thread is
    /// never declared wedged and no takeover starts for it.
    fn mark_wedged(&self, section: u64) -> bool {
        self.wedged.store(section, Ordering::SeqCst);
        if self.section.load(Ordering::SeqCst) == section {
            return true;
        }
        let _ = self.wedged.compare_exchange(section, 0, Ordering::SeqCst, Ordering::SeqCst);
        false
    }

    /// Busy past its budget in a section that has not returned.
    fn is_wedged(&self) -> bool {
        let wedged = self.wedged.load(Ordering::SeqCst);
        wedged != 0 && self.section.load(Ordering::SeqCst) == wedged
    }

    /// The budget of the current busy section (`creation`: the host's creation budget).
    fn budget(&self, config: &Config, creation: Duration) -> Duration {
        if self.dispatching.load(Ordering::Acquire) {
            config.dispatch_timeout
        } else if self.creating.load(Ordering::Acquire) {
            creation
        } else {
            config.timeout
        }
    }

    /// Inside a creation that has run at least `limit` (slow, not necessarily stuck).
    pub(crate) fn in_creation_longer_than(&self, limit: Duration) -> bool {
        self.creating.load(Ordering::Acquire) && self.busy_for().is_some_and(|d| d >= limit)
    }

    /// Queues a job; `Err` gives it back when the thread is gone or has closed its gate. The
    /// check and the queueing happen under the gate's lock, so they are one step against
    /// [`Worker::close`] (issue #420).
    fn send(&self, cell: Arc<JobCell>) -> Result<(), Arc<JobCell>> {
        if self.send_msg(Msg::Job(Arc::clone(&cell))) { Ok(()) } else { Err(cell) }
    }

    /// [`Worker::send`] for any message (an offline servicing entry too); false when refused (the
    /// message is dropped here; its sender keeps its own handle to what it sent).
    fn send_msg(&self, msg: Msg) -> bool {
        let gate = lock(&self.tx);
        let Some(tx) = gate.as_ref() else { return false };
        if !self.running.load(Ordering::Acquire) || self.is_abandoned() || tx.send(msg).is_err() {
            return false;
        }
        drop(gate);
        if let Some(waker) = &self.waker {
            waker.wake();
        }
        true
    }

    /// Closes the job gate, on the host thread at shutdown: every later send is refused and its
    /// sender leaks the job (and the plug-in it owns, issue #56 (b)); a job sent before it is
    /// queued and the thread drains it. Idempotent.
    fn close(&self) {
        let mut gate = lock(&self.tx);
        *gate = None;
        self.running.store(false, Ordering::Release);
    }

    /// Queues `job` (labeled `busy`), or leaks it (and whatever it owns) when the thread is gone:
    /// plug-in objects are never destroyed on another thread than their own.
    pub(crate) fn send_or_leak(&self, busy: Busy, job: impl FnOnce(&mut Ctx) + Send + 'static) {
        let cell = Arc::new(JobCell { job: Mutex::new(Some(Box::new(job))), creation: false, busy, module: None });
        if let Err(cell) = self.send(cell) {
            log::debug!("plug-in host: the thread of an instance is gone; leaking what it owned");
            std::mem::forget(cell);
        }
    }

    /// Takes a creation of a module bound to this thread, handed on by the thread that received
    /// it (`module_thread::take`): queued here and movable if this thread wedges. False when the
    /// thread no longer takes jobs.
    pub(crate) fn adopt_creation(&self, cell: Arc<JobCell>) -> bool {
        let mut list = lock(&self.movable);
        list.retain(|c| !c.claimed());
        list.push(Arc::clone(&cell));
        drop(list);
        self.send(cell).is_ok()
    }

    pub(crate) fn is_current_thread(&self) -> bool {
        self.thread.get() == Some(&std::thread::current().id())
    }

    /// Whether the thread is inside one window-message dispatch (a plug-in's modal dialog) that
    /// has run longer than `limit`.
    pub(crate) fn in_dispatch_longer_than(&self, limit: Duration) -> bool {
        self.dispatching.load(Ordering::Acquire) && self.busy_for().is_some_and(|d| d >= limit)
    }

    pub(crate) fn responsive(&self) -> bool {
        self.running.load(Ordering::Acquire) && !self.is_wedged() && !self.is_abandoned()
    }

    fn is_abandoned(&self) -> bool {
        self.abandoned.load(Ordering::Acquire)
    }

    /// How long the current section has run, while the thread is wedged.
    fn stuck_for(&self) -> Option<Duration> {
        self.is_wedged().then(|| self.busy_for()).flatten()
    }

    /// Logs the section marked wedged a moment ago (at `budget`) and remembers it was logged.
    fn log_first(&self, budget: Duration, older: bool) {
        let busy = self.busy_label();
        if older {
            log::error!("{}", stuck::older_line(&busy, &self.name, budget));
        } else {
            log::error!("{}", stuck::first_line(&busy, &self.name, budget));
        }
        if let Some((section, ran)) = self.busy_section() {
            *lock(&self.logged) = (section, ran);
        }
    }

    /// Logs a wedged section again once [`RELOG_EVERY`] has passed since it was last logged.
    fn relog(&self) {
        // A thread given up on was logged a last time by `Host::give_up` (#205 review).
        if !self.running.load(Ordering::Acquire) || !self.is_wedged() || self.is_abandoned() {
            return;
        }
        let Some((section, ran)) = self.busy_section() else { return };
        let mut logged = lock(&self.logged);
        if logged.0 != section {
            *logged = (section, ran);
        } else if stuck::relog_due(ran, logged.1) {
            logged.1 = ran;
            drop(logged);
            log::error!("{}", stuck::again_line(&self.busy_label(), &self.name, ran));
        }
    }

    /// The stuck call, while this thread is wedged.
    fn stuck(&self) -> Option<StuckCall> {
        if !self.running.load(Ordering::Acquire) || !self.is_wedged() {
            return None;
        }
        let (_, ran) = self.busy_section()?;
        let busy = self.busy_label();
        Some(StuckCall {
            thread: self.name.clone(),
            plugin: busy.plugin,
            call: busy.call,
            stuck_for: ran,
            given_up: self.is_abandoned(),
            hosted: self.hosted.load(Ordering::Acquire),
        })
    }
}

/// What a busy section runs, which sets its budget ([`Worker::budget`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Section {
    /// A request for an existing instance, a tick, the start hook: [`Config::timeout`].
    Job,
    /// A creation: [`Config::creation_timeout`].
    Creation,
    /// A window-message dispatch: [`Config::dispatch_timeout`].
    Dispatch,
}

/// What a job's slot holds.
const QUEUED: u8 = 0;
const RUNNING: u8 = 1;
const DONE: u8 = 2;
const FAILED: u8 = 3;

struct Slot<T> {
    state: AtomicU8,
    /// When the job started on its thread (an `Instant` taken there).
    started: Mutex<Option<Instant>>,
    value: Mutex<Option<T>>,
    done: Condvar,
}

struct Unrun<T>(Arc<Slot<T>>);

impl<T> Drop for Unrun<T> {
    fn drop(&mut self) {
        if self.0.state.compare_exchange(QUEUED, FAILED, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            self.0.done.notify_all();
        }
    }
}

/// What [`Pending::poll`] found.
#[derive(Debug)]
pub enum Status<T> {
    /// Not finished; `running` once its thread has started it.
    Waiting {
        running: bool,
    },
    Ready(T),
    /// It has run longer than its budget (the request timeout; for a creation, the creation
    /// timeout): its thread is wedged (see the crate docs). Not final: a job that returns later
    /// reads [`Status::Ready`] on a later poll, so a late creation is never lost (issue #82).
    Stuck,
    /// It panicked, was cancelled, or its thread is gone.
    Failed,
}

/// The result of a job, to poll once per frame. Dropping it before the job starts cancels the job;
/// a result that arrives after the drop is dropped on the host thread.
pub struct Pending<T> {
    slot: Arc<Slot<T>>,
    cell: Option<Arc<JobCell>>,
    host: Host,
    /// How long the job may run before it reads [`Status::Stuck`]; `None` for a creation: the
    /// host's creation budget.
    budget: Option<Duration>,
}

impl<T> Pending<T> {
    /// Non-blocking. [`Status::Ready`] once (later polls report [`Status::Failed`]).
    pub fn poll(&self) -> Status<T> {
        match self.slot.state.load(Ordering::Acquire) {
            DONE => lock(&self.slot.value).take().map_or(Status::Failed, Status::Ready),
            FAILED => Status::Failed,
            RUNNING => {
                let ran = lock(&self.slot.started).map_or(Duration::ZERO, |t| t.elapsed());
                // Every frame: a slow creation hands the ones queued behind it to a fresh thread.
                self.host.check();
                let budget = self.budget.unwrap_or_else(|| self.host.inner.creation_timeout());
                if ran >= budget { Status::Stuck } else { Status::Waiting { running: true } }
            }
            _ => {
                self.host.check();
                Status::Waiting { running: false }
            }
        }
    }

    /// Blocks until the job finishes, at most `timeout` (`None`: timed out, failed or stuck).
    /// Only for the few callers that must have the answer now (a save reading plug-in states).
    pub fn wait(self, timeout: Duration) -> Option<T> {
        let deadline = Instant::now() + timeout;
        let mut value = lock(&self.slot.value);
        loop {
            match self.slot.state.load(Ordering::Acquire) {
                DONE => return value.take(),
                FAILED => return None,
                _ => {}
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                drop(value);
                self.host.check();
                return None;
            }
            value = self.slot.done.wait_timeout(value, left.min(Duration::from_millis(50))).map_or_else(|e| e.into_inner().0, |r| r.0);
        }
    }
}

impl<T> Drop for Pending<T> {
    fn drop(&mut self) {
        // Not started: cancel, dropping the job here (it made nothing yet).
        if let Some(cell) = self.cell.take()
            && self.slot.state.load(Ordering::Acquire) == QUEUED
        {
            drop(cell.take());
        }
    }
}

/// Holds the calling job's busy section as a window-message dispatch, the way a plug-in's modal
/// dialog holds the thread (a test seam: the job then stands in for the dialog).
#[cfg(feature = "testing")]
#[doc(hidden)]
pub fn act_as_modal_dialog(ctx: &Ctx) {
    if let Some(worker) = &ctx.worker {
        worker.creating.store(false, Ordering::Release);
        worker.dispatching.store(true, Ordering::Release);
    }
}

/// The host thread's view of its instances, given to every job.
pub struct Ctx {
    worker: Option<Arc<Worker>>,
    host: Weak<Inner>,
    timeout: Duration,
    clock: Clock,
    entries: HashMap<u64, Local>,
    next_key: u64,
    exit: bool,
    /// The plug-ins whose editors are open, named for a window-message dispatch's label: a click
    /// in a plug-in's window runs its code inside the dispatch (issue #205).
    open_editors: Arc<str>,
}

/// An instance's editor and state reader, kept on its host thread.
struct Local {
    editor: Option<Box<dyn PluginEditor>>,
    state: Option<Box<dyn PluginStateReader>>,
    shared: Arc<EditorShared>,
    name: Arc<str>,
    /// An offline instance's main-thread service ([`Ctx::adopt_offline`]); `None` for a live one.
    offline: Option<Box<dyn OfflineService>>,
}

impl Ctx {
    /// Takes an instance made on this thread into the host: the returned plug-in forwards to it,
    /// its editor and state reader stay here (the returned one hands out proxies), and dropping it
    /// destroys the instance here. In inline mode too (ADR 0018, amendment section F.3): there
    /// "here" is the plug-in main thread, the UI thread. Call it in the job that made the
    /// instance.
    pub fn adopt(&mut self, plugin: Box<dyn Plugin>) -> Box<dyn Plugin> {
        match self.adopt_as(plugin, false) {
            Ok((plugin, _)) | Err(plugin) => plugin,
        }
    }

    /// [`Ctx::adopt`], for an offline instance (`offline`, see [`Ctx::adopt_offline`]) or a live
    /// one. `Err` gives the plug-in back unchanged when this context has no thread to keep it on
    /// (a context no host hands out).
    fn adopt_as(&mut self, mut plugin: Box<dyn Plugin>, offline: bool) -> Result<(Box<dyn Plugin>, Arc<hosted::Token>), Box<dyn Plugin>> {
        let Some(worker) = self.worker.clone() else { return Err(plugin) };
        // Inline (F.2, F.3): the UI thread is the main thread and keeps using the plug-in's own
        // handles (`Hosted::editor`); none is kept here, and nothing ticks them.
        let direct = self.host.upgrade().is_some_and(|h| h.main_worker.get().is_some_and(|m| Arc::ptr_eq(m, &worker)));
        // An offline instance opens no editor (a render shows none), and an editor's idle in the
        // tick would service it (ADR 0018 E.3): it keeps only its state handle and its service.
        let service = if offline { plugin.offline_service() } else { None };
        let editor = if offline || direct { None } else { plugin.editor() };
        let state = if direct { None } else { plugin.state_reader() };
        let shared = Arc::new(EditorShared::new(editor.as_ref().is_some_and(|e| e.has_gui())));
        let name: Arc<str> = Arc::from(plugin.info().name);
        let key = self.next_key;
        self.next_key += 1;
        let (has_editor, has_state) = (editor.is_some(), state.is_some());
        self.entries.insert(key, Local { editor, state, shared: Arc::clone(&shared), name: Arc::clone(&name), offline: service });
        self.count_hosted();
        let token = hosted::Token::new(key, worker, shared, self.timeout, self.host.clone(), Arc::clone(&self.clock), name);
        Ok((Box::new(hosted::Hosted::new(plugin, Arc::clone(&token), has_editor, has_state, direct && !offline)), token))
    }

    /// Names the plug-in the running job works for (issue #205): a creation names the plug-in it
    /// makes (`id` is the session's plug-in id; the log shows its name once the type is known), so
    /// a creation that never returns is logged with it. Does nothing in inline mode.
    pub fn name_job(&self, id: &str) {
        if let Some(worker) = &self.worker {
            let call = worker.busy_label().call;
            worker.relabel(Busy { plugin: plugin_name(id), call });
        }
    }

    /// Publishes how many instances this thread hosts (#205 review: the give-up message counts
    /// them while the thread is stuck).
    pub(crate) fn count_hosted(&self) {
        if let Some(worker) = &self.worker {
            worker.hosted.store(self.entries.len(), Ordering::Release);
        }
    }

    /// The number of adopted instances whose handles are still alive here.
    #[must_use]
    pub fn adopted(&self) -> usize {
        self.entries.len()
    }

    fn local(&mut self, key: u64) -> Option<&mut Local> {
        self.entries.get_mut(&key)
    }

    /// Every editor's `idle`: their edits, open state and state-changed notice (issue #574) go to
    /// the shared side. Each idle is
    /// labeled with its plug-in (issue #205), and the open editors are named for the dispatches.
    fn idle(&mut self) {
        let mut open: Vec<&str> = Vec::new();
        for local in self.entries.values_mut() {
            if idle_local(local, self.worker.as_deref()) {
                open.push(&local.name);
            }
        }
        open.sort_unstable();
        let label = stuck::open_editors_label(&open);
        if label != self.open_editors {
            self.open_editors = label;
        }
    }
}

/// One instance's part of [`Ctx::idle`]: a plug-in with no editor handle reports its state change
/// through its state handle; an editor's `idle` (labeled with its plug-in, issue #205) hands its
/// edits, open state and state-changed notice (issue #574) to the shared side. Whether its editor
/// is open.
fn idle_local(local: &mut Local, worker: Option<&Worker>) -> bool {
    let Some(editor) = &mut local.editor else {
        if local.state.as_mut().is_some_and(|s| s.take_state_changed()) {
            local.shared.state_changed.store(true, Ordering::Release);
        }
        return false;
    };
    if let Some(worker) = worker {
        worker.relabel(Busy::new(&local.name, call::EDITOR_IDLE));
    }
    let edits = editor.idle();
    let actions = editor.take_header_actions();
    let is_open = editor.is_open();
    if editor.take_state_changed() {
        local.shared.state_changed.store(true, Ordering::Release);
    }
    local.shared.publish(edits, actions, is_open);
    editor_windows::publish(&local.shared, is_open);
    is_open
}

/// The name of plug-in `id` (`clap:…`, `vst3:…`) as its format's cache knows it, or the id itself
/// before any instance of the type was made. Never loads anything.
#[must_use]
pub fn plugin_name(id: &str) -> Arc<str> {
    let info = if id.starts_with(transit_clap_host::ID_PREFIX) {
        transit_clap_host::cached_info(id)
    } else if id.starts_with(transit_vst3_host::ID_PREFIX) {
        transit_vst3_host::cached_info(id)
    } else {
        None
    };
    Arc::from(info.map_or(id, |i| i.name))
}

struct Inner {
    config: Config,
    current: Mutex<Option<Arc<Worker>>>,
    workers: Mutex<Vec<Arc<Worker>>>,
    /// Inline mode: the one context, used on the plug-in main thread (module `main_thread`).
    inline: Mutex<Option<Ctx>>,
    /// Inline mode: the plug-in main thread's queue (jobs, drops and offline services submitted on
    /// other threads), its receiving end, and what a drain took from it but could not run yet.
    main_worker: OnceLock<Arc<Worker>>,
    main_rx: Mutex<Option<mpsc::Receiver<Msg>>>,
    main_stash: Mutex<Vec<Msg>>,
    /// Inline mode: the plug-in main thread ([`Host::adopt_main_thread`]).
    main_thread: OnceLock<std::thread::ThreadId>,
    closed: AtomicBool,
    wedged: AtomicUsize,
    /// The thread each plug-in module is bound to, by each key it is known by (`module_thread`).
    modules: Mutex<HashMap<Arc<str>, Arc<Worker>>>,
    /// `config.creation_timeout` in nanoseconds (a test seam may change it, module `seams`).
    creation_timeout: AtomicU64,
}

impl Inner {
    /// How long a creation may run before its thread counts as wedged.
    fn creation_timeout(&self) -> Duration {
        Duration::from_nanos(self.creation_timeout.load(Ordering::Acquire))
    }
}

/// The plug-in host (see the crate docs). Cheap to clone; every clone is the same host.
#[derive(Clone)]
pub struct Host {
    inner: Arc<Inner>,
}

impl Host {
    /// A host with its first thread started (unless `config.inline`). If the thread cannot be
    /// started, the host runs inline.
    #[must_use]
    pub fn new(config: Config) -> Host {
        let inline = config.inline;
        let creation_timeout = AtomicU64::new(u64::try_from(config.creation_timeout.as_nanos()).unwrap_or(u64::MAX));
        let host = Host {
            inner: Arc::new(Inner {
                config,
                creation_timeout,
                current: Mutex::new(None),
                workers: Mutex::new(Vec::new()),
                inline: Mutex::new(None),
                main_worker: OnceLock::new(),
                main_rx: Mutex::new(None),
                main_stash: Mutex::new(Vec::new()),
                main_thread: OnceLock::new(),
                closed: AtomicBool::new(false),
                wedged: AtomicUsize::new(0),
                modules: Mutex::new(HashMap::new()),
            }),
        };
        let started = !inline && host.start_worker().is_some();
        if !started {
            if !inline {
                log::error!("plug-in host: cannot start the host thread; plug-ins run on the UI thread");
            }
            let (tx, rx) = mpsc::channel::<Msg>();
            let main = Arc::new(Worker::new("plugin-main-thread".into(), tx, None));
            let _ = host.inner.main_worker.set(Arc::clone(&main));
            *lock(&host.inner.main_rx) = Some(rx);
            *lock(&host.inner.inline) = Some(Ctx {
                worker: Some(main),
                host: Arc::downgrade(&host.inner),
                timeout: host.inner.config.timeout,
                clock: Arc::clone(&host.inner.config.clock),
                entries: HashMap::new(),
                next_key: 0,
                exit: false,
                open_editors: Arc::from(stuck::NO_EDITOR),
            });
        }
        host
    }

    /// Whether jobs run on the calling thread (see the crate docs).
    #[must_use]
    pub fn is_inline(&self) -> bool {
        self.inner.main_worker.get().is_some()
    }

    /// The request timeout.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        self.inner.config.timeout
    }

    fn start_worker(&self) -> Option<Arc<Worker>> {
        let (tx, rx) = mpsc::channel::<Msg>();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<QueueWaker>(1);
        let n = lock(&self.inner.workers).len();
        let config = self.inner.config.clone();
        let (worker_tx, worker_rx) = mpsc::sync_channel::<Arc<Worker>>(1);
        let weak = Arc::downgrade(&self.inner);
        let spawned = std::thread::Builder::new().name(format!("plugin-host-{n}")).spawn(move || {
            let queue = MessageQueue::attach();
            if ready_tx.send(queue.waker()).is_err() {
                return;
            }
            let Ok(worker) = worker_rx.recv() else { return };
            let _ = worker.thread.set(std::thread::current().id());
            worker.os_thread.store(transit_rt::editor_window::current_thread_id(), Ordering::Release);
            host_loop::run(&worker, rx, &queue, &config, weak);
            // `queue` (the OLE apartment on Windows) ends here, after `run` dropped the receiver:
            // no job can reach this thread any more.
        });
        if spawned.is_err() {
            return None;
        }
        let waker = ready_rx.recv().ok()?;
        let worker = Arc::new(Worker::new(format!("plugin-host-{n}"), tx, Some(waker)));
        worker_tx.send(Arc::clone(&worker)).ok()?;
        lock(&self.inner.workers).push(Arc::clone(&worker));
        *lock(&self.inner.current) = Some(Arc::clone(&worker));
        Some(worker)
    }

    /// Runs `job` on the host thread (in inline mode: at once on the plug-in main thread, queued
    /// for it from any other thread) and returns its result to poll.
    /// Creation jobs (`movable`) run on the creation budget and move to a fresh thread if theirs
    /// wedges, or is held by a slow creation, before starting them; jobs for an existing
    /// instance stay on the instance's thread ([`Host::submit_to`]).
    /// The job names its plug-in with [`Ctx::name_job`] (issue #205).
    pub fn submit<T: Send + 'static>(&self, job: impl FnOnce(&mut Ctx) -> T + Send + 'static) -> Pending<T> {
        self.check();
        let worker = lock(&self.inner.current).clone();
        self.submit_on(worker, true, Busy::any(call::CREATING), None, job)
    }

    /// [`Host::submit`] for a job that makes (or loads the module of) plug-in `plugin_id`: every
    /// creation of one plug-in module runs on one host thread for the life of the process, the
    /// one that started its first creation, so the module and its instances see one main thread.
    /// A creation of a module whose thread is busy waits behind it, also behind a slow creation;
    /// the slow-load handover moves only creations of other modules (`module_thread`).
    pub fn submit_for<T: Send + 'static>(&self, plugin_id: &str, job: impl FnOnce(&mut Ctx) -> T + Send + 'static) -> Pending<T> {
        self.check();
        let module = module_thread::module(plugin_id);
        let worker = module_thread::route(&self.inner, &module).or_else(|| lock(&self.inner.current).clone());
        self.submit_on(worker, true, Busy::any(call::CREATING), Some(module), job)
    }

    pub(crate) fn submit_to<T: Send + 'static>(
        &self,
        worker: &Arc<Worker>,
        busy: Busy,
        job: impl FnOnce(&mut Ctx) -> T + Send + 'static,
    ) -> Pending<T> {
        self.submit_on(Some(Arc::clone(worker)), false, busy, None, job)
    }

    fn submit_on<T: Send + 'static>(
        &self,
        worker: Option<Arc<Worker>>,
        movable: bool,
        busy: Busy,
        module: Option<module_thread::Module>,
        job: impl FnOnce(&mut Ctx) -> T + Send + 'static,
    ) -> Pending<T> {
        let slot = Arc::new(Slot { state: AtomicU8::new(QUEUED), started: Mutex::new(None), value: Mutex::new(None), done: Condvar::new() });
        let budget = (!movable).then_some(self.inner.config.timeout);
        let theirs = Arc::clone(&slot);
        // Marks the job failed if it is dropped without running (cancelled, or its thread gone).
        let unrun = Unrun(Arc::clone(&slot));
        let wrapped = move |ctx: &mut Ctx| {
            let _unrun = unrun;
            *lock(&theirs.started) = Some(Instant::now());
            theirs.state.store(RUNNING, Ordering::Release);
            let outcome = catch_unwind(AssertUnwindSafe(|| job(ctx)));
            let mut value = lock(&theirs.value);
            match outcome {
                // Given up on while it ran (issue #205): what it made stays quarantined with the
                // thread, never delivered (a late instance would otherwise join a plan).
                Ok(v) if ctx.worker.as_ref().is_some_and(|w| w.is_abandoned()) => {
                    std::mem::forget(v);
                    theirs.state.store(FAILED, Ordering::Release);
                }
                Ok(v) => {
                    *value = Some(v);
                    theirs.state.store(DONE, Ordering::Release);
                }
                Err(payload) => {
                    theirs.state.store(FAILED, Ordering::Release);
                    log::error!("plug-in host: a request panicked");
                    if let Err(secondary) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                        std::mem::forget(secondary);
                    }
                }
            }
            drop(value);
            theirs.done.notify_all();
        };
        let failed = |slot: &Arc<Slot<T>>| slot.state.store(FAILED, Ordering::Release);
        if self.inner.closed.load(Ordering::Acquire) {
            failed(&slot);
            return Pending { slot, cell: None, host: self.clone(), budget };
        }
        // Inline (ADR 0018 F.2): every job goes to the plug-in main thread's queue, which runs it
        // at once when this is that thread (`main_thread::after_send`) and otherwise at its next
        // frame; never on another thread.
        let main = self.inner.main_worker.get().cloned();
        let inline = main.is_some();
        let Some(worker) = main.or(worker) else {
            failed(&slot);
            return Pending { slot, cell: None, host: self.clone(), budget };
        };
        let cell = Arc::new(JobCell { job: Mutex::new(Some(Box::new(wrapped))), creation: movable, busy, module });
        if inline {
            if worker.send(Arc::clone(&cell)).is_err() {
                drop(cell.take());
            }
            main_thread::after_send(&self.inner);
            return Pending { slot, cell: Some(cell), host: self.clone(), budget };
        }
        if movable {
            let mut list = lock(&worker.movable);
            list.retain(|c| !c.claimed());
            list.push(Arc::clone(&cell));
            drop(list);
            seams::run_before_creation_send();
        }
        if worker.send(Arc::clone(&cell)).is_err() {
            // Dropping the job marks the slot failed (`Unrun`). A job no longer here was claimed
            // meanwhile: a check moved it to another thread, which settles the slot (it may be
            // running it: marking it failed here would overwrite that).
            drop(cell.take());
        }
        Pending { slot, cell: Some(cell), host: self.clone(), budget }
    }

    /// Notices a wedged host thread: if the current one has been busy for longer than its
    /// section's budget, it is marked, a fresh thread takes over, and the creation jobs it had not
    /// started move there. A creation past the request timeout but within its own budget is slow,
    /// not wedged: the creations queued behind it move to a fresh thread, which becomes current,
    /// and the slow one finishes where it is (issue #82). Cheap; the UI calls it every frame
    /// (polling a [`Pending`] does too).
    pub fn check(&self) {
        let current = lock(&self.inner.current).clone();
        // A thread that is no longer current (it wedged once and came back, or a slow creation
        // handed the creations behind it on) is only marked: its state reads and editors answer at
        // once while it is stuck. The creations still queued on it (its modules') move on.
        let mut unresponsive = Vec::new();
        for w in lock(&self.inner.workers).iter() {
            if current.as_ref().is_some_and(|c| Arc::ptr_eq(c, w)) {
                continue;
            }
            let budget = w.budget(&self.inner.config, self.inner.creation_timeout());
            if w.overdue(budget).is_some_and(|section| w.mark_wedged(section)) {
                self.inner.wedged.fetch_add(1, Ordering::AcqRel);
                w.log_first(budget, true);
            }
            w.relog();
            if !w.responsive() {
                unresponsive.push(Arc::clone(w));
            }
        }
        for w in &unresponsive {
            self.rehome(w);
        }
        let Some(current) = current else { return };
        let budget = current.budget(&self.inner.config, self.inner.creation_timeout());
        if !current.overdue(budget).is_some_and(|section| current.mark_wedged(section)) {
            let timeout = self.inner.config.timeout;
            // Creations of a module bound to the slow thread stay behind it (`module_thread`).
            let queued = || self.unstarted(&current).iter().any(|c| !module_thread::bound_to(&self.inner, c, &current));
            if current.in_creation_longer_than(timeout) && queued() && !self.inner.closed.load(Ordering::Acquire) {
                log::warn!(
                    "plug-in host: a plug-in has been loading for more than {timeout:?}; the plug-ins queued behind it load on a new host thread"
                );
                self.take_over(&current, true);
            }
            return;
        }
        self.inner.wedged.fetch_add(1, Ordering::AcqRel);
        current.log_first(budget, false);
        if self.inner.closed.load(Ordering::Acquire) {
            return;
        }
        self.take_over(&current, false);
    }

    /// The creations queued on `worker` that have not started (read without holding its list).
    fn unstarted(&self, worker: &Worker) -> Vec<Arc<JobCell>> {
        lock(&worker.movable).iter().filter(|c| !c.claimed()).cloned().collect()
    }

    /// Starts a fresh host thread for new creations and moves the creations `current` had not
    /// started to it. `slow`: `current` is held by a slow creation, not wedged; the creations of
    /// modules bound to it stay queued there, since a module's calls all come from one thread
    /// (`module_thread`). A wedged thread hands them all over (ADR 0018 section 5).
    fn take_over(&self, current: &Arc<Worker>, slow: bool) {
        let Some(fresh) = self.start_worker() else {
            *lock(&self.inner.current) = None;
            return;
        };
        let waiting: Vec<_> = std::mem::take(&mut *lock(&current.movable)).into_iter().filter(|c| !c.claimed()).collect();
        let (stay, go): (Vec<_>, Vec<_>) = waiting.into_iter().partition(|c| slow && module_thread::bound_to(&self.inner, c, current));
        if !stay.is_empty() {
            log::info!(
                "plug-in host: {} creation(s) of the plug-in module loading on {} stay queued behind it (one thread per module)",
                stay.len(),
                current.name
            );
            lock(&current.movable).extend(stay);
        }
        for cell in go {
            lock(&fresh.movable).push(Arc::clone(&cell));
            let _ = fresh.send(cell);
        }
    }

    /// Moves the creations `from` had not started to the current thread: `from` is not current
    /// and is wedged, given up on or closed, so a creation queued there (one of a module bound to
    /// it) would wait for a thread that may never run it again. ADR 0018 section 5: creations that
    /// had not started move to the thread that took over; the current thread takes their module
    /// over (`module_thread::take`). With no current thread they fail, so their slots say so.
    fn rehome(&self, from: &Worker) {
        let waiting: Vec<_> = std::mem::take(&mut *lock(&from.movable)).into_iter().filter(|c| !c.claimed()).collect();
        if waiting.is_empty() {
            return;
        }
        let to = lock(&self.inner.current).clone().filter(|c| !std::ptr::eq(&**c, from));
        log::warn!(
            "plug-in host: {} does not respond; {} creation(s) queued on it {}",
            from.name,
            waiting.len(),
            to.as_ref().map_or_else(|| "fail: no host thread takes them".to_owned(), |t| format!("move to {}", t.name))
        );
        for cell in waiting {
            let sent = to.as_ref().is_some_and(|t| {
                lock(&t.movable).push(Arc::clone(&cell));
                t.send(Arc::clone(&cell)).is_ok()
            });
            if !sent {
                drop(cell.take());
            }
        }
    }

    /// How many host threads are wedged now (busy past their budget and not yet returned). The
    /// status line says so while it is not 0; it goes back down when a thread returns.
    #[must_use]
    pub fn wedged(&self) -> usize {
        lock(&self.inner.workers).iter().filter(|w| w.running.load(Ordering::Acquire) && w.is_wedged() && !w.is_abandoned()).count()
    }

    /// How many times a host thread has wedged in this process (returned or not).
    #[must_use]
    pub fn wedges(&self) -> usize {
        self.inner.wedged.load(Ordering::Acquire)
    }

    /// The calls the wedged host threads are stuck in, each naming its plug-in (issue #205): for
    /// the UI's message and the diagnostics report. Empty while every thread responds.
    #[must_use]
    pub fn stuck(&self) -> Vec<StuckCall> {
        lock(&self.inner.workers).iter().filter_map(|w| w.stuck()).collect()
    }

    /// Ends hosting: no new jobs; each live, responsive host thread closes its job gate, drops
    /// its instances' handles, runs the shutdown hook and ends. Waits at most `timeout` in all; a
    /// thread still inside a plug-in is left behind. True when every thread finished in time.
    ///
    /// True promises that every thread it waited for has closed its gate (issue #420): a job
    /// sent to such a thread afterwards (an instance dropped late) is refused and leaked by its
    /// sender, never run and never dropped on the thread, whose plug-in modules have exited.
    pub fn shutdown(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let workers: Vec<_> = lock(&self.inner.workers).clone();
        let mut pending = Vec::new();
        for w in workers.iter().filter(|w| w.responsive()) {
            let hook = self.inner.config.hooks.shutdown.clone();
            pending.push(self.submit_to(w, Busy::any(call::SHUTDOWN), move |ctx| {
                // First, so the gate is closed before this job can report done (issue #420).
                if let Some(worker) = &ctx.worker {
                    worker.close();
                }
                // Before the clear: a destructor that panics there still ends the loop (issue #425).
                ctx.exit = true;
                ctx.entries.clear();
                ctx.count_hosted();
                if let Some(h) = hook {
                    h();
                }
            }));
        }
        self.inner.closed.store(true, Ordering::Release);
        let mut all = true;
        for p in pending {
            all &= p.wait(deadline.saturating_duration_since(Instant::now())).is_some();
        }
        all
    }
}

/// The process's plug-in host, started on first use with [`Hooks::formats`] and the defaults.
pub fn shared() -> &'static Host {
    shared_cell().get_or_init(|| Host::new(Config { hooks: Hooks::formats(), ..Config::default() }))
}

fn shared_cell() -> &'static OnceLock<Host> {
    static HOST: OnceLock<Host> = OnceLock::new();
    &HOST
}

/// Shuts the process's plug-in host down if it was started (see [`Host::shutdown`]). Call it at
/// exit once the instances are gone, before the main thread's own module exits.
pub fn shutdown_shared(timeout: Duration) -> bool {
    shared_cell().get().is_none_or(|h| h.shutdown(timeout))
}

#[cfg(test)]
mod editor_capability_tests;

#[cfg(test)]
mod lib_tests;
