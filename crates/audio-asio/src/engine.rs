//! The work of one buffer switch, in safe code over the plane traits of [`crate::convert`], so it
//! runs on plain vectors in tests: stamps, conversion, the render and capture callbacks, counters
//! and the delivery of driver events as stream errors. [`crate::callback`] calls it from the
//! driver's thread with the real buffers; nothing here allocates, locks or formats text after open.
//!
//! **Stamps.** The backend clock domain is the driver's sample position (`samplePosition` of the
//! time info, or `getSamplePosition` on the `bufferSwitch` path), in nanoseconds at the nominal
//! rate, anchored once per driver start to the QPC read at the first callback that carried a valid
//! position. Both directions share that anchor, so their frame times are comparable to the frame
//! (what the loopback calibration subtracts). The host time of a block is the QPC read at callback
//! entry, mapped to the stream's `HostOrigin` through the `(QPC, Instant)` pair the stream captured
//! at its `start()` (`relative_ns`, as `transit-audio-wasapi` does). The driver's `systemTime` is not
//! the host stamp: it is a clock of the driver's choosing, often `timeGetTime` with millisecond
//! grain; its smallest step is recorded as a diagnostic only ([`Engine::system_time_step_ns`]).
//! Quality: `BackendEstimate` with a valid position (`Measured` under a calibration), `Arrival`
//! (the QPC arrival as the backend time too) without one.
//!
//! Frame times: a render block's first frame is presented `getLatencies` output frames after the
//! buffer switch, a capture block's first frame was captured `getLatencies` input frames before it
//! (the SDK's latencies count from the buffer switch and include the buffer). A calibration is the
//! whole loop, measured by a click in sample positions (the output frame at position `p` comes
//! back at input position `p + round trip`; known issue K31: the driver's figures are close by
//! position but unverified per driver and phase, and the measured loop replaces them). Under one,
//! the capture frame time is the callback plus the output
//! figure minus the round trip, so an output frame and the input frame it comes back as carry the
//! same time and the input figure is not used. A calibration can be replaced while the stream
//! runs ([`SideShared::set_calibration`]); the next stamp of that direction is then invalid.
#![deny(clippy::disallowed_macros, clippy::disallowed_methods)]

use crate::convert::{InputPlanes, OutputPlanes, PlanarSink, PlanarSource, Wire, silence};
use crate::stats::{DriverEvents, LoopStats};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use transit_audio_backend::{
    Calibration, CaptureBlock, CaptureCallback, ErrorCallback, Format, Quality, RenderBlock, RenderCallback, Stamp, StreamError,
};

/// The life of one direction, published by the control side and read by the callback.
pub(crate) const OPENED: u8 = 0;
pub(crate) const STARTED: u8 = 1;
pub(crate) const STOPPED: u8 = 2;
/// The stream was dropped; its callback stays allocated (never called) until the driver stops.
pub(crate) const DETACHED: u8 = 3;

/// What the control side and the callback share for one direction.
pub(crate) struct SideShared {
    pub(crate) state: AtomicU8,
    /// A buffer switch is inside this direction's part (set before it reads `state`, cleared after
    /// the user callback returned): what [`SideShared::quiesce`] waits for.
    in_switch: AtomicBool,
    /// The owner asked for a stop from inside a driver callback: the direction is already
    /// [`STOPPED`], and the host thread finishes the stop (the driver's `stop` when it was the last).
    stop_requested: AtomicBool,
    /// The `(QPC in 100 ns, host-origin ns)` pair of the stream's `start()`, written before
    /// `state` becomes [`STARTED`] (release) and read after it is seen (acquire).
    origin_qpc: AtomicU64,
    origin_ns: AtomicI64,
    /// A calibration the control side set while the stream runs ([`SideShared::set_calibration`]):
    /// the round trip and its bound in ns ([`NO_CALIBRATION`] for none), taken by the next buffer
    /// switch when `calibration_changed` is set.
    calibration_ns: AtomicU64,
    calibration_bound_ns: AtomicU64,
    calibration_changed: AtomicBool,
    /// A calibration was refused because its loop is shorter than the driver's output figure (the
    /// input would be placed after its own callback): the stamps used the driver's figures.
    calibration_rejected: AtomicBool,
    pub(crate) stats: LoopStats,
}

/// `SideShared::calibration_ns` of no calibration.
const NO_CALIBRATION: u64 = u64::MAX;

impl SideShared {
    pub(crate) fn new(events: Arc<DriverEvents>) -> Self {
        Self {
            state: AtomicU8::new(OPENED),
            in_switch: AtomicBool::new(false),
            stop_requested: AtomicBool::new(false),
            origin_qpc: AtomicU64::new(0),
            origin_ns: AtomicI64::new(0),
            calibration_ns: AtomicU64::new(NO_CALIBRATION),
            calibration_bound_ns: AtomicU64::new(0),
            calibration_changed: AtomicBool::new(false),
            calibration_rejected: AtomicBool::new(false),
            stats: LoopStats::new(events),
        }
    }

    /// The buffer switch enters this direction: marks it in flight, then reads whether it is
    /// started. Both are `SeqCst`, as are the control side's state change and its read of the mark
    /// in [`SideShared::quiesce`], so either the switch sees the stop or the stop sees the switch.
    fn enter(&self) -> bool {
        self.in_switch.store(true, Ordering::SeqCst);
        self.state.load(Ordering::SeqCst) == STARTED
    }

    fn leave(&self) {
        self.in_switch.store(false, Ordering::SeqCst);
    }

    /// Control side, after this direction's state left [`STARTED`] (with `SeqCst`): waits until no
    /// buffer switch is inside its callback, so none runs after `stop()` or a drop returns while
    /// the other direction keeps the driver running. Returns false if one did not leave within
    /// `limit` (a callback that blocks; logged by the caller).
    pub(crate) fn quiesce(&self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        while self.in_switch.load(Ordering::SeqCst) {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::yield_now();
        }
        true
    }

    /// Publishes the origin pair, then the started state. False when the stream was not just opened.
    pub(crate) fn start(&self, origin_qpc_100ns: u64, origin_ns: i64) -> bool {
        if self.state.load(Ordering::Acquire) != OPENED {
            return false;
        }
        self.origin_qpc.store(origin_qpc_100ns, Ordering::Relaxed);
        self.origin_ns.store(origin_ns, Ordering::Relaxed);
        self.state.compare_exchange(OPENED, STARTED, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    pub(crate) fn state(&self) -> u8 {
        self.state.load(Ordering::Acquire)
    }

    /// A stop asked for from inside a driver callback, where waiting for the host thread (or the
    /// driver's `stop`) would re-enter the driver: the direction leaves [`STARTED`] at once, so no
    /// later buffer switch calls it, and the stop is left to the host thread
    /// ([`SideShared::take_stop_request`]). Never blocks or allocates.
    pub(crate) fn request_stop(&self) {
        let _ = self.state.compare_exchange(OPENED, STOPPED, Ordering::SeqCst, Ordering::SeqCst);
        let _ = self.state.compare_exchange(STARTED, STOPPED, Ordering::SeqCst, Ordering::SeqCst);
        self.stop_requested.store(true, Ordering::SeqCst);
    }

    /// Host thread: whether a stop from inside a callback is waiting to be finished (cleared).
    pub(crate) fn take_stop_request(&self) -> bool {
        self.stop_requested.swap(false, Ordering::SeqCst)
    }

    fn origin(&self) -> (u64, i64) {
        (self.origin_qpc.load(Ordering::Relaxed), self.origin_ns.load(Ordering::Relaxed))
    }

    /// Control side: the stamps of this direction use `calibration` from the next buffer switch
    /// on (the app measured the loop while the stream runs). Never blocks.
    pub(crate) fn set_calibration(&self, calibration: Option<Calibration>) {
        let (round_trip, bound) = calibration.map_or((NO_CALIBRATION, 0), |c| (c.round_trip_ns.min(NO_CALIBRATION - 1), c.uncertainty_ns));
        self.calibration_ns.store(round_trip, Ordering::Relaxed);
        self.calibration_bound_ns.store(bound, Ordering::Relaxed);
        self.calibration_changed.store(true, Ordering::Release);
    }

    /// Whether a calibration of this direction was refused as impossible (control side, for a
    /// warning).
    pub(crate) fn calibration_rejected(&self) -> bool {
        self.calibration_rejected.load(Ordering::Relaxed)
    }

    /// Callback side: the calibration set since the last call, if one was.
    fn take_calibration(&self) -> Option<Option<Calibration>> {
        if !self.calibration_changed.swap(false, Ordering::Acquire) {
            return None;
        }
        let round_trip_ns = self.calibration_ns.load(Ordering::Relaxed);
        let uncertainty_ns = self.calibration_bound_ns.load(Ordering::Relaxed);
        Some((round_trip_ns != NO_CALIBRATION).then_some(Calibration { round_trip_ns, uncertainty_ns }))
    }
}

/// `getLatencies`, in frames, refetched on `kAsioLatenciesChanged`.
#[derive(Default)]
pub(crate) struct Latencies {
    pub(crate) input: AtomicU32,
    pub(crate) output: AtomicU32,
}

/// A QPC reading in 100 ns units as signed nanoseconds in the host origin (as in
/// `transit-audio-wasapi`'s `render_loop.rs`).
pub(crate) fn relative_ns(qpc_100ns: u64, origin_qpc: u64, origin_ns: i64) -> i64 {
    let since = (i128::from(qpc_100ns) - i128::from(origin_qpc)) * 100;
    i64::try_from(i128::from(origin_ns) + since).unwrap_or(i64::MAX)
}

/// The previous stamp's times (callback, frame, host), so the next never goes backward (the same
/// rule as `transit-audio-wasapi`'s `Held`).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Held(Option<(i64, i64, u64)>);

impl Held {
    fn hold(&mut self, callback: i64, frame: i64, host: u64, frame_before_callback: bool) -> (i64, i64, u64) {
        let (callback, mut frame, host) = match self.0 {
            Some((c, f, h)) => (callback.max(c), frame.max(f), host.max(h.saturating_add(1))),
            None => (callback, frame, host),
        };
        if frame_before_callback {
            frame = frame.min(callback);
        }
        self.0 = Some((callback, frame, host));
        (callback, frame, host)
    }

    fn reset(&mut self) {
        self.0 = None;
    }
}

/// The quality a stream's position stamps carry: `Measured` with its bound under a calibration.
fn quality_of(calibration: Option<Calibration>) -> (Quality, Option<u64>) {
    match calibration {
        Some(c) => (Quality::Measured, Some(c.uncertainty_ns)),
        None => (Quality::BackendEstimate, None),
    }
}

/// What the driver said about one buffer switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Time {
    /// The sample position, where the driver marked it valid.
    pub(crate) position: Option<u64>,
    /// `systemTime` in nanoseconds, where the driver marked it valid.
    pub(crate) system_time_ns: Option<u64>,
}

/// One direction inside the engine: its callback and what only the callback thread touches. Its
/// error callback is apart, in [`Errors`].
pub(crate) struct Side<C> {
    pub(crate) shared: Arc<SideShared>,
    callback: C,
    format: Format,
    wire: Wire,
    calibration: Option<Calibration>,
    scratch: Vec<f32>,
    held: Held,
    /// The callback panicked: it is not called again and its output is silence.
    faulted: bool,
    /// The next stamp is [`Quality::Invalid`]: the position anchor moved (a resync, a position
    /// that went back or skipped), so the clock fit restarts there, as after a WASAPI
    /// discontinuity.
    invalidate: bool,
    /// The next invalid stamp also DECLARES a break of acquisition (`Stamp::discontinuity`): a
    /// skipped or repeated position, a counter that went back, or a buffer switch skipped while the
    /// previous one still ran. A resync request, a calibration replacement or an unrepresentable
    /// host time only invalidates.
    declare: bool,
}

impl<C> Side<C> {
    /// A direction of `format` on `wire`, with its scratch allocated here (on the control side).
    pub(crate) fn new(shared: Arc<SideShared>, callback: C, format: Format, wire: Wire, calibration: Option<Calibration>, frames: usize) -> Self {
        let channels = usize::from(format.channels).max(1);
        let scratch = vec![0.0; frames.clamp(1, transit_audio_backend::SCRATCH_FRAMES) * channels];
        Self { shared, callback, format, wire, calibration, scratch, held: Held::default(), faulted: false, invalidate: false, declare: false }
    }

    pub(crate) fn channels(&self) -> usize {
        usize::from(self.format.channels)
    }

    pub(crate) fn wire(&self) -> Wire {
        self.wire
    }

    fn live(&self) -> bool {
        self.shared.state() == STARTED && !self.faulted
    }

    /// [`SideShared::enter`] for a side whose callback has not panicked.
    fn enter(&self) -> bool {
        self.shared.enter() && !self.faulted
    }

    /// Takes a calibration the control side replaced while the stream runs: the next stamp is
    /// invalid, so the clock fit does not bridge the step the new figure makes, and the held
    /// times start over (the step may go back).
    fn refresh_calibration(&mut self) {
        if let Some(calibration) = self.shared.take_calibration() {
            self.calibration = calibration;
            self.invalidate = true;
            self.held.reset();
        }
    }

    /// The calibration the stamps can use with the driver's output figure `latency_out` (ns): a loop
    /// shorter than it would place the input after its own callback, which only a stale or wrong
    /// figure gives. It is refused (the driver's figures are used, `BackendEstimate`) and flagged,
    /// not clamped, so the placement is never silently off by the difference.
    fn usable_calibration(&self, latency_out: i64) -> Option<Calibration> {
        let calibration = self.calibration?;
        if i64::try_from(calibration.round_trip_ns).unwrap_or(i64::MAX) < latency_out {
            self.shared.calibration_rejected.store(true, Ordering::Relaxed);
            return None;
        }
        Some(calibration)
    }

    /// Marks `stamp` invalid when a discontinuity asked for it (once), declaring the break when
    /// one was observed.
    fn invalidated(&mut self, stamp: &mut Stamp) {
        if std::mem::take(&mut self.invalidate) {
            stamp.quality = Quality::Invalid;
            stamp.offset_uncertainty_ns = None;
            stamp.discontinuity = std::mem::take(&mut self.declare);
        }
    }

    /// A panicking user callback: counted and never called again; the caller has it reported as
    /// `Other` ([`PENDING_CAPTURE_FAULT`], [`PENDING_RENDER_FAULT`]).
    fn panicked(&mut self, payload: Box<dyn std::any::Any + Send>) {
        self.faulted = true;
        self.shared.stats.fault();
        // A payload whose own drop panics must not unwind into the driver either.
        let _ = catch_unwind(AssertUnwindSafe(move || drop(payload)));
    }
}

/// The pending error bits [`Errors::deliver`] reports: a reset request (or a rate change), a
/// stall the watchdog found, and a panic of each direction's callback.
pub(crate) const PENDING_RESET: u8 = 1;
pub(crate) const PENDING_STALL: u8 = 2;
pub(crate) const PENDING_CAPTURE_FAULT: u8 = 4;
pub(crate) const PENDING_RENDER_FAULT: u8 = 8;

/// One direction's error callback, reported once per stream.
pub(crate) struct Reporter {
    shared: Arc<SideShared>,
    callback: ErrorCallback,
    reported: bool,
}

impl Reporter {
    pub(crate) fn new(shared: Arc<SideShared>, callback: ErrorCallback) -> Self {
        Self { shared, callback, reported: false }
    }

    /// Reports `error` once, if the stream is still the owner's (not stopped or dropped).
    fn report(&mut self, error: StreamError) {
        if self.reported || matches!(self.shared.state(), STOPPED | DETACHED) {
            return;
        }
        self.reported = true;
        let report = &mut self.callback;
        // The error callback may panic too; there is nobody left to tell.
        let _ = catch_unwind(AssertUnwindSafe(|| report(error)));
    }
}

/// The error callbacks of a session's directions. They are kept apart from the [`Engine`] so that
/// delivering an error (user code, which may take long) never holds the flag a buffer switch needs
/// (#524): [`crate::callback`] guards them with a flag of their own.
#[derive(Default)]
pub(crate) struct Errors {
    pub(crate) render: Option<Reporter>,
    pub(crate) capture: Option<Reporter>,
}

impl Errors {
    /// Reports the errors of the pending `bits`: a direction's panic to that direction, a reset or
    /// a stall to each.
    pub(crate) fn deliver(&mut self, bits: u8) {
        for (side, bit) in [(&mut self.capture, PENDING_CAPTURE_FAULT), (&mut self.render, PENDING_RENDER_FAULT)] {
            if let Some(side) = side.as_mut().filter(|_| bits & bit != 0) {
                side.report(StreamError::Other);
            }
        }
        for (bit, error) in [(PENDING_RESET, StreamError::ResetRequested), (PENDING_STALL, StreamError::Stalled)] {
            if bits & bit != 0 {
                for side in [self.capture.as_mut(), self.render.as_mut()].into_iter().flatten() {
                    side.report(error);
                }
            }
        }
    }
}

/// The buffer-switch state of one driver session.
pub(crate) struct Engine {
    frames: usize,
    rate: u32,
    period_100ns: u64,
    pub(crate) render: Option<Side<RenderCallback>>,
    pub(crate) capture: Option<Side<CaptureCallback>>,
    /// `(sample position, QPC in 100 ns)` of the first callback with a valid position.
    anchor: Option<(u64, u64)>,
    last_arrival: Option<u64>,
    last_position: Option<u64>,
    last_system_time: Option<u64>,
    events: Arc<DriverEvents>,
    latencies: Arc<Latencies>,
    system_step: Arc<AtomicU64>,
}

impl Engine {
    pub(crate) fn new(frames: usize, rate: u32, events: Arc<DriverEvents>, latencies: Arc<Latencies>) -> Self {
        let rate = rate.max(1);
        Self {
            frames,
            rate,
            period_100ns: frames as u64 * 10_000_000 / u64::from(rate),
            render: None,
            capture: None,
            anchor: None,
            last_arrival: None,
            last_position: None,
            last_system_time: None,
            events,
            latencies,
            system_step: Arc::new(AtomicU64::new(u64::MAX)),
        }
    }

    pub(crate) fn rate(&self) -> u32 {
        self.rate
    }

    /// The smallest non-zero step between consecutive callbacks' `systemTime`, in ns (`u64::MAX`
    /// before two valid readings): an upper bound on the clock's grain, not a measure of it.
    pub(crate) fn system_time_step_ns(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.system_step)
    }

    /// A resync request: forgets the anchor and the history like [`Engine::restart`], and the next
    /// stamp of each direction is invalid, so the clock fit starts over at the new anchor.
    pub(crate) fn resync(&mut self) {
        self.restart();
        self.invalidate_next();
    }

    /// Marks the next stamp of each started direction invalid (one not started yet begins a fit
    /// of its own anyway).
    fn invalidate_next(&mut self) {
        self.mark_next(false);
    }

    /// As [`Engine::invalidate_next`], and the stamp declares a confirmed break of acquisition: a
    /// block was skipped or repeated, so frame ordinals before and after it do not correspond.
    pub(crate) fn declare_break_next(&mut self) {
        self.mark_next(true);
    }

    fn mark_next(&mut self, declare: bool) {
        let render = self.render.as_mut().map(|s| (&s.shared, &mut s.invalidate, &mut s.declare));
        let capture = self.capture.as_mut().map(|s| (&s.shared, &mut s.invalidate, &mut s.declare));
        for (shared, invalidate, declared) in [render, capture].into_iter().flatten() {
            if shared.state() == STARTED {
                *invalidate = true;
                *declared |= declare;
            }
        }
    }

    /// Forgets the anchor and the stamp history: the driver (re)started.
    pub(crate) fn restart(&mut self) {
        self.anchor = None;
        self.last_arrival = None;
        self.last_position = None;
        self.last_system_time = None;
        if let Some(side) = self.render.as_mut() {
            side.held.reset();
        }
        if let Some(side) = self.capture.as_mut() {
            side.held.reset();
        }
    }

    /// What `wake_late_us` records for a buffer switch entered at `arrival_100ns` (QPC, 100 ns):
    /// the gap since the previous switch beyond one period of this session's buffer size and rate
    /// (`None` for the first switch since the driver started), and that switch becomes the previous
    /// one. The due time is the previous arrival, not an anchor at the start, so it follows the
    /// driver's cadence; the period is fixed per session (a rate change reopens the session, see
    /// [`crate::session`]). A driver that delivers in bursts (USB frames of 1 ms carrying 64 frames
    /// at 48 kHz: switches 1, 1 and 2 ms apart) reads up to a period here while nothing is late.
    fn gap_over_period(&mut self, arrival_100ns: u64) -> Option<u64> {
        let gap = self.last_arrival.map(|previous| arrival_100ns.saturating_sub(previous.saturating_add(self.period_100ns)));
        self.last_arrival = Some(arrival_100ns);
        gap
    }

    fn ns_of_frames(&self, frames: u64) -> i64 {
        i64::try_from(u128::from(frames) * 1_000_000_000 / u128::from(self.rate)).unwrap_or(i64::MAX)
    }

    /// The backend callback time of a block at `position` in the host origin `(origin_qpc,
    /// origin_ns)`, or `None` without a valid position and anchor.
    fn position_ns(&self, position: Option<u64>, origin_qpc: u64, origin_ns: i64) -> Option<i64> {
        let (p0, q0) = self.anchor?;
        let since = i128::from(position?) - i128::from(p0);
        let since_ns = since * 1_000_000_000 / i128::from(self.rate);
        i64::try_from(i128::from(relative_ns(q0, origin_qpc, origin_ns)) + since_ns).ok()
    }

    /// One buffer switch: counters, then the capture callback (its block was just recorded), then
    /// the render callback (or silence). `arrival_100ns` is the QPC read at callback entry. Returns
    /// the pending bits of the callbacks that panicked, for the caller to have reported.
    #[must_use]
    pub(crate) fn switch(&mut self, time: Time, arrival_100ns: u64, outputs: &mut dyn OutputPlanes, inputs: &dyn InputPlanes) -> u8 {
        let mut faults = 0;
        let late = self.gap_over_period(arrival_100ns);
        if let (Some(now), Some(before)) = (time.position, self.last_position) {
            if now != before.saturating_add(self.frames as u64) {
                self.events.position_jumps.fetch_add(1, Ordering::Relaxed);
                // A skipped or repeated block (or a counter that went back): the stamps around it do
                // not continue each other, and acquisition did not continue either: declared.
                self.declare_break_next();
            }
            if now < before {
                // The counter went back: the old anchor no longer maps it.
                self.anchor = None;
                for held in [self.render.as_mut().map(|s| &mut s.held), self.capture.as_mut().map(|s| &mut s.held)].into_iter().flatten() {
                    held.reset();
                }
            }
        }
        self.last_position = time.position;
        if let (Some(position), None) = (time.position, self.anchor) {
            self.anchor = Some((position, arrival_100ns));
        }
        if let Some(now) = time.system_time_ns {
            if let Some(step) = self.last_system_time.map(|before| now.saturating_sub(before)).filter(|step| *step > 0) {
                self.system_step.fetch_min(step, Ordering::Relaxed);
            }
            self.last_system_time = Some(now);
        }
        let latency_in = self.ns_of_frames(u64::from(self.latencies.input.load(Ordering::Relaxed)));
        let latency_out = self.ns_of_frames(u64::from(self.latencies.output.load(Ordering::Relaxed)));
        let frames = self.frames;
        // Each side's stamp, computed before borrowing the side mutably. `enter` marks the side in
        // flight before it reads whether the side runs; `leave` below ends that once its callback returned.
        let capture_stamp = self.capture.as_ref().filter(|s| s.enter()).map(|side| {
            let (origin_qpc, origin_ns) = side.shared.origin();
            let backend = self.position_ns(time.position, origin_qpc, origin_ns);
            (origin_qpc, origin_ns, backend)
        });
        let render_stamp = self.render.as_ref().filter(|s| s.enter()).map(|side| {
            let (origin_qpc, origin_ns) = side.shared.origin();
            let backend = self.position_ns(time.position, origin_qpc, origin_ns);
            (origin_qpc, origin_ns, backend)
        });
        if let (Some(side), Some((origin_qpc, origin_ns, backend))) = (self.capture.as_mut(), capture_stamp) {
            side.shared.stats.wake();
            if let Some(late) = late {
                side.shared.stats.wake_late(late);
            }
            side.refresh_calibration();
            // Uncalibrated: the driver's input figure. Calibrated: the output figure minus the
            // measured loop, so the input frame of a click carries the time its output frame had.
            let calibration = side.usable_calibration(latency_out);
            let round_trip = calibration.map(|c| i64::try_from(c.round_trip_ns).unwrap_or(i64::MAX));
            let mut stamp = stamp(&mut side.held, arrival_100ns, origin_qpc, origin_ns, backend, calibration, true, |callback| match round_trip {
                Some(round_trip) => callback.saturating_add(latency_out).saturating_sub(round_trip),
                None => callback.saturating_sub(latency_in),
            });
            side.invalidated(&mut stamp);
            let mut source = PlanarSource { scratch: &mut side.scratch, planes: inputs, frames, wire: side.wire };
            let mut block = CaptureBlock::new(frames, stamp, side.format, &mut source);
            block.device_position = time.position;
            let callback = &mut side.callback;
            if let Err(payload) = catch_unwind(AssertUnwindSafe(|| callback(&mut block))) {
                side.panicked(payload);
                faults |= PENDING_CAPTURE_FAULT;
            }
        }
        match (self.render.as_mut(), render_stamp) {
            // Checked again: the capture callback of this switch may have stopped the render
            // stream (a stop from inside the callback, `SideShared::request_stop`).
            (Some(side), Some((origin_qpc, origin_ns, backend))) if side.shared.state() == STARTED => {
                side.shared.stats.wake();
                if let Some(late) = late {
                    side.shared.stats.wake_late(late);
                }
                side.refresh_calibration();
                let calibration = side.usable_calibration(latency_out);
                let mut stamp = stamp(&mut side.held, arrival_100ns, origin_qpc, origin_ns, backend, calibration, false, |callback| {
                    callback.saturating_add(latency_out)
                });
                side.invalidated(&mut stamp);
                let mut sink = PlanarSink { scratch: &mut side.scratch, planes: &mut *outputs, frames, wire: side.wire };
                let mut block = RenderBlock::new(frames, stamp, side.format, &mut sink);
                block.device_position = time.position;
                let callback = &mut side.callback;
                if let Err(payload) = catch_unwind(AssertUnwindSafe(|| callback(&mut block))) {
                    side.panicked(payload);
                    faults |= PENDING_RENDER_FAULT;
                    silence(outputs);
                }
            }
            _ => silence(outputs),
        }
        for shared in [self.capture.as_ref().map(|s| &s.shared), self.render.as_ref().map(|s| &s.shared)].into_iter().flatten() {
            shared.leave();
        }
        faults
    }

    /// The end of a buffer switch's work (after `outputReady`): the service time of each live side.
    pub(crate) fn finish(&mut self, arrival_100ns: u64, end_100ns: u64) {
        let elapsed = end_100ns.saturating_sub(arrival_100ns);
        if let Some(side) = self.render.as_ref().filter(|s| s.live()) {
            side.shared.stats.service(elapsed);
        }
        if let Some(side) = self.capture.as_ref().filter(|s| s.live()) {
            side.shared.stats.service(elapsed);
        }
    }
}

/// The stamp of one block: the position time (or the arrival) as the backend callback time, the
/// frame time from it through `frame_of`, the arrival as host time; never backward.
fn stamp(
    held: &mut Held,
    arrival_100ns: u64,
    origin_qpc: u64,
    origin_ns: i64,
    backend: Option<i64>,
    calibration: Option<Calibration>,
    capture: bool,
    frame_of: impl FnOnce(i64) -> i64,
) -> Stamp {
    let arrival = relative_ns(arrival_100ns, origin_qpc, origin_ns);
    let Ok(host) = u64::try_from(arrival) else { return Stamp::INVALID };
    let (callback, (quality, offset_uncertainty_ns)) = match backend {
        Some(callback) => (callback, quality_of(calibration)),
        None => (arrival, (Quality::Arrival, None)),
    };
    let frame = frame_of(callback);
    let (callback, frame, host) = held.hold(callback, frame, host, capture);
    Stamp { host_callback_ns: host, backend_callback_ns: callback, backend_frame_ns: frame, quality, offset_uncertainty_ns, discontinuity: false }
}

#[cfg(test)]
mod tests {
    use super::*;
    use transit_audio_backend::{STATS_BINS, StreamStats};

    /// QPC readings (100 ns) of switches `gaps_us` apart, starting at an arbitrary time.
    fn arrivals(gaps_us: &[u64]) -> Vec<u64> {
        let mut at = 7_000_000_000;
        let mut out = vec![at];
        for gap in gaps_us {
            at += gap * 10;
            out.push(at);
        }
        out
    }

    fn engine(frames: usize, rate: u32) -> Engine {
        Engine::new(frames, rate, Arc::default(), Arc::default())
    }

    /// The gaps over period, in microseconds, of switches at `arrivals`.
    fn gaps(engine: &mut Engine, arrivals: &[u64]) -> Vec<Option<u64>> {
        arrivals.iter().map(|a| engine.gap_over_period(*a).map(|g| g / 10)).collect()
    }

    #[test]
    fn switches_at_the_driver_period_are_never_over_it() {
        // 64 frames at 48 kHz: 1333.3 us. The QPC is whole 100 ns steps, so the arrivals alternate
        // 1333.3 and 1333.4 us apart; the due time is the previous arrival plus the period.
        let mut e = engine(64, 48_000);
        assert_eq!(e.period_100ns, 13_333);
        let at: Vec<u64> = (0..1000u64).map(|i| 7_000_000_000 + i * 640_000_000 / 48_000).collect();
        let g = gaps(&mut e, &at);
        assert_eq!(g[0], None, "the first switch has no previous one");
        assert!(g[1..].iter().all(|g| *g == Some(0)), "{:?}", &g[..8]);
        // The due time follows the previous switch, not the start: one switch late by 300 us
        // reads 300 once, and the cadence after it reads 0 again.
        let mut e = engine(64, 48_000);
        let g = gaps(&mut e, &arrivals(&[1333, 1633, 1333, 1333]));
        assert_eq!(g, [None, Some(0), Some(299), Some(0), Some(0)]);
    }

    #[test]
    fn a_rate_change_gives_the_new_session_the_new_period() {
        // 44.1 kHz then 48 kHz in one process: the second open builds a new engine (session.rs,
        // `Engine::new` with the request's rate, after `setSampleRate` was read back).
        let mut before = engine(64, 44_100);
        assert_eq!(before.period_100ns, 14_512);
        assert!(gaps(&mut before, &arrivals(&[1451; 50]))[1..].iter().all(|g| *g == Some(0)));
        let mut after = engine(64, 48_000);
        assert!(gaps(&mut after, &arrivals(&[1333, 1334, 1333, 1333, 1334]))[1..].iter().all(|g| *g == Some(0)));
        // Even a stale 44.1 kHz period at 48 kHz switches would read 0, not a millisecond: a longer
        // period only moves the due time later.
        assert!(gaps(&mut before, &arrivals(&[1333; 20]))[1..].iter().all(|g| *g == Some(0)));
        // A restart (the driver stopped and started) forgets the previous switch.
        after.restart();
        assert_eq!(after.gap_over_period(9_000_000_000), None);
    }

    #[test]
    fn burst_delivery_reads_up_to_a_period_with_nothing_late() {
        // The Scarlett at 48 kHz / 64 (#127): USB delivers in 1 ms frames, so switches come 1, 1 and
        // 2 ms apart (751 a second, as a 1333 us period should). A third of them read 667 us; the p95
        // falls in the 512..1023 us bin, which the line prints as 1024.
        let mut e = engine(64, 48_000);
        let pattern: Vec<u64> = [1000, 1000, 2000].iter().copied().cycle().take(300).collect();
        let g: Vec<u64> = gaps(&mut e, &arrivals(&pattern)).into_iter().flatten().collect();
        assert_eq!(g.iter().filter(|g| **g == 666).count(), 100, "{:?}", &g[..6]);
        assert_eq!(g.iter().filter(|g| **g == 0).count(), 200);
        let mut hist = [0u64; STATS_BINS];
        for g in &g {
            hist[StreamStats::bin_of_us(*g)] += 1;
        }
        assert_eq!(StreamStats::p95_us(&hist, 666), 666, "the bin edge 1024, capped at the maximum");
        assert_eq!(StreamStats::p95_us(&hist, 1172), 1024, "with one 2.5 ms gap the report's 1024 / 1172");
    }
}
