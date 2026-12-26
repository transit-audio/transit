//! Tests: the real output worker run synchronously on a fake port, for tests outside this module
//! that need what a device actually received (the playback path end to end). The test pushes into
//! the returned producer and calls [`Wire::pass`] at host times it chooses, with no thread and no
//! wall clock. A pass runs only the worker's `drain` and `send_due`: it takes no control message,
//! polls no port, reopens nothing (`open_missing`, `check_lost`), dispatches no sync and publishes
//! nothing, so a port lost to a failed send stays lost. Only successful sends are logged, each with
//! the instant it went out at.
#![allow(clippy::unwrap_used)]

use super::stepped::MidiClock;
use super::*;
use transit_midi_io::fake::Fake;
use transit_mix::PlanGeneration;

pub(in crate::player) struct Wire {
    fake: Fake,
    key: PortKey,
    worker: Worker,
    echo: Producer,
    clock: MidiClock,
    book: Arc<crate::plan_bridge::MapBook>,
}

impl Wire {
    /// A worker with one fake port, named `port` in sessions, serving `destinations` (track id,
    /// channel, offset in nanoseconds), and the playback producer feeding it.
    pub(in crate::player) fn new(port: &str, destinations: &[(u64, MidiOutChannel, i64)]) -> (Self, Producer) {
        let fake = Fake::default();
        let key = fake.add_output_anonymous(port);
        let (playback, receive_playback) = test_ring(QUEUE);
        let (echo, receive_echo) = test_ring(QUEUE);
        let (_control, receive) = mpsc::sync_channel(1);
        let mut worker = Worker::new(fake.io(), HostOrigin::default(), receive, receive_playback, receive_echo, Arc::default(), Arc::default());
        let clock = MidiClock::new(0);
        worker.clock = Some(clock.clone());
        let as_port = MidiOutPort { backend: key.backend.as_str().into(), name: key.name.clone(), ordinal: key.ordinal, id: key.id.clone() };
        worker.set_destinations(
            destinations
                .iter()
                .map(|&(track, channel, offset_ns)| Destination {
                    track: TrackId(track),
                    port: as_port.clone(),
                    channel,
                    offset_ns,
                    echo: false,
                    silent: false,
                    device: false,
                })
                .collect(),
        );
        // This harness checks order and state, not time on the wire (`chase_wire_tests` does): its port
        // takes the fast rate, so the stage 2 bound never withholds an attack the oracle requires.
        worker.ports.iter_mut().for_each(|p| p.rate = WireRate::Fast);
        (Self { fake, key, worker, echo, clock, book: Arc::default() }, playback)
    }

    /// The worker's drain and send of due messages at host time `now` (never earlier than the
    /// last): not a whole pass of its loop (no control, port polling or reopening, sync or publish).
    /// What an opening owes goes out in between, at the instants the worker asks to be woken for it.
    pub(in crate::player) fn pass(&mut self, now: u64) {
        while let Some(due) = self.worker.opening_due().map(|due| due.max(self.clock.now_ns())).filter(|&due| due < now) {
            self.clock.set(due);
            self.worker.send_openings(due);
        }
        self.clock.set(now.max(self.clock.now_ns()));
        self.worker.drain();
        self.worker.send_due();
    }

    /// Live input `bytes` echoed to `track`, sent at the next pass.
    pub(in crate::player) fn live(&mut self, track: u64, bytes: [u8; 3]) {
        let len = if matches!(bytes[0] & 0xF0, 0xC0 | 0xD0) { 2 } else { 3 };
        assert!(self.echo.push(OutEvent { kind: Kind::Message, track, bytes, len, ..OutEvent::default() }));
    }

    /// Every successful send so far, with the host instant it went out at.
    pub(in crate::player) fn log(&self) -> Vec<(u64, Vec<u8>)> {
        self.clock.sent()
    }

    /// What the fake port received, in order.
    pub(in crate::player) fn received(&self) -> Vec<Vec<u8>> {
        self.fake.sent(&self.key)
    }

    /// Another fake output port, named `name`, as a session names it (served once routed).
    pub(in crate::player) fn add_port(&mut self, name: &str) -> MidiOutPort {
        let key = self.fake.add_output_anonymous(name);
        MidiOutPort { backend: key.backend.as_str().into(), name: key.name, ordinal: key.ordinal, id: key.id }
    }

    /// The worker's destinations now (track id, port, channel; no offset), as control sends them.
    pub(in crate::player) fn route(&mut self, destinations: &[(u64, MidiOutPort, MidiOutChannel)]) {
        self.worker.set_destinations(
            destinations
                .iter()
                .map(|(track, port, channel)| Destination {
                    track: TrackId(*track),
                    port: port.clone(),
                    channel: *channel,
                    offset_ns: 0,
                    echo: false,
                    silent: false,
                    device: false,
                })
                .collect(),
        );
        self.worker.ports.iter_mut().for_each(|p| p.rate = WireRate::Fast);
    }

    /// What the fake port `port` (anonymous) received, in order.
    pub(in crate::player) fn received_on(&self, port: &MidiOutPort) -> Vec<Vec<u8>> {
        self.fake.sent(&Fake::key(&port.name, port.ordinal))
    }

    /// Control sends the destinations of the requested session.
    pub(in crate::player) fn request(&mut self, destinations: Vec<Destination>) {
        self.fast(&destinations);
        self.worker.request(destinations);
    }

    /// Control issues the plan `plan` with its session's destinations, before the audio side can
    /// adopt it.
    pub(in crate::player) fn issue(&mut self, plan: PlanGeneration, destinations: Vec<Destination>) {
        self.fast(&destinations);
        self.book.issue_destinations(plan, destinations);
        self.worker.sync.set_book(Arc::clone(&self.book));
    }

    /// The ports of `destinations` take the fast rate, as every port of this harness.
    fn fast(&mut self, destinations: &[Destination]) {
        for d in destinations {
            if !self.worker.rates.iter().any(|(p, _)| *p == d.port) {
                self.worker.rates.push((d.port.clone(), WireRate::Fast));
            }
        }
    }

    /// The note-ons withheld so far.
    pub(in crate::player) fn withheld(&self) -> u64 {
        self.worker.counters.withheld.load(Ordering::Relaxed)
    }

    /// The tracks and ports the worker reports a withheld note on, as control reads them.
    pub(in crate::player) fn withheld_on(&mut self) -> Vec<WithheldOn> {
        self.worker.publish();
        self.worker.shared.status.lock().unwrap().4.clone()
    }

    /// The first port's device is unplugged.
    pub(in crate::player) fn unplug(&self) {
        self.fake.remove_output(&self.key);
    }

    /// The first port's device is plugged in again, as the same port.
    pub(in crate::player) fn plug(&self) {
        self.fake.add_output_anonymous(&self.key.name);
    }

    /// The worker's port poll: a lost port is closed and marked missing, a returning one reopened
    /// (at the fast rate, as every port of this harness).
    pub(in crate::player) fn poll(&mut self) {
        self.worker.poll_ports();
        self.worker.ports.iter_mut().for_each(|p| p.rate = WireRate::Fast);
    }
}
