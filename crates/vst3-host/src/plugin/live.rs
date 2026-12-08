//! The list of live instances: servicing every instance's requests, and the curve lookup.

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

/// Services the `restartComponent` requests of every live instance created on this thread.
pub(crate) fn service_requests() -> Serviced {
    let mut out = Serviced::default();
    let all: Vec<Arc<Shared>> = {
        let mut l = lock(live());
        l.retain(|w| w.strong_count() > 0);
        l.iter().filter_map(Weak::upgrade).collect()
    };
    // The list lock is released before calling into plug-ins. An instance whose owner dropped it
    // meanwhile goes here, on the main thread.
    for s in all {
        s.service(&mut out);
    }
    out
}

/// Runs `f` on the sampled curve and table index of parameter `param_id` of a live instance of
/// `plugin_id`; the first instance whose curve is sampled answers. Reads only the atomic tables,
/// so it is safe on the UI thread; it never calls into a plug-in.
pub(crate) fn with_curve(plugin_id: &str, param_id: &str, f: impl Fn(&ParamCurves, usize) -> Option<f64>) -> Option<f64> {
    let all: Vec<Arc<Shared>> = {
        let mut l = lock(live());
        l.retain(|w| w.strong_count() > 0);
        l.iter().filter_map(Weak::upgrade).filter(|s| s.info.id == plugin_id).collect()
    };
    let found = all.iter().find_map(|s| {
        let i = s.info.params.iter().position(|p| p.id == param_id)?;
        f(&s.curves, i)
    });
    // The list lock is long released; an instance whose owner dropped it meanwhile may be dropped
    // here, which is the same as dropping it anywhere else.
    drop(all);
    found
}
