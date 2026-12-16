//! The received unit's state published for readers (clock follow slice 1, checkpoint 1a; the plan's
//! `follow/publish.rs`): a `Copy` snapshot of what the ingress worker's [`Received`] keeps for the
//! followed source, and a single-slot readout to control in the readout's form (the ingress worker
//! is the only writer and never waits; a reader retries a bounded number of times and otherwise
//! reports nothing for that frame). Every word is an atomic: safe Rust, lock-free, no allocation.
//!
//! The snapshot keeps the maintainer's three authority domains apart (2026-12-16): [`Clock`] (the
//! tempo and the phase: ticks since the origin and the newest pulse's time), the master's
//! TRANSPORT as observed, and the [`MasterPosition`] instruction (the origin from a Start or a Song
//! Position). Transit's own arrangement position is not here: this publication never owns it.
//!
//! The display rule ([`Shown`]) runs on the worker for every Clock, so what is shown does not
//! depend on how often a reader looks: the shown tempo is whole beats per minute from the display
//! line ([`DisplayLine`], 48 intervals) only, once it is full since its last restart (never one
//! interval: a single arrival interval can be off by a sixth of a period on the rig; never the
//! provisional period); while it refills it holds its value; it changes only when its value is
//! at least [`HYSTERESIS_BPM`] away from it and at least [`DISPLAY_INTERVAL_NS`] of Clock stamps
//! after its last change (PROPOSED: no flicker at a rounding edge, at most four changes a second).
//!
//! In a rig build the follower publishes the same state to the audio callback's slot too
//! (`audio::follow::FollowSnapshot::of`): the display and playback read one publication.
//!
//! [`Received`]: super::received::Received

use super::received::{Base, Observed, Position, Reference, bpm_of_period};
use std::sync::atomic::{AtomicU64, Ordering, fence};

/// The shown tempo changes at most once per this much Clock-stamp time (250 ms).
pub const DISPLAY_INTERVAL_NS: u64 = 250_000_000;
/// The shown tempo changes only when the measurement is at least this far from it, in BPM.
pub const HYSTERESIS_BPM: f64 = 0.6;

/// The shown tempo's line: the least-squares period over the newest [`DISPLAY_POINTS`] Clock stamps
/// since its restart (a Start, the opening), and none until it holds them all. Longer than the
/// estimate's 12 intervals (PROPOSED, M3's 48 intervals): on a 1 ms grid at 180 BPM the 12-interval
/// estimate's noise is about 0.3 BPM, enough to move a whole-BPM display between 179, 180 and 181
/// (the e2e test's first run); over 48 intervals it is about 0.04 BPM. It only feeds the display:
/// the period consumers use is the unit's estimate.
#[derive(Clone, Copy, Debug)]
pub struct DisplayLine {
    stamps: [u64; DISPLAY_POINTS],
    len: usize,
}

/// The display line's points (48 intervals).
pub const DISPLAY_POINTS: usize = 49;

impl Default for DisplayLine {
    fn default() -> Self {
        Self { stamps: [0; DISPLAY_POINTS], len: 0 }
    }
}

impl DisplayLine {
    /// One Clock's stamp; a stamp earlier than the newest is a rollback and is not a point.
    pub fn push(&mut self, stamp: u64) {
        if self.len > 0 && self.stamps.get(self.len - 1).is_some_and(|newest| stamp < *newest) {
            return;
        }
        if self.len < DISPLAY_POINTS {
            if let Some(slot) = self.stamps.get_mut(self.len) {
                *slot = stamp;
            }
            self.len += 1;
        } else {
            self.stamps.rotate_left(1);
            if let Some(slot) = self.stamps.last_mut() {
                *slot = stamp;
            }
        }
    }

    /// The period (nanoseconds per tick) once the line holds all its points and they span time.
    #[must_use]
    pub fn period(&self) -> Option<f64> {
        if self.len < DISPLAY_POINTS {
            return None;
        }
        let first = *self.stamps.first()?;
        let n = DISPLAY_POINTS as f64;
        let mx = (n - 1.0) / 2.0;
        let my = self.stamps.iter().map(|s| (s - first) as f64).sum::<f64>() / n;
        let (mut sxx, mut sxy) = (0.0, 0.0);
        for (i, s) in self.stamps.iter().enumerate() {
            let (x, y) = (i as f64 - mx, (s - first) as f64 - my);
            sxx += x * x;
            sxy += x * y;
        }
        let period = sxy / sxx;
        (period.is_finite() && period > 0.0).then_some(period)
    }
}

/// The display rule's state: the shown whole BPM, when it last changed and how often.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shown {
    pub bpm: Option<u32>,
    /// The Clock stamp of the last change.
    pub at_ns: u64,
    /// Changes since the opening.
    pub changes: u64,
}

impl Shown {
    /// One Clock at `stamp_ns` with the measured period `measured` (nanoseconds per tick).
    pub fn update(&mut self, measured: Option<f64>, stamp_ns: u64) {
        let Some(bpm) = measured.map(bpm_of_period).filter(|b| b.is_finite() && *b > 0.0) else { return };
        let whole = bpm.round().clamp(1.0, f64::from(u32::MAX)) as u32;
        let change = match self.bpm {
            None => true,
            Some(shown) => (bpm - f64::from(shown)).abs() >= HYSTERESIS_BPM && stamp_ns.saturating_sub(self.at_ns) >= DISPLAY_INTERVAL_NS,
        };
        if change && self.bpm != Some(whole) {
            self.bpm = Some(whole);
            self.at_ns = stamp_ns;
            self.changes = self.changes.saturating_add(1);
        }
    }
}

/// CLOCK: what the master's pulses say about time (the maintainer's three authority domains,
/// 2026-12-16: clock, transport and arrangement position are kept apart).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Clock {
    /// The period consumers use (nanoseconds per tick): the estimate, else the held period.
    pub period_ns: Option<f64>,
    /// `period_ns` is the current estimate.
    pub estimated: bool,
    /// The measured period (the estimate, else this opening's last estimate): the display's input.
    pub measured_ns: Option<f64>,
    /// The shown tempo (the display rule).
    pub shown: Shown,
    /// Running Clocks counted since the master position's origin (known omissions included), while
    /// the master runs: the phase, with [`Clock::newest_ns`].
    pub ticks: Option<u64>,
    /// The newest Clock's stamp of this opening (host nanoseconds).
    pub newest_ns: Option<u64>,
    /// Clocks received from this opening.
    pub received: u64,
    /// Gaps in the sync lane's Clock ordinals (lost Clocks; counted only, slice 1).
    pub gaps: u64,
}

/// MASTER POSITION: the position instruction the master gave (the origin a Start or a Song
/// Position established), as transit counted it. Never transit's own arrangement position, which
/// this publication does not own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MasterPosition {
    /// The origin the running count is from (none while the master is not running).
    pub origin: Option<Position>,
    /// The `seq` of the Start that established `origin` (none: no Start did).
    pub start_seq: Option<u64>,
    /// The running anchor's identity while a usable one exists.
    pub anchor: Option<u64>,
}

impl MasterPosition {
    /// The tick of the newest running Clock (`origin` plus `ticks - 1`), when the master runs.
    #[must_use]
    pub fn newest_tick(&self, clock: &Clock) -> Option<u64> {
        let origin = self.origin?;
        Some(Reference { origin, clocks: clock.ticks? }.newest())
    }
}

/// The followed source's state as the worker published it: the three domains kept apart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FollowState {
    /// Control's source generation this state belongs to.
    pub generation: u64,
    /// The ingress input (port opening) followed.
    pub input: u64,
    pub clock: Clock,
    /// TRANSPORT: what the master's transport says, as observed.
    pub transport: Observed,
    pub master_position: MasterPosition,
}

impl FollowState {
    /// A newly opened source: nothing received yet.
    #[must_use]
    pub fn opened(generation: u64, input: u64) -> Self {
        Self { generation, input, clock: Clock::default(), transport: Observed::Stopped, master_position: MasterPosition::default() }
    }

    /// The measured tempo in beats per minute (the display's input), when there is one.
    #[must_use]
    pub fn measured_bpm(&self) -> Option<f64> {
        self.clock.measured_ns.map(bpm_of_period)
    }
}

const WORDS: usize = 15;
/// Reads a control thread tries before it gives up for this frame.
const TRIES: usize = 16;
const PRESENT: u64 = 1 << 63;

fn observed_bits(o: Observed) -> u64 {
    match o {
        Observed::Stopped => 0,
        Observed::StartPending => 1,
        Observed::ContinuePending => 2,
        Observed::Running => 3,
    }
}

fn encode(s: &FollowState) -> [u64; WORDS] {
    let (c, m) = (&s.clock, &s.master_position);
    let origin = m.origin.unwrap_or(Position { base: Base::Source, tick: 0, marked: false });
    let flags = PRESENT
        | observed_bits(s.transport)
        | u64::from(m.anchor.is_some()) << 2
        | u64::from(m.origin.is_some()) << 3
        | u64::from(origin.base == Base::Transit) << 4
        | u64::from(origin.marked) << 5
        | u64::from(m.start_seq.is_some()) << 6
        | u64::from(c.newest_ns.is_some()) << 7
        | u64::from(c.period_ns.is_some()) << 8
        | u64::from(c.estimated) << 9
        | u64::from(c.measured_ns.is_some()) << 10
        | u64::from(c.shown.bpm.is_some()) << 11
        | u64::from(c.ticks.is_some()) << 12;
    [
        flags,
        s.generation,
        s.input,
        m.anchor.unwrap_or(0),
        origin.tick,
        c.ticks.unwrap_or(0),
        m.start_seq.unwrap_or(0),
        c.newest_ns.unwrap_or(0),
        c.period_ns.unwrap_or(0.0).to_bits(),
        c.measured_ns.unwrap_or(0.0).to_bits(),
        u64::from(c.shown.bpm.unwrap_or(0)),
        c.shown.at_ns,
        c.shown.changes,
        c.received,
        c.gaps,
    ]
}

fn decode(w: [u64; WORDS]) -> Option<FollowState> {
    let flags = w[0];
    if flags & PRESENT == 0 {
        return None;
    }
    let bit = |n: u32| flags >> n & 1 == 1;
    let transport = match flags & 3 {
        1 => Observed::StartPending,
        2 => Observed::ContinuePending,
        3 => Observed::Running,
        _ => Observed::Stopped,
    };
    let origin = Position { base: if bit(4) { Base::Transit } else { Base::Source }, tick: w[4], marked: bit(5) };
    Some(FollowState {
        generation: w[1],
        input: w[2],
        clock: Clock {
            period_ns: bit(8).then(|| f64::from_bits(w[8])),
            estimated: bit(9),
            measured_ns: bit(10).then(|| f64::from_bits(w[9])),
            shown: Shown { bpm: bit(11).then_some(w[10] as u32), at_ns: w[11], changes: w[12] },
            ticks: bit(12).then_some(w[5]),
            newest_ns: bit(7).then_some(w[7]),
            received: w[13],
            gaps: w[14],
        },
        transport,
        master_position: MasterPosition { origin: bit(3).then_some(origin), start_seq: bit(6).then_some(w[6]), anchor: bit(2).then_some(w[3]) },
    })
}

/// The single-slot readout of the followed source's state.
#[derive(Default)]
pub struct Readout {
    /// Even when stable, odd while the writer is in the middle of a publication.
    seq: AtomicU64,
    words: [AtomicU64; WORDS],
}

impl Readout {
    fn write(&self, words: [u64; WORDS]) {
        let seq = self.seq.load(Ordering::Relaxed);
        self.seq.store(seq.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        for (slot, word) in self.words.iter().zip(words) {
            slot.store(word, Ordering::Relaxed);
        }
        self.seq.store(seq.wrapping_add(2), Ordering::Release);
    }

    /// Publishes `state`. Wait-free and allocation-free; only the ingress worker calls it.
    pub fn publish(&self, state: &FollowState) {
        self.write(encode(state));
    }

    /// Empties the readout (no source is followed). Only the ingress worker calls it.
    pub fn clear(&self) {
        self.write([0; WORDS]);
    }

    /// The latest state, or `None` when nothing is followed or a publication kept overlapping the
    /// read (then the next frame reads it).
    #[must_use]
    pub fn read(&self) -> Option<FollowState> {
        for _ in 0..TRIES {
            let before = self.seq.load(Ordering::Acquire);
            if before % 2 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let words: [u64; WORDS] = std::array::from_fn(|i| self.words.get(i).map_or(0, |w| w.load(Ordering::Relaxed)));
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == before {
                return decode(words);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const TICK_120: f64 = 60e9 / (24.0 * 120.0);

    #[test]
    fn a_state_reads_back_as_published_and_a_cleared_readout_reads_nothing() {
        let readout = Readout::default();
        assert_eq!(readout.read(), None, "nothing before the first publication");
        let mut state = FollowState::opened(7, 3);
        state.transport = Observed::Running;
        state.clock = Clock {
            period_ns: Some(TICK_120),
            estimated: true,
            measured_ns: Some(TICK_120 * 1.001),
            shown: Shown { bpm: Some(120), at_ns: 99, changes: 4 },
            ticks: Some(5),
            newest_ns: Some(123_456_789),
            received: 500,
            gaps: 1,
        };
        state.master_position =
            MasterPosition { origin: Some(Position { base: Base::Transit, tick: 96, marked: true }), start_seq: Some(41), anchor: Some(2) };
        readout.publish(&state);
        assert_eq!(readout.read(), Some(state));
        assert_eq!(state.master_position.newest_tick(&state.clock), Some(100), "origin 96 plus the fifth Clock");
        readout.clear();
        assert_eq!(readout.read(), None);
    }

    #[test]
    fn the_shown_tempo_needs_a_measurement_and_moves_only_past_the_hysteresis_and_the_interval() {
        let mut shown = Shown::default();
        shown.update(None, 0);
        assert_eq!(shown.bpm, None, "no measurement, nothing shown");
        shown.update(Some(TICK_120), 1_000);
        assert_eq!((shown.bpm, shown.changes), (Some(120), 1), "the first measurement is shown at once");
        // Just past a rounding edge, but inside the hysteresis: no flicker.
        shown.update(Some(60e9 / (24.0 * 120.55)), 2 * DISPLAY_INTERVAL_NS);
        assert_eq!(shown.bpm, Some(120));
        // Past the hysteresis but inside the interval since the last change: held.
        shown.update(Some(60e9 / (24.0 * 180.0)), 1_000 + DISPLAY_INTERVAL_NS - 1);
        assert_eq!(shown.bpm, Some(120));
        shown.update(Some(60e9 / (24.0 * 180.0)), 1_000 + DISPLAY_INTERVAL_NS);
        assert_eq!((shown.bpm, shown.changes, shown.at_ns), (Some(180), 2, 1_000 + DISPLAY_INTERVAL_NS));
    }
}
