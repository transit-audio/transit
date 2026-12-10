//! The plug-in main thread of an inline host (ADR 0018, amendment section F.2): on macOS the
//! process main thread, which is the UI thread.
//!
//! - A job, a drop (an adopted instance's destruction, its handles' release, an editor request) or
//!   an offline service submitted on the main thread runs at once, there.
//! - Submitted on any other thread, it is queued, and the UI thread runs it at its next frame
//!   ([`Host::run_main_thread_jobs`]), never on the submitting thread.
//! - Jobs run under the host-call scope (issue #205); offline servicing entries run outside it,
//!   each native call they make entering it (section E.3).
//! - A job the main thread submits from inside another job (an instance dropped in a creation, say)
//!   is queued and runs right after that job, when its context is free again.
//!
//! The main thread is designated by [`Host::adopt_main_thread`]: the studio calls
//! [`adopt_main_thread`] on the process main thread before its first frame. Until a thread is
//! designated (a test, the command-line tool), every submission runs at once on its own thread, as
//! the inline host did before section F.2, and any thread's [`Host::run_main_thread_jobs`] runs
//! what is queued.

use crate::*;

impl Host {
    /// Makes the calling thread the plug-in main thread of an inline host (macOS: the process main
    /// thread, which is the UI thread): from now on a submission on any other thread is queued for
    /// it. Once; a later call, or a call on a host with its own thread, does nothing. True when
    /// the calling thread is the plug-in main thread afterwards.
    pub fn adopt_main_thread(&self) -> bool {
        if self.inner.main_worker.get().is_none() {
            return false;
        }
        let me = std::thread::current().id();
        *self.inner.main_thread.get_or_init(|| me) == me
    }

    /// Runs what other threads queued for the plug-in main thread of an inline host (macOS): the
    /// offline servicing entries, then the jobs and drops, oldest first. The UI calls it every
    /// frame. On a thread other than the designated main thread it runs nothing. Does nothing for
    /// a host with its own thread (Windows, Linux). Returns how many entries and jobs it ran.
    pub fn run_main_thread_jobs(&self) -> usize {
        if self.inner.main_worker.get().is_none() || !may_run_here(&self.inner) {
            return 0;
        }
        drain(&self.inner)
    }
}

/// [`Host::adopt_main_thread`] for the process's plug-in host when it runs inline (macOS),
/// starting it there: the studio calls it on the process main thread before its first frame. Does
/// nothing where the host has its own thread.
pub fn adopt_main_thread() {
    if INLINE_BY_DEFAULT {
        let _ = shared().adopt_main_thread();
    }
}

/// [`Host::run_main_thread_jobs`] for the process's plug-in host, if it was started (it never
/// starts it): the UI frame's call.
pub fn run_main_thread_jobs() -> usize {
    shared_cell().get().map_or(0, Host::run_main_thread_jobs)
}

/// Whether the calling thread may run the main thread's queue: it is the plug-in main thread, or
/// none is designated yet.
fn may_run_here(inner: &Inner) -> bool {
    inner.main_thread.get().is_none_or(|t| *t == std::thread::current().id())
}

/// After something was sent to the plug-in main thread's queue: runs the queue now when the
/// calling thread may (see the module docs). Does nothing for a host with its own thread.
pub(crate) fn after_send(inner: &Inner) {
    if inner.main_worker.get().is_some() && may_run_here(inner) {
        let _ = drain(inner);
    }
}

/// [`after_send`] for a handle that holds the host weakly.
pub(crate) fn after_send_weak(host: &Weak<Inner>) {
    if let Some(inner) = host.upgrade() {
        after_send(&inner);
    }
}

/// Runs the queue with the main thread's context, while the context is free (a job running on
/// this thread holds it, and runs the queue when it returns). Loops while something arrived after
/// the context was let go, so nothing queued by a thread that found it busy is left behind.
fn drain(inner: &Inner) -> usize {
    let mut ran = 0;
    loop {
        let Some(mut guard) = try_lock(&inner.inline) else { return ran };
        let Some(ctx) = guard.as_mut() else { return ran };
        ran += run_queued(inner, ctx);
        drop(guard);
        let arrived = lock(&inner.main_rx).as_ref().and_then(|rx| rx.try_recv().ok());
        match arrived {
            Some(msg) => lock(&inner.main_stash).push(msg),
            None => return ran,
        }
    }
}

/// Everything queued so far: offline servicing entries first (outside the host-call scope), then
/// jobs (inside it), each in the order it was queued.
fn run_queued(inner: &Inner, ctx: &mut Ctx) -> usize {
    let mut ran = 0;
    // Bounded per call: a job that keeps queueing more never holds the frame.
    for _ in 0..64 {
        let mut msgs = std::mem::take(&mut *lock(&inner.main_stash));
        if let Some(rx) = lock(&inner.main_rx).as_ref() {
            msgs.extend(rx.try_iter());
        }
        if msgs.is_empty() {
            break;
        }
        let (entries, jobs): (Vec<Msg>, Vec<Msg>) = msgs.into_iter().partition(|m| matches!(m, Msg::Offline(_)));
        for msg in entries {
            if let Msg::Offline(entry) = msg {
                ran += usize::from(offline::run_entry(None, ctx, &entry));
            }
        }
        for msg in jobs {
            let Msg::Job(cell) = msg else { continue };
            let Some(job) = cell.take() else { continue };
            let _call = transit_dsp::host_call::enter();
            if catch_unwind(AssertUnwindSafe(|| job(ctx))).is_err() {
                log::error!("plug-in host: a job panicked on the plug-in main thread");
            }
            ran += 1;
        }
    }
    ran
}

/// Inline mode: an instance's handles are idled when the UI asks (it did so on the unwrapped
/// instance before section F.3), on the main thread, if the context is free: its editor (`editor`,
/// from the editor proxy's `idle`), or the state handle of an instance without an editor (from the
/// state proxy's `take_state_changed`). True when it ran.
pub(crate) fn idle_here(host: &Weak<Inner>, key: u64, editor: bool) -> bool {
    let Some(inner) = host.upgrade() else { return false };
    if inner.main_worker.get().is_none() || !may_run_here(&inner) {
        return false;
    }
    let Some(mut guard) = try_lock(&inner.inline) else { return false };
    let Some(ctx) = guard.as_mut() else { return false };
    let worker = ctx.worker.clone();
    match ctx.local(key) {
        Some(local) if local.editor.is_some() == editor => {
            let _open = idle_local(local, worker.as_deref());
            true
        }
        _ => false,
    }
}
