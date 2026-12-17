//! Test builds (and the `test-hooks` feature, for other crates' tests): a host time the test steps. A clock started on a thread while one is installed
//! reads it, in its worker and in its reports, instead of the real origin, so a test whose stamps
//! it writes decides by itself when a map is current: no real instant does.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone)]
pub struct HostClock(Arc<AtomicU64>);

impl HostClock {
    pub fn new(now_ns: u64) -> Self {
        Self(Arc::new(AtomicU64::new(now_ns)))
    }
    pub fn now_ns(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
    pub fn set(&self, now_ns: u64) {
        self.0.store(now_ns, Ordering::SeqCst);
    }
}

thread_local! {
    static INSTALLED: RefCell<Option<HostClock>> = const { RefCell::new(None) };
}

/// The clocks this thread starts read `clock` until the returned guard drops.
pub fn install(clock: &HostClock) -> Installed {
    INSTALLED.with(|installed| *installed.borrow_mut() = Some(clock.clone()));
    Installed(())
}

pub struct Installed(());

impl Drop for Installed {
    fn drop(&mut self) {
        INSTALLED.with(|installed| *installed.borrow_mut() = None);
    }
}

pub(super) fn installed() -> Option<HostClock> {
    INSTALLED.with(|installed| installed.borrow().clone())
}
