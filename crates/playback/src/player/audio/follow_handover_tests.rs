//! An audio device reopen as the ingress worker and two callbacks see it: the worker's own thread and
//! queue, a fake input port, and the replaced and the replacement runtime's slot, each with a callback
//! that reads it (`follow_blocks`). The slot's one writer travels in the queue ahead of the follower
//! that publishes to it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::{FollowSlot, Step};
use super::follow_blocks::{Blocks, block_ns};
use crate::player::ingress::{FollowConfig, Worker};
use crate::player::sources;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use transit_midi_io::fake::{Fake, FakeInputPort};
use transit_midi_io::{InputConfig, InputHandle};

const MS: u64 = 1_000_000;
const ZERO: u64 = 1_000 * MS;
const TICK: u64 = 20 * MS;

#[track_caller]
fn until(ready: impl FnMut() -> bool) {
    transit_rt::testing::stall::until("the ingress worker reaching the required state", ready);
}

/// The worker with one open port, following into the first slot, and a callback playing from it.
struct Reopen {
    worker: Worker,
    port: FakeInputPort,
    _handle: InputHandle,
    input: u64,
    clocks: u64,
    replaced: Arc<FollowSlot>,
    old: Blocks,
    replacement: Arc<FollowSlot>,
    new: Blocks,
}

impl Reopen {
    fn playing() -> Self {
        let mut worker = Worker::start_unbound(Duration::from_millis(1)).unwrap();
        let fake = Fake::default();
        let key = fake.add_input("Clock");
        let (handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
        consumer.boundary().set_transport_enabled(true);
        let input = worker.attach_input(consumer, Arc::new(AtomicBool::new(false)), 0).unwrap();
        let (replaced, replacement) = (Arc::new(FollowSlot::default()), Arc::new(FollowSlot::default()));
        let (old, new) = (Blocks::new(&replaced), Blocks::new(&replacement));
        worker.set_follow_slot(Some(Arc::clone(&replaced)));
        let port = fake.input_port(&key).unwrap();
        let mut it = Self { worker, port, _handle: handle, input, clocks: 0, replaced, old, replacement, new };
        it.follow(1).unwrap();
        it.followed(1);
        until(|| it.replaced.read().is_ok_and(|s| s.is_some()));
        assert_eq!(it.old.block(ZERO - TICK), Step::Idle);
        it.start_and_two_clocks();
        until(|| ticks(&it.replaced) == Some(2));
        assert!(matches!(it.old.block(it.newest()), Step::Start(_)));
        // The replacement runtime is there; its slot is the one followers are handed over for now.
        it.worker.set_follow_slot(Some(Arc::clone(&it.replacement)));
        it
    }

    fn follow(&mut self, generation: u64) -> Result<(), &'static str> {
        self.worker.set_follow(Some(FollowConfig { input: self.input, generation, provisional_ns_per_tick: None }))
    }

    /// Waits until the worker runs the follower of `generation`: what the port sends now is its.
    fn followed(&self, generation: u64) {
        until(|| self.worker.followed().state().is_some_and(|s| s.generation == generation));
    }

    fn newest(&self) -> u64 {
        ZERO + self.clocks * TICK
    }

    fn send(&self, bytes: &[u8]) {
        assert!(self.port.deliver_at(0, self.newest(), bytes));
    }

    fn clock(&mut self) {
        self.clocks += 1;
        self.send(&[0xf8]);
    }

    fn start_and_two_clocks(&mut self) {
        self.send(&[0xfa]);
        self.clock();
        self.clock();
    }

    /// The new follower drives the replacement's callback, and nobody the replaced one's.
    fn plays_on_the_replacement_only(&mut self) {
        self.followed(2);
        until(|| self.replacement.read().is_ok_and(|s| s.is_some_and(|s| s.generation == 2)));
        assert_eq!(self.new.block(self.newest()), Step::Idle);
        self.send(&[0xfc]);
        self.start_and_two_clocks();
        until(|| ticks(&self.replacement) == Some(2));
        assert!(matches!(self.new.block(self.newest()), Step::Start(_)));
        assert_eq!(self.replaced.read(), Ok(None), "the replaced runtime's slot has no source");
        assert!(matches!(self.old.block(self.newest() + block_ns()), Step::Stop | Step::Off));
        assert_eq!(self.old.block(self.newest() + 2 * block_ns()), Step::Off);
    }
}

fn ticks(slot: &FollowSlot) -> Option<u64> {
    slot.read().ok().flatten().and_then(|s| s.clock.ticks)
}

/// The worker has the new slot's writer and still the old follower (the queue had room for the first
/// only). That follower goes on for the display; it reaches the new slot no more than the old one.
#[test]
fn the_old_follower_cannot_reach_the_replacements_slot() {
    let mut it = Reopen::playing();
    it.clock();
    until(|| ticks(&it.replaced) == Some(3));
    assert!(matches!(it.old.block(it.newest()), Step::Play(_)), "until the hand-over the old callback is followed");
    assert_eq!((it.replacement.read(), it.new.block(it.newest())), (Ok(None), Step::Off));
    // Room for one update.
    it.worker.stall(true);
    until(|| it.worker.stalled());
    for _ in 0..sources::PORTS - 1 {
        it.worker.set_buttons(Vec::new()).unwrap();
    }
    assert!(it.follow(2).is_err(), "no room for the follower");
    assert!(FollowSlot::writer(&it.replacement).is_none(), "its writer is on the way");
    it.worker.stall(false);
    until(|| it.replaced.read() == Ok(None));
    assert_eq!(it.old.block(it.newest() + block_ns()), Step::Stop, "the replaced callback sees its source go");
    it.clock();
    until(|| it.worker.followed().state().is_some_and(|s| s.clock.ticks == Some(4)));
    assert_eq!((it.replacement.read(), it.new.block(it.newest())), (Ok(None), Step::Off), "the old follower reached the new slot");
    assert_eq!((it.replaced.read(), it.old.block(it.newest())), (Ok(None), Step::Off));
    until(|| it.follow(2).is_ok());
    it.plays_on_the_replacement_only();
}

/// The queue has no room at all: the writer is given back, the old follower goes on, and the next
/// try hands both over.
#[test]
fn a_writer_a_full_queue_refuses_is_handed_over_by_a_later_try() {
    let mut it = Reopen::playing();
    it.worker.stall(true);
    until(|| it.worker.stalled());
    while it.worker.set_buttons(Vec::new()).is_ok() {}
    for _ in 0..3 {
        assert!(it.follow(2).is_err());
        assert!(FollowSlot::writer(&it.replacement).is_some(), "a refused writer is given back");
    }
    it.worker.stall(false);
    it.clock();
    until(|| ticks(&it.replaced) == Some(3));
    assert!(matches!(it.old.block(it.newest()), Step::Play(_)), "the old follower goes on");
    until(|| it.follow(2).is_ok());
    it.plays_on_the_replacement_only();
}

/// Without a reopen the slot's writer stays with the worker: another source takes it over from the one
/// followed before, and following switched off keeps it for the source followed next. The callback is
/// followed again each time.
#[test]
fn the_writer_passes_from_source_to_source_and_outlasts_following_switched_off() {
    let mut it = Reopen::playing();
    it.follow(2).unwrap();
    it.plays_on_the_replacement_only();
    for (generation, off_first) in [(3, false), (4, true)] {
        if off_first {
            it.worker.set_follow(None).unwrap();
            until(|| it.replacement.read() == Ok(None));
            assert!(FollowSlot::writer(&it.replacement).is_none(), "the worker keeps the writer");
        }
        it.follow(generation).unwrap();
        it.followed(generation);
        until(|| it.replacement.read().is_ok_and(|s| s.is_some_and(|s| s.generation == generation)));
        assert!(matches!(it.new.block(it.newest() + block_ns()), Step::Stop | Step::Idle), "source {generation} before its Start");
        it.start_and_two_clocks();
        until(|| ticks(&it.replacement) == Some(2));
        assert!(matches!(it.new.block(it.newest()), Step::Start(_)), "source {generation}");
    }
}

/// The slot's writer is still held by someone else (a fresh worker that has not ended yet): no
/// follower goes over without it, and once it is given back the next try succeeds.
#[test]
fn no_follower_is_handed_over_while_the_slots_writer_is_held() {
    let mut it = Reopen::playing();
    let held = FollowSlot::writer(&it.replacement).unwrap();
    assert!(it.follow(2).is_err());
    it.clock();
    until(|| ticks(&it.replaced) == Some(3));
    drop(held);
    it.follow(2).unwrap();
    it.plays_on_the_replacement_only();
}
