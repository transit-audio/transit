//! The list of live instances: servicing every instance's requests.
//!
//! Issue #781: an instance is destroyed on its main thread (its owner drops it there: the plug-in
//! host sends the drop to the instance's host thread), and no other thread may hold it meanwhile,
//! or letting go of it could drop the last reference there and run the destructor (the GUI's
//! destruction, `deactivate`, `destroy`) on the wrong thread. Every pass over this list runs on
//! some thread every frame (each plug-in host thread's tick, the UI frame, the playback runtime),
//! so the list keeps each instance's main thread beside its weak handle and a pass upgrades only
//! the instances of its own thread.

use super::*;

/// One live instance as the list sees it.
pub(super) struct Entry {
    /// The thread that created it: the only one that upgrades `shared`.
    main: ThreadId,
    shared: Weak<Shared>,
}

/// Every instance alive, for [`crate::service_requests`]. Weak: the list never keeps a plugin.
fn live() -> &'static Mutex<Vec<Entry>> {
    static LIVE: OnceLock<Mutex<Vec<Entry>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(Vec::new()))
}

/// Lists a new instance (on its main thread, where it was created).
pub(super) fn register(shared: &Arc<Shared>) {
    lock(live()).push(Entry { main: shared.main, shared: Arc::downgrade(shared) });
}

/// Every live instance, upgraded on this thread. Only for test seams: a test thread then holds
/// instances it did not make.
#[cfg(feature = "test-hooks")]
pub(super) fn all_held() -> Vec<Arc<Shared>> {
    lock(live()).iter().filter_map(|e| e.shared.upgrade()).collect()
}

/// Test seam (#78): runs `f` while this thread holds every live instance, as the main thread holds
/// one while it services it, so a `process` in `f` meets the contended lock and skips its block.
#[cfg(feature = "test-hooks")]
pub(crate) fn while_held<R>(f: impl FnOnce() -> R) -> R {
    let all = all_held();
    let _held: Vec<MutexGuard<'_, Core>> = all.iter().map(|s| lock(&s.core)).collect();
    f()
}

/// Services the requests of every live instance created on this thread (see the module docs).
/// Only those are upgraded; the others are counted as `other_thread`.
pub(crate) fn service_requests() -> Serviced {
    let mut out = Serviced::default();
    let me = std::thread::current().id();
    let mine: Vec<Arc<Shared>> = {
        let mut l = lock(live());
        l.retain(|e| e.shared.strong_count() > 0);
        out.other_thread = l.iter().filter(|e| e.main != me).count();
        l.iter().filter(|e| e.main == me).filter_map(|e| e.shared.upgrade()).collect()
    };
    run_on_pass();
    // The list lock is released before calling into plug-ins. Only this thread's owners drop these
    // instances, so none can be dropped while this loop holds it.
    for s in mine {
        s.service(&mut out);
    }
    out
}

#[cfg(feature = "test-hooks")]
std::thread_local! {
    /// Test seam: what this thread's passes over the list run once they hold their instances.
    static ON_PASS: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
}

/// Test seam: `f` runs in each of this thread's passes over the list ([`service_requests`])
/// after the list lock is released and before the pass lets go of what it took,
/// so a test can act on another thread while a pass is open.
#[cfg(feature = "test-hooks")]
pub(crate) fn on_pass(f: Option<Box<dyn FnMut()>>) {
    ON_PASS.with(|p| *p.borrow_mut() = f);
}

#[cfg(feature = "test-hooks")]
fn run_on_pass() {
    let Some(mut f) = ON_PASS.with(|p| p.borrow_mut().take()) else { return };
    f();
    ON_PASS.with(|p| {
        let mut p = p.borrow_mut();
        if p.is_none() {
            *p = Some(f);
        }
    });
}

#[cfg(not(feature = "test-hooks"))]
fn run_on_pass() {}

/// Test seam: the plug-in id and the thread of every instance destroyed so far.
#[cfg(feature = "test-hooks")]
fn destroyed() -> &'static Mutex<Vec<(&'static str, ThreadId)>> {
    static DESTROYED: OnceLock<Mutex<Vec<(&'static str, ThreadId)>>> = OnceLock::new();
    DESTROYED.get_or_init(|| Mutex::new(Vec::new()))
}

#[cfg(feature = "test-hooks")]
pub(crate) fn destroyed_on() -> Vec<(&'static str, ThreadId)> {
    lock(destroyed()).clone()
}

/// Test seam: records where the instance is destroyed (its fields, the instance among them, drop
/// right after this, on the same thread).
#[cfg(feature = "test-hooks")]
impl Drop for Shared {
    fn drop(&mut self) {
        lock(destroyed()).push((self.info.id, std::thread::current().id()));
    }
}
