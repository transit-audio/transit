//! Offline instances (ADR 0018, amendment 2026-12-09, section E.3): an instance an offline render
//! processes is serviced only when its render asks, between two slices, on its main thread.
//!
//! The render processes nothing while it waits, so the service is also the instance's audio
//! thread for that time (CLAP `thread-check.h`: "The host may mark any OS thread, including the
//! main-thread as the audio-thread, as long as it can guarantee that only one OS thread is the
//! audio-thread at a time in a plugin instance"). A restart therefore calls `stop_processing`,
//! `deactivate` and `activate` itself: no `PARK` handshake, no `PARK_DEADLINE`, and no block the
//! [`Gate`] would fill with faded silence. Each request found when the service starts is answered
//! once; one the plug-in makes meanwhile waits for the render's next boundary.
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

/// Whether the plug-in asked for main-thread work not answered yet.
pub(super) fn pending(host: &HostState) -> bool {
    host.restart.load(Ordering::Acquire) || host.callback.load(Ordering::Acquire) || host.params_rescan.load(Ordering::Acquire)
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
            // Issue #205: never inside a call into plug-in code; the requests stay pending.
            transit_dsp::host_call::defer();
            log::error!("{}: an offline service inside a host call was not run", s.info.id);
            return OfflineServiced::Failed;
        }
        let _t = trace::scope(Thread::Service);
        if s.host.callback.load(Ordering::Acquire) {
            let _call = transit_dsp::host_call::enter();
            // `on_main_thread`; the edits it drains have no reader offline.
            let _ = s.link.idle_headless();
        }
        if !s.rescan_offline() {
            return OfflineServiced::Failed;
        }
        if s.host.restart.load(Ordering::Acquire) && !s.restart_offline() {
            return OfflineServiced::Failed;
        }
        trace::drain();
        OfflineServiced::Done
    }
}

impl Shared {
    /// The `params.rescan` pending when called, to its end. False when the instance was busy (its
    /// render processed meanwhile).
    fn rescan_offline(&self) -> bool {
        if !lock(&self.rescan).active && !self.host.params_rescan.load(Ordering::Acquire) {
            return true;
        }
        loop {
            let before = lock(&self.rescan).next;
            let finished = {
                let _call = transit_dsp::host_call::enter();
                self.rescan()
            };
            if finished {
                return true;
            }
            let st = lock(&self.rescan);
            if st.active && st.next == before {
                log::error!("{}: an offline instance was busy during its offline service (its render processed)", self.info.id);
                return false;
            }
        }
    }

    /// `request_restart` on the main thread acting as the audio thread: `stop_processing` if it
    /// processes, then the restart. False when the plug-in refused to activate again (its slot is
    /// silent, as for a live restart) or the instance was busy.
    fn restart_offline(&self) -> bool {
        let _call = transit_dsp::host_call::enter();
        let Some(mut core) = try_lock(&self.core) else {
            log::error!("{}: an offline instance was busy during its offline service (its render processed)", self.info.id);
            return false;
        };
        if core.inst.is_processing() {
            core.inst.stop_processing();
        }
        let ok = self.restart(&mut core);
        drop(core);
        *lock(&self.park_since) = None;
        self.life.store(RUNNING, Ordering::Release);
        ok
    }
}
