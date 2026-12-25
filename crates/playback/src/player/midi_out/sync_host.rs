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
//! Slots (ADR 0043 amendment 2026-12-07 (2), item 2, rule 6): the sender has [`SYNC_PORTS`] slots.
//! A served port is hosted in a free slot; a port that stops being served keeps its slot while it
//! owes a Stop (it drains) and frees it then; a served port that finds no free slot waits, and
//! waiting ports are hosted in the configuration's order whenever a slot frees. Per-port fault
//! records live outside the slots, keyed by the port: a port's fault count only rises in this
//! worker, and a port hosted again resumes its record (an unresolved fault is hosted faulted).
//!
//! The guard: the sender's ports stay pending until the guard update for the current configuration
//! is acknowledged. The guard set holds only open ports (and draining ones): a port that failed to
//! open stays configured and is retried by the port poll, outside the guard set. The worker publishes the request ([`SyncStatus::guard`], scoped to this worker
//! by [`SyncStatus::instance`]); control performs the acknowledged guard-and-cutoff update on the
//! Player and hands the outcome back with [`Out::sync_guard`], so the first send of a port follows
//! its suppression and a relinquished port's suppression ends only after its owed Stop went out.
//! An acknowledgment activates the ports only once this worker holds the lease of every port of the
//! guard set ([`sync_link::Lease`]; part 1 review finding 5): until then they stay pending and send
//! nothing.
//! Every transport byte is sent under its port's lease.
//!
//! Maps (part 1 review finding 7): the plan bridge writes each plan's map into the book before the
//! plan reaches the callback, so a record's map is in the book when the record arrives; nothing
//! waits on a control message. The book keeps the newest maps, the active plan's however many
//! newer plans are issued, and every map at or after this worker's watermark (the newest plan a
//! record it consumed named, claimed at 0 at the binding and kept there until its first record is
//! consumed: ADR 0066 section 6), up
//! to its bound; the worker keeps the map it read last (the latest record's plan's).
//! A record whose plan has no map (an older plan the book no longer keeps) is observed against a
//! default map under a plan it cannot match, so the sender faults the ports rather than guess.

use super::sync::{Counts, GuardRequest, Message, Outcome, PortConfig, ResyncOutcome, Sender, Status, StoppedLocate};
use super::sync_link::{self, Claim, Lease};
use super::*;
use crate::plan_bridge::{MapBook, MapWatermark};
use crate::player::MidiGuardUpdate;
use crate::player::applied::{self, AppliedEvent};
use transit_mix::PlanGeneration;
use transit_model::midi_sync::{SyncPort, SyncPrefs};
use transit_time::TempoMap;

/// Sync output ports one worker can host.
pub const SYNC_PORTS: usize = 16;

/// A configured port is served (hosted, or waiting for a slot) while it sends something: Transport
/// or Clock (slice 2).
fn serves(config: &PortConfig) -> bool {
    config.transport || config.clock
}
/// Transport messages scheduled at once across the sync ports.
const SYNC_QUEUE: usize = 256;

/// One output port's sync switches, as control configures them.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncOutput {
    pub port: MidiOutPort,
    pub config: PortConfig,
}

/// The outputs the sender serves, from the stored sync preferences and the `connected` ports
/// (ADR 0043 amendment 2026-12-07 (2), item 2 rule 6): configured sending, connected, each from its
/// first stored entry with its effective switches and delay, named by the connected port's identity
/// (the one the backend enumerates now, so a saved port whose device was renamed is served under its
/// current name). An output of the effective source's device is never served: following that device
/// suspends sending to it. Any front end hands these (and [`SyncPrefs::absent_outputs`]) to the
/// worker as data.
#[must_use]
pub fn served_outputs(prefs: &SyncPrefs, connected: &[SyncPort]) -> Vec<SyncOutput> {
    let source = prefs.effective_source().map(|i| &i.port);
    let same_device = |out: &SyncPort| source.is_some_and(|s| transit_model::same_midi_device(&s.backend, &s.name, &s.id, &out.out_port()));
    prefs
        .output_ports()
        .filter_map(|o| {
            let present = connected.iter().find(|c| c.same_port(&o.port))?;
            if same_device(present) || same_device(&o.port) {
                return None;
            }
            let effective = prefs.effective_output(&o.port);
            (effective.transport || effective.clock).then(|| SyncOutput {
                port: present.out_port(),
                config: PortConfig {
                    transport: effective.transport,
                    song_position: effective.song_position,
                    clock: effective.clock,
                    idle_clock: effective.idle_clock,
                    output_delay_ms: f64::from(o.output_delay_ms()),
                },
            })
        })
        .collect()
}

/// Whether the worker holds a hosted port open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenState {
    /// The worker holds an open handle for it.
    Open,
    /// The backend enumerates it but its open failed; the port poll retries it.
    Failed,
}

/// One hosted sync port as control sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncPortStatus {
    pub port: MidiOutPort,
    pub status: Status,
    pub label: Option<&'static str>,
    /// While [`Status::WaitingForBar`]: the first sample inside the bar line the start waits for
    /// ([`Sender::bar_target`]), `None` otherwise.
    pub bar_target: Option<transit_time::Samples>,
    /// The slot's counts (a slot's port starts from zero; the fault count that identifies a fault
    /// is the record's, [`SyncRecord::faults`]).
    pub counts: Counts,
    /// `None`: not open yet (pending or missing).
    pub open: Option<OpenState>,
}

/// What an explicit Resync request did, as the worker published it (ADR 0043 amendment
/// 2026-12-07 (2), item 4, the worker-side outcomes in their order).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResyncResult {
    /// Another worker's request, another fault count, or no unresolved fault: nothing changed.
    /// Also every request a real-time render's admission canceled in the mailbox.
    Stale,
    /// The port is not hosted with Transport on and active: nothing changed, the fault stays.
    Inactive,
    /// No trustworthy current evidence: the port stays faulted and owes only its Stop.
    Uncertain,
    /// The fault is resolved: a new generation, the sticky Stop first, the ordered start while
    /// transit plays.
    Recovered,
}

/// An explicit Resync request: the port and the fault identity it was admitted for (the worker
/// instance and that port's fault count in its record).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResyncRequest {
    pub port: MidiOutPort,
    pub worker: u64,
    pub count: u64,
}

/// A port's last Resync result, with the fault identity it applied to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LastResync {
    pub worker: u64,
    pub count: u64,
    pub result: ResyncResult,
}

/// The worker's record of a port it has hosted, kept outside the slots (item 2, rule 6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncRecord {
    pub port: MidiOutPort,
    /// Faults so far in this worker; only rises, whatever slots the port held.
    pub faults: u64,
    /// The latest fault is unresolved (no Resync recovered it, no fresh applied start cleared it).
    pub unresolved: bool,
    pub last_resync: Option<LastResync>,
    /// The last transport message the port sent (a port hosted again with an unresolved fault owes
    /// a Stop unless it was a Stop).
    pub last_sent: Option<Message>,
}

/// What an explicit Resync request met when control left it for the worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResyncAdmission {
    /// Left in the worker's mailbox.
    Admitted,
    /// The configuration last handed to the worker does not list the port.
    NotServed,
    /// The mailbox holds as many requests as one worker can host ports, none for this port.
    MailboxFull,
}

/// The hosted sender as control sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncStatus {
    /// The output worker that published it: its guard request revisions are its own.
    pub instance: u64,
    /// The guard update control is to perform: its revision and the ports it suppresses.
    pub guard: Option<(u64, Vec<MidiOutPort>)>,
    /// The hosted ports (a port waiting for a slot is not listed).
    pub ports: Vec<SyncPortStatus>,
    /// Every port this worker has hosted.
    pub records: Vec<SyncRecord>,
    /// The runtime whose evidence the sender follows.
    pub runtime: Option<u64>,
    /// Records refused as another runtime's or as old publications.
    pub stale: u64,
    /// Records not trusted because they may predate a reported loss.
    pub untrusted: u64,
}

impl SyncStatus {
    /// The worker's record of `port`, if it has hosted it.
    #[must_use]
    pub fn record(&self, port: &MidiOutPort) -> Option<&SyncRecord> {
        self.records.iter().find(|r| r.port.same_port(port))
    }

    /// The hosted status of `port`, if it is hosted.
    #[must_use]
    pub fn hosted(&self, port: &MidiOutPort) -> Option<&SyncPortStatus> {
        self.ports.iter().find(|p| p.port.same_port(port))
    }
}

pub(super) struct SyncHost {
    sender: Option<Sender>,
    /// The configuration last taken, in its order (the served ports).
    config: Vec<SyncOutput>,
    /// Per-port records, outside the slots.
    records: Vec<SyncRecord>,
    /// Per slot: the slot's fault count already folded into its port's record.
    folded: Vec<u64>,
    /// Sender port index (slot) to its port, as hosted (a freed slot keeps its last port until
    /// reused; [`Sender::wants`] and the sender's hosting say whether it is in use).
    outputs: Vec<MidiOutPort>,
    /// Sender port index to the worker's port index.
    worker_ports: Vec<usize>,
    /// Sender port index to the port's lease, once claimed.
    leases: Vec<Option<Arc<Lease>>>,
    lane: Option<applied::Consumer>,
    runtime: Option<u64>,
    /// The bound runtime's map book.
    book: Option<Arc<MapBook>>,
    /// This worker's watermark in that book (ADR 0066 section 6): the newest plan a record it
    /// consumed named, so the book keeps every map a record still to come can name.
    mark: Option<MapWatermark>,
    /// The map last read from the book, with its plan: the latest record's plan's map stays here
    /// whatever the book evicts.
    last: Option<(PlanGeneration, Arc<TempoMap>)>,
    fallback: Arc<TempoMap>,
    /// Ports freed while their device was gone: hosted again, their idle clock stays silent until
    /// a fresh start or a Resync (ADR 0043 section 6, an output reconnect). An entry lasts while
    /// control lists the port as configured sending and absent: a port turned off while its device
    /// was gone is not a reconnection when it is turned on again (review item 8). At most
    /// [`SYNC_PORTS`] entries (the oldest goes), moved in from the freed slot: no allocation.
    lost: Vec<MidiOutPort>,
    /// The configured sending outputs whose device is not connected, as control last listed them.
    absent: Vec<MidiOutPort>,
    evidence: Vec<AppliedEvent>,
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
            config: Vec::with_capacity(SYNC_PORTS),
            records: Vec::with_capacity(SYNC_PORTS),
            folded: Vec::with_capacity(SYNC_PORTS),
            outputs: Vec::with_capacity(SYNC_PORTS),
            worker_ports: Vec::with_capacity(SYNC_PORTS),
            leases: Vec::with_capacity(SYNC_PORTS),
            lane: None,
            runtime: None,
            book: None,
            mark: None,
            last: None,
            fallback: Arc::new(TempoMap::default()),
            lost: Vec::with_capacity(SYNC_PORTS),
            absent: Vec::new(),
            evidence: Vec::with_capacity(applied::CAPACITY),
            published: None,
            guard: None,
        }
    }

    /// What control writes of each issued plan of the runtime.
    pub(super) fn book(&self) -> Option<Arc<MapBook>> {
        self.book.clone()
    }

    /// [`Self::book`] without a runtime.
    #[cfg(test)]
    pub(super) fn set_book(&mut self, book: Arc<MapBook>) {
        self.book = Some(book);
    }

    /// The worker port `port` carries sync and is kept open (or opened): a hosted slot with
    /// Transport on, or draining an owed Stop.
    pub(super) fn uses(&self, port: usize) -> bool {
        let Some(sender) = &self.sender else { return false };
        self.worker_ports.iter().enumerate().any(|(i, &p)| p == port && sender.wants(i))
    }

    /// Fold the slot `slot`'s new faults, fault state and last message into its port's record.
    fn fold(&mut self, slot: usize) {
        let Some(sender) = &self.sender else { return };
        let (Some(port), Some(folded)) = (self.outputs.get(slot), self.folded.get_mut(slot)) else { return };
        let faults = sender.counts(slot).faults;
        let new = faults.saturating_sub(*folded);
        *folded = faults;
        let record = match self.records.iter().position(|r| r.port.same_port(port)) {
            Some(at) => &mut self.records[at],
            None => {
                self.records.push(SyncRecord { port: port.clone(), faults: 0, unresolved: false, last_resync: None, last_sent: None });
                let last = self.records.len() - 1;
                &mut self.records[last]
            }
        };
        // The identity the port is hosted by now (a renamed device keeps its record: same port).
        record.port.clone_from(port);
        record.faults += new;
        record.unresolved = sender.faulted(slot);
        if let Some(sent) = sender.last_sent(slot) {
            record.last_sent = Some(sent);
        }
    }

    fn record_mut(&mut self, port: &MidiOutPort) -> &mut SyncRecord {
        match self.records.iter().position(|r| r.port.same_port(port)) {
            Some(at) => &mut self.records[at],
            None => {
                self.records.push(SyncRecord { port: port.clone(), faults: 0, unresolved: false, last_resync: None, last_sent: None });
                let last = self.records.len() - 1;
                &mut self.records[last]
            }
        }
    }

    /// The slot hosting `port`, if it is hosted.
    fn slot_of(&self, port: &MidiOutPort) -> Option<usize> {
        let sender = self.sender.as_ref()?;
        self.outputs.iter().enumerate().position(|(i, p)| p.same_port(port) && sender.hosted(i))
    }

    /// The map of the plan `plan`: the last one read, else the book's. Without it, a default map
    /// under a plan the record cannot carry, so the sender faults rather than guess.
    fn map_for(&mut self, plan: PlanGeneration) -> (&Arc<TempoMap>, PlanGeneration) {
        if self.last.as_ref().is_none_or(|(generation, _)| *generation != plan)
            && let Some(map) = self.book.as_ref().and_then(|book| book.get(plan))
        {
            self.last = Some((plan, map));
        }
        // The record's map is taken: the book need not keep older ones for this worker.
        if let (Some(mark), Some((generation, _))) = (&self.mark, &self.last)
            && *generation == plan
        {
            mark.consumed(plan);
        }
        match &self.last {
            Some((generation, map)) if *generation == plan => (map, *generation),
            _ => (&self.fallback, PlanGeneration::from_raw(plan.get() ^ 1)),
        }
    }
}

impl Worker {
    /// The served configuration (ADR 0043 amendment 2026-12-07 (2), item 2, rule 6): each hosted
    /// port takes its switches, a hosted port no longer listed is switched off (its owed Stop still
    /// goes out first, holding its slot), and the listed ports without a slot are hosted in order
    /// as slots free ([`Self::sync_settle`]); none is skipped. `absent`: the configured sending
    /// outputs whose device is not connected; a reconnection hold is kept only for those.
    pub(super) fn sync_outputs(&mut self, outputs: Vec<SyncOutput>, absent: Vec<MidiOutPort>) {
        let Some(mut sender) = self.sync.sender.take() else { return };
        for (i, port) in self.sync.outputs.iter().enumerate() {
            if !sender.hosted(i) {
                continue;
            }
            let config = outputs.iter().find(|o| o.port.same_port(port)).map_or_else(PortConfig::default, |o| o.config);
            sender.configure(i, config);
        }
        self.sync.sender = Some(sender);
        self.sync.config = outputs;
        self.sync.absent = absent;
        self.sync_settle();
        // A port neither served nor absent was turned off: its return is no reconnection.
        let absent = &self.sync.absent;
        self.sync.lost.retain(|l| absent.iter().any(|a| a.same_port(l)));
        self.open_missing(true);
        self.dirty = true;
    }

    /// Fold every hosted slot into its record, free the slots whose port is no longer served and
    /// owes nothing, then host the waiting served ports in the configuration's order while slots
    /// are free. A port hosted again with an unresolved fault is hosted faulted.
    pub(super) fn sync_settle(&mut self) {
        let Some(sender) = &self.sync.sender else { return };
        let hosted: Vec<usize> = (0..self.sync.outputs.len()).filter(|&i| sender.hosted(i)).collect();
        for &i in &hosted {
            self.sync.fold(i);
        }
        let Some(mut sender) = self.sync.sender.take() else { return };
        for i in hosted {
            let served = self.sync.outputs.get(i).is_some_and(|port| self.sync.config.iter().any(|o| o.port.same_port(port) && serves(&o.config)));
            if served || !sender.freeable(i) {
                continue;
            }
            let gone = self.sync.worker_ports.get(i).and_then(|&p| self.ports.get(p)).is_some_and(|p| matches!(p.state, DestinationState::Missing));
            let absent = self.sync.outputs.get(i).is_some_and(|port| self.sync.absent.iter().any(|a| a.same_port(port)));
            if (gone || absent)
                && let Some(port) = self.sync.outputs.get_mut(i)
                && !self.sync.lost.iter().any(|l| l.same_port(port))
            {
                if self.sync.lost.len() == self.sync.lost.capacity() {
                    self.sync.lost.remove(0);
                }
                // The freed slot's identity moves into the entry (the slot keeps an empty port until
                // reused): nothing is cloned.
                self.sync.lost.push(std::mem::take(port));
            }
            sender.free_port(i);
            if let Some(lease) = self.sync.leases.get_mut(i).and_then(Option::take) {
                lease.release(self.shared.instance);
            }
            self.dirty = true;
        }
        let waiting: Vec<SyncOutput> = self
            .sync
            .config
            .iter()
            .filter(|o| serves(&o.config) && !self.sync.outputs.iter().enumerate().any(|(i, p)| p.same_port(&o.port) && sender.hosted(i)))
            .cloned()
            .collect();
        let mut opened = false;
        for output in waiting {
            let Some(slot) = sender.add_port() else { break };
            let worker = self.port_index(&output.port);
            if slot == self.sync.outputs.len() {
                self.sync.outputs.push(output.port.clone());
                self.sync.worker_ports.push(worker);
                self.sync.leases.push(None);
                self.sync.folded.push(0);
            } else {
                if let Some(lease) = self.sync.leases.get_mut(slot).and_then(Option::take) {
                    lease.release(self.shared.instance);
                }
                if let (Some(p), Some(w), Some(f)) =
                    (self.sync.outputs.get_mut(slot), self.sync.worker_ports.get_mut(slot), self.sync.folded.get_mut(slot))
                {
                    *p = output.port.clone();
                    *w = worker;
                    *f = 0;
                }
            }
            sender.configure(slot, output.config);
            if let Some(record) = self.sync.records.iter().find(|r| r.port.same_port(&output.port) && r.unresolved) {
                sender.restore_fault(slot, record.last_sent);
            }
            if let Some(at) = self.sync.lost.iter().position(|l| l.same_port(&output.port)) {
                self.sync.lost.swap_remove(at);
                sender.hold_idle(slot);
            }
            opened = true;
            self.dirty = true;
        }
        self.sync.sender = Some(sender);
        if opened {
            // A port hosted in a freed slot is opened now, not at the next port poll.
            self.open_missing(true);
        }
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
        // Canceled by a real-time render's admission before this worker took them: stale.
        for request in &mail.canceled {
            self.sync.record_mut(&request.port).last_resync =
                Some(LastResync { worker: request.worker, count: request.count, result: ResyncResult::Stale });
            self.dirty = true;
        }
        for request in &mail.resync {
            self.sync_resync(request);
        }
        if let Some(locate) = mail.stopped {
            self.sync_stopped(locate);
        }
        if let Some(bpm) = mail.idle_tempo {
            let now = self.now();
            if let Some(sender) = &mut self.sync.sender {
                sender.set_idle_tempo(bpm, now);
            }
            self.dirty = true;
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
        let now = self.now();
        if let Some(sender) = &mut self.sync.sender {
            sender.bind_at(runtime, lane.watch(), now);
        }
        self.sync.lane = Some(lane);
        self.sync.runtime = Some(runtime);
        // A runtime numbers its plans afresh: the previous runtime's maps mean nothing now.
        self.sync.last = None;
        // The previous book's watermark is withdrawn; this one's is claimed (at 0: every map kept)
        // before the first record is read.
        self.sync.mark = None;
        self.sync.mark = book.watch();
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
        // The guard set holds only open ports: a port's open (or its loss before activation) moves
        // the guard request.
        for i in 0..self.sync.outputs.len() {
            let open = self.sync.worker_ports.get(i).and_then(|&p| self.ports.get(p)).is_some_and(|p| p.handle.is_some());
            sender.set_open(i, open);
        }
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
            if let Claim::Held { running, carry } = lease.claim(self.shared.instance, &self.shared) {
                if running {
                    sender.owe_stop(i);
                }
                if let Some(carry) = carry {
                    // The previous worker's idle grid and spacing history (an audio device reopen).
                    sender.carry_in(i, carry);
                }
                if let Some(slot) = self.sync.leases.get_mut(i) {
                    *slot = Some(lease);
                }
                self.dirty = true;
            }
        }
        // The guard set and the open Clock-only ports wait (an acknowledgment activates both): a
        // configured port that is not open holds back no acknowledgment, and a port activated without
        // its lease would fail its first send, a false fault (review item 6).
        let leased = (0..self.sync.leases.len())
            .all(|i| !(sender.guarded(i) || sender.clock_ready(i)) || self.sync.leases.get(i).is_some_and(Option::is_some));
        if leased && let Some((revision, update)) = self.sync.guard.take() {
            sender.guard_settled(revision, &update);
            self.dirty = true;
        }
        self.sync.sender = Some(sender);
    }

    /// One explicit Resync request, serialized with everything else (ADR 0043 amendment 2026-12-07
    /// (2), item 4): every publication loss reported so far is observed first (it may fault ports
    /// and raise their counts), then the request is compared with the port's record and recovered;
    /// the outcome is the first that applies of stale, inactive, uncertain and recovered, and it is
    /// published in the record with the identity it applied to.
    fn sync_resync(&mut self, request: &ResyncRequest) {
        let now = self.now();
        // Every slot's faults so far folded into its record, so a hosted port's record and slot
        // agree on the base the request's count is measured from.
        self.sync_settle();
        let instance = self.shared.instance;
        let record = self.sync.records.iter().find(|r| r.port.same_port(&request.port)).map(|r| (r.faults, r.unresolved));
        let result = match (request.worker == instance, record, self.sync.slot_of(&request.port)) {
            (false, _, _) | (true, None, _) => ResyncResult::Stale,
            // Hosted: the loss check, the comparison and the recovery are one sender call, so a loss
            // reported after admission makes the request stale, never uncertain.
            (true, Some((recorded, _)), Some(slot)) => {
                let Some(mut sender) = self.sync.sender.take() else { return };
                let folded = self.sync.folded.get(slot).copied().unwrap_or(0);
                // The request's count as this slot counts: the record's faults before this slot are
                // its base.
                let expected = request.count.checked_sub(recorded.saturating_sub(folded));
                // The latest trustworthy record's own plan (no anchor: no map is needed).
                let anchor = sender.anchor_plan().unwrap_or_default();
                let (map, plan) = self.sync.map_for(anchor);
                let outcome = match expected {
                    Some(faults) => sender.resync(slot, faults, map, plan, now),
                    None => ResyncOutcome::Stale,
                };
                self.sync.sender = Some(sender);
                match outcome {
                    ResyncOutcome::Stale => ResyncResult::Stale,
                    ResyncOutcome::Inactive => ResyncResult::Inactive,
                    ResyncOutcome::Uncertain => ResyncResult::Uncertain,
                    ResyncOutcome::Recovered => ResyncResult::Recovered,
                }
            }
            // Not hosted: no loss can move its record; compare, then inactive.
            (true, Some((recorded, unresolved)), None) => {
                if unresolved && recorded == request.count {
                    ResyncResult::Inactive
                } else {
                    ResyncResult::Stale
                }
            }
        };
        self.sync_settle();
        self.sync.record_mut(&request.port).last_resync = Some(LastResync { worker: request.worker, count: request.count, result });
        self.dirty = true;
    }

    /// Drain the sender lane and observe every record with its plan's map.
    pub(super) fn sync_drain(&mut self) {
        let Some(lane) = &mut self.sync.lane else { return };
        self.sync.evidence.clear();
        lane.drain(&mut self.sync.evidence);
        if self.sync.evidence.is_empty() {
            return;
        }
        let now = self.now();
        let Some(mut sender) = self.sync.sender.take() else { return };
        let records = std::mem::take(&mut self.sync.evidence);
        let faults = sender.fault_total();
        for record in &records {
            let (map, plan) = self.sync.map_for(record.plan);
            sender.observe(record, map, plan, now);
        }
        // Running spans (ten a second while playing) change no port's status or slot unless they
        // fault one (a publication gap): a drain of spans alone that faulted nothing settles and
        // publishes nothing (no allocation or status lock per span).
        let spans_only = records.iter().all(|r| r.kind == applied::AppliedKind::Span) && sender.fault_total() == faults;
        self.sync.evidence = records;
        self.sync.sender = Some(sender);
        if !spans_only {
            self.sync_settle();
            self.dirty = true;
        }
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
        // An ordinary Clock tick changes no status: it is not an attempt here, so it publishes
        // nothing (no allocation or status lock per tick).
        if attempts > 0 || self.sync.published != Some(sender.guard_revision()) {
            self.dirty = true;
        }
        self.sync.sender = Some(sender);
        if attempts > 0 {
            // A draining port whose Stop went (or failed) frees its slot for a waiting port.
            self.sync_settle();
        }
    }

    /// The worker's exit: every receiver that may run gets its Stop now (under its lease: a lease a
    /// successor took sends nothing), then the leases go.
    pub(super) fn sync_release(&mut self) {
        // What each port hands the next worker (the idle grid's next crossing in host time, its
        // spacing history), taken before the release cancels the clocks.
        let now = self.now();
        let mut carries = [None; SYNC_PORTS];
        if let Some(sender) = &mut self.sync.sender {
            sender.clock_retired(now);
            for (i, carry) in carries.iter_mut().enumerate().take(self.sync.leases.len()) {
                *carry = sender.carry_out(i, now);
            }
            sender.release();
        }
        self.sync_dispatch();
        for (i, slot) in self.sync.leases.iter_mut().enumerate() {
            if let Some(lease) = slot.take() {
                lease.deposit(self.shared.instance, carries.get(i).copied().flatten());
                lease.release(self.shared.instance);
            }
        }
    }

    /// The sender's earliest deadline, for the wait.
    pub(super) fn sync_next(&self) -> Option<u64> {
        self.sync.sender.as_ref().and_then(Sender::next_deadline)
    }

    /// The sender follows a runtime and has a port configured: the lane is polled like the rings.
    pub(super) fn sync_live(&self) -> bool {
        self.sync.lane.is_some() && self.sync.sender.as_ref().is_some_and(|s| (0..self.sync.outputs.len()).any(|i| s.hosted(i)))
    }

    pub(super) fn sync_status(&mut self) -> SyncStatus {
        self.sync_settle();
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
            .filter(|(i, _)| sender.hosted(*i))
            .map(|(i, port)| {
                let worker = self.sync.worker_ports.get(i).and_then(|&p| self.ports.get(p));
                let open = worker.and_then(|p| {
                    if p.handle.is_some() {
                        Some(OpenState::Open)
                    } else {
                        matches!(p.state, DestinationState::Failed(_)).then_some(OpenState::Failed)
                    }
                });
                SyncPortStatus {
                    port: port.clone(),
                    status: sender.status(i, now),
                    label: sender.label(i, now),
                    bar_target: sender.bar_target(i, now),
                    counts: sender.counts(i),
                    open,
                }
            })
            .collect();
        SyncStatus {
            instance: self.shared.instance,
            guard,
            ports,
            records: self.sync.records.clone(),
            runtime: self.sync.runtime,
            stale: sender.stale(),
            untrusted: sender.untrusted(),
        }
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
        self.sync_outputs_absent(outputs, Vec::new());
    }

    /// [`Self::sync_outputs`] with `absent`: the configured sending outputs whose device is not
    /// connected (control drops them from the served outputs). An output reconnect's hold (ADR 0043
    /// section 6) is kept only while its port is listed here; one turned off while its device was
    /// gone is an initial open when it is turned on again.
    pub fn sync_outputs_absent(&mut self, outputs: Vec<SyncOutput>, absent: Vec<MidiOutPort>) {
        if self.sync_last.as_ref().is_some_and(|(o, a)| *o == outputs && *a == absent) {
            return;
        }
        if self.control.try_send(Control::SyncOutputs(outputs.clone(), absent.clone())).is_ok() {
            self.sync_last = Some((outputs, absent));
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

    /// An explicit Resync of `port` for the fault identity (`worker`, `count`) (ADR 0043 section 5;
    /// amendment 2026-12-07 (2), item 4). Only a port of the configuration last handed to the
    /// worker can be resynced ([`ResyncAdmission::NotServed`] otherwise); the mailbox keeps at most
    /// one request per port (the newest) and at most [`SYNC_PORTS`] (the most one worker hosts), so
    /// it is bounded whatever control asks for ([`ResyncAdmission::MailboxFull`]).
    pub fn sync_resync(&mut self, port: MidiOutPort, worker: u64, count: u64) -> ResyncAdmission {
        if !self.sync_last.as_ref().is_some_and(|(outputs, _)| outputs.iter().any(|o| o.port.same_port(&port))) {
            return ResyncAdmission::NotServed;
        }
        let mut admission = ResyncAdmission::MailboxFull;
        self.mail(|mail| {
            let request = ResyncRequest { port, worker, count };
            if let Some(kept) = mail.resync.iter_mut().find(|r| r.port.same_port(&request.port)) {
                *kept = request;
                admission = ResyncAdmission::Admitted;
            } else if mail.resync.len() < SYNC_PORTS {
                mail.resync.push(request);
                admission = ResyncAdmission::Admitted;
            }
        });
        admission
    }

    /// A real-time render's admission fences Resync (item 4): every request still in the mailbox
    /// (admitted, not yet taken) is canceled, and the worker publishes each as stale. Returns how
    /// many were canceled.
    pub fn sync_cancel_resyncs(&mut self) -> usize {
        let mut canceled = 0;
        self.mail(|mail| {
            canceled = mail.resync.len();
            let taken = std::mem::take(&mut mail.resync);
            mail.canceled.extend(taken);
        });
        canceled
    }

    /// The output worker runs: started, and its thread has not finished.
    #[must_use]
    pub fn sync_running(&self) -> bool {
        self.thread.is_some() && !self.shared.finished.load(Ordering::Acquire)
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

    /// The host's idle tempo (ADR 0043 section 5, "Idle grid"): the session tempo map's tempo at
    /// the stopped position, retained for the worker (newest wins) and handed over only when it
    /// changed. The worker latches it at the next idle tick.
    pub fn sync_idle_tempo(&mut self, bpm: f64) {
        if self.sync_idle_last == Some(bpm) || !(bpm.is_finite() && bpm > 0.0) {
            return;
        }
        self.sync_idle_last = Some(bpm);
        self.mail(|mail| mail.idle_tempo = Some(bpm));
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

#[cfg(test)]
#[path = "sync_host_slot_tests.rs"]
mod slot_tests;

#[cfg(test)]
#[path = "sync_host_clock_tests.rs"]
mod clock_tests;
