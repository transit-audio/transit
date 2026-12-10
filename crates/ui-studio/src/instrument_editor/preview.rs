//! The worker behind a hero well's rendered picture (#326 job 326-W, shared since #778): the
//! Macro Oscillator's cycle and the Resonator's strike are rendered from the parameters off the
//! audio thread, never scoped from the played output.
//!
//! - **The request** is everything the picture depends on ([`Render`]); a panel builds it every
//!   frame and posts it only when it differs from the last one it posted for that instance.
//! - **The mailbox** ([`Inbox`]) holds at most one waiting request per instance: a newer request
//!   for the same editor replaces the waiting one, so dragging a knob never grows a queue. It is
//!   bounded by the number of open editors of that kind.
//! - **Fairness:** the editors with a waiting request are served first come, first served. A
//!   newer request replacing a waiting one keeps that editor's place in line, and a request posted
//!   while that editor's own render is in hand goes behind the editors already waiting, so a busy
//!   editor cannot starve another: with `n` editors waiting, each one's newest request renders
//!   within the next `n` renders.
//! - **The worker:** one thread per kind of picture, owned by the editor state. It starts when a
//!   request waits and none is running, renders the waiting requests one at a time, stores each
//!   result (unless its editor closed) and asks for a repaint.
//!   The panel does not wait for a render to finish. It locks the completed-results map to collect results, then draws the last result available.
//! - **Following a drag:** a render is stored even when a newer request for its editor arrived
//!   while it rendered (#778: a drag posts one during every render, and discarding them froze the
//!   picture until the pointer paused). The newer request renders on that editor's next turn and
//!   replaces it, so the picture trails the pointer by one render and lands on the newest request:
//!   renders of one editor finish in the order they were posted, and a stored result always comes
//!   from a request newer than the one shown before it. The readouts that describe the picture are
//!   read from the result (the Macro Oscillator's note and kind from the rendered request, the
//!   Resonator's window from the rendered strike), so they match the picture while it trails; the
//!   model and chord names follow the controls, as before.
//! - **Only whole renders are shown:** a render overtaken by a newer request runs to its end. A
//!   picture cut short is not the request's picture (a strike cut at 0.4 s drew a ring that stopped
//!   dead under a four-second window while a pad was dragged), so the picture during a drag is
//!   always a whole render, at most one render old. While it renders, the worker tells the render
//!   through [`Render::render_until`] whether its editor closed (or the owner is gone); a kind whose
//!   render runs in steps (the Resonator's strike) then ends at its next step, and a render told to
//!   stop is discarded, never stored.
//! - **Starting:** taking a request in and making sure a thread runs are separate steps. Every
//!   [`Worker::show`] checks, whether or not its request changed, that a thread runs while a
//!   request waits. If the thread cannot be started, the request stays waiting and the panel asks
//!   for another frame within [`RETRY`]; the next frame's `show` tries again. So a start is tried at
//!   most once per `show` call (one per open editor per frame), never in a loop, and the tries stop
//!   once a thread runs or nothing waits (its editor closed).
//! - **Lifetime:** closing an editor ([`Worker::retain`], from the device window's end of frame)
//!   drops its waiting request, its cached results and any result still rendering for it. The
//!   thread ends when no editor of its kind is open and nothing waits, and when the editor state is
//!   dropped (app shutdown): then it finishes the render in hand, if any, discards it and ends.
//!   Nothing joins it, so closing does not wait for a render; a render in hand is bounded by its
//!   kind's budget. The panel and the thread share the mailbox and the results under mutexes, each
//!   held only briefly (the render runs outside them), so the UI can wait that long for a lock.
//! - **The budget** is the render's own: each kind bounds its work per request (one cycle, a 50 ms
//!   burst, a strike of at most four seconds).
//! - **Determinism** is repeatability on one platform and build: the same request renders the same
//!   values there, not necessarily bit-identical values on another platform.
//! - In unit tests the render runs inline at the request, through the same mailbox, so a test reads
//!   the result in the same frame, with no thread and no waiting; a test that posts while a render
//!   is in hand uses a worker that spawns the real thread ([`Worker::threaded`]).

use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
#[cfg(test)]
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// How soon the panel asks for another frame after the worker thread could not be started, so the
/// next `show` tries again even when nothing else repaints.
pub const RETRY: Duration = Duration::from_millis(500);

/// A request a worker renders.
pub trait Render: Clone + PartialEq + Send + 'static {
    /// The rendered picture.
    type Out: Send + 'static;
    /// The worker thread's name.
    const THREAD: &'static str;
    /// Renders the request (allocates; never on the audio thread).
    fn render(&self) -> Self::Out;

    /// Renders the request, ending early when `stop` returns `true` (its editor closed, or the
    /// owner is gone) if the kind can: the default renders it whole. A render told to stop is
    /// discarded, never shown.
    fn render_until(&self, stop: &dyn Fn() -> bool) -> Self::Out {
        let _ = stop;
        self.render()
    }
}

/// The worker's mailbox: the waiting requests (one per instance), the order the instances with a
/// waiting request are served in, the instances whose results are still wanted, whether the thread
/// runs, and whether the owner is gone. The worker's whole policy lives here, so the tests drive it
/// step by step without a thread or a clock.
#[derive(Debug)]
pub struct Inbox<R> {
    waiting: HashMap<u64, R>,
    /// The instances with a waiting request, each once, first come first served.
    order: VecDeque<u64>,
    wanted: HashSet<u64>,
    running: bool,
    closed: bool,
}

impl<R> Default for Inbox<R> {
    fn default() -> Self {
        Inbox { waiting: HashMap::new(), order: VecDeque::new(), wanted: HashSet::new(), running: false, closed: false }
    }
}

/// What the worker does next.
#[derive(Debug, PartialEq)]
pub enum Step<R> {
    /// Render this instance's request.
    Render(u64, R),
    /// Nothing waits, but an editor is open: wait for a request.
    Wait,
    /// No editor is open, or the owner is gone: the thread ends.
    Exit,
}

impl<R> Inbox<R> {
    /// Takes `req` in for `uid`: it replaces a request still waiting for that instance, which keeps
    /// its place in line; otherwise the instance joins the end of the line. Starting a thread is a
    /// separate step ([`Inbox::claim_start`]).
    pub fn post(&mut self, uid: u64, req: R) {
        if self.closed {
            return;
        }
        if self.waiting.insert(uid, req).is_none() {
            self.order.push_back(uid);
        }
        self.wanted.insert(uid);
    }

    /// Whether the caller must start a thread now: a request waits and no thread runs (or has been
    /// asked to start). A `true` marks the thread as running; when the start fails the caller says
    /// so with [`Inbox::start_failed`].
    pub fn claim_start(&mut self) -> bool {
        if self.closed || self.running || self.waiting.is_empty() {
            return false;
        }
        self.running = true;
        true
    }

    /// The thread claimed by [`Inbox::claim_start`] could not be started: the requests stay waiting
    /// and the next claim tries again.
    pub fn start_failed(&mut self) {
        self.running = false;
    }

    /// The editor of `uid` closed: its waiting request and its place in line go, and a render in
    /// hand for it is not stored.
    pub fn forget(&mut self, uid: u64) {
        if self.waiting.remove(&uid).is_some() {
            self.order.retain(|u| *u != uid);
        }
        self.wanted.remove(&uid);
    }

    /// The owner is gone: nothing more is rendered or stored.
    pub fn close(&mut self) {
        self.closed = true;
        self.waiting.clear();
        self.order.clear();
        self.wanted.clear();
    }

    /// The worker's next step (the instance first in line); an `Exit` marks the thread as stopped,
    /// so a later request starts one.
    pub fn next(&mut self) -> Step<R> {
        if !self.closed {
            while let Some(uid) = self.order.pop_front() {
                if let Some(req) = self.waiting.remove(&uid) {
                    return Step::Render(uid, req);
                }
            }
        }
        if self.closed || self.wanted.is_empty() {
            self.running = false;
            return Step::Exit;
        }
        Step::Wait
    }

    /// Whether a render of `uid` that just finished is stored: yes while its editor is open, even
    /// when a newer request for it arrived during the render (that one renders on that editor's next
    /// turn and replaces it, so a drag shows a picture one render behind the pointer instead of
    /// none); not when its editor closed or the owner is gone.
    #[must_use]
    pub fn keep(&self, uid: u64) -> bool {
        !self.closed && self.wanted.contains(&uid)
    }

    /// The requests waiting (at most one per instance; for the tests).
    #[cfg(test)]
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.waiting.len()
    }

    /// The instances in line, first served first (for the tests).
    #[cfg(test)]
    #[must_use]
    pub fn order(&self) -> Vec<u64> {
        self.order.iter().copied().collect()
    }

    /// Whether the worker thread runs (or has been claimed to start).
    #[must_use]
    pub fn running(&self) -> bool {
        self.running
    }
}

/// Tests: the points where the worker thread tells a probe what it does with a request, so a test
/// can hold the thread there and drive a real render step by step (no clock).
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Probe {
    /// The render in hand asks whether to stop (a kind that renders in steps asks after each).
    Asked,
    /// The render's result was stored for the panel to collect.
    Stored,
}

/// Tests: a probe the worker thread calls at each [`Probe`] point.
#[cfg(test)]
pub type ProbeFn<R> = Arc<dyn Fn(Probe, &R) + Send + Sync>;

/// What the panel and the worker thread share.
struct Shared<R: Render> {
    inbox: Mutex<Inbox<R>>,
    wake: Condvar,
    /// The completed results not yet collected by the panel. Lock order: `inbox`, then `done`.
    done: Mutex<HashMap<u64, R::Out>>,
    /// Tests: the probe the worker thread calls, if any.
    #[cfg(test)]
    probe: Option<ProbeFn<R>>,
}

impl<R: Render> Default for Shared<R> {
    fn default() -> Self {
        Shared {
            inbox: Mutex::new(Inbox::default()),
            wake: Condvar::new(),
            done: Mutex::new(HashMap::new()),
            #[cfg(test)]
            probe: None,
        }
    }
}

impl<R: Render> Shared<R> {
    /// Tests: tells the probe, if any.
    #[cfg(test)]
    fn probe(&self, p: Probe, req: &R) {
        if let Some(f) = &self.probe {
            f(p, req);
        }
    }
}

/// A worker's state: the shared mailbox and results, what was last posted and the last result
/// collected per instance (by uid).
pub struct Worker<R: Render> {
    shared: Arc<Shared<R>>,
    sent: HashMap<u64, R>,
    shown: HashMap<u64, R::Out>,
    /// Tests: how many of the next thread starts fail.
    #[cfg(test)]
    fail_starts: u32,
    /// Tests: how many times a failed start asked for a retry frame.
    #[cfg(test)]
    retries: u32,
    /// Tests: starts spawn the real worker thread instead of rendering inline.
    #[cfg(test)]
    threaded: bool,
}

impl<R: Render> Default for Worker<R> {
    fn default() -> Self {
        Worker {
            shared: Arc::default(),
            sent: HashMap::new(),
            shown: HashMap::new(),
            #[cfg(test)]
            fail_starts: 0,
            #[cfg(test)]
            retries: 0,
            #[cfg(test)]
            threaded: false,
        }
    }
}

impl<R: Render> std::fmt::Debug for Worker<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let running = self.shared.inbox.lock().is_ok_and(|i| i.running());
        f.debug_struct("Preview").field("running", &running).field("sent", &self.sent.len()).finish_non_exhaustive()
    }
}

impl<R: Render> Drop for Worker<R> {
    /// The owner is gone (app shutdown): the thread finishes the render in hand, if any, discards
    /// it and ends. Nothing joins it.
    fn drop(&mut self) {
        if let Ok(mut inbox) = self.shared.inbox.lock() {
            inbox.close();
        }
        self.shared.wake.notify_all();
    }
}

impl<R: Render> Worker<R> {
    /// Posts `req` for instance `uid` when it differs from the last one posted, makes sure a thread
    /// runs while a request waits (changed or not: a start that failed is tried again here), takes
    /// in any result the worker finished, and returns the last result for `uid` (`None` before the
    /// first).
    pub fn show(&mut self, ctx: &egui::Context, uid: u64, req: R) -> Option<&R::Out> {
        if self.sent.get(&uid) != Some(&req) {
            self.sent.insert(uid, req.clone());
            self.post(uid, req);
        }
        self.ensure_running(ctx);
        if let Ok(mut done) = self.shared.done.lock() {
            self.shown.extend(done.drain());
        }
        self.shown.get(&uid)
    }

    /// The request last posted for `uid`.
    #[must_use]
    pub fn sent(&self, uid: u64) -> Option<R> {
        self.sent.get(&uid).cloned()
    }

    /// Keeps only the instances `open` says are open: every other instance's waiting request,
    /// cached results and record of what was posted go, and a render in hand for it is not stored.
    pub fn retain(&mut self, open: impl Fn(u64) -> bool) {
        let mut gone: Vec<u64> = self.sent.keys().chain(self.shown.keys()).copied().filter(|u| !open(*u)).collect();
        if let Ok(done) = self.shared.done.lock() {
            gone.extend(done.keys().copied().filter(|u| !open(*u)));
        }
        if gone.is_empty() {
            return;
        }
        if let Ok(mut inbox) = self.shared.inbox.lock() {
            for uid in &gone {
                inbox.forget(*uid);
            }
            if let Ok(mut done) = self.shared.done.lock() {
                done.retain(|u, _| open(*u));
            }
        }
        // A thread waiting with no editor left open wakes and ends.
        self.shared.wake.notify_all();
        self.sent.retain(|u, _| open(*u));
        self.shown.retain(|u, _| open(*u));
    }

    /// Whether anything is kept for `uid`: a posted request, a cached or uncollected result, or a
    /// waiting request (for the tests).
    #[cfg(test)]
    #[must_use]
    pub fn holds(&self, uid: u64) -> bool {
        let done = self.shared.done.lock().is_ok_and(|d| d.contains_key(&uid));
        let waiting = self.shared.inbox.lock().is_ok_and(|i| i.waiting.contains_key(&uid) || i.wanted.contains(&uid));
        self.sent.contains_key(&uid) || self.shown.contains_key(&uid) || done || waiting
    }

    /// Tests: the next `n` thread starts fail.
    #[cfg(test)]
    pub fn fail_next_starts(&mut self, n: u32) {
        self.fail_starts = n;
    }

    /// Tests: how many times a failed start asked for a retry frame.
    #[cfg(test)]
    #[must_use]
    pub fn retries(&self) -> u32 {
        self.retries
    }

    /// Whether a request waits in the mailbox for `uid` (for the tests).
    #[cfg(test)]
    #[must_use]
    pub fn waiting(&self, uid: u64) -> bool {
        self.shared.inbox.lock().is_ok_and(|i| i.waiting.contains_key(&uid))
    }

    /// Takes `req` in for `uid` and wakes a waiting thread.
    fn post(&mut self, uid: u64, req: R) {
        if let Ok(mut inbox) = self.shared.inbox.lock() {
            inbox.post(uid, req);
        }
        self.shared.wake.notify_all();
    }

    /// Starts a thread when a request waits and none runs. A start that fails leaves the request
    /// waiting and asks for a frame within [`RETRY`], whose `show` tries again.
    fn ensure_running(&mut self, ctx: &egui::Context) {
        let claimed = self.shared.inbox.lock().is_ok_and(|mut i| i.claim_start());
        if claimed && !self.start(ctx) {
            if let Ok(mut inbox) = self.shared.inbox.lock() {
                inbox.start_failed();
            }
            #[cfg(test)]
            {
                self.retries += 1;
            }
            ctx.request_repaint_after(RETRY);
        }
    }

    /// Tests: a worker whose starts spawn the real thread, so a test can post while a render is in
    /// hand (its render signals and waits on the test).
    #[cfg(test)]
    #[must_use]
    pub fn threaded() -> Self {
        let mut w = Worker::default();
        w.threaded = true;
        w
    }

    /// Tests: a [`Worker::threaded`] worker whose thread calls `probe` at each [`Probe`] point.
    #[cfg(test)]
    #[must_use]
    pub fn probed(probe: ProbeFn<R>) -> Self {
        let mut w = Worker::threaded();
        w.shared = Arc::new(Shared { probe: Some(probe), ..Shared::default() });
        w
    }

    /// Unit tests run the thread's loop inline, through the same mailbox, until nothing waits: the
    /// result is there in the same frame, no thread, no waiting. `fail_next_starts` makes a start
    /// fail; a [`Worker::threaded`] worker spawns the real thread.
    #[cfg(test)]
    fn start(&mut self, ctx: &egui::Context) -> bool {
        if self.fail_starts > 0 {
            self.fail_starts -= 1;
            return false;
        }
        if self.threaded {
            return self.spawn(ctx);
        }
        let Ok(mut inbox) = self.shared.inbox.lock() else { return false };
        while let Step::Render(uid, req) = inbox.next() {
            let r = req.render();
            if inbox.keep(uid)
                && let Ok(mut done) = self.shared.done.lock()
            {
                done.insert(uid, r);
            }
        }
        // The inline "thread" ends here; the next waiting request starts it again.
        inbox.running = false;
        true
    }

    /// Starts the worker thread; `false` when the system cannot start one.
    #[cfg(not(test))]
    fn start(&mut self, ctx: &egui::Context) -> bool {
        self.spawn(ctx)
    }

    /// Spawns the worker thread; `false` when the system cannot start one.
    fn spawn(&self, ctx: &egui::Context) -> bool {
        let shared = Arc::clone(&self.shared);
        let ctx = ctx.clone();
        std::thread::Builder::new().name(R::THREAD.into()).spawn(move || work(&shared, &ctx)).is_ok()
    }
}

/// The newest request per instance among `queued` and whatever else waits in `rx`: the mailbox's
/// rule (a newer request for an instance replaces the waiting one), over a channel. The Macro
/// Oscillator's worker test reads it.
#[cfg(test)]
pub fn latest<R>(queued: &mut HashMap<u64, R>, rx: &Receiver<(u64, R)>) {
    for (uid, req) in rx.try_iter() {
        queued.insert(uid, req);
    }
}

/// The worker thread: takes the next waiting request, renders it outside the lock (ended early and
/// discarded when its editor closes meanwhile), stores it when it is still wanted and repaints;
/// waits while an editor is open and nothing waits; ends when no editor is open or the owner is
/// gone.
fn work<R: Render>(shared: &Shared<R>, ctx: &egui::Context) {
    let Ok(mut inbox) = shared.inbox.lock() else { return };
    loop {
        match inbox.next() {
            Step::Render(uid, req) => {
                drop(inbox);
                let stopped = Cell::new(false);
                let r = req.render_until(&|| {
                    #[cfg(test)]
                    shared.probe(Probe::Asked, &req);
                    let stop = shared.inbox.lock().map_or(true, |i| !i.keep(uid));
                    stopped.set(stopped.get() || stop);
                    stop
                });
                let Ok(guard) = shared.inbox.lock() else { return };
                inbox = guard;
                // A render told to stop may be cut short: it is never stored, so the panel only
                // ever draws whole renders.
                if !stopped.get() && inbox.keep(uid) {
                    // Stored under both locks (an editor closing meanwhile takes them in the same
                    // order); the result it replaces is dropped and the repaint asked for after
                    // them, so the panel never waits on the worker's deallocation or on egui.
                    let stored = shared.done.lock().ok().map(|mut done| done.insert(uid, r));
                    drop(inbox);
                    if stored.is_some() {
                        ctx.request_repaint();
                        #[cfg(test)]
                        shared.probe(Probe::Stored, &req);
                    }
                    drop(stored);
                    let Ok(guard) = shared.inbox.lock() else { return };
                    inbox = guard;
                }
            }
            Step::Wait => {
                let Ok(guard) = shared.wake.wait(inbox) else { return };
                inbox = guard;
            }
            Step::Exit => return,
        }
    }
}
