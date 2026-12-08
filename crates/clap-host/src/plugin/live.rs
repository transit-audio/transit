//! The list of live instances: servicing every instance's requests.

use super::*;

/// Every instance alive, for [`crate::service_requests`]. Weak: the list never keeps a plugin.
pub(super) fn live() -> &'static Mutex<Vec<Weak<Shared>>> {
    static LIVE: OnceLock<Mutex<Vec<Weak<Shared>>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(Vec::new()))
}

/// Test seam (#78): runs `f` while this thread holds every live instance, as the main thread holds
/// one while it services it, so a `process` in `f` meets the contended lock and skips its block.
#[cfg(feature = "test-hooks")]
pub(crate) fn while_held<R>(f: impl FnOnce() -> R) -> R {
    let all: Vec<Arc<Shared>> = lock(live()).iter().filter_map(Weak::upgrade).collect();
    let _held: Vec<MutexGuard<'_, Core>> = all.iter().map(|s| lock(&s.core)).collect();
    f()
}

/// Services the requests of every live instance created on this thread (see the module docs).
pub(crate) fn service_requests() -> Serviced {
    let mut out = Serviced::default();
    let all: Vec<Arc<Shared>> = {
        let mut l = lock(live());
        l.retain(|w| w.strong_count() > 0);
        l.iter().filter_map(Weak::upgrade).collect()
    };
    // The list lock is released before calling into plug-ins. An instance whose owner dropped it
    // meanwhile goes here, on the main thread, where CLAP wants `destroy`.
    for s in all {
        s.service(&mut out);
    }
    out
}
