//! Native MIDI ingestion, independent of the UI pump. The worker owns only raw
//! consumers and a bounded action producer, never devices, plug-ins or editors.
//! Main retains the input handles; closing one invalidates its source first.
use super::audio::follow::{FollowSlot, FollowWriter};
use super::follow::PortFollow;
use super::follow::publish::{FollowRead, Readout, ReadoutWriter};
use super::midi_map::{self, MapEvent, Snapshot};
use super::monitor::{self, Dir, MonitorEvent, Tap};
use super::{ActionResult, PlayedMidi, PlayedNote, RuntimeControl, midi_out, sources};
use crate::action_lane::{self, NoteKind, Outcome};
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::Duration;
use transit_midi_io::{InputBoundary, InputConsumer, InputEvent};
use transit_mix::{EngineEpoch, EventOutcome, Message, NoteId, SlotBinding, Source};

const BATCH: usize = 256;
pub(in crate::player) mod follow_source;
mod transport;
pub use follow_source::FollowConfig;
use follow_source::FollowSource;
/// A port with no admitting route that holds more than this many events (all already shown by the
/// MIDI Monitor) is trimmed to half of it.
const MONITOR_TRIM: usize = 512;
const RELEASE_RESERVE: usize = 32;
/// After work, the worker keeps stepping at this interval for `LINGER` rounds so the audio
/// thread's receipts (credits, release bookkeeping) are reclaimed promptly. `thread::sleep` uses a
/// high-resolution timer on Windows; a park timeout would round up to the system tick (#62).
const LINGER_PERIOD: Duration = Duration::from_micros(250);
const LINGER: u32 = 16;
/// Idle safety net only: input data, attachments, route edits and stop all unpark the worker.
/// Port health (unplug, close) is also noticed within this period.
pub(super) const IDLE: Duration = Duration::from_millis(20);

/// Original timestamps and raw sequence survive scheduling. Audio maps H into
/// its consumed-output/converter phase and rechecks the source cutoff there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packet {
    pub engine: EngineEpoch,
    pub target: SlotBinding,
    pub source: Source,
    pub message: Message,
    pub raw: InputEvent,
    /// The input stream the message came from (the worker's slot and the input's identity), whose
    /// controller state the audio thread keeps (ADR 0069 section 4.3, S1).
    pub stream: crate::live_controllers::Stream,
    /// Explicit monitoring lookahead in output-device frames, never callbacks.
    pub lookahead: u32,
    /// False for a track with an external MIDI destination (#61): the audio thread only
    /// captures the event for a MIDI recording; the instrument does not play it.
    pub deliver: bool,
}
const _: () = assert!(std::mem::size_of::<Packet>() <= 128);

pub type Lane = (action_lane::Control<Packet, ActionResult>, action_lane::Audio<Packet, ActionResult>);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counters {
    pub offered: u64,
    pub admitted: u64,
    pub filtered: u64,
    pub cancelled: u64,
    pub shed: u64,
    pub recovered: u64,
    pub refused: u64,
    /// Audio-admitted packets using approximate callback-relative timing.
    pub approximate: u64,
    /// Input-to-worker latency (backend callback entry to the worker popping the event) of the
    /// latest event, and the largest seen. Add the audio block period for input-to-sound.
    pub latency_last_ns: u64,
    pub latency_max_ns: u64,
    /// Input ports muted by the feedback storm detector (#99).
    pub storms: u64,
}

/// UI tap capacity, preallocated before the ingress thread starts.
const TAP_CAPACITY: usize = 256;

/// A tap entry with the instant the worker popped it: Step entry times holds from this, not from
/// the UI drain (#139). `Instant` is Copy, so stamping allocates nothing.
pub type Stamped = (PlayedMidi, std::time::Instant);
/// MIDI Learn event ring capacity, preallocated before the ingress thread starts.
const MAP_CAPACITY: usize = 256;

#[derive(Default)]
struct Shared {
    /// Overflow suppresses further tap writes until the UI discards the incomplete batch.
    tap_lost: AtomicBool,
    stop: AtomicBool,
    finished: AtomicBool,
    /// MIDI Learn is armed (Main sets it; the worker clears it when it forwards the candidate).
    learn: AtomicBool,
    learn_transport: AtomicBool,
    /// Map events the full ring refused.
    map_dropped: AtomicU64,
    /// Button presses and candidates pushed to the ring, ever.
    map_pushed: AtomicU64,
    offered: AtomicU64,
    admitted: AtomicU64,
    filtered: AtomicU64,
    cancelled: AtomicU64,
    shed: AtomicU64,
    recovered: AtomicU64,
    refused: AtomicU64,
    approximate: AtomicU64,
    /// Callback-to-worker-pop age of the latest and the largest popped event (#62).
    latency_last_ns: AtomicU64,
    latency_max_ns: AtomicU64,
    /// Input ports muted by the feedback storm detector (#99).
    storms: AtomicU64,
    /// Tests: the storm detector is off, so a feedback loop can be shown to form.
    #[cfg(test)]
    storm_off: AtomicBool,
    /// Tests: the worker takes no step (its update queue fills), as a starved thread would.
    #[cfg(test)]
    stall: AtomicBool,
    /// Tests: the worker is held by `stall` (its last step is over).
    #[cfg(test)]
    stalled: AtomicBool,
    /// Tests: the worker is parked on its idle timeout (set just before the park, cleared when it
    /// returns), so a wake test can deliver to a worker that only the input callback can wake.
    #[cfg(test)]
    parked: AtomicBool,
    /// Tests: [`Worker::set_buttons`] refuses every configuration, as an unavailable queue would.
    #[cfg(any(test, feature = "test-hooks"))]
    refuse_buttons: AtomicBool,
    /// Tests: the worker's pass stops before its transport scan ([`Worker::hold_scan`]).
    #[cfg(any(test, feature = "test-hooks"))]
    hold_scan: std::sync::atomic::AtomicU8,
    /// Tests: the worker's completed passes ([`Worker::passes`]).
    #[cfg(any(test, feature = "test-hooks"))]
    passes: AtomicU64,
    /// The latest audio device handover Main started (#760): while it is above the last one the
    /// worker resumed, nothing is matched, learned or captured.
    suspend: AtomicU64,
    /// The latest handover the worker has seen at the start of a step: everything it published
    /// before that is already in the map ring.
    suspend_seen: AtomicU64,
    /// Tests: the latest handover whose boundary the worker applied ([`Update::Resume`]).
    #[cfg(test)]
    resumed: AtomicU64,
}

/// Main's per-open cancellation identity. Capture/publish all port cutoffs
/// before admitting the corresponding transport Stop. This never drains a ring.
pub struct Port {
    permit: sources::Permit,
    boundary: InputBoundary,
}
impl Port {
    pub(super) fn new(permit: sources::Permit, boundary: InputBoundary) -> Self {
        Self { permit, boundary }
    }
    pub(super) fn permit(&self) -> sources::Permit {
        self.permit.clone()
    }
    pub fn token(&self) -> sources::Token {
        self.permit.token()
    }
    pub fn cancel_before_stop<T: Copy, R: Copy>(&self, owner: &mut RuntimeControl<T, R>) -> Result<(), super::PlayerError> {
        owner.cancel_source_before(self.token(), self.boundary.cutoff())
    }
    pub fn invalidate(&self) {
        self.permit.invalidate();
    }
    pub fn admitted(&self) -> bool {
        self.permit.admits()
    }
}
impl Drop for Port {
    fn drop(&mut self) {
        self.invalidate();
    }
}

/// A route is bound to one instrument incarnation. A replacement needs a new
/// binding; stale queued packets are refused by the mixer, never retargeted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route {
    pub engine: EngineEpoch,
    pub target: SlotBinding,
    pub channels: u16,
    pub lookahead: u32,
    /// Play the event on the target instrument (false: capture only, see [`Packet::deliver`]).
    pub deliver: bool,
    /// Forward the event to the track's external MIDI destination through the output thread's
    /// echo ring, as soon as it is popped here (#61).
    pub echo: bool,
    /// The echo goes to the input port's own device (the track allows it, #99): what comes back
    /// from there is correlated by the storm detector.
    pub self_echo: bool,
}

pub(super) struct Input {
    id: u64,
    /// The input's stream slot, below `sources::PORTS` and held by no other attached input: the
    /// row of its controller state on the audio thread (assigned when the worker takes it).
    stream: u16,
    consumer: InputConsumer,
    routes: Vec<(sources::Permit, Route)>,
    /// MIDI Monitor bookkeeping (#91), including discarding closed-window SysEx captures.
    mon: Mon,
    /// Feedback storm detector and the port's mute flag (#99).
    guard: storm::Guard,
    /// Whether a route admitted at the last pass: the edge to none is a revocation (#134).
    live: bool,
    buttons: Vec<transit_model::MidiSource>,
    /// The port's transport switch as control sets it ([`InputBoundary::set_transport_enabled`]):
    /// read for every transport copy the scan takes, so a copy is forwarded by the switch as it
    /// is when the worker reads it, never by a configuration still queued (ADR 0043 amendment
    /// 2026-12-07 (2), item 3: a port is followed from the moment control's configuration has
    /// it). The input callback reads the same flag before publishing a copy.
    boundary: InputBoundary,
}

/// Per-input state of the MIDI Monitor tap. Only the ingress worker touches it.
#[derive(Default)]
struct Mon {
    /// The next input sequence number not yet tapped, so a message seen while its port had no
    /// admitting route and again after it was popped appears once.
    tap_next: u64,
    /// The clock follower of this input (ADR 0043 amendment 2026-12-10 (2), installment 3a): it
    /// drains the port's sync lane every step, whether or not the monitor is open, with storage
    /// reserved here, when the input is made on control.
    follow: PortFollow,
    /// The slot this input publishes its clock readout and Active Sensing into.
    slot: Option<(Arc<monitor::Shared>, usize)>,
    /// The last filtered Active Sensing stamp published (the ring's `sensing_host_ns`; 0: none).
    sensing: u64,
    sysex_dropped: u64,
    sysex_truncated: u64,
    /// Whether the callback of this input is told to capture SysEx.
    capturing: bool,
    /// The next input sequence number the MIDI Learn matcher has not seen.
    map_next: u64,
    /// Notes whose note-on a mapping consumed (channel x key), so exactly their note-off is
    /// consumed too, and a note held while a mapping is added still gets its note-off through.
    held: Box<[u128; 16]>,
    /// Captured transport candidates stay released until a real release arrives.
    captured: [u128; 32],
    capture: transport::CaptureHistory,
}
impl Drop for Mon {
    fn drop(&mut self) {
        if let Some((shared, slot)) = self.slot.take() {
            shared.release(slot);
        }
    }
}
impl Mon {
    /// Switch the input's SysEx capture. Turning it on starts from clean baselines: stale captures
    /// are discarded (at most one ring) and the drop and truncation counts seen so far are absorbed.
    fn set_capture(&mut self, on: bool, consumer: &mut InputConsumer) {
        self.capturing = on;
        consumer.set_sysex_capture(on);
        if on {
            for _ in 0..64 {
                if consumer.pop_sysex().is_none() {
                    break;
                }
            }
            let counters = consumer.counters();
            self.sysex_dropped = counters.sysex_capture_dropped;
            self.sysex_truncated = counters.sysex_truncated;
        }
    }

    /// One message of the input's ring. Real-Time Clock is an event only on request (the clock
    /// follower reads it from the sync lane instead); Active Sensing is only noted.
    fn tap(&mut self, tap: &mut Tap, id: u64, raw: &InputEvent) {
        if raw.seq < self.tap_next {
            return;
        }
        self.tap_next = raw.seq.saturating_add(1);
        if !matches!(raw.bytes[0], 0xF8 | 0xFE) {
            tap.shared().note_activity(id as u16, raw.bytes);
        }
        if !tap.enabled() {
            return;
        }
        match raw.bytes[0] {
            0xF8 if !tap.admits(&raw.bytes) => return,
            0xFE => {
                if let Some((shared, slot)) = &self.slot {
                    shared.publish_sensing(*slot, raw.host_arrival_ns);
                }
                return;
            }
            _ => {}
        }
        tap.push(MonitorEvent::message(Dir::In, id as u16, raw.host_arrival_ns, raw.message()));
    }

    /// Drains the port's sync lane into the clock follower and publishes each snapshot to the
    /// input's slot; each Clock also goes to `source` when this input is the followed source (clock
    /// follow slice 1). Runs every step for every input, monitor open or not: bounded by one lane,
    /// allocation-free and lock-free.
    fn follow_clock(&mut self, id: u64, consumer: &mut InputConsumer, mut source: Option<&mut FollowSource>) {
        let Self { follow, slot, .. } = self;
        follow.drain(consumer, id, |pulse, snapshot| {
            if let Some(source) = source.as_deref_mut() {
                source.clock(pulse);
            }
            if let Some((shared, slot)) = slot.as_ref() {
                shared.publish_clock(*slot, snapshot);
            }
        });
    }

    /// Filtered sensing and bounded diagnostic SysEx, independent of playable MIDI routes.
    fn watch(&mut self, tap: &mut Tap, id: u64, consumer: &mut InputConsumer) {
        let counters = consumer.counters();
        // The FE's own arrival stamp (the ring records it at push), never this worker's clock: a
        // sensing readout depends on when the controller sent it, not on when the worker looked.
        if counters.sensing_host_ns != self.sensing {
            self.sensing = counters.sensing_host_ns;
            if let Some((shared, slot)) = &self.slot {
                shared.publish_sensing(*slot, self.sensing);
            }
        }
        if tap.enabled() {
            tap.note_sysex_counts(
                counters.sysex_capture_dropped.saturating_sub(self.sysex_dropped),
                counters.sysex_truncated.saturating_sub(self.sysex_truncated),
            );
        }
        self.sysex_dropped = counters.sysex_capture_dropped;
        self.sysex_truncated = counters.sysex_truncated;
        // At most one ring capacity per step, even if the callback keeps producing.
        for _ in 0..64 {
            let Some((host, total, bytes)) = consumer.pop_sysex() else { break };
            if tap.enabled() {
                tap.push_sysex(id as u16, host, total, &bytes[..(total as usize).min(64)]);
            }
        }
    }
}
impl Input {
    fn healthy(&self) -> bool {
        !self.consumer.is_closed()
            && !self.consumer.is_disconnected()
            && !self.consumer.is_exhausted()
            && self.consumer.counters().dropped_releases == 0
    }
}
impl Drop for Input {
    fn drop(&mut self) {
        for (permit, _) in &self.routes {
            permit.invalidate();
        }
    }
}

pub(super) enum Update {
    Buttons(Vec<(u64, bool, Vec<transit_model::MidiSource>)>),
    Input(Box<Input>),
    Echo(super::midi_out::Producer),
    Monitor(Tap),
    Routes {
        id: u64,
        routes: Vec<(sources::Permit, Route)>,
        applied: Arc<AtomicBool>,
    },
    /// The MIDI Learn mappings in force (ADR 0028).
    Maps(Arc<Snapshot>),
    /// The action lane of the runtime the worker feeds now: its first, or the replacement's after an
    /// audio device reopen (the inputs, their consumers and this thread outlive the reopen, #760).
    Lane(Box<action_lane::Control<Packet, ActionResult>>),
    /// The replacement's boundary (#760): every input skips, for MIDI Learn, mapped controls and
    /// transport capture, what it offered before its cutoff, forgets what a mapping or a capture
    /// held, and the suspension of handover `token` ends.
    Resume {
        token: u64,
        cutoffs: Vec<(u64, u64)>,
    },
    /// The followed source for clock follow (slice 1), made on control; `None`: none is followed.
    Follow(Option<Box<FollowSource>>),
    /// The writer of the callback slot the followers handed over after it publish to (`None`: they
    /// feed the display only). The follower the worker has when it comes publishes to no callback
    /// from then on.
    FollowWriter(Option<FollowWriter>),
}

/// Control-side handle. Drop closes admission immediately and wakes the worker;
/// it does not join or move an input-device destructor onto the audio thread.
pub struct Worker {
    transport: transport::Receiver,
    attach: SyncSender<Update>,
    permits: Vec<sources::Permit>,
    next_input: u64,
    shared: Arc<Shared>,
    thread: std::thread::JoinHandle<()>,
    tap: RefCell<rtrb::Consumer<Stamped>>,
    /// MIDI Learn events for Main (ADR 0028).
    maps: RefCell<rtrb::Consumer<MapEvent>>,
    /// The followed source's state as the worker publishes it (clock follow slice 1). Its one
    /// writer is the worker thread's, from start to end.
    follow: Readout,
    /// the callback slot of this worker's Player; every follower handed over publishes
    /// to it (none: followers feed the display only).
    follow_slot: Option<Arc<FollowSlot>>,
    /// The worker thread does not have the writer of `follow_slot` yet: it goes ahead of the next
    /// follower ([`Self::set_follow`]).
    follow_writer_due: bool,
}
impl Worker {
    pub fn start(lane: action_lane::Control<Packet, ActionResult>) -> std::io::Result<Self> {
        Self::start_with_idle(lane, IDLE)
    }

    /// [`Worker::start`] with the idle park timeout chosen by the caller. Tests set it far above
    /// any assertion bound so only a wake on data, never the timer, can make the worker pop (E49, #110).
    pub(super) fn start_with_idle(lane: action_lane::Control<Packet, ActionResult>, idle: Duration) -> std::io::Result<Self> {
        Self::start_on(Some(lane), idle)
    }

    /// A worker that feeds no runtime until [`Update::Lane`]. It routes nothing before then
    /// (routes are only sent after the lane).
    pub(super) fn start_unbound(idle: Duration) -> std::io::Result<Self> {
        Self::start_on(None, idle)
    }

    fn start_on(lane: Option<action_lane::Control<Packet, ActionResult>>, idle: Duration) -> std::io::Result<Self> {
        let (attach, receive) = mpsc::sync_channel(sources::PORTS);
        let shared = Arc::new(Shared::default());
        let (tap, tap_receive) = rtrb::RingBuffer::new(TAP_CAPACITY);
        let (map_out, map_receive) = rtrb::RingBuffer::new(MAP_CAPACITY);
        let (transport_out, transport) = transport::pair();
        let follow = Readout::default();
        let follow_display = follow.writer().ok_or_else(|| std::io::Error::other("the followed clock readout already has a writer"))?;
        let mut pump = Pump {
            transport_out,
            lane,
            receive,
            inputs: Vec::with_capacity(sources::PORTS),
            cursor: 0,
            shared: Arc::clone(&shared),
            echo: None,
            tap,
            monitor: None,
            maps: None,
            map_out,
            resumed: 0,
            follow: None,
            follow_writer: None,
            follow_display,
            #[cfg(test)]
            between_check_and_push: None,
            #[cfg(test)]
            after_routes_applied: None,
        };
        let thread = std::thread::Builder::new().name("transit-midi-ingress".into()).spawn(move || {
            let mut linger = 0u32;
            while !pump.shared.stop.load(Ordering::Acquire) {
                #[cfg(test)]
                {
                    let stall = pump.shared.stall.load(Ordering::Acquire);
                    pump.shared.stalled.store(stall, Ordering::Release);
                    if stall {
                        std::thread::park_timeout(Duration::from_millis(1));
                        continue;
                    }
                }
                if pump.step() {
                    linger = LINGER;
                }
                #[cfg(any(test, feature = "test-hooks"))]
                pump.shared.passes.fetch_add(1, Ordering::AcqRel);
                if linger > 0 {
                    linger -= 1;
                    std::thread::sleep(LINGER_PERIOD);
                } else {
                    // Woken by the input callback (`InputConsumer::wake_on`) or an attach.
                    #[cfg(test)]
                    pump.shared.parked.store(true, Ordering::Release);
                    std::thread::park_timeout(idle);
                    #[cfg(test)]
                    pump.shared.parked.store(false, Ordering::Release);
                }
            }
        })?;
        Ok(Self {
            transport,
            attach,
            permits: Vec::with_capacity(sources::PORTS),
            next_input: 0,
            shared,
            thread,
            tap: RefCell::new(tap_receive),
            maps: RefCell::new(map_receive),
            follow,
            follow_slot: None,
            follow_writer_due: false,
        })
    }

    /// the callback slot the followers handed over from now on publish to (this
    /// worker's Player's, never another's). A follower already handed over keeps its own. The slot's
    /// writer is not taken here but when a follower needs it, so a worker that is replaced before it
    /// followed anything holds none.
    pub(super) fn set_follow_slot(&mut self, slot: Option<Arc<FollowSlot>>) {
        self.follow_slot = slot;
        self.follow_writer_due = true;
    }

    /// the callback slot followers publish to.
    pub(super) fn follow_slot(&self) -> Option<&Arc<FollowSlot>> {
        self.follow_slot.as_ref()
    }

    /// Hands the followed source to the worker (clock follow slice 1): a new follower of a newly
    /// opened source for `config`, or none. The follower is made here, so the worker allocates
    /// nothing. The writer of a callback slot set since the last one goes into the queue first.
    /// `Err`: the worker's queue was full, or the slot's writer is still held; control hands it over
    /// again.
    pub(super) fn set_follow(&mut self, config: Option<FollowConfig>) -> Result<(), &'static str> {
        self.hand_follow_writer()?;
        let source = config.map(|config| Box::new(FollowSource::new(config)));
        self.attach.try_send(Update::Follow(source)).map_err(|_| "clock follow queue unavailable")
    }

    /// Takes the writer of the callback slot and queues it for the worker, once per slot. A full
    /// queue gives it back to the slot, and the next call takes it again.
    fn hand_follow_writer(&mut self) -> Result<(), &'static str> {
        if !self.follow_writer_due {
            return Ok(());
        }
        let writer = match &self.follow_slot {
            Some(slot) => Some(FollowSlot::writer(slot).ok_or("the clock follow slot still has its writer")?),
            None => None,
        };
        self.attach.try_send(Update::FollowWriter(writer)).map_err(|_| "clock follow queue unavailable")?;
        self.follow_writer_due = false;
        Ok(())
    }

    /// The followed source's state as the worker last published it, that no source is followed,
    /// or that a publication kept overlapping the read.
    pub(super) fn followed(&self) -> FollowRead {
        self.follow.read()
    }

    /// Open the input with this runtime's HostOrigin before attaching. The caller
    /// retains its InputHandle and this Port until it explicitly disconnects.
    pub fn attach(&mut self, consumer: InputConsumer, permit: sources::Permit, route: Route) -> Result<Port, &'static str> {
        self.permits.retain(sources::Permit::admits);
        if route.channels == 0 || route.lookahead > 8192 {
            permit.invalidate();
            return Err("invalid MIDI route or lookahead");
        }
        if self.shared.finished.load(Ordering::Acquire) || self.permits.len() >= sources::PORTS || !permit.admits() {
            permit.invalidate();
            return Err("MIDI worker unavailable or source revoked");
        }
        if self.permits.iter().any(|old| old.token() == permit.token()) {
            return Err("MIDI source already attached");
        }
        consumer.wake_on(self.thread.thread().clone());
        let boundary = consumer.boundary();
        let port = Port { boundary: boundary.clone(), permit: permit.clone() };
        let id = self.next_input.checked_add(1).ok_or("MIDI input identities exhausted")?;
        self.next_input = id;
        self.attach
            .try_send(Update::Input(Box::new(Input {
                id,
                stream: 0,
                consumer,
                routes: vec![(permit.clone(), route)],
                mon: Mon::default(),
                guard: storm::Guard::default(),
                live: false,
                buttons: Vec::new(),
                boundary,
            })))
            .map_err(|_| "MIDI worker attachment queue unavailable")?;
        self.permits.push(permit);
        self.thread.thread().unpark();
        Ok(port)
    }

    /// One consumer per physical open; routing edits never reopen the device. The worker sets
    /// `muted` when the port's feedback storm detector trips (#99); while it is set the port
    /// admits no route, and Main clears it when the user re-enables the port. What the port
    /// offered before `floor` is skipped for MIDI Learn, mapped controls and transport capture (an
    /// open that completed while no runtime was open, #760); 0 skips nothing. Whether its
    /// transport copies are forwarded is the port's own switch, which control sets on the
    /// boundary before attaching it (no default applies until a configuration arrives).
    pub(super) fn attach_input(&mut self, consumer: InputConsumer, muted: Arc<AtomicBool>, floor: u64) -> Result<u64, &'static str> {
        if self.shared.finished.load(Ordering::Acquire) {
            return Err("MIDI worker unavailable");
        }
        let id = self.next_input.checked_add(1).ok_or("MIDI input identities exhausted")?;
        self.next_input = id;
        consumer.wake_on(self.thread.thread().clone());
        let mut mon = Mon::default();
        mon.map_next = floor;
        mon.capture.next = floor;
        let boundary = consumer.boundary();
        self.attach
            .try_send(Update::Input(Box::new(Input {
                id,
                stream: 0,
                consumer,
                routes: Vec::new(),
                mon,
                guard: storm::Guard::new(muted),
                live: false,
                buttons: Vec::new(),
                boundary,
            })))
            .map_err(|_| "MIDI attachment queue unavailable")?;
        self.thread.thread().unpark();
        Ok(id)
    }

    pub(super) fn set_routes(&mut self, id: u64, routes: Vec<(sources::Permit, Route)>) -> Result<Arc<AtomicBool>, &'static str> {
        self.permits.retain(sources::Permit::admits);
        if self.shared.finished.load(Ordering::Acquire)
            || routes.len() > sources::PORTS
            || routes.iter().any(|(permit, route)| !permit.admits() || route.channels == 0 || route.lookahead > 8192)
        {
            return Err("MIDI route unavailable or invalid");
        }
        for (permit, _) in &routes {
            if !self.permits.iter().any(|old| old.token() == permit.token()) {
                if self.permits.len() == sources::PORTS {
                    return Err("MIDI source capacity exhausted");
                }
                self.permits.push(permit.clone());
            }
        }
        let applied = Arc::new(AtomicBool::new(false));
        self.attach.try_send(Update::Routes { id, routes, applied: Arc::clone(&applied) }).map_err(|_| "MIDI route queue unavailable")?;
        self.thread.thread().unpark();
        Ok(applied)
    }

    /// Offers `update` (the runtime's lane, echo producer, monitor tap, a mapping snapshot or a
    /// boundary) without waiting; a full queue hands it back for a later try.
    pub(super) fn offer(&mut self, update: Update) -> Result<(), Update> {
        self.attach.try_send(update).map_err(|error| match error {
            mpsc::TrySendError::Full(update) | mpsc::TrySendError::Disconnected(update) => update,
        })?;
        self.thread.thread().unpark();
        Ok(())
    }

    /// Starts handover `token` of an audio device reopen (#760): from the worker's next step on,
    /// nothing is matched, learned or captured until [`Update::Resume`] of that token.
    pub(super) fn suspend(&self, token: u64) {
        self.shared.suspend.store(token, Ordering::Release);
        self.thread.thread().unpark();
    }

    /// The latest handover the worker has taken up.
    pub(super) fn suspend_seen(&self) -> u64 {
        self.shared.suspend_seen.load(Ordering::Acquire)
    }

    /// Tests: refuse (or accept again) every button configuration ([`Self::set_buttons`]).
    #[cfg(any(test, feature = "test-hooks"))]
    pub(super) fn refuse_buttons(&self, refuse: bool) {
        self.shared.refuse_buttons.store(refuse, Ordering::Release);
    }

    /// Tests: the latest handover whose boundary the worker applied (it matches again from then).
    #[cfg(test)]
    pub(super) fn resumed(&self) -> u64 {
        self.shared.resumed.load(Ordering::Acquire)
    }

    /// Swaps in the MIDI Learn mappings (ADR 0028). The worker owns a reference until the next swap.
    pub(super) fn set_maps(&mut self, maps: Arc<Snapshot>) -> Result<(), &'static str> {
        self.attach.try_send(Update::Maps(maps)).map_err(|_| "MIDI mapping queue unavailable")?;
        self.thread.thread().unpark();
        Ok(())
    }

    /// Queues the button configuration (each attached input's learned transport sources). `Ok`
    /// means the worker's queue accepted it, not that the worker has applied it yet. Whether an
    /// input's transport copies are forwarded is not part of it: that is the input's switch on
    /// its boundary, which control sets directly.
    pub(super) fn set_buttons(&self, buttons: Vec<(u64, bool, Vec<transit_model::MidiSource>)>) -> Result<(), &'static str> {
        #[cfg(any(test, feature = "test-hooks"))]
        if self.shared.refuse_buttons.load(Ordering::Acquire) {
            return Err("MIDI transport configuration queue unavailable");
        }
        self.attach.try_send(Update::Buttons(buttons)).map_err(|_| "MIDI transport configuration queue unavailable")?;
        self.thread.thread().unpark();
        Ok(())
    }

    /// Tests: when `hold`, the worker's next pass stops after it took its queued updates and
    /// before its transport scan, until released ([`Self::scan_held`] says when it is there).
    #[cfg(any(test, feature = "test-hooks"))]
    pub(super) fn hold_scan(&self, hold: bool) {
        self.shared.hold_scan.store(if hold { pump::HOLD_ARMED } else { pump::HOLD_OFF }, Ordering::Release);
        self.thread.thread().unpark();
    }

    /// Tests: the worker is stopped before its transport scan ([`Self::hold_scan`]).
    #[cfg(any(test, feature = "test-hooks"))]
    pub(super) fn scan_held(&self) -> bool {
        self.shared.hold_scan.load(Ordering::Acquire) == pump::HOLD_HELD
    }

    /// Tests: the passes the worker has completed, and a wake for its next one. A pass counted
    /// after the count read at `n` began after that read, so once the count reaches `n + 2` the
    /// worker has scanned, followed and published everything the inputs held when `n` was read.
    #[cfg(feature = "test-hooks")]
    pub(super) fn passes(&self) -> u64 {
        self.shared.passes.load(Ordering::Acquire)
    }
    #[cfg(feature = "test-hooks")]
    pub(super) fn wake(&self) {
        self.thread.thread().unpark();
    }

    /// Arms or disarms MIDI Learn: while armed, the worker forwards the next CC or note-on once.
    pub(super) fn set_transport_learn(&self, on: bool) {
        self.shared.learn_transport.store(on, Ordering::Release);
    }

    pub(super) fn arm_learn(&self, armed: bool) {
        self.shared.learn.store(armed, Ordering::Release);
        if armed {
            self.thread.thread().unpark();
        }
    }

    /// The MIDI Learn events published since the last call, oldest first.
    pub(super) fn take_map_events(&self) -> Vec<MapEvent> {
        let Ok(mut ring) = self.maps.try_borrow_mut() else { return Vec::new() };
        let mut events = Vec::new();
        for _ in 0..MAP_CAPACITY {
            let Ok(event) = ring.pop() else { break };
            events.push(event);
        }
        events
    }

    pub(super) fn take_transport(&self) -> (bool, Vec<(u64, transit_midi_io::TransportEnvelope)>) {
        self.transport.take()
    }

    pub(super) fn learn_armed(&self) -> bool {
        self.shared.learn.load(Ordering::Acquire)
    }

    /// The worker thread has ended: nothing it holds can be carried to another runtime.
    pub(super) fn finished(&self) -> bool {
        self.shared.finished.load(Ordering::Acquire)
    }

    /// Press and candidate events lost to a full ring (sweeps are coalesced and never lost).
    pub(super) fn map_pushed(&self) -> u64 {
        self.shared.map_pushed.load(Ordering::Relaxed)
    }

    pub(super) fn map_dropped(&self) -> u64 {
        self.shared.map_dropped.load(Ordering::Relaxed)
    }

    /// The notes played since the last call, oldest first.
    pub fn take_notes(&self) -> Vec<PlayedNote> {
        self.take_midi()
            .into_iter()
            .filter_map(|m| match m {
                PlayedMidi::Note(n) => Some(n),
                _ => None,
            })
            .collect()
    }

    /// Ordered notes and controls; only the UI allocates or borrows the consumer.
    pub fn take_midi(&self) -> Vec<PlayedMidi> {
        self.take_midi_stamped().into_iter().map(|(message, _)| message).collect()
    }

    /// Like [`Worker::take_midi`], each with the instant the worker saw it (a `Reset` is stamped now).
    pub fn take_midi_stamped(&self) -> Vec<Stamped> {
        let Ok(mut tap) = self.tap.try_borrow_mut() else { return Vec::new() };
        let mut messages = Vec::new();
        // Bound UI work as well: input may continue arriving while this frame drains.
        for _ in 0..TAP_CAPACITY {
            let Ok(message) = tap.pop() else { break };
            messages.push(message);
        }
        if self.shared.tap_lost.load(Ordering::Acquire) {
            while tap.pop().is_ok() {}
            messages.clear();
            messages.push((PlayedMidi::Reset, std::time::Instant::now()));
            self.shared.tap_lost.store(false, Ordering::Release);
        }
        messages
    }

    /// Independent diagnostic counters, not a coherent cancellation frontier.
    pub fn counters(&self) -> Counters {
        let s = &self.shared;
        Counters {
            offered: s.offered.load(Ordering::Relaxed),
            admitted: s.admitted.load(Ordering::Relaxed),
            filtered: s.filtered.load(Ordering::Relaxed),
            cancelled: s.cancelled.load(Ordering::Relaxed),
            shed: s.shed.load(Ordering::Relaxed),
            recovered: s.recovered.load(Ordering::Relaxed),
            refused: s.refused.load(Ordering::Relaxed),
            approximate: s.approximate.load(Ordering::Relaxed),
            latency_last_ns: s.latency_last_ns.load(Ordering::Relaxed),
            latency_max_ns: s.latency_max_ns.load(Ordering::Relaxed),
            storms: s.storms.load(Ordering::Relaxed),
        }
    }

    /// Tests: turns the feedback storm detector off, so a loop can be shown to form.
    #[cfg(test)]
    pub(super) fn disable_storm_detector(&self) {
        self.shared.storm_off.store(true, Ordering::Release);
    }

    /// Tests: whether the worker is parked on its idle timeout now (an unpark from here on wakes it
    /// from that park, or makes the park it is entering return at once).
    #[cfg(test)]
    pub(super) fn parked_idle(&self) -> bool {
        self.shared.parked.load(Ordering::Acquire)
    }

    /// Tests: holds the worker away from its steps (`true`) or lets it run again.
    #[cfg(test)]
    pub(super) fn stall(&self, on: bool) {
        self.shared.stall.store(on, Ordering::Release);
        self.thread.thread().unpark();
    }

    /// Tests: the worker takes no step now, until [`Self::stall`] lets it go.
    #[cfg(test)]
    pub(super) fn stalled(&self) -> bool {
        self.shared.stalled.load(Ordering::Acquire)
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        for permit in &self.permits {
            permit.invalidate();
        }
        self.shared.stop.store(true, Ordering::Release);
        self.thread.thread().unpark();
    }
}

struct Pump {
    transport_out: transport::Sender,
    /// None until Main hands over the runtime's lane ([`Update::Lane`]).
    lane: Option<action_lane::Control<Packet, ActionResult>>,
    receive: Receiver<Update>,
    inputs: Vec<Input>,
    cursor: usize,
    shared: Arc<Shared>,
    echo: Option<super::midi_out::Producer>,
    tap: rtrb::Producer<Stamped>,
    /// The MIDI Monitor's input ring (#91).
    monitor: Option<Tap>,
    /// The MIDI Learn mappings (ADR 0028) and the ring their events go out on.
    maps: Option<Arc<Snapshot>>,
    map_out: rtrb::Producer<MapEvent>,
    /// The last handover whose boundary the worker applied ([`Update::Resume`]).
    resumed: u64,
    /// The followed source (clock follow slice 1).
    follow: Option<Box<FollowSource>>,
    /// The writer of the callback slot while no follower has it.
    follow_writer: Option<FollowWriter>,
    /// The one writer of the display's readout. It stays here: the follower publishes through it
    /// at each pass, and the worker empties the readout with it when no source is followed.
    follow_display: ReadoutWriter,
    /// Tests: runs after the route check and before the echo push, where a preemption can land.
    #[cfg(test)]
    between_check_and_push: Option<Box<dyn FnMut() + Send>>,
    /// Tests: runs right after a route update is acknowledged (`applied`), where a thread that saw
    /// the acknowledgment can act before the rest of the step runs (E73).
    #[cfg(test)]
    after_routes_applied: Option<Box<dyn FnMut() + Send>>,
}

mod pump;
use pump::decode;
mod storm;
pub use storm::{RATE as STORM_RATE, REPEAT as STORM_REPEAT, WINDOW_NS as STORM_WINDOW_NS, WINDOWS as STORM_WINDOWS};

#[cfg(test)]
mod map_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod transport_tests;
