//! MIDI Monitor taps (#91): two fixed-size SPSC rings, one per direction, that copy every
//! message the ingress worker pops (any open input port, routed or not) and every message the
//! output thread sends, for a window to show. Contract: `docs/contributing/knowledge/midi-monitor.md`.
//!
//! The producing threads (ingress worker, output thread) never allocate, lock, log or block here:
//! an event is a `Copy` struct pushed into a preallocated ring, and a full ring drops the event
//! and bumps a counter. Nothing is produced while the monitor is off. System Real-Time Clock is
//! never an event unless asked for: every attached port's Clock feeds the clock follower's
//! estimator through the sync lane (ADR 0043 amendment 2026-12-10 (2), installment 3a), whose
//! readout each port slot holds.
use super::follow::{self, DisplayState, Lock, Snapshot};
use super::sources::PORTS;
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Events each ring holds.
pub const RING: usize = 4096;
/// A port counts as sending Active Sensing when one was seen this recently.
pub const SENSING_TIMEOUT_NS: u64 = 2_000_000_000;
/// "No channel" in [`MonitorEvent::channel`].
pub const NO_CHANNEL: u8 = 0xFF;

/// Which way a message went.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dir {
    /// Received on an input port.
    #[default]
    In,
    /// Sent to an output port.
    Out,
}

/// One ring element: 24 bytes, `Copy`, no heap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MonitorEvent {
    /// Host time in nanoseconds on the runtime's [`HostOrigin`](crate::device_clock::HostOrigin).
    /// Inputs carry the callback's arrival time, outputs the time of the send.
    pub host_ns: u64,
    /// SysEx byte count (status 0xF0 only).
    pub sysex_len: u32,
    /// Bounded payload identity, unique per direction; zero means no captured bytes.
    pub sysex_id: u32,
    /// Input: the ingress input id; output: the output thread's port index. Names come from
    /// [`Report::ports`].
    pub port: u16,
    pub dir: Dir,
    /// 0..=15, or [`NO_CHANNEL`] for system messages.
    pub channel: u8,
    /// The full status byte (0xF0 for a SysEx).
    pub status: u8,
    pub data1: u8,
    pub data2: u8,
}
const _: () = assert!(std::mem::size_of::<MonitorEvent>() == 24);

impl MonitorEvent {
    /// A complete message of 1 to 3 bytes, status first. Empty input gives status 0.
    #[must_use]
    pub fn message(dir: Dir, port: u16, host_ns: u64, bytes: &[u8]) -> Self {
        let status = bytes.first().copied().unwrap_or(0);
        Self {
            host_ns,
            sysex_len: 0,
            sysex_id: 0,
            port,
            dir,
            channel: if (0x80..0xF0).contains(&status) { status & 0x0F } else { NO_CHANNEL },
            status,
            data1: bytes.get(1).copied().unwrap_or(0),
            data2: bytes.get(2).copied().unwrap_or(0),
        }
    }

    /// A SysEx of `len` bytes (not carried).
    #[must_use]
    pub fn sysex(dir: Dir, port: u16, host_ns: u64, len: u32) -> Self {
        Self { host_ns, sysex_len: len, sysex_id: 0, port, dir, channel: NO_CHANNEL, status: 0xF0, data1: 0, data2: 0 }
    }
}

/// A bounded side-ring payload. Its event remains a 24-byte element in the main ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SysEx {
    pub dir: Dir,
    pub id: u32,
    pub bytes: [u8; 64],
    pub len: u8,
}

/// What the MIDI Monitor shows of a port's received Clock (ADR 0043 amendment 2026-12-10 (2),
/// installment 3a): the displayed tempo of item 2.7 and the lock state of item 3.1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClockView {
    /// Waiting (no valid estimate in the current counting run, or the clock lost: more than one
    /// beat since the last pulse at the time of reading), Acquiring or Locked.
    pub lock: Lock,
    /// The shown tempo, 0.1 BPM. While Waiting it is the last measured tempo, if one was measured.
    pub bpm: Option<f64>,
    /// Acquiring with fewer than 25 points in the display window: shown as `(measuring)`.
    pub measuring: bool,
}

impl ClockView {
    /// The view of `snapshot` read at host time `now_ns`; `None` before the port received a Clock.
    #[must_use]
    pub fn of(snapshot: &Snapshot, now_ns: u64) -> Option<Self> {
        if snapshot.received == 0 {
            return None;
        }
        // Item 3.2: a clock lost while not playing is Waiting with the last valid tempo held.
        let lost = snapshot.expires_at().is_some_and(|at| now_ns > at);
        let lock = if lost { Lock::Waiting } else { snapshot.lock };
        Some(Self { lock, bpm: snapshot.shown, measuring: lock == Lock::Acquiring && snapshot.display == DisplayState::Measuring })
    }

    /// Whether the clock is arriving (a valid estimate that has not expired).
    #[must_use]
    pub fn live(&self) -> bool {
        self.lock != Lock::Waiting
    }
}

#[derive(Default)]
struct PortStat {
    /// The input id holding this slot; 0 when free.
    id: AtomicU64,
    /// The clock follower's latest snapshot for this input.
    clock: follow::Slot,
    /// Last Active Sensing seen, plus one (0: never).
    sensing_ns: AtomicU64,
}

/// State shared by the producers and the control side.
pub struct Shared {
    enabled: AtomicBool,
    show_clock: AtomicBool,
    dropped: [AtomicU64; 2],
    sysex_truncated: AtomicU64,
    /// Input activity for the header LED: a count of channel and system messages other than
    /// Clock and Active Sensing, and the last one's port and bytes. Updated whether or not the
    /// monitor is on.
    activity: AtomicU64,
    activity_msg: AtomicU64,
    stats: [PortStat; PORTS],
}

impl Shared {
    fn index(dir: Dir) -> usize {
        match dir {
            Dir::In => 0,
            Dir::Out => 1,
        }
    }

    /// One input message that counts as activity (never Clock or Active Sensing).
    pub(crate) fn note_activity(&self, port: u16, bytes: [u8; 3]) {
        let packed = u64::from(port) << 24 | u64::from(bytes[0]) << 16 | u64::from(bytes[1]) << 8 | u64::from(bytes[2]);
        self.activity_msg.store(packed, Ordering::Relaxed);
        self.activity.fetch_add(1, Ordering::Release);
    }

    /// Reserves a rate slot for input `id` (never 0).
    pub(crate) fn claim(&self, id: u64) -> Option<usize> {
        self.stats.iter().position(|s| s.id.compare_exchange(0, id, Ordering::AcqRel, Ordering::Relaxed).is_ok())
    }

    pub(crate) fn release(&self, slot: usize) {
        if let Some(s) = self.stats.get(slot) {
            s.clock.clear();
            s.sensing_ns.store(0, Ordering::Relaxed);
            s.id.store(0, Ordering::Release);
        }
    }

    /// The clock follower's snapshot for the input in `slot` (one per received Clock).
    pub(crate) fn publish_clock(&self, slot: usize, snapshot: &Snapshot) {
        if let Some(s) = self.stats.get(slot) {
            s.clock.publish(snapshot);
        }
    }

    pub(crate) fn publish_sensing(&self, slot: usize, host_ns: u64) {
        if let Some(s) = self.stats.get(slot) {
            s.sensing_ns.store(host_ns.saturating_add(1), Ordering::Release);
        }
    }

    /// (clock view, sensing present) of input `id` at `now_ns`.
    fn port_rate(&self, id: u64, now_ns: u64) -> (Option<ClockView>, bool) {
        let Some(s) = self.stats.iter().find(|s| s.id.load(Ordering::Acquire) == id) else { return (None, false) };
        let clock = s.clock.read().filter(|snapshot| snapshot.opening == id).and_then(|snapshot| ClockView::of(&snapshot, now_ns));
        let sensing = s.sensing_ns.load(Ordering::Acquire);
        (clock, sensing > 0 && now_ns.saturating_sub(sensing - 1) <= SENSING_TIMEOUT_NS)
    }
}

/// The producing end of one ring. Owned by the ingress worker or the output thread.
pub struct Tap {
    tx: rtrb::Producer<MonitorEvent>,
    sysex_tx: rtrb::Producer<SysEx>,
    next_sysex: u32,
    shared: Arc<Shared>,
    dir: Dir,
}

impl Tap {
    /// Whether the monitor is open. Producers skip all tap work when it is not.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.shared.enabled.load(Ordering::Relaxed)
    }

    /// Whether Clock pulses are shown as events.
    #[must_use]
    pub fn show_clock(&self) -> bool {
        self.shared.show_clock.load(Ordering::Relaxed)
    }

    /// Whether a message starting with `bytes` is an event: anything but Clock, and Clock only
    /// while Clock pulses are shown. Both taps ask, so a sent Clock follows the option as a
    /// received one does.
    #[must_use]
    pub fn admits(&self, bytes: &[u8]) -> bool {
        bytes.first() != Some(&0xF8) || self.show_clock()
    }

    /// Wait-free, no allocation. A full ring drops the event and counts it.
    pub fn push(&mut self, event: MonitorEvent) {
        if self.tx.push(event).is_err() {
            self.shared.dropped[Shared::index(self.dir)].fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Publishes a bounded prefix and its event together, or drops both. No allocation or lock.
    pub fn push_sysex(&mut self, port: u16, host_ns: u64, total: u32, bytes: &[u8]) {
        let Some(id) = self.next_sysex.checked_add(1) else {
            self.shared.dropped[Shared::index(self.dir)].fetch_add(1, Ordering::Relaxed);
            return;
        };
        if self.tx.slots() == 0 || self.sysex_tx.slots() == 0 {
            self.shared.dropped[Shared::index(self.dir)].fetch_add(1, Ordering::Relaxed);
            return;
        }
        let len = bytes.len().min(64).min(total as usize);
        let mut payload = SysEx { dir: self.dir, id, bytes: [0; 64], len: len as u8 };
        payload.bytes[..len].copy_from_slice(&bytes[..len]);
        let mut event = MonitorEvent::sysex(self.dir, port, host_ns, total);
        event.sysex_id = id;
        // Only this producer writes either ring; consumers can only make more space.
        let _ = self.sysex_tx.push(payload);
        let _ = self.tx.push(event);
        self.next_sysex = id;
    }

    /// Input capture losses before the monitor ring, accumulated once by the ingress worker.
    pub fn note_sysex_counts(&self, dropped: u64, truncated: u64) {
        self.shared.dropped[Shared::index(self.dir)].fetch_add(dropped, Ordering::Relaxed);
        self.shared.sysex_truncated.fetch_add(truncated, Ordering::Relaxed);
    }

    /// The shared state (rate slots).
    #[must_use]
    pub fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }
}

/// Whether a port is usable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PortState {
    #[default]
    Open,
    /// The open failed (held by another program, or the backend refused).
    Failed,
    /// It was open and vanished.
    Missing,
}

/// The last input message that counted as activity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    /// Messages so far; only ever grows.
    pub count: u64,
    /// The input id of the port it came from.
    pub port: u16,
    pub bytes: [u8; 3],
}

/// A port as the window lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct PortReport {
    pub state: PortState,
    /// Tracks that listen to this input (raw track ids).
    pub tracks: Vec<u64>,
    pub dir: Dir,
    pub id: u16,
    pub name: String,
    /// The received Clock's tempo and lock state; `None` before any Clock on this opening.
    pub clock: Option<ClockView>,
    /// Active Sensing seen lately.
    pub sensing: bool,
}

/// What the window reads besides the events.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub dropped_in: u64,
    pub dropped_out: u64,
    pub ports: Vec<PortReport>,
    pub sysex: Vec<SysEx>,
    pub sysex_truncated: u64,
}

/// The control side: the two consumers and the switches.
pub struct Hub {
    shared: Arc<Shared>,
    rx: RefCell<(rtrb::Consumer<MonitorEvent>, rtrb::Consumer<MonitorEvent>)>,
    sysex_rx: RefCell<(rtrb::Consumer<SysEx>, rtrb::Consumer<SysEx>)>,
    drained_sysex: RefCell<Vec<SysEx>>,
}

impl Hub {
    /// The hub, the input tap and the output tap. Everything is allocated here.
    #[must_use]
    pub fn new() -> (Self, Tap, Tap) {
        let shared = Arc::new(Shared {
            enabled: AtomicBool::new(false),
            show_clock: AtomicBool::new(false),
            dropped: Default::default(),
            sysex_truncated: AtomicU64::new(0),
            activity: AtomicU64::new(0),
            activity_msg: AtomicU64::new(0),
            stats: std::array::from_fn(|_| PortStat::default()),
        });
        let (tx_in, rx_in) = rtrb::RingBuffer::new(RING);
        let (tx_out, rx_out) = rtrb::RingBuffer::new(RING);
        let (sysex_in, payload_in) = rtrb::RingBuffer::new(RING);
        let (sysex_out, payload_out) = rtrb::RingBuffer::new(RING);
        (
            Self {
                shared: Arc::clone(&shared),
                rx: RefCell::new((rx_in, rx_out)),
                sysex_rx: RefCell::new((payload_in, payload_out)),
                drained_sysex: RefCell::new(Vec::new()),
            },
            Tap { tx: tx_in, sysex_tx: sysex_in, next_sysex: 0, shared: Arc::clone(&shared), dir: Dir::In },
            Tap { tx: tx_out, sysex_tx: sysex_out, next_sysex: 0, shared, dir: Dir::Out },
        )
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.shared.enabled.store(enabled, Ordering::Relaxed);
    }

    #[must_use]
    pub fn enabled(&self) -> bool {
        self.shared.enabled.load(Ordering::Relaxed)
    }

    pub fn set_show_clock(&self, show: bool) {
        self.shared.show_clock.store(show, Ordering::Relaxed);
    }

    /// Appends the pending events of both rings to `out`, merged by time, at most `max` per ring.
    pub fn drain(&self, out: &mut Vec<MonitorEvent>, max: usize) {
        let Ok(mut rx) = self.rx.try_borrow_mut() else { return };
        let Ok(mut payloads) = self.sysex_rx.try_borrow_mut() else { return };
        let Ok(mut drained) = self.drained_sysex.try_borrow_mut() else { return };
        drained.clear();
        let start = out.len();
        for _ in 0..max {
            let Ok(event) = rx.0.pop() else { break };
            if event.sysex_id != 0
                && let Ok(payload) = payloads.0.pop()
            {
                drained.push(payload);
            }
            out.push(event);
        }
        for _ in 0..max {
            let Ok(event) = rx.1.pop() else { break };
            if event.sysex_id != 0
                && let Ok(payload) = payloads.1.pop()
            {
                drained.push(payload);
            }
            out.push(event);
        }
        if let Some(tail) = out.get_mut(start..) {
            tail.sort_by_key(|e| e.host_ns);
        }
    }

    /// Payloads corresponding only to the last drain's events; called on control/UI.
    pub fn take_sysex(&self) -> Vec<SysEx> {
        self.drained_sysex.try_borrow_mut().map_or_else(|_| Vec::new(), |mut v| std::mem::take(&mut *v))
    }

    /// Events dropped so far on the input and output rings.
    #[must_use]
    pub fn dropped(&self) -> (u64, u64) {
        (self.shared.dropped[0].load(Ordering::Relaxed), self.shared.dropped[1].load(Ordering::Relaxed))
    }

    /// Input SysEx messages whose captured prefix was truncated, including capture-ring drops.
    #[must_use]
    pub fn sysex_truncated(&self) -> u64 {
        self.shared.sysex_truncated.load(Ordering::Relaxed)
    }

    /// The input activity counter and the last message behind it.
    #[must_use]
    pub fn activity(&self) -> Activity {
        let count = self.shared.activity.load(Ordering::Acquire);
        let m = self.shared.activity_msg.load(Ordering::Relaxed);
        Activity { count, port: (m >> 24) as u16, bytes: [(m >> 16) as u8, (m >> 8) as u8, m as u8] }
    }

    /// Clock view and Active Sensing presence of input `id` at `now_ns`.
    #[must_use]
    pub fn input_rate(&self, id: u64, now_ns: u64) -> (Option<ClockView>, bool) {
        self.shared.port_rate(id, now_ns)
    }
}

#[cfg(test)]
mod tests;
