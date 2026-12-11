//! Offline instances and the offline servicing entry (ADR 0018, amendment 2026-12-09, sections
//! E.3 and F.1).
//!
//! An instance an offline render processes is adopted as **offline** ([`Ctx::adopt_offline`]): it
//! is wrapped like any adopted instance (its destruction goes back to the thread that made it),
//! it keeps no editor, and its format marks it so that the host thread's ticks, the live-instance
//! walks and editor idles never service it. Between two slices, at a block boundary, a render whose
//! instances have main-thread requests pending ([`transit_dsp::Plugin::main_thread_requests_pending`])
//! asks for one offline service of them ([`Host::service_offline`]):
//!
//! - The request is split by the thread that made each instance (until the single main thread of
//!   section F, a render's instances can live on two host threads), one entry per thread, and the
//!   results come back in the order the instances were given.
//! - A host thread runs the entries waiting at the top of its loop, at most one per render per
//!   turn, before its next job, outside any host-call scope, so the formats' services are not
//!   deferred as they would be inside an ordinary job. Each native call a service makes enters the
//!   scope itself (the formats' `plugin/offline.rs`), so a plug-in that pumps the message loop in
//!   one reaches no servicing. An entry is one busy section labeled with its plug-ins, on the
//!   request timeout (decision 5); past it the thread is wedged as for any section.
//! - Each instance's result is [`OfflineServiced::Done`] or [`OfflineServiced::Failed`], never
//!   waiting: the formats restart a plug-in directly on its main thread, acting as its audio thread
//!   while the render processes nothing (no park handshake, no faded silence).
//! - On an inline host the entry goes to the plug-in main thread's queue (module `main_thread`).
//! - Dropping the returned [`OfflineServicing`] before its entries started withdraws them.

use crate::*;
use transit_dsp::OfflineServiced;

/// One offline render, as the entry order knows it: a host thread runs at most one servicing
/// entry of a render per turn of its loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RenderId(u64);

impl RenderId {
    /// A render id no other render in this process has.
    #[must_use]
    pub fn new() -> RenderId {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        RenderId(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl Default for RenderId {
    fn default() -> Self {
        RenderId::new()
    }
}

/// A render's handle to an instance it adopted offline ([`Ctx::adopt_offline`]), to name it in a
/// [`Host::service_offline`]. It reaches only the host's side of the instance (its handles on its
/// thread), never the plug-in; dropping the last one lets those handles go on that thread.
#[derive(Clone)]
pub struct OfflineInstance {
    token: Arc<hosted::Token>,
}

impl OfflineInstance {
    /// The plug-in's name.
    #[must_use]
    pub fn name(&self) -> &str {
        self.token.name()
    }
}

/// One offline servicing entry: the instances of one render that one host thread made.
pub(crate) struct Entry {
    render: RenderId,
    keys: Vec<u64>,
    busy: Busy,
    slot: Arc<Slot<Vec<OfflineServiced>>>,
}

impl Entry {
    /// Settles an entry that will never run (its thread is gone or closed).
    pub(crate) fn fail(&self) {
        if self.slot.state.compare_exchange(QUEUED, FAILED, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            self.slot.done.notify_all();
        }
    }
}

/// Runs the entries waiting on a host thread, at most one per render (ADR 0018 F.1): the others
/// stay for the next turn, in order.
pub(crate) fn run_entries(worker: &Worker, ctx: &mut Ctx, entries: &mut std::collections::VecDeque<Arc<Entry>>) {
    let mut served: Vec<RenderId> = Vec::new();
    let mut i = 0;
    while i < entries.len() {
        if entries.get(i).is_some_and(|e| served.contains(&e.render)) {
            i += 1;
            continue;
        }
        let Some(entry) = entries.remove(i) else { break };
        served.push(entry.render);
        let _ran = run_entry(Some(worker), ctx, &entry);
    }
}

/// Runs one entry (outside any host-call scope), as one busy section of `worker` when the host has
/// threads. False when it was withdrawn before it started.
pub(crate) fn run_entry(worker: Option<&Worker>, ctx: &mut Ctx, entry: &Entry) -> bool {
    let slot = &entry.slot;
    if slot.state.compare_exchange(QUEUED, RUNNING, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return false;
    }
    *lock(&slot.started) = Some(Instant::now());
    let mut run = || ctx.service_offline(&entry.keys);
    let results = match worker {
        Some(w) => w.busy_as(Section::Job, entry.busy.clone(), run),
        None => run(),
    };
    *lock(&slot.value) = Some(results);
    slot.state.store(DONE, Ordering::Release);
    slot.done.notify_all();
    seams::loop_step(seams::STEP_OFFLINE);
    true
}

impl Ctx {
    /// [`Ctx::adopt`] for an instance an offline render will process (ADR 0018 E.1, E.3): the
    /// returned plug-in forwards to it and its drop destroys it on this thread, as for any adopted
    /// instance; it keeps no editor; the format marks it offline, so this thread's ticks never
    /// service it; and the returned [`OfflineInstance`] names it in [`Host::service_offline`].
    /// Call it in the job that made (and restored and prepared) the instance. The handle is `None`
    /// only for a context no host hands out.
    pub fn adopt_offline(&mut self, plugin: Box<dyn Plugin>) -> (Box<dyn Plugin>, Option<OfflineInstance>) {
        match self.adopt_as(plugin, true) {
            Ok((plugin, token)) => (plugin, Some(OfflineInstance { token })),
            Err(plugin) => (plugin, None),
        }
    }

    /// One offline service of the instances `keys` name, in order: Done when the instance has no
    /// service (a format without main-thread requests) or answered them all, Failed when its
    /// service failed or panicked or the instance is gone.
    pub(crate) fn service_offline(&mut self, keys: &[u64]) -> Vec<OfflineServiced> {
        keys.iter()
            .map(|key| {
                let Some(local) = self.entries.get_mut(key) else { return OfflineServiced::Failed };
                let Some(service) = local.offline.as_mut() else { return OfflineServiced::Done };
                catch_unwind(AssertUnwindSafe(|| service.service())).unwrap_or_else(|_| {
                    log::error!("plug-in host: {} panicked in its offline service", local.name);
                    OfflineServiced::Failed
                })
            })
            .collect()
    }
}

impl Host {
    /// Asks the plug-in main thread for one offline service of `instances` (ADR 0018 E.3), for the
    /// offline render `render`, and returns the result to poll: one [`OfflineServiced`] per
    /// instance, in the order given. The render processes nothing until it has the result, and
    /// renders at least one slice before it asks again. Never runs on the calling thread unless
    /// that is the instances' main thread (an inline host's UI thread).
    pub fn service_offline(&self, render: RenderId, instances: &[OfflineInstance]) -> OfflineServicing {
        // One entry per thread that made instances, in the order the threads first appear.
        let mut groups: Vec<(Arc<Worker>, Vec<usize>)> = Vec::new();
        for (i, inst) in instances.iter().enumerate() {
            let worker = inst.token.worker();
            match groups.iter_mut().find(|(w, _)| Arc::ptr_eq(w, worker)) {
                Some((_, list)) => list.push(i),
                None => groups.push((Arc::clone(worker), vec![i])),
            }
        }
        let parts = groups
            .into_iter()
            .map(|(worker, indices)| {
                let names: Vec<&str> = indices.iter().filter_map(|&i| instances.get(i)).map(OfflineInstance::name).collect();
                let busy = Busy { plugin: Arc::from(names.join(", ")), call: call::OFFLINE_SERVICE };
                let keys = indices.iter().filter_map(|&i| instances.get(i)).map(|inst| inst.token.key()).collect();
                let slot = Arc::new(Slot { state: AtomicU8::new(QUEUED), started: Mutex::new(None), value: Mutex::new(None), done: Condvar::new() });
                let entry = Arc::new(Entry { render, keys, busy, slot: Arc::clone(&slot) });
                if self.inner.closed.load(Ordering::Acquire) || !worker.send_msg(Msg::Offline(Arc::clone(&entry))) {
                    entry.fail();
                }
                main_thread::after_send(&self.inner);
                Part {
                    indices,
                    worker,
                    pending: Pending { slot, cell: None, host: self.clone(), budget: Some(self.inner.config.timeout) },
                    results: None,
                }
            })
            .collect();
        OfflineServicing { parts, len: instances.len() }
    }

    /// Test seam (H.2's negative control): the same service sent as an ordinary job, which runs
    /// inside the host-call scope, so the formats defer it and service nothing.
    #[cfg(feature = "testing")]
    #[doc(hidden)]
    pub fn service_offline_as_job(&self, instance: &OfflineInstance) -> Pending<Vec<OfflineServiced>> {
        let key = instance.token.key();
        self.submit_to(instance.token.worker(), Busy::any(call::REQUEST), move |ctx| ctx.service_offline(&[key]))
    }
}

/// The part of an [`OfflineServicing`] one host thread runs.
struct Part {
    indices: Vec<usize>,
    /// The thread that runs it (the instances' creating thread).
    worker: Arc<Worker>,
    pending: Pending<Vec<OfflineServiced>>,
    results: Option<Vec<OfflineServiced>>,
}

impl Drop for Part {
    /// Not started: withdrawn (its thread skips it).
    fn drop(&mut self) {
        let slot = &self.pending.slot;
        if slot.state.compare_exchange(QUEUED, FAILED, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            slot.done.notify_all();
        }
    }
}

/// The result of a [`Host::service_offline`], to poll (once per frame on the UI thread, or between
/// short waits elsewhere). Dropping it before its entries start withdraws them.
pub struct OfflineServicing {
    parts: Vec<Part>,
    len: usize,
}

impl OfflineServicing {
    /// Non-blocking. [`Status::Ready`] with one result per instance once every thread answered;
    /// [`Status::Stuck`] while an entry runs past the request timeout (its thread is wedged);
    /// [`Status::Failed`] when a thread is gone or shut down.
    pub fn poll(&mut self) -> Status<Vec<OfflineServiced>> {
        let (mut waiting, mut running, mut stuck) = (false, false, false);
        for part in &mut self.parts {
            if part.results.is_some() {
                continue;
            }
            match part.pending.poll() {
                Status::Ready(v) => part.results = Some(v),
                Status::Waiting { running: r } => {
                    waiting = true;
                    running |= r;
                }
                Status::Stuck => stuck = true,
                Status::Failed => return Status::Failed,
            }
        }
        if stuck {
            return Status::Stuck;
        }
        if waiting {
            return Status::Waiting { running };
        }
        let mut out = vec![OfflineServiced::Failed; self.len];
        for part in &self.parts {
            for (&i, &r) in part.indices.iter().zip(part.results.iter().flatten()) {
                if let Some(o) = out.get_mut(i) {
                    *o = r;
                }
            }
        }
        Status::Ready(out)
    }

    /// False while an entry that has not finished sits on a thread that does not answer: wedged in
    /// a section (this entry's or another's, past its budget), parked after a Give up, or closed.
    /// [`OfflineServicing::poll`] reads [`Status::Waiting`] for an entry queued behind such a
    /// section; ADR 0018 E.4 makes that the render's stop all the same (its second class).
    #[must_use]
    pub fn thread_answers(&self) -> bool {
        self.parts.iter().filter(|p| p.results.is_none()).all(|p| p.worker.responsive())
    }

    /// What the thread of the first entry that has not finished runs now (its plug-in and call),
    /// for "Waiting for <plug-in>: <call>"; `None` while that thread is idle or every entry
    /// finished.
    #[must_use]
    pub fn running_now(&self) -> Option<Busy> {
        let part = self.parts.iter().find(|p| p.results.is_none())?;
        part.worker.busy_section().map(|_| part.worker.busy_label())
    }

    /// Blocks until the first entry that has not finished settles, or `max` has passed (see
    /// [`Pending::settle_within`]).
    pub fn settle_within(&self, max: Duration) {
        if let Some(part) = self.parts.iter().find(|p| p.results.is_none()) {
            part.pending.settle_within(max);
        }
    }
}

impl Host {
    /// Whether the thread new creations go to answers (ADR 0018 E.4): false while it is wedged
    /// (a section past its budget that has not returned), parked or closed, or when there is no
    /// such thread. Always true for an inline host. A render whose creation still waits on a thread
    /// that does not answer stops; one that waits behind sections within their budgets keeps
    /// waiting (E.2). Until the single main thread (installment G.3), a creation queued on a
    /// thread that wedges moves to the thread that takes over, which answers.
    #[must_use]
    pub fn creation_thread_answers(&self) -> bool {
        if self.is_inline() {
            return true;
        }
        self.check();
        lock(&self.inner.current).as_ref().is_some_and(|w| w.responsive())
    }

    /// What the thread new creations go to runs now (its plug-in and call), for "Waiting for
    /// <plug-in>: <call>" (ADR 0018 E.2); `None` while it is idle, and for an inline host.
    #[must_use]
    pub fn creation_thread_running(&self) -> Option<Busy> {
        let worker = lock(&self.inner.current).clone()?;
        worker.busy_section().map(|_| worker.busy_label())
    }
}

impl<T> Pending<T> {
    /// Blocks until the job has finished or failed, or `max` has passed, whichever comes first, and
    /// takes nothing: the caller polls next. For an offline render off the UI thread that waits
    /// between checks of its own cancel flag (ADR 0018 E.2: waits of at most 50 ms). Kept here,
    /// beside the offline render's other host queries, rather than beside [`Pending::wait`].
    pub fn settle_within(&self, max: Duration) {
        let value = lock(&self.slot.value);
        if matches!(self.slot.state.load(Ordering::Acquire), QUEUED | RUNNING) {
            // A wake that races the check costs at most `max`.
            let _ = self.slot.done.wait_timeout(value, max);
        }
    }
}
