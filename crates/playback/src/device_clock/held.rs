//! Test builds (and the `test-hooks` feature, for other crates' tests): clock workers a test holds
//! still. A clock started on a thread while a [`WorkerGate`] is installed takes the gate around
//! every step of its worker, so while the test holds it no observation is drained and nothing is
//! published: a worker the scheduler does not run, with no sleep and no timing. The callback
//! never touches the gate; its lane fills and overflows as it would on a starved machine.

use std::cell::RefCell;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(Clone, Default)]
pub struct WorkerGate(Arc<Mutex<()>>);

impl WorkerGate {
    /// Holds the workers until the returned guard drops. Returns once no step is in progress, so
    /// everything a worker drains, it drained before this call or drains after the release.
    pub fn hold(&self) -> MutexGuard<'_, ()> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

thread_local! {
    static INSTALLED: RefCell<Option<WorkerGate>> = const { RefCell::new(None) };
}

/// The clocks this thread starts pass `gate` until the returned guard drops.
pub fn install(gate: &WorkerGate) -> Installed {
    INSTALLED.with(|installed| *installed.borrow_mut() = Some(gate.clone()));
    Installed(())
}

pub struct Installed(());

impl Drop for Installed {
    fn drop(&mut self) {
        INSTALLED.with(|installed| *installed.borrow_mut() = None);
    }
}

pub(super) fn installed() -> Option<WorkerGate> {
    INSTALLED.with(|installed| installed.borrow().clone())
}
