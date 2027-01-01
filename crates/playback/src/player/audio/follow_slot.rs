//! What the clock follow on the audio callback reads: the followed source's snapshot and the
//! single lock-free slot that carries it from the ingress worker (see `follow.rs`).

use super::*;
use std::sync::atomic::AtomicU64;
use transit_realtime_publish::{Observation, Snapshot, Writer};

/// CLOCK: what the master's pulses say about time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClockDomain {
    /// Running Clocks counted since the origin (the first Clock after the origin is tick 0), while
    /// the master runs.
    pub ticks: Option<u64>,
    /// The host time (the callback's timebase: the runtime's host origin) of the newest running
    /// Clock, the one at tick `ticks - 1`.
    pub newest_ns: Option<u64>,
    /// Nanoseconds per tick: the estimate, else the held period.
    pub period_ns: Option<f64>,
}

/// TRANSPORT: the master's transport as observed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MasterTransport {
    #[default]
    Stopped,
    /// A Start (or Continue) waits for its first Clock.
    Pending,
    Running,
}

/// MASTER POSITION: the instruction the master gave about position, as counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MasterPosition {
    /// The origin tick of the running count (0 for a Start).
    pub origin: Option<u64>,
    /// The `seq` of the Start that set the origin (none: no Start did).
    pub start_seq: Option<u64>,
    /// The `seq` of the Continue that set the origin (none: no Continue did).
    pub continue_seq: Option<u64>,
    /// The running anchor's identity: one per running count (a Start or a Continue begins one; a
    /// running Song Position continues it, Pattern mode).
    pub anchor: Option<u64>,
    /// The newest Song Position received on this opening: its `seq` and its address (Clock ticks
    /// from the master's song zero). Carried, never applied in Pattern mode (ruling (i)).
    pub song_position: Option<(u64, u64)>,
    /// The arrival (host time) of the running count's first Clock, as observed where the Clocks
    /// are received: where the master's start is for a take (S7 B3). Published with the count in
    /// one snapshot; none without a running count, so a new Start has none until its own first
    /// Clock.
    pub first_clock_ns: Option<u64>,
}

/// The master's running count as the callback follows it in Pattern mode (the follower's, from
/// the received unit): its identity (the anchor of the Start or Continue that began it), its
/// origin tick and that instruction's `seq`, and the Clocks it counted before the current
/// reference's origin. A running Song Position replaces the unit's reference (the master's
/// position) but not this count: transit's arrangement position is transit's (the coordinator's
/// ruling (i): in Pattern mode a Song Position neither relocates nor stops transit), so the count
/// runs on across it, continuous to the Clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Run {
    pub anchor: u64,
    pub origin: u64,
    pub start_seq: Option<u64>,
    pub continue_seq: Option<u64>,
    /// Clocks of this count before the current reference's origin (0 until a running Song
    /// Position).
    pub offset: u64,
    /// The arrival (host time) of this count's first Clock, as the follower received it.
    pub first_clock_ns: u64,
}

/// One publication of the followed source to the callback.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FollowSnapshot {
    /// The source generation it belongs to.
    pub generation: u64,
    pub clock: ClockDomain,
    pub transport: MasterTransport,
    pub master: MasterPosition,
}

impl FollowSnapshot {
    /// The callback's view of the follower's published state: the three domains as the display's
    /// readout has them, with the newest pulse's host time taken from the unit's renderer read
    /// (`phase`, the newest stamped RUNNING Clock of the current reference) rather than
    /// `state.clock.newest_ns`, which also counts Clocks received while the master is stopped.
    /// With `run`, the master position and the count are the running count's (Pattern mode: a
    /// running Song Position does not begin a new one); `song_position` is the newest received.
    #[must_use]
    pub fn of(
        state: &crate::player::follow::publish::FollowState,
        phase: Option<crate::player::follow::received::Phase>,
        run: Option<Run>,
        song_position: Option<(u64, u64)>,
    ) -> Self {
        use crate::player::follow::received::Observed;
        let m = &state.master_position;
        let master = match run {
            Some(r) => MasterPosition {
                origin: Some(r.origin),
                start_seq: r.start_seq,
                continue_seq: r.continue_seq,
                anchor: Some(r.anchor),
                song_position,
                first_clock_ns: Some(r.first_clock_ns),
            },
            None => MasterPosition {
                origin: m.origin.map(|o| o.tick),
                start_seq: m.start_seq,
                continue_seq: m.continue_seq,
                anchor: m.anchor,
                song_position,
                first_clock_ns: None,
            },
        };
        let offset = run.map_or(0, |r| r.offset);
        Self {
            generation: state.generation,
            clock: ClockDomain {
                ticks: state.clock.ticks.map(|t| t.saturating_add(offset)),
                newest_ns: phase.map(|p| p.stamp_ns),
                period_ns: state.clock.period_ns,
            },
            transport: match state.transport {
                Observed::Running => MasterTransport::Running,
                Observed::StartPending | Observed::ContinuePending => MasterTransport::Pending,
                Observed::Stopped => MasterTransport::Stopped,
            },
            master,
        }
    }

    /// The musical target at host time `t` in ticks since the origin: the newest tick plus the
    /// time since its pulse over the period. `None` without a running count, a stamp or a period.
    #[must_use]
    pub fn target(&self, t: u64) -> Option<f64> {
        let ticks = self.clock.ticks.filter(|n| *n > 0)?;
        let (stamp, period) = (self.clock.newest_ns?, self.clock.period_ns.filter(|p| p.is_finite() && *p > 0.0)?);
        let since = if t >= stamp { (t - stamp) as f64 } else { -((stamp - t) as f64) };
        Some((ticks - 1) as f64 + since / period)
    }
}

#[cfg(test)]
#[path = "follow_slot_bench.rs"]
mod bench;

const WORDS: usize = 12;
/// The single attempts one read makes, the library's own limit for a control thread. It advises one or
/// two on a callback, but a missed first look at a source can cost its Start (`Follow::adopt`), so
/// the callback keeps the budget it always had.
const TRIES: usize = 16;

fn encode(s: &FollowSnapshot) -> [u64; WORDS] {
    let (c, m) = (&s.clock, &s.master);
    let transport = match s.transport {
        MasterTransport::Stopped => 0,
        MasterTransport::Pending => 1,
        MasterTransport::Running => 2,
    };
    let flags = transport
        | u64::from(c.ticks.is_some()) << 2
        | u64::from(c.newest_ns.is_some()) << 3
        | u64::from(c.period_ns.is_some()) << 4
        | u64::from(m.origin.is_some()) << 5
        | u64::from(m.start_seq.is_some()) << 6
        | u64::from(m.anchor.is_some()) << 7
        | u64::from(m.continue_seq.is_some()) << 8
        | u64::from(m.song_position.is_some()) << 9
        | u64::from(m.first_clock_ns.is_some()) << 10;
    [
        flags,
        s.generation,
        c.ticks.unwrap_or(0),
        c.newest_ns.unwrap_or(0),
        c.period_ns.unwrap_or(0.0).to_bits(),
        m.origin.unwrap_or(0),
        m.start_seq.unwrap_or(0),
        m.anchor.unwrap_or(0),
        m.continue_seq.unwrap_or(0),
        m.song_position.map_or(0, |p| p.0),
        m.song_position.map_or(0, |p| p.1),
        m.first_clock_ns.unwrap_or(0),
    ]
}

fn decode(w: &[u64; WORDS]) -> FollowSnapshot {
    let flags = w[0];
    let bit = |n: u32| flags >> n & 1 == 1;
    let transport = match flags & 3 {
        1 => MasterTransport::Pending,
        2 => MasterTransport::Running,
        _ => MasterTransport::Stopped,
    };
    FollowSnapshot {
        generation: w[1],
        clock: ClockDomain { ticks: bit(2).then_some(w[2]), newest_ns: bit(3).then_some(w[3]), period_ns: bit(4).then(|| f64::from_bits(w[4])) },
        transport,
        master: MasterPosition {
            origin: bit(5).then_some(w[5]),
            start_seq: bit(6).then_some(w[6]),
            continue_seq: bit(8).then_some(w[8]),
            anchor: bit(7).then_some(w[7]),
            song_position: bit(9).then_some((w[9], w[10])),
            first_clock_ns: bit(10).then_some(w[11]),
        },
    }
}

/// The single slot the callback reads the followed source from: one writer ([`FollowWriter`], the
/// ingress worker's), read by the callback and by control's log. The library's bounded publication:
/// a whole snapshot, no source, or a publication that overlaps the attempt. The reader makes a
/// bounded number of attempts and otherwise keeps what it has. The callback writes back a few
/// diagnostics for the rig's log ([`Rendered`]), relaxed stores only.
///
/// The audio thread frees none of it: the callback's state, with its handle, is dropped on control
/// once the stream has ended (`transit_rt::handoff::Anchor`).
pub struct FollowSlot {
    published: Arc<Snapshot<WORDS>>,
    rendered: [AtomicU64; RENDERED],
    /// Tests only: where a test makes a publication collide with a read (`follow_slot_gate`).
    #[cfg(all(test, debug_assertions))]
    pub(super) gate: std::sync::OnceLock<super::follow_slot_gate::Gate>,
}

impl Default for FollowSlot {
    fn default() -> Self {
        let published = const {
            match Snapshot::new() {
                Some(empty) => empty,
                None => panic!("the snapshot's words are within the library's limit"),
            }
        };
        Self {
            published: Arc::new(published),
            rendered: Default::default(),
            #[cfg(all(test, debug_assertions))]
            gate: std::sync::OnceLock::new(),
        }
    }
}

#[cfg(all(test, debug_assertions, feature = "publish-test-hooks"))]
impl FollowSlot {
    /// Tests only: a slot whose shipped attempt calls `hook` at the library's stops. Set here because
    /// the library takes it only while nothing else holds the snapshot.
    pub(super) fn calling(hook: fn(transit_realtime_publish::ReadPoint)) -> Option<Self> {
        let mut slot = Self::default();
        Arc::get_mut(&mut slot.published)?.set_observe_hook(Some(hook));
        Some(slot)
    }
}

/// The one writer of a [`FollowSlot`]. The ingress worker owns it and lends it to the follower of the
/// source followed now. Dropping it gives the right back and leaves what was published last.
pub struct FollowWriter {
    published: Writer<WORDS, Arc<Snapshot<WORDS>>>,
    /// Tests only: the slot's gate.
    #[cfg(all(test, debug_assertions))]
    slot: Arc<FollowSlot>,
}

impl FollowWriter {
    /// Publishes `snapshot`. Wait-free, allocation-free.
    pub fn publish(&mut self, snapshot: &FollowSnapshot) {
        self.write(Some(&encode(snapshot)));
    }

    /// No source is followed.
    pub fn clear(&mut self) {
        self.write(None);
    }

    fn write(&mut self, words: Option<&[u64; WORDS]>) {
        #[cfg(all(test, debug_assertions))]
        if let Some(gate) = self.slot.gate.get() {
            gate.publishing();
        }
        // Refused only after 2^63 - 1 publications, and then what was published last stays.
        let _ = match words {
            Some(words) => self.published.publish(words),
            None => self.published.publish_empty(),
        };
    }

    /// Tests only: a publication (`None`: no source) the test can stop inside the library's own.
    #[cfg(all(test, feature = "publish-test-hooks"))]
    pub(super) fn publish_stopping(
        &mut self,
        snapshot: Option<&FollowSnapshot>,
        at: impl FnMut(transit_realtime_publish::WritePoint),
    ) -> Result<u64, transit_realtime_publish::Exhausted> {
        self.published.publish_with(snapshot.map(encode).as_ref(), at)
    }
}

const RENDERED: usize = 12;

/// Why the callback did what it did at its last block while a source was followed (the rig's
/// log reads it: the first thing to look at when playback does not follow).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Why {
    /// No source followed (or never read).
    #[default]
    Off,
    /// Following, not playing: the master is not running from a Start this callback has not
    /// played yet.
    Waiting,
    /// A start is due but no presentation time exists for the block (no device clock map and no
    /// callback-entry time).
    NoPresentation,
    /// A start is due but the snapshot gives no target (no running count, stamp or period).
    NoTarget,
    /// A start is due but the block's presentation is implausibly far from the newest pulse
    /// (over [`PLAUSIBLE_NS`]): two clock domains disagree; nothing starts rather than jump.
    Implausible,
    Started,
    Playing,
    Stopped,
    /// Followed playback stopped because no Clock arrived for a beat (Clock Lost, slice 6).
    ClockLost,
}

impl Why {
    fn code(self) -> u64 {
        self as u64
    }

    fn of(code: u64) -> Self {
        [
            Self::Off,
            Self::Waiting,
            Self::NoPresentation,
            Self::NoTarget,
            Self::Implausible,
            Self::Started,
            Self::Playing,
            Self::Stopped,
            Self::ClockLost,
        ]
        .get(usize::try_from(code).unwrap_or(0))
        .copied()
        .unwrap_or_default()
    }
}

/// Where the block's presentation time came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Presentation {
    #[default]
    None,
    /// The device clock map (the intended source).
    Map,
    /// No valid map: the callback's entry host time plus the frames to the block (no output
    /// latency: the click then lags the master by the device's output latency).
    Entry,
}

/// A start needs the block's presentation within this of the newest pulse's stamp (one second).
pub const PLAUSIBLE_NS: u64 = 1_000_000_000;

/// What the callback last did while following, for the rig's log line.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rendered {
    /// Transit's arrangement position (Clock ticks from the session's top) at the last block.
    pub q: f64,
    /// The segment rate, Clock ticks per render frame.
    pub v_seg: f64,
    /// The phase error (ticks) at the last adoption.
    pub error: f64,
    pub starts: u64,
    pub stops: u64,
    /// Blocks the callback stepped while following (moves while the callback runs).
    pub blocks: u64,
    /// The source generation of the last snapshot the callback adopted.
    pub generation: u64,
    pub why: Why,
    pub presentation: Presentation,
    /// The last block's presentation time minus the newest pulse's stamp (ns; 0 without both).
    pub since_pulse_ns: i64,
    /// Clock Lost (slice 6): followed playback of this source generation stopped because no Clock
    /// arrived for a beat, and nothing has started it since (the musician is told; see
    /// `Follow::lost`).
    pub clock_lost: Option<u64>,
    /// The block boundaries whose read of the slot was given up, every attempt overlapped by a
    /// publication: the callback went on with the snapshot it had.
    pub missed: u64,
}

impl FollowSlot {
    /// The right to write to this slot, which one holder has at a time: `None` while another one has
    /// it. Taken on control, never on the audio thread.
    pub fn writer(slot: &Arc<Self>) -> Option<FollowWriter> {
        Some(FollowWriter {
            published: Snapshot::writer(Arc::clone(&slot.published))?,
            #[cfg(all(test, debug_assertions))]
            slot: Arc::clone(slot),
        })
    }

    /// The callback's diagnostics (relaxed stores; the audio thread only).
    pub(super) fn render_report(&self, r: &Rendered) {
        let presentation = match r.presentation {
            Presentation::None => 0,
            Presentation::Map => 1,
            Presentation::Entry => 2,
        };
        let words = [
            r.q.to_bits(),
            r.v_seg.to_bits(),
            r.error.to_bits(),
            r.starts,
            r.stops,
            r.blocks,
            r.generation,
            r.why.code(),
            presentation,
            r.since_pulse_ns as u64,
            r.clock_lost.map_or(0, |g| g.wrapping_add(1)),
            r.missed,
        ];
        for (slot, word) in self.rendered.iter().zip(words) {
            slot.store(word, Ordering::Relaxed);
        }
    }

    /// The callback's last diagnostics (may mix two blocks' values; for the log only).
    #[must_use]
    pub fn rendered(&self) -> Rendered {
        let w: [u64; RENDERED] = std::array::from_fn(|i| self.rendered.get(i).map_or(0, |a| a.load(Ordering::Relaxed)));
        let presentation = match w[8] {
            1 => Presentation::Map,
            2 => Presentation::Entry,
            _ => Presentation::None,
        };
        Rendered {
            q: f64::from_bits(w[0]),
            v_seg: f64::from_bits(w[1]),
            error: f64::from_bits(w[2]),
            starts: w[3],
            stops: w[4],
            blocks: w[5],
            generation: w[6],
            why: Why::of(w[7]),
            presentation,
            since_pulse_ns: w[9] as i64,
            clock_lost: w[10].checked_sub(1),
            missed: w[11],
        }
    }

    /// The newest snapshot: `Ok(None)` when no source is followed, `Err(())` when a publication
    /// kept overlapping the read (the caller keeps what it had). Single attempts, not the library's
    /// own repeated read: that one does not pause between them, so its budget is over sooner. It
    /// pauses after an attempt that met a publication under way, and tries again at once after one
    /// overtaken by a whole publication: there is nothing to wait for then. The pause after the last
    /// attempt gains nothing and costs one pause in a read that is given up.
    //
    // Kept out of line for the realtime gate (`cargo xtask follow-read`), which judges the machine code of this one
    // function in the shipped program and needs exactly one copy of it: compiled into a caller, the read could not
    // be told from the code around it. The gate fails when this attribute is gone.
    #[inline(never)]
    pub fn read(&self) -> Result<Option<FollowSnapshot>, ()> {
        Self::read_over(|| self.attempt(), || self.pause())
    }

    /// [`Self::read`] over any single attempt and pause: the crate's one bounded read, with this
    /// slot's budget and answers.
    #[inline]
    fn read_over(attempt: impl FnMut() -> Observation<WORDS>, pause: impl FnMut()) -> Result<Option<FollowSnapshot>, ()> {
        use crate::player::follow::bounded::{self, Outcome};
        bounded::read(TRIES, attempt, pause, |outcome| match outcome {
            Outcome::Value(words) => Ok(Some(decode(words))),
            Outcome::Empty => Ok(None),
            Outcome::GivenUp => Err(()),
        })
    }

    /// Tests only: [`Self::read`] with the attempt the test makes of the library's, where it can stop
    /// inside one, and told of each pause. The loop and the pause are [`Self::read`]'s own.
    #[cfg(all(test, feature = "publish-test-hooks"))]
    pub(super) fn read_stopping(
        &self,
        mut attempt: impl FnMut(&Snapshot<WORDS>) -> Observation<WORDS>,
        mut pausing: impl FnMut(),
    ) -> Result<Option<FollowSnapshot>, ()> {
        let pause = || {
            pausing();
            self.pause();
        };
        Self::read_over(|| attempt(&self.published), pause)
    }

    fn attempt(&self) -> Observation<WORDS> {
        let observe = || self.published.observe();
        #[cfg(all(test, debug_assertions))]
        if let Some(gate) = self.gate.get() {
            return gate.attempt(observe);
        }
        observe()
    }

    fn pause(&self) {
        #[cfg(all(test, debug_assertions))]
        if let Some(gate) = self.gate.get() {
            gate.paused();
        }
        std::hint::spin_loop();
    }
}
