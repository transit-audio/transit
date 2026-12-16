//! Clock follow on the audio callback, slice 1 checkpoint 1b (coordination
//! `plan-clock-follow-slices.md`, stage 4; rig builds only, feature `clock-follow-rig`): basic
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
    /// The running anchor's identity (a new one at every origin).
    pub anchor: Option<u64>,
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
    #[must_use]
    pub fn of(state: &crate::player::follow::publish::FollowState, phase: Option<crate::player::follow::received::Phase>) -> Self {
        use crate::player::follow::received::Observed;
        Self {
            generation: state.generation,
            clock: ClockDomain { ticks: state.clock.ticks, newest_ns: phase.map(|p| p.stamp_ns), period_ns: state.clock.period_ns },
            transport: match state.transport {
                Observed::Running => MasterTransport::Running,
                Observed::StartPending | Observed::ContinuePending => MasterTransport::Pending,
                Observed::Stopped => MasterTransport::Stopped,
            },
            master: MasterPosition {
                origin: state.master_position.origin.map(|o| o.tick),
                start_seq: state.master_position.start_seq,
                anchor: state.master_position.anchor,
            },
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

const WORDS: usize = 9;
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
        | u64::from(m.anchor.is_some()) << 7;
    [
        flags,
        s.generation,
        c.ticks.unwrap_or(0),
        c.newest_ns.unwrap_or(0),
        c.period_ns.unwrap_or(0.0).to_bits(),
        m.origin.unwrap_or(0),
        m.start_seq.unwrap_or(0),
        m.anchor.unwrap_or(0),
        0,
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
        master: MasterPosition { origin: bit(5).then_some(w[5]), start_seq: bit(6).then_some(w[6]), anchor: bit(7).then_some(w[7]) },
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
    rendered: [AtomicU64; 5],
}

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
}

/// The slot a rig build's ingress follower and callback share (`None` in tests: each test makes its own).
#[must_use]
pub fn rig_slot() -> Option<Arc<FollowSlot>> {
    #[cfg(test)]
    {
        None
    }
    #[cfg(not(test))]
    {
        static SLOT: std::sync::OnceLock<Arc<FollowSlot>> = std::sync::OnceLock::new();
        Some(Arc::clone(SLOT.get_or_init(|| Arc::new(FollowSlot::default()))))
    }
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
        let words = [r.q.to_bits(), r.v_seg.to_bits(), r.error.to_bits(), r.starts, r.stops];
        for (slot, word) in self.rendered.iter().zip(words) {
            slot.store(word, Ordering::Relaxed);
        }
    }

    /// The callback's last diagnostics (may mix two blocks' values; for the log only).
    #[must_use]
    pub fn rendered(&self) -> Rendered {
        let w: [u64; 5] = std::array::from_fn(|i| self.rendered.get(i).map_or(0, |a| a.load(Ordering::Relaxed)));
        Rendered { q: f64::from_bits(w[0]), v_seg: f64::from_bits(w[1]), error: f64::from_bits(w[2]), starts: w[3], stops: w[4] }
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
    Playing { q: f64 },
}

/// The callback's follow state: the three domains as last adopted, kept apart, and transit's
/// arrangement position.
#[derive(Default)]
pub(in crate::player) struct Follow {
    slot: Option<Arc<FollowSlot>>,
    /// The last snapshot adopted (all three domains as published).
    adopted: Option<FollowSnapshot>,
    /// A newer snapshot than the rate was computed for.
    fresh: bool,
    /// The anchor whose Start was consumed (played, or seen already running when following began):
    /// a later start needs a new one.
    consumed: Option<u64>,
    /// The slot has been read since the source appeared.
    primed: bool,
    pub(in crate::player) arrangement: Arrangement,
    /// Clock ticks per render frame for the current segment.
    pub(in crate::player) v_seg: f64,
    /// The phase error (ticks) at the last adoption while playing (diagnostics and tests).
    pub(in crate::player) error: f64,
    /// Starts and stops applied by following (diagnostics and tests).
    pub(in crate::player) starts: u64,
    pub(in crate::player) stops: u64,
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
                self.primed = false;
            }
            Ok(Some(s)) => {
                if self.adopted != Some(s) {
                    self.adopted = Some(s);
                    self.fresh = true;
                }
                if !self.primed {
                    // Following begins: a master already running is not joined (slice 4); its
                    // anchor counts as consumed until a new Start.
                    self.primed = true;
                    if s.transport == MasterTransport::Running {
                        self.consumed = s.master.anchor;
                    }
                }
            }
            Err(()) => {}
        }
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
        let Some(s) = self.adopted else {
            if let Arrangement::Playing { .. } = std::mem::take(&mut self.arrangement) {
                // The source went away while following played: stop.
                self.stops += 1;
                return if playing { Step::Stop } else { Step::Off };
            }
            return Step::Off;
        };
        if let Arrangement::Playing { q } = self.arrangement {
            if !playing {
                // Stopped locally (or by the master's Stop through the host): stay stopped until a
                // new Start.
                self.arrangement = Arrangement::Idle;
                return Step::Idle;
            }
            if s.transport != MasterTransport::Running || s.master.anchor != self.consumed {
                // The master's Stop (or a new Start's origin): stop at once. Idempotent: a second
                // Stop finds nothing playing and rewinds nothing.
                self.arrangement = Arrangement::Idle;
                self.stops += 1;
                return Step::Stop;
            }
            if std::mem::take(&mut self.fresh) {
                self.rate(&s, q, t, ns_per_frame);
            }
            return self.advance(q, frames, &sample_of);
        }
        let startable =
            s.transport == MasterTransport::Running && s.master.start_seq.is_some() && s.master.anchor.is_some() && s.master.anchor != self.consumed;
        if !startable {
            return Step::Idle;
        }
        // Held until the device clock presents the block (as recording starts are).
        let Some(t) = t else { return Step::Idle };
        let Some(q) = s.target(t) else { return Step::Idle };
        let q = q.max(0.0);
        self.consumed = s.master.anchor;
        self.fresh = false;
        self.starts += 1;
        self.rate(&s, q, Some(t), ns_per_frame);
        let from = sample_of(q).round() as Samples;
        self.arrangement = Arrangement::Playing { q };
        Step::Start(from)
    }

    /// The segment's rate at an adoption: `v + clamp(e/W, -1% v, +1% v)` in ticks per render frame,
    /// `e` the target minus the position at the block's presentation. Without a presentation time
    /// or a target the correction is off (`v` alone); without a period the rate is kept.
    fn rate(&mut self, s: &FollowSnapshot, q: f64, t: Option<u64>, ns_per_frame: f64) {
        let Some(period) = s.clock.period_ns.filter(|p| p.is_finite() && *p > 0.0) else { return };
        let v = ns_per_frame / period;
        let e = t.and_then(|t| s.target(t)).map_or(0.0, |target| target - q);
        self.error = e;
        let w = W_TICKS * period / ns_per_frame;
        let cap = CAP * v;
        self.v_seg = v + (e / w).clamp(-cap, cap);
    }

    fn advance(&mut self, q: f64, frames: usize, sample_of: &impl Fn(f64) -> f64) -> Step {
        let end = q + self.v_seg * frames as f64;
        let span = (sample_of(end).round() - sample_of(q).round()) as i64;
        self.arrangement = Arrangement::Playing { q: end };
        Step::Play(span.max(0))
    }

    /// The span of the block after a start (the start's own block).
    pub(in crate::player) fn first_span(&mut self, frames: usize, sample_of: impl Fn(f64) -> f64) -> i64 {
        match self.arrangement {
            Arrangement::Playing { q } => match self.advance(q, frames, &sample_of) {
                Step::Play(span) => span,
                _ => frames as i64,
            },
            Arrangement::Idle => frames as i64,
        }
    }
}

impl Follow {
    /// The callback's diagnostics to the slot (relaxed stores).
    fn report(&self) {
        if let Some(slot) = &self.slot {
            let q = match self.arrangement {
                Arrangement::Playing { q } => q,
                Arrangement::Idle => 0.0,
            };
            slot.render_report(&Rendered { q, v_seg: self.v_seg, error: self.error, starts: self.starts, stops: self.stops });
        }
    }
}

impl Audio {
    /// Tests: the slot the callback follows (a rig build's callback follows [`rig_slot`]).
    #[cfg(test)]
    pub(in crate::player) fn set_follow(&mut self, slot: Option<Arc<FollowSlot>>) {
        self.follow = Follow::with_slot(slot);
    }

    /// The host time presenting render frame 0 of the block about to render: the device clock
    /// map's time of the next output frame plus the converter's lead (as the external MIDI block's).
    fn follow_presentation(&self) -> Option<u64> {
        let state = &self.transport;
        let base = state.presented(state.timeline.next_output())?;
        let step = u64::from(self.sample_rate) * u64::from(state.speed);
        let lead = self.read.lead(step) * 1e9 / f64::from(self.device_rate.max(1));
        Some(if lead < 0.0 { base.saturating_sub((-lead) as u64) } else { base.saturating_add(lead as u64) })
    }

    /// The follow step at a block boundary of `frames` (the render path, before the mix): starts or
    /// stops the transport as the followed source says, and returns the session samples the block
    /// covers while following plays (`None`: its frames). Bounded: one slot read and a few tempo
    /// map lookups; no allocation.
    pub(super) fn follow_boundary(&mut self, frames: usize) -> Result<Option<i64>, timeline_map::MapError> {
        if self.transport.count_in.is_some() || self.transport.waiting.is_some() {
            return Ok(None);
        }
        let t = self.follow_presentation();
        let ns_per_frame = 1e9 / f64::from(self.sample_rate.max(1));
        let playing = self.transport.playing;
        let (step, first) = {
            let session = self.plans.engine().session();
            let (tempo, sr) = (&session.tempo, session.sample_rate);
            let sample_of = |q: f64| {
                let x = q * SESSION_TICKS_PER_CLOCK;
                let k = x.floor();
                let a = tempo.tick_to_samples_f(k as i64, sr);
                a + (x - k) * (tempo.tick_to_samples_f(k as i64 + 1, sr) - a)
            };
            let step = self.follow.step(playing, t, frames, ns_per_frame, sample_of);
            let first = matches!(step, Step::Start(_)).then(|| self.follow.first_span(frames, sample_of));
            (step, first)
        };
        let span = match step {
            Step::Off | Step::Idle => None,
            Step::Play(span) => Some(span),
            Step::Stop => {
                self.follow_stop()?;
                None
            }
            Step::Start(from) => {
                self.follow_start(from)?;
                first
            }
        };
        self.follow.report();
        Ok(span)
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
}
