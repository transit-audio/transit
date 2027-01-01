//! The followed source on the ingress worker (clock follow slice 1, checkpoint 1a): control names
//! the source's input (its port opening) and its source generation; the worker then feeds that
//! input's Clocks (from the sync lane) and its transport bytes (Start, Continue, Stop and Song
//! Position from the transport lane) to a [`Received`] in the port's shared `seq` order, and
//! publishes the unit's state to the readout after every pass that gave it something.
//!
//! The ordering rule: the two lanes are read at different moments of a pass, so a message is
//! applied only once every message of the port before it is known. At the start of a pass the
//! worker reads the port's published horizon (every offer below it is in its lane); the Clocks
//! drained and the transport copies scanned in that pass are kept in one preallocated list, and
//! only those below the horizon are applied, in `seq` order; the rest wait for the next pass, whose
//! horizon covers them. Stamps are arrival stamps (no event clock on main): a Clock's stamp and
//! receipt are both its `host_ns`. No Poll and no Discontinuity inputs in slice 1: a gap in the
//! Clock ordinals is counted for the diagnostics only, and a full list drops what does not fit
//! (counted with the gaps).
//!
//! The same publication also goes to the audio
//! callback's slot (`FollowSlot`) as a [`FollowSnapshot`]: one follower, one `Received`, read by
//! both the display and playback. The slot has one writer ([`FollowWriter`]); the worker owns it and
//! lends it to the follower of the source followed now. The readout has one writer too
//! ([`ReadoutWriter`]); the worker keeps it and the follower publishes through it at each pass.
//!
//! Nothing here allocates, locks or waits: the list's storage is reserved when control makes the
//! follower, and the unit does constant work per input.

use crate::player::audio::follow::{FollowSnapshot, FollowWriter, Run};
#[cfg(test)]
use crate::player::follow::publish::MasterPosition;
use crate::player::follow::publish::{FollowState, ReadoutWriter};
use crate::player::follow::received::{Input, Observed, Received};
use crate::player::follow::shown::ShownTempo;
#[cfg(test)]
use std::sync::Arc;
use transit_midi_io::{ClockPulse, SYNC_CAPACITY, TRANSPORT_CAPACITY, TransportEnvelope};

/// Control's choice of the followed source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FollowConfig {
    /// The ingress input id of the source's port opening.
    pub input: u64,
    /// Control's source generation: a new one is a new source, even on the same opening.
    pub generation: u64,
    /// Item 1.4's provisional period (nanoseconds per tick): the saved map's tempo.
    pub provisional_ns_per_tick: Option<u64>,
}

/// One message of the source, in `seq` order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    /// A Clock's sync-lane ordinal and arrival stamp.
    Clock(u64, u64),
    Instruction(Input),
}

/// The running count the callback follows (Pattern mode): begun by a Start or a Continue at its
/// first Clock (identity: that anchor), continued across a running Song Position, which gives the
/// unit's reference a new origin and anchor (`via`) while the Clocks before it stay counted
/// (`offset`). See `audio::follow::Run`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Count {
    id: u64,
    via: u64,
    origin: u64,
    start_seq: Option<u64>,
    continue_seq: Option<u64>,
    offset: u64,
    /// the arrival of the count's first Clock (where the master's start was observed).
    first_clock_ns: u64,
}

/// The followed source's follower on the ingress worker.
pub(crate) struct FollowSource {
    pub(super) config: FollowConfig,
    received: Received,
    /// Drained and scanned messages not yet applied, as (`seq`, message).
    waiting: Vec<(u64, Item)>,
    /// The port's horizon read at the start of this pass.
    horizon: u64,
    /// The ordinal of the last Clock taken from the lane (0: none yet).
    ordinal: u64,
    /// The running count the callback follows (Pattern mode; see [`Count`]).
    run: Option<Count>,
    /// The newest Song Position received: its `seq` and address (Clock ticks).
    song_position: Option<(u64, u64)>,
    /// The `seq` of a Start whose first Clock has not come yet.
    start_seq: Option<u64>,
    /// The same for a Continue.
    continue_seq: Option<u64>,
    state: FollowState,
    /// The shown tempo's window (display only).
    shown: ShownTempo,
    /// The writer of this Player's callback slot, while the worker lends it to this follower (none:
    /// the follower feeds the display only).
    writer: Option<FollowWriter>,
    /// Something was applied since the last publication.
    dirty: bool,
}

impl FollowSource {
    /// Made on control (it allocates its list here); the worker only moves it in.
    pub(in crate::player) fn new(config: FollowConfig) -> Self {
        Self {
            config,
            received: Received::open(config.provisional_ns_per_tick),
            waiting: Vec::with_capacity(SYNC_CAPACITY + TRANSPORT_CAPACITY),
            horizon: 0,
            ordinal: 0,
            run: None,
            song_position: None,
            start_seq: None,
            continue_seq: None,
            state: FollowState::opened(config.generation, config.input),
            shown: ShownTempo::default(),
            writer: None,
            dirty: true,
        }
    }

    /// From now on this follower publishes through `writer` too: to the callback slot of the Player
    /// whose worker runs it.
    pub(in crate::player) fn lend(&mut self, writer: Option<FollowWriter>) {
        self.writer = writer;
    }

    /// This follower is replaced or withdrawn: the callback sees no source until the next one
    /// publishes (the display's readout is cleared by the worker when none follows). Gives the
    /// writer back; without it this follower reaches no callback.
    pub(in crate::player) fn withdraw(&mut self) -> Option<FollowWriter> {
        let mut writer = self.writer.take()?;
        writer.clear();
        Some(writer)
    }

    /// Tempo steps the unit adopted (slice 5; tests).
    #[cfg(test)]
    pub(in crate::player) fn steps(&self) -> u64 {
        self.received.steps()
    }

    /// The start of a pass: everything the port offered below `horizon` is in its lanes now.
    pub(in crate::player) fn begin(&mut self, horizon: u64) {
        self.horizon = self.horizon.max(horizon);
    }

    fn keep(&mut self, seq: u64, item: Item) {
        if self.waiting.len() < self.waiting.capacity() {
            self.waiting.push((seq, item));
        } else {
            self.state.clock.gaps = self.state.clock.gaps.saturating_add(1);
        }
    }

    /// One Clock from the source's sync lane.
    pub(in crate::player) fn clock(&mut self, pulse: ClockPulse) {
        if pulse.ordinal != self.ordinal.wrapping_add(1) {
            self.state.clock.gaps = self.state.clock.gaps.saturating_add(1);
        }
        self.ordinal = pulse.ordinal;
        self.keep(pulse.seq, Item::Clock(pulse.ordinal, pulse.host_ns));
    }

    /// One transport copy of the source (the transport lane's): Start, Continue, Stop and Song
    /// Position are kept; anything else is not the unit's.
    pub(in crate::player) fn transport(&mut self, raw: &TransportEnvelope) {
        let input = match raw.message() {
            [0xfa] => Input::Start,
            [0xfb] => Input::Continue,
            [0xfc] => Input::Stop,
            [0xf2, lo, hi] if *lo < 0x80 && *hi < 0x80 => Input::SongPosition(u16::from(*lo) | u16::from(*hi) << 7),
            _ => return,
        };
        self.keep(raw.seq, Item::Instruction(input));
    }

    /// Applies, in `seq` order, every kept message below the horizon, then publishes when anything
    /// changed: to the display's readout through `display`, the worker's one writer of it, and to the
    /// callback slot when its writer is lent. Allocation-free (an unstable sort and a drain of the
    /// front).
    pub(in crate::player) fn apply(&mut self, display: &mut ReadoutWriter) {
        self.waiting.sort_unstable_by_key(|(seq, _)| *seq);
        let ready = self.waiting.iter().take_while(|(seq, _)| *seq < self.horizon).count();
        for i in 0..ready {
            let Some(&(seq, item)) = self.waiting.get(i) else { break };
            self.step(seq, item);
        }
        self.waiting.drain(..ready);
        if self.dirty {
            self.dirty = false;
            display.publish(&self.state);
            let snapshot = FollowSnapshot::of(&self.state, self.received.phase(), self.run(), self.song_position);
            if let Some(writer) = &mut self.writer {
                writer.publish(&snapshot);
            }
        }
    }

    /// The running count the callback follows: published while the unit's anchor is the one the
    /// count is at (none while no usable anchor exists: stopped, a stall, a break).
    fn run(&self) -> Option<Run> {
        let r = self.run.filter(|r| self.received.anchor() == Some(r.via))?;
        Some(Run {
            anchor: r.id,
            origin: r.origin,
            start_seq: r.start_seq,
            continue_seq: r.continue_seq,
            offset: r.offset,
            first_clock_ns: r.first_clock_ns,
        })
    }

    fn step(&mut self, seq: u64, item: Item) {
        let anchor = self.received.anchor();
        let before = self.received.reference();
        match item {
            Item::Clock(ordinal, stamp) => {
                let _ = self.received.apply(Input::Clock { stamp_ns: stamp, receipt_ns: stamp });
                let clock = &mut self.state.clock;
                clock.received = clock.received.saturating_add(1);
                clock.newest_ns = Some(stamp);
                if let Some(estimate) = self.received.estimate() {
                    clock.tracked_ns = Some(estimate);
                }
                clock.shown_ns = self.shown.clock(ordinal, stamp, self.received.estimate());
                // A new origin was taken at this Clock: it counts from the Start or the Continue
                // waiting for it, or from neither (a running Song Position).
                if let Some(new) = self.received.anchor().filter(|a| Some(*a) != anchor)
                    && self.run.is_none_or(|r| r.via != new)
                {
                    let (start_seq, continue_seq) = (self.start_seq.take(), self.continue_seq.take());
                    self.state.master_position.start_seq = start_seq;
                    self.state.master_position.continue_seq = continue_seq;
                    let origin = self.received.reference().map_or(0, |r| r.origin.tick);
                    // A running Song Position (no Start or Continue waited for this Clock) whose
                    // count was usable up to it: the same count runs on from the Clocks it had.
                    match (self.run.as_mut().filter(|r| Some(r.via) == anchor), before) {
                        (Some(run), Some(b)) if start_seq.is_none() && continue_seq.is_none() => {
                            run.via = new;
                            run.offset = run.offset.saturating_add(b.clocks);
                        }
                        _ => {
                            self.run = Some(Count { id: new, via: new, origin, start_seq, continue_seq, offset: 0, first_clock_ns: stamp });
                        }
                    }
                }
            }
            Item::Instruction(input) => {
                let running = self.received.observed() == Observed::Running;
                let _ = self.received.apply(input);
                match input {
                    Input::Start => (self.start_seq, self.continue_seq) = (Some(seq), None),
                    // A Continue while running changes nothing; while stopped it waits for its
                    // first Clock like a Start.
                    Input::Continue if !running => (self.start_seq, self.continue_seq) = (None, Some(seq)),
                    Input::Stop => (self.start_seq, self.continue_seq) = (None, None),
                    Input::SongPosition(_) if running => (self.start_seq, self.continue_seq) = (None, None),
                    _ => {}
                }
                if let Input::SongPosition(p) = input {
                    self.song_position = Some((seq, u64::from(p) * crate::player::follow::received::TICKS_PER_SIXTEENTH));
                }
                if self.received.observed() != Observed::Running {
                    self.state.master_position.start_seq = None;
                    self.state.master_position.continue_seq = None;
                }
            }
        }
        let reference = self.received.reference();
        // The three domains (the maintainer's boundary): clock, the master's transport as observed,
        // and the master's position instruction. Transit's arrangement position is not touched.
        self.state.clock.ticks = reference.map(|r| r.clocks);
        self.state.clock.estimated = self.received.estimate().is_some();
        self.state.clock.period_ns = self.received.estimate().or(self.received.held_period());
        self.state.transport = self.received.observed();
        self.state.master_position.origin = reference.map(|r| r.origin);
        self.state.master_position.anchor = self.received.anchor();
        self.dirty = true;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::player::follow::publish::Readout;

    /// A follower, the display's readout and the readout's writer (the worker's).
    fn source() -> (FollowSource, Readout, ReadoutWriter) {
        let readout = Readout::default();
        let display = readout.writer().unwrap();
        let config = FollowConfig { input: 3, generation: 9, provisional_ns_per_tick: None };
        (FollowSource::new(config), readout, display)
    }

    fn clock(seq: u64, ordinal: u64, host_ns: u64) -> ClockPulse {
        ClockPulse { seq, ordinal, host_ns }
    }

    fn byte(seq: u64, b: u8) -> TransportEnvelope {
        let mut bytes = [0; 13];
        bytes[0] = b;
        TransportEnvelope { bytes, len: 1, seq, host_arrival_ns: 0 }
    }

    /// The two lanes are read apart: a Clock drained before the Start that precedes it in the port's
    /// order is applied after it, and nothing at or above the horizon is applied before the next
    /// pass's horizon covers it.
    #[test]
    fn the_lanes_are_applied_in_seq_order_below_the_horizon_only() {
        let (mut f, readout, mut display) = source();
        f.begin(6);
        f.clock(clock(5, 1, 20_000_000));
        f.clock(clock(6, 2, 40_000_000));
        f.transport(&byte(4, 0xfa));
        f.apply(&mut display);
        let s = readout.read().state().unwrap();
        assert_eq!((s.generation, s.input), (9, 3));
        assert_eq!(s.transport, Observed::Running, "the Start (seq 4) first, then its first Clock (seq 5): {s:?}");
        assert_eq!((s.master_position.start_seq, s.clock.received), (Some(4), 1), "the Clock at seq 6 waits for the horizon: {s:?}");
        assert_eq!(s.master_position.origin.map(|o| o.tick), Some(0));
        assert_eq!(s.master_position.newest_tick(&s.clock), Some(0), "the first Clock after the Start is offset zero");
        f.begin(7);
        f.apply(&mut display);
        let s = readout.read().state().unwrap();
        assert_eq!((s.clock.received, s.clock.ticks), (2, Some(2)));
        assert_eq!(s.tracked_bpm().map(f64::round), Some(125.0), "two distinct stamps 20 ms apart: 125 BPM tracked: {s:?}");
    }

    /// A gap in the sync lane's ordinals is counted, not applied (no Discontinuity in slice 1), and a
    /// Stop with no later Clock is published at once.
    #[test]
    fn an_ordinal_gap_is_counted_and_a_stop_is_published_without_a_later_clock() {
        let (mut f, readout, mut display) = source();
        f.begin(10);
        f.transport(&byte(0, 0xfa));
        f.clock(clock(1, 1, 1_000_000));
        f.clock(clock(3, 3, 41_000_000));
        f.apply(&mut display);
        let s = readout.read().state().unwrap();
        assert_eq!((s.clock.gaps, s.clock.received, s.transport), (1, 2, Observed::Running), "{s:?}");
        f.transport(&byte(4, 0xfc));
        f.apply(&mut display);
        let s = readout.read().state().unwrap();
        assert_eq!((s.transport, s.master_position, s.clock.ticks), (Observed::Stopped, MasterPosition::default(), None), "{s:?}");
        assert!(s.clock.tracked_ns.is_some(), "the clock domain keeps its tempo through the master's Stop: {s:?}");
    }

    /// the callback's snapshot carries the arrival of the running count's first Clock,
    /// published with the count it belongs to; a new Start has none until its own first Clock (after
    /// a Stop, and while running), so a second take never starts from the first one's.
    #[test]
    fn the_snapshot_carries_the_first_clocks_arrival_and_every_start_renews_it() {
        use crate::player::audio::follow::FollowSlot;
        let slot = Arc::new(FollowSlot::default());
        let config = FollowConfig { input: 3, generation: 9, provisional_ns_per_tick: None };
        let mut f = FollowSource::new(config);
        let mut display = Readout::default().writer().unwrap();
        f.lend(FollowSlot::writer(&slot));
        let read = |slot: &FollowSlot| {
            let s = slot.read().unwrap().unwrap();
            (s.clock.ticks, s.clock.newest_ns, s.master.first_clock_ns)
        };
        // A Start and two Clocks in one pass: the count of two and its first Clock's arrival.
        f.transport(&byte(1, 0xfa));
        f.clock(clock(2, 1, 1_000_000_000));
        f.clock(clock(3, 2, 1_020_000_000));
        f.begin(4);
        f.apply(&mut display);
        assert_eq!(read(&slot), (Some(2), Some(1_020_000_000), Some(1_000_000_000)));
        f.clock(clock(4, 3, 1_041_000_000));
        f.begin(5);
        f.apply(&mut display);
        assert_eq!(read(&slot), (Some(3), Some(1_041_000_000), Some(1_000_000_000)), "the count runs on from its first Clock");
        // Stop, then a second Start: none until its first Clock, then that Clock's arrival.
        f.transport(&byte(5, 0xfc));
        f.transport(&byte(6, 0xfa));
        f.begin(7);
        f.apply(&mut display);
        assert_eq!(read(&slot).2, None, "a new Start waiting for its first Clock has no start time");
        f.clock(clock(7, 4, 2_000_000_000));
        f.clock(clock(8, 5, 2_020_000_000));
        f.begin(9);
        f.apply(&mut display);
        assert_eq!(read(&slot), (Some(2), Some(2_020_000_000), Some(2_000_000_000)));
        // A Start while running: from its first Clock on, that Clock's arrival.
        f.transport(&byte(9, 0xfa));
        f.clock(clock(10, 6, 2_040_000_000));
        f.begin(11);
        f.apply(&mut display);
        assert_eq!(read(&slot), (Some(1), Some(2_040_000_000), Some(2_040_000_000)), "a Start while running renews it");
    }
}
