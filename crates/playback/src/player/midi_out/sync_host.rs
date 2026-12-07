//! The transport sender hosted on the output worker (ADR 0043 section 5; slice 1, installment 1d).
//!
//! The worker thread owns the [`Sender`] and serializes everything about it with its own loop:
//! configuration ([`Out::sync_outputs`]), the tempo maps of the issued plans ([`Out::sync_map`]),
//! runtime binding and replacement with the runtime's sender lane of applied evidence
//! ([`Out::sync_bind`]; [`crate::player::applied::fan_out`]), guard settlement
//! ([`Out::sync_guard`]), explicit Resync ([`Out::sync_resync`]), fault handling (inside the
//! sender: loss checked before every message), port opening independent of tracks and port closure
//! (a send to a port that is not open fails, which faults that port's sync), and dispatch. Each
//! loop pass reads control, drains the sender lane and observes every record with the map of the
//! record's own plan, then dispatches what is due before the note path's due events (equal-deadline
//! sync precedes new note-ons).
//!
//! The guard: the sender's ports stay pending until the guard update for the current configuration
//! is acknowledged. The worker publishes the request ([`SyncStatus::guard`]); control performs the
//! acknowledged guard-and-cutoff update on the Player and hands the outcome back with
//! [`Out::sync_guard`], so the first send of a port follows its suppression and a relinquished port's
//! suppression ends only after its owed Stop went out.
//!
//! A record whose plan has no map here is observed with the newest map and that map's plan, which
//! faults the ports (the sender refuses to schedule against another plan's map); without any map a
//! record is observed against a default map under a plan it cannot match, with the same result.

use super::sync::{Counts, GuardRequest, Outcome, PortConfig, Sender, Status};
use super::*;
use crate::player::MidiGuardUpdate;
use crate::player::applied::{self, AppliedEvent};
use transit_mix::PlanGeneration;
use transit_time::TempoMap;

/// Sync output ports one worker can host.
pub const SYNC_PORTS: usize = 16;
/// Transport messages scheduled at once across the sync ports.
const SYNC_QUEUE: usize = 256;
/// Tempo maps kept for issued plans (the newest ones).
const MAPS: usize = 8;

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
    lane: Option<applied::Consumer>,
    runtime: Option<u64>,
    maps: Vec<(PlanGeneration, Arc<TempoMap>)>,
    fallback: TempoMap,
    records: Vec<AppliedEvent>,
    /// The guard request last published (revision), so status is republished when it moves.
    published: Option<u64>,
}

impl SyncHost {
    pub(super) fn new() -> Self {
        Self {
            sender: Some(Sender::new(SYNC_PORTS, SYNC_QUEUE)),
            outputs: Vec::with_capacity(SYNC_PORTS),
            worker_ports: Vec::with_capacity(SYNC_PORTS),
            lane: None,
            runtime: None,
            maps: Vec::with_capacity(MAPS + 1),
            fallback: TempoMap::default(),
            records: Vec::with_capacity(applied::CAPACITY),
            published: None,
        }
    }

    /// The worker port `port` carries sync and is kept open: Transport on, or still in the guard
    /// request (draining an owed Stop).
    pub(super) fn uses(&self, port: usize) -> bool {
        let Some(sender) = &self.sender else { return false };
        let request = sender.guard_request();
        self.worker_ports.iter().enumerate().any(|(i, &p)| p == port && request.sending.contains(&i))
    }

    fn map_for(&self, plan: PlanGeneration) -> (&TempoMap, PlanGeneration) {
        if let Some((generation, map)) = self.maps.iter().find(|(generation, _)| *generation == plan) {
            return (map, *generation);
        }
        match self.maps.last() {
            Some((generation, map)) => (map, *generation),
            // No map at all: a plan the record cannot carry, so the sender faults rather than guess.
            None => (&self.fallback, PlanGeneration::from_raw(plan.get() ^ 1)),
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

    pub(super) fn sync_bind(&mut self, lane: applied::Consumer) {
        let runtime = lane.runtime();
        if let Some(sender) = &mut self.sync.sender {
            sender.bind(runtime, lane.watch());
        }
        self.sync.lane = Some(lane);
        self.sync.runtime = Some(runtime);
        self.dirty = true;
    }

    pub(super) fn sync_map(&mut self, plan: PlanGeneration, map: Arc<TempoMap>) {
        self.sync.maps.retain(|(generation, _)| *generation != plan);
        self.sync.maps.push((plan, map));
        if self.sync.maps.len() > MAPS {
            self.sync.maps.remove(0);
        }
    }

    pub(super) fn sync_guard(&mut self, revision: u64, update: &MidiGuardUpdate) {
        if let Some(sender) = &mut self.sync.sender {
            sender.guard_settled(revision, update);
        }
        self.dirty = true;
    }

    pub(super) fn sync_resync(&mut self, port: &MidiOutPort) {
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

    /// Send what the sender has due, through the worker's ports.
    pub(super) fn sync_dispatch(&mut self) {
        let Some(mut sender) = self.sync.sender.take() else { return };
        let now = self.now();
        let ports = std::mem::take(&mut self.sync.worker_ports);
        let attempts = sender.dispatch(now, &mut |wire| {
            let Some(&port) = ports.get(wire.port) else { return Outcome::Failed };
            let (bytes, len) = wire.message.bytes();
            if self.send(port, bytes.get(..usize::from(len)).unwrap_or(&[])) { Outcome::Sent } else { Outcome::Failed }
        });
        self.sync.worker_ports = ports;
        if attempts > 0 || self.sync.published != Some(sender.guard_revision()) {
            self.dirty = true;
        }
        self.sync.sender = Some(sender);
    }

    /// The worker's exit: every receiver that may run gets its Stop now.
    pub(super) fn sync_release(&mut self) {
        if let Some(sender) = &mut self.sync.sender {
            sender.release();
        }
        self.sync_dispatch();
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
        let Some(sender) = &self.sync.sender else { return SyncStatus::default() };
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
        SyncStatus { guard, ports, runtime: self.sync.runtime, stale: sender.stale(), untrusted: sender.untrusted() }
    }
}

impl Out {
    fn sync_control(&mut self, control: Control, what: &str) {
        match self.control.try_send(control) {
            Ok(()) => self.wake(),
            // Full: the caller repeats it at its next service (each is idempotent or newest-wins).
            Err(_) => self.error = Some(format!("MIDI output control queue is full ({what})")),
        }
    }

    /// The sync outputs and their switches (ADR 0043: changed only while stopped). Sent when it
    /// changed. A port left out is switched off.
    pub fn sync_outputs(&mut self, outputs: Vec<SyncOutput>) {
        if self.sync_last.as_ref() == Some(&outputs) {
            return;
        }
        if self.control.try_send(Control::SyncOutputs(outputs.clone())).is_ok() {
            self.sync_last = Some(outputs);
            self.wake();
        }
    }

    /// Follow the runtime whose sender lane this is (a runtime replacement binds again).
    pub fn sync_bind(&mut self, lane: applied::Consumer) {
        self.sync_control(Control::SyncBind(lane), "sync runtime");
    }

    /// The tempo map of the issued plan `plan`.
    pub fn sync_map(&mut self, plan: PlanGeneration, map: Arc<TempoMap>) {
        self.sync_control(Control::SyncMap(plan, map), "sync map");
    }

    /// The outcome of the guard update control performed for the request of `revision`.
    pub fn sync_guard(&mut self, revision: u64, update: MidiGuardUpdate) {
        self.sync_control(Control::SyncGuard { revision, update }, "sync guard");
    }

    /// An explicit Resync of `port` (ADR 0043 section 5).
    pub fn sync_resync(&mut self, port: MidiOutPort) {
        self.sync_control(Control::SyncResync(port), "sync resync");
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
