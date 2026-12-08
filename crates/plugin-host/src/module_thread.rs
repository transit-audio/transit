//! One host thread per plug-in module (ADR 0018, issue: two instances of one module on two host
//! threads).
//!
//! VST3 and CLAP give a plug-in module one main thread: its factory, every instance's creation,
//! `initialize`/`init`, state restore, editor and later main-thread calls are expected from that
//! one thread, and a module may keep state that its instances share on that assumption. The host
//! keeps an instance on the thread that made it ([`crate::Ctx::adopt`]); this module keeps every
//! creation of a module's plug-ins on one thread too:
//!
//! - A creation names its plug-in ([`crate::Host::submit_for`]). The module is known by the
//!   plug-in id and, when a scan lists it, by the binary the plug-in lives in, so two plug-ins of
//!   one binary share a thread.
//! - The first creation of a module that starts running binds the module to its thread for the
//!   rest of the process ([`take`]). Before that the module has made no call, so its queued
//!   creation may still move to a fresh thread like any other.
//! - A later creation of a bound module is sent to that thread ([`route`]) and waits there, also
//!   behind a slow creation: the slow-load spill moves only creations of other modules
//!   ([`bound_to`]). A thread that receives a creation of a module bound elsewhere hands it on
//!   instead of running it.
//! - A bound thread that is wedged (past its budget), given up on or gone no longer holds its
//!   modules: their new creations go to the current thread, and so do the creations already
//!   queued on it (`Host::rehome`, run by every check), and the current thread
//!   takes the module over. That is the recorded Not responding, Retry and Give up behavior (ADR
//!   0018 section 5, issues #82 and #205), kept as it was; it is logged.
//! - Two plug-ins of one binary made before a scan listed it are keyed by id only and may bind to
//!   two threads. Once the scan names the binary, its key is looked up first, so the next creation
//!   of either binds the binary and both ids to one thread; instances already made stay on the
//!   thread that made them.
//! - A binary key not bound yet takes the thread of a plug-in of the binary that is (the scan
//!   lists the binary's plug-ins, its siblings): a plug-in made before the scan named its binary
//!   keeps the binary on its thread when a sibling is first made after the scan.
//! - The first key whose thread responds wins: when the binary's thread stops responding but the
//!   plug-in's own thread (or a sibling's) responds, the creation goes there, and the binary is
//!   rebound to it; the module is moved off a thread only when none of its threads responds.

use crate::{Inner, Job, JobCell, Worker, lock};
use std::collections::HashMap;
use std::sync::Arc;

/// A plug-in module as a creation names it ([`crate::Host::submit_for`]).
pub(crate) struct Module {
    /// The keys it is known by, the binary first: these are bound to the thread that makes it.
    keys: Box<[Arc<str>]>,
    /// The other plug-ins the scan lists in the same binary (never bound by this creation).
    siblings: Box<[Arc<str>]>,
}

/// Plug-in `id`'s module: the id itself, and the binary it lives in with the binary's other
/// plug-ins when a scan lists it (never loads or scans anything).
pub(crate) fn module(id: &str) -> Module {
    let (binary, siblings) = if id.starts_with(transit_clap_host::ID_PREFIX) {
        (transit_clap_host::binary_of(id), transit_clap_host::listed_with(id))
    } else if id.starts_with(transit_vst3_host::ID_PREFIX) {
        (transit_vst3_host::binary_of(id), transit_vst3_host::listed_with(id))
    } else {
        (None, Vec::new())
    };
    // The binary first: its binding wins over a plug-in id's ([`owner`]), so ids of one binary
    // bound to two threads before a scan named it converge on one thread once it does.
    let mut keys: Vec<Arc<str>> = binary.map(|path| Arc::from(format!("binary:{}", path.display()))).into_iter().collect();
    keys.push(Arc::from(id));
    Module { keys: keys.into_boxed_slice(), siblings: siblings.into_iter().map(Arc::from).collect() }
}

/// The thread module `m` is bound to, if any: the first of its keys (the binary first), then of
/// its siblings, whose thread responds; when none responds, the thread of its first bound key.
fn owner(map: &HashMap<Arc<str>, Arc<Worker>>, m: &Module) -> Option<Arc<Worker>> {
    let bound = || m.keys.iter().chain(m.siblings.iter()).filter_map(|k| map.get(k));
    bound().find(|w| w.responsive()).or_else(|| bound().next()).cloned()
}

/// Where a new creation of module `m` goes: the module's thread while it responds; `None` (the
/// current thread) for a module not bound yet or none of whose threads responds.
pub(crate) fn route(inner: &Inner, m: &Module) -> Option<Arc<Worker>> {
    owner(&lock(&inner.modules), m).filter(|w| w.responsive())
}

/// Whether `cell` is a creation of a module bound to `worker` (it must stay on that thread).
pub(crate) fn bound_to(inner: &Inner, cell: &JobCell, worker: &Arc<Worker>) -> bool {
    cell.module.as_ref().and_then(|m| owner(&lock(&inner.modules), m)).is_some_and(|w| Arc::ptr_eq(&w, worker))
}

/// Takes `cell`'s job for `worker`, which is about to run it. A creation of a module not bound
/// yet binds it to `worker`; one bound to another thread that responds is handed on to that
/// thread (`None` here: that thread runs it); one none of whose threads responds any more
/// rebinds the module to `worker`. The binding and the claim are one step under the modules lock,
/// so two threads never both start a module.
pub(crate) fn take(inner: &Inner, worker: &Arc<Worker>, cell: &Arc<JobCell>) -> Option<Job> {
    let Some(m) = cell.module.as_ref() else { return cell.take() };
    let mut map = lock(&inner.modules);
    if cell.claimed() {
        return None;
    }
    match owner(&map, m) {
        Some(owner) if Arc::ptr_eq(&owner, worker) => {}
        Some(owner) if owner.responsive() && owner.adopt_creation(Arc::clone(cell)) => return None,
        Some(owner) => log::warn!(
            "plug-in host: {} does not respond; new instances of {} are made on {} from now on",
            owner.name,
            m.keys.last().map_or("its plug-in", |k| &**k),
            worker.name
        ),
        None => {}
    }
    for key in &m.keys {
        map.insert(Arc::clone(key), Arc::clone(worker));
    }
    cell.take()
}
