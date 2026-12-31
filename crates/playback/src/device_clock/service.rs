//! Native clock fitting independent of UI/editor/factory progress. Only Copy
//! snapshots cross to audio; a stalled reader cannot stall fitting or its peer.
use super::{ClockReader, ClockReport, Direction, HostOrigin};
use crate::record::start::{self, edges, mapping, observed};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

pub(super) const PERIOD: Duration = Duration::from_millis(5);

/// After an invalidation (an invalid stamp, a discontinuity, a step restart), the clock is settled
/// again only once this long has passed without another.
pub const SETTLE_QUIET_NS: u64 = 1_000_000_000;
/// The clock is unsettled once no valid map has been published for this long: a fit rejected that
/// long, or a stream gone silent (a map expires 100 ms after its last callback, so silence
/// unsettles within 350 ms).
pub const SETTLE_GAP_NS: u64 = 250_000_000;

/// Whether the clock has settled, judged on the worker from every report it publishes, so a reader
/// sees one steady answer from a steady device. A map comes and goes with single fits: the fitter
/// rejects a fit whenever one callback lies more than 2 ms off its line, which a USB driver that
/// services its buffers in bunches (Focusrite USB ASIO at 64 frames: about every 3 ms) does at
/// every few callbacks with no change in the clock. So:
/// - settled once a valid map is published and no invalidation happened in the last
///   [`SETTLE_QUIET_NS`];
/// - unsettled at once on evidence: an invalidation ([`super::FitCounts::invalidations`]), the
///   worker stopping, no host time;
/// - unsettled when no valid map was published for [`SETTLE_GAP_NS`].
///
/// It changes no map: placements and the audio thread read `map` and `fitting` as before.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Settle {
    settled: bool,
    last_map: Option<u64>,
    last_invalidation: Option<u64>,
    invalidations: u64,
}

impl Settle {
    /// Judges `report`, published at worker time `now`, and writes the answer into it.
    pub(super) fn judge(&mut self, report: &mut ClockReport, now: Option<u64>) {
        let Some(now) = now else {
            self.settled = false;
            report.settled = false;
            return;
        };
        let invalidations = report.fitting.invalidations();
        if invalidations != self.invalidations {
            self.invalidations = invalidations;
            self.last_invalidation = Some(now);
        }
        if report.map.is_some() {
            self.last_map = Some(now);
        }
        let quiet = self.last_invalidation.is_none_or(|at| now.saturating_sub(at) >= SETTLE_QUIET_NS);
        let mapped = self.last_map.is_some_and(|at| now.saturating_sub(at) <= SETTLE_GAP_NS);
        // Settling needs a map now; staying settled needs one within the gap.
        self.settled = quiet && if self.settled { mapped } else { report.map.is_some() };
        report.settled = self.settled;
        report.settled_at_ns = now;
    }
}

// The pinned buffer permits Sync handles for some non-Sync payloads. Require
// the actual payload's stronger bound independently of its handle auto traits.
const _: () = {
    const fn require_copy_send_sync<T: Copy + Send + Sync>() {}
    require_copy_send_sync::<ClockReport>();
};

struct State {
    stop: AtomicBool,
    finished: Arc<AtomicBool>,
}

/// Sole consumer. Keep it on its owner, or in the main-anchored audio bundle.
/// No mutex, heap operation or unbounded retry occurs in `poll`.
pub struct SnapshotReader {
    receive: triple_buffer::Output<ClockReport>,
    state: Arc<State>,
    origin: HostOrigin,
}

impl SnapshotReader {
    pub fn poll(&mut self) -> ClockReport {
        let origin = self.origin;
        self.poll_with(|| origin.now_ns())
    }

    fn poll_with(&mut self, now: impl FnOnce() -> Option<u64>) -> ClockReport {
        // Exactly one mailbox update (one load and at most one swap in the
        // pinned dependency), followed by a Copy. Slow readers see the newest
        // publication instead of a FIFO that fills with obsolete reports.
        let mut report = *self.receive.read();
        let now = now();
        if self.state.stop.load(Ordering::Acquire) || self.state.finished.load(Ordering::Acquire) {
            report.map = None;
            report.settled = false;
        } else {
            report.map = report.map.filter(|map| now.is_some_and(|now| map.valid(map.key, now).is_ok()));
            // The worker's judgment stands while its publication is recent: a stalled worker
            // unsettles readers after the same gap as a missing map.
            report.settled &= now.is_some_and(|now| now.saturating_sub(report.settled_at_ns) <= SETTLE_GAP_NS);
        }
        report
    }
}

struct Pump {
    reader: ClockReader,
    ui: triple_buffer::Input<ClockReport>,
    audio: triple_buffer::Input<ClockReport>,
    state: Arc<State>,
    placements: rtrb::Consumer<mapping::Mapping>,
    placement: Option<mapping::Mapping>,
    /// The boundaries of the recording whose placement came last, which outlive it.
    edges: Option<edges::EdgeTimer>,
    /// The input generation's observation history for recording placement: made in `prepare` for
    /// an input lane (the control thread, before the device starts: its ring is the only
    /// allocation), fed every drained observation, a pending start pinned before each drain.
    history: Option<Box<observed::History>>,
    settle: Settle,
}

impl Pump {
    fn step(&mut self, now: impl FnOnce() -> Option<u64>) -> bool {
        if self.state.stop.load(Ordering::Acquire) {
            return false;
        }
        let now = now();
        // Main can replace a cancelled take; this fixed queue bounds all work. Taken before the
        // drain so a start already Started is pinned before the first drain that serves it.
        for _ in 0..8 {
            let Ok(mut placement) = self.placements.pop() else { break };
            self.edges = placement.take_edges();
            self.placement = Some(placement);
        }
        if let Some(edges) = &mut self.edges {
            edges.take_asked(now);
        }
        if let Some(history) = self.history.as_deref_mut() {
            let start = self.placement.as_ref().and_then(mapping::Mapping::pin_floor);
            match start.into_iter().chain(self.edges.as_ref().and_then(edges::EdgeTimer::pin_floor)).min() {
                Some(floor) => history.pin(floor),
                None => history.unpin(),
            }
        }
        let history = &mut self.history;
        let mut report = self.reader.poll_each(
            || now,
            |observation| {
                if let Some(history) = history.as_deref_mut() {
                    history.push(observation);
                }
            },
        );
        self.settle.judge(&mut report, now);
        if self.placement.as_mut().is_some_and(|placement| placement.service(self.history.as_deref(), now)) {
            self.placement = None;
        }
        if self.edges.as_mut().is_some_and(|edges| edges.service(self.history.as_deref(), now)) {
            self.edges = None;
        }
        self.ui.write(report);
        self.audio.write(report);
        true
    }
}

impl Drop for Pump {
    fn drop(&mut self) {
        self.state.finished.store(true, Ordering::Release);
        // rtrb retains unread entries until BOTH endpoints die. Return already
        // queued mappings now; InputStart's lifetime token covers a Main push
        // racing this final drain while the producer remains owned on Main.
        for _ in 0..8 {
            let Ok(placement) = self.placements.pop() else { break };
            drop(placement);
        }
    }
}

fn prepare(reader: ClockReader) -> (Pump, SnapshotReader, SnapshotReader, rtrb::Producer<mapping::Mapping>) {
    let origin = reader.inner.origin;
    let key = reader.key();
    let history = (key.direction == Direction::Input).then(|| Box::new(observed::History::for_lane(key)));
    let empty = ClockReport { map: None, publication: Default::default(), fitting: Default::default(), settled: false, settled_at_ns: 0 };
    let state = Arc::new(State { stop: AtomicBool::new(false), finished: Arc::new(AtomicBool::new(false)) });
    let (ui_send, ui_receive) = triple_buffer::triple_buffer(&empty);
    let (audio_send, audio_receive) = triple_buffer::triple_buffer(&empty);
    let (placements, receive_placements) = rtrb::RingBuffer::new(8);
    (
        Pump {
            reader,
            ui: ui_send,
            audio: audio_send,
            state: Arc::clone(&state),
            placements: receive_placements,
            placement: None,
            edges: None,
            history,
            settle: Settle::default(),
        },
        SnapshotReader { receive: ui_receive, state: Arc::clone(&state), origin },
        SnapshotReader { receive: audio_receive, state, origin },
        placements,
    )
}

/// Own on control/lifecycle, never audio. Dropping requests stop and wakes the
/// worker; it does not wait for OS scheduling or add a blocking UI join. The
/// worker owns only its bounded clock storage, never streams or plug-ins.
pub struct ClockService {
    ui: Mutex<SnapshotReader>,
    audio: Option<SnapshotReader>,
    state: Arc<State>,
    worker: std::thread::JoinHandle<()>,
    placements: rtrb::Producer<mapping::Mapping>,
    key: super::ClockKey,
}

impl ClockService {
    /// Start before the device starts. Failure leaves the caller with an explicit
    /// unavailable clock; it must not fall back to UI-driven fitting.
    pub fn start(reader: ClockReader) -> std::io::Result<Self> {
        let origin = reader.inner.origin;
        Self::start_with(reader, move || origin.now_ns(), PERIOD)
    }

    pub(super) fn start_with(reader: ClockReader, mut now: impl FnMut() -> Option<u64> + Send + 'static, period: Duration) -> std::io::Result<Self> {
        let key = reader.key();
        let (mut pump, ui, audio, placements) = prepare(reader);
        let state = Arc::clone(&pump.state);
        #[cfg(any(test, feature = "test-hooks"))]
        let gate = super::held::installed();
        let worker = std::thread::Builder::new().name("transit-device-clock".into()).spawn(move || {
            let mut step = || {
                #[cfg(any(test, feature = "test-hooks"))]
                let _passed = gate.as_ref().map(super::held::WorkerGate::hold);
                pump.step(&mut now)
            };
            while step() {
                std::thread::park_timeout(period);
            }
        })?;
        Ok(Self { ui: Mutex::new(ui), audio: Some(audio), state, worker, placements, key })
    }

    /// UI/control snapshot only; this lock is never touched by the worker or audio.
    pub fn report(&self) -> ClockReport {
        self.ui.lock().unwrap_or_else(PoisonError::into_inner).poll()
    }

    /// [`Self::report`] at host time `now_ns` (test builds: a stepped clock's time).
    #[cfg(any(test, feature = "test-hooks"))]
    pub(super) fn report_at(&self, now_ns: u64) -> ClockReport {
        self.ui.lock().unwrap_or_else(PoisonError::into_inner).poll_with(|| Some(now_ns))
    }

    pub(crate) fn key(&self) -> super::ClockKey {
        self.key
    }

    pub(crate) fn prepare_recording(&mut self, start: start::Reader) -> Result<mapping::InputStart, &'static str> {
        self.place(start, None)
    }

    /// [`Self::prepare_recording`] for one kept over its master's restarts: also who tells the input frames heard
    /// at its boundaries, at most `edges` of them.
    pub(crate) fn prepare_recording_with_edges(
        &mut self,
        start: start::Reader,
        edges: usize,
    ) -> Result<(mapping::InputStart, edges::EdgeAsker), &'static str> {
        let (timer, asker) = edges::pair(self.key, edges, Arc::clone(&self.state.finished));
        self.place(start, Some(timer)).map(|input_start| (input_start, asker))
    }

    fn place(&mut self, start: start::Reader, edges: Option<edges::EdgeTimer>) -> Result<mapping::InputStart, &'static str> {
        if self.is_finished() || self.key.direction != super::Direction::Input {
            return Err("recording input clock is unavailable");
        }
        let (mut placement, reader) = mapping::pair(start, self.key);
        if let Some(edges) = edges {
            placement = placement.with_edges(edges);
        }
        self.placements.push(placement).map_err(|_| "input clock preparation queue is full")?;
        self.worker.thread().unpark();
        Ok(reader.with_lifetime(Arc::clone(&self.state.finished)))
    }

    /// Transfer the separate bounded consumer to the main-anchored audio state.
    /// Taking it does not change UI reporting, and may happen only once.
    pub fn take_audio_reader(&mut self) -> Option<SnapshotReader> {
        self.audio.take()
    }

    pub fn request_stop(&self) {
        self.state.stop.store(true, Ordering::Release);
        self.worker.thread().unpark();
    }

    /// A lifecycle owner may use this to observe completion without waiting.
    pub fn is_finished(&self) -> bool {
        self.worker.is_finished()
    }
}

impl Drop for ClockService {
    fn drop(&mut self) {
        self.request_stop();
        // JoinHandle drop detaches. The stop token wakes the bounded worker; no
        // device handle, plug-in owner or UI callback has been moved into it.
    }
}

#[cfg(test)]
pub(crate) mod replay871;
#[cfg(test)]
mod tests;

#[cfg(any(test, feature = "test-hooks"))]
pub mod testing;
