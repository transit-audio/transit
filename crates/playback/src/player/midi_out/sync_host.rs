//! The transport sender hosted on the output worker (ADR 0043 section 5; slice 1, installment 1d).
//!
//! The worker thread owns the [`Sender`] and serializes everything about it with its own loop:
//! configuration ([`Out::sync_outputs`], through the control queue: control repeats it until the
//! queue takes it), runtime binding and replacement with the runtime's sender lane of applied
//! evidence and the map book of its plans ([`Out::sync_bind`]; [`crate::player::applied::fan_out`],
//! [`crate::plan_bridge::MapBook`]), guard settlement ([`Out::sync_guard`]), explicit Resync
//! ([`Out::sync_resync`]), fault handling (inside the sender: loss checked before every message),
//! port opening independent of tracks and port closure (a send to a port that is not open fails,
//! which faults that port's sync), and dispatch. Each loop pass reads control, drains the sender
//! lane and observes every record with the map of the record's own plan, then dispatches what is
//! due before the note path's due events (equal-deadline sync precedes new note-ons).
//!
//! Binding, guard outcomes and Resyncs are retained in the shared mailbox until the worker takes
//! them ([`sync_link::Mail`]; part 1 review finding 6): none is lost to a full control queue.
//!
//! The guard: the sender's ports stay pending until the guard update for the current configuration
//! is acknowledged. The worker publishes the request ([`SyncStatus::guard`], scoped to this worker
//! by [`SyncStatus::instance`]); control performs the acknowledged guard-and-cutoff update on the
//! Player and hands the outcome back with [`Out::sync_guard`], so the first send of a port follows
//! its suppression and a relinquished port's suppression ends only after its owed Stop went out.
//! An acknowledgment activates the ports only once this worker holds every Transport port's lease
//! ([`sync_link::Lease`]; part 1 review finding 5): until then they stay pending and send nothing.
//! Every transport byte is sent under its port's lease.
//!
//! Maps (part 1 review finding 7): the plan bridge writes each plan's map into the book before the
//! plan reaches the callback, so a record's map is in the book when the record arrives; nothing
//! waits on a control message. The book keeps the newest maps and the active plan's however many
//! newer plans are issued, and the worker keeps the map it read last (the latest record's plan's).
//! A record whose plan has no map (an older plan the book no longer keeps) is observed against a
//! default map under a plan it cannot match, so the sender faults the ports rather than guess.

use super::sync::{Counts, GuardRequest, Outcome, PortConfig, Sender, Status, StoppedLocate};
use super::sync_link::{self, Claim, Lease};
use super::*;
use crate::plan_bridge::MapBook;
use crate::player::MidiGuardUpdate;
use crate::player::applied::{self, AppliedEvent};
use transit_mix::PlanGeneration;
use transit_time::TempoMap;

/// Sync output ports one worker can host.
pub const SYNC_PORTS: usize = 16;
/// Transport messages scheduled at once across the sync ports.
const SYNC_QUEUE: usize = 256;

/// One output port's sync switches, as control configures them.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncOutput {
    pub port: MidiOutPort,
    pub config: PortConfig,
}

/// One sync port as control sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncPortStatus {
    pub port: MidiOutPort,
    pub status: Status,
    pub label: Option<&'static str>,
    pub counts: Counts,
}

/// The hosted sender as control sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncStatus {
    /// The output worker that published it: its guard request revisions are its own.
    pub instance: u64,
    /// The guard update control is to perform: its revision and the ports it suppresses.
    pub guard: Option<(u64, Vec<MidiOutPort>)>,
    pub ports: Vec<SyncPortStatus>,
    /// The runtime whose evidence the sender follows.
    pub runtime: Option<u64>,
    /// Records refused as another runtime's or as old publications.
    pub stale: u64,
    /// Records not trusted because they may predate a reported loss.
    pub untrusted: u64,
}

pub(super) struct SyncHost {
    sender: Option<Sender>,
    /// Sender port index to its port, as configured.
    outputs: Vec<MidiOutPort>,
    /// Sender port index to the worker's port index.
    worker_ports: Vec<usize>,
    /// Sender port index to the port's lease, once claimed.
    leases: Vec<Option<Arc<Lease>>>,
    lane: Option<applied::Consumer>,
    runtime: Option<u64>,
    /// The bound runtime's map book.
    book: Option<Arc<MapBook>>,
    /// The map last read from the book, with its plan: the latest record's plan's map stays here
    /// whatever the book evicts.
    last: Option<(PlanGeneration, Arc<TempoMap>)>,
    fallback: TempoMap,
    records: Vec<AppliedEvent>,
    /// The guard request last published (revision), so status is republished when it moves.
    published: Option<u64>,
    /// A guard outcome not yet applied to the sender: applied once every Transport port's lease is
    /// held.
    guard: Option<(u64, MidiGuardUpdate)>,
}

impl SyncHost {
    pub(super) fn new(reset_fence: Arc<std::sync::atomic::AtomicU64>) -> Self {
        Self {
            sender: Some(Sender::new(SYNC_PORTS, SYNC_QUEUE).fenced(reset_fence)),
            outputs: Vec::with_capacity(SYNC_PORTS),
            worker_ports: Vec::with_capacity(SYNC_PORTS),
            leases: Vec::with_capacity(SYNC_PORTS),
            lane: None,
            runtime: None,
            book: None,
            last: None,
            fallback: TempoMap::default(),
            records: Vec::with_capacity(applied::CAPACITY),
            published: None,
            guard: None,
        }
    }

    /// The worker port `port` carries sync and is kept open: Transport on, or still in the guard
    /// request (draining an owed Stop).
    pub(super) fn uses(&self, port: usize) -> bool {
        let Some(sender) = &self.sender else { return false };
        let request = sender.guard_request();
        self.worker_ports.iter().enumerate().any(|(i, &p)| p == port && request.sending.contains(&i))
    }

    /// The map of the plan `plan`: the last one read, else the book's. Without it, a default map
    /// under a plan the record cannot carry, so the sender faults rather than guess.
    fn map_for(&mut self, plan: PlanGeneration) -> (&TempoMap, PlanGeneration) {
        if self.last.as_ref().is_none_or(|(generation, _)| *generation != plan)
            && let Some(map) = self.book.as_ref().and_then(|book| book.get(plan))
        {
            self.last = Some((plan, map));
        }
        match &self.last {
            Some((generation, map)) if *generation == plan => (map, *generation),
            _ => (&self.fallback, PlanGeneration::from_raw(plan.get() ^ 1)),
        }
    }
}

impl Worker {
    pub(super) fn sync_outputs(&mut self, outputs: Vec<SyncOutput>) {
        let Some(mut sender) = self.sync.sender.take() else { return };
        for output in &outputs {
            let index = match self.sync.outputs.iter().position(|p| *p == output.port) {
                Some(i) => i,
                None => {
                    let Some(i) = sender.add_port() else { continue };
                    self.sync.outputs.push(output.port.clone());
                    let worker = self.port_index(&output.port);
                    self.sync.worker_ports.push(worker);
                    self.sync.leases.push(None);
                    i
                }
            };
            sender.configure(index, output.config);
        }
        // A port no longer listed is switched off (its owed Stop still goes out first).
        for (i, port) in self.sync.outputs.iter().enumerate() {
            if !outputs.iter().any(|o| o.port == *port) {
                sender.configure(i, PortConfig::default());
            }
        }
        self.sync.sender = Some(sender);
        self.open_missing(true);
        self.dirty = true;
    }

    /// The control retained for this worker, in order: the binding, the guard
    /// outcome, the Resyncs.
    pub(super) fn sync_mail(&mut self) {
        if !self.shared.mail_pending.swap(false, Ordering::AcqRel) {
            return;
        }
        let mail = std::mem::take(&mut *self.shared.mail.lock().unwrap_or_else(PoisonError::into_inner));
        if let Some((lane, book)) = mail.bind {
            self.sync_bind(lane, book);
        }
        if let Some((revision, update)) = mail.guard {
            self.sync_guard(revision, update);
        }
        for port in &mail.resync {
            self.sync_resync(port);
        }
        if let Some(locate) = mail.stopped {
            self.sync_stopped(locate);
        }
    }

    /// The host's stopped position, after the binding, the guard and the Resyncs of the same pass,
    /// and before the lane is drained: evidence already in the lane is observed after it.
    fn sync_stopped(&mut self, locate: StoppedLocate) {
        let now = self.now();
        if let Some(sender) = &mut self.sync.sender {
            sender.stopped(locate, now);
        }
        self.dirty = true;
    }

    fn sync_bind(&mut self, lane: applied::Consumer, book: Arc<MapBook>) {
        let runtime = lane.runtime();
        if let Some(sender) = &mut self.sync.sender {
            sender.bind(runtime, lane.watch());
        }
        self.sync.lane = Some(lane);
        self.sync.runtime = Some(runtime);
        // A runtime numbers its plans afresh: the previous runtime's maps mean nothing now.
        self.sync.last = None;
        self.sync.book = Some(book);
        self.dirty = true;
    }

    fn sync_guard(&mut self, revision: u64, update: MidiGuardUpdate) {
        self.sync.guard = Some((revision, update));
        self.sync_claim();
        self.dirty = true;
    }

    /// Claim the lease of every port that is to send and holds none, then apply a guard outcome
    /// waiting for them. A claim inheriting a receiver that may run owes it a Stop first.
    ///
    /// A lease is the endpoint the port's open handle resolved to, not the key the port was
    /// requested by (round 2 review finding 1): a port that is not open claims nothing and stays
    /// pending; a port whose reopened handle resolved to another endpoint lets the old endpoint's
    /// lease go (a receiver it may have left running stays owed a Stop by that lease's next holder)
    /// and claims the new one.
    fn sync_claim(&mut self) {
        let Some(mut sender) = self.sync.sender.take() else { return };
        let domain = self.io.domain();
        for i in 0..self.sync.leases.len() {
            if !sender.wants(i) {
                continue;
            }
            let opened = self.sync.worker_ports.get(i).and_then(|&p| self.ports.get(p)).and_then(|p| p.handle.as_ref());
            let Some(key) = opened.map(|handle| handle.key().clone()) else { continue };
            if let Some(slot) = self.sync.leases.get_mut(i)
                && let Some(held) = slot.take_if(|held| !held.names(&key))
            {
                held.release(self.shared.instance);
            }
            if self.sync.leases.get(i).is_some_and(Option::is_some) {
                continue;
            }
            let lease = sync_link::lease(domain, &key);
            if let Claim::Held { running } = lease.claim(self.shared.instance, &self.shared) {
                if running {
                    sender.owe_stop(i);
                }
                if let Some(slot) = self.sync.leases.get_mut(i) {
                    *slot = Some(lease);
                }
                self.dirty = true;
            }
        }
        let leased = (0..self.sync.leases.len()).all(|i| !sender.transport(i) || self.sync.leases.get(i).is_some_and(Option::is_some));
        if leased && let Some((revision, update)) = self.sync.guard.take() {
            sender.guard_settled(revision, &update);
            self.dirty = true;
        }
        self.sync.sender = Some(sender);
    }

    fn sync_resync(&mut self, port: &MidiOutPort) {
        let now = self.now();
        let Some(index) = self.sync.outputs.iter().position(|p| p == port) else { return };
        let Some(mut sender) = self.sync.sender.take() else { return };
        // The latest trustworthy record's own plan (no anchor: the sender does nothing anyway).
        let anchor = sender.anchor_plan().unwrap_or_default();
        let (map, plan) = self.sync.map_for(anchor);
        sender.resync(index, map, plan, now);
        self.sync.sender = Some(sender);
        self.dirty = true;
    }

    /// Drain the sender lane and observe every record with its plan's map.
    pub(super) fn sync_drain(&mut self) {
        let Some(lane) = &mut self.sync.lane else { return };
        self.sync.records.clear();
        lane.drain(&mut self.sync.records);
        if self.sync.records.is_empty() {
            return;
        }
        let now = self.now();
        let Some(mut sender) = self.sync.sender.take() else { return };
        let records = std::mem::take(&mut self.sync.records);
        for record in &records {
            let (map, plan) = self.sync.map_for(record.plan);
            sender.observe(record, map, plan, now);
        }
        self.sync.records = records;
        self.sync.sender = Some(sender);
        self.dirty = true;
    }

    /// Send what the sender has due, through the worker's ports, each under its port's lease.
    pub(super) fn sync_dispatch(&mut self) {
        self.sync_claim();
        let Some(mut sender) = self.sync.sender.take() else { return };
        let now = self.now();
        let ports = std::mem::take(&mut self.sync.worker_ports);
        let leases = std::mem::take(&mut self.sync.leases);
        let instance = self.shared.instance;
        let attempts = sender.dispatch(now, &mut |wire| {
            let (Some(&port), Some(Some(lease))) = (ports.get(wire.port), leases.get(wire.port)) else { return Outcome::Failed };
            let (bytes, len) = wire.message.bytes();
            let message = bytes.get(..usize::from(len)).unwrap_or(&[]);
            // `None`: the lease went to another worker; nothing was sent.
            match lease.send(instance, wire.message, || self.send(port, message)) {
                Some(true) => Outcome::Sent,
                _ => Outcome::Failed,
            }
        });
        self.sync.worker_ports = ports;
        self.sync.leases = leases;
        if attempts > 0 || self.sync.published != Some(sender.guard_revision()) {
            self.dirty = true;
        }
        self.sync.sender = Some(sender);
    }

    /// The worker's exit: every receiver that may run gets its Stop now (under its lease: a lease a
    /// successor took sends nothing), then the leases go.
    pub(super) fn sync_release(&mut self) {
        if let Some(sender) = &mut self.sync.sender {
            sender.release();
        }
        self.sync_dispatch();
        for lease in self.sync.leases.iter_mut().filter_map(Option::take) {
            lease.release(self.shared.instance);
        }
    }

    /// The sender's earliest deadline, for the wait.
    pub(super) fn sync_next(&self) -> Option<u64> {
        self.sync.sender.as_ref().and_then(Sender::next_deadline)
    }

    /// The sender follows a runtime and has a port configured: the lane is polled like the rings.
    pub(super) fn sync_live(&self) -> bool {
        self.sync.lane.is_some() && !self.sync.outputs.is_empty()
    }

    pub(super) fn sync_status(&mut self) -> SyncStatus {
        let Some(sender) = &self.sync.sender else { return SyncStatus { instance: self.shared.instance, ..SyncStatus::default() } };
        let now = self.now();
        let GuardRequest { revision, sending } = sender.guard_request();
        self.sync.published = Some(revision);
        let guard = Some((revision, sending.iter().filter_map(|&i| self.sync.outputs.get(i).cloned()).collect()));
        let ports = self
            .sync
            .outputs
            .iter()
            .enumerate()
            .map(|(i, port)| SyncPortStatus {
                port: port.clone(),
                status: sender.status(i, now),
                label: sender.label(i, now),
                counts: sender.counts(i),
            })
            .collect();
        SyncStatus { instance: self.shared.instance, guard, ports, runtime: self.sync.runtime, stale: sender.stale(), untrusted: sender.untrusted() }
    }
}

impl Out {
    /// Leave control for the worker in its retained mailbox: never refused.
    fn mail(&self, write: impl FnOnce(&mut sync_link::Mail)) {
        write(&mut self.shared.mail.lock().unwrap_or_else(PoisonError::into_inner));
        self.shared.mail_pending.store(true, Ordering::Release);
        self.wake();
    }

    /// The sync outputs and their switches (ADR 0043: changed only while stopped). Sent when it
    /// changed; a full control queue leaves it for the caller's next call. A port left out is
    /// switched off.
    pub fn sync_outputs(&mut self, outputs: Vec<SyncOutput>) {
        if self.sync_last.as_ref() == Some(&outputs) {
            return;
        }
        if self.control.try_send(Control::SyncOutputs(outputs.clone())).is_ok() {
            self.sync_last = Some(outputs);
            self.wake();
        }
    }

    /// Follow the runtime whose sender lane this is, with the map book of its plans (a runtime
    /// replacement binds again).
    pub fn sync_bind(&mut self, lane: applied::Consumer, book: Arc<MapBook>) {
        self.mail(|mail| mail.bind = Some((lane, book)));
    }

    /// The outcome of the guard update control performed for the request of `revision`, published by
    /// the worker `instance`. False (and nothing delivered) when `instance` is not this worker.
    pub fn sync_guard(&mut self, instance: u64, revision: u64, update: MidiGuardUpdate) -> bool {
        if instance != self.shared.instance {
            return false;
        }
        self.mail(|mail| mail.guard = Some((revision, update)));
        true
    }

    /// An explicit Resync of `port` (ADR 0043 section 5). Only a port of the configuration the
    /// worker accepted can be resynced; the mailbox keeps at most one per port and at most
    /// [`SYNC_PORTS`] (the most one worker hosts), so it is bounded whatever control asks for.
    /// False: nothing was left (not a configured port, or the mailbox is full).
    pub fn sync_resync(&mut self, port: MidiOutPort) -> bool {
        if !self.sync_last.as_ref().is_some_and(|outputs| outputs.iter().any(|o| o.port == port)) {
            return false;
        }
        let mut left = false;
        self.mail(|mail| {
            if mail.resync.contains(&port) {
                left = true;
            } else if mail.resync.len() < SYNC_PORTS {
                mail.resync.push(port);
                left = true;
            }
        });
        left
    }

    /// The host's newest stopped position (ADR 0043 section 5), retained for the worker like the
    /// guard outcome (newest wins). A revision already handed over is not handed over again.
    pub fn sync_stopped(&mut self, locate: StoppedLocate) {
        if self.sync_stopped_taken(locate.reset_generation, locate.revision) {
            return;
        }
        self.sync_stopped_last = Some((locate.reset_generation, locate.revision));
        self.mail(|mail| mail.stopped = Some(locate));
    }

    /// A stopped position with this reset generation and revision, or a newer one, was handed over
    /// already ([`Self::sync_stopped`] does nothing with it).
    #[must_use]
    pub fn sync_stopped_taken(&self, reset_generation: u64, revision: u64) -> bool {
        self.sync_stopped_last.is_some_and(|last| (reset_generation, revision) <= last)
    }

    /// The host admitted session reset generation `reset_generation` (ADR 0043 section 5): stopped
    /// SPP work of an older generation whose fence read comes after this store is canceled
    /// ([`Sender::fenced`]); one whose read came before it may still be in flight. The host stores
    /// it before it applies the reset; never lowered.
    pub fn sync_fence(&self, reset_generation: u64) {
        self.shared.reset_fence.fetch_max(reset_generation, Ordering::AcqRel);
    }

    /// The reset fence now (caller integration tests).
    #[cfg(feature = "test-hooks")]
    #[must_use]
    pub fn sync_fence_now(&self) -> u64 {
        self.shared.reset_fence.load(Ordering::Acquire)
    }

    /// This output worker's instance.
    #[must_use]
    pub fn sync_instance(&self) -> u64 {
        self.shared.instance
    }

    /// The hosted sender's state as the worker last published it.
    #[must_use]
    pub fn sync_status(&self) -> SyncStatus {
        self.shared.sync.lock().map(|s| s.clone()).unwrap_or_else(|p| p.into_inner().clone())
    }
}

#[cfg(test)]
#[path = "sync_host_tests.rs"]
mod tests;
