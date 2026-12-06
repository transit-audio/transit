//! The worker behind a hero well's rendered picture (#326 job 326-W, shared since #778): the
//! Macro Oscillator's cycle and the Resonator's strike are rendered from the parameters off the
//! audio thread, never scoped from the played output.
//!
//! - **The request** is everything the picture depends on ([`Render`]); a panel builds it every
//!   frame and posts it only when it differs from the last one it posted for that instance.
//! - **The mailbox** ([`Inbox`]) holds at most one waiting request per instance: a newer request
//!   for the same editor replaces the waiting one, so dragging a knob never grows a queue. It is
//!   bounded by the number of open editors of that kind.
//! - **The worker:** one thread per kind of picture, owned by the editor state. It starts when a
//!   request arrives and none is running, renders the waiting requests one at a time, stores each
//!   result (unless a newer request for that instance arrived during the render, or its editor
//!   closed) and asks for a repaint.
//!   The panel does not wait for a render to finish. It locks the completed-results map to collect results, then draws the last result available.
//! - **Lifetime:** closing an editor ([`Worker::retain`], from the device window's end of frame)
//!   drops its waiting request, its cached results and any result still rendering for it. The
//!   thread ends when no editor of its kind is open and nothing waits, and when the editor state is
//!   dropped (app shutdown): then it finishes the render in hand, if any, discards it and ends.
//!   Nothing joins it, so closing never blocks the UI; a render in hand is bounded by its kind's
//!   budget.
//! - **The budget** is the render's own: each kind bounds its work per request (one cycle, a 50 ms
//!   burst, a strike of at most four seconds).
//! - **Determinism** is repeatability on one platform and build: the same request renders the same
//!   values there, not necessarily bit-identical values on another platform.
//! - In unit tests the render runs inline at the request, through the same mailbox, so a test reads
//!   the result in the same frame, with no thread and no waiting.

use std::collections::{HashMap, HashSet};
#[cfg(test)]
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Condvar, Mutex};

/// A request a worker renders.
pub trait Render: Clone + PartialEq + Send + 'static {
    /// The rendered picture.
    type Out: Send + 'static;
    /// The worker thread's name.
    const THREAD: &'static str;
    /// Renders the request (allocates; never on the audio thread).
    fn render(&self) -> Self::Out;
}

/// The worker's mailbox: the waiting requests (one per instance), the instances whose results are
/// still wanted, whether the thread runs, and whether the owner is gone. The worker's whole policy
/// lives here, so the tests drive it step by step without a thread or a clock.
#[derive(Debug)]
pub struct Inbox<R> {
    waiting: HashMap<u64, R>,
    wanted: HashSet<u64>,
    running: bool,
    closed: bool,
}

impl<R> Default for Inbox<R> {
    fn default() -> Self {
        Inbox { waiting: HashMap::new(), wanted: HashSet::new(), running: false, closed: false }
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
    /// Posts `req` for `uid`: it replaces a request still waiting for that instance. Returns
    /// whether a thread must be started (none runs).
    pub fn post(&mut self, uid: u64, req: R) -> bool {
        if self.closed {
            return false;
        }
        self.waiting.insert(uid, req);
        self.wanted.insert(uid);
        let start = !self.running;
        self.running = true;
        start
    }

    /// The editor of `uid` closed: its waiting request goes, and a render in hand for it is not
    /// stored.
    pub fn forget(&mut self, uid: u64) {
        self.waiting.remove(&uid);
        self.wanted.remove(&uid);
    }

    /// The owner is gone: nothing more is rendered or stored.
    pub fn close(&mut self) {
        self.closed = true;
        self.waiting.clear();
        self.wanted.clear();
    }

    /// The worker's next step (the lowest instance first); an `Exit` marks the thread as stopped,
    /// so a later post starts one.
    pub fn next(&mut self) -> Step<R> {
        if !self.closed
            && let Some(uid) = self.waiting.keys().min().copied()
            && let Some(req) = self.waiting.remove(&uid)
        {
            return Step::Render(uid, req);
        }
        if self.closed || self.wanted.is_empty() {
            self.running = false;
            return Step::Exit;
        }
        Step::Wait
    }

    /// Whether a render of `uid` that just finished is stored: not when a newer request for it
    /// arrived during the render (that one renders next), when its editor closed, or when the
    /// owner is gone.
    #[must_use]
    pub fn keep(&self, uid: u64) -> bool {
        !self.closed && self.wanted.contains(&uid) && !self.waiting.contains_key(&uid)
    }

    /// The requests waiting (at most one per instance; for the tests).
    #[cfg(test)]
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.waiting.len()
    }

    /// Whether the worker thread runs (or has been asked to start).
    #[must_use]
    pub fn running(&self) -> bool {
        self.running
    }
}

/// What the panel and the worker thread share.
struct Shared<R: Render> {
    inbox: Mutex<Inbox<R>>,
    wake: Condvar,
    /// The completed results not yet collected by the panel. Lock order: `inbox`, then `done`.
    done: Mutex<HashMap<u64, R::Out>>,
}

impl<R: Render> Default for Shared<R> {
    fn default() -> Self {
        Shared { inbox: Mutex::new(Inbox::default()), wake: Condvar::new(), done: Mutex::new(HashMap::new()) }
    }
}

/// A worker's state: the shared mailbox and results, what was last posted and the last result
/// collected per instance (by uid).
pub struct Worker<R: Render> {
    shared: Arc<Shared<R>>,
    sent: HashMap<u64, R>,
    shown: HashMap<u64, R::Out>,
}

impl<R: Render> Default for Worker<R> {
    fn default() -> Self {
        Worker { shared: Arc::default(), sent: HashMap::new(), shown: HashMap::new() }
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
    /// Posts `req` for instance `uid` when it differs from the last one posted, takes in any result
    /// the worker finished, and returns the last result for `uid` (`None` before the first).
    pub fn show(&mut self, ctx: &egui::Context, uid: u64, req: R) -> Option<&R::Out> {
        if self.sent.get(&uid) != Some(&req) {
            self.sent.insert(uid, req.clone());
            self.post(ctx, uid, req);
        }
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

    #[cfg(test)]
    fn post(&mut self, _ctx: &egui::Context, uid: u64, req: R) {
        // Unit tests render inline, through the same mailbox: the result is there in the same
        // frame, no thread, no waiting.
        let Ok(mut inbox) = self.shared.inbox.lock() else { return };
        inbox.post(uid, req);
        while let Step::Render(uid, req) = inbox.next() {
            let r = req.render();
            if inbox.keep(uid)
                && let Ok(mut done) = self.shared.done.lock()
            {
                done.insert(uid, r);
            }
        }
    }

    #[cfg(not(test))]
    fn post(&mut self, ctx: &egui::Context, uid: u64, req: R) {
        let start = match self.shared.inbox.lock() {
            Ok(mut inbox) => inbox.post(uid, req),
            Err(_) => return,
        };
        self.shared.wake.notify_all();
        if start {
            let shared = Arc::clone(&self.shared);
            let ctx = ctx.clone();
            if std::thread::Builder::new().name(R::THREAD.into()).spawn(move || work(&shared, &ctx)).is_err()
                && let Ok(mut inbox) = self.shared.inbox.lock()
            {
                // No thread: the next post tries again.
                inbox.running = false;
            }
        }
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

/// The worker thread: takes the next waiting request, renders it outside the lock, stores it when
/// it is still wanted and repaints; waits while an editor is open and nothing waits; ends when no
/// editor is open or the owner is gone.
#[cfg_attr(test, allow(dead_code))]
fn work<R: Render>(shared: &Shared<R>, ctx: &egui::Context) {
    let Ok(mut inbox) = shared.inbox.lock() else { return };
    loop {
        match inbox.next() {
            Step::Render(uid, req) => {
                drop(inbox);
                let r = req.render();
                let Ok(guard) = shared.inbox.lock() else { return };
                inbox = guard;
                if inbox.keep(uid)
                    && let Ok(mut done) = shared.done.lock()
                {
                    done.insert(uid, r);
                    ctx.request_repaint();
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
