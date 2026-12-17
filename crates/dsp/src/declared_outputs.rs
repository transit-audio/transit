//! The extra outputs a live instance declares now (ADR 0068), shared between the instance and the
//! host side that shows them ([`crate::Plugin::declared_outputs`]).
//!
//! A format host writes the list at every configuration of the instance (its first activation, a
//! re-preparation, a layout change the plug-in requests); the reader compares [`DeclaredOutputs::version`]
//! with the one it last read and takes [`DeclaredOutputs::get`] only when it moved. Main and control
//! threads only: the list sits behind a lock and is cloned (never the audio thread).

use crate::OutputDesc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

/// The current list and a counter bumped whenever it changes (see the module docs).
#[derive(Debug, Default)]
pub struct DeclaredOutputs {
    version: AtomicU64,
    list: Mutex<Vec<OutputDesc>>,
}

impl DeclaredOutputs {
    /// Publishes `outputs` as the instance's list; the version moves only when the list differs.
    pub fn set(&self, outputs: Vec<OutputDesc>) {
        let mut list = self.list.lock().unwrap_or_else(PoisonError::into_inner);
        if *list != outputs {
            *list = outputs;
            self.version.fetch_add(1, Ordering::AcqRel);
        }
    }

    /// The list as last published.
    #[must_use]
    pub fn get(&self) -> Vec<OutputDesc> {
        self.list.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// How many times the list changed: a reader that saw this number has seen the current list.
    #[must_use]
    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(index: u32) -> OutputDesc {
        OutputDesc { index, id: None, name: format!("Out {index}"), channels: 2 }
    }

    #[test]
    fn the_version_moves_only_when_the_list_changes() {
        let d = DeclaredOutputs::default();
        assert_eq!((d.version(), d.get()), (0, vec![]));
        d.set(vec![out(1), out(2)]);
        assert_eq!((d.version(), d.get()), (1, vec![out(1), out(2)]));
        d.set(vec![out(1), out(2)]);
        assert_eq!(d.version(), 1, "the same list again is no change");
        d.set(vec![out(1)]);
        assert_eq!((d.version(), d.get()), (2, vec![out(1)]));
        d.set(Vec::new());
        assert_eq!((d.version(), d.get()), (3, vec![]));
    }
}
