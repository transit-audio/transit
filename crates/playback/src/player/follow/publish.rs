//! The received unit's state published for readers (clock follow slice 1, checkpoint 1a; the plan's
//! `follow/publish.rs`): a `Copy` snapshot of what the ingress worker's [`Received`] keeps for the
//! followed source, and a single-slot readout to control in the readout's form (the ingress worker
//! is the only writer and never waits; a reader retries a bounded number of times and otherwise
//! says that it could not read this frame, which is not the same as nothing being followed).
//! Every word is an atomic: safe Rust, lock-free, no allocation.
//!
//! The snapshot keeps the maintainer's three authority domains apart (2026-12-16): [`Clock`] (the
//! tempo and the phase: ticks since the origin and the newest pulse's time), the master's
//! TRANSPORT as observed, and the [`MasterPosition`] instruction (the origin from a Start or a Song
//! Position). Transit's own arrangement position is not here: this publication never owns it.
//!
//! The tempo transit tracks ([`Clock::tracked_ns`]) is the same period playback uses, read as it
//! changes: no separate display line, rounding or hysteresis (the maintainer, 2026-12-16: "just
//! update the tempo display with our current tracking"); it may move in its last digits. What the
//! surfaces show is [`Clock::shown_ns`]: the same clock over the last second, refreshed four times
//! a second (the maintainer at the rig: "should probably be some smoothing on it"; display only).
//!
//! The follower publishes the same state to the audio callback's slot too
//! (`audio::follow::FollowSnapshot::of`): the display and playback read one publication.
//!
//! [`Received`]: super::received::Received

use super::received::{Base, Observed, Position, Reference, bpm_of_period};
use std::sync::atomic::{AtomicU64, Ordering, fence};

/// CLOCK: what the master's pulses say about time (the maintainer's three authority domains,
/// 2026-12-16: clock, transport and arrangement position are kept apart).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Clock {
    /// The period consumers use (nanoseconds per tick): the estimate, else the held period.
    pub period_ns: Option<f64>,
    /// `period_ns` is the current estimate.
    pub estimated: bool,
    /// The tracked period: the estimate, else this opening's last estimate (never the provisional
    /// period): `period_ns` once the unit has measured, and what the tempo field shows.
    pub tracked_ns: Option<f64>,
    /// The shown period (`follow::shown`): the last second's Clocks, refreshed at most four times a
    /// second; the unit's estimate while the window is short. Display only.
    pub shown_ns: Option<f64>,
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
    /// The `seq` of the Continue that established `origin` (none: no Continue did).
    pub continue_seq: Option<u64>,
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

    /// The tracked tempo in beats per minute (what the tempo field shows), once the unit measured.
    #[must_use]
    pub fn tracked_bpm(&self) -> Option<f64> {
        self.clock.tracked_ns.map(bpm_of_period)
    }

    /// The shown tempo in beats per minute (the tempo field, EXT's Tempo row, `midi.sync`'s
    /// `clock.bpm`): the shown period, else the tracked one.
    #[must_use]
    pub fn shown_bpm(&self) -> Option<f64> {
        self.clock.shown_ns.or(self.clock.tracked_ns).map(bpm_of_period)
    }
}

const WORDS: usize = 14;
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
        | u64::from(c.tracked_ns.is_some()) << 10
        | u64::from(c.ticks.is_some()) << 11
        | u64::from(m.continue_seq.is_some()) << 12
        | u64::from(c.shown_ns.is_some()) << 13;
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
        c.tracked_ns.unwrap_or(0.0).to_bits(),
        c.received,
        c.gaps,
        m.continue_seq.unwrap_or(0),
        c.shown_ns.unwrap_or(0.0).to_bits(),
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
            tracked_ns: bit(10).then(|| f64::from_bits(w[9])),
            shown_ns: bit(13).then(|| f64::from_bits(w[13])),
            ticks: bit(11).then_some(w[5]),
            newest_ns: bit(7).then_some(w[7]),
            received: w[10],
            gaps: w[11],
        },
        transport,
        master_position: MasterPosition {
            origin: bit(3).then_some(origin),
            start_seq: bit(6).then_some(w[6]),
            continue_seq: bit(12).then_some(w[12]),
            anchor: bit(2).then_some(w[3]),
        },
    })
}

/// What one read of the followed source's published state gave. "Nothing is followed" and "not
/// readable just now" are different answers and stay apart up to the surfaces: the first empties
/// what they show, the second leaves it as it was until a later read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FollowRead {
    /// The state the worker published last.
    State(FollowState),
    /// No source is followed.
    NothingFollowed,
    /// Nothing could be read this time: every attempt met a publication, or the side that holds
    /// the readout was busy. It says nothing about what is followed.
    NotReadableNow,
}

impl FollowRead {
    /// Tests: the state, when one was read.
    #[cfg(test)]
    pub(crate) fn state(self) -> Option<FollowState> {
        match self {
            Self::State(state) => Some(state),
            Self::NothingFollowed | Self::NotReadableNow => None,
        }
    }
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

    /// The latest state, that nothing is followed, or that neither could be read because a
    /// publication kept overlapping the read (then the next frame reads it).
    #[must_use]
    pub fn read(&self) -> FollowRead {
        for _ in 0..TRIES {
            let before = self.seq.load(Ordering::Acquire);
            if before % 2 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let words: [u64; WORDS] = std::array::from_fn(|i| self.words.get(i).map_or(0, |w| w.load(Ordering::Relaxed)));
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == before {
                return decode(words).map_or(FollowRead::NothingFollowed, FollowRead::State);
            }
        }
        FollowRead::NotReadableNow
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
        assert_eq!(readout.read(), FollowRead::NothingFollowed, "nothing before the first publication");
        let mut state = FollowState::opened(7, 3);
        state.transport = Observed::Running;
        state.clock = Clock {
            period_ns: Some(TICK_120),
            estimated: true,
            tracked_ns: Some(TICK_120),
            shown_ns: Some(TICK_120 * 1.001),
            ticks: Some(5),
            newest_ns: Some(123_456_789),
            received: 500,
            gaps: 1,
        };
        state.master_position = MasterPosition {
            origin: Some(Position { base: Base::Transit, tick: 96, marked: true }),
            start_seq: Some(41),
            continue_seq: None,
            anchor: Some(2),
        };
        readout.publish(&state);
        assert_eq!(readout.read(), FollowRead::State(state));
        assert_eq!(state.master_position.newest_tick(&state.clock), Some(100), "origin 96 plus the fifth Clock");
        readout.clear();
        assert_eq!(readout.read(), FollowRead::NothingFollowed);
    }

    /// A read that only ever meets a publication under way says so. It does not say that nothing is
    /// followed, whatever the readout held before: a state or no source.
    #[test]
    fn a_read_that_meets_only_a_publication_under_way_is_not_readable_and_is_not_nothing_followed() {
        for followed in [false, true] {
            let readout = Readout::default();
            if followed {
                readout.publish(&FollowState::opened(7, 3));
            }
            let settled = readout.seq.load(Ordering::Relaxed);
            readout.seq.store(settled + 1, Ordering::Relaxed);
            assert_eq!(readout.read(), FollowRead::NotReadableNow, "followed before: {followed}");
            readout.seq.store(settled + 2, Ordering::Relaxed);
            let after = if followed { FollowRead::State(FollowState::opened(7, 3)) } else { FollowRead::NothingFollowed };
            assert_eq!(readout.read(), after, "followed before: {followed}");
        }
    }
}
