//! The transport sender (ADR 0043 section 5; slice 1, installment 1c part 2): turns applied
//! transport evidence into ordered MIDI transport messages per output port, with deadlines, and
//! dispatches them through the caller's send, accounting for every outcome.
//!
//! It is an independent consumer of the callback's applied records
//! ([`crate::player::applied`]): it checks their runtime and publication order itself and never
//! matches them to Player requests, so a command-caused record arriving after its request retired
//! (a Record's count-in ending in its Start) is accepted like any other. Wire ordering:
//!
//! * an initial play at song zero sends **Start**; at an aligned nonzero position **SPP, Continue**;
//!   both a preparation lead `max(one tick period, 5 ms)` before the position's deadline, sent once
//!   as late and counted if that has passed;
//! * a playing locate, a restart or a cycle wrap sends **Stop** at the jump boundary, then **SPP,
//!   Continue** at the earliest representable sixteenth whose lead fits after that Stop (and after
//!   now); a skipped sixteenth is counted as a preparation gap;
//! * an unaligned position waits for the next representable sixteenth (**Waiting for sixteenth**),
//!   never sending a floored SPP; a position past sixteenth 16383 or before bar 1 keeps the receiver
//!   stopped (**Position outside MIDI SPP range**); after a forward re-entry at bar 1 recovery is
//!   automatic at the earliest sixteenth whose lead fits after the re-entry; if no qualifying
//!   sixteenth falls before the lap ends, the receiver stays stopped for that lap;
//! * a Stop, natural end or count-in park sends **Stop** at its boundary when the receiver runs;
//! * with Song Position off (Pattern) an initial play sends **Start** and a locate or wrap **Stop,
//!   Start**, labeled **Pattern restart; song position not followed**;
//! * with Clock off nothing changes: slice 1 sends no Clock (F8) at all and never waits for one.
//!
//! Deadlines are host nanoseconds of the audible Main reference plus the port's output delay
//! ([`timing`]). A record without a valid presentation mapping schedules nothing but Stops (due at
//! once) until a record with one arrives.
//!
//! Faults: a lost or faulted publication (checked at every dispatch boundary through the
//! [`LossWatch`], and as a publication gap), a mismatched tempo map, a change of Main's
//! compensation while a port is sending, a full queue or a failed send fault the port: its
//! generation advances, every unsent message is canceled, and a sticky Stop (unless a Stop was the
//! last message sent) goes out before anything else, surviving queue saturation. The port shows
//! **Sync fault: timing changed; resync required** until a fresh applied start or an explicit
//! [`Sender::resync`]. Successful sends are counted per port and never reset by faults, new
//! runtimes or retired publications.
//!
//! Activation: a port whose Transport is switched on stays pending, sending nothing, until the
//! guard-and-cutoff update covering the current configuration is acknowledged
//! ([`Sender::guard_request`], [`Sender::guard_settled`]). Clock-only ports send nothing in slice 1
//! (no F8 is generated); their fault and recovery belong to slice 2's clock sender.
//!
//! Nothing in production constructs a sender before the record's activation (installment 1d), which
//! hosts it on the output worker and routes records to it; it never runs on the audio callback.
//! [`Sender::observe`] and [`Sender::dispatch`] do not allocate: the queue and the ports are
//! preallocated (the control-side [`Sender::guard_request`] and the [`Sender::scheduled`] snapshot
//! do).

mod timing;

use crate::player::MidiGuardUpdate;
use crate::player::applied::{AppliedEvent, AppliedKind, LossWatch};
use timing::{MAX_SPP, Progression};
use transit_mix::PlanGeneration;
use transit_time::TempoMap;

/// Shown while a port waits for a representable sixteenth (ADR 0043 section 5).
pub const WAITING_FOR_SIXTEENTH: &str = "Waiting for sixteenth";
/// Shown while the local position cannot be sent as a Song Position.
pub const OUTSIDE_SPP_RANGE: &str = "Position outside MIDI SPP range";
/// Shown while a port's sync is faulted.
pub const SYNC_FAULT: &str = "Sync fault: timing changed; resync required";
/// Shown while a Pattern-mode port runs.
pub const PATTERN_RESTART: &str = "Pattern restart; song position not followed";

/// One output port's sync switches.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PortConfig {
    pub transport: bool,
    /// Song Position on locate (default on); off is Pattern mode.
    pub song_position: bool,
    pub clock: bool,
    /// Positive sends later; clamped to -500..500 ms, non-finite as zero.
    pub output_delay_ms: f64,
}

impl Default for PortConfig {
    fn default() -> Self {
        Self { transport: false, song_position: true, clock: false, output_delay_ms: 0.0 }
    }
}

impl PortConfig {
    fn delay_ns(&self) -> i64 {
        let ms = if self.output_delay_ms.is_finite() { self.output_delay_ms.clamp(-500.0, 500.0) } else { 0.0 };
        (ms * 1e6).round() as i64
    }
}

/// A transport message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message {
    Start,
    Continue,
    Stop,
    /// Song Position Pointer, in sixteenths (0..=16383).
    SongPosition(u16),
}

impl Message {
    /// The wire bytes and their length.
    #[must_use]
    pub fn bytes(self) -> ([u8; 3], u8) {
        match self {
            Self::Start => ([0xfa, 0, 0], 1),
            Self::Continue => ([0xfb, 0, 0], 1),
            Self::Stop => ([0xfc, 0, 0], 1),
            Self::SongPosition(n) => ([0xf2, (n & 0x7f) as u8, ((n >> 7) & 0x7f) as u8], 3),
        }
    }
}

/// One message handed to the caller's send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wire {
    pub port: usize,
    /// The port's sync generation it was scheduled under.
    pub generation: u64,
    pub message: Message,
    /// Host nanoseconds it is due at.
    pub deadline_ns: u64,
    /// Its deadline had already passed when it was scheduled: it is sent once, late.
    pub late: bool,
}

/// What the caller's send reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Sent,
    Failed,
}

/// A port's sync state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Transport off.
    Off,
    /// Transport on, waiting for the acknowledged guard update; nothing is sent.
    GuardPending,
    /// The receiver is stopped.
    Stopped,
    /// A start is scheduled.
    Starting,
    Running,
    WaitingForSixteenth,
    OutsideSppRange,
    /// The latest record has no valid presentation mapping: nothing but Stops is scheduled.
    NoPresentation,
    Fault,
}

/// A port's counts. Never reset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// Successful sends.
    pub sent: u64,
    /// Of those, sent after their deadline had passed.
    pub late: u64,
    pub failed: u64,
    /// Scheduled messages canceled before sending.
    pub canceled: u64,
    /// Starts placed later than the first sixteenth they could have used.
    pub gaps: u64,
    pub faults: u64,
}

/// The guard update the caller is to request for the current configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardRequest {
    pub revision: u64,
    /// Ports with Transport on.
    pub sending: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plan {
    Idle,
    Queued,
    Running,
    /// Waiting for a scheduled representable sixteenth; before `reentry` the local position is
    /// still before bar 1.
    Waiting {
        reentry: Option<i64>,
    },
    Outside,
    NoPresentation,
    /// Faulted after the publication (`None`: any record of the current runtime is later).
    Fault {
        after: Option<u64>,
    },
}

struct Port {
    config: PortConfig,
    active: bool,
    generation: u64,
    /// The receiver runs: a Start or Continue was the last start-or-stop message sent.
    running: bool,
    plan: Plan,
    sticky_stop: bool,
    counts: Counts,
    last_sent: Option<Message>,
}

#[derive(Clone, Copy)]
struct Entry {
    wire: Wire,
    order: u64,
}

/// The transport sender of one output worker.
pub struct Sender {
    runtime: Option<u64>,
    watch: Option<LossWatch>,
    loss_seen: u64,
    last_publication: Option<u64>,
    anchor: Option<AppliedEvent>,
    ports: Vec<Port>,
    queue: Vec<Entry>,
    order: u64,
    revision: u64,
    /// Records refused as another runtime's or as old publications.
    stale: u64,
}

impl Sender {
    /// A sender for up to `ports` ports with room for `queue` scheduled messages.
    #[must_use]
    pub fn new(ports: usize, queue: usize) -> Self {
        Self {
            runtime: None,
            watch: None,
            loss_seen: 0,
            last_publication: None,
            anchor: None,
            ports: Vec::with_capacity(ports),
            queue: Vec::with_capacity(queue),
            order: 0,
            revision: 0,
            stale: 0,
        }
    }

    /// Add a port (Transport off until [`Self::configure`]); `None` when the preallocated ports are
    /// all in use.
    pub fn add_port(&mut self) -> Option<usize> {
        (self.ports.len() < self.ports.capacity()).then(|| {
            self.ports.push(Port {
                config: PortConfig::default(),
                active: false,
                generation: 0,
                running: false,
                plan: Plan::Idle,
                sticky_stop: false,
                counts: Counts::default(),
                last_sent: None,
            });
            self.ports.len() - 1
        })
    }

    /// Change a port's switches (ADR 0043: while stopped). Switching Transport on leaves the port
    /// pending until the guard update for the new configuration is acknowledged; switching it off
    /// stops its sending at once and cancels what it had scheduled.
    pub fn configure(&mut self, port: usize, config: PortConfig) {
        let Some(p) = self.ports.get_mut(port) else { return };
        let was = p.config.transport;
        p.config = config;
        if was != config.transport {
            self.revision += 1;
            self.purge(port);
            if let Some(p) = self.ports.get_mut(port) {
                p.active = false;
                p.sticky_stop = false;
                if !matches!(p.plan, Plan::Fault { .. }) {
                    p.plan = Plan::Idle;
                }
            }
        }
    }

    /// The guard update to request for the current configuration.
    #[must_use]
    pub fn guard_request(&self) -> GuardRequest {
        let sending = self.ports.iter().enumerate().filter(|(_, p)| p.config.transport).map(|(i, _)| i).collect();
        GuardRequest { revision: self.revision, sending }
    }

    /// The outcome of the guard update requested for `revision`. Only an acknowledgment of the
    /// current configuration activates its pending ports; a pending update or a stale revision
    /// activates nothing. A port activated while the transport plays starts its receiver at the next
    /// applied start, locate or wrap.
    pub fn guard_settled(&mut self, revision: u64, update: &MidiGuardUpdate) {
        if revision != self.revision || !matches!(update, MidiGuardUpdate::Acknowledged { .. }) {
            return;
        }
        for p in &mut self.ports {
            if p.config.transport {
                p.active = true;
            }
        }
    }

    /// Follow the runtime `runtime`, whose loss `watch` reports. A new runtime is a discontinuity:
    /// scheduled messages are canceled and a running receiver gets a sticky Stop; a fault stays
    /// until a fresh start of the new runtime.
    pub fn bind(&mut self, runtime: u64, watch: LossWatch) {
        self.runtime = Some(runtime);
        self.watch = Some(watch);
        self.loss_seen = 0;
        self.last_publication = None;
        self.anchor = None;
        for i in 0..self.ports.len() {
            self.purge(i);
            if let Some(p) = self.ports.get_mut(i) {
                p.sticky_stop |= p.running && p.config.transport;
                p.plan = match p.plan {
                    Plan::Fault { .. } => Plan::Fault { after: None },
                    _ => Plan::Idle,
                };
            }
        }
    }

    /// Take one applied record of the bound runtime, with the tempo map of plan `plan`; `now_ns` is
    /// the host time now.
    pub fn observe(&mut self, event: &AppliedEvent, map: &TempoMap, plan: PlanGeneration, now_ns: u64) {
        self.check_loss();
        if self.runtime != Some(event.runtime) || self.last_publication.is_some_and(|last| event.publication <= last) {
            self.stale += 1;
            return;
        }
        let gap = self.last_publication.is_some_and(|last| event.publication != last.wrapping_add(1));
        self.last_publication = Some(event.publication);
        let previous = self.anchor.replace(*event);
        if gap || plan != event.plan {
            // A dropped record, or no map to schedule this one with: nothing is known truthfully.
            self.fault_all();
            return;
        }
        for i in 0..self.ports.len() {
            self.react(i, previous.as_ref(), event, map, now_ns);
        }
    }

    /// Recover a faulted port explicitly: a new generation; the sticky Stop still goes first; while
    /// playing, the ordered start sequence at the earliest qualifying sixteenth of the latest record.
    pub fn resync(&mut self, port: usize, map: &TempoMap, plan: PlanGeneration, now_ns: u64) {
        let Some(p) = self.ports.get_mut(port) else { return };
        if !matches!(p.plan, Plan::Fault { .. }) || !p.active || !p.config.transport {
            return;
        }
        p.generation += 1;
        p.plan = Plan::Idle;
        if let Some(anchor) = self.anchor.filter(|a| a.playing && a.plan == plan) {
            self.start(port, &anchor, map, now_ns as i64, now_ns, false);
        }
    }

    /// Send what is due at `now_ns` through `send`, in order: sticky Stops first, then due messages
    /// by deadline and scheduling order. The publication loss is checked before every message.
    /// Returns the number of send attempts.
    pub fn dispatch(&mut self, now_ns: u64, send: &mut dyn FnMut(&Wire) -> Outcome) -> usize {
        let mut attempts = 0;
        loop {
            self.check_loss();
            for i in 0..self.ports.len() {
                let Some(p) = self.ports.get_mut(i) else { continue };
                if !(p.sticky_stop && p.active && p.config.transport) {
                    continue;
                }
                let wire = Wire { port: i, generation: p.generation, message: Message::Stop, deadline_ns: now_ns, late: false };
                attempts += 1;
                match send(&wire) {
                    Outcome::Sent => {
                        p.sticky_stop = false;
                        Self::record_sent(p, Message::Stop, false);
                    }
                    Outcome::Failed => p.counts.failed += 1,
                }
            }
            // A port still owing its sticky Stop sends nothing else until the Stop has gone.
            let owing = |port: usize| self.ports.get(port).is_some_and(|p| p.sticky_stop);
            let due = self
                .queue
                .iter()
                .enumerate()
                .filter(|(_, e)| e.wire.deadline_ns <= now_ns && !owing(e.wire.port))
                .min_by_key(|(_, e)| (e.wire.deadline_ns, e.order));
            let Some((index, _)) = due else { break };
            let entry = self.queue.remove(index);
            let wire = entry.wire;
            let Some(p) = self.ports.get_mut(wire.port) else { continue };
            if wire.generation != p.generation || !p.active || !p.config.transport {
                p.counts.canceled += 1;
                continue;
            }
            attempts += 1;
            match send(&wire) {
                Outcome::Sent => Self::record_sent(p, wire.message, wire.late),
                Outcome::Failed => {
                    p.counts.failed += 1;
                    self.fault_port(wire.port);
                }
            }
        }
        attempts
    }

    /// The earliest deadline scheduled (0 when a sticky Stop is owed), for the worker's wait.
    #[must_use]
    pub fn next_deadline(&self) -> Option<u64> {
        if self.ports.iter().any(|p| p.sticky_stop && p.active && p.config.transport) {
            return Some(0);
        }
        self.queue.iter().map(|e| e.wire.deadline_ns).min()
    }

    /// A port's state at `now_ns`.
    #[must_use]
    pub fn status(&self, port: usize, now_ns: u64) -> Status {
        let Some(p) = self.ports.get(port) else { return Status::Off };
        if !p.config.transport {
            return if matches!(p.plan, Plan::Fault { .. }) { Status::Fault } else { Status::Off };
        }
        if !p.active {
            return Status::GuardPending;
        }
        match p.plan {
            Plan::Fault { .. } => Status::Fault,
            Plan::NoPresentation => Status::NoPresentation,
            Plan::Outside => Status::OutsideSppRange,
            Plan::Waiting { reentry: Some(at) } if i128::from(now_ns) < i128::from(at) => Status::OutsideSppRange,
            Plan::Waiting { .. } => Status::WaitingForSixteenth,
            Plan::Queued => Status::Starting,
            Plan::Running => Status::Running,
            Plan::Idle => Status::Stopped,
        }
    }

    /// The text a port shows at `now_ns`, if any.
    #[must_use]
    pub fn label(&self, port: usize, now_ns: u64) -> Option<&'static str> {
        let pattern = self.ports.get(port).is_some_and(|p| !p.config.song_position);
        match self.status(port, now_ns) {
            Status::Fault => Some(SYNC_FAULT),
            Status::OutsideSppRange => Some(OUTSIDE_SPP_RANGE),
            Status::WaitingForSixteenth => Some(WAITING_FOR_SIXTEENTH),
            Status::Starting | Status::Running if pattern => Some(PATTERN_RESTART),
            _ => None,
        }
    }

    /// A port's counts.
    #[must_use]
    pub fn counts(&self, port: usize) -> Counts {
        self.ports.get(port).map(|p| p.counts).unwrap_or_default()
    }

    /// The last message a port sent successfully.
    #[must_use]
    pub fn last_sent(&self, port: usize) -> Option<Message> {
        self.ports.get(port).and_then(|p| p.last_sent)
    }

    /// Records refused as another runtime's or as old publications.
    #[must_use]
    pub fn stale(&self) -> u64 {
        self.stale
    }

    /// Messages scheduled and not yet sent.
    #[must_use]
    pub fn scheduled(&self) -> Vec<Wire> {
        let mut out: Vec<_> = self.queue.clone();
        out.sort_by_key(|e| (e.wire.deadline_ns, e.order));
        out.into_iter().map(|e| e.wire).collect()
    }

    fn record_sent(p: &mut Port, message: Message, late: bool) {
        p.counts.sent += 1;
        p.counts.late += u64::from(late);
        p.last_sent = Some(message);
        match message {
            Message::Start | Message::Continue => {
                p.running = true;
                if !matches!(p.plan, Plan::Fault { .. }) {
                    p.plan = Plan::Running;
                }
            }
            Message::Stop => p.running = false,
            Message::SongPosition(_) => {}
        }
    }

    fn check_loss(&mut self) {
        let Some(watch) = &self.watch else { return };
        if watch.lost() {
            let dropped = watch.dropped();
            if dropped != self.loss_seen {
                self.loss_seen = dropped;
                self.fault_all();
            }
        }
    }

    fn fault_all(&mut self) {
        for i in 0..self.ports.len() {
            if self.ports.get(i).is_some_and(|p| p.active && p.config.transport) {
                self.fault_port(i);
            }
        }
    }

    fn fault_port(&mut self, port: usize) {
        self.purge(port);
        let after = self.last_publication;
        if let Some(p) = self.ports.get_mut(port) {
            p.plan = Plan::Fault { after };
            p.sticky_stop |= p.config.transport && p.last_sent != Some(Message::Stop);
            p.counts.faults += 1;
        }
    }

    /// Cancel a port's scheduled messages and advance its generation.
    fn purge(&mut self, port: usize) {
        let before = self.queue.len();
        self.queue.retain(|e| e.wire.port != port);
        let canceled = (before - self.queue.len()) as u64;
        if let Some(p) = self.ports.get_mut(port) {
            p.counts.canceled += canceled;
            p.generation += 1;
        }
    }

    /// Whether a port is sending: its receiver runs, or something is scheduled or owed.
    fn sending(&self, port: usize) -> bool {
        self.ports.get(port).is_some_and(|p| p.running || p.sticky_stop) || self.queue.iter().any(|e| e.wire.port == port)
    }

    fn enqueue(&mut self, port: usize, message: Message, deadline: i64, now_ns: u64) -> bool {
        let Some(p) = self.ports.get(port) else { return false };
        if self.queue.len() == self.queue.capacity() {
            self.fault_port(port);
            return false;
        }
        let at = u64::try_from(deadline).unwrap_or(0);
        let late = at < now_ns;
        let wire = Wire { port, generation: p.generation, message, deadline_ns: at.max(now_ns), late };
        self.queue.push(Entry { wire, order: self.order });
        self.order += 1;
        true
    }

    fn react(&mut self, i: usize, previous: Option<&AppliedEvent>, event: &AppliedEvent, map: &TempoMap, now_ns: u64) {
        let Some(p) = self.ports.get(i) else { return };
        if !p.active || !p.config.transport {
            return;
        }
        if let Plan::Fault { after } = p.plan {
            // Only a fresh applied start recovers; the sticky Stop still goes first.
            if event.kind == AppliedKind::Start && event.playing && after.is_none_or(|a| event.publication > a) {
                self.set_plan(i, Plan::Idle);
                self.start(i, event, map, now_ns as i64, now_ns, true);
            }
            return;
        }
        if previous.is_some_and(|prev| prev.compensation != event.compensation) && self.sending(i) {
            self.fault_port(i);
            return;
        }
        let running = p.running;
        let delay = p.config.delay_ns();
        let boundary = Progression::new(event, map, delay).and_then(|prog| prog.boundary());
        if !event.playing {
            self.purge(i);
            if running {
                self.enqueue(i, Message::Stop, boundary.unwrap_or(now_ns as i64), now_ns);
            }
            self.set_plan(i, Plan::Idle);
            return;
        }
        match event.kind {
            AppliedKind::Start | AppliedKind::Locate | AppliedKind::Wrap => {
                self.purge(i);
                let mut earliest = now_ns as i64;
                if running {
                    let at = boundary.unwrap_or(now_ns as i64);
                    if !self.enqueue(i, Message::Stop, at, now_ns) {
                        return;
                    }
                    earliest = earliest.max(at);
                }
                self.start(i, event, map, earliest, now_ns, !running && event.kind == AppliedKind::Start);
            }
            AppliedKind::Rate | AppliedKind::Loop | AppliedKind::Basis => {
                let replan = matches!(p.plan, Plan::Queued | Plan::Waiting { .. } | Plan::Outside | Plan::NoPresentation);
                if !running && replan {
                    self.purge(i);
                    self.start(i, event, map, now_ns as i64, now_ns, false);
                }
            }
            AppliedKind::Stop | AppliedKind::End | AppliedKind::CountIn => {}
        }
    }

    fn set_plan(&mut self, port: usize, plan: Plan) {
        if let Some(p) = self.ports.get_mut(port) {
            p.plan = plan;
        }
    }

    /// Schedule the start sequence for `event`'s position: no message before `earliest`; `initial`
    /// (a fresh local start with the receiver stopped) may send late at the position itself.
    fn start(&mut self, i: usize, event: &AppliedEvent, map: &TempoMap, earliest: i64, now_ns: u64, initial: bool) {
        let Some(p) = self.ports.get(i) else { return };
        let (song, delay) = (p.config.song_position, p.config.delay_ns());
        let Some(prog) = Progression::new(event, map, delay) else { return self.set_plan(i, Plan::NoPresentation) };
        let Some(boundary) = prog.boundary() else { return self.set_plan(i, Plan::NoPresentation) };
        if !song {
            // Pattern: Start, ahead by the lead on an initial play, after the Stop otherwise.
            let at = if initial { boundary - prog.lead_ns(prog.first_at_or_after(prog.origin())) } else { boundary.max(earliest) };
            if self.enqueue(i, Message::Start, at, now_ns) {
                self.set_plan(i, Plan::Queued);
            }
            return;
        }
        if initial && let Some(n) = prog.aligned().filter(|n| (0..=MAX_SPP).contains(n)) {
            let at = prog.deadline(prog.sample(n)).unwrap_or(boundary) - prog.lead_ns(n);
            let queued = if n == 0 {
                self.enqueue(i, Message::Start, at, now_ns)
            } else {
                self.enqueue(i, Message::SongPosition(n as u16), at, now_ns) && self.enqueue(i, Message::Continue, at, now_ns)
            };
            if queued {
                self.set_plan(i, Plan::Queued);
            }
            return;
        }
        let origin = prog.origin();
        let lap_end = prog.lap_end();
        let before_bar_one = origin < 0.0;
        let (natural, earliest, reentry) = if before_bar_one {
            if lap_end <= 0 {
                // A cycle wholly before bar 1: the receiver stays stopped throughout.
                return self.set_plan(i, Plan::Outside);
            }
            let zero = prog.deadline(0).unwrap_or(boundary);
            (0, earliest.max(zero), Some(zero))
        } else {
            (prog.first_at_or_after(origin), earliest, None)
        };
        let near = prog.position_at(earliest).map_or(natural, |p| prog.first_at_or_after(p).saturating_sub(1));
        for n in (natural.max(near)..).take(64) {
            if n > MAX_SPP {
                return self.set_plan(i, Plan::Outside);
            }
            let sample = prog.sample(n);
            if sample >= lap_end {
                // No qualifying sixteenth before the lap ends: stopped for this lap.
                return self.set_plan(i, if before_bar_one { Plan::Outside } else { Plan::Waiting { reentry: None } });
            }
            let at = prog.deadline(sample).unwrap_or(boundary) - prog.lead_ns(n);
            if at >= earliest {
                let queued = self.enqueue(i, Message::SongPosition(n as u16), at, now_ns) && self.enqueue(i, Message::Continue, at, now_ns);
                if queued {
                    self.set_plan(i, Plan::Waiting { reentry });
                    if n > natural
                        && let Some(p) = self.ports.get_mut(i)
                    {
                        p.counts.gaps += 1;
                    }
                }
                return;
            }
        }
        self.set_plan(i, Plan::Waiting { reentry });
    }
}

#[cfg(test)]
mod tests;
