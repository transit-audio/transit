//! The host thread's loop (moved from `lib.rs`).

use crate::*;

/// A host thread's loop: jobs, OS messages, ticks. The shutdown job closes the job gate
/// ([`Worker::close`]) before it reports done; a job sent after that is refused and leaked by
/// its sender (issue #420). The loop then drains (leaks) what was queued before the close and
/// drops the receiver, while the thread's message queue (its COM apartment) still exists, so no
/// plug-in object is destroyed on this thread after its module exits or the apartment ends
/// (issue #56).
pub(crate) fn run(worker: &Arc<Worker>, rx: mpsc::Receiver<Arc<JobCell>>, queue: &MessageQueue, config: &Config, host: Weak<Inner>) {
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
    let mut last_tick = Instant::now();
    while !ctx.exit {
        while let Ok(cell) = rx.try_recv() {
            if worker.is_abandoned() {
                // Given up on while a job ran: what was queued behind it never runs (or drops).
                std::mem::forget(cell);
                break;
            }
            // A creation runs on its module's thread; one for a module bound elsewhere is handed on.
            let job = match ctx.host.upgrade() {
                Some(inner) => module_thread::take(&inner, worker, &cell),
                None => cell.take(),
            };
            if let Some(job) = job {
                worker.busy_as(if cell.creation { Section::Creation } else { Section::Job }, cell.busy.clone(), || {
                    let _call = transit_dsp::host_call::enter();
                    // A job with no instance to name (the editor-windows apply) runs plug-in code
                    // unwrapped: a panic ends here, not the loop, which would drop the queued
                    // plug-ins (issue #425). Instance jobs record their own panics.
                    if catch_unwind(AssertUnwindSafe(|| job(&mut ctx))).is_err() {
                        log::error!("plug-in host: a job panicked on the host thread");
                    }
                });
            }
            if ctx.exit {
                break;
            }
        }
        if ctx.exit {
            break;
        }
        if worker.is_abandoned() {
            give_up::park(worker, rx, queue, ctx);
        }
        let window_message = Busy::new(&ctx.open_editors, call::WINDOW_MESSAGE);
        // A window message for a plug-in's window runs its code (a click in its editor).
        worker.busy_as(Section::Dispatch, window_message, || {
            let _call = transit_dsp::host_call::enter();
            catch_unwind(AssertUnwindSafe(|| queue.dispatch(256))).is_ok()
        });
        if worker.is_abandoned() {
            give_up::park(worker, rx, queue, ctx);
        }
        if last_tick.elapsed() >= config.tick {
            last_tick = Instant::now();
            worker.busy_as(Section::Job, Busy::any(call::SERVICING), || catch_unwind(AssertUnwindSafe(|| tick(config, &mut ctx))).is_ok());
            if worker.is_abandoned() {
                give_up::park(worker, rx, queue, ctx);
            }
        }
        queue.wait(config.tick.saturating_sub(last_tick.elapsed()).max(Duration::from_millis(1)));
    }
    // The shutdown job closed the gate already; closing again keeps the drain below complete
    // for any way out of the loop.
    worker.close();
    // Jobs queued behind the shutdown (an instance dropped late) are leaked: their plug-ins'
    // modules have exited, and the apartment ends with this thread. The gate is closed, so no
    // job can arrive after the drain: the receiver drops nothing (issue #420).
    while let Ok(cell) = rx.try_recv() {
        std::mem::forget(cell.take());
    }
    drop(rx);
    drop(ctx);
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
