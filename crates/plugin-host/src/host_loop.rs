//! The host thread's loop (ADR 0018, amendment section F.1).

use crate::*;
use std::collections::VecDeque;

/// A host thread's loop (ADR 0018, amendment section F.1). Each turn takes, in this order: the
/// offline servicing entries waiting, at most one per render (module `offline`); then at most one
/// queued job, the oldest; then one window-message pass (up to 256 messages); then the tick when it
/// is due. It waits on the OS queue only when no job and no entry is waiting. One job per turn
/// means a stream of jobs never starves window messages, the tick or a render's servicing, and a
/// render's entries never starve jobs (a render asks for another entry only after a slice).
///
/// The shutdown job closes the job gate ([`Worker::close`]) before it reports done; a job sent
/// after that is refused and leaked by its sender (issue #420). The loop then drains (leaks) what
/// was queued before the close and drops the receiver, while the thread's message queue (its COM
/// apartment) still exists, so no plug-in object is destroyed on this thread after its module exits
/// or the apartment ends (issue #56).
pub(crate) fn run(worker: &Arc<Worker>, rx: mpsc::Receiver<Msg>, queue: &MessageQueue, config: &Config, host: Weak<Inner>) {
    if let Some(start) = &config.hooks.start {
        worker.busy_as(Section::Job, Busy::any(call::START), || catch_unwind(AssertUnwindSafe(|| start())).is_ok());
    }
    let mut ctx = Ctx {
        worker: Some(Arc::clone(worker)),
        host,
        timeout: config.timeout,
        clock: Arc::clone(&config.clock),
        entries: HashMap::new(),
        next_key: 0,
        exit: false,
        open_editors: Arc::from(stuck::NO_EDITOR),
    };
    // What arrived and has not run yet, in arrival order per kind.
    let mut jobs: VecDeque<Arc<JobCell>> = VecDeque::new();
    let mut entries: VecDeque<Arc<offline::Entry>> = VecDeque::new();
    let mut last_tick = Instant::now();
    while !ctx.exit {
        take_arrived(&rx, &mut jobs, &mut entries);
        if worker.is_abandoned() {
            park(worker, rx, queue, ctx, jobs, entries);
        }
        offline::run_entries(worker, &mut ctx, &mut entries);
        if worker.is_abandoned() {
            park(worker, rx, queue, ctx, jobs, entries);
        }
        run_one_job(worker, &mut ctx, &mut jobs);
        if ctx.exit {
            break;
        }
        if worker.is_abandoned() {
            park(worker, rx, queue, ctx, jobs, entries);
        }
        let window_message = Busy::new(&ctx.open_editors, call::WINDOW_MESSAGE);
        // A window message for a plug-in's window runs its code (a click in its editor).
        worker.busy_as(Section::Dispatch, window_message, || {
            let _call = transit_dsp::host_call::enter();
            catch_unwind(AssertUnwindSafe(|| queue.dispatch(256))).is_ok()
        });
        seams::loop_step(seams::STEP_DISPATCH);
        if worker.is_abandoned() {
            park(worker, rx, queue, ctx, jobs, entries);
        }
        if last_tick.elapsed() >= config.tick {
            last_tick = Instant::now();
            worker.busy_as(Section::Job, Busy::any(call::SERVICING), || catch_unwind(AssertUnwindSafe(|| tick(config, &mut ctx))).is_ok());
            seams::loop_step(seams::STEP_TICK);
            if worker.is_abandoned() {
                park(worker, rx, queue, ctx, jobs, entries);
            }
        }
        take_arrived(&rx, &mut jobs, &mut entries);
        if jobs.is_empty() && entries.is_empty() {
            queue.wait(config.tick.saturating_sub(last_tick.elapsed()).max(Duration::from_millis(1)));
        }
    }
    // The shutdown job closed the gate already; closing again keeps the drain below complete
    // for any way out of the loop.
    worker.close();
    // Jobs queued behind the shutdown (an instance dropped late) are leaked: their plug-ins'
    // modules have exited, and the apartment ends with this thread. The gate is closed, so no
    // job can arrive after the drain: the receiver drops nothing (issue #420).
    take_arrived(&rx, &mut jobs, &mut entries);
    for cell in jobs.drain(..) {
        std::mem::forget(cell.take());
    }
    for entry in entries.drain(..) {
        entry.fail();
    }
    drop(rx);
    drop(ctx);
}

/// Moves what the queue holds to the loop's own lists (nothing runs here).
fn take_arrived(rx: &mpsc::Receiver<Msg>, jobs: &mut VecDeque<Arc<JobCell>>, entries: &mut VecDeque<Arc<offline::Entry>>) {
    for msg in rx.try_iter() {
        match msg {
            Msg::Job(cell) => jobs.push_back(cell),
            Msg::Offline(entry) => entries.push_back(entry),
        }
    }
}

/// Runs the oldest queued job that is still this thread's to run (a creation moved to another
/// thread meanwhile, or handed on to its module's thread, is skipped), at most one.
fn run_one_job(worker: &Arc<Worker>, ctx: &mut Ctx, jobs: &mut VecDeque<Arc<JobCell>>) {
    while let Some(cell) = jobs.pop_front() {
        // A creation runs on its module's thread; one for a module bound elsewhere is handed on.
        let job = match ctx.host.upgrade() {
            Some(inner) => module_thread::take(&inner, worker, &cell),
            None => cell.take(),
        };
        let Some(job) = job else { continue };
        worker.busy_as(if cell.creation { Section::Creation } else { Section::Job }, cell.busy.clone(), || {
            let _call = transit_dsp::host_call::enter();
            // A job with no instance to name (the editor-windows apply) runs plug-in code
            // unwrapped: a panic ends here, not the loop, which would drop the queued
            // plug-ins (issue #425). Instance jobs record their own panics.
            if catch_unwind(AssertUnwindSafe(|| job(ctx))).is_err() {
                log::error!("plug-in host: a job panicked on the host thread");
            }
        });
        seams::loop_step(seams::STEP_JOB);
        return;
    }
}

/// Given up on (issue #205): what was queued never runs or drops, and the thread parks.
fn park(
    worker: &Worker,
    rx: mpsc::Receiver<Msg>,
    queue: &MessageQueue,
    ctx: Ctx,
    jobs: VecDeque<Arc<JobCell>>,
    entries: VecDeque<Arc<offline::Entry>>,
) -> ! {
    std::mem::forget(jobs);
    std::mem::forget(entries);
    give_up::park(worker, rx, queue, ctx)
}

/// One tick: the formats' request servicing and every editor's `idle`. Never inside a host call
/// into plug-in code on this thread (issue #205): a call that pumps the message loop must not
/// reach the servicing, which deactivates and reactivates instances. Such a tick is left for the
/// next one and counted ([`transit_dsp::host_call::deferred`]).
pub(crate) fn tick(config: &Config, ctx: &mut Ctx) {
    if transit_dsp::host_call::active() {
        transit_dsp::host_call::defer();
        return;
    }
    if let Some(tick) = &config.hooks.tick {
        tick();
    }
    ctx.idle();
}
