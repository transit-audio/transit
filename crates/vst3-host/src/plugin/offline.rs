//! Offline instances (ADR 0018, amendment 2026-12-09, section E.3): an instance an offline render
//! processes is serviced only when its render asks, between two slices, on its main thread.
//!
//! The render processes nothing while it waits, so the service holds the instance without a busy
//! audio side and answers every `restartComponent` flag found when it starts, to its end: the MIDI
//! table, the controller's values (handed over, then re-read), and a reactivation for
//! `kLatencyChanged`, `kIoChanged` or a changed set of routed outputs (`setProcessing(false)`, `setActive(false)`, bus negotiation,
//! `setupProcessing`, `setActive(true)`, `getLatencySamples`). No block is skipped, so the
//! [`Gate`] writes no faded silence. A flag the plug-in raises meanwhile waits for the render's
//! next boundary.
//!
//! Every native call runs under a host-call scope ([`transit_dsp::host_call`]), so a plug-in that
//! pumps the message loop inside one reaches no servicing of any instance. The service itself
//! runs outside any scope (the plug-in host's offline servicing entry); called inside one, it
//! services nothing.

use super::*;
use transit_dsp::{OfflineService, OfflineServiced};

/// Marks `shared` offline and hands out its offline service; `None` off its main thread.
pub(super) fn adopt(shared: &Arc<Shared>) -> Option<Box<dyn OfflineService>> {
    if std::thread::current().id() != shared.main {
        log::error!("{}: offline adoption off the instance's main thread was refused", shared.info.id);
        return None;
    }
    shared.offline.store(true, Ordering::Release);
    Some(Box::new(Offline { shared: Arc::downgrade(shared) }))
}

/// Whether the plug-in called `restartComponent` with flags not serviced yet, or the routed
/// outputs changed since the last activation (ADR 0068 decision 4.2).
pub(super) fn pending(shared: &Shared) -> bool {
    let h = &shared.host;
    [
        &h.restart_requested,
        &h.latency_changed,
        &h.io_changed,
        &h.midi_cc_changed,
        &h.values_changed,
        &h.titles_changed,
        &h.reload_requested,
        &shared.outputs_changed,
    ]
    .iter()
    .any(|f| f.load(Ordering::Acquire))
}

/// The main-thread side of an offline instance. Weak: the instance lives in `Shared`, and its owner
/// destroys it by dropping it (the plug-in host's destroy job, ADR 0018 E.6); a strong handle here
/// would keep it until the host releases this service, later and under another label.
struct Offline {
    shared: Weak<Shared>,
}

impl OfflineService for Offline {
    fn service(&mut self) -> OfflineServiced {
        // Destroyed already: nothing to service, and nothing is revived.
        let Some(shared) = self.shared.upgrade() else { return OfflineServiced::Failed };
        let s = &*shared;
        if std::thread::current().id() != s.main {
            log::error!("{}: an offline service off the instance's main thread was refused", s.info.id);
            return OfflineServiced::Failed;
        }
        if transit_dsp::host_call::active() {
            // Issue #205: never inside a call into plug-in code; the flags stay recorded.
            transit_dsp::host_call::defer();
            log::error!("{}: an offline service inside a host call was not run", s.info.id);
            return OfflineServiced::Failed;
        }
        let _t = trace::scope(Thread::Service);
        let done = s.service_offline();
        trace::drain();
        if done { OfflineServiced::Done } else { OfflineServiced::Failed }
    }
}

impl Shared {
    /// Every recorded flag, as [`Shared::service`] answers it, but to its end and on an instance
    /// no audio side holds. False when the plug-in refused to activate again (its slot is silent,
    /// as for a live restart) or the instance was busy (its render processed meanwhile).
    fn service_offline(&self) -> bool {
        let h = &self.host;
        h.restart_requested.store(false, Ordering::Relaxed);
        if h.titles_changed.swap(false, Ordering::Relaxed) {
            self.curves.invalidate();
        }
        if h.reload_requested.swap(false, Ordering::Relaxed) {
            log::warn!(
                "{}: the plug-in asked to be reloaded (kReloadComponent) during an offline render; not supported, it renders as it is",
                self.info.id
            );
        }
        let other = h.other_flags.swap(0, Ordering::Relaxed);
        if other != 0 {
            log::debug!("{}: restartComponent flags {other:#x} need nothing from this host", self.info.id);
        }
        if h.midi_cc_changed.load(Ordering::Acquire) {
            let _call = transit_dsp::host_call::enter();
            let Some(core) = try_lock(&self.core) else { return self.busy() };
            h.midi_cc_changed.store(false, Ordering::Relaxed);
            let map = core.inst.midi_mapping();
            drop(core);
            self.map.publish(&map);
        }
        // The controller learns the host's values first (review N1), all of them: each call hands
        // over up to `SYNC_CHUNK`, and nothing sets new ones while the render waits.
        for _ in 0..=self.ids.len() / SYNC_CHUNK + 1 {
            let synced = {
                let _call = transit_dsp::host_call::enter();
                self.sync_controller()
            };
            if synced {
                break;
            }
        }
        if lock(&self.values).active || h.values_changed.load(Ordering::Acquire) {
            loop {
                let before = lock(&self.values).next;
                let finished = {
                    let _call = transit_dsp::host_call::enter();
                    self.rescan_values()
                };
                if finished {
                    break;
                }
                let st = lock(&self.values);
                if st.active && st.next == before {
                    drop(st);
                    return self.busy();
                }
            }
        }
        if h.latency_changed.load(Ordering::Acquire) || h.io_changed.load(Ordering::Acquire) || self.outputs_changed.load(Ordering::Acquire) {
            let _call = transit_dsp::host_call::enter();
            let Some(mut core) = try_lock(&self.core) else { return self.busy() };
            return self.activate(&mut core);
        }
        true
    }

    /// The instance was held by its render during the service: a render that processed while it
    /// waited for its service (a programming error), reported as a failed service.
    fn busy(&self) -> bool {
        log::error!("{}: an offline instance was busy during its offline service (its render processed)", self.info.id);
        false
    }
}
