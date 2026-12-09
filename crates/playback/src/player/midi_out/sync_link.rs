//! What ties the hosted transport sender to control and to the other output workers (ADR 0043
//! section 5; installment 1d part 2, the part 1 review's findings 5 and 6).
//!
//! **Retained control** ([`Mail`]): the runtime's sender lane with its plans' map book, the guard
//! outcome, explicit Resyncs, the stopped position and the idle tempo reach the worker through a mailbox in the shared state rather than
//! the bounded control queue. Control writes it under a short lock and it cannot refuse; the worker
//! takes everything at its next pass. The guard outcome and the binding are newest-wins, Resyncs
//! accumulate (one per port). Nothing is lost to backpressure; a worker that never runs again
//! leaves its ports pending, sending nothing (closed).
//!
//! **Sync port leases** ([`Lease`]): a sync output is one device whichever worker addresses it, and
//! during a device reopen two workers can (the old one retiring, possibly stalled in a driver past
//! its drop timeout, and its replacement). A worker sends transport bytes on a port only while it
//! holds the port's lease, and holds the lease's lock across the send, so a send and a hand-over
//! never interleave (Clock ticks included). The lease records whether the receiver may run (a Start
//! or Continue was the last transport message sent under it; a Clock changes nothing). A worker claims a lease before its sender may activate
//! the port: free, already its own, or held by a retired worker (its control handle dropped); a
//! claim never waits for a worker that is inside a send (it tries again next pass) and inherits the
//! receiver state, so a receiver left running is owed a Stop by the new holder, ahead of anything
//! else. A retired worker that resumes after its successor claimed finds the lease gone and sends
//! nothing: its exit Stop can never follow the successor's Start. A worker's exit releases its
//! leases after its exit Stops.
//!
//! Leases live in one process-wide table keyed by the backend's port domain
//! ([`transit_midi_io::MidiIo::domain`]) and the **resolved endpoint** identity of the opened
//! handle ([`transit_midi_io::OutputHandle::key`]), never the identity the port was requested by:
//! a key with a stale name and the endpoint's id, and a legacy id-less key that resolves to the same
//! identified endpoint, are one lease; an identified endpoint and an anonymous endpoint that share a
//! name and ordinal are two (the part 1 review round 2, finding 1). In-process fakes never share a
//! domain. A lease nobody holds, whose receiver is known stopped, and that no worker references, is
//! dropped from the table at the next lookup, so the table keeps only endpoints in use or left
//! possibly running.

use super::Shared;
use super::sync::{IdleCarry, Message};
use crate::plan_bridge::MapBook;
use crate::player::MidiGuardUpdate;
use crate::player::applied;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError, Weak};
use transit_midi_io::PortKey;

/// Control for the worker, retained until the worker takes it.
#[derive(Default)]
pub(super) struct Mail {
    /// The runtime's sender lane and the map book of its plans (newest wins).
    pub(super) bind: Option<(applied::Consumer, Arc<MapBook>)>,
    /// The outcome of the guard update control performed for a request revision (newest wins).
    pub(super) guard: Option<(u64, MidiGuardUpdate)>,
    /// Explicit Resyncs, one per port (the newest), each with the fault identity it was admitted for.
    pub(super) resync: Vec<super::sync_host::ResyncRequest>,
    /// Resyncs a real-time render's admission canceled before the worker took them: published as
    /// stale.
    pub(super) canceled: Vec<super::sync_host::ResyncRequest>,
    /// The host's newest stopped position (newest wins).
    pub(super) stopped: Option<super::sync::StoppedLocate>,
    /// The host's idle tempo: the session tempo at the stopped position (newest wins).
    pub(super) idle_tempo: Option<f64>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The worker that holds a lease.
struct Holder {
    instance: u64,
    shared: Weak<Shared>,
}

impl Holder {
    /// Its control handle dropped (or the worker is gone): its lease may be claimed.
    fn retired(&self) -> bool {
        self.shared.upgrade().is_none_or(|s| s.stop.load(Ordering::Acquire))
    }
}

#[derive(Default)]
struct State {
    holder: Option<Holder>,
    /// A Start or Continue was the last transport message sent under this lease.
    running: bool,
    /// What the last holder handed its successor at its end (its idle grid and spacing history:
    /// ADR 0043 section 5, "Audio-device handover"), taken by the next claim.
    carry: Option<IdleCarry>,
}

/// One sync output port's lease.
pub(super) struct Lease {
    domain: u64,
    key: PortKey,
    state: Mutex<State>,
}

/// What a claim found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Claim {
    /// Held now; `running`: the receiver may run (the previous holder's last transport message was
    /// a Start or Continue), so a Stop is owed first; `carry`: what the previous holder handed over.
    Held { running: bool, carry: Option<IdleCarry> },
    /// Held by a live worker, or a worker is inside a send under it: try again later.
    Busy,
}

/// The same endpoint, for two keys as opened handles resolved them: one backend, and the same id,
/// or both without one and the same name and (anonymous) ordinal. An identified endpoint is never
/// an anonymous one.
fn same_endpoint(a: &PortKey, b: &PortKey) -> bool {
    a.backend == b.backend
        && a.id.is_empty() == b.id.is_empty()
        && if a.id.is_empty() { a.name == b.name && a.ordinal == b.ordinal } else { a.id == b.id }
}

static LEASES: Mutex<Vec<Arc<Lease>>> = Mutex::new(Vec::new());

/// The lease of the endpoint `key` (as an opened handle resolved it) in the port domain `domain`.
pub(super) fn lease(domain: u64, key: &PortKey) -> Arc<Lease> {
    let mut leases = lock(&LEASES);
    // Only the table references it (no worker holds the `Arc`, so none is inside a send): drop it
    // when nobody holds it, its receiver is known stopped and it carries nothing for a successor.
    leases.retain(|l| {
        Arc::strong_count(l) > 1
            || match l.state.try_lock() {
                Ok(state) => state.holder.is_some() || state.running || state.carry.is_some(),
                Err(_) => true,
            }
    });
    if let Some(lease) = leases.iter().find(|l| l.domain == domain && same_endpoint(&l.key, key)) {
        return Arc::clone(lease);
    }
    let lease = Arc::new(Lease { domain, key: key.clone(), state: Mutex::new(State::default()) });
    leases.push(Arc::clone(&lease));
    lease
}

impl Lease {
    /// The lease is the endpoint `key` (as an opened handle resolved it).
    pub(super) fn names(&self, key: &PortKey) -> bool {
        same_endpoint(&self.key, key)
    }

    /// Claim the lease for the worker `instance` (whose shared state is `shared`), without waiting.
    pub(super) fn claim(&self, instance: u64, shared: &Arc<Shared>) -> Claim {
        let mut state = match self.state.try_lock() {
            Ok(state) => state,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => return Claim::Busy,
        };
        if state.holder.as_ref().is_some_and(|h| h.instance != instance && !h.retired()) {
            return Claim::Busy;
        }
        let changed = state.holder.as_ref().is_none_or(|h| h.instance != instance);
        state.holder = Some(Holder { instance, shared: Arc::downgrade(shared) });
        // A carry is handed to a new holder only (a holder claiming again keeps its own state).
        let carry = if changed { state.carry.take() } else { None };
        Claim::Held { running: state.running, carry }
    }

    /// Send `message` through `send` while the worker `instance` holds the lease, holding its lock
    /// across the send. `None`: the lease is no longer this worker's, and nothing was sent;
    /// otherwise whether the send succeeded.
    pub(super) fn send(&self, instance: u64, message: Message, send: impl FnOnce() -> bool) -> Option<bool> {
        let mut state = lock(&self.state);
        if !state.holder.as_ref().is_some_and(|h| h.instance == instance) {
            return None;
        }
        let sent = send();
        if sent {
            match message {
                Message::Start | Message::Continue => state.running = true,
                Message::Stop => state.running = false,
                Message::SongPosition(_) | Message::Clock => {}
            }
        }
        Some(sent)
    }

    /// The worker `instance`, at its end, leaves `carry` for the lease's next holder (replacing any
    /// earlier one; `None` clears it).
    pub(super) fn deposit(&self, instance: u64, carry: Option<IdleCarry>) {
        let mut state = lock(&self.state);
        if state.holder.as_ref().is_some_and(|h| h.instance == instance) {
            state.carry = carry;
        }
    }

    /// The worker `instance` lets the lease go (its exit, after its exit Stops).
    pub(super) fn release(&self, instance: u64) {
        let mut state = lock(&self.state);
        if state.holder.as_ref().is_some_and(|h| h.instance == instance) {
            state.holder = None;
        }
    }
}
