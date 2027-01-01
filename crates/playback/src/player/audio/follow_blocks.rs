//! Test support: the ingress worker's follower and the callback's follow state at block boundaries,
//! without a device, a session or a clock. [`Worker`] is the writer (the real follower, which can be
//! moved to another thread), [`Blocks`] the reader: [`Follow::step`] as `Audio::follow_boundary`
//! calls it, with the presentation time the test names. For what the callback does with a snapshot;
//! what is heard is `follow_tests`' harness.
#![allow(clippy::expect_used)]

use super::follow::{Follow, FollowSlot, Step};
use crate::player::follow::publish::{Readout, ReadoutWriter};
use crate::player::follow::received::TICKS_PER_SIXTEENTH;
use crate::player::ingress::follow_source::{FollowConfig, FollowSource};
use std::sync::Arc;
use transit_midi_io::{ClockPulse, TransportEnvelope};

pub(super) const FRAMES: usize = 256;
pub(super) const NS_PER_FRAME: f64 = 1e9 / 48_000.0;
/// Session samples per Clock tick: a 120 BPM session at 48 kHz.
const SAMPLES_PER_TICK: f64 = 1_000.0;

/// A block's length in nanoseconds.
pub(super) fn block_ns() -> u64 {
    (FRAMES as f64 * NS_PER_FRAME) as u64
}

/// The followed source on the ingress worker: what a port's driver offers, and one pass at a time.
pub(super) struct Worker {
    source: FollowSource,
    /// The writer of the display's readout, which nothing here reads.
    display: ReadoutWriter,
    seq: u64,
    ordinal: u64,
}

impl Worker {
    /// A newly opened source, as control hands one over: `input` is the port's opening, `generation`
    /// the source generation, `provisional_ns` the saved tempo's period.
    pub(super) fn open(slot: &Arc<FollowSlot>, input: u64, generation: u64, provisional_ns: Option<u64>) -> Self {
        let config = FollowConfig { input, generation, provisional_ns_per_tick: provisional_ns };
        let mut source = FollowSource::new(config);
        source.lend(Some(FollowSlot::writer(slot).expect("the follower before it was let go")));
        let display = Readout::default().writer().expect("a new readout has no writer yet");
        Self { source, display, seq: 0, ordinal: 0 }
    }

    pub(super) fn clock(&mut self, at: u64) -> &mut Self {
        self.seq += 1;
        self.ordinal += 1;
        self.source.clock(ClockPulse { seq: self.seq, ordinal: self.ordinal, host_ns: at });
        self
    }

    /// A Clock the full sync lane refused: it has its place in the port's order and its ordinal, and
    /// the worker never sees it.
    pub(super) fn dropped_clock(&mut self) -> &mut Self {
        self.seq += 1;
        self.ordinal += 1;
        self
    }

    fn message(&mut self, message: &[u8]) -> &mut Self {
        self.seq += 1;
        let mut bytes = [0; 13];
        for (to, from) in bytes.iter_mut().zip(message) {
            *to = *from;
        }
        self.source.transport(&TransportEnvelope { bytes, len: message.len() as u8, seq: self.seq, host_arrival_ns: 0 });
        self
    }

    pub(super) fn start(&mut self) -> &mut Self {
        self.message(&[0xfa])
    }

    pub(super) fn resume(&mut self) -> &mut Self {
        self.message(&[0xfb])
    }

    pub(super) fn stop(&mut self) -> &mut Self {
        self.message(&[0xfc])
    }

    /// A Song Position at this Clock tick (a multiple of a sixteenth).
    pub(super) fn song_position(&mut self, tick: u64) -> &mut Self {
        let sixteenth = tick / TICKS_PER_SIXTEENTH;
        self.message(&[0xf2, (sixteenth & 0x7f) as u8, (sixteenth >> 7 & 0x7f) as u8])
    }

    /// One worker pass over everything offered so far: applied in order, then published once.
    pub(super) fn pass(&mut self) {
        self.source.begin(self.seq + 1);
        self.source.apply(&mut self.display);
    }

    /// The worker lets this follower go (another source, or none).
    pub(super) fn withdraw(mut self) {
        self.source.withdraw();
    }
}

/// The callback's follow state, stepped one block boundary at a time.
pub(super) struct Blocks {
    pub(super) follow: Follow,
    pub(super) playing: bool,
}

impl Blocks {
    pub(super) fn new(slot: &Arc<FollowSlot>) -> Self {
        Self { follow: Follow::with_slot(Some(Arc::clone(slot))), playing: false }
    }

    /// One block whose first frame is presented at `t`; the transport does what the step says.
    pub(super) fn block(&mut self, t: u64) -> Step {
        let sample_of = |q: f64| q * SAMPLES_PER_TICK;
        self.follow.frames = FRAMES;
        self.follow.wrap_to = None;
        let step = self.follow.step(self.playing, Some(t), FRAMES, NS_PER_FRAME, sample_of);
        match step {
            Step::Start(_) => {
                self.playing = true;
                self.follow.first_span(FRAMES, sample_of);
            }
            Step::Stop => self.playing = false,
            Step::Off | Step::Idle | Step::Play(_) => {}
        }
        self.follow.join = false;
        step
    }

    /// A block at `t` that a local Play reached.
    pub(super) fn play_block(&mut self, t: u64) -> Step {
        self.follow.join = true;
        self.block(t)
    }
}

/// A source, its slot and the callback that reads it.
pub(super) fn followed() -> (Arc<FollowSlot>, Worker, Blocks) {
    let slot = Arc::new(FollowSlot::default());
    let worker = Worker::open(&slot, 1, 1, None);
    let blocks = Blocks::new(&slot);
    (slot, worker, blocks)
}
