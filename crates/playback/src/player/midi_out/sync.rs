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
//! * an unaligned position waits for the next representable sixteenth (**Waiting for the next
//!   sixteenth-note position**), never sending a floored SPP; a position past sixteenth 16383 or
//!   before bar 1 keeps the receiver stopped (**Device held stopped: this position is before bar 1
//!   or beyond MIDI Song Position's range.**); after a forward re-entry at bar 1 recovery is
//!   automatic at the earliest sixteenth whose lead fits after the re-entry; if no qualifying
//!   sixteenth falls before the lap ends, the receiver stays stopped for that lap;
//! * a Stop, natural end or count-in park sends **Stop** at its boundary when the receiver runs;
//! * with Song Position off (Pattern, ADR 0043 amendment 2026-12-09 (2), item 4, [`pattern`]) a
//!   start from stopped sends **Start** one lead before the crossing of the first bar line playback
//!   reaches (at once and late when that bar line is too close), the device waiting stopped
//!   meanwhile (**Waiting for the next bar line**) with transit's running clock; a cycle wrap or a
//!   playing locate sends nothing and the clock runs on (a continuation), a Stop sends **Stop** only
//!   to a device that was started, and a recovery starts the device at the first bar line whose full
//!   lead fits after the present;
//! * with Clock on, MIDI clock (F8) goes with these sequences ([`clock`], slice 2): the first Clock
//!   after Start or Continue is the start position's own crossing, none falls before them or
//!   between Stop and Continue (or Stop and Start), and idle clock runs while stopped; with Clock off
//!   no F8 at all. The transport bytes are the same either way, except that with Clock on an initial
//!   start whose own first crossing has already passed when its record is observed (a negative
//!   output delay beyond the output latency, a late worker) is sent in order and late, and its run's
//!   ticks catch up ([`clock`]).
//!
//! Deadlines are host nanoseconds of the audible Main reference plus the port's output delay
//! ([`timing`]). A message is counted late when its deadline had passed when it was scheduled or
//! when it is dispatched. A record without a valid presentation mapping schedules nothing but Stops
//! (due at once) until a record with one arrives. An unsettled record (its plan adopted, its
//! compensation not yet measured under it) likewise schedules nothing but Stops (due at once): a
//! start it owes is held and, at the settled Basis that follows, scheduled from the record it was
//! held from with the compensation now measured (installment 1d, review finding 4).
//!
//! A record that changes the scheduling basis (a Basis, speed or loop record) while a port's
//! recovery is still unsent keeps the port's boundary Stop where it is and cancels and recomputes
//! the unsent recovery against the new record; without a valid presentation mapping only the Stop
//! is kept and the port shows [`Status::NoPresentation`]. A stopping record or a further jump keeps
//! a Stop still queued at an earlier boundary (the receiver never runs on past a jump).
//!
//! Faults: a lost or faulted publication (checked at every dispatch boundary through the
//! [`LossWatch`], and as a publication gap), a mismatched tempo map, a change of Main's
//! compensation while a port is sending, a full queue or a failed send fault the port: its
//! generation advances, every unsent message is canceled, and a sticky Stop (unless a Stop was the
//! last message sent) goes out before anything else, surviving queue saturation. The port shows
//! **MIDI sync fault: resync required** until a fresh applied start or an explicit
//! [`Sender::resync`]. Successful sends are counted per port and never reset by faults, new
//! runtimes or retired publications.
//!
//! Evidence after a loss: a loss invalidates what the sender knew (the latest record, which may no
//! longer describe the transport: a runtime fault stops it without a record, an overflow may drop
//! its final Stop). Until fresh evidence arrives the sender sends nothing but owed Stops: records
//! are trusted again only once each reported loss is accounted for by a publication gap observed
//! after that loss was noticed (the dropped record lies before them), or from a newly bound
//! runtime. Freshness is settled per loss, never by comparing running totals: a gap observed while
//! no reported loss is outstanding is an unreported loss of its own, and it never pays for a loss
//! reported later. A loss that leaves no gap (a runtime fault, a record that could not be formed)
//! is therefore trusted again only from a new runtime. A fresh applied start recovers a faulted
//! port; an explicit Resync recovers it only from such trustworthy current evidence, and otherwise
//! keeps only the Stop obligation.
//!
//! Activation: a port whose Transport is switched on stays pending, sending nothing, until it is open
//! and the guard-and-cutoff update covering the current configuration is acknowledged
//! ([`Sender::guard_request`], [`Sender::guard_settled`]). The guard set is the open ports with
//! Transport on (and the active and draining ones), so a port that fails to open holds back no
//! other port's acknowledgment and is never activated without its guard (ADR 0043 amendment
//! 2026-12-07 (2), item 2, rule 6); its open joins the guard set as a new revision. Deactivation never abandons an owed Stop:
//! a port switched off while its receiver may run keeps sending and keeps its place in the guard
//! request until that Stop was sent (a queued boundary Stop at its deadline, otherwise at once) or
//! its send failed; only then is it relinquished and the guard revision advanced. A Clock-only port
//! is outside the guard set (it suppresses no buttons) but is activated the same way: by the
//! acknowledgment of a guard revision issued once it was open with Clock on.
//!
//! The output worker hosts it ([`super::sync_host`], installment 1d) and feeds it the sender lane of
//! the runtime's applied evidence; it never runs on the audio callback. Until the record's
//! activation no output's Transport is effectively on, so it has no active port and sends nothing.
//! [`Sender::observe`] and [`Sender::dispatch`] do not allocate: the queue and the ports are
//! preallocated (the control-side [`Sender::guard_request`] and the [`Sender::scheduled`] snapshot
//! do).

mod clock;
mod dispatch;
mod grid;
mod pattern;
mod schedule;
mod timing;

pub(crate) use clock::IdleCarry;

use crate::player::MidiGuardUpdate;
use crate::player::applied::{AppliedEvent, AppliedKind, LossWatch};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use timing::MAX_SPP;
use transit_mix::PlanGeneration;
use transit_time::TempoMap;

/// Shown while a port waits for a representable sixteenth (ADR 0043 section 5; the wording of the
/// amendment 2026-12-07 (2), item 1, entry 4).
pub const WAITING_FOR_SIXTEENTH: &str = "Waiting for the next sixteenth-note position";
/// Shown while the local position cannot be sent as a Song Position.
pub const OUTSIDE_SPP_RANGE: &str = "Device held stopped: this position is before bar 1 or beyond MIDI Song Position's range.";
/// Shown while a port's sync is faulted (the fault card's text, item 5).
pub const SYNC_FAULT: &str = "MIDI sync fault: resync required";
/// Shown instead while the port's latest fault is a clock that kept falling behind its grid
/// ([`Counts::behind`]): the MIDI output was sent too late to keep this tempo.
pub const SYNC_BEHIND: &str = "MIDI sync fault: the clock fell behind at this tempo (MIDI output too late); resync required";
/// Shown while a Pattern start waits for its bar line (ADR 0043 amendment 2026-12-09 (2), item 4,
/// rule 1b): from an admitted Pattern start until its Start is sent.
pub const WAITING_FOR_BAR: &str = "Waiting for the next bar line";

/// One output port's sync switches.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PortConfig {
    pub transport: bool,
    /// Song Position on locate (default on); off is Pattern mode (until the Mode menu, ADR 0043
    /// amendment 2026-12-09 (2), item 9: off selects Pattern).
    pub song_position: bool,
    /// MIDI clock (F8, 24 per quarter) while transit plays.
    pub clock: bool,
    /// With Clock on, tempo-only clock while transit is stopped (default on).
    pub idle_clock: bool,
    /// Positive sends later; clamped to -500..500 ms, non-finite as zero.
    pub output_delay_ms: f64,
}

impl Default for PortConfig {
    fn default() -> Self {
        Self { transport: false, song_position: true, clock: false, idle_clock: true, output_delay_ms: 0.0 }
    }
}

impl PortConfig {
    fn delay_ns(&self) -> i64 {
        let ms = if self.output_delay_ms.is_finite() { self.output_delay_ms.clamp(-500.0, 500.0) } else { 0.0 };
        (ms * 1e6).round() as i64
    }
}

/// A sync message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message {
    Start,
    Continue,
    Stop,
    /// Song Position Pointer, in sixteenths (0..=16383).
    SongPosition(u16),
    /// Timing Clock (F8): one of 24 per quarter note.
    Clock,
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
            Self::Clock => ([0xf8, 0, 0], 1),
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
    /// Its deadline had passed when it was scheduled or when it was dispatched: it is sent once,
    /// late, and counted.
    pub late: bool,
}

/// A completed stopped position effect the host published (ADR 0043 section 5, slice-1 output
/// evidence: a stopped Locate or a Park target applied at completion), as the sender takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoppedLocate {
    /// The host's session reset generation it was written under.
    pub reset_generation: u64,
    /// The host's ordered position revision.
    pub revision: u64,
    /// The Song Position the stopped position is exactly at ([`stopped_song_position`]); `None`
    /// (unaligned, before bar 1 or beyond the range): no SPP, the target stays for the next
    /// ordered start.
    pub song_position: Option<u16>,
}

/// The Song Position a stopped position `position` (session samples at `rate`) is exactly at under
/// the session tempo map `map`: a sixteenth from bar 1 within `0..=16383`, with no remainder. An
/// unaligned stopped locate never transmits a floored SPP (ADR 0043 section 5).
#[must_use]
pub fn stopped_song_position(map: &TempoMap, rate: transit_time::SampleRate, position: transit_time::Samples) -> Option<u16> {
    timing::aligned_sixteenth(map, rate, position).filter(|n| (0..=MAX_SPP).contains(n)).and_then(|n| u16::try_from(n).ok())
}

/// The idle clock's tempo for a stopped position `position` (session samples at `rate`) under the
/// session tempo map `map`: the tempo in effect there (ADR 0043 section 5: Internal and
/// Transport-only modes use the saved map's tempo at the stopped playhead).
#[must_use]
pub fn idle_tempo(map: &TempoMap, rate: transit_time::SampleRate, position: transit_time::Samples) -> f64 {
    map.tempo_at_tick(map.samples_to_ticks_f(position, rate).floor() as i64)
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
    /// A Pattern start waits for the first bar line playback reaches (its Start not sent yet).
    WaitingForBar,
    OutsideSppRange,
    /// The latest record has no valid presentation mapping: timing is unavailable, nothing but
    /// Stops is scheduled and any unsent recovery was canceled.
    NoPresentation,
    Fault,
}

/// A port's counts. Never reset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// Successful sends.
    pub sent: u64,
    /// Of those, sent after their deadline had passed (at scheduling or at dispatch).
    pub late: u64,
    pub failed: u64,
    /// Scheduled messages canceled before sending.
    pub canceled: u64,
    /// Starts placed later than the first sixteenth they could have used.
    pub gaps: u64,
    pub faults: u64,
    /// Clock ticks (F8) sent successfully; not in `sent`.
    pub ticks: u64,
    /// Of those, sent after their deadline had passed.
    pub ticks_late: u64,
    /// Clock ticks a whole period or more late when their port faulted on it.
    pub missed: u64,
    /// Of the ticks sent, those timed through a presentation mapping lent by an earlier record (the
    /// record they followed had none: approximate, ADR 0043 section 5).
    pub ticks_approximate: u64,
    /// Runs whose first tick went later than their catch-up could absorb: their ticks kept a
    /// constant lateness (reported late, ADR 0043 section 5; review round 3, ruling 2).
    pub late_runs: u64,
    /// That constant lateness of the latest such run, nanoseconds.
    pub late_run_ns: u64,
    /// Runs dropped at the run limit, their clocks sent as a bridge before the run of the record
    /// that dropped them (ADR 0066 section 6).
    pub bridged: u64,
    /// Faults of a recovery or a late start's catch-up whose lag behind its grid kept growing: the
    /// sender could not keep up at this tempo (#784, the late-worker finding).
    pub behind: u64,
}

/// The guard update the caller is to request for the current configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardRequest {
    pub revision: u64,
    /// The guard set: hosted ports with Transport on that are open (or already active), and ports
    /// draining an owed Stop.
    pub sending: Vec<usize>,
}

/// What an explicit Resync of a hosted port did (ADR 0043 amendment 2026-12-07 (2), item 4, the
/// worker-side outcomes in their order; the worker instance is the caller's to compare).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResyncOutcome {
    /// Once every reported loss is observed, the port's fault count is not the request's, or it has
    /// no unresolved fault: nothing changed (a newer fault is never recovered by an older request).
    Stale,
    /// The port is not hosted with Transport on and active: nothing changed, the fault stays.
    Inactive,
    /// No trustworthy current evidence: the port stays faulted and owes only its Stop.
    Uncertain,
    /// A new generation: the sticky Stop first, then the ordered start while transit plays.
    Recovered,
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
    /// A Pattern start waits for the first bar line playback reaches: its Start is queued one lead
    /// before that bar line's crossing (`Port::bar_start`), or, when the lap holds no bar line, not
    /// yet (the next wrap or locate replans it). ADR 0043 amendment 2026-12-09 (2), item 4, rule 1b.
    WaitingForBar,
    Outside,
    NoPresentation,
    /// A start (or a recovery) is owed, but the latest record's compensation was not measured under
    /// its plan: nothing but Stops is scheduled until a settled record arrives. `initial`: the held
    /// start is a fresh applied start with the receiver stopped. `recovery`: it is a recovery (a
    /// Resync, or a Rate replan), never a Start, Locate or Wrap. `from`: the record the start is
    /// held from, its anchor, kept across later records that do not move the progression (an
    /// unsettled Basis, such as a second adoption; a Loop record lends it its plan, compensation and
    /// loop); a Start, Locate or Wrap supersedes it, and an unsettled Rate becomes the anchor as a
    /// non-initial recovery (for a Pattern start, as the same kind of start: ADR 0043 amendment
    /// 2026-12-10, point 2).
    Unsettled {
        initial: bool,
        recovery: bool,
        from: AppliedEvent,
    },
    /// Faulted after the publication (`None`: any record of the current runtime is later).
    Fault {
        after: Option<u64>,
    },
}

struct Port {
    /// The slot holds a port (a freed slot is reused by the next [`Sender::add_port`]).
    hosted: bool,
    /// The caller holds the port open ([`Sender::set_open`]).
    open: bool,
    config: PortConfig,
    active: bool,
    /// Transport was switched off while a Stop was owed: the port keeps sending (that Stop only)
    /// and keeps its place in the guard request until the Stop was sent or its send failed.
    draining: bool,
    generation: u64,
    /// The receiver runs: a Start or Continue was the last start-or-stop message sent.
    running: bool,
    plan: Plan,
    sticky_stop: bool,
    counts: Counts,
    /// The last transport message sent (never a Clock).
    last_sent: Option<Message>,
    clock: clock::PortClock,
    /// The record the latest start sequence was planned from, whether it was an initial start and
    /// whether it was a recovery: while that start is unsent, a Basis record (the same progression
    /// under a new plan, tempo map or presentation fit) replans it from this record, not from its
    /// own later position, and as the same kind of start (a Wrap or Locate restart stays one, never
    /// a recovery that could skip its first crossing).
    start_from: Option<(bool, bool, AppliedEvent)>,
    /// The tempo map of `start_from`'s plan (ADR 0066 section 6: a Song start whose chosen sixteenth
    /// was presented before a later Tempo record's boundary keeps its deadline under this map).
    start_map: Option<Arc<TempoMap>>,
    /// A Pattern start's queued Start deadline while it is unsent ([`Plan::WaitingForBar`]): the
    /// running clock the waiting device receives sends no crossing after it, so no Clock falls
    /// between that Start and the first Clock of the run it starts.
    bar_start: Option<u64>,
    /// The session position of the bar line the latest Pattern start was planned (or held) for,
    /// under the map it was planned with: a replan under another map keeps it when it is still a
    /// bar line. `None` when the start's lap holds no bar line.
    bar_target: Option<f64>,
    /// The fault count at the port's latest falling-behind fault ([`Counts::behind`]): while the
    /// port's latest fault is that one, its text names the cause ([`SYNC_BEHIND`]).
    behind_fault: Option<u64>,
    /// Set while an unsent start is replanned (or held) from the record it was planned from (that
    /// record's publication) because of later Basis or Loop records: the latest of their positions.
    /// Bar lines of the new map before it were played under the earlier map, so they are not reached
    /// as bar lines (only the planned one, `bar_target`, still counts). Read only by a Pattern start
    /// from that same record.
    reach: Option<(u64, f64)>,
    /// The sixteenth a Song Position start chose (between sixteenths: the first whose lead fitted),
    /// with the publication of the record it was planned from: a replan of that initial start from
    /// the same record keeps it, late when its lead no longer fits (ADR 0043 amendment 2026-12-10,
    /// point 3; judging round 1 of M1, finding 5).
    sixteenth: Option<(u64, i64)>,
}

impl Port {
    fn new() -> Self {
        Self {
            hosted: true,
            open: false,
            config: PortConfig::default(),
            active: false,
            draining: false,
            generation: 0,
            running: false,
            plan: Plan::Idle,
            sticky_stop: false,
            counts: Counts::default(),
            last_sent: None,
            clock: clock::PortClock::default(),
            start_from: None,
            start_map: None,
            bar_start: None,
            bar_target: None,
            behind_fault: None,
            reach: None,
            sixteenth: None,
        }
    }

    /// A Pattern start (planned, [`Plan::WaitingForBar`], or held, [`Plan::Unsettled`]) waits
    /// for a bar line after its start position, or for a lap that holds one: the device stays
    /// stopped past the place transit started, so the port shows **Waiting for the next bar line**.
    /// A start on a bar line (from the top, or a start position on one: [`timing::on_or_after`])
    /// only waits out its lead and shows nothing (ADR 0043 amendment 2026-12-10, point 6).
    fn waits_for_a_later_bar(&self) -> bool {
        let pattern = self.config.transport && !self.config.song_position;
        let from = self.start_from.map(|(_, _, from)| timing::position_f(&from));
        pattern && self.bar_target.zip(from).is_none_or(|(bar, from)| !timing::on_or_after(from, bar))
    }

    /// Transport sending is on, or still discharging an owed Stop after it was switched off.
    fn sending_enabled(&self) -> bool {
        self.config.transport || self.draining
    }

    /// In the guard set: draining an owed Stop, or Transport on and open (or already active: a port
    /// whose handle went away stays guarded until it stops being served).
    fn in_guard(&self) -> bool {
        self.hosted && (self.draining || (self.config.transport && (self.open || self.active)))
    }

    /// Sends something: Transport (or an owed Stop) or Clock.
    fn sends(&self) -> bool {
        self.sending_enabled() || self.config.clock
    }

    /// A Clock-only port that is open: outside the guard set (Clock-only output suppresses no
    /// buttons), activated by the acknowledgment of a guard revision issued once it was ready.
    fn clock_ready(&self) -> bool {
        self.hosted && self.config.clock && !self.config.transport && !self.draining && self.open
    }

    /// The acknowledged guard activates it: Transport on and in the guard set, or Clock-only and
    /// open.
    fn activatable(&self) -> bool {
        self.hosted && ((self.config.transport && self.in_guard()) || self.clock_ready())
    }
}

#[derive(Clone, Copy)]
struct Entry {
    wire: Wire,
    order: u64,
    /// A stopped SPP's reset generation (the publication's), checked against the reset fence
    /// immediately before it is sent ([`Sender::fenced`]); `None` for every other message.
    reset: Option<u64>,
}

/// The transport sender of one output worker.
pub struct Sender {
    runtime: Option<u64>,
    watch: Option<LossWatch>,
    /// Records the watch reported lost (or runtime faults converted) so far in this runtime.
    loss_seen: u64,
    /// Reported losses noticed and not yet accounted for by a publication gap observed after they
    /// were noticed; records are untrusted while it is nonzero.
    owed: u64,
    last_publication: Option<u64>,
    /// The latest trustworthy record: cleared by a loss, set only by a record observed with no
    /// reported loss outstanding.
    anchor: Option<AppliedEvent>,
    /// The bound runtime has published a record other than a stopped clock observation, or one may
    /// have been dropped (a publication gap): a Resync can no longer take it as stopped by default.
    transport_seen: bool,
    ports: Vec<Port>,
    queue: Vec<Entry>,
    order: u64,
    revision: u64,
    /// Records refused as another runtime's or as old publications.
    stale: u64,
    /// Records of the bound runtime not trusted because they may predate a reported loss.
    untrusted: u64,
    /// The newest stopped position taken: (reset generation, revision).
    stopped: Option<(u64, u64)>,
    /// The host's reset fence ([`Self::fenced`]): the newest session reset generation the host
    /// has admitted, written by the host before it applies that reset.
    fence: Arc<AtomicU64>,
    /// The idle clock's shared grid.
    grid: grid::Grid,
    /// The latest worker readout the sender was handed (a record observed, a dispatch, a Resync):
    /// when a run dropped at the run limit was dropped, for its bridge (ADR 0066 section 6).
    readout: u64,
    /// Tests only: no next lap is predicted ahead of its wrap's record (main's path, #804), the
    /// reference a fixture compares the same history with.
    #[cfg(test)]
    pub(crate) no_prediction: bool,
}

impl Sender {
    /// A sender for up to `ports` ports with room for `queue` scheduled messages.
    #[must_use]
    pub fn new(ports: usize, queue: usize) -> Self {
        Self {
            runtime: None,
            watch: None,
            loss_seen: 0,
            owed: 0,
            last_publication: None,
            anchor: None,
            transport_seen: false,
            ports: Vec::with_capacity(ports),
            queue: Vec::with_capacity(queue),
            order: 0,
            revision: 0,
            stale: 0,
            untrusted: 0,
            stopped: None,
            fence: Arc::new(AtomicU64::new(0)),
            grid: grid::Grid::default(),
            readout: 0,
            #[cfg(test)]
            no_prediction: false,
        }
    }

    /// This sender reads the host's reset fence `fence` (ADR 0043 section 5, stopped SPP; round 3
    /// review finding 3). The host stores its session reset generation there in admission step 1,
    /// before it applies the reset (the Stop it submits, the replacement session). Stopped SPP
    /// work older than the fence is the old session's: a stopped publication of an older reset
    /// generation is ignored when it is taken, and a queued stopped SPP is checked against the
    /// fence immediately before its send and canceled (counted) when it is older. The fence read is
    /// the logical cutoff, not proof of what reached the wire: an SPP whose read came before the
    /// host's store may still go out after the host stored the fence (the in-flight exception, ADR
    /// 0043 amendment 2026-12-07), because nothing makes the reset wait for the worker. Such an SPP
    /// starts nothing; the next ordered start carries its own position.
    #[must_use]
    pub fn fenced(mut self, fence: Arc<AtomicU64>) -> Self {
        self.fence = fence;
        self
    }

    /// The fence's reset generation now.
    fn fence_now(&self) -> u64 {
        self.fence.load(Ordering::Acquire)
    }

    /// Add a port (Transport off until [`Self::configure`]) in a freed slot, else a new one; `None`
    /// when every preallocated slot holds a port.
    pub fn add_port(&mut self) -> Option<usize> {
        if let Some(free) = self.ports.iter().position(|p| !p.hosted) {
            if let Some(slot) = self.ports.get_mut(free) {
                *slot = Port::new();
            }
            return Some(free);
        }
        (self.ports.len() < self.ports.capacity()).then(|| {
            self.ports.push(Port::new());
            self.ports.len() - 1
        })
    }

    /// Whether the slot `port` holds a port that may be freed now: hosted, Transport off and owing
    /// no Stop (ADR 0043 amendment 2026-12-07 (2), item 2, rule 6: a port that stops being served
    /// keeps its slot while it drains).
    #[must_use]
    pub fn freeable(&self, port: usize) -> bool {
        self.ports.get(port).is_some_and(|p| p.hosted && !p.config.transport && !p.config.clock && !p.draining)
    }

    /// Free the slot `port` (see [`Self::freeable`]): its scheduled messages are canceled and it
    /// leaves the guard set; the next [`Self::add_port`] reuses it. A port in the guard set moves
    /// the revision.
    pub fn free_port(&mut self, port: usize) {
        let guarded = self.ports.get(port).is_some_and(Port::in_guard);
        self.purge(port);
        if let Some(p) = self.ports.get_mut(port) {
            p.hosted = false;
            p.active = false;
            p.sticky_stop = false;
        }
        if guarded {
            self.revision += 1;
        }
    }

    /// The caller holds port `port` open (`true`) or does not. A port with Transport on joins the
    /// guard set when it opens (a new revision, pending until acknowledged) and leaves it when it
    /// closes before it was activated.
    pub fn set_open(&mut self, port: usize, open: bool) {
        let Some(p) = self.ports.get_mut(port) else { return };
        if p.open == open {
            return;
        }
        let was = (p.in_guard(), p.clock_ready());
        p.open = open;
        if open {
            // A reopened port is a reconnection: its idle clock stays silent until a fresh start
            // or a Resync (ADR 0043 section 6); a first open may start idle ticks.
            p.clock.hold |= p.clock.opened;
            p.clock.opened = true;
        } else {
            // Closing the port stops its clock and cancels its unsent ticks.
            p.clock.cancel();
            if !p.config.transport && !p.draining {
                p.active = false;
            }
        }
        if (p.in_guard(), p.clock_ready()) != was {
            self.revision += 1;
        }
    }

    /// Host a port again with its unresolved fault (ADR 0043 amendment 2026-12-07 (2), item 2,
    /// rule 6: freeing a slot never clears a fault): the slot is faulted, owing a Stop unless
    /// `last_sent` (the last message the port sent) was a Stop. A fresh applied start or an
    /// explicit Resync recovers it.
    pub fn restore_fault(&mut self, port: usize, last_sent: Option<Message>) {
        let after = self.last_publication;
        if let Some(p) = self.ports.get_mut(port) {
            p.plan = Plan::Fault { after };
            p.last_sent = last_sent;
            p.sticky_stop = last_sent != Some(Message::Stop);
        }
    }

    /// The slot `port` holds a port that comes back after its device was gone (ADR 0043 section 6,
    /// an output reconnect): its idle clock stays silent until a fresh start or a Resync.
    pub fn hold_idle(&mut self, port: usize) {
        if let Some(p) = self.ports.get_mut(port) {
            p.clock.hold = true;
            p.clock.opened = true;
        }
    }

    /// The slot `port` holds a port.
    #[must_use]
    pub fn hosted(&self, port: usize) -> bool {
        self.ports.get(port).is_some_and(|p| p.hosted)
    }

    /// The slot `port` holds a port whose sync is faulted (its fault unresolved).
    #[must_use]
    pub fn faulted(&self, port: usize) -> bool {
        self.ports.get(port).is_some_and(|p| p.hosted && matches!(p.plan, Plan::Fault { .. }))
    }

    /// The slot `port` holds a port with Transport on that its acknowledged guard activated.
    #[must_use]
    pub fn active(&self, port: usize) -> bool {
        self.ports.get(port).is_some_and(|p| p.hosted && p.active && p.config.transport)
    }

    /// Change a port's switches (ADR 0043: while stopped). Switching Transport on leaves the port
    /// pending until the guard update for the new configuration is acknowledged. Switching it off
    /// cancels everything it had scheduled except an owed Stop: a port whose receiver may run (a
    /// Start or Continue was its last start-or-stop message, or a sticky Stop is owed) keeps sending
    /// that Stop (a queued boundary Stop at its deadline, otherwise at once) and keeps its place in
    /// [`Self::guard_request`] until it was sent or its send failed; a port owing nothing stops at
    /// once. Switching it back on while draining resumes the port under the guard it never left.
    pub fn configure(&mut self, port: usize, config: PortConfig) {
        let Some(p) = self.ports.get_mut(port) else { return };
        let was_clock = p.config.clock;
        let was = p.config.transport;
        let was_delay = p.config.delay_ns();
        p.config = config;
        if was_delay != config.delay_ns() {
            // Idle clock rejoins the shared grid under the new delay (review must-fix 3).
            p.clock.rejoin();
        }
        if was_clock && !config.clock {
            // Clock off cancels every unsent tick at once (no tick is owed).
            p.clock.cancel();
        }
        if was == config.transport {
            if !config.transport && !p.draining && was_clock != config.clock {
                // A Clock-only port is a configuration of its own: pending until the acknowledgment
                // of the guard revision issued for it (switched off: inactive at once).
                p.active = false;
                if !matches!(p.plan, Plan::Fault { .. }) {
                    p.plan = Plan::Idle;
                }
                self.revision += 1;
            }
            return;
        }
        if config.transport && p.draining {
            // Suppression and acknowledgment never ended: the port stays active; its Stop still goes.
            p.draining = false;
            return;
        }
        let owes = !config.transport && p.active && (p.running || p.sticky_stop);
        if owes {
            self.cancel_recovery(port);
            let queued = self.queued_stop(port).is_some();
            if let Some(p) = self.ports.get_mut(port) {
                p.draining = true;
                p.sticky_stop |= !queued;
                if !matches!(p.plan, Plan::Fault { .. }) {
                    p.plan = Plan::Idle;
                }
            }
            return;
        }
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

    /// A draining port's owed Stop was sent, or its send failed (the port faulted, shown as a sync
    /// fault): either way the obligation is discharged, so relinquish sending and the port's place
    /// in the guard request (a new revision for the caller to request).
    fn relinquish(&mut self, port: usize, outcome: Outcome) {
        self.purge(port);
        let after = self.last_publication;
        if let Some(p) = self.ports.get_mut(port) {
            p.draining = false;
            p.active = false;
            p.sticky_stop = false;
            if outcome == Outcome::Failed {
                p.counts.faults += 1;
                p.plan = Plan::Fault { after };
            } else if !matches!(p.plan, Plan::Fault { .. }) {
                p.plan = Plan::Idle;
            }
        }
        self.revision += 1;
    }

    /// The guard update to request for the current configuration: the guard set, that is the open
    /// ports with Transport on (and the active ones), and ports still discharging an owed Stop
    /// after it was switched off. A port with Transport on that is not open is outside it.
    #[must_use]
    pub fn guard_request(&self) -> GuardRequest {
        let sending = self.ports.iter().enumerate().filter(|(_, p)| p.in_guard()).map(|(i, _)| i).collect();
        GuardRequest { revision: self.revision, sending }
    }

    /// Whether port `port` is in the guard set ([`Self::guard_request`]).
    #[must_use]
    pub fn guarded(&self, port: usize) -> bool {
        self.ports.get(port).is_some_and(Port::in_guard)
    }

    /// Whether port `port` is a Clock-only port that is open: activated, like a guarded port, by an
    /// acknowledged guard revision once its worker holds its lease.
    #[must_use]
    pub fn clock_ready(&self, port: usize) -> bool {
        self.ports.get(port).is_some_and(Port::clock_ready)
    }

    /// Whether port `port` is to send: Transport or Clock on, or still discharging an owed Stop.
    #[must_use]
    pub fn wants(&self, port: usize) -> bool {
        self.ports.get(port).is_some_and(|p| p.hosted && p.sends())
    }

    /// Whether port `port` has Transport on.
    #[must_use]
    pub fn transport(&self, port: usize) -> bool {
        self.ports.get(port).is_some_and(|p| p.hosted && p.config.transport)
    }

    /// The receiver on port `port` may run although this sender never started it (a previous
    /// worker's, inherited with the port's lease): a Stop is owed, ahead of anything else.
    pub fn owe_stop(&mut self, port: usize) {
        if let Some(p) = self.ports.get_mut(port) {
            p.sticky_stop = true;
        }
    }

    /// The revision of the current guard request (no allocation, unlike [`Self::guard_request`]).
    #[must_use]
    pub fn guard_revision(&self) -> u64 {
        self.revision
    }

    /// The plan of the latest trustworthy record, which an explicit Resync schedules with.
    #[must_use]
    pub fn anchor_plan(&self) -> Option<PlanGeneration> {
        self.anchor.map(|a| a.plan)
    }

    /// The outcome of the guard update requested for `revision`. Only an acknowledgment of the
    /// current configuration activates its pending ports, and only those in the guard set it
    /// acknowledged (open, Transport on): a port that is not open stays pending. A pending update
    /// or a stale revision activates nothing. A port activated while the transport plays starts its
    /// receiver at the next applied start, locate or wrap.
    pub fn guard_settled(&mut self, revision: u64, update: &MidiGuardUpdate) {
        if revision != self.revision || !matches!(update, MidiGuardUpdate::Acknowledged { .. }) {
            return;
        }
        for p in &mut self.ports {
            if p.activatable() {
                p.active = true;
            }
        }
    }

    /// Follow the runtime `runtime`, whose loss `watch` reports. A new runtime is a discontinuity:
    /// scheduled messages are canceled and a running receiver gets a sticky Stop; a fault stays
    /// until a fresh start of the new runtime. The new runtime's records are fresh evidence.
    pub fn bind(&mut self, runtime: u64, watch: LossWatch) {
        self.bind_at(runtime, watch, 0);
    }

    /// [`Self::bind`] at the readout `now_ns`: the previous runtime's device clock is retired first,
    /// so the idle grid's next crossing after `now_ns` continues in host time until the new
    /// runtime's clock is observed (ADR 0043 section 5, "Audio-device handover").
    pub fn bind_at(&mut self, runtime: u64, watch: LossWatch, now_ns: u64) {
        if self.runtime.is_some_and(|r| r != runtime) {
            self.clock_retired(now_ns);
        }
        self.runtime = Some(runtime);
        self.watch = Some(watch);
        self.loss_seen = 0;
        self.owed = 0;
        self.last_publication = None;
        self.anchor = None;
        self.transport_seen = false;
        for i in 0..self.ports.len() {
            self.purge(i);
            if let Some(p) = self.ports.get_mut(i) {
                p.sticky_stop |= p.running && p.sending_enabled();
                p.plan = match p.plan {
                    Plan::Fault { .. } => Plan::Fault { after: None },
                    _ => Plan::Idle,
                };
            }
        }
    }

    /// The worker is closing (its Player retires): cancel everything scheduled and owe a Stop to
    /// every receiver that may run, for the exit pass to send.
    pub fn release(&mut self) {
        for i in 0..self.ports.len() {
            self.purge(i);
            if let Some(p) = self.ports.get_mut(i) {
                p.sticky_stop |= p.running && p.sending_enabled();
            }
        }
    }

    /// Take one applied record of the bound runtime, with the tempo map of plan `plan`; `now_ns` is
    /// the host time now.
    pub fn observe(&mut self, event: &AppliedEvent, map: &Arc<TempoMap>, plan: PlanGeneration, now_ns: u64) {
        self.readout = now_ns;
        self.check_loss();
        if self.runtime != Some(event.runtime) || self.last_publication.is_some_and(|last| event.publication <= last) {
            self.stale += 1;
            return;
        }
        // The watch was read above, before this gap is measured: a gap pays only for losses
        // noticed by now, so it is evidence observed after each loss it pays for. A dropped record
        // is counted before any later record is pushed, so an ordinary overflow's count is always
        // noticed here at the latest, ahead of its own gap.
        // A runtime numbers its publications from 0, so a record dropped before the first one this
        // sender observed is a gap too (the initial baseline).
        let missing = event.publication - self.last_publication.map_or(0, |last| last + 1);
        // A dropped record may have been a transport change.
        self.transport_seen |= missing > 0 || !(event.kind == AppliedKind::Span && !event.playing);
        let paid = missing.min(self.owed);
        self.owed -= paid;
        if missing > paid {
            // A gap no outstanding reported loss accounts for is a loss all the same (defensive).
            // It is never kept as credit: a loss reported later cannot be paid by it. The ports
            // fault after the record before the gap.
            self.anchor = None;
            self.fault_all();
        }
        self.last_publication = Some(event.publication);
        // Every record with a presentation mapping is a device clock observation; a stopped span is
        // nothing else (it describes no transport change and replaces no evidence).
        self.clock_observation(event, now_ns);
        if event.kind == AppliedKind::Span && !event.playing {
            return;
        }
        if self.owed > 0 {
            // A reported loss is not accounted for by a gap observed after it: this record may
            // predate it, so it does not establish the current transport (a runtime fault never
            // leaves a gap).
            self.untrusted += 1;
            return;
        }
        // No reported loss outstanding: current evidence. A Start here recovers a port faulted by
        // a loss its gap paid for.
        let previous = self.anchor.replace(*event);
        if plan != event.plan {
            // A dropped record, or no map to schedule this one with: nothing is known truthfully.
            self.fault_all();
            return;
        }
        for i in 0..self.ports.len() {
            self.react(i, previous.as_ref(), event, map, now_ns);
            self.prepare_clock(i, now_ns);
        }
    }

    /// Observe every publication loss reported so far (it may fault ports), as every call that acts
    /// on the evidence does first. An explicit Resync is compared only after this (ADR 0043
    /// amendment 2026-12-07 (2), item 4: a newer fault is never recovered by an older request).
    pub fn observe_loss(&mut self) {
        self.check_loss();
    }

    /// Recover a faulted port explicitly for the fault the request names (`faults`: the port's fault
    /// count in this sender when the request was admitted), in one call serialized with everything
    /// else: every publication loss reported so far is observed first (it may fault the port again
    /// and raise its count), then the request is compared ([`ResyncOutcome::Stale`] when the count
    /// moved or no fault is unresolved), then recovered, from trustworthy current evidence only: the latest record
    /// observed with every reported loss accounted for, scheduled with its own plan's map, or, with
    /// nothing published by the bound runtime and no loss reported, its stopped start. Without such
    /// evidence (after a loss, before a gap observed after it or a new runtime) it does nothing
    /// ([`ResyncOutcome::Uncertain`]): the port stays faulted and owes only its Stop. Otherwise
    /// ([`ResyncOutcome::Recovered`]): a new generation; the sticky Stop still goes first; while that
    /// record plays, the ordered start sequence at its earliest qualifying sixteenth; while it is
    /// stopped, nothing more (no Start or Continue while transit is stopped). A port that is not
    /// faulted, active and with Transport on is [`ResyncOutcome::Inactive`] and unchanged.
    pub fn resync(&mut self, port: usize, faults: u64, map: &Arc<TempoMap>, plan: PlanGeneration, now_ns: u64) -> ResyncOutcome {
        self.readout = now_ns;
        self.check_loss();
        let Some(p) = self.ports.get(port).filter(|p| p.hosted) else { return ResyncOutcome::Inactive };
        if !matches!(p.plan, Plan::Fault { .. }) || p.counts.faults != faults {
            return ResyncOutcome::Stale;
        }
        if !p.active || !p.sends() {
            return ResyncOutcome::Inactive;
        }
        // A runtime starts stopped and publishes every start: bound, with nothing published but its
        // stopped clock observations and no loss reported, it is stopped.
        let quiet = self.runtime.is_some() && !self.transport_seen && self.owed == 0 && self.loss_seen == 0;
        let anchor = self.anchor.filter(|a| a.plan == plan);
        if anchor.is_none() && !quiet {
            return ResyncOutcome::Uncertain;
        }
        let Some(p) = self.ports.get_mut(port) else { return ResyncOutcome::Inactive };
        p.generation += 1;
        p.plan = Plan::Idle;
        let transport = p.config.transport;
        match anchor.filter(|a| a.playing) {
            // A Clock-only port resumes at a newly prepared crossing, with no transport byte.
            // (Held like any start while its compensation is unmeasured.)
            Some(anchor) if !transport && !anchor.settled => self.set_plan(port, Plan::Unsettled { initial: false, recovery: true, from: anchor }),
            Some(anchor) if !transport => self.clock_only_start(port, &anchor, map, now_ns as i64, true, false),
            Some(anchor) => self.start(port, &anchor, map, now_ns as i64, now_ns, false, true),
            // Stopped: tempo-only idle ticks at a newly prepared crossing of the shared grid, after
            // the sticky Stop.
            None => self.clock_prepare_idle(port),
        }
        self.prepare_clock(port, now_ns);
        ResyncOutcome::Recovered
    }

    /// A stopped position the host published (ADR 0043 section 5): it produces a stopped SPP, sent
    /// at once, on every port that sends Song Position and whose receiver is confirmed stopped (no
    /// Start or Continue was the last start-or-stop message it sent, nothing is scheduled or owed on
    /// it, no start or recovery is planned or held, and it is not faulted), while the latest
    /// trustworthy evidence is not playing. A publication no newer than one already taken (by reset
    /// generation, then revision) is superseded and does nothing; so does one without a
    /// representable Song Position, and one of a reset generation older than the reset fence
    /// ([`Self::fenced`]). Otherwise nothing is sent: the next ordered start carries the position
    /// (its own applied record's).
    pub fn stopped(&mut self, locate: StoppedLocate, now_ns: u64) {
        let key = (locate.reset_generation, locate.revision);
        if self.stopped.is_some_and(|taken| key <= taken) || locate.reset_generation < self.fence_now() {
            return;
        }
        self.stopped = Some(key);
        let Some(n) = locate.song_position else { return };
        if self.anchor.is_some_and(|a| a.playing) {
            return;
        }
        for i in 0..self.ports.len() {
            let confirmed = self
                .ports
                .get(i)
                .is_some_and(|p| p.active && p.config.transport && p.config.song_position && !p.draining && !p.running && p.plan == Plan::Idle)
                && !self.sending(i);
            if confirmed
                && self.enqueue(i, Message::SongPosition(n), now_ns as i64, now_ns)
                && let Some(entry) = self.queue.last_mut()
            {
                entry.reset = Some(locate.reset_generation);
            }
        }
    }

    /// A port's state at `now_ns`.
    #[must_use]
    pub fn status(&self, port: usize, now_ns: u64) -> Status {
        let Some(p) = self.ports.get(port).filter(|p| p.hosted) else { return Status::Off };
        if !p.config.transport && !p.config.clock {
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
            Plan::WaitingForBar | Plan::Unsettled { .. } if p.waits_for_a_later_bar() => Status::WaitingForBar,
            Plan::Queued | Plan::WaitingForBar | Plan::Unsettled { .. } => Status::Starting,
            Plan::Running => Status::Running,
            Plan::Idle => Status::Stopped,
        }
    }

    /// The text a port shows at `now_ns`, if any.
    #[must_use]
    pub fn label(&self, port: usize, now_ns: u64) -> Option<&'static str> {
        match self.status(port, now_ns) {
            Status::Fault if self.ports.get(port).is_some_and(|p| p.behind_fault == Some(p.counts.faults)) => Some(SYNC_BEHIND),
            Status::Fault => Some(SYNC_FAULT),
            Status::OutsideSppRange => Some(OUTSIDE_SPP_RANGE),
            Status::WaitingForSixteenth => Some(WAITING_FOR_SIXTEENTH),
            Status::WaitingForBar => Some(WAITING_FOR_BAR),
            _ => None,
        }
    }

    /// A whole sample inside the bar that starts at the bar line a port waiting for a bar line
    /// ([`Status::WaitingForBar`]) will start on: the line rounded up past half a sample (a line
    /// within half a sample before a sample is on it, as [`timing::on_or_after`] judges), so a
    /// tempo map names that sample as the line's own bar. It is the first or the second sample
    /// inside the bar (half a sample to one and a half after the line), not always the
    /// first. `None` in any other state, or when its lap holds no bar line.
    #[must_use]
    pub fn bar_target(&self, port: usize, now_ns: u64) -> Option<i64> {
        if self.status(port, now_ns) != Status::WaitingForBar {
            return None;
        }
        let at = self.ports.get(port).and_then(|p| p.bar_target).filter(|at| at.is_finite() && at.abs() < 9.0e18)?;
        Some((at + 0.5).ceil() as i64)
    }

    /// A port's counts.
    #[must_use]
    pub fn counts(&self, port: usize) -> Counts {
        self.ports.get(port).map(|p| p.counts).unwrap_or_default()
    }

    /// Faults so far over every slot (a cheap change check: no allocation).
    #[must_use]
    pub fn fault_total(&self) -> u64 {
        self.ports.iter().map(|p| p.counts.faults).sum()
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

    /// Records of the bound runtime not trusted because they may predate a reported loss.
    #[must_use]
    pub fn untrusted(&self) -> u64 {
        self.untrusted
    }

    /// Messages scheduled and not yet sent.
    #[must_use]
    pub fn scheduled(&self) -> Vec<Wire> {
        let mut out: Vec<_> = self.queue.clone();
        out.sort_by_key(|e| (e.wire.deadline_ns, e.order));
        out.into_iter().map(|e| e.wire).collect()
    }

    fn check_loss(&mut self) {
        let Some(watch) = &self.watch else { return };
        if watch.lost() {
            let dropped = watch.dropped();
            if dropped != self.loss_seen {
                // Each newly reported loss is owed a gap observed from now on.
                self.owed += dropped.saturating_sub(self.loss_seen).max(1);
                self.loss_seen = dropped;
                // What the sender knew may no longer describe the transport.
                self.anchor = None;
                self.fault_all();
            }
        }
    }

    fn fault_all(&mut self) {
        for i in 0..self.ports.len() {
            if self.ports.get(i).is_some_and(|p| p.active && p.sends()) {
                self.fault_port(i);
            }
        }
    }

    fn fault_port(&mut self, port: usize) {
        self.purge(port);
        let after = self.last_publication;
        if let Some(p) = self.ports.get_mut(port) {
            p.plan = Plan::Fault { after };
            // As for the user's Stop: only to a receiver that has had a Start or Continue since its
            // last Stop (ADR 0043 amendment 2026-12-10, point 10; judging round 1 of M1, finding 4).
            p.sticky_stop |= p.sending_enabled() && p.running;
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
            p.bar_start = None;
            p.clock.cancel();
        }
    }

    /// Cancel a port's scheduled messages except a queued boundary Stop, and advance its generation;
    /// the kept Stop moves to the new generation (it still belongs to the boundary it was due at).
    fn cancel_recovery(&mut self, port: usize) {
        let before = self.queue.len();
        self.queue.retain(|e| e.wire.port != port || e.wire.message == Message::Stop);
        let canceled = (before - self.queue.len()) as u64;
        let Some(p) = self.ports.get_mut(port) else { return };
        p.counts.canceled += canceled;
        p.generation += 1;
        p.bar_start = None;
        let generation = p.generation;
        for e in self.queue.iter_mut().filter(|e| e.wire.port == port) {
            e.wire.generation = generation;
        }
    }

    /// The deadline of a port's queued Stop, if one is queued.
    fn queued_stop(&self, port: usize) -> Option<u64> {
        self.queue.iter().filter(|e| e.wire.port == port && e.wire.message == Message::Stop).map(|e| e.wire.deadline_ns).min()
    }

    /// Whether a port is sending: its receiver runs, its clock runs, or something is scheduled or
    /// owed.
    fn sending(&self, port: usize) -> bool {
        self.ports.get(port).is_some_and(|p| p.running || p.sticky_stop || p.clock.running()) || self.queue.iter().any(|e| e.wire.port == port)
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
        self.queue.push(Entry { wire, order: self.order, reset: None });
        self.order += 1;
        true
    }
}

#[cfg(test)]
mod tests;
