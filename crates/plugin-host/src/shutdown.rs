//! Ending hosting (issue #789): the shutdown is started, then polled once per frame, so the UI keeps
//! painting while a host thread finishes what it is inside (a slow creation the shutdown job waits
//! behind, a destroy, the format's module exits). [`Host::shutdown`] is the same start followed by
//! a blocking wait, for callers with no frame to return to (the command-line tool, a scan child,
//! the emergency paths).

use crate::*;

/// What one unfinished host thread is inside while the shutdown waits for it
/// ([`ShutdownWait::waiting_on`]): its busy label and how long that section has run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    /// The host thread's name (`plugin-host-0`).
    pub thread: String,
    /// The plug-in, as the host names it ([`stuck::ANY_PLUGIN`] for none in particular).
    pub plugin: Arc<str>,
    /// The call ([`call`]): [`call::CREATING`] while the shutdown job waits behind a creation.
    pub call: &'static str,
    /// How long the section has run.
    pub ran: Duration,
}

impl Waiting {
    /// Whether the section names a plug-in (not the shutdown job's own module exits, a tick).
    #[must_use]
    pub fn names_a_plugin(&self) -> bool {
        &*self.plugin != stuck::ANY_PLUGIN
    }

    /// Whether the section is a creation (the shutdown job waits behind a plug-in still loading).
    #[must_use]
    pub fn is_creation(&self) -> bool {
        self.call == call::CREATING
    }

    /// The overrun line for the log: which call of which plug-in a thread is still inside.
    #[must_use]
    pub fn line(&self) -> String {
        format!("plug-in host: {} is still in {} of {} after {} ms at shutdown", self.thread, self.call, self.plugin, self.ran.as_millis())
    }
}

/// One host thread's shutdown job.
struct Thread {
    worker: Arc<Worker>,
    pending: Option<Pending<()>>,
    /// Finished: true when the job ran, false when it failed (panicked, cancelled, thread gone).
    finished: Option<bool>,
}

/// A started shutdown ([`Host::begin_shutdown`]). Dropping it before every thread finished gives up
/// on the unfinished ones: a shutdown job that has not started is cancelled, as the blocking wait
/// did at its timeout.
pub struct ShutdownWait {
    threads: Vec<Thread>,
}

impl ShutdownWait {
    /// Non-blocking: `Some(true)` once every thread ran its shutdown job, `Some(false)` once every
    /// thread finished and one failed, `None` while one is still waiting.
    pub fn poll(&mut self) -> Option<bool> {
        for t in self.threads.iter_mut().filter(|t| t.finished.is_none()) {
            let Some(p) = &t.pending else { continue };
            t.finished = match p.poll() {
                Status::Ready(()) => Some(true),
                Status::Failed => Some(false),
                Status::Waiting { .. } | Status::Stuck => None,
            };
            if t.finished.is_some() {
                t.pending = None;
            }
        }
        self.outcome()
    }

    fn outcome(&self) -> Option<bool> {
        self.threads.iter().try_fold(true, |all, t| t.finished.map(|ok| all && ok))
    }

    /// Blocks until every thread finished, at most `timeout` in all. True when every thread ran
    /// its shutdown job in time. The unfinished ones stay pending (a later poll may still see them
    /// finish; dropping the wait gives them up).
    pub fn wait(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        for t in self.threads.iter_mut().filter(|t| t.finished.is_none()) {
            let Some(p) = &t.pending else { continue };
            if matches!(p.settle(deadline.saturating_duration_since(Instant::now())), DONE | FAILED) {
                t.finished = Some(matches!(p.poll(), Status::Ready(())));
                t.pending = None;
            }
        }
        self.outcome() == Some(true)
    }

    /// What the first unfinished thread is inside now; `None` when every thread finished, or the
    /// unfinished one is between sections (its shutdown job is about to run).
    #[must_use]
    pub fn waiting_on(&self) -> Option<Waiting> {
        self.threads.iter().filter(|t| t.finished.is_none()).find_map(|t| {
            let (_, ran) = t.worker.busy_section()?;
            let busy = t.worker.busy_label();
            Some(Waiting { thread: t.worker.name.clone(), plugin: busy.plugin, call: busy.call, ran })
        })
    }

    /// One log line per unfinished thread (for a give-up): what it is inside, or that it had not
    /// reached its shutdown job.
    #[must_use]
    pub fn unfinished_lines(&self) -> Vec<String> {
        self.threads
            .iter()
            .filter(|t| t.finished.is_none())
            .map(|t| match t.worker.busy_section() {
                Some((_, ran)) => {
                    let busy = t.worker.busy_label();
                    Waiting { thread: t.worker.name.clone(), plugin: busy.plugin, call: busy.call, ran }.line()
                }
                None => format!("plug-in host: {} had not started its shutdown job", t.worker.name),
            })
            .collect()
    }

    /// How many host threads the shutdown waits for in all (finished or not).
    #[must_use]
    pub fn threads(&self) -> usize {
        self.threads.len()
    }
}

impl Host {
    /// Starts ending hosting and returns at once: no new jobs; each live, responsive host thread is
    /// sent a shutdown job, queued behind what it already has (a creation still running included),
    /// that closes its job gate, drops its instances' handles, runs the shutdown hook and ends the
    /// thread. Poll the result once per frame ([`ShutdownWait::poll`]). An inline host has no host
    /// thread: the wait is finished at once.
    ///
    /// A thread that finished promises it closed its gate (issue #420): a job sent to it afterwards
    /// (an instance dropped late) is refused and leaked by its sender, never run and never dropped
    /// on the thread, whose plug-in modules have exited.
    pub fn begin_shutdown(&self) -> ShutdownWait {
        let workers: Vec<_> = lock(&self.inner.workers).clone();
        let mut threads = Vec::new();
        for w in workers.iter().filter(|w| w.responsive()) {
            let hook = self.inner.config.hooks.shutdown.clone();
            let pending = self.submit_to(w, Busy::any(call::SHUTDOWN), move |ctx| {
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
            });
            threads.push(Thread { worker: Arc::clone(w), pending: Some(pending), finished: None });
        }
        self.inner.closed.store(true, Ordering::Release);
        ShutdownWait { threads }
    }

    /// Ends hosting ([`Host::begin_shutdown`]) and waits at most `timeout` in all; a thread still
    /// inside a plug-in is left behind. True when every thread finished in time.
    pub fn shutdown(&self, timeout: Duration) -> bool {
        self.begin_shutdown().wait(timeout)
    }
}

/// [`Host::begin_shutdown`] for the process's plug-in host; `None` when it was never started.
pub fn begin_shutdown_shared() -> Option<ShutdownWait> {
    shared_cell().get().map(Host::begin_shutdown)
}

/// Shuts the process's plug-in host down if it was started (see [`Host::shutdown`]). Call it at
/// exit once the instances are gone, before the main thread's own module exits.
pub fn shutdown_shared(timeout: Duration) -> bool {
    begin_shutdown_shared().is_none_or(|mut w| w.wait(timeout))
}
