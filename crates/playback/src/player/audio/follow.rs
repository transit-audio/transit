//! Clock follow on the audio callback, slice 1 checkpoint 1b: basic
//! synchronized playback in a thin Pattern form. The master's Start begins playback from the top of
//! the session at that Start's first Clock, on phase; the musical position then advances with the
//! received Clocks, interpolated by the period, at the rate `v_seg = v + clamp(e/W, -1% v, +1% v)`
//! (W = 12 ticks; the 3c controller's law) set at each adopted snapshot and held until the next; the
//! master's Stop stops at once. If Clocks stop arriving, playback runs on at the last rate until a
//! Stop. Continue and Song Position are not handled (no effect on playback).
//!
//! No resampling (ADR 0043:2410-2415): the output runs at unit speed; each block covers the session
//! samples between the saved map's samples of its first and last musical positions, and the mix
//! places click onsets and MIDI clip events by musical position inside it (`MixEngine::follow_span`);
//! audio clips are silent while following (slice 2).
//!
//! The seam: what the callback consumes is one plain [`FollowSnapshot`] in a lock-free single slot
//! ([`FollowSlot`]), with the maintainer's three authority domains (2026-12-16) as separate fields:
//! CLOCK (ticks since the origin, the newest pulse's host time, the period), the master's TRANSPORT,
//! and the MASTER POSITION (the origin and the Start that set it). Transit's own arrangement position
//! is the callback's ([`Arrangement`]) and is never in the snapshot. Whatever feeds the slot calls
//! [`FollowSlot::publish`]: the ingress worker's follower (`ingress/follow_source.rs`), beside the
//! display's readout, from the same state ([`FollowSnapshot::of`]).

use super::follow_played::{Played, Stretch};
use super::pass_boundary::ClosedBy;
use super::*;
use std::sync::atomic::{AtomicU64, fence};

/// The correction's cap: 1% of the rate.
pub(in crate::player) const CAP: f64 = 0.01;
/// `W`: the correction spreads the phase error over twelve ticks (half a beat).
pub(in crate::player) const W_TICKS: f64 = 12.0;
/// Session ticks (960 per quarter) per MIDI Clock tick (24 per quarter).
const SESSION_TICKS_PER_CLOCK: f64 = transit_time::TICKS_PER_QUARTER as f64 / 24.0;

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

const WORDS: usize = 12;
const TRIES: usize = 16;
const PRESENT: u64 = 1 << 63;

fn encode(s: &FollowSnapshot) -> [u64; WORDS] {
    let (c, m) = (&s.clock, &s.master);
    let transport = match s.transport {
        MasterTransport::Stopped => 0,
        MasterTransport::Pending => 1,
        MasterTransport::Running => 2,
    };
    let flags = PRESENT
        | transport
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

fn decode(w: &[u64; WORDS]) -> Option<FollowSnapshot> {
    let flags = w[0];
    if flags & PRESENT == 0 {
        return None;
    }
    let bit = |n: u32| flags >> n & 1 == 1;
    let transport = match flags & 3 {
        1 => MasterTransport::Pending,
        2 => MasterTransport::Running,
        _ => MasterTransport::Stopped,
    };
    Some(FollowSnapshot {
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
    })
}

/// The single slot the callback reads the followed source from: one writer (the ingress worker),
/// one reader (the callback). A sequence lock over atomic words: safe Rust, lock-free, no
/// allocation; the reader tries a bounded number of times and otherwise keeps what it has. The
/// callback writes back a few diagnostics for the rig's log ([`Rendered`]), relaxed stores only.
#[derive(Default)]
pub struct FollowSlot {
    seq: AtomicU64,
    words: [AtomicU64; WORDS],
    rendered: [AtomicU64; RENDERED],
}

const RENDERED: usize = 11;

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
}

impl FollowSlot {
    fn write(&self, words: [u64; WORDS]) {
        let seq = self.seq.load(Ordering::Relaxed);
        self.seq.store(seq.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        for (slot, word) in self.words.iter().zip(words) {
            slot.store(word, Ordering::Relaxed);
        }
        self.seq.store(seq.wrapping_add(2), Ordering::Release);
    }

    /// Publishes `snapshot` (the feed's only call). Wait-free, allocation-free.
    pub fn publish(&self, snapshot: &FollowSnapshot) {
        self.write(encode(snapshot));
    }

    /// No source is followed.
    pub fn clear(&self) {
        self.write([0; WORDS]);
    }

    /// The callback's diagnostics (relaxed stores; the audio thread only).
    fn render_report(&self, r: &Rendered) {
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
        }
    }

    /// The newest snapshot: `Ok(None)` when no source is followed, `Err(())` when a publication
    /// kept overlapping the read (the caller keeps what it had).
    pub fn read(&self) -> Result<Option<FollowSnapshot>, ()> {
        for _ in 0..TRIES {
            let before = self.seq.load(Ordering::Acquire);
            if before % 2 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let words: [u64; WORDS] = std::array::from_fn(|i| self.words.get(i).map_or(0, |w| w.load(Ordering::Relaxed)));
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == before {
                return Ok(decode(&words));
            }
        }
        Err(())
    }
}

/// Transit's own ARRANGEMENT POSITION while following (never the master's).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::player) enum Arrangement {
    /// Not playing by following.
    #[default]
    Idle,
    /// Playing: `q` is the musical position of the next block's first frame, in Clock ticks from
    /// the session's top (the Start's origin is the session's tick 0).
    Playing { q: f64, base: f64 },
}

/// The published playhead while following plays: the current block's first frame as the frames
/// rendered since the start before it (`offset`), its musical position `q` and its rate `v` (ticks
/// per render frame); `from` is the timeline's sample at the start and `next` the frames rendered
/// since the start through the block.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::player) struct Playhead {
    pub(super) from: Samples,
    pub(super) offset: i64,
    pub(super) q: f64,
    pub(super) v: f64,
    pub(super) next: i64,
    /// The block before (its `offset`, `q` and `v`): the frames the render lead has not yet
    /// presented are still the previous block's (across a wrap, its position is not the next one's
    /// extrapolated back).
    prev: Option<(i64, f64, f64)>,
}

/// The cycle while following (slice 3): the wanted cycle's session samples `[start, end)` and their
/// musical addresses in Clock ticks from the top (`qa`, `qb`: the saved map's, ADR 0043 section 4:
/// cycle boundaries are musical addresses).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::player) struct Cycle {
    pub(in crate::player) start: Samples,
    pub(in crate::player) end: Samples,
    pub(in crate::player) qa: f64,
    pub(in crate::player) qb: f64,
}

impl Cycle {
    /// The cycle `range` with its addresses under the saved map (`None`: no cycle or an empty one).
    pub(in crate::player) fn of(range: Option<transit_time::Range>, tempo: &transit_time::TempoMap, sr: transit_time::SampleRate) -> Option<Self> {
        let r = range.filter(|r| r.start < r.end)?;
        let (qa, qb) = (tick_of(tempo, sr, r.start), tick_of(tempo, sr, r.end));
        (qa.is_finite() && qb.is_finite() && qa < qb).then_some(Self { start: r.start, end: r.end, qa, qb })
    }
}

/// The musical position (Clock ticks from the top) of a session sample under the saved map.
fn tick_of(tempo: &transit_time::TempoMap, sr: transit_time::SampleRate, x: Samples) -> f64 {
    tempo.samples_to_ticks_f(x, sr) / SESSION_TICKS_PER_CLOCK
}

/// The saved map's session sample of a musical position `q` (Clock ticks from the top).
pub(super) fn sample_of(tempo: &transit_time::TempoMap, sr: transit_time::SampleRate, q: f64) -> f64 {
    let x = q * SESSION_TICKS_PER_CLOCK;
    let k = x.floor();
    let a = tempo.tick_to_samples_f(k as i64, sr);
    a + (x - k) * (tempo.tick_to_samples_f(k as i64 + 1, sr) - a)
}

/// S7 B2: the stamp of a MIDI event captured while a pass latched at a followed position records
/// and following plays. The event's frame is the output frame a unit-rate clock running from the
/// pass's latch gives the event's FOLLOWED session position: the latch's frame plus (the followed
/// sample its output frame presents minus the latch's sample) at the device rate. Every reader of
/// the frame (the take's offsets, the live draw, the MIDI journal and recovery) measures it from the
/// latch's frame at the device rate, so each reads the followed position; a press lead (captured
/// before the latch) keeps its own frame. Copied before a MIDI service; bounded: three tempo lookups
/// and four searches of [`Played`].
#[derive(Clone, Copy)]
pub(in crate::player) struct FollowStamp {
    latch_frame: u64,
    latch_sample: Samples,
    next_output: u64,
    position: Samples,
    /// Session samples per output frame (the transport's rate).
    rate: f64,
    device_rate: u32,
    /// The delay of what was heard when the pass latched, in session samples: the shift of a track
    /// placed as heard (none: not known yet, or 0).
    delay: Option<Samples>,
}

/// What [`FollowStamp::place`] gives a captured event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::player) struct Placed {
    pub(in crate::player) frame: u64,
    pub(in crate::player) lead: u32,
    pub(in crate::player) tempo_shift: i32,
}

impl FollowStamp {
    /// The unit-rate timeline position of output frame `output`.
    fn unit(&self, output: u64) -> Samples {
        let ahead = (i128::from(output) - i128::from(self.next_output)) as f64 * self.rate;
        self.position.saturating_add(ahead.round() as i64)
    }

    /// The frame a unit-rate clock from the latch gives session sample `sample`.
    fn stamped(&self, sample: f64, sr: transit_time::SampleRate) -> Option<u64> {
        let frame = self.latch_frame as f64 + (sample - self.latch_sample as f64) * f64::from(self.device_rate) / f64::from(sr.hz().max(1));
        (frame.is_finite() && frame >= 0.0).then(|| frame.round() as u64)
    }

    /// The stamps of an event delivered at `output`, `lead` frames after it arrived; `None` when
    /// following does not play (the event keeps its own).
    ///
    /// Every distance before the delivery is counted in the frames that were rendered and only then
    /// read as a position: `lead` and the heard delay are lengths of real time, and while the master
    /// runs at another tempo than the session's a frame is not one session sample.
    ///
    /// - `frame`: the delivery's followed position, mapped as the published playhead is
    ///   ([`Follow::shown_q`], the saved map's sample).
    /// - `lead`: from there back to the followed position of the arrival, `frame - lead`.
    /// - `tempo_shift`: how much further than the delay itself a track placed as heard moves back from
    ///   its arrival, in session samples, so that it lands on the position rendered `delay` before.
    ///
    /// The take's start is the earliest position: an event mapped before the latch is placed at it,
    /// except a press lead (`press`, placed before the latch by design), so nothing captured live sorts
    /// before what was replayed at the latch.
    pub(in crate::player) fn place(
        &self,
        (output, lead, press): (u64, u32, bool),
        follow: &Follow,
        tempo: &transit_time::TempoMap,
        sr: transit_time::SampleRate,
    ) -> Option<Placed> {
        let delivery = self.unit(output);
        let q = follow.playing_q(delivery)?;
        let frame = self.stamped(sample_of(tempo, sr, q.max(0.0)), sr)?;
        let frame = if press { frame } else { frame.max(self.latch_frame) };
        let mut arrival = self.unit(output.saturating_sub(u64::from(lead)));
        if !press {
            arrival = arrival.max(self.unit(self.latch_frame));
        }
        let before = |back: Samples| follow.sample_before(delivery, back, tempo, sr);
        let back = delivery.saturating_sub(arrival);
        let arrived = before(back).and_then(|at| self.stamped(at, sr)).filter(|at| *at <= frame);
        let lead = arrived.map_or(lead, |at| u32::try_from(frame - at).unwrap_or(u32::MAX));
        // The arrival stamp is not before the latch either, except for a press lead.
        let lead = if press { lead } else { lead.min(u32::try_from(frame - self.latch_frame).unwrap_or(u32::MAX)) };
        // What arrived before the latch is placed through the press's own pieces.
        let offset = crate::player::device::latch_offset(frame.saturating_sub(u64::from(lead)), self.latch_frame, self.device_rate, sr.hz());
        let tempo_shift = self.delay.zip(offset.filter(|o| *o >= 0)).and_then(|(delay, offset)| {
            let heard = before(back.saturating_add(delay))? - self.latch_sample as f64;
            i32::try_from(offset.saturating_sub(delay).saturating_sub(heard.round() as i64)).ok()
        });
        Some(Placed { frame, lead, tempo_shift: tempo_shift.unwrap_or(0) })
    }
}

/// The callback's follow state: the three domains as last adopted, kept apart, and transit's
/// arrangement position.
#[derive(Default)]
pub(in crate::player) struct Follow {
    slot: Option<Arc<FollowSlot>>,
    /// The last snapshot adopted (all three domains as published).
    pub(super) adopted: Option<FollowSnapshot>,
    /// A newer snapshot than the rate was computed for.
    fresh: bool,
    /// The anchor whose Start was consumed (played, or seen already running when following began):
    /// a later start needs a new one.
    /// An anchor identity is the received unit's own count, from one again in every new feed: it
    /// is kept with the source generation it belongs to (a live reconfiguration is a new source).
    consumed: Option<(u64, u64)>,
    /// The source generation the slot was last read for (none: no source followed).
    primed: Option<u64>,
    pub(in crate::player) arrangement: Arrangement,
    /// Clock ticks per render frame for the current segment.
    pub(in crate::player) v_seg: f64,
    /// The phase error (ticks) at the last adoption while playing (diagnostics and tests).
    pub(in crate::player) error: f64,
    /// Starts and stops applied by following (diagnostics and tests).
    pub(in crate::player) starts: u64,
    pub(in crate::player) stops: u64,
    /// Diagnostics: blocks stepped, why the last one did what it did, its presentation source and
    /// its presentation minus the newest pulse.
    pub(in crate::player) blocks: u64,
    pub(in crate::player) why: Why,
    pub(in crate::player) presentation: Presentation,
    pub(in crate::player) since_pulse_ns: i64,
    /// The callback's entry: its host time and its first output frame (the presentation fallback).
    pub(in crate::player) entry: Option<(u64, u64)>,
    /// Transit's arrangement position (Clock ticks from the top) where followed playback last
    /// stopped: a master Continue resumes there. Transit's own; never published to the slot.
    pub(in crate::player) retained: Option<f64>,
    /// The sessions begun ([`crate::FollowCycle::session`]) that `retained` and `anchor_target` were
    /// last cleared for.
    sessions_seen: u64,
    /// Where the host's session stands (Clock ticks from the top): a Continue resumes there in a
    /// session that replaced another one and was not followed yet. None before any replacement.
    session_at: Option<f64>,
    /// Where the musical playhead is while following plays (none: not playing by following).
    pub(super) playhead: Option<Playhead>,
    /// Where playback was since it started.
    played: Played,
    /// The device's measured host time per output frame (rig run 8): the base rate's clock.
    pub(in crate::player) device: DeviceRate,
    /// The cycle while following (slice 3) as last read, and the range it was read from.
    pub(in crate::player) cycle: Option<Cycle>,
    cycle_range: Option<transit_time::Range>,
    /// The cycle is engaged: the arrangement wraps at its end (a start or Continue before its end,
    /// or a cycle set while the playhead was before its end; ADR 0043 section 2, L1).
    pub(in crate::player) engaged: bool,
    /// Clock ticks the wraps took off the unwrapped count: transit's arrangement position is
    /// `p = q - shift`; `q` (and the phase controller) never wraps (ADR 0043 item 4.4 d).
    pub(in crate::player) shift: f64,
    /// The session sample the next block starts at (the render position while following plays).
    next_sample: Samples,
    /// This block's frames (fewer than asked when the cycle end falls inside it) and, when the
    /// arrangement wrapped at this block's boundary, the cycle start's sample it continues at.
    pub(in crate::player) frames: usize,
    pub(in crate::player) wrap_to: Option<Samples>,
    /// A local Play reached this block boundary (slice 4): join the running master if there is
    /// one; dropped otherwise.
    pub(in crate::player) join: bool,
    /// The host's join requests counted so far (none until the first boundary: a request made
    /// before following began is never taken as a Play).
    pub(in crate::player) joins_seen: Option<u64>,
    /// The running anchor's target as resolved when the callback first saw it (ADR 0043 item 5.8:
    /// "the target the message resolved to when it was received"): the anchor, the start position
    /// (Clock ticks from the top) and the position the cycle's engagement is judged from.
    anchor_target: Option<((u64, u64), f64, f64)>,
    /// The bound (slice 5): the newest Clock stamp seen, the age reference (ns: how long after its
    /// stamp a new Clock reaches a block's presentation, peak-held), this block's cap on the
    /// unwrapped position, and the blocks it slowed or held (diagnostics and tests).
    seen_stamp: Option<u64>,
    age_ns: f64,
    cap: Option<f64>,
    pub(in crate::player) held: u64,
    /// Clock Lost (slice 6): the source generation whose followed playback stopped for lack of
    /// Clocks, until the next start or another source.
    pub(in crate::player) lost: Option<u64>,
}

/// The bound's allowance past the next unreceived Clock: half a tick (the coordinator's ruling (A)).
pub(in crate::player) const HOLD_TICKS: f64 = 0.5;
/// The age reference decays toward newer ages by this share per Clock.
const AGE_DECAY: f64 = 1.0 / 64.0;

/// The device's host nanoseconds per output frame as measured at the callback's entries (rig
/// finding, run 8, 2026-12-17: a device opened at 44.1 kHz delivered about 2.3 percent more frames
/// per host second than nominal; with the nominal rate as the base, the correction sat at its
/// 1 percent cap and the followed position ran ahead of the master without bound). The Clocks are
/// stamped in host time, so the followed rate per render frame needs the frames' host duration, not
/// the nominal one. Two anchors, the older one 10 to 20 seconds back once warm (from 1 second
/// before that): callback-entry jitter of a few milliseconds is then well under 0.1 percent. An
/// entry off the anchor's line by more than [`DeviceRate::JUMP`] (a stall, a device restart, a
/// frame count that went back) starts over and keeps the last estimate.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::player) struct DeviceRate {
    older: Option<(u64, u64)>,
    newer: Option<(u64, u64)>,
    estimate: Option<f64>,
}

impl DeviceRate {
    /// The shortest span measured, and the span after which the newer anchor becomes the older,
    /// in seconds of nominal frames.
    const FIRST_S: f64 = 1.0;
    const ROTATE_S: f64 = 10.0;
    /// The largest departure from nominal believed (beyond it, nominal stands).
    const PLAUSIBLE: f64 = 0.05;
    /// An entry this far off the older anchor's line (as a share of the span) starts over.
    const JUMP: f64 = 0.10;

    /// A callback entry at host time `now` for output frame `frame`, `nominal` ns per frame.
    pub(in crate::player) fn observe(&mut self, now: u64, frame: u64, nominal: f64) {
        let Some((t0, f0)) = self.older else {
            (self.older, self.newer) = (Some((now, frame)), Some((now, frame)));
            return;
        };
        let (Some(df), Some(dt)) = (frame.checked_sub(f0).filter(|d| *d > 0), now.checked_sub(t0)) else {
            (self.older, self.newer) = (Some((now, frame)), Some((now, frame)));
            return;
        };
        let (df, dt) = (df as f64, dt as f64);
        if (dt - df * nominal).abs() > Self::JUMP * df * nominal {
            (self.older, self.newer) = (Some((now, frame)), Some((now, frame)));
            return;
        }
        if df * nominal >= Self::FIRST_S * 1e9 {
            let per = dt / df;
            if (per / nominal - 1.0).abs() <= Self::PLAUSIBLE {
                self.estimate = Some(per);
            }
        }
        if let Some((_, f1)) = self.newer
            && (frame.saturating_sub(f1) as f64) * nominal >= Self::ROTATE_S * 1e9
        {
            (self.older, self.newer) = (self.newer, Some((now, frame)));
        }
    }

    /// The measured ns per output frame, or `nominal` before one is established.
    pub(in crate::player) fn ns_per_frame(&self, nominal: f64) -> f64 {
        self.estimate.unwrap_or(nominal)
    }
}

/// What the callback does with this block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::player) enum Step {
    /// Following is not in force: the transport as without it.
    Off,
    /// Following is in force and not playing.
    Idle,
    /// Start playback at this session sample, then play this block.
    Start(Samples),
    /// Stop playback now.
    Stop,
    /// Playing: the block covers this many session samples.
    Play(i64),
}

impl Follow {
    pub(in crate::player) fn with_slot(slot: Option<Arc<FollowSlot>>) -> Self {
        Self { slot, ..Self::default() }
    }

    /// The running anchor's identity across sources: (generation, anchor).
    fn key(s: &FollowSnapshot) -> Option<(u64, u64)> {
        s.master.anchor.map(|a| (s.generation, a))
    }

    /// Following is in force (a source is followed): local Play and Locate do not move the
    /// transport while it is.
    pub(in crate::player) fn active(&self) -> bool {
        self.adopted.is_some()
    }

    /// Reads the slot at a block boundary. Bounded: one slot read.
    fn adopt(&mut self) {
        let Some(slot) = &self.slot else {
            self.adopted = None;
            return;
        };
        match slot.read() {
            Ok(None) => {
                self.adopted = None;
                self.primed = None;
                self.lost = None;
            }
            Ok(Some(s)) => {
                if self.adopted != Some(s) {
                    self.adopted = Some(s);
                    self.fresh = true;
                }
                if self.primed != Some(s.generation) {
                    self.lost = None;
                    // Following begins, or a new source (generation) replaced the one followed: a
                    // master already running is never joined by itself; its anchor counts as
                    // consumed, so only a local Play joins it (slice 4) until a new Start. Nothing
                    // of the previous source's anchors carries over.
                    self.primed = Some(s.generation);
                    self.consumed = (s.transport == MasterTransport::Running).then_some(Self::key(&s)).flatten();
                }
            }
            Err(()) => {}
        }
    }

    /// The host's session count at a block boundary, before the step (#928). A session that replaced
    /// another one owns none of the places following left behind: where it stopped, and the target
    /// resolved for the master's running anchor. They are forgotten once per replacement, and only
    /// with no followed playback in progress: the step that sees it stop writes down where it stopped,
    /// which is still a place of the session before. That step starts nothing, so nothing is resolved
    /// from it before the next boundary comes here.
    pub(in crate::player) fn session(&mut self, sessions: u64, at: impl FnOnce() -> f64) {
        if self.sessions_seen != sessions && self.arrangement == Arrangement::Idle {
            self.sessions_seen = sessions;
            self.retained = None;
            self.anchor_target = None;
        }
        self.session_at = (self.sessions_seen > 0 && self.retained.is_none()).then(at).filter(|q| q.is_finite());
    }

    /// Where a Continue resumes: where following last stopped in this session, else where the session
    /// that replaced another one stands, else the top.
    fn resumes_at(&self) -> f64 {
        self.retained.or(self.session_at).unwrap_or(0.0)
    }

    /// One block boundary: `playing` is the transport's state, `t` the host time presenting the
    /// block's first frame (none while the device clock is not valid), `ns_per_frame` the render
    /// frame's duration, `sample_of` the saved map's session sample of a Clock-tick position.
    pub(in crate::player) fn step(
        &mut self,
        playing: bool,
        t: Option<u64>,
        frames: usize,
        ns_per_frame: f64,
        sample_of: impl Fn(f64) -> f64,
    ) -> Step {
        self.adopt();
        self.blocks = self.blocks.wrapping_add(1);
        self.since_pulse_ns = match (t, self.adopted.and_then(|s| s.clock.newest_ns)) {
            (Some(t), Some(stamp)) => i64::try_from(i128::from(t) - i128::from(stamp)).unwrap_or(i64::MAX),
            _ => 0,
        };
        let step = self.decide(playing, t, frames, ns_per_frame, sample_of);
        if let Some(why) = match step {
            Step::Off => Some(Why::Off),
            Step::Start(_) => Some(Why::Started),
            Step::Stop => (self.why != Why::ClockLost).then_some(Why::Stopped),
            Step::Play(_) => Some(Why::Playing),
            Step::Idle => None,
        } {
            self.why = why;
        }
        step
    }

    fn decide(&mut self, playing: bool, t: Option<u64>, frames: usize, ns_per_frame: f64, sample_of: impl Fn(f64) -> f64) -> Step {
        let Some(s) = self.adopted else {
            if let Arrangement::Playing { .. } = std::mem::take(&mut self.arrangement) {
                // The source went away while following played: stop.
                self.stops += 1;
                return if playing { Step::Stop } else { Step::Off };
            }
            return Step::Off;
        };
        if let Arrangement::Playing { q, base } = self.arrangement {
            if !playing {
                // Stopped by transit's own Stop (the host path admits none of the master's
                // transport while following): stay stopped until a new Start. Counted with the
                // stops, so every end of followed playback is.
                self.arrangement = Arrangement::Idle;
                self.retained = Some(q - self.shift);
                self.stops += 1;
                self.why = Why::Waiting;
                return Step::Idle;
            }
            if Self::silent(&s, t) {
                // CLOCK LOST (slice 6; the maintainer's follower model, 2026-12-16: "sudden loss of
                // clock -> nothing to schedule against - immediate stop"; Transport and Clock's
                // default Stop): no Clock for a beat while following plays. Transit stops at this
                // boundary, keeps its own position (where it stopped: the master's is unknown) and
                // says so; nothing restarts it but the master's next Start or Continue, or a join
                // once the master is known to be running again.
                self.arrangement = Arrangement::Idle;
                self.retained = Some(q - self.shift);
                self.stops += 1;
                self.lost = Some(s.generation);
                self.why = Why::ClockLost;
                return Step::Stop;
            }
            if s.transport != MasterTransport::Running || Self::key(&s) != self.consumed {
                // The master's Stop (or a new Start's origin): stop at once. Idempotent: a second
                // Stop finds nothing playing and rewinds nothing.
                // Transit's arrangement position is retained for the master's Continue.
                self.arrangement = Arrangement::Idle;
                self.retained = Some(q - self.shift);
                self.stops += 1;
                return Step::Stop;
            }
            if std::mem::take(&mut self.fresh) {
                self.rate(&s, q, base, t, ns_per_frame);
            }
            self.cap = self.bound(&s, base, t, frames, ns_per_frame);
            return self.advance(q, base, frames, &sample_of);
        }
        // The running anchor's target, resolved once when first seen (a Start: the effective
        // cycle start; a Continue: transit's retained position on the master's beat grid).
        let key = Self::key(&s);
        let target = match (key, self.anchor_target) {
            (Some(k), Some((seen, base, from))) if seen == k => Some((base, from)),
            (Some(k), _) => {
                let target = self.target_of(&s);
                self.anchor_target = target.map(|(base, from)| (k, base, from));
                target
            }
            (None, _) => None,
        };
        // A new anchor starts by itself (the master's Start or Continue); one already consumed (seen
        // running when following began, or stopped by transit's own Stop) only by a local Play,
        // which joins it (ADR 0043 item 5.8). A Play with no running master is dropped here.
        let join = std::mem::take(&mut self.join);
        // A join needs the master's Clocks arriving: after a Clock Lost the count that was running
        // is not joined until Clocks return (and the follower still holds its anchor).
        let joinable = join && !Self::silent(&s, t);
        let startable = s.transport == MasterTransport::Running && target.is_some() && key.is_some() && (key != self.consumed || joinable);
        if !startable {
            self.why = Why::Waiting;
            return Step::Idle;
        }
        let (base, engage_from) = target.unwrap_or((0.0, 0.0));
        // Held until the block has a presentation time.
        let Some(t) = t else {
            self.why = Why::NoPresentation;
            return Step::Idle;
        };
        let Some(q) = s.target(t).map(|since| base + since.max(0.0)) else {
            self.why = Why::NoTarget;
            return Step::Idle;
        };
        if self.since_pulse_ns.unsigned_abs() > PLAUSIBLE_NS || !q.is_finite() {
            // Two clock domains disagree: never jump the transport to a position far from the
            // Start (and never fault the callback on an unrepresentable one).
            self.why = Why::Implausible;
            return Step::Idle;
        }
        self.consumed = Self::key(&s);
        self.fresh = false;
        self.starts += 1;
        self.lost = None;
        self.rate(&s, q, base, Some(t), ns_per_frame);
        // On phase the start renders past its target; with the cycle engaged that position wraps
        // into the cycle, counted from the target (ADR 0043 follow amendment 5.2).
        self.shift = 0.0;
        self.wrap_to = None;
        self.engaged = self.cycle.is_some_and(|c| engage_from < c.qb);
        let p = self.wrapped(q);
        let from = sample_of(p).round() as Samples;
        self.next_sample = from;
        self.arrangement = Arrangement::Playing { q, base };
        self.playhead = Some(Playhead { from, offset: 0, q: p, v: self.v_seg, next: 0, prev: None });
        self.played.start();
        Step::Start(from)
    }

    /// No Clock for longer than the expiry (one beat, [`EXPIRY_TICKS`] periods) at the block's
    /// presentation `t`: the master's clock is lost. Judged in the callback, against the newest
    /// running Clock's stamp, so it holds whatever the worker's schedule; never without a
    /// presentation time, a stamp or a period.
    ///
    /// [`EXPIRY_TICKS`]: crate::player::follow::received::EXPIRY_TICKS
    fn silent(s: &FollowSnapshot, t: Option<u64>) -> bool {
        let (Some(t), Some(stamp), Some(period)) = (t, s.clock.newest_ns, s.clock.period_ns.filter(|p| p.is_finite() && *p > 0.0)) else {
            return false;
        };
        t > stamp && (t - stamp) as f64 > crate::player::follow::received::EXPIRY_TICKS as f64 * period
    }

    /// A running anchor's target: the start position (Clock ticks from the top) and the position
    /// the cycle's engagement is judged from. A Start plays from the session's top, or with Cycle
    /// on from the effective cycle's start when that is at or after bar 1 (ADR 0043 section 2's
    /// followed Start); a Continue resumes transit's retained position (its own arrangement
    /// position where following last stopped, [`Self::resumes_at`]) on the master's beat grid: the
    /// master resumes at its own retained tick (the Continue's origin); transit at the position
    /// nearest its retained one whose beat phase is the master's, so the clicks stay on the
    /// master's beats. The cycle is engaged when that position is before its end.
    fn target_of(&self, s: &FollowSnapshot) -> Option<(f64, f64)> {
        if s.master.start_seq.is_some() {
            let top = self.cycle.map_or(0.0, |c| c.qa.max(0.0));
            Some((top, top))
        } else if s.master.continue_seq.is_some() {
            let retained = self.resumes_at();
            let origin = s.master.origin.map_or(retained, |o| o as f64);
            let beat = 24.0;
            Some(((origin + beat * ((retained - origin) / beat).round()).max(0.0), retained))
        } else {
            None
        }
    }

    /// The segment's rate at an adoption: `v + clamp(e/W, -1% v, +1% v)` in ticks per render frame,
    /// `e` the target minus the position at the block's presentation. Without a presentation time
    /// or a target the correction is off (`v` alone); without a period the rate is kept.
    fn rate(&mut self, s: &FollowSnapshot, q: f64, base: f64, t: Option<u64>, ns_per_frame: f64) {
        let Some(period) = s.clock.period_ns.filter(|p| p.is_finite() && *p > 0.0) else { return };
        let v = ns_per_frame / period;
        let e = t.and_then(|t| s.target(t)).map_or(0.0, |target| base + target - q);
        self.error = e;
        let w = W_TICKS * period / ns_per_frame;
        let cap = CAP * v;
        self.v_seg = v + (e / w).clamp(-cap, cap);
    }

    /// The bound (slice 5, the coordinator's ruling (A)): transit never runs past the master's next
    /// unreceived Clock by more than [`HOLD_TICKS`]. Rendering runs ahead of presentation, so "past"
    /// is judged where the callback would have seen that Clock had the master kept its period: a
    /// new Clock reaches a block presenting `age` after its stamp (measured at the first block that
    /// sees each Clock, peak-held), so the block's last position may reach the next unreceived
    /// tick plus the allowance plus that age and the block's own length, in periods. At a steady
    /// tempo it never binds; when the master slows, the click and MIDI hold there until its Clock
    /// arrives. Off once the newest Clock is older than the unit's expiry (one beat): a silent
    /// master is Freewheel's (slice 6), and playback runs on at the last rate as before.
    fn bound(&mut self, s: &FollowSnapshot, base: f64, t: Option<u64>, frames: usize, ns_per_frame: f64) -> Option<f64> {
        let (t, stamp, ticks) = (t?, s.clock.newest_ns?, s.clock.ticks?);
        let period = s.clock.period_ns.filter(|p| p.is_finite() && *p > 0.0)?;
        let age = t as f64 - stamp as f64;
        if self.seen_stamp != Some(stamp) {
            self.seen_stamp = Some(stamp);
            self.age_ns = if age > self.age_ns { age } else { self.age_ns - (self.age_ns - age) * AGE_DECAY };
        }
        if age > crate::player::follow::received::EXPIRY_TICKS as f64 * period {
            return None;
        }
        Some(base + ticks as f64 + HOLD_TICKS + (self.age_ns.max(0.0) + frames as f64 * ns_per_frame) / period)
    }

    /// The arrangement position of unwrapped `q`, wrapping it into the cycle when the cycle is
    /// engaged and `q` has reached its end (the shift grows by whole cycle lengths).
    fn wrapped(&mut self, q: f64) -> f64 {
        let p = q - self.shift;
        match self.cycle.filter(|c| self.engaged && p >= c.qb) {
            Some(c) => {
                let wrapped = c.qa + (p - c.qa).rem_euclid(c.qb - c.qa);
                self.shift += p - wrapped;
                wrapped
            }
            None => p,
        }
    }

    /// One block of `frames` from unwrapped `q`. With the cycle engaged: a block that starts at or
    /// past the cycle end first wraps to the cycle start (`wrap_to`); a block that reaches the end
    /// is cut after its last frame before the end, and covers the session samples to the end
    /// exactly, so no frame reads past it; the next block wraps. The unwrapped `q` runs on.
    fn advance(&mut self, q: f64, base: f64, frames: usize, sample_of: &impl Fn(f64) -> f64) -> Step {
        let mut v = self.v_seg;
        // The bound: the block slows, or holds, so its last position stays within the cap.
        if let Some(cap) = self.cap.take()
            && frames > 0
        {
            let allowed = ((cap - q) / frames as f64).max(0.0);
            if allowed < v {
                v = allowed;
                self.held += 1;
            }
        }
        let shift = self.shift;
        let p0 = self.wrapped(q);
        if self.shift != shift
            && let Some(c) = self.cycle
        {
            self.wrap_to = Some(c.start);
            self.next_sample = c.start;
        }
        let mut n = frames;
        let mut end = q + v * frames as f64;
        let mut until = sample_of(end - self.shift).round() as Samples;
        if let Some(c) = self.cycle.filter(|c| self.engaged && v > 0.0 && (end - self.shift >= c.qb || until >= c.end)) {
            // The frames before the end: those whose position is below it.
            n = (((c.qb - p0) / v).ceil().max(1.0) as usize).min(frames);
            // The block reaches the end (an end it falls short of by rounding is taken as reached:
            // the next block wraps rather than reading the end's sample).
            end = (q + v * n as f64).max(c.qb + self.shift);
            until = c.end;
        }
        let span = until - self.next_sample;
        self.next_sample = until;
        self.frames = n;
        self.arrangement = Arrangement::Playing { q: end, base };
        if let Some(p) = &mut self.playhead {
            self.played.push(Stretch { from: p.next, q, v, shift: self.shift });
            *p = Playhead { prev: Some((p.offset, p.q, p.v)), offset: p.next, q: p0, v, next: p.next.saturating_add(n as i64), ..*p };
        }
        Step::Play(span.max(0))
    }

    /// The cycle Play would loop now (the host's, read at each block boundary). While following
    /// plays, a change engages the new cycle when the playhead is before its end (or at it, already
    /// engaged), and never moves the playhead (L1).
    pub(in crate::player) fn set_cycle(&mut self, range: Option<transit_time::Range>, tempo: &transit_time::TempoMap, sr: transit_time::SampleRate) {
        if range == self.cycle_range {
            return;
        }
        self.cycle_range = range;
        let cycle = Cycle::of(range, tempo, sr);
        self.engaged = match (self.arrangement, cycle) {
            (Arrangement::Playing { q, .. }, Some(c)) => {
                let p = q - self.shift;
                p < c.qb || (p == c.qb && self.engaged)
            }
            _ => false,
        };
        self.cycle = cycle;
    }

    /// The span of the block after a start (the start's own block).
    pub(in crate::player) fn first_span(&mut self, frames: usize, sample_of: impl Fn(f64) -> f64) -> i64 {
        match self.arrangement {
            Arrangement::Playing { q, base } => match self.advance(q, base, frames, &sample_of) {
                Step::Play(span) => span,
                _ => frames as i64,
            },
            Arrangement::Idle => frames as i64,
        }
    }
}

impl Follow {
    /// The musical position to publish as the playhead at a consume whose unit-rate timeline
    /// position is `position`: while following plays, that frame's position (the block's `q`
    /// advanced at its rate); stopped after following played, the retained position (where transit
    /// stopped); otherwise none (the timeline's own position stands).
    pub(in crate::player) fn shown_q(&self, position: Samples) -> Option<f64> {
        match self.arrangement {
            Arrangement::Playing { .. } => self.playhead.map(|p| {
                let rendered = position.saturating_sub(p.from);
                // Older than the two blocks the playhead keeps: where it was played.
                if (0..p.prev.map_or(0, |prev| prev.0)).contains(&rendered)
                    && let Some((q, shift)) = self.played.at(rendered)
                {
                    return q - shift;
                }
                let (offset, q, v) = p.prev.filter(|_| rendered < p.offset).unwrap_or((p.offset, p.q, p.v));
                q + v * rendered.saturating_sub(offset) as f64
            }),
            Arrangement::Idle => self.retained,
        }
    }

    /// The block last rendered: the position playback started at, and its first frame since then, musical
    /// position and rate.
    #[cfg(test)]
    pub(in crate::player) fn playhead_block(&self) -> Option<(Samples, i64, f64, f64)> {
        self.playhead.map(|p| (p.from, p.offset, p.q, p.v))
    }

    /// S7 B3: the master's start in host time: the arrival of the running count's first Clock as
    /// the follower received it, adopted in the same snapshot as the count. None without a
    /// running count.
    pub(super) fn origin_ns(&self) -> Option<u64> {
        let s = self.adopted?;
        s.clock.ticks.filter(|n| *n > 0)?;
        s.master.first_clock_ns
    }

    /// [`Self::shown_q`] while following plays only (none when stopped).
    fn playing_q(&self, position: Samples) -> Option<f64> {
        match self.arrangement {
            Arrangement::Playing { .. } => self.shown_q(position),
            Arrangement::Idle => None,
        }
    }

    /// While following plays, the saved map's session sample playback was at `back` samples before the
    /// frame whose unit-rate timeline position is `position`. Counted straight back in the lap that frame
    /// is in (the cycle's wraps are the reader's), and before playback started one sample per sample:
    /// nothing was heard there, and events keep their order and their distance.
    fn sample_before(&self, position: Samples, back: Samples, tempo: &transit_time::TempoMap, sr: transit_time::SampleRate) -> Option<f64> {
        let (Arrangement::Playing { .. }, Some(p)) = (self.arrangement, self.playhead) else { return None };
        let rendered = position.saturating_sub(p.from);
        let (_, shift) = self.played.at(rendered)?;
        let then = rendered.saturating_sub(back);
        let (q, _) = self.played.at(then.max(0))?;
        Some(sample_of(tempo, sr, q - shift) + then.min(0) as f64)
    }

    /// The callback's diagnostics to the slot (relaxed stores).
    fn report(&self) {
        if let Some(slot) = &self.slot {
            let q = match self.arrangement {
                Arrangement::Playing { q, .. } => q - self.shift,
                // Stopped: the retained position (where a Continue resumes).
                Arrangement::Idle => self.resumes_at(),
            };
            slot.render_report(&Rendered {
                q,
                v_seg: self.v_seg,
                error: self.error,
                starts: self.starts,
                stops: self.stops,
                blocks: self.blocks,
                generation: self.adopted.map_or(0, |s| s.generation),
                why: self.why,
                presentation: self.presentation,
                since_pulse_ns: self.since_pulse_ns,
                clock_lost: self.lost,
            });
        }
    }
}

impl Audio {
    /// The slot this callback follows: its own Player's, shared with that Player's ingress worker
    /// only (the runtime makes it at open, before the callback starts). `None`: it follows nothing.
    pub(in crate::player) fn set_follow(&mut self, slot: Option<Arc<FollowSlot>>) {
        self.follow = Follow::with_slot(slot);
    }

    /// The host time presenting render frame 0 of the block about to render: the device clock
    /// map's time of the next output frame plus the converter's lead (as the external MIDI block's).
    /// Without a valid map (a driver whose stamps never fit, or a map still warming up), the
    /// callback's entry host time plus the output frames from the callback's first frame to the
    /// block, the same fallback the external MIDI block uses; it leaves out the device's output
    /// latency. Both are on the runtime's host origin, the MIDI arrival stamps' timebase.
    fn follow_presentation(&self) -> (Option<u64>, Presentation) {
        let state = &self.transport;
        let next = state.timeline.next_output();
        let ns_per_output = self.follow.device.ns_per_frame(1e9 / f64::from(self.device_rate.max(1)));
        let (base, source) = match state.presented(next) {
            Some(base) => (base, Presentation::Map),
            None => match self.follow.entry {
                Some((now, first)) => {
                    let ahead = next.saturating_sub(first) as f64 * ns_per_output;
                    (now.saturating_add(ahead as u64), Presentation::Entry)
                }
                None => return (None, Presentation::None),
            },
        };
        let step = u64::from(self.sample_rate) * u64::from(state.speed);
        let lead = self.read.lead(step) * ns_per_output;
        (Some(if lead < 0.0 { base.saturating_sub((-lead) as u64) } else { base.saturating_add(lead as u64) }), source)
    }

    /// The callback's entry for the presentation fallback (one clock read per callback).
    pub(super) fn follow_entry(&mut self) {
        let first = self.transport.timeline.next_output();
        let now = self.clock_origin.now_ns();
        #[cfg(test)]
        let now = external::frame_clock_now(first, self.device_rate).or(now);
        self.follow.entry = now.map(|now| (now, first));
        if let Some(now) = now {
            self.follow.device.observe(now, first, 1e9 / f64::from(self.device_rate.max(1)));
        }
    }

    /// The follow step at a block boundary of `frames` (the render path, before the mix): starts or
    /// stops the transport as the followed source says, wraps it at the cycle's end, and returns
    /// the session samples the block covers while following plays with the block's frames (fewer
    /// than `frames` when the cycle end falls inside it; `None`: not following). Bounded: one slot
    /// read, one cycle read, one session read and a few tempo map lookups; no allocation.
    pub(super) fn follow_boundary(&mut self, frames: usize) -> Result<Option<(i64, usize)>, timeline_map::MapError> {
        if self.transport.count_in.is_some() || self.transport.waiting.is_some() {
            return Ok(None);
        }
        let (t, presentation) = self.follow_presentation();
        self.follow.presentation = presentation;
        // A render frame's host duration: the device's output frame's (the map's fitted line while
        // the presentation is on it; else as measured at the callback's entries; nominal until
        // either is known) times the output frames per render frame (rig run 8: never the nominal
        // render rate alone, which the correction cannot make up beyond its 1 percent cap).
        let nominal = 1e9 / f64::from(self.device_rate.max(1));
        let ns_per_output = match (presentation, self.transport.clock_map) {
            (Presentation::Map, Some(map)) if (map.ns_per_frame() / nominal - 1.0).abs() <= DeviceRate::PLAUSIBLE => map.ns_per_frame(),
            _ => self.follow.device.ns_per_frame(nominal),
        };
        let ns_per_frame = ns_per_output * f64::from(self.device_rate.max(1)) / f64::from(self.sample_rate.max(1));
        let playing = self.transport.playing;
        let cycle = self.shared.follow_cycle.read();
        let joins = self.shared.follow_cycle.joins();
        // A Record held for the followed start (S7) joins a running master as a local Play does.
        self.follow.join = self.follow.joins_seen.is_some_and(|seen| seen != joins) || self.transport.follow_record.is_some();
        self.follow.joins_seen = Some(joins);
        let (sessions, at) = self.shared.follow_cycle.session();
        let (step, first) = {
            let session = self.plans.engine().session();
            let (tempo, sr) = (&session.tempo, session.sample_rate);
            if let Some(cycle) = cycle {
                self.follow.set_cycle(cycle, tempo, sr);
            }
            self.follow.session(sessions, || tick_of(tempo, sr, at));
            self.follow.frames = frames;
            self.follow.wrap_to = None;
            let sample_of = |q: f64| sample_of(tempo, sr, q);
            let step = self.follow.step(playing, t, frames, ns_per_frame, sample_of);
            let first = matches!(step, Step::Start(_)).then(|| self.follow.first_span(frames, sample_of));
            (step, first)
        };
        let span = match step {
            Step::Off => {
                // Following ended with a Record held for its start: the Record is withdrawn. A
                // source only missing (the host still follows it) keeps it waiting.
                if !self.shared.follow_cycle.owned()
                    && let Some(held) = self.transport.follow_record.take()
                {
                    self.transport.record_start.cancel(held.ticket);
                }
                if !self.shared.follow_cycle.owned() {
                    self.transport.boundary_closed(self.plans.engine().session(), ClosedBy::SourceWithdrawn);
                }
                None
            }
            Step::Idle => None,
            Step::Play(span) => {
                if let Some(to) = self.follow.wrap_to {
                    self.follow_wrap(to)?;
                }
                self.boundary_block();
                Some(span)
            }
            Step::Stop => {
                self.transport.boundary_stopped(self.plans.engine().session(), self.follow.ended_by());
                self.follow_stop()?;
                None
            }
            Step::Start(from) => {
                // Taken first: the start ends any count-in or waiting start, which would withdraw it.
                let held = self.transport.follow_record.take();
                self.follow_start(from)?;
                self.boundary_started(from);
                self.boundary_part_began();
                if let Some(held) = held {
                    self.follow_latch(held);
                }
                first
            }
        };
        self.boundary_waited();
        self.follow.report();
        Ok(span.map(|span| (span, self.follow.frames)))
    }

    /// The arrangement wraps to the cycle start at this block boundary while following plays: what
    /// a local loop's wrap does (a new transport epoch, the render position at the cycle start, a
    /// Wrap record); the timeline itself runs on unlooped (the published playhead is the musical
    /// one), and the mix sees the jump as a local wrap's (its seek branch: clips released and
    /// re-entered, notes chased, continuations cleared).
    fn follow_wrap(&mut self, to: Samples) -> Result<(), timeline_map::MapError> {
        let mut live = self.plans.processing();
        let state = &mut self.transport;
        state.change(None, state.playing, None)?;
        live.set_transport_epoch(transit_mix::TransportEpoch(state.epoch));
        state.render_position = to;
        state.remainder = 0.0;
        let next = state.timeline.next_output();
        state.publish(applied::AppliedKind::Wrap, None, None, next);
        Ok(())
    }

    /// After a consume, while following: the playhead the UI reads is the saved map's sample of
    /// transit's musical position (it moves at the followed rate and stays where following
    /// stopped), not the unit-rate timeline's. A start leading in keeps its own position (#725).
    pub(super) fn follow_playhead(&self) -> Result<(), timeline_map::MapError> {
        if !self.follow.active() || self.transport.hold.is_some() {
            return Ok(());
        }
        let position = self.transport.timeline.position()?.sample;
        let Some(q) = self.follow.shown_q(position) else { return Ok(()) };
        let session = self.plans.engine().session();
        let sample = sample_of(&session.tempo, session.sample_rate, q.max(0.0));
        if sample.is_finite() {
            self.shared.publish_position(sample.round() as Samples, self.transport.map_fp);
        }
        Ok(())
    }

    /// A start by following: what an admitted Play does, from `from`, with no end and no loop
    /// (the converter runs on and leads in to the frame presenting the block, #725).
    fn follow_start(&mut self, from: Samples) -> Result<(), timeline_map::MapError> {
        let ahead = self.read.ahead(u64::from(self.sample_rate) * u64::from(self.transport.speed));
        {
            let mut live = self.plans.processing();
            let state = &mut self.transport;
            state.end_count_in();
            state.change(Some(from), true, None)?;
            state.render_position = from;
            state.end = None;
            state.loop_engaged = false;
            state.lead_in(from, ahead);
            live.set_transport_epoch(transit_mix::TransportEpoch(state.epoch));
            live.clear_continuation();
            let presented = state.hold.map_or(state.timeline.next_output(), |hold| hold.until);
            state.publish(applied::AppliedKind::Start, None, Some(from), presented);
        }
        self.converter_follows_starts();
        Ok(())
    }

    /// A stop by following: what the Player's Stop does, at once.
    fn follow_stop(&mut self) -> Result<(), timeline_map::MapError> {
        let result = {
            let mut live = self.plans.processing();
            let state = &mut self.transport;
            state.end_count_in();
            let result = state.change(None, false, None);
            state.playing = false;
            state.recording = false;
            state.pass = None;
            state.end = None;
            state.loop_engaged = false;
            state.discard_pending = true;
            live.set_transport_epoch(transit_mix::TransportEpoch(state.epoch));
            live.reset();
            if let Ok(position) = state.timeline.position() {
                state.render_position = position.sample;
            }
            if result.is_ok() {
                let next = state.timeline.next_output();
                state.publish(applied::AppliedKind::Stop, None, None, next);
            }
            result
        };
        self.converter_follows_starts();
        result
    }

    /// S7 (B1): before a punch can latch (each actions service, the followed start's latch), the
    /// followed session sample of the next consumed output frame: the playhead's mapping
    /// ([`Self::follow_playhead`]) of the timeline position a latch takes. None unless following
    /// plays. Bounded: one tempo map lookup.
    pub(super) fn follow_latch_position(&mut self) {
        self.transport.follow_at = None;
        if !self.follow.active() || !self.transport.playing {
            return;
        }
        let Ok(position) = self.transport.timeline.position() else { return };
        let Some(q) = self.follow.playing_q(position.sample) else { return };
        let session = self.plans.engine().session();
        let sample = sample_of(&session.tempo, session.sample_rate, q.max(0.0));
        if sample.is_finite() {
            self.transport.follow_at = Some(sample.round() as Samples);
        }
    }

    /// S7 B2: the stamp for the MIDI events this service captures ([`FollowStamp`]): only while the
    /// pass latched at a followed position records and following plays.
    pub(super) fn follow_stamp(&self) -> Option<FollowStamp> {
        let state = &self.transport;
        if !self.follow.active() || !state.playing || !state.recording {
            return None;
        }
        let (ticket, latch_frame, latch_sample) = state.follow_pass?;
        if state.pass.map(start::Ticket::sequence) != Some(ticket) {
            return None;
        }
        let rate = state.rate.numerator() as f64 / state.rate.denominator().max(1) as f64;
        let position = state.timeline.position().ok()?.sample;
        let delay = state.heard_delay.filter(|(pass, delay)| *pass == ticket && *delay > 0).map(|(_, delay)| delay);
        let next_output = state.timeline.next_output();
        Some(FollowStamp { latch_frame, latch_sample, next_output, position, rate, device_rate: self.device_rate, delay })
    }

    /// S7: the recording latch of a Record held for the followed start, right after that start in
    /// the same block (a punch at the position the start presents). A failure (the clock not ready,
    /// a speed other than 1x) is published through the ticket's stage at once: nothing waits on.
    /// The look that follows every transition runs here too, so the pass's capture starts in this
    /// callback (T1').
    fn follow_latch(&mut self, held: Waiting) {
        self.follow_latch_position();
        {
            let mut live = self.plans.processing();
            let state = &mut self.transport;
            state.cause = held.cause;
            let _ = state.record_within(held.ticket, None, None, None, &mut live, Some(0), 0);
            state.cause = None;
        }
        self.follow_press();
        self.boundary_part_began();
        // What the musician played from the master's start on, kept while the Record waited (B3).
        if let Some((pass, latch, _)) = self.transport.follow_pass
            && self.transport.pass.is_some_and(|t| t.sequence() == pass)
            && let Some(capture) = self.capture.as_mut()
            && let Some(from) = self.follow.origin_ns()
        {
            self.press_midi.replay_from(from, latch, pass, capture);
        }
    }
}

impl Transport {
    /// S7: a Record from stopped while following (the master owns the transport): transit does not
    /// start; the ticket waits, with no deadline, for the followed start ([`Audio::follow_latch`]).
    /// It replaces any count-in, waiting start or Record held before it; Stop withdraws it.
    pub(super) fn follow_hold_record(&mut self, ticket: start::Ticket, cause: action_lane::Sequence) -> ActionResult {
        self.end_count_in();
        if !self.record_start.waiting(ticket) {
            return ActionResult::RecordingCancelled;
        }
        self.follow_record = Some(Waiting { ticket, from: None, end: None, looped: None, deadline: u64::MAX, cause: Some(cause) });
        ActionResult::Applied
    }

    /// S7, a punch-out while following: the record-off of `ticket` was just applied. When that pass
    /// latched at a followed position (`follow_pass`) and following plays, the followed session
    /// sample of the frame it was applied at (`follow_at`, the playhead's mapping, as the latch and
    /// the captured MIDI's stamp read it) is published for the host: the MIDI's end and cut. The
    /// audio's end stays the receipt's frame (audio is never stretched). Two plain stores.
    pub(super) fn follow_record_off(&self, ticket: start::Ticket, shared: &crate::FollowCycle) {
        if let (Some((pass, _, _)), Some(at)) = (self.follow_pass, self.follow_at)
            && pass == ticket.sequence()
        {
            shared.set_record_off(pass, at);
        }
    }
}
