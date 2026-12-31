//! Recording starts are published by the applied audio action, not a UI receipt.
//! A non-wrapping ticket prevents a delayed action from starting a later take.
//!
//! The state word is the ticket's sequence plus a three-bit stage (ADR 0062 section 6). The audio
//! thread advances it monotonically, Pending, CountingIn, Waiting, then a terminal stage (Started,
//! Failed or Cancelled), each by one strong compare-and-swap from the matching ticket's
//! non-terminal state, never retried. Main's cancel retries when it loses to an advance, at most
//! three times, and stops on a terminal stage.
use crate::timeline_map::Position;
pub use ended::{EndCause, PassEnd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU64, Ordering};
use transit_mix::EngineEpoch;

pub(crate) mod edges;
mod ended;
pub(crate) mod mapping;
pub(crate) mod observed;
#[cfg(test)]
mod press_tests;
#[cfg(test)]
mod stage_tests;

// A refused start's error text, one per refusal reason (the placement design's section a line 13):
// the cause, worded as the message that reports the refusal names it.
pub(crate) const INPUT_TIMING_UNSTABLE: &str = "the audio input's timing was unstable at the start";
pub(crate) const INPUT_TIMING_CHANGED: &str = "the input's timing had not settled before recording started";
pub(crate) const INPUT_NOT_CAPTURING: &str = "the audio input was not capturing at the start";
pub(crate) const INPUT_SILENT: &str = "the audio input delivered no audio";
pub(crate) const INPUT_NO_TIMING: &str = "the audio device reported no usable timing at the start";
pub(crate) const INPUT_HISTORY_FULL: &str = "the audio input's timing changed too often to follow";
/// Evicted from the history or dropped from publication (the sub-code tells them apart).
pub(crate) const INPUT_TIMING_UNAVAILABLE: &str = "the timing information needed to place the take was unavailable";

// Tests: the reads of `Reader::press` on this thread whose first state check passed and whose
// recheck failed (a later ticket's preparation fell between them: the race window its fence guards).
#[cfg(test)]
thread_local! {
    static RECHECK_MISSES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Tests: [`RECHECK_MISSES`] on this thread so far.
#[cfg(test)]
fn recheck_misses() -> u64 {
    RECHECK_MISSES.with(std::cell::Cell::get)
}

const FLAGS: u64 = 7;
const CANCELLED: u64 = 0;
const PENDING: u64 = 1;
const STARTED: u64 = 2;
const COUNTING_IN: u64 = 3;
const WAITING: u64 = 4;
const FAILED: u64 = 5;
/// The musician cancelled the count-in ([`Control::cancel_count_in_by_user`]). [`Status::Cancelled`]
/// too; told apart because only that discards the audio captured since the press (#846).
const CANCELLED_COUNT_IN: u64 = 6;
/// Record was refused before the audio output had its start ([`Control::refuse`]). [`Status::Cancelled`]
/// too; told apart because the audio kept since the take was armed says why.
const REFUSED: u64 = 7;
/// Main's cancel loses to at most two advances (Pending to CountingIn to Waiting); the third
/// attempt meets a non-terminal state it can cancel or a terminal one it leaves.
const CANCEL_ATTEMPTS: usize = 3;

/// Why a recording start did not happen. Travels to Main as a code in one atomic, so the audio
/// thread allocates nothing to report it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartFailure {
    /// The device clock map was lost or went stale during the count-in.
    Clock = 1,
    /// The transport timeline refused the position.
    Timeline = 2,
    /// The start position was out of range.
    Position = 3,
    /// The transport was not at normal speed (#522): recording runs at 1x only.
    Speed = 4,
}

impl StartFailure {
    pub(crate) fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Clock),
            2 => Some(Self::Timeline),
            3 => Some(Self::Position),
            4 => Some(Self::Speed),
            _ => None,
        }
    }

    /// Plain words for the status line.
    pub fn reason(self) -> &'static str {
        match self {
            Self::Clock => "the audio device clock was not ready in time",
            Self::Timeline => "the transport timeline refused the start position",
            Self::Position => "the start position is out of range",
            Self::Speed => "the transport was not at normal speed",
        }
    }
}

/// The order of the non-terminal stages; `None` for a terminal one.
fn rank(stage: u64) -> Option<u8> {
    match stage {
        PENDING => Some(0),
        COUNTING_IN => Some(1),
        WAITING => Some(2),
        _ => None,
    }
}

/// One prepared recording operation within this runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket {
    engine: EngineEpoch,
    sequence: u64,
}

/// The output boundary actually applied, retaining sub-sample session phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Point {
    pub host_ns: u64,
    pub output_frame: u64,
    pub position: Position,
}

/// The press of a punch in on the fly (ADR 0073 definition 1.6, rule 3.13): the host time at which
/// the interface admitted Record while playing (or a mapped controller's arrival time), and the
/// degraded fallback taken then. It travels with its ticket from Main's preparation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Press {
    /// Host time H of the press, in nanoseconds.
    pub host_ns: u64,
    /// The input's newest committed frame when the press was admitted, with its history's
    /// generation (`InputHistory::committed`'s end less one): where the press falls back to when
    /// the latch falls back to its duplex ordinal (rule 3.13). None when nothing was committed.
    pub fallback: Option<PressFallback>,
}

/// See [`Press::fallback`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PressFallback {
    pub generation: u64,
    pub frame: u64,
}

/// The stage of one ticket's record start (ADR 0062 section 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Submitted, not yet applied by the audio thread.
    Pending,
    /// Applied with a count-in that is clicking.
    CountingIn,
    /// Applied and waiting for the device clock (or normal speed) before it latches.
    Waiting,
    /// Latched at this applied boundary.
    Started(Point),
    /// The audio thread refused the start for this reason.
    Failed(StartFailure),
    /// Cancelled (by Main, a later transport action, or a refusal without a reason), or superseded
    /// by a later ticket.
    Cancelled,
}

struct Shared {
    engine: EngineEpoch,
    state: AtomicU64,
    /// The [`StartFailure`] code of a Failed stage, stored before its compare-and-swap.
    failure: AtomicU8,
    host_ns: AtomicU64,
    output_frame: AtomicU64,
    sample: AtomicI64,
    fraction: AtomicU64,
    denominator: AtomicU64,
    /// Audio input takes are part of this pass (set by Main when it prepares them).
    audio: AtomicBool,
    /// The start has a count-in (set by Main before it submits the start).
    count_in: AtomicBool,
    /// The input stream's next device frame and last block length, published by its callback.
    /// `u64::MAX` until the stream has delivered a block, and always for a separate input device.
    input_next: AtomicU64,
    input_block: AtomicU64,
    /// The input device frame the monitor's reader (the strip) reads next, published by the ring
    /// after each read (`NO_FRAME`: not known, a read is about to realign, or no ring publishes).
    read_next: AtomicU64,
    /// The strip's read frame the audio thread published with the latch (`NO_FRAME`: none).
    read_frame: AtomicU64,
    /// Input frame the audio thread chose for the origin without a host-time map (`NO_FRAME`: none).
    fallback_frame: AtomicU64,
    /// The first frame of the input block whose published position the latch read beside
    /// `fallback_frame` (the ordinal's originating callback; `NO_FRAME`: none).
    origin_frame: AtomicU64,
    /// The take is placed by the degraded policy rather than a validated clock map.
    approximate: AtomicBool,
    /// The ticket's press (ADR 0073 rule 3.13): its host time (`NO_FRAME`: none) and its degraded
    /// fallback (`NO_FRAME`: none). Written by Main before the ticket's Pending state is published,
    /// read after it and validated by reading the state again.
    press_ns: AtomicU64,
    press_generation: AtomicU64,
    press_frame: AtomicU64,
    /// The transport history a press lead is placed through (ADR 0073 rule 3.13): the audio
    /// thread's press copy and its live history at the latch, [`LEAD_WORDS`] words a segment, written
    /// before the latch's Started is published. `lead_len` segments; `lead_overflowed` when the copy
    /// filled before the latch.
    lead_slots: Box<[AtomicU64]>,
    lead_len: AtomicU64,
    lead_overflowed: AtomicBool,
    /// The output frame presented at the press's host time (`NO_FRAME`: no valid output map then).
    lead_press_output: AtomicU64,
    /// The sequence of the ticket whose press's MIDI replay may have lost an event (0: none). T2 (a),
    /// the pass owns its press state: a mark names its ticket, so a stale mark of an earlier ticket
    /// never reads as a later one's (review delta3 items 4 and 5), and it only grows (`fetch_max`),
    /// so a stale mark never erases a later ticket's.
    press_lost: AtomicU64,
    /// The sequence of the ticket whose press MIDI or controller state an interrupted audio thread
    /// may have lost or misattributed (0: none). Option B (ADR 0073 gate 2, the stall at the Record
    /// press): the keyed checks K1 and K2 set it; told apart from `press_lost` (more arrived than the
    /// ring could hold) so each cause says its own sentence. Keyed and grown as `press_lost` is.
    press_interrupted: AtomicU64,
    /// The heard delay at the latch (ADR 0073 definition 1.3, rule 3.12: published with the start):
    /// the sequence of the ticket it belongs to (0: none yet), written last with Release after its
    /// fields; the fields are those of [`HeardDelay`].
    heard_ticket: AtomicU64,
    heard_latency: AtomicU64,
    heard_bound: AtomicU64,
    /// Bit 0: approximate; bit 1: unknown.
    heard_flags: AtomicU64,
    /// Where following an external clock ended the ticket's pass (#940).
    end: ended::End,
}

/// The heard delay `D_L` in force at a pass's latch (ADR 0073 definition 1.3): the compensation
/// entry whose output frames contain the latch's output frame, found by frame, never by position.
/// Published by the audio thread with the start ([`Publisher::heard_delay`]), so a take's shift
/// does not depend on how long the ring keeps its entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HeardDelay {
    /// `D`, in render samples (session samples): `A` with delay compensation on, the master
    /// chain's `M` with it off (ADR 0072 definition 5).
    pub latency: u64,
    /// The entry is approximate (an approximate interval, compensation off, or a latch frame before
    /// the oldest retained entry).
    pub approximate: bool,
    /// The entry's accumulated error bound (ADR 0072 rule 2.3), render samples; 0 while exact.
    pub bound: u64,
    /// The bound does not bound the error (a strip resumed from a gap, or the frame lay before the
    /// oldest retained entry).
    pub unknown: bool,
}

impl HeardDelay {
    /// From the ring's entry containing the latch frame, and whether the frame lay before the
    /// oldest retained entry ([`crate::heard::CompensationRing::entry_at`]).
    #[must_use]
    pub fn of(entry: crate::heard::Compensation, before_oldest: bool) -> Self {
        HeardDelay {
            latency: entry.latency,
            approximate: entry.approximate || before_oldest,
            bound: entry.bound,
            unknown: entry.unknown || before_oldest,
        }
    }
}

/// Segments the start state can publish for a press lead: a full press copy and a live history.
pub const LEAD_SEGMENTS: usize = crate::timeline_map::press::COPY + crate::timeline_map::SEGMENTS;
const LEAD_WORDS: usize = 8;

/// The transport history published with a punch's latch, for placing its press lead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeadHistory {
    pub segments: Vec<crate::timeline_map::press::LeadSegment>,
    /// The press copy filled before the latch: its newest stretch is only in the live history.
    pub overflowed: bool,
    /// The output frame that presented the press, by the output clock at the latch; `None` without
    /// a valid output map (the MIDI side then places its press lead linearly, marked).
    pub press_output: Option<u64>,
}

const NO_FRAME: u64 = u64::MAX;

/// What a pass without a validated device clock falls back to, once started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fallback {
    pub input_frame: Option<u64>,
    pub approximate: bool,
}

/// The input callback's handle for publishing its position to the output's audio thread.
#[derive(Clone)]
pub struct InputProgress {
    shared: Arc<Shared>,
}

impl InputProgress {
    /// Two relaxed-order stores; callable from the audio thread.
    pub fn publish(&self, next_frame: u64, block_frames: u64) {
        self.shared.input_block.store(block_frames, Ordering::Relaxed);
        self.shared.input_next.store(next_frame, Ordering::Release);
    }

    /// The input device frame the monitor's reader reads next (None: not known now). One store;
    /// callable from the audio thread (the ring publishes it after each read).
    pub(crate) fn publish_read(&self, frame: Option<u64>) {
        self.shared.read_next.store(frame.unwrap_or(NO_FRAME), Ordering::Release);
    }
}

/// Main-side ticket issuer. Keep one issuer for the lifetime of the audio runtime.
pub struct Control {
    shared: Arc<Shared>,
    next: u64,
}

/// Sole mutable publisher, kept in the Main-anchored Audio owner.
pub struct Publisher {
    shared: Arc<Shared>,
    /// Tests: runs in [`Publisher::mark_press_lost`] between its ticket check and its store
    /// (review delta3 item 4: Main acting in that gap); set with [`Publisher::set_lost_hook`].
    /// Its lock is made on first use, on every platform, as std makes a `Mutex` on macOS (a boxed
    /// pthread mutex): a lock taken on the callback path then shows in every measured test, not
    /// only on macOS.
    #[cfg(test)]
    lost_hook: std::sync::OnceLock<Box<std::sync::Mutex<Option<LostHook>>>>,
    /// Tests: whether a hook is set. The callback reads only this unless one is, so a test build's
    /// callback takes no lock a production build does not.
    #[cfg(test)]
    lost_hooked: AtomicBool,
}

/// Tests: what [`Publisher::lost_hook`] runs.
#[cfg(test)]
pub(crate) type LostHook = Box<dyn FnMut() + Send>;

/// Writer/control observer for one take. Cloning is control work only.
#[derive(Clone)]
pub struct Reader {
    shared: Arc<Shared>,
    ticket: Ticket,
}

pub fn pair(engine: EngineEpoch) -> (Control, Publisher) {
    let shared = Arc::new(Shared {
        engine,
        state: AtomicU64::new(0),
        failure: AtomicU8::new(0),
        host_ns: AtomicU64::new(0),
        output_frame: AtomicU64::new(0),
        sample: AtomicI64::new(0),
        fraction: AtomicU64::new(0),
        denominator: AtomicU64::new(0),
        audio: AtomicBool::new(false),
        count_in: AtomicBool::new(false),
        input_next: AtomicU64::new(NO_FRAME),
        input_block: AtomicU64::new(0),
        read_next: AtomicU64::new(NO_FRAME),
        read_frame: AtomicU64::new(NO_FRAME),
        fallback_frame: AtomicU64::new(NO_FRAME),
        origin_frame: AtomicU64::new(NO_FRAME),
        approximate: AtomicBool::new(false),
        press_ns: AtomicU64::new(NO_FRAME),
        press_generation: AtomicU64::new(0),
        press_frame: AtomicU64::new(NO_FRAME),
        lead_slots: (0..LEAD_SEGMENTS * LEAD_WORDS).map(|_| AtomicU64::new(0)).collect(),
        lead_len: AtomicU64::new(0),
        lead_overflowed: AtomicBool::new(false),
        lead_press_output: AtomicU64::new(NO_FRAME),
        press_lost: AtomicU64::new(0),
        press_interrupted: AtomicU64::new(0),
        heard_ticket: AtomicU64::new(0),
        heard_latency: AtomicU64::new(0),
        heard_bound: AtomicU64::new(0),
        heard_flags: AtomicU64::new(0),
        end: ended::End::default(),
    });
    (
        Control { shared: Arc::clone(&shared), next: 0 },
        Publisher {
            shared,
            #[cfg(test)]
            lost_hook: std::sync::OnceLock::new(),
            #[cfg(test)]
            lost_hooked: AtomicBool::new(false),
        },
    )
}

impl Control {
    /// Supersede the previous ticket. Returns None instead of reusing an identity.
    pub fn prepare(&mut self) -> Option<Reader> {
        self.prepare_with(None)
    }

    /// [`Control::prepare`] for a punch in on the fly: the ticket carries its press (ADR 0073 rule
    /// 3.13).
    pub fn prepare_pressed(&mut self, press: Press) -> Option<Reader> {
        self.prepare_with(Some(press))
    }

    fn prepare_with(&mut self, press: Option<Press>) -> Option<Reader> {
        let next = self.next.checked_add(FLAGS + 1)?;
        self.next = next;
        let fallback = press.and_then(|p| p.fallback);
        // A seqlock writer (review N4, found by its stress test): the ticket in place stops being
        // pending before any field is rewritten, so a reader that read its state and then the new
        // ticket's press fails its recheck instead of pairing them. The new sequence in the
        // cancelled stage is no ticket anyone holds yet.
        self.shared.state.store(next | CANCELLED, Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Release);
        self.shared.press_ns.store(press.map_or(NO_FRAME, |p| p.host_ns), Ordering::Relaxed);
        self.shared.press_generation.store(fallback.map_or(0, |f| f.generation), Ordering::Relaxed);
        self.shared.press_frame.store(fallback.map_or(NO_FRAME, |f| f.frame), Ordering::Relaxed);
        self.shared.lead_len.store(0, Ordering::Relaxed);
        self.shared.lead_overflowed.store(false, Ordering::Relaxed);
        self.shared.audio.store(false, Ordering::Relaxed);
        self.shared.count_in.store(false, Ordering::Relaxed);
        self.shared.fallback_frame.store(NO_FRAME, Ordering::Relaxed);
        self.shared.origin_frame.store(NO_FRAME, Ordering::Relaxed);
        self.shared.approximate.store(false, Ordering::Relaxed);
        self.shared.end.open(next);
        self.shared.state.store(next | PENDING, Ordering::Release);
        Some(Reader { shared: Arc::clone(&self.shared), ticket: Ticket { engine: self.shared.engine, sequence: next } })
    }

    /// `ticket`, the current one, starts with a count-in: what [`Control::cancel_count_in_by_user`]
    /// may cancel before the audio thread takes the start up. Main only, before the start is submitted.
    pub fn plan_count_in(&self, ticket: Ticket) {
        if ticket.engine == self.shared.engine && ticket.sequence == self.next {
            self.shared.count_in.store(true, Ordering::Release);
        }
    }

    /// The sequence of the last ticket issued (0 before any): a ticket prepared later has a greater one.
    pub fn issued(&self) -> u64 {
        self.next
    }

    /// The last ticket issued waits for the audio thread: to take its start up, to count it in, or for
    /// the clock to place it. An output that delivers no block then never decides it.
    pub fn undecided(&self) -> bool {
        rank(self.shared.state.load(Ordering::Acquire) & FLAGS).is_some()
    }

    /// The handle a duplex device's input callback publishes its position through.
    pub fn input_progress(&self) -> InputProgress {
        InputProgress { shared: Arc::clone(&self.shared) }
    }

    /// Cancel a still-pending start before submitting Stop. An already applied
    /// boundary remains readable while the recorder drains and finalizes its take.
    pub fn cancel(&self) {
        let ticket = Ticket { engine: self.shared.engine, sequence: self.shared.state.load(Ordering::Acquire) & !FLAGS };
        cancel(&self.shared, ticket);
    }

    /// The current ticket's Record was refused: it never reached the audio output. What was captured
    /// since its take was armed is kept with that reason ([`Reader::start_refused`]). False when the
    /// ticket already ended, or started. Main only.
    pub fn refuse(&self) -> bool {
        let mut current = self.shared.state.load(Ordering::Acquire);
        for _ in 0..CANCEL_ATTEMPTS {
            if rank(current & FLAGS).is_none() {
                return false;
            }
            match self.shared.state.compare_exchange(current, (current & !FLAGS) | REFUSED, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return true,
                // Lost to a stage advance: look again.
                Err(seen) => current = seen,
            }
        }
        false
    }

    /// The musician ends the current ticket's count-in, clicking or only asked for, before the
    /// recording begins: nothing of it is kept ([`Reader::count_in_cancelled_by_user`]). The ticket
    /// does not know whether the output still counts: the caller asks that first. The only
    /// way to that stage: every other cancel, and every failure, keeps the audio (#846). Nothing
    /// changes, and false returns, when the ticket already ended (it failed, or something else
    /// cancelled it), when the count-in is over, or when there is none. Main only, before the
    /// cancel every stop makes.
    pub fn cancel_count_in_by_user(&self) -> bool {
        let mut current = self.shared.state.load(Ordering::Acquire);
        for _ in 0..CANCEL_ATTEMPTS {
            let stage = current & FLAGS;
            if !(stage == COUNTING_IN || stage == PENDING && self.shared.count_in.load(Ordering::Acquire)) {
                return false;
            }
            let cancelled = (current & !FLAGS) | CANCELLED_COUNT_IN;
            match self.shared.state.compare_exchange(current, cancelled, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return true,
                // Lost to a stage advance: look again.
                Err(seen) => current = seen,
            }
        }
        false
    }

    /// Tests: end the current ticket as Failed with `failure`, as the audio thread's refusal does
    /// (its code stored first, then one compare-and-swap from the non-terminal state read). False
    /// when the ticket is already terminal or a stage advance won the race.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn fail_for_test(&self, failure: StartFailure) -> bool {
        let current = self.shared.state.load(Ordering::Acquire);
        if rank(current & FLAGS).is_none() {
            return false;
        }
        self.shared.failure.store(failure as u8, Ordering::Release);
        self.shared.state.compare_exchange(current, (current & !FLAGS) | FAILED, Ordering::Release, Ordering::Relaxed).is_ok()
    }
}

impl Publisher {
    /// The state word when it is `ticket`'s and not terminal.
    fn live(&self, ticket: Ticket) -> Option<u64> {
        if ticket.engine != self.shared.engine {
            return None;
        }
        let state = self.shared.state.load(Ordering::Acquire);
        (state & !FLAGS == ticket.sequence && rank(state & FLAGS).is_some()).then_some(state)
    }

    /// The one compare-and-swap of a publication, from the state `live` read; never retried.
    fn publish(&self, current: u64, ticket: Ticket, stage: u64) -> bool {
        self.shared.state.compare_exchange(current, ticket.sequence | stage, Ordering::Release, Ordering::Relaxed).is_ok()
    }

    /// Advance `ticket` to the non-terminal `stage`. True when the ticket is at `stage` after the
    /// call (already there: nothing is written); false when the ticket is superseded, terminal,
    /// past `stage`, or Main cancelled it between the read and the compare-and-swap.
    fn advance(&mut self, ticket: Ticket, stage: u64) -> bool {
        let Some(current) = self.live(ticket) else { return false };
        match (rank(current & FLAGS), rank(stage)) {
            (Some(from), Some(to)) if from == to => true,
            (Some(from), Some(to)) if from < to => self.publish(current, ticket, stage),
            _ => false,
        }
    }

    /// Publish that `ticket`'s count-in is clicking. Bounded: no allocation, lock, wait or retry.
    pub fn counting_in(&mut self, ticket: Ticket) -> bool {
        self.advance(ticket, COUNTING_IN)
    }

    /// Publish that `ticket` waits for the device clock (or normal speed) before it latches.
    pub fn waiting(&mut self, ticket: Ticket) -> bool {
        self.advance(ticket, WAITING)
    }

    /// End `ticket` as refused: Failed with `failure` (its code stored first), or Cancelled when
    /// the refusal has no reason. False when the ticket was already terminal or superseded.
    pub fn fail(&mut self, ticket: Ticket, failure: Option<StartFailure>) -> bool {
        let Some(current) = self.live(ticket) else { return false };
        match failure {
            Some(failure) => {
                self.shared.failure.store(failure as u8, Ordering::Release);
                self.publish(current, ticket, FAILED)
            }
            None => self.publish(current, ticket, CANCELLED),
        }
    }

    /// One bounded publication attempt; no allocation, lock, wait or retry.
    /// The mutable endpoint is the sole payload writer. Main may cancel/rearm
    /// between its check and CAS, but the older action then cannot publish.
    pub fn start(&mut self, ticket: Ticket, point: Point) -> bool {
        self.start_placed(ticket, point, None, false)
    }

    /// As [`Publisher::start`], also publishing the input frame chosen without a host-time map
    /// and whether the placement is approximate. Started is published from any non-terminal stage
    /// of the ticket (a count-in or a clock wait ends in it).
    ///
    /// Beside an input frame it records the ordinal's origin: the first frame of the input block
    /// whose published position this render reads ([`Publisher::duplex_input_frame`], snapshotted
    /// in the same callback; on a backend whose capture precedes its render in the device cycle the
    /// next capture cannot publish before this callback returns, so the snapshot is that block's).
    pub fn start_placed(&mut self, ticket: Ticket, point: Point, input_frame: Option<u64>, approximate: bool) -> bool {
        self.start_placed_reading(ticket, point, input_frame, None, approximate)
    }

    /// As [`Publisher::start_placed`], also publishing the input frame the strip reads while it
    /// renders the latch's output frame (`read_frame`, from [`Publisher::strip_input_frame`]): with
    /// the input frame placed at the latch it gives the round trip the placement removes (ADR 0073
    /// amendment 2026-12-16, `T`).
    pub fn start_placed_reading(
        &mut self,
        ticket: Ticket,
        point: Point,
        input_frame: Option<u64>,
        read_frame: Option<u64>,
        approximate: bool,
    ) -> bool {
        if point.position.denominator == 0 || point.position.fraction >= point.position.denominator {
            return false;
        }
        let Some(current) = self.live(ticket) else { return false };
        let origin = input_frame.and_then(|_| self.duplex_input_frame());
        self.shared.origin_frame.store(origin.unwrap_or(NO_FRAME), Ordering::Release);
        self.shared.fallback_frame.store(input_frame.unwrap_or(NO_FRAME), Ordering::Release);
        self.shared.read_frame.store(read_frame.unwrap_or(NO_FRAME), Ordering::Release);
        self.shared.approximate.store(approximate, Ordering::Release);
        self.shared.host_ns.store(point.host_ns, Ordering::Release);
        self.shared.output_frame.store(point.output_frame, Ordering::Release);
        self.shared.sample.store(point.position.sample, Ordering::Release);
        self.shared.fraction.store(point.position.fraction, Ordering::Release);
        self.shared.denominator.store(point.position.denominator, Ordering::Release);
        self.publish(current, ticket, STARTED)
    }

    /// The press of the ticket Main prepared, while its start is not yet latched (Pending,
    /// CountingIn or Waiting), with that ticket; None without one. Three atomic loads, no
    /// allocation: the audio thread reads it once per callback.
    pub fn pending_press(&self) -> Option<(Ticket, u64)> {
        let before = self.shared.state.load(Ordering::Acquire);
        rank(before & FLAGS)?;
        let host_ns = self.shared.press_ns.load(Ordering::Relaxed);
        // The press load is ordered before the state recheck (review N4): without it a weakly
        // ordered CPU can pair this ticket's state with the next ticket's press. The test-only
        // mutation `--cfg transit_history_mutation="press_fence"` removes it (never in a product
        // build); only an arm64 run of `a_pending_press_is_never_paired_with_another_tickets_press`
        // can catch that.
        #[cfg(not(transit_history_mutation = "press_fence"))]
        std::sync::atomic::fence(Ordering::Acquire);
        (host_ns != NO_FRAME && self.shared.state.load(Ordering::Acquire) == before)
            .then_some((Ticket { engine: self.shared.engine, sequence: before & !FLAGS }, host_ns))
    }

    /// Audio thread, just before `ticket`'s latch is published: the transport history its press
    /// lead is placed through, the press copy's segments then the live history's (at most
    /// [`LEAD_SEGMENTS`]). Bounded atomic stores; no allocation. Nothing for another ticket. Returns
    /// how many segments it stored (section 7's bounded-work probe).
    pub fn stage_press_lead(
        &mut self,
        ticket: Ticket,
        copy: &crate::timeline_map::press::PressCopy,
        live: &crate::timeline_map::History,
        press_output: Option<u64>,
    ) -> usize {
        if self.live(ticket).is_none() {
            return 0;
        }
        let mut n = 0usize;
        for segment in copy.segments().chain(live.kept()) {
            let Some(words) = self.shared.lead_slots.get(n * LEAD_WORDS..(n + 1) * LEAD_WORDS) else { break };
            let s = crate::timeline_map::press::LeadSegment::from(segment);
            let values = [
                s.first_output,
                s.end_output,
                s.session.sample as u64,
                s.session.fraction,
                s.session.denominator,
                s.rate_num,
                s.rate_den,
                u64::from(s.playing),
            ];
            for (word, value) in words.iter().zip(values) {
                word.store(value, Ordering::Relaxed);
            }
            n += 1;
        }
        self.shared.lead_len.store(n as u64, Ordering::Relaxed);
        self.shared.lead_overflowed.store(copy.overflowed(), Ordering::Relaxed);
        self.shared.lead_press_output.store(press_output.unwrap_or(NO_FRAME), Ordering::Relaxed);
        n
    }

    /// Audio thread, once `ticket` latched and the block presenting its latch frame was rendered:
    /// the heard delay at the latch (ADR 0073 definition 1.3). Bounded atomic stores; no
    /// allocation. Nothing for a ticket that is not this start's latched one. True when written.
    pub fn heard_delay(&mut self, ticket: Ticket, d: HeardDelay) -> bool {
        if ticket.engine != self.shared.engine || self.shared.state.load(Ordering::Acquire) != ticket.sequence | STARTED {
            return false;
        }
        self.shared.heard_latency.store(d.latency, Ordering::Relaxed);
        self.shared.heard_bound.store(d.bound, Ordering::Relaxed);
        self.shared.heard_flags.store(u64::from(d.approximate) | (u64::from(d.unknown) << 1), Ordering::Relaxed);
        self.shared.heard_ticket.store(ticket.sequence, Ordering::Release);
        true
    }

    /// Clock follow (B5): `ticket`'s press lead history was just staged on the unit-rate
    /// timeline while its latch is the FOLLOWED position, `delta` samples from that timeline's: every
    /// staged segment's session position moves by `delta`, so the lead ends at its latch (its length
    /// stays the unit rate's: the accepted limit). Bounded atomic loads and stores; nothing for
    /// another ticket.
    pub fn shift_press_lead(&mut self, ticket: Ticket, delta: i64) {
        if delta == 0 || self.live(ticket).is_none() {
            return;
        }
        let n = usize::try_from(self.shared.lead_len.load(Ordering::Relaxed)).unwrap_or(0).min(LEAD_SEGMENTS);
        for k in 0..n {
            if let Some(word) = self.shared.lead_slots.get(k * LEAD_WORDS + 2) {
                word.store((word.load(Ordering::Relaxed) as i64).saturating_add(delta) as u64, Ordering::Relaxed);
            }
        }
    }

    /// Tests: the hook's lock, made on first use.
    #[cfg(test)]
    fn lost_hook(&self) -> &std::sync::Mutex<Option<LostHook>> {
        self.lost_hook.get_or_init(|| Box::new(std::sync::Mutex::new(None)))
    }

    /// Tests: sets (or, with `None`, clears) the hook [`Publisher::mark_press_lost`] runs between
    /// its ticket check and its store. Main side, outside any callback.
    #[cfg(test)]
    pub(crate) fn set_lost_hook(&self, hook: Option<LostHook>) {
        let hooked = hook.is_some();
        *self.lost_hook().lock().unwrap_or_else(std::sync::PoisonError::into_inner) = hook;
        self.lost_hooked.store(hooked, Ordering::Release);
    }

    /// Audio thread: the MIDI events of `ticket`'s press may not all have been kept (the take is
    /// approximate). Also once `ticket` latched: a press first seen after its latch is replayed
    /// then ([`Reader::press_lost`] reads it for the same ticket, whatever its stage).
    pub fn mark_press_lost(&self, ticket: Ticket) {
        if ticket.engine == self.shared.engine && self.shared.state.load(Ordering::Acquire) & !FLAGS == ticket.sequence {
            #[cfg(test)]
            if self.lost_hooked.load(Ordering::Acquire)
                && let Ok(mut hook) = self.lost_hook().lock()
                && let Some(hook) = hook.as_mut()
            {
                hook();
            }
            // A mark of `ticket` only: never read as a later ticket's (T2 (a)).
            self.shared.press_lost.fetch_max(ticket.sequence, Ordering::AcqRel);
        }
    }

    /// Audio thread, option B (the keyed checks K1 and K2): `ticket`'s press MIDI or controller state
    /// may have been lost or given to another pass while this thread was interrupted. One load and
    /// one atomic max; nothing for a superseded ticket.
    pub fn mark_press_interrupted(&self, ticket: Ticket) {
        if ticket.engine == self.shared.engine && self.shared.state.load(Ordering::Acquire) & !FLAGS == ticket.sequence {
            self.shared.press_interrupted.fetch_max(ticket.sequence, Ordering::AcqRel);
        }
    }

    /// Does this pass record audio input (so the take needs the input aligned to the output)?
    pub fn audio_pass(&self) -> bool {
        self.shared.audio.load(Ordering::Relaxed)
    }

    /// The input frame the monitor's reader (the strip) reads next: the frame the plan renders
    /// with the output block about to render, whatever backlog the reader keeps (an unpaired
    /// device keeps a block more than the newest capture block's beginning). `None` when no ring
    /// publishes one (an input on another device), before its first read, and while a read is
    /// about to realign it.
    pub fn strip_input_frame(&self) -> Option<u64> {
        let next = self.shared.read_next.load(Ordering::Acquire);
        (next != NO_FRAME).then_some(next)
    }

    /// The input frame that coincides with the output block about to render when the
    /// duplex device's two streams share one callback but count frames independently, or `None`
    /// without a duplex input. The input callback of the same driver block may or may not have run
    /// yet, so the estimate is the earlier alternative: at most one block of extra pre-roll, never
    /// a clipped start.
    pub fn duplex_input_frame(&self) -> Option<u64> {
        let next = self.shared.input_next.load(Ordering::Acquire);
        (next != NO_FRAME).then(|| next.saturating_sub(self.shared.input_block.load(Ordering::Relaxed)))
    }

    /// Cancel this exact operation while it is not terminal (a later transport action withdrew
    /// it): one compare-and-swap, never retried.
    pub fn cancel(&self, ticket: Ticket) {
        if let Some(current) = self.live(ticket) {
            self.publish(current, ticket, CANCELLED);
        }
    }
}

/// Main's cancel of `ticket` while it is not terminal.
fn cancel(shared: &Shared, ticket: Ticket) {
    cancel_with(shared, ticket, |_| {});
}

/// [`cancel`], with `between(attempt)` run between each attempt's read and its compare-and-swap,
/// where a test interleaves the audio thread's advances. If publication wins, its boundary is
/// retained for final take placement; a new ticket is a different identity and this stale
/// cancellation cannot touch it. True when this call cancelled the ticket.
fn cancel_with(shared: &Shared, ticket: Ticket, mut between: impl FnMut(usize)) -> bool {
    if ticket.engine != shared.engine {
        return false;
    }
    let mut current = shared.state.load(Ordering::Acquire);
    for attempt in 0..CANCEL_ATTEMPTS {
        if current & !FLAGS != ticket.sequence || rank(current & FLAGS).is_none() {
            return false;
        }
        between(attempt);
        match shared.state.compare_exchange(current, ticket.sequence | CANCELLED, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return true,
            // Lost to a stage advance (or a terminal stage, or a rearm): look again.
            Err(seen) => current = seen,
        }
    }
    false
}

impl Ticket {
    /// The ticket's sequence: unique per prepared recording within this runtime, so the identity
    /// of the latch it reaches (a take's descriptor names it, ADR 0073 amendment part 2.2).
    pub fn sequence(self) -> u64 {
        self.sequence
    }
}

impl Reader {
    pub fn ticket(&self) -> Ticket {
        self.ticket
    }
    /// The transport history published with this ticket's latch for its press lead; None before
    /// the latch, for a ticket without a press, or once superseded. Main (it allocates).
    pub fn press_history(&self) -> Option<LeadHistory> {
        let before = self.shared.state.load(Ordering::Acquire);
        if before != self.ticket.sequence | STARTED || self.shared.press_ns.load(Ordering::Relaxed) == NO_FRAME {
            return None;
        }
        let n = usize::try_from(self.shared.lead_len.load(Ordering::Relaxed)).unwrap_or(0).min(LEAD_SEGMENTS);
        let word = |i: usize| self.shared.lead_slots.get(i).map_or(0, |w| w.load(Ordering::Relaxed));
        let segments = (0..n)
            .map(|k| {
                let at = k * LEAD_WORDS;
                crate::timeline_map::press::LeadSegment {
                    first_output: word(at),
                    end_output: word(at + 1),
                    session: Position { sample: word(at + 2) as i64, fraction: word(at + 3), denominator: word(at + 4) },
                    rate_num: word(at + 5),
                    rate_den: word(at + 6),
                    playing: word(at + 7) != 0,
                }
            })
            .collect();
        let overflowed = self.shared.lead_overflowed.load(Ordering::Relaxed);
        let press_output = Some(self.shared.lead_press_output.load(Ordering::Relaxed)).filter(|f| *f != NO_FRAME);
        (self.shared.state.load(Ordering::Acquire) == before).then_some(LeadHistory { segments, overflowed, press_output })
    }

    /// Main: this ticket's press lead could be placed only approximately (ADR 0073 rule 3.13).
    pub fn mark_press_approximate(&self) {
        self.mark_approximate();
    }

    /// Tests: as the audio thread's replay ring marks an eviction of the press's MIDI
    /// ([`Publisher::mark_press_lost`]), for a host test that cannot service a thousand live events.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn mark_press_lost_for_test(&self) {
        if self.shared.state.load(Ordering::Acquire) & !FLAGS == self.ticket.sequence {
            self.shared.press_lost.fetch_max(self.ticket.sequence, Ordering::AcqRel);
        }
    }

    /// The audio thread may have lost MIDI events of this ticket's press: a mark of this ticket, never
    /// another's (T2 (a)).
    pub fn press_lost(&self) -> bool {
        self.shared.state.load(Ordering::Acquire) & !FLAGS == self.ticket.sequence
            && self.shared.press_lost.load(Ordering::Acquire) == self.ticket.sequence
    }

    /// An interrupted audio thread may have lost or misattributed this ticket's press MIDI or
    /// controller state (option B: K1, K2): a mark of this ticket, never another's.
    pub fn press_interrupted(&self) -> bool {
        self.shared.state.load(Ordering::Acquire) & !FLAGS == self.ticket.sequence
            && self.shared.press_interrupted.load(Ordering::Acquire) == self.ticket.sequence
    }

    /// Tests: as the audio thread's keyed checks mark an interruption
    /// ([`Publisher::mark_press_interrupted`]), for a host test that cannot stall a callback.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn mark_press_interrupted_for_test(&self) {
        if self.shared.state.load(Ordering::Acquire) & !FLAGS == self.ticket.sequence {
            self.shared.press_interrupted.fetch_max(self.ticket.sequence, Ordering::AcqRel);
        }
    }

    /// This ticket's press, when it was prepared with one; None once a later ticket superseded it.
    pub fn press(&self) -> Option<Press> {
        if self.shared.state.load(Ordering::Acquire) & !FLAGS != self.ticket.sequence {
            return None;
        }
        let host_ns = self.shared.press_ns.load(Ordering::Relaxed);
        let generation = self.shared.press_generation.load(Ordering::Relaxed);
        let frame = self.shared.press_frame.load(Ordering::Relaxed);
        // The field loads are ordered before the state recheck (review N2), as in `pending_press`:
        // without it a weakly ordered CPU can pair this ticket's state with the next ticket's
        // press. The test-only mutation `--cfg transit_history_mutation="reader_press_fence"`
        // removes it (never in a product build); only an arm64 run of
        // `a_readers_press_is_never_paired_with_another_tickets_press` can catch that.
        #[cfg(not(transit_history_mutation = "reader_press_fence"))]
        std::sync::atomic::fence(Ordering::Acquire);
        let fallback = (frame != NO_FRAME).then_some(PressFallback { generation, frame });
        let current = host_ns != NO_FRAME && self.shared.state.load(Ordering::Acquire) & !FLAGS == self.ticket.sequence;
        #[cfg(test)]
        if host_ns != NO_FRAME && !current {
            RECHECK_MISSES.with(|c| c.set(c.get() + 1));
        }
        current.then_some(Press { host_ns, fallback })
    }
    pub fn cancel(&self) {
        cancel(&self.shared, self.ticket);
    }
    /// Did the musician cancel this ticket's count-in ([`Control::cancel_count_in_by_user`])? False
    /// for a superseded ticket: which it was is no longer known, and audio is then kept rather than
    /// dropped.
    pub fn count_in_cancelled_by_user(&self) -> bool {
        self.shared.state.load(Ordering::Acquire) == self.ticket.sequence | CANCELLED_COUNT_IN
    }

    /// Was this ticket's Record refused ([`Control::refuse`])? False for a superseded ticket.
    pub fn start_refused(&self) -> bool {
        self.shared.state.load(Ordering::Acquire) == self.ticket.sequence | REFUSED
    }

    /// Mark the pass as carrying audio input takes. Main only, before the start is applied.
    pub(crate) fn mark_audio(&self) {
        self.shared.audio.store(true, Ordering::Relaxed);
    }

    /// Record that this started pass is placed by the degraded policy. A no-op once rearmed.
    pub(crate) fn mark_approximate(&self) {
        if self.shared.state.load(Ordering::Acquire) == self.ticket.sequence | STARTED {
            self.shared.approximate.store(true, Ordering::Release);
        }
    }

    /// The degraded-placement data of a started pass, validated against a concurrent rearm.
    pub fn fallback(&self) -> Option<Fallback> {
        let before = self.shared.state.load(Ordering::Acquire);
        if before != self.ticket.sequence | STARTED {
            return None;
        }
        let frame = self.shared.fallback_frame.load(Ordering::Acquire);
        let approximate = self.shared.approximate.load(Ordering::Acquire);
        (self.shared.state.load(Ordering::Acquire) == before).then_some(Fallback { input_frame: (frame != NO_FRAME).then_some(frame), approximate })
    }

    /// The heard delay at this ticket's latch ([`HeardDelay`]), once the audio thread published it
    /// (after the block presenting the latch frame was rendered); None before then, for another
    /// ticket, or once superseded. Validated against a concurrent rearm.
    pub fn heard_delay(&self) -> Option<HeardDelay> {
        let before = self.shared.state.load(Ordering::Acquire);
        if before != self.ticket.sequence | STARTED || self.shared.heard_ticket.load(Ordering::Acquire) != self.ticket.sequence {
            return None;
        }
        let latency = self.shared.heard_latency.load(Ordering::Relaxed);
        let bound = self.shared.heard_bound.load(Ordering::Relaxed);
        let flags = self.shared.heard_flags.load(Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Acquire);
        let current = self.shared.state.load(Ordering::Acquire) == before && self.shared.heard_ticket.load(Ordering::Relaxed) == self.ticket.sequence;
        current.then_some(HeardDelay { latency, approximate: flags & 1 != 0, bound, unknown: flags & 2 != 0 })
    }

    /// The input frame the strip read while rendering the latch's output frame, published with
    /// the latch ([`Publisher::start_placed_reading`]), validated against a concurrent rearm; None
    /// when it was not known then.
    pub fn strip_frame(&self) -> Option<u64> {
        let before = self.shared.state.load(Ordering::Acquire);
        if before != self.ticket.sequence | STARTED {
            return None;
        }
        let frame = self.shared.read_frame.load(Ordering::Acquire);
        (self.shared.state.load(Ordering::Acquire) == before && frame != NO_FRAME).then_some(frame)
    }

    /// The first frame of the ordinal's originating input block, as the latch recorded it beside
    /// the input frame of a started pass (none: no input frame, or no input position published at
    /// the latch), validated against a concurrent rearm.
    pub fn duplex_origin(&self) -> Option<u64> {
        let before = self.shared.state.load(Ordering::Acquire);
        if before != self.ticket.sequence | STARTED {
            return None;
        }
        let origin = self.shared.origin_frame.load(Ordering::Acquire);
        (self.shared.state.load(Ordering::Acquire) == before && origin != NO_FRAME).then_some(origin)
    }

    /// At most two state reads. An intervening rearm discards the payload.
    /// Payload words use Release/Acquire: seeing a word from the next publisher
    /// establishes happens-before from its pending-state check to our validation.
    /// The validation therefore cannot accept the old state with newer words.
    pub fn status(&self) -> Status {
        let before = self.shared.state.load(Ordering::Acquire);
        if before & !FLAGS != self.ticket.sequence {
            // A later ticket superseded this one.
            return Status::Cancelled;
        }
        match before & FLAGS {
            PENDING => return Status::Pending,
            COUNTING_IN => return Status::CountingIn,
            WAITING => return Status::Waiting,
            STARTED => {}
            FAILED => {
                let failure = StartFailure::from_code(self.shared.failure.load(Ordering::Acquire));
                return match failure {
                    Some(failure) if self.shared.state.load(Ordering::Acquire) == before => Status::Failed(failure),
                    _ => Status::Cancelled,
                };
            }
            _ => return Status::Cancelled,
        }
        let point = Point {
            host_ns: self.shared.host_ns.load(Ordering::Acquire),
            output_frame: self.shared.output_frame.load(Ordering::Acquire),
            position: Position {
                sample: self.shared.sample.load(Ordering::Acquire),
                fraction: self.shared.fraction.load(Ordering::Acquire),
                denominator: self.shared.denominator.load(Ordering::Acquire),
            },
        };
        if self.shared.state.load(Ordering::Acquire) == before { Status::Started(point) } else { Status::Cancelled }
    }
}

/// Why the audio of a recording stopped before its start was applied is kept not placed: the start
/// waited for the device clock, or the output took it up in none of its callbacks.
pub const STOPPED_WAITING: &str = "recording stopped before the audio output had started it";

/// Why the audio captured by then is kept not placed when Record was refused: the start never reached
/// the audio output, or could not be prepared.
pub const START_REFUSED: &str = "the recording start was refused";

/// Why a take is kept not placed when Stop gave up waiting for the input clock's worker.
pub const UNANSWERED: &str = "the audio input's clock did not answer before Stop";

/// Why the audio of a take whose own file could not be written is kept in the file beside it.
pub const TAKE_FAILED: &str = "the take file could not be written";

/// What kind of reason `reason` is, for the kept file's record.
pub(crate) fn kept_for(reason: &str) -> transit_model::KeptFor {
    use transit_model::KeptFor;
    match reason {
        START_REFUSED => KeptFor::StartRefused,
        STOPPED_WAITING => KeptFor::StoppedWaiting,
        TAKE_FAILED => KeptFor::DiskError,
        _ => KeptFor::StartFailed,
    }
}

/// The take writer's refusal of a start before the first retained input frame.
pub const OUTSIDE_HISTORY: &str = "recording start fell outside retained input history";

/// Where a start lies in the audio held ([`History::reach`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reach {
    /// At or after the oldest frame held.
    Held,
    /// Just before the first frame captured after arm: the take begins at that frame.
    Moved,
    /// Before everything held: it cannot be placed on this audio.
    Outside,
}

/// Writer-only bounded pre-start history. Device ordinals, never callback counts,
/// decide which samples precede the applied output boundary.
pub(super) struct History {
    data: std::collections::VecDeque<f32>,
    channels: usize,
    capacity: usize,
    first: Option<u64>,
    next: Option<u64>,
    start: Option<u64>,
    /// The first frame captured after arm; unlike `first`, eviction never advances it.
    arm_first: Option<u64>,
    /// The input's longest block, in frames (#587): a start that maps before the first frame
    /// captured after arm by at most this, and at most `max_early`, starts the take there. At most,
    /// not less than: a duplex start placed by the preceding input ordinal lies up to one whole
    /// block early by design ([`Publisher::duplex_input_frame`], #846).
    early: u64,
    /// The cap on that tolerance (100 ms in a recorder; 0, no move, until set).
    max_early: u64,
    /// The start was moved to the first retained frame: the take is approximate.
    moved: Option<u64>,
}

impl History {
    pub(super) fn new(channels: usize, frames: usize) -> Self {
        let channels = channels.max(1);
        let capacity = frames.saturating_mul(channels).min(1 << 25) / channels * channels;
        Self {
            data: std::collections::VecDeque::with_capacity(capacity),
            channels,
            capacity,
            first: None,
            next: None,
            start: None,
            arm_first: None,
            early: 0,
            max_early: 0,
            moved: None,
        }
    }

    /// The take writer's pre-start buffer for an input at `rate` with `channels` channels: exactly
    /// the span the input's history holds ([`super::history::frames_for`], one definition for
    /// both). The press lead relies on it (`press::Lead::begin`): once this buffer has let go of
    /// frames after the arm, the history holds nothing before the arm either, so nothing it still
    /// holds is discarded.
    pub(super) fn for_input(rate: u32, channels: usize) -> Self {
        Self::new(channels, super::history::frames_for(rate, channels))
    }

    /// Frames it holds at most.
    #[cfg(test)]
    pub(super) fn capacity_frames(&self) -> u64 {
        (self.capacity / self.channels) as u64
    }

    pub(super) fn set_start(&mut self, frame: u64) {
        self.start = Some(frame);
    }

    /// Cap the tolerance of [`History::set_block`] at `frames`.
    pub(super) fn with_early_cap(mut self, frames: u64) -> Self {
        self.max_early = frames;
        self
    }

    /// The input's block length in frames, for a start just before the first frame after arm.
    pub(super) fn set_block(&mut self, frames: u64) {
        self.early = frames;
    }

    /// The earliest input frame this buffer still holds, before a start is set (None before it
    /// holds any): what a late latch can still start from.
    pub(super) fn oldest(&self) -> Option<u64> {
        self.first
    }

    /// Was the start moved to the first retained frame (see [`History::set_block`])?
    pub(super) fn moved(&self) -> bool {
        self.moved.is_some()
    }

    /// By how many frames: that much of the take's beginning was never captured.
    pub(super) fn moved_by(&self) -> u64 {
        self.moved.unwrap_or_default()
    }

    /// The frames held for a start not placed yet, interleaved, oldest first: what a refused
    /// start captured (the most recent of it, up to the history's capacity).
    pub(super) fn retained(&mut self) -> &[f32] {
        self.data.make_contiguous()
    }

    pub(super) fn channels(&self) -> usize {
        self.channels
    }

    /// The samples [`History::push`] of `data` would let go of, oldest first: none once a start is
    /// set. The writer keeps them elsewhere while the start is undecided (#846).
    pub(super) fn evicting(&self, data: &[f32]) -> Vec<f32> {
        if self.start.is_some() {
            return Vec::new();
        }
        let keep = data.len().min(self.capacity);
        let evict = self.data.len().saturating_add(keep).saturating_sub(self.capacity);
        self.data.iter().take(evict).chain(data.iter().take(data.len() - keep)).copied().collect()
    }

    /// The samples [`History::push`] of `data` at input frame `first` would drop because they lie
    /// before the start, oldest first: none for a start before everything held, and none once the
    /// take has begun.
    pub(super) fn before_start(&self, first: u64, data: &[f32]) -> Vec<f32> {
        let before = self.start.map_or(0, |start| start.saturating_sub(self.first.unwrap_or(first)));
        let samples = usize::try_from(before).unwrap_or(usize::MAX).saturating_mul(self.channels);
        self.data.iter().chain(data).take(samples).copied().collect()
    }

    /// Where a start at input frame `start` lies in audio held from `oldest` on. Only before the
    /// first frame captured after arm (`arm`, until this buffer received one) is it moved, never
    /// before frames that were let go of: moving the start there would drop captured audio.
    pub(super) fn reach(&self, start: u64, oldest: u64, arm: u64) -> Reach {
        if start >= oldest {
            Reach::Held
        } else if self.arm_first.unwrap_or(arm) == oldest && oldest - start <= self.early.min(self.max_early) {
            Reach::Moved
        } else {
            Reach::Outside
        }
    }

    /// The take writer wrote every frame before `next` itself: everything held is dropped and every
    /// contiguous frame from `next` on belongs to the take.
    pub(super) fn resume_at(&mut self, next: u64) {
        self.data.clear();
        (self.first, self.next, self.start) = (Some(next), Some(next), Some(next));
    }

    /// How many frames captured after arm this buffer let go of.
    pub(super) fn let_go(&self) -> u64 {
        self.first.zip(self.arm_first).map_or(0, |(first, arm)| first.saturating_sub(arm))
    }

    pub(super) fn push(&mut self, first: u64, data: &[f32], mut write: impl FnMut(&[f32])) -> Result<(), &'static str> {
        if !data.len().is_multiple_of(self.channels) || self.next.is_some_and(|next| next != first) {
            return Err("recording input frames are discontinuous");
        }
        let frames = (data.len() / self.channels) as u64;
        self.next = Some(first.checked_add(frames).ok_or("recording input position exhausted")?);
        if self.first.is_none() {
            self.first = Some(first);
        }
        if self.arm_first.is_none() {
            self.arm_first = Some(first);
        }
        if let Some(mut start) = self.start {
            let oldest = self.first.unwrap_or(first);
            if self.reach(start, oldest, oldest) == Reach::Moved {
                // Writer thread, once per take (#587): the input captured those frames before arm,
                // so the history never received them; the take starts at the first frame after arm,
                // approximately.
                log::warn!(
                    "recording start at input frame {start} is {} frames before the first retained frame {oldest}; the take starts there and is approximate",
                    oldest - start
                );
                self.moved = Some(oldest - start);
                start = oldest;
            }
            if start < oldest {
                // Writer thread, once per failed take. The figures tell a clock disagreement (the
                // start mapped before the first frame captured after arm) from a late writer (#429).
                log::warn!("recording start at input frame {start} is {} frames before the first retained frame {oldest}", oldest - start);
                return Err(OUTSIDE_HISTORY);
            }
            let skip = usize::try_from(start.saturating_sub(oldest)).unwrap_or(usize::MAX).saturating_mul(self.channels).min(self.data.len());
            self.data.drain(..skip);
            if !self.data.is_empty() {
                write(self.data.make_contiguous());
                self.data.clear();
            }
            let skip = usize::try_from(start.saturating_sub(first)).unwrap_or(usize::MAX).saturating_mul(self.channels).min(data.len());
            write(data.get(skip..).unwrap_or_default());
            // Once the boundary is crossed, all later contiguous frames belong.
            self.start = Some(start.max(self.next.unwrap_or(first)));
            self.first = self.next;
            return Ok(());
        }
        let keep = data.len().min(self.capacity);
        let evict = self.data.len().saturating_add(keep).saturating_sub(self.capacity);
        self.data.drain(..evict);
        self.data.extend(data.get(data.len().saturating_sub(keep)..).unwrap_or_default());
        self.first = self.next.and_then(|next| next.checked_sub((self.data.len() / self.channels) as u64));
        Ok(())
    }

    /// After [`History::push`] refused `data` with [`OUTSIDE_HISTORY`] (#846): the start cannot be
    /// placed on the audio, so the take keeps all of it, not placed. Every retained frame, then
    /// `data`, is written, and every later contiguous frame belongs to the take.
    pub(super) fn keep_unplaced(&mut self, data: &[f32], mut write: impl FnMut(&[f32])) {
        if !self.data.is_empty() {
            write(self.data.make_contiguous());
            self.data.clear();
        }
        write(data);
        self.start = self.next;
        self.first = self.next;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;
    use transit_rt::testing::measure;

    fn point(n: u64) -> Point {
        Point { host_ns: n * 1000, output_frame: n, position: Position { sample: -(n as i64), fraction: n, denominator: n + 1 } }
    }

    #[test]
    fn input_before_or_after_the_output_boundary_produces_the_same_take_prefix() {
        for partition in [vec![12], vec![4, 4, 4], vec![1, 2, 5, 1, 3]] {
            for published_after in 0..=partition.len() {
                let mut history = History::new(2, 24);
                let mut got = Vec::new();
                let input: Vec<f32> = (0..12).flat_map(|frame| [frame as f32, -(frame as f32)]).collect();
                let mut offset = 0;
                for (index, &frames) in partition.iter().enumerate() {
                    if index == published_after {
                        history.set_start(104);
                    }
                    history.push(100 + offset as u64, &input[offset * 2..(offset + frames) * 2], |data| got.extend_from_slice(data)).unwrap();
                    offset += frames;
                }
                if published_after == partition.len() {
                    history.set_start(104);
                }
                history.push(112, &[], |data| got.extend_from_slice(data)).unwrap();
                assert_eq!(got, input[8..], "partition {partition:?}, publication {published_after}");
            }
        }
    }

    #[test]
    fn long_preparation_is_bounded_and_missing_start_history_is_explicit() {
        let mut history = History::new(1, 4);
        for frame in 0..10_000 {
            history.push(frame, &[frame as f32], |_| panic!("pending take wrote audio")).unwrap();
            assert!(history.data.len() <= 4);
        }
        history.set_start(9_997);
        let mut got = Vec::new();
        history.push(10_000, &[10_000.0], |data| got.extend_from_slice(data)).unwrap();
        assert_eq!(got, [9_997.0, 9_998.0, 9_999.0, 10_000.0]);

        let mut missing = History::new(1, 4);
        missing.push(100, &[0.0; 8], |_| panic!("pending take wrote audio")).unwrap();
        missing.set_start(102);
        assert!(missing.push(108, &[], |_| panic!("shifted take was written")).is_err());
    }

    #[test]
    fn only_the_applied_ticket_starts_and_callback_access_has_no_heap_operations() {
        let (mut control, mut audio) = pair(EngineEpoch(1));
        let first = control.prepare().unwrap();
        assert_eq!(first.status(), Status::Pending);
        control.cancel();
        let second = control.prepare().unwrap();
        let ((old, new, status), heap) = measure(|| {
            let old = audio.start(first.ticket(), point(1));
            let new = audio.start(second.ticket(), point(2));
            (old, new, second.status())
        });
        assert!(heap.is_zero(), "{heap:?}");
        assert!(!old);
        assert!(new);
        assert_eq!(status, Status::Started(point(2)));
        assert_eq!(first.status(), Status::Cancelled);
        first.cancel();
        assert_eq!(second.status(), Status::Started(point(2)));
        audio.cancel(second.ticket());
        assert_eq!(second.status(), Status::Started(point(2)), "Stop must retain the applied boundary for final placement");
        assert!(!audio.start(second.ticket(), point(3)));
    }

    #[test]
    fn concurrent_rearm_never_exposes_a_torn_or_different_takes_boundary() {
        let (mut control, mut audio) = pair(EngineEpoch(1));
        let (send, receive) = std::sync::mpsc::sync_channel::<(Reader, u64)>(1);
        let worker = std::thread::spawn(move || {
            while let Ok((reader, n)) = receive.recv() {
                audio.start(reader.ticket(), point(n));
                if let Status::Started(p) = reader.status() {
                    assert_eq!(p, point(n));
                }
            }
        });
        for n in 0..10_000 {
            let reader = control.prepare().unwrap();
            send.send((reader.clone(), n)).unwrap();
            if let Status::Started(p) = reader.status() {
                assert_eq!(p, point(n));
            }
            control.cancel();
            match reader.status() {
                Status::Started(p) => assert_eq!(p, point(n)),
                Status::Cancelled => {}
                Status::Pending | Status::CountingIn | Status::Waiting => panic!("cancelled start is still pending"),
                Status::Failed(failure) => panic!("nothing refused this start: {failure:?}"),
            }
        }
        drop(send);
        worker.join().unwrap();
    }

    #[test]
    fn the_latch_records_the_ordinals_originating_block_beside_its_input_frame() {
        let (mut control, mut audio) = pair(EngineEpoch(1));
        let progress = control.input_progress();
        // No input position published yet: an input frame has no origin.
        let first = control.prepare().unwrap();
        assert!(audio.start_placed(first.ticket(), point(1), Some(700), true));
        assert_eq!(first.duplex_origin(), None);
        // The input's newest block is [4096, 4352): the render reads that block's first frame.
        let second = control.prepare().unwrap();
        assert_eq!(second.duplex_origin(), None, "a rearm clears the origin");
        progress.publish(4_352, 256);
        let (placed, heap) = measure(|| audio.start_placed(second.ticket(), point(2), Some(4_352 + 64), true));
        assert!(placed);
        assert!(heap.is_zero(), "{heap:?}");
        assert_eq!(second.duplex_origin(), Some(4_096));
        assert_eq!(second.fallback().and_then(|f| f.input_frame), Some(4_416));
        // A later input block does not move the recorded origin.
        progress.publish(4_608, 256);
        assert_eq!(second.duplex_origin(), Some(4_096));
        // Without an input frame (a MIDI-only pass, or a map placed it) there is none.
        let third = control.prepare().unwrap();
        assert!(audio.start_placed(third.ticket(), point(3), None, false));
        assert_eq!(third.duplex_origin(), None);
        assert_eq!(second.duplex_origin(), None, "a superseded ticket reads none");
    }

    #[test]
    fn a_foreign_runtime_cannot_start_or_cancel_the_same_numbered_take() {
        let (mut first, _) = pair(EngineEpoch(1));
        let (mut second, mut audio) = pair(EngineEpoch(2));
        let a = first.prepare().unwrap();
        let b = second.prepare().unwrap();
        assert!(!audio.start(a.ticket(), point(1)));
        audio.cancel(a.ticket());
        assert_eq!(b.status(), Status::Pending);
        assert!(audio.start(b.ticket(), point(2)));
    }

    #[test]
    fn identities_exhaust_without_aliasing_a_previous_recording() {
        let (mut control, mut audio) = pair(EngineEpoch(1));
        // Sequences step by 8 (three flag bits): the last one issued is `u64::MAX - 7`.
        control.next = u64::MAX - 15;
        let last = control.prepare().unwrap();
        assert!(control.prepare().is_none());
        assert!(audio.start(last.ticket(), point(1)));
        assert_eq!(last.status(), Status::Started(point(1)));
    }
}
