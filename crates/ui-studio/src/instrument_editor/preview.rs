//! The worker behind a hero well's rendered picture (#326 job 326-W, shared since #778): the
//! Macro Oscillator's cycle and the Resonator's strike are rendered from the parameters off the
//! audio thread, never scoped from the played output.
//!
//! - **The request** is everything the picture depends on ([`Render`]); a panel builds it every
//!   frame and sends it only when it differs from the last one it sent for that instance.
//! - **The worker:** one thread per kind of picture, owned by the editor state and started on first
//!   use. It renders the newest request per instance (an older one still queued is dropped), stores
//!   the result and asks for a repaint. The panel never waits: it draws the last result it has. The
//!   thread ends when the app drops the editor state (its channel closes).
//! - **The budget** is the render's own: each kind bounds its work per request (one cycle, a 50 ms
//!   burst, a strike of at most four seconds).
//! - In unit tests the render runs inline at the request, so a test reads the result in the same
//!   frame, with no thread and no waiting.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};

/// A request a worker renders.
pub trait Render: Clone + PartialEq + Send + 'static {
    /// The rendered picture.
    type Out: Send + 'static;
    /// The worker thread's name.
    const THREAD: &'static str;
    /// Renders the request (allocates; never on the audio thread).
    fn render(&self) -> Self::Out;
}

/// A worker's state: its channel, what was last sent and the last result per instance (by uid).
pub struct Worker<R: Render> {
    tx: Option<Sender<(u64, R)>>,
    done: Arc<Mutex<HashMap<u64, R::Out>>>,
    sent: HashMap<u64, R>,
    shown: HashMap<u64, R::Out>,
}

impl<R: Render> Default for Worker<R> {
    fn default() -> Self {
        Worker { tx: None, done: Arc::default(), sent: HashMap::new(), shown: HashMap::new() }
    }
}

impl<R: Render> std::fmt::Debug for Worker<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Preview").field("running", &self.tx.is_some()).field("sent", &self.sent.len()).finish_non_exhaustive()
    }
}

impl<R: Render> Worker<R> {
    /// Sends `req` for instance `uid` when it differs from the last one sent, takes in any result
    /// the worker finished, and returns the last result for `uid` (`None` before the first).
    pub fn show(&mut self, ctx: &egui::Context, uid: u64, req: R) -> Option<&R::Out> {
        if self.sent.get(&uid) != Some(&req) {
            self.sent.insert(uid, req.clone());
            self.send(ctx, uid, req);
        }
        if let Ok(mut done) = self.done.lock() {
            self.shown.extend(done.drain());
        }
        self.shown.get(&uid)
    }

    /// The request last sent for `uid`.
    #[must_use]
    pub fn sent(&self, uid: u64) -> Option<R> {
        self.sent.get(&uid).cloned()
    }

    #[cfg(test)]
    fn send(&mut self, _ctx: &egui::Context, uid: u64, req: R) {
        // Unit tests render inline: the result is there in the same frame, no thread, no waiting.
        if let Ok(mut done) = self.done.lock() {
            done.insert(uid, req.render());
        }
    }

    #[cfg(not(test))]
    fn send(&mut self, ctx: &egui::Context, uid: u64, req: R) {
        if let Some(tx) = &self.tx
            && tx.send((uid, req.clone())).is_ok()
        {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let done = Arc::clone(&self.done);
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new().name(R::THREAD.into()).spawn(move || work(&rx, &done, &ctx));
        if spawned.is_ok() && tx.send((uid, req)).is_ok() {
            self.tx = Some(tx);
        }
    }
}

/// The newest request per instance among `queued` and whatever else waits in `rx`.
pub fn latest<R>(queued: &mut HashMap<u64, R>, rx: &Receiver<(u64, R)>) {
    for (uid, req) in rx.try_iter() {
        queued.insert(uid, req);
    }
}

/// The worker: waits for a request, renders the newest per instance, stores and repaints (a result
/// a newer request overtook is dropped); ends when the channel closes.
#[cfg_attr(test, allow(dead_code))]
fn work<R: Render>(rx: &Receiver<(u64, R)>, done: &Mutex<HashMap<u64, R::Out>>, ctx: &egui::Context) {
    let mut queued = HashMap::new();
    while let Ok((uid, req)) = rx.recv() {
        queued.insert(uid, req);
        latest(&mut queued, rx);
        while let Some(uid) = queued.keys().next().copied() {
            let Some(req) = queued.remove(&uid) else { break };
            let r = req.render();
            // A newer request for the instance that came in during the render drops this result:
            // the panel keeps the previous one until the newer render lands.
            latest(&mut queued, rx);
            if queued.contains_key(&uid) {
                continue;
            }
            if let Ok(mut d) = done.lock() {
                d.insert(uid, r);
            }
            ctx.request_repaint();
        }
    }
}
