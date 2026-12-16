//! THIN FEED, REPLACED BY CHECKPOINT 1a's PUBLICATION AT MERGE (`ingress/follow_source.rs` and
//! `follow/publish.rs` in the 1a worktree): the followed source's Clocks and transport bytes on the
//! ingress worker into a [`Received`] and the callback's [`FollowSlot`], so a rig build runs end to
//! end before 1a lands (clock follow slice 1, checkpoint 1b; feature `clock-follow-rig`).
//!
//! Each pass of the worker gives the feed the source's Clocks drained from its sync lane, then the
//! transport copies scanned from its transport lane, then the Clocks drained once more; the feed
//! applies them in `seq` order. The second drain is the ordering rule without a published horizon:
//! the port publishes in `seq` order across its lanes, so a Clock that precedes a scanned Start in
//! the port's order was in the sync lane before the Start was scanned and is drained before the feed
//! applies. Stamps are arrival stamps (`host_ns`, the runtime's host origin, the callback's
//! timebase). No provisional period (the held period comes from this opening's own Clocks).
//!
//! Nothing here allocates, locks or waits after construction (on control).

use crate::player::audio::follow::{ClockDomain, FollowSlot, FollowSnapshot, MasterPosition, MasterTransport};
use crate::player::follow::received::{Input, Observed, Received};
use std::sync::Arc;
use transit_midi_io::{ClockPulse, SYNC_CAPACITY, TRANSPORT_CAPACITY, TransportEnvelope};

/// Which input is followed, and under which source generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeedConfig {
    /// The ingress input id (port opening) of the source.
    pub input: u64,
    /// Control's source generation.
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    Clock(u64),
    Instruction(Input),
}

/// The followed source's feed on the ingress worker.
pub(crate) struct FollowFeed {
    pub(super) config: FeedConfig,
    received: Received,
    items: Vec<(u64, Item)>,
    /// The `seq` of a Start waiting for its first Clock, then of the Start that set the origin.
    start_seq: Option<u64>,
    origin_start: Option<u64>,
    /// The same for a Continue.
    continue_seq: Option<u64>,
    origin_continue: Option<u64>,
    slot: Arc<FollowSlot>,
    dirty: bool,
}

impl FollowFeed {
    /// Made on control (its list is reserved here).
    pub(crate) fn new(config: FeedConfig, slot: Arc<FollowSlot>) -> Self {
        Self {
            config,
            received: Received::open(None),
            items: Vec::with_capacity(2 * SYNC_CAPACITY + TRANSPORT_CAPACITY),
            start_seq: None,
            origin_start: None,
            continue_seq: None,
            origin_continue: None,
            slot,
            dirty: true,
        }
    }

    fn keep(&mut self, seq: u64, item: Item) {
        if self.items.len() < self.items.capacity() {
            self.items.push((seq, item));
        }
    }

    /// One Clock of the source.
    pub(crate) fn clock(&mut self, pulse: ClockPulse) {
        self.keep(pulse.seq, Item::Clock(pulse.host_ns));
    }

    /// One transport copy of the source: Start, Continue, Stop and Song Position.
    pub(crate) fn transport(&mut self, raw: &TransportEnvelope) {
        let input = match raw.message() {
            [0xfa] => Input::Start,
            [0xfb] => Input::Continue,
            [0xfc] => Input::Stop,
            [0xf2, lo, hi] if *lo < 0x80 && *hi < 0x80 => Input::SongPosition(u16::from(*lo) | u16::from(*hi) << 7),
            _ => return,
        };
        self.keep(raw.seq, Item::Instruction(input));
    }

    /// The feed is withdrawn: the callback sees no source.
    pub(crate) fn withdraw(&self) {
        self.slot.clear();
    }

    /// Applies what this pass kept, in `seq` order, and publishes when anything changed.
    pub(crate) fn apply(&mut self) {
        self.items.sort_unstable_by_key(|(seq, _)| *seq);
        for i in 0..self.items.len() {
            let Some(&(seq, item)) = self.items.get(i) else { break };
            self.step(seq, item);
        }
        self.items.clear();
        if std::mem::take(&mut self.dirty) {
            self.slot.publish(&self.snapshot());
        }
    }

    fn step(&mut self, seq: u64, item: Item) {
        let before = self.received.anchor();
        match item {
            Item::Clock(stamp) => {
                let _ = self.received.apply(Input::Clock { stamp_ns: stamp, receipt_ns: stamp });
                if self.received.anchor().is_some() && self.received.anchor() != before {
                    self.origin_start = self.start_seq.take();
                    self.origin_continue = self.continue_seq.take();
                }
            }
            Item::Instruction(input) => {
                let _ = self.received.apply(input);
                match input {
                    Input::Start => (self.start_seq, self.continue_seq) = (Some(seq), None),
                    // A Continue while running changes nothing in the unit; while stopped it waits
                    // for its first Clock like a Start.
                    Input::Continue if !matches!(self.received.observed(), Observed::Running) => {
                        (self.start_seq, self.continue_seq) = (None, Some(seq));
                    }
                    Input::Continue => {}
                    Input::Stop | Input::SongPosition(_) => (self.start_seq, self.continue_seq) = (None, None),
                    _ => {}
                }
                if self.received.observed() != Observed::Running {
                    self.origin_start = None;
                    self.origin_continue = None;
                }
            }
        }
        self.dirty = true;
    }

    /// The three domains, apart.
    fn snapshot(&self) -> FollowSnapshot {
        let view = self.received.view();
        let transport = match view.observed {
            Observed::Stopped => MasterTransport::Stopped,
            Observed::StartPending | Observed::ContinuePending => MasterTransport::Pending,
            Observed::Running => MasterTransport::Running,
        };
        FollowSnapshot {
            generation: self.config.generation,
            clock: ClockDomain { ticks: view.reference.map(|r| r.clocks), newest_ns: view.phase.map(|p| p.stamp_ns), period_ns: view.period_ns },
            transport,
            master: MasterPosition {
                origin: view.reference.map(|r| r.origin.tick),
                start_seq: self.origin_start,
                continue_seq: self.origin_continue,
                anchor: view.anchor,
            },
        }
    }
}

/// Control's side of the thin feed (also replaced at merge): hands the worker a feed for the
/// in-force sync source's opening, and logs what the rig needs to see without a person at the
/// screen: a line at each change of the master's transport and of transit's starts and stops, and
/// one a second while a source is followed.
#[derive(Default)]
pub(crate) struct RigLink {
    handed: Option<FeedConfig>,
    last: Option<(MasterTransport, u64, u64, crate::player::audio::follow::Why)>,
    logged: Option<std::time::Instant>,
}

impl RigLink {
    /// Control thread, every Native service: `config` is the in-force source's opening and
    /// generation. `hand` sends a feed (or none) to the worker; on a full queue it is retried at
    /// the next service.
    pub(crate) fn service(&mut self, config: Option<FeedConfig>, hand: impl FnOnce(Option<FollowFeed>) -> Result<(), &'static str>) {
        let Some(slot) = crate::player::audio::follow::rig_slot() else { return };
        if self.handed != config {
            let feed = config.map(|c| FollowFeed::new(c, Arc::clone(&slot)));
            if hand(feed).is_ok() {
                log::info!("clock follow (rig): following {config:?}");
                self.handed = config;
            }
        }
        if self.handed.is_none() {
            return;
        }
        let snapshot = slot.read().ok().flatten();
        let rendered = slot.rendered();
        let key = (snapshot.map_or(MasterTransport::Stopped, |s| s.transport), rendered.starts, rendered.stops, rendered.why);
        let second = self.logged.is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(1));
        if self.last != Some(key) || second {
            self.last = Some(key);
            self.logged = Some(std::time::Instant::now());
            let tick = snapshot.and_then(|s| s.clock.ticks).map_or(-1, |n| n as i64 - 1);
            let bpm = snapshot.and_then(|s| s.clock.period_ns).map_or(0.0, |p| 60e9 / (24.0 * p));
            log::info!(
                "clock follow (rig): master {:?} origin {} gen {} tick {tick} tempo {bpm:.2} BPM; callback gen {} blocks {} why {:?} presentation {:?} t-pulse {:.3} ms; transit starts {} stops {} position {:.2} ticks rate {:.6} ticks/frame phase error {:.3} ticks",
                key.0,
                snapshot.map_or_else(
                    || "none".to_owned(),
                    |s| match (s.master.start_seq, s.master.continue_seq) {
                        (Some(seq), _) => format!("Start(seq {seq})"),
                        (None, Some(seq)) => format!("Continue(seq {seq})"),
                        (None, None) if s.master.origin.is_some() => "SongPosition".to_owned(),
                        _ => "none".to_owned(),
                    }
                ),
                snapshot.map_or(0, |s| s.generation),
                rendered.generation,
                rendered.blocks,
                rendered.why,
                rendered.presentation,
                rendered.since_pulse_ns as f64 / 1e6,
                rendered.starts,
                rendered.stops,
                rendered.q,
                rendered.v_seg,
                rendered.error
            );
        }
    }
}
