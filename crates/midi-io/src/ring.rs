//! The input push path (backend callback) and the consumer side of the ring.

use crate::clock::host_ns_since;
use crate::event::{InputEvent, is_release};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::Thread;
use std::time::Instant;

/// How an input port is opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputConfig {
    /// Ring slots any message may use.
    pub capacity: usize,
    /// Extra ring slots only release-type messages ([`is_release`](crate::is_release)) may use:
    /// once the free space falls to this many slots, other messages are dropped (and counted in
    /// [`InputCounters::dropped`]) while releases still enter. The ring holds
    /// `capacity + release_reserve` events.
    pub release_reserve: usize,
    /// Pass active sensing (`FE`) into the ring. Off by default: most controllers send it every
    /// 300 ms and it carries nothing a DAW acts on; filtered ones are counted.
    pub pass_active_sensing: bool,
    /// Origin of [`InputEvent::host_arrival_ns`]; defaults to [`host_origin`](crate::host_origin).
    pub host_origin: Instant,
}

impl InputConfig {
    /// `capacity` general slots plus a release reserve of `max(capacity / 8, 16)` slots.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self { capacity, release_reserve: (capacity / 8).max(16), pass_active_sensing: false, host_origin: crate::host_origin() }
    }
}

impl Default for InputConfig {
    /// 1024 general slots: at the 3125 messages/s ceiling of a DIN MIDI link, about a third of a
    /// second of input with nobody draining.
    fn default() -> Self {
        Self::new(1024)
    }
}

/// A snapshot of an input port's counters. Counts are cumulative since the port opened, except
/// [`sensing_host_ns`](Self::sensing_host_ns), which is a stamp (0: none).
///
/// These independent relaxed counters are diagnostic, not a coherent sequence boundary. Use
/// [`InputBoundary::cutoff`] to cancel raw events, including offers not yet published to the ring.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputCounters {
    /// Backend callbacks received.
    pub callbacks: u64,
    /// Messages pushed into the ring.
    pub delivered: u64,
    /// Non-release messages dropped because the ring was full down to the release reserve.
    pub dropped: u64,
    /// Release-type messages dropped because the ring, reserve included, was completely full.
    pub dropped_releases: u64,
    /// SysEx messages dropped (SysEx never enters the ring).
    pub sysex_dropped: u64,
    /// Bytes of those SysEx messages, `F0` and `F7` included.
    pub sysex_bytes_dropped: u64,
    /// Completed SysEx captures lost because their bounded diagnostic ring was full.
    pub sysex_capture_dropped: u64,
    /// Completed SysEx captures longer than the retained 64-byte prefix.
    pub sysex_truncated: u64,
    /// Bytes that formed no valid message: data bytes with no running status, a message cut
    /// short by a status byte or by the end of the callback's bytes, undefined status bytes.
    pub malformed_bytes: u64,
    /// Messages filtered by configuration (active sensing).
    pub filtered: u64,
    /// Host arrival time ([`InputEvent::host_arrival_ns`] scale, this port's origin) of the last
    /// filtered active-sensing message; 0 if none. Not a count: the one field here that is a
    /// stamp, so a consumer judges sensing freshness by when the `FE` arrived, not when it looked.
    /// An `FE` stamped exactly 0 is indistinguishable from none and is treated as none.
    pub sensing_host_ns: u64,
    /// Otherwise eligible messages refused because the per-open sequence was exhausted.
    /// These take no sequence number and are not included in the ring-full drop counters.
    pub exhausted_dropped: u64,
}

#[derive(Default)]
pub(crate) struct Counters {
    callbacks: AtomicU64,
    delivered: AtomicU64,
    dropped: AtomicU64,
    dropped_releases: AtomicU64,
    sysex_dropped: AtomicU64,
    sysex_bytes_dropped: AtomicU64,
    sysex_capture_dropped: AtomicU64,
    sysex_truncated: AtomicU64,
    malformed_bytes: AtomicU64,
    filtered: AtomicU64,
    sensing_host_ns: AtomicU64,
    exhausted_dropped: AtomicU64,
}

fn bump(counter: &AtomicU64, by: u64) {
    counter.fetch_add(by, Ordering::Relaxed);
}

/// State shared by the push path, the handle, the consumer and the port watcher.
#[derive(Default)]
pub(crate) struct PortShared {
    pub(crate) counters: Counters,
    /// Exclusive offered-sequence boundary, released before ring publication. MAX is terminal.
    offered: AtomicU64,
    /// Exclusive sequence whose callback finished publishing both independent copies.
    completed: AtomicU64,
    /// Loss is sticky until control acknowledges it and captures a fresh cutoff.
    transport_lost: AtomicBool,
    /// A Clock found the sync lane full (ADR 0043 amendment 2026-12-10 (2), item 1.2). Sticky until
    /// the consumer takes it ([`InputConsumer::take_sync_loss`]).
    sync_lost: AtomicBool,
    transport_disabled: AtomicBool,
    transport_sources: crate::transport::SourceFilter,
    /// Set by a [`PortWatcher`](crate::PortWatcher) when the port leaves the backend's list.
    pub(crate) disconnected: AtomicBool,
    /// The consumer's worker thread, set once by [`InputConsumer::wake_on`]. The callback reads it
    /// lock-free and unparks the thread after publishing, so the worker never polls on a timer.
    wake: OnceLock<Thread>,
    /// Whether SysEx bytes are captured for the MIDI Monitor (#91). The callback reads it once per
    /// `F0`; with it clear the callback does only what it did before the monitor existed.
    capture_sysex: AtomicBool,
}

impl PortShared {
    pub(crate) fn snapshot(&self) -> InputCounters {
        let c = &self.counters;
        let get = |a: &AtomicU64| a.load(Ordering::Relaxed);
        InputCounters {
            callbacks: get(&c.callbacks),
            delivered: get(&c.delivered),
            dropped: get(&c.dropped),
            dropped_releases: get(&c.dropped_releases),
            sysex_dropped: get(&c.sysex_dropped),
            sysex_bytes_dropped: get(&c.sysex_bytes_dropped),
            sysex_capture_dropped: get(&c.sysex_capture_dropped),
            sysex_truncated: get(&c.sysex_truncated),
            malformed_bytes: get(&c.malformed_bytes),
            filtered: get(&c.filtered),
            sensing_host_ns: get(&c.sensing_host_ns),
            exhausted_dropped: get(&c.exhausted_dropped),
        }
    }

    pub(crate) fn is_disconnected(&self) -> bool {
        self.disconnected.load(Ordering::Acquire)
    }

    pub(crate) fn mark_disconnected(&self) {
        self.disconnected.store(true, Ordering::Release);
    }

    fn is_exhausted(&self) -> bool {
        self.offered.load(Ordering::Acquire) == u64::MAX
    }
}

/// An exclusive per-open input sequence boundary: cancel events with `event.seq < cutoff`.
///
/// Only compare with events from the same open input. Zero covers no offers; `u64::MAX` is
/// terminal and covers every possible event from that open input (MAX itself is never assigned).
pub type SeqCutoff = u64;

/// A cloneable, read-only, `Send + Sync` view of one open input's offered sequence.
///
/// Keep this on playback control while moving the [`InputConsumer`] to an ingress worker.
/// It neither owns the connection nor keeps it open. Reopening a port starts a new sequence;
/// an old boundary continues to refer to the old open input.
#[derive(Clone)]
pub struct InputBoundary {
    pub(crate) shared: Arc<PortShared>,
}

impl InputBoundary {
    /// Enable independent transport publication; musical routing and Monitor are unaffected.
    pub fn set_transport_enabled(&self, enabled: bool) {
        self.shared.transport_disabled.store(!enabled, Ordering::Release);
    }
    /// Whether independent transport publication is enabled ([`Self::set_transport_enabled`]): the
    /// input callback reads it for each offer, and a consumer can read it for each transport copy
    /// it takes, so both judge a message by the switch as it is now. One atomic load.
    #[must_use]
    pub fn transport_enabled(&self) -> bool {
        !self.shared.transport_disabled.load(Ordering::Acquire)
    }
    /// Configure raw learned-source copies on control. Capture a cutoff after a change to
    /// invalidate offers during the transition; this never executes a transport action.
    pub fn set_transport_sources(&self, sources: &[crate::TransportSource]) {
        self.shared.transport_sources.set(sources);
    }
    /// A full transport lane requires safe Stop/finalization on control. Acknowledgment
    /// clears the fault; callers must cancel all offers preceding a subsequent cutoff.
    pub fn take_transport_loss(&self) -> bool {
        self.shared.transport_lost.swap(false, Ordering::AcqRel)
    }

    /// Captures the exclusive offered-sequence cutoff with one AcqRel read-modify-write (RMW).
    ///
    /// Every event whose offer was stamped before the cutoff RMW in the stamp's modification
    /// order has `seq < cutoff`. The producer stamps with Release ordering **before** ring
    /// publication, so this covers those offers even if publication is delayed or a worker has
    /// already drained them. Offers stamped after the RMW have `seq >= cutoff`; racing offers
    /// fall on the side selected by that modification order. Drops consume sequence numbers too.
    ///
    /// The precondition for covering an offer is that its stamp precedes the RMW in that
    /// modification order (in particular, a stamp that happens-before the RMW is covered).
    /// Observing a worker's relaxed counter alone does not establish that ordering.
    /// Stop must capture this cutoff on control **before** telling the worker to cancel, and
    /// pass that captured value to the worker. Call this on control, not on the audio callback.
    ///
    /// This is per open port, not a cross-port atomic snapshot. Retain the cutoff to reject
    /// delayed publications as well as queued events; it does not imply the ring is drained.
    #[must_use]
    pub fn cutoff(&self) -> SeqCutoff {
        // Acquire alone may read an older release. An RMW must read the immediately preceding
        // modification, covering every stamp that happens-before or is coherence-ordered before
        // it. Adding zero preserves the producer's value, including the terminal MAX boundary.
        self.shared.offered.fetch_add(0, Ordering::AcqRel)
    }

    /// All sequence numbers have been assigned; playback should revoke this source.
    ///
    /// This stays true until the open input is discarded. The last valid offer (`MAX - 1`)
    /// may still publish after this becomes true. Further offers are refused and counted in
    /// [`InputCounters::exhausted_dropped`]. Reopen as a new source to resume ingress.
    #[must_use]
    pub fn is_exhausted(&self) -> bool {
        self.shared.is_exhausted()
    }
}

/// Length of the message a status byte starts; `None` for SysEx start/end and undefined bytes.
const fn message_len(status: u8) -> Option<usize> {
    match status {
        0x80..=0xBF | 0xE0..=0xEF | 0xF2 => Some(3),
        0xC0..=0xDF | 0xF1 | 0xF3 => Some(2),
        0xF6 | 0xF8 | 0xFA..=0xFC | 0xFE | 0xFF => Some(1),
        _ => None,
    }
}

/// The producer half, owned by the backend's input callback.
///
/// [`InputSink::push`] is the whole callback: it reads the clock once, splits the bytes into
/// messages and pushes each into the preallocated ring. It never allocates, locks, logs or waits.
pub(crate) struct InputSink {
    producer: rtrb::Producer<InputEvent>,
    transport: rtrb::Producer<crate::TransportEnvelope>,
    transport_framer: crate::transport::Framer,
    transport_published: u64,
    sync: crate::sync_lane::SyncProducer,
    sysex_producer: rtrb::Producer<(u64, u32, [u8; 64])>,
    sysex_prefix: [u8; 64],
    sysex_total: u32,
    sysex_host: u64,
    pub(crate) sysex_published: u64,
    /// The capture flag as read at this message's `F0`, so a message is captured whole or not at all.
    capturing: bool,
    shared: Arc<PortShared>,
    reserve: usize,
    pass_active_sensing: bool,
    origin: Instant,
    next_seq: u64,
    #[cfg(test)]
    pub(crate) before_publish: Option<Box<dyn FnMut() + Send>>,
    #[cfg(test)]
    pub(crate) after_publish: Option<Box<dyn FnMut() + Send>>,
    /// A SysEx message continues from the previous callback (WinMM delivers long SysEx in
    /// 1024-byte buffers; continuation chunks start with data bytes).
    in_sysex: bool,
}

impl InputSink {
    /// The ring and both halves for one open port.
    pub(crate) fn new(config: &InputConfig) -> (Self, InputConsumer, Arc<PortShared>) {
        let (producer, consumer) = rtrb::RingBuffer::new(config.capacity.saturating_add(config.release_reserve));
        let (transport, transport_consumer) = rtrb::RingBuffer::new(crate::TRANSPORT_CAPACITY);
        let (sysex_producer, sysex_consumer) = rtrb::RingBuffer::new(64);
        let (sync, sync_consumer) = crate::sync_lane::SyncProducer::new();
        let shared = Arc::new(PortShared::default());
        let sink = Self {
            producer,
            transport,
            transport_framer: crate::transport::Framer::default(),
            transport_published: 0,
            sync,
            sysex_producer,
            sysex_prefix: [0; 64],
            sysex_total: 0,
            sysex_host: 0,
            sysex_published: 0,
            capturing: false,
            shared: Arc::clone(&shared),
            reserve: config.release_reserve,
            pass_active_sensing: config.pass_active_sensing,
            origin: config.host_origin,
            next_seq: 0,
            #[cfg(test)]
            before_publish: None,
            #[cfg(test)]
            after_publish: None,
            in_sysex: false,
        };
        (
            sink,
            InputConsumer {
                consumer,
                transport: transport_consumer,
                sync: sync_consumer,
                sysex_consumer,
                shared: Arc::clone(&shared),
                origin: config.host_origin,
            },
            shared,
        )
    }

    /// One backend callback: `data` holds one or more messages (or a SysEx chunk) the backend
    /// observed at `backend_time_us`. Running status is honored within one callback only.
    pub(crate) fn push(&mut self, backend_time_us: u64, data: &[u8]) {
        let host = host_ns_since(self.origin);
        self.push_stamped(backend_time_us, host, data);
    }

    /// [`push`](Self::push) with the host arrival time given instead of read from the clock;
    /// the fake backend uses it so a test can stamp events deterministically.
    pub(crate) fn push_stamped(&mut self, backend_time_us: u64, host: u64, data: &[u8]) {
        let published = self.shared.counters.delivered.load(Ordering::Relaxed);
        let sysex_published = self.sysex_published;
        let transport_published = self.transport_published;
        let sync_published = self.sync.published;
        self.push_bytes(backend_time_us, host, data);
        self.shared.completed.store(self.next_seq, Ordering::Release);
        // Wake the consumer's worker after the ring holds the events (`unpark` is lock- and
        // allocation-free; a token left by an early unpark makes the next park return at once).
        if (self.shared.counters.delivered.load(Ordering::Relaxed) != published
            || self.sysex_published != sysex_published
            || self.transport_published != transport_published
            || self.sync.published != sync_published
            || self.shared.transport_lost.load(Ordering::Acquire)
            || self.shared.sync_lost.load(Ordering::Acquire))
            && let Some(thread) = self.shared.wake.get()
        {
            thread.unpark();
        }
    }

    #[cfg(test)]
    pub(crate) fn push_bytes_at(&mut self, backend_time_us: u64, data: &[u8], host: u64) {
        self.push_bytes(backend_time_us, host, data);
    }

    fn push_bytes(&mut self, backend_time_us: u64, host: u64, data: &[u8]) {
        bump(&self.shared.counters.callbacks, 1);
        let mut running: Option<u8> = None;
        let mut i = 0;
        while let Some(&b) = data.get(i) {
            if b >= 0xF8 {
                // Real-time bytes may appear anywhere, even inside other messages.
                self.real_time(b, backend_time_us, host);
                i += 1;
                continue;
            }
            if self.in_sysex {
                // Data bytes and the closing F7 belong to the SysEx; any other status ends it.
                if b < 0x80 || b == 0xF7 {
                    if let Some(mut envelope) = self.transport_framer.byte(b)
                        && let Some(seq) = self.sequence()
                    {
                        envelope.seq = seq;
                        self.offer_transport(envelope);
                    }
                    bump(&self.shared.counters.sysex_bytes_dropped, 1);
                    if self.capturing {
                        self.sysex_byte(b);
                    }
                    self.in_sysex = b != 0xF7;
                    if !self.in_sysex && self.capturing {
                        self.finish_sysex();
                    }
                    i += 1;
                    continue;
                }
                self.in_sysex = false;
                if self.capturing {
                    self.finish_sysex();
                }
            }
            if b == 0xF0 {
                bump(&self.shared.counters.sysex_dropped, 1);
                bump(&self.shared.counters.sysex_bytes_dropped, 1);
                self.in_sysex = true;
                self.transport_framer.start(host);
                self.capturing = self.shared.capture_sysex.load(Ordering::Relaxed);
                if self.capturing {
                    self.sysex_prefix = [0; 64];
                    self.sysex_total = 0;
                    self.sysex_host = host;
                    self.sysex_byte(b);
                }
                running = None;
                i += 1;
                continue;
            }
            let (status, start) = if b >= 0x80 {
                (b, i + 1)
            } else if let Some(s) = running {
                (s, i)
            } else {
                bump(&self.shared.counters.malformed_bytes, 1);
                i += 1;
                continue;
            };
            let Some(len) = message_len(status) else {
                // Undefined (F4, F5) or a stray EOX (F7).
                bump(&self.shared.counters.malformed_bytes, 1);
                running = None;
                i += 1;
                continue;
            };
            running = if status < 0xF0 { Some(status) } else { None };
            let mut bytes = [status, 0, 0];
            let mut got = 1;
            let mut j = start;
            while got < len {
                match data.get(j) {
                    Some(&d) if d < 0x80 => {
                        if let Some(slot) = bytes.get_mut(got) {
                            *slot = d;
                        }
                        got += 1;
                        j += 1;
                    }
                    Some(&d) if d >= 0xF8 => {
                        self.real_time(d, backend_time_us, host);
                        j += 1;
                    }
                    // Cut short by another status byte or by the end of the bytes.
                    _ => break,
                }
            }
            if got == len {
                self.offer(bytes, len, backend_time_us, host);
            } else {
                // No need to clear running status: the next byte is a status byte, which sets or
                // clears it itself, or the callback's bytes have ended.
                bump(&self.shared.counters.malformed_bytes, (got - usize::from(start == i)).max(1) as u64);
            }
            i = j.max(i + 1);
        }
    }

    fn sysex_byte(&mut self, byte: u8) {
        if let Some(slot) = self.sysex_prefix.get_mut(self.sysex_total as usize) {
            *slot = byte;
        }
        self.sysex_total = self.sysex_total.saturating_add(1);
    }

    fn finish_sysex(&mut self) {
        if self.sysex_total > 64 {
            bump(&self.shared.counters.sysex_truncated, 1);
        }
        if self.sysex_producer.push((self.sysex_host, self.sysex_total, self.sysex_prefix)).is_err() {
            bump(&self.shared.counters.sysex_capture_dropped, 1);
        } else {
            self.sysex_published = self.sysex_published.wrapping_add(1);
        }
    }

    fn real_time(&mut self, b: u8, backend_time_us: u64, host: u64) {
        match message_len(b) {
            Some(_) if b == 0xFE && !self.pass_active_sensing => {
                // The stamp is the FE's own arrival, so sensing freshness never depends on when
                // (or on which clock) the consumer notices the filtered count.
                self.shared.counters.sensing_host_ns.store(host, Ordering::Relaxed);
                bump(&self.shared.counters.filtered, 1);
            }
            Some(_) => self.offer([b, 0, 0], 1, backend_time_us, host),
            None => bump(&self.shared.counters.malformed_bytes, 1),
        }
    }

    fn sequence(&mut self) -> Option<u64> {
        let seq = self.next_seq;
        let Some(next_seq) = seq.checked_add(1) else {
            bump(&self.shared.counters.exhausted_dropped, 1);
            return None;
        };
        self.next_seq = next_seq;
        self.shared.offered.store(next_seq, Ordering::Release);
        Some(seq)
    }

    fn offer_transport(&mut self, envelope: crate::TransportEnvelope) {
        if self.shared.transport_disabled.load(Ordering::Acquire) || self.shared.transport_lost.load(Ordering::Acquire) {
            return;
        }
        if self.transport.push(envelope).is_err() {
            self.shared.transport_lost.store(true, Ordering::Release);
        } else {
            self.transport_published = self.transport_published.wrapping_add(1);
        }
    }

    fn offer(&mut self, bytes: [u8; 3], len: usize, backend_time_us: u64, host_arrival_ns: u64) {
        let Some(seq) = self.sequence() else { return };
        // Every Clock also goes to the port's own bounded sync lane (ADR 0043 amendment 2026-12-10
        // (2), item 1.2), whatever happens to its copy in the main ring below.
        if bytes[0] == 0xf8 && !self.sync.offer(seq, host_arrival_ns) {
            self.shared.sync_lost.store(true, Ordering::Release);
        }
        if matches!(bytes[0], 0xf2 | 0xfa..=0xfc) || self.shared.transport_sources.matches(bytes) {
            let mut wire = [0; 13];
            wire[..3].copy_from_slice(&bytes);
            self.offer_transport(crate::TransportEnvelope { bytes: wire, len: len as u8, host_arrival_ns, seq });
        }
        // This store is the offer's boundary, including offers dropped for lack of room.
        // It must precede ring publication so control can also cancel a delayed publication.
        #[cfg(test)]
        if let Some(hook) = &mut self.before_publish {
            hook();
        }
        let event = InputEvent { bytes, len: len as u8, backend_time_us, host_arrival_ns, seq };
        let release = is_release(event.message());
        let free = self.producer.slots();
        let admit = if release { free > 0 } else { free > self.reserve };
        let counters = &self.shared.counters;
        if admit && self.producer.push(event).is_ok() {
            #[cfg(test)]
            if let Some(hook) = &mut self.after_publish {
                hook();
            }
            bump(&counters.delivered, 1);
        } else if release {
            bump(&counters.dropped_releases, 1);
        } else {
            bump(&counters.dropped, 1);
        }
    }

    #[cfg(test)]
    pub(crate) fn seed_sequence(&mut self, next_seq: u64) {
        self.next_seq = next_seq;
        self.shared.offered.store(next_seq, Ordering::Release);
    }
}

/// The consumer half of an input port's ring: what the realtime side (playback's source
/// registry) reads.
///
/// `pop` is wait-free and allocation-free, so the consumer may move to the audio thread. Do not
/// drop it there: if it is the ring's last owner, dropping frees the ring.
pub struct InputConsumer {
    consumer: rtrb::Consumer<InputEvent>,
    transport: rtrb::Consumer<crate::TransportEnvelope>,
    sync: rtrb::Consumer<crate::ClockPulse>,
    sysex_consumer: rtrb::Consumer<(u64, u32, [u8; 64])>,
    shared: Arc<PortShared>,
    origin: Instant,
}

impl InputConsumer {
    /// Pop a complete transport envelope from the independent control lane.
    pub fn pop_transport(&mut self) -> Option<crate::TransportEnvelope> {
        self.transport.pop().ok()
    }

    /// Pop the oldest Clock of the port's sync lane. Wait-free and allocation-free.
    pub fn pop_clock(&mut self) -> Option<crate::ClockPulse> {
        self.sync.pop().ok()
    }

    /// The port's published horizon: every message offered with a `seq` below it is in its lane
    /// (the musical ring, the transport lane or the sync lane) or was refused there. The callback
    /// publishes it after the messages of each delivery, so a consumer that reads it first and then
    /// drains two lanes holds every message of both below it, and can apply them in one `seq`
    /// order.
    #[must_use]
    pub fn horizon(&self) -> u64 {
        self.shared.completed.load(Ordering::Acquire)
    }

    /// Whether a Clock found the sync lane full since the last call (and clear the flag). The lost
    /// Clocks also show as a gap in [`ClockPulse::ordinal`](crate::ClockPulse::ordinal).
    pub fn take_sync_loss(&self) -> bool {
        self.shared.sync_lost.swap(false, Ordering::AcqRel)
    }

    /// Scan musical input and consume transport input in shared sequence order, once per copy.
    /// Musical messages remain queued for routing. `transport` identifies an independent copy.
    /// Snapshots are bounded by the two rings and the merge does not allocate.
    pub fn scan_transport(&mut self, mut f: impl FnMut(crate::TransportEnvelope, bool)) {
        let horizon = self.shared.completed.load(Ordering::Acquire);
        let notes = self.consumer.slots();
        let buttons = self.transport.slots();
        let Ok(music) = self.consumer.read_chunk(notes) else { return };
        let Ok(control) = self.transport.read_chunk(buttons) else { return };
        let (a, b) = music.as_slices();
        let mut musical = a.iter().chain(b).take_while(|raw| raw.seq < horizon).peekable();
        let (a, b) = control.as_slices();
        let mut transport = a.iter().chain(b).take_while(|raw| raw.seq < horizon).peekable();
        let mut consumed = 0;
        while musical.peek().is_some() || transport.peek().is_some() {
            if let Some(raw) = transport.peek()
                && musical.peek().is_none_or(|note| raw.seq <= note.seq)
            {
                let raw = **raw;
                if musical.peek().is_some_and(|note| note.seq == raw.seq) {
                    musical.next();
                }
                transport.next();
                consumed += 1;
                f(raw, true);
            } else if let Some(raw) = musical.next() {
                let mut bytes = [0; 13];
                bytes[..3].copy_from_slice(&raw.bytes);
                f(crate::TransportEnvelope { bytes, len: raw.len, seq: raw.seq, host_arrival_ns: raw.host_arrival_ns }, false);
            }
        }
        control.commit(consumed);
    }

    /// Turn SysEx capture on or off. Takes effect at the next `F0`; a message already begun keeps
    /// the setting it started with.
    pub fn set_sysex_capture(&self, on: bool) {
        self.shared.capture_sysex.store(on, Ordering::Relaxed);
    }

    /// Pop a completed (or status-interrupted) diagnostic SysEx capture: first-byte host
    /// timestamp, full byte count, and first 64 bytes. Realtime bytes are excluded.
    /// This separate fixed 64-message ring never competes with playable MIDI or allocates.
    pub fn pop_sysex(&mut self) -> Option<(u64, u32, [u8; 64])> {
        self.sysex_consumer.pop().ok()
    }

    /// Ask the callback to unpark `thread` after it publishes events, so a worker can park
    /// without a timeout. Set once per open input; later calls are ignored.
    pub fn wake_on(&self, thread: Thread) {
        let _ = self.shared.wake.set(thread);
    }

    /// Host time now, in nanoseconds on this port's origin (the scale of
    /// [`InputEvent::host_arrival_ns`]).
    #[must_use]
    pub fn now_ns(&self) -> u64 {
        host_ns_since(self.origin)
    }

    /// Nanoseconds from `event`'s callback arrival to now: how long it waited for its consumer.
    #[must_use]
    pub fn age_ns(&self, event: &InputEvent) -> u64 {
        host_ns_since(self.origin).saturating_sub(event.host_arrival_ns)
    }

    /// The oldest pending event, if any.
    pub fn pop(&mut self) -> Option<InputEvent> {
        self.consumer.pop().ok()
    }

    /// The oldest pending event without removing it.
    #[must_use]
    pub fn peek(&self) -> Option<&InputEvent> {
        self.consumer.peek().ok()
    }

    /// Calls `f` on every pending event, oldest first, without removing any. Wait-free and
    /// allocation-free: a monitor reads what a router has not yet taken (or never will).
    pub fn for_each_pending(&mut self, mut f: impl FnMut(&InputEvent)) {
        let pending = self.consumer.slots();
        let Ok(chunk) = self.consumer.read_chunk(pending) else { return };
        let (first, second) = chunk.as_slices();
        first.iter().chain(second).for_each(&mut f);
    }

    /// Removes up to `n` pending events, oldest first, and returns how many went.
    pub fn discard(&mut self, n: usize) -> usize {
        let n = n.min(self.consumer.slots());
        match self.consumer.read_chunk(n) {
            Ok(chunk) => {
                chunk.commit_all();
                n
            }
            Err(_) => 0,
        }
    }

    /// Events pending. This is not an offer boundary: use [`InputBoundary::cutoff`] for that.
    #[must_use]
    pub fn len(&self) -> usize {
        self.consumer.slots()
    }

    /// No event pending.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.consumer.is_empty()
    }

    /// The port was closed (its [`InputHandle`](crate::InputHandle) dropped): no further events
    /// will arrive. Events already in the ring stay readable.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.consumer.is_abandoned()
    }

    /// A [`PortWatcher`](crate::PortWatcher) saw the port vanish. Events already in the ring stay
    /// readable; the owner should release what the port holds (F10 source revocation).
    #[must_use]
    pub fn is_disconnected(&self) -> bool {
        self.shared.is_disconnected()
    }

    /// A read-only boundary that can stay on control while this consumer moves to a worker.
    #[must_use]
    pub fn boundary(&self) -> InputBoundary {
        InputBoundary { shared: Arc::clone(&self.shared) }
    }

    /// The sequence is terminal; playback should revoke this source. See
    /// [`InputBoundary::is_exhausted`] for the last offer's possible delayed publication.
    #[must_use]
    pub fn is_exhausted(&self) -> bool {
        self.shared.is_exhausted()
    }

    /// The port's counters (atomics, readable from any thread).
    #[must_use]
    pub fn counters(&self) -> InputCounters {
        self.shared.snapshot()
    }
}
