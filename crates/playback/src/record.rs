//! Audio input capture for recording.
//!
//! A [`Recorder`] opens the default input device. While armed, the input callback copies each
//! block into a preallocated lock-free ring (it never locks or allocates), and a writer thread
//! streams the ring into one WAV file per take, rewriting the header every second so a crash leaves
//! a playable file.

pub mod history;
/// The late-latch path through the production writer, for other crates' tests (never a release build).
#[cfg(any(test, feature = "test-hooks"))]
pub mod late_latch;
pub mod press;
pub mod start;
#[cfg(feature = "test-hooks")]
pub mod write_log;

use crate::STALL;
use crate::delivered::{Delivered, Delivery};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use transit_audio_backend as ab;
use transit_model::TrackId;

/// What [`Recorder::finish`] returns: the takes that hold audio and the first problem met.
pub type Takes = (Vec<(TrackId, PathBuf)>, Option<String>);
/// What the take writer returns: the takes, and what became of a refused start's captured audio.
type Written = (Takes, Option<Unplaced>);

/// Frames each block of a [`LiveTake`] sums up.
pub const LIVE_BLOCK: usize = 128;
/// Blocks a live take keeps per channel at most (three hours at 48 kHz); its file records on.
const LIVE_BLOCKS: usize = 1 << 22;

/// A take while it records, summed up for drawing: per channel, the (min, max) of each
/// [`LIVE_BLOCK`] frames so far.
pub type LiveTake = Vec<Vec<(f32, f32)>>;

const RING_SECONDS: usize = 4;
/// How long before Stop an input's last callback may lie for its count of delivered and lost input
/// to run up to Stop; four of its longest blocks when that is longer.
const HEARD: Duration = Duration::from_millis(100);
/// The input reported no latency ([`Shared::latency_frames`]): it has one, and how much is not known.
const NO_LATENCY: u64 = u64::MAX;
const GONE: u8 = 1;
const BROKEN: u8 = 2;
/// The driver asked for a reset (ASIO): the input is reopened with the device.
const RESET: u8 = 3;
/// The driver stopped calling back (the ASIO watchdog): the input is reopened with the device.
const DRIVER_STALLED: u8 = 4;
const ARMED: u64 = 1;
const CAPTURING: u64 = 2;
const CAPTURE_FLAGS: u64 = ARMED | CAPTURING;

/// Why the input can't go on.
#[derive(Debug, Clone, PartialEq)]
pub enum Trouble {
    /// The device went away or stopped sending audio, or its callback hit a bug.
    Device(String),
    /// Writing a take failed (a full disk, say).
    Disk(String),
    /// The recording start could not be placed from the input's timing (refused, with the
    /// reason's text). The recording goes on: its audio is kept unplaced until Stop
    /// ([`Recorder::take_unplaced`] after [`Recorder::finish`]).
    Clock(String),
}

/// Single-producer single-consumer FIFO of samples (input callback → writer thread). The slots
/// are atomics, so it needs no lock and no `unsafe`.
struct CaptureRing {
    slots: Box<[AtomicU32]>,
    mask: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
}

impl CaptureRing {
    fn new(capacity: usize) -> CaptureRing {
        let n = capacity.max(2).next_power_of_two();
        CaptureRing { slots: (0..n).map(|_| AtomicU32::new(0)).collect(), mask: n - 1, head: AtomicUsize::new(0), tail: AtomicUsize::new(0) }
    }

    /// Queue up to `n` samples (`sample(i)` is the i-th); returns how many fit.
    fn push(&self, n: usize, sample: impl Fn(usize) -> f32) -> usize {
        let head = self.head.load(Ordering::Relaxed);
        let n = n.min(self.slots.len().saturating_sub(head.wrapping_sub(self.tail.load(Ordering::Acquire))));
        for i in 0..n {
            if let Some(slot) = self.slots.get(head.wrapping_add(i) & self.mask) {
                slot.store(sample(i).to_bits(), Ordering::Relaxed);
            }
        }
        self.head.store(head.wrapping_add(n), Ordering::Release);
        n
    }

    fn pop_all(&self, out: &mut Vec<f32>) {
        let (tail, head) = (self.tail.load(Ordering::Relaxed), self.head.load(Ordering::Acquire));
        out.extend(
            (0..head.wrapping_sub(tail))
                .map(|i| self.slots.get(tail.wrapping_add(i) & self.mask).map_or(0.0, |s| f32::from_bits(s.load(Ordering::Relaxed)))),
        );
        self.tail.store(head, Ordering::Release);
    }
}

/// An input sample, or silence for NaN and infinities, which would poison the mix (the live
/// monitor; the take counts them, see [`loss::Losses::finite`]).
fn finite(x: f32) -> f32 {
    if x.is_finite() { x } else { 0.0 }
}

struct Shared {
    /// Generation in the high bits; admission and in-flight producer in the low bits.
    capture_state: AtomicU64,
    ring: CaptureRing,
    first_frame: AtomicU64,
    /// Producer-owned while admitted; reset only when quiescent, drained by the writer at stop.
    pending_silence: AtomicUsize,
    /// Samples lost while the ring was full.
    dropped: AtomicUsize,
    /// Where those were lost, and every other input the path replaced with silence (#184).
    losses: loss::Losses,
    /// Input callbacks so far, to tell a device that stopped sending.
    beats: AtomicU64,
    /// The callbacks the take writer has seen, and when it last saw a new one. Never touched by the
    /// callback itself.
    heard: Mutex<Option<(u64, Instant)>>,
    /// The longest input block delivered so far, in frames (#587: how far a start may precede
    /// the retained history and still be placed at its first frame).
    block_frames: AtomicU64,
    /// The latency the input reported when it was opened, in frames: what it delivers was heard that
    /// long before. [`NO_LATENCY`]: none was reported. Never touched by the callback.
    latency_frames: AtomicU64,
    /// Set from the input stream when it can't go on: `GONE` or `BROKEN`.
    fault: AtomicU8,
    /// The first failure writing a take, until it's reported.
    failed: Mutex<Option<String>>,
    /// A recording start refused while recording (the reason's text), until it's reported.
    refused: Mutex<Option<String>>,
    /// This opening of the input, unique in the process ([`Recorder::opening`]).
    opening: u64,
    /// Tests: the take writer ends as a killed process would, its files as they are on disk,
    /// without the header and the cleanup a finished take gets ([`Recorder::kill_writer_for_test`]).
    #[cfg(feature = "test-hooks")]
    killed: std::sync::atomic::AtomicBool,
    /// Tests: every later write of the takes fails, through the writer's own error path
    /// ([`Recorder::fail_writes_for_test`]).
    #[cfg(feature = "test-hooks")]
    fail_writes: std::sync::atomic::AtomicBool,
    /// Tests: the take writer takes nothing and decides nothing, as if it were not scheduled
    /// ([`Recorder::hold_writer_for_test`]).
    #[cfg(feature = "test-hooks")]
    writer_held: std::sync::atomic::AtomicBool,
    /// The input's own history, written whenever the input runs, armed or not (ADR 0073 rule
    /// 3.13); no take creates, clears or ends it.
    history: Arc<history::InputHistory>,
    /// The press lead of the pass under way, between the writer and Main (ADR 0073 rule 3.13).
    lead: press::LeadShared,
    /// Tests: blocks the capture FIFO received before the input's history had committed them
    /// ([`Shared::note_feed_order`]); the callback feeds the history first, so this stays 0.
    #[cfg(test)]
    fifo_before_history: AtomicU64,
    /// Why the takes of this pass hold their audio but cannot be placed (#846), until the next arm.
    unplaced: Mutex<Option<String>>,
    /// Stop asked the writer of a recording kept over its master's restarts to end it ([`pass_writer`]).
    ending: std::sync::atomic::AtomicBool,
    /// What such a recording leaves beside its takes.
    followed: Mutex<Option<Followed>>,
    /// Tests: the disk is full for its file of lines.
    #[cfg(any(test, feature = "test-hooks"))]
    fail_parts: std::sync::atomic::AtomicBool,
    /// The files the pass left, as its writer closed them, until [`Recorder::finish`] collects them.
    files: Mutex<Vec<RecordedFile>>,
}

/// Openings of an input so far in the process.
static OPENINGS: AtomicU64 = AtomicU64::new(0);

impl Shared {
    /// Without an input history (it holds nothing and the callback copies nothing into it). For
    /// the detached recorders tests and test hooks build.
    #[cfg(any(test, feature = "test-hooks"))]
    #[cfg_attr(not(test), allow(dead_code))]
    fn new(ring: CaptureRing) -> Shared {
        Shared::with_history(ring, history::InputHistory::with_frames(0, 0, 0))
    }

    fn with_history(ring: CaptureRing, history: history::InputHistory) -> Shared {
        let (beats, fault, failed) = (AtomicU64::new(0), AtomicU8::new(0), Mutex::new(None));
        Shared {
            opening: OPENINGS.fetch_add(1, Ordering::Relaxed),
            capture_state: AtomicU64::new(0),
            ring,
            first_frame: AtomicU64::new(u64::MAX),
            pending_silence: AtomicUsize::new(0),
            dropped: AtomicUsize::new(0),
            losses: loss::Losses::new(),
            beats,
            heard: Mutex::new(None),
            block_frames: AtomicU64::new(0),
            latency_frames: AtomicU64::new(NO_LATENCY),
            fault,
            failed,
            refused: Mutex::new(None),
            #[cfg(feature = "test-hooks")]
            killed: std::sync::atomic::AtomicBool::new(false),
            #[cfg(feature = "test-hooks")]
            fail_writes: std::sync::atomic::AtomicBool::new(false),
            #[cfg(feature = "test-hooks")]
            writer_held: std::sync::atomic::AtomicBool::new(false),
            history: Arc::new(history),
            lead: press::LeadShared::new(),
            #[cfg(test)]
            fifo_before_history: AtomicU64::new(0),
            unplaced: Mutex::new(None),
            ending: std::sync::atomic::AtomicBool::new(false),
            followed: Mutex::new(None),
            #[cfg(any(test, feature = "test-hooks"))]
            fail_parts: std::sync::atomic::AtomicBool::new(false),
            files: Mutex::new(Vec::new()),
        }
    }

    /// Tests: count a block of `frames` from `first` that reaches the capture FIFO while the
    /// input's history has not committed it yet. The press lead relies on the callback's order
    /// (`press::Lead::begin`): the history is never behind what the writer receives.
    #[cfg(test)]
    fn note_feed_order(&self, first: u64, frames: u64) {
        let end = first.saturating_add(frames);
        if self.history.capacity() > 0 && self.history.committed().is_none_or(|c| c.end < end) {
            self.fifo_before_history.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The take writer, at `now`: has the input called back since it last asked?
    fn hear(&self, now: Instant) {
        let beats = self.beats.load(Ordering::Relaxed);
        let mut heard = self.heard.lock().unwrap_or_else(PoisonError::into_inner);
        if heard.is_none_or(|(seen, _)| seen != beats) {
            *heard = Some((beats, now));
        }
    }

    /// At `now` the armed input's last callback is longer ago than its schedule allows: whether it
    /// delivered everything up to now is not known.
    fn fell_silent(&self, now: Instant, rate: u32) -> bool {
        let Some((seen, at)) = *self.heard.lock().unwrap_or_else(PoisonError::into_inner) else { return false };
        let blocks = self.block_frames.load(Ordering::Relaxed).saturating_mul(4_000) / u64::from(rate.max(1));
        let allowed = HEARD.max(Duration::from_millis(blocks));
        self.armed() && seen == self.beats.load(Ordering::Relaxed) && now.saturating_duration_since(at) > allowed
    }

    /// Control thread, after the preceding writer has joined (or failed startup quiesced).
    fn start_capture(&self) {
        let generation = (self.capture_state.load(Ordering::Relaxed) & !CAPTURE_FLAGS).wrapping_add(CAPTURE_FLAGS + 1);
        self.pending_silence.store(0, Ordering::Relaxed);
        self.losses.reset();
        self.capture_state.store(generation | ARMED, Ordering::Release);
    }

    fn stop_capture(&self) {
        self.capture_state.fetch_and(!ARMED, Ordering::AcqRel);
    }

    fn armed(&self) -> bool {
        self.capture_state.load(Ordering::Relaxed) & ARMED != 0
    }

    /// Single bounded admission attempt. Stop and admission are ordered by the same atomic;
    /// generation prevents an attempt delayed across stop/rearm from joining the next take.
    fn admit_capture(&self, observed: u64) -> Option<CaptureLease<'_>> {
        if observed & CAPTURE_FLAGS != ARMED {
            return None;
        }
        self.capture_state.compare_exchange(observed, observed | CAPTURING, Ordering::AcqRel, Ordering::Relaxed).ok()?;
        Some(CaptureLease(self))
    }

    fn begin_capture(&self) -> Option<CaptureLease<'_>> {
        self.admit_capture(self.capture_state.load(Ordering::Acquire))
    }

    fn quiescent(&self) -> bool {
        self.capture_state.load(Ordering::Acquire) & CAPTURE_FLAGS == 0
    }

    /// Control thread only, after closing admission. Also needed if no writer was spawned or
    /// its thread panicked: joining that thread alone would not prove producer quiescence.
    /// Total wait time depends on producer progress; the polling interval is not a timeout.
    fn wait_for_capture(&self) {
        while !self.quiescent() {
            #[cfg(test)]
            tests::on_capture_wait();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Writer only. Observe quiescence before the final pop, so it covers every admitted push.
    /// Once true no producer can enter until the control thread has joined this writer.
    fn drain_capture(&self, block: &mut Vec<f32>) -> bool {
        let finished = self.quiescent();
        self.ring.pop_all(block);
        finished
    }

    /// Run the input callback's `work`. After a panic in it, the input is broken and does
    /// nothing more.
    fn guarded(&self, work: impl FnOnce()) {
        self.beats.fetch_add(1, Ordering::Relaxed);
        if self.fault.load(Ordering::Relaxed) != BROKEN && std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).is_err() {
            self.fault.store(BROKEN, Ordering::Relaxed);
        }
    }

    /// The input callback's work under a CaptureLease. Samples that don't fit are owed and queued
    /// as silence before the next block, so the take keeps its timing. `data` is `channels` wide
    /// and starts at input frame `first_frame`. Returns how many samples the full ring refused;
    /// the first refused frame is where the take's silence begins (#184).
    fn capture_at(&self, first_frame: u64, data: &[f32], channels: usize) -> usize {
        #[cfg(test)]
        self.note_feed_order(first_frame, (data.len() / channels.max(1)) as u64);
        let _ = self.first_frame.compare_exchange(u64::MAX, first_frame, Ordering::Release, Ordering::Relaxed);
        let refused = self.queue(data);
        if refused > 0 {
            let kept = (data.len() - refused) / channels.max(1);
            self.losses.overflow(first_frame.saturating_add(kept as u64));
        }
        refused
    }

    /// [`Self::queue`] for tests that need no position.
    #[cfg(test)]
    fn capture(&self, data: &[f32]) {
        self.queue(data);
    }

    /// Returns how many of `data`'s samples the full ring refused (owed as silence, counted).
    fn queue(&self, data: &[f32]) -> usize {
        let owed = self.pending_silence.load(Ordering::Relaxed);
        let owed = owed - self.ring.push(owed, |_| 0.0);
        let kept = if owed == 0 { self.ring.push(data.len(), |i| data.get(i).copied().map_or(0.0, |x| self.losses.finite(x))) } else { 0 };
        let refused = data.len() - kept;
        self.pending_silence.store(owed.saturating_add(refused), Ordering::Relaxed);
        self.dropped.fetch_add(refused, Ordering::Relaxed);
        refused
    }
}

/// Release on normal return and unwind. No callback must arrive after Stop to acknowledge it.
struct CaptureLease<'a>(&'a Shared);

impl Drop for CaptureLease<'_> {
    fn drop(&mut self) {
        self.0.capture_state.fetch_and(!CAPTURING, Ordering::Release);
    }
}

pub struct Recorder {
    shared: Arc<Shared>,
    /// Live input for monitoring (always fed while the input stream runs).
    pub monitor: Arc<InputRing>,
    _stream: Option<Box<dyn transit_audio_backend::Stream>>,
    clock: Option<crate::device_clock::MaintainedClock>,
    record_start: Option<start::Reader>,
    /// The prepared start's input frame, as the take writer reads it (Main's view).
    latch_input: Option<start::mapping::Placed>,
    /// The prepared take's input placement, read only for [`Recorder::placement_pending`].
    placement: Option<start::mapping::InputStart>,
    /// The display name of the endpoint the capture open was asked for (the output's on ASIO and
    /// native WASAPI); not an identity ([`Self::input_identity`]).
    pub device_name: String,
    /// The capture endpoint actually opened, as the backend reported it (ADR 0015, amendment for
    /// #431, rule 8): the key of the input's paths and of its measurements. ASIO's driver, the JACK
    /// port group, native WASAPI's paired capture endpoint (never the render endpoint), cpal's
    /// input device.
    pub input_identity: ab::CaptureEndpoint,
    /// A JACK virtual device's ordered port names at this open ([`ab::Backend::guarded_ports`]):
    /// the port-mapping guard of its paths and measurements (amendment for #431, rule 5). Empty for
    /// every other input.
    pub input_ports: Vec<String>,
    pub sample_rate: u32,
    /// The live input's width: the device's channels, then the System Audio pair when it runs.
    pub channels: usize,
    /// System Audio (#268), the loopback capture appended to this input.
    pub system_audio: crate::system_audio::SystemAudio,
    /// What the input stream opened with, as the backend reported it: the buffer in frames, the
    /// latency (ASIO: `getLatencies`) and the device sample format (None where not reported).
    pub buffer_frames: Option<u32>,
    pub latency: Option<Duration>,
    pub sample_format: Option<ab::SampleFormat>,
    /// The take writer, and what each track's take holds so far.
    writer: Option<(std::thread::JoinHandle<Written>, Vec<(TrackId, Arc<Mutex<LiveTake>>)>)>,
    /// The last finished pass's refused start: what became of its captured audio, until taken.
    unplaced: Option<Unplaced>,
    /// What of the last pass's takes is not in their files ([`Recorder::take_apart`]).
    apart: Vec<Apart>,
    /// Every file the last pass left ([`Recorder::files`]).
    files: Vec<RecordedFile>,
    /// A recording kept over its master's restarts.
    restarts: pass_writer::Restarts,
    /// The input stopped delivering while it was to ([`Recorder::trouble_at`]): how much is missing
    /// since then is not known.
    silent: bool,
    /// The callback count last seen, and since when.
    seen: (u64, Instant),
    /// What the host's looks at that count say of the last callback ([`Self::failing_at`]).
    delivered: Option<Delivered>,
}

/// Why an input is not known to deliver ([`Recorder::failing_at`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputFailing {
    /// What is wrong with it.
    Failed(String),
    /// The host did not look at it for as long as a stall takes, and cannot tell
    /// ([`crate::Player::unconfirmed_at`]).
    Unconfirmed,
}

/// The interface round trip `T` of a latched pass ([`Recorder::latch_round_trip`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoundTrip {
    /// Input device frames from the frame the strip read at the latch to the frame placed there.
    pub frames: u64,
    /// Measured to the strip's own read position; false when the newest capture block's
    /// beginning stood in for it (the figure may be short by the reader's backlog).
    pub exact: bool,
}

/// The input callbacks: device samples arrive as `f32` chunks from the adapter's preallocated
/// scratch (so the callback never allocates), then feed the monitor ring and, while armed, the
/// capture.
fn capture_callbacks(
    shared: &Arc<Shared>,
    monitor: &Arc<InputRing>,
    mut clock: crate::device_clock::CallbackClock,
    progress: Option<start::InputProgress>,
    loop_probe: Option<Arc<crate::loop_probe::LoopProbe>>,
    mut tap: Option<crate::system_audio::Tap>,
) -> (ab::CaptureCallback, ab::ErrorCallback) {
    let (sh, errors) = (Arc::clone(shared), Arc::clone(shared));
    let mon = Arc::clone(monitor);
    let capture = move |block: &mut ab::CaptureBlock<'_>| {
        crate::mark_audio_thread();
        let first_frame = clock.observer.next_frame();
        let (position, channels) = (block.device_position, usize::from(block.channels));
        clock.observer.record(block.frames, block.stamp);
        sh.block_frames.fetch_max(block.frames as u64, Ordering::Relaxed);
        if let Some(progress) = &progress {
            progress.publish(clock.observer.next_frame(), block.frames as u64);
        }
        // System Audio (#268): the callback's clock observation, target and trim, once per callback.
        if let Some(tap) = tap.as_mut() {
            tap.begin(block.frames, block.stamp);
        }
        let substituted = block.substituted;
        // The width of what reaches the capture: the device's channels, plus the System Audio pair.
        let width = tap.as_ref().map_or(channels, crate::system_audio::Tap::channels).max(1);
        sh.guarded(|| {
            // One admission covers the entire device callback, including its chunks.
            let capture = sh.begin_capture();
            block.chunks(&mut |offset, samples| {
                // The loopback calibration (native ASIO) records the return by sample position.
                if let Some(probe) = &loop_probe {
                    probe.record(samples, channels, position.map(|p| p + offset as u64));
                }
                let feed = |at: usize, frames: &[f32]| {
                    mon.push_at(first_frame.checked_add(at as u64), frames);
                    // The input's history first, so a take that sees a block in the capture FIFO
                    // finds it committed in the history too (the handoff, ADR 0073 rule 3.13).
                    if let Some(frame) = first_frame.checked_add(at as u64) {
                        sh.history.write(frame, frames);
                    }
                    if capture.is_some()
                        && let Some(frame) = first_frame.checked_add(at as u64)
                    {
                        let refused = sh.capture_at(frame, frames, width);
                        // Zeros the backend put in place of input it lost (#184): counted as lost
                        // by the device, then recorded so the take keeps its timing. What the full
                        // ring refused of them is already counted there, never twice.
                        let kept = (frames.len() - refused) / width;
                        if substituted && kept > 0 {
                            sh.losses.substituted(frame, kept);
                        }
                    }
                };
                // System Audio (#268): the pair appended to every frame, read from its ring.
                match tap.as_mut() {
                    Some(tap) => tap.widen(samples, &mut |piece, wide| feed(offset + piece, wide)),
                    None => feed(offset, samples),
                }
            });
        });
    };
    let error = move |e: ab::StreamError| {
        // Possibly the audio thread (see `crate::mark_audio_thread`).
        crate::mark_audio_thread();
        let fault = match e {
            ab::StreamError::DeviceNotAvailable => GONE,
            ab::StreamError::ResetRequested => RESET,
            ab::StreamError::Stalled => DRIVER_STALLED,
            ab::StreamError::Other => return,
        };
        // After a reset request or a stall the driver may go on calling back (at another rate, or
        // after a gap) until the app stops it at its next frame: the take ends here, at once, so
        // no such block joins it. One atomic; `finish` still joins the writer as usual.
        if matches!(e, ab::StreamError::ResetRequested | ab::StreamError::Stalled) {
            errors.stop_capture();
            errors.history.cut();
        }
        let _ = errors.fault.compare_exchange(0, fault, Ordering::Relaxed, Ordering::Relaxed);
    };
    (Box::new(capture), Box::new(error))
}

impl Recorder {
    /// Observed scheduling state of this input worker generation. A configured feature is
    /// not evidence of successful registration; unsupported backends report Unobserved.
    pub fn thread_priority(&self) -> crate::scheduling::WorkerPriority {
        self._stream.as_ref().map_or(crate::scheduling::WorkerPriority::NoWorker, |stream| stream.thread_priority())
    }

    /// The device loop's counters of the input stream, when the backend keeps them (native WASAPI).
    pub fn backend_stats(&self) -> Option<crate::telemetry::StreamStats> {
        self._stream.as_ref().and_then(|stream| stream.stats())
    }

    /// Open the default input device. Errors when there is none (the caller shows a message).
    pub fn open() -> Result<Recorder, String> {
        Recorder::open_with(&crate::AudioConfig::default())
    }

    /// Hand a new loopback calibration to the running input stream (the app's Measure); false
    /// where the backend applies it only at the next open.
    pub(crate) fn set_calibration(&self, calibration: Option<ab::Calibration>) -> bool {
        self._stream.as_ref().is_some_and(|stream| stream.set_calibration(calibration))
    }

    /// Open the input device `audio` chooses (else the default) at its chosen rate and buffer
    /// size when the device offers them, else at the device's defaults. Integer devices (ASIO
    /// drivers usually are) are converted to f32. On Windows through the native backend of the
    /// effective backend, never cpal (ADR 0046); elsewhere through cpal.
    pub fn open_with(audio: &crate::AudioConfig) -> Result<Recorder, String> {
        let audio = crate::backend::native::open_config(audio);
        Recorder::open_on(&audio, cfg!(windows), || crate::backend::native::input_factory(&audio), &crate::backend::cpal::CpalFactory)
    }

    /// [`Self::open_with`] with the platform (`windows`), the native factory lookup and the cpal
    /// adapter as parameters (fakes in tests): on Windows the factory `native` gives opens it, or
    /// the open fails when there is none, and `cpal` is never asked. Elsewhere `cpal` opens it and
    /// `native` is never called: each platform asks exactly one boundary.
    pub(crate) fn open_on(
        audio: &crate::AudioConfig,
        windows: bool,
        native: impl FnOnce() -> Option<Box<dyn ab::BackendFactory>>,
        cpal: &dyn ab::BackendFactory,
    ) -> Result<Recorder, String> {
        if !windows {
            return Recorder::open_through(audio, cpal);
        }
        let native = native().ok_or_else(|| crate::backend::native::unserved(audio))?;
        Recorder::open_through(audio, &*native)
    }

    pub(crate) fn open_through(audio: &crate::AudioConfig, factory: &dyn ab::BackendFactory) -> Result<Recorder, String> {
        let backend = factory.backend(audio.system.as_deref()).ok_or("no audio system")?;
        let plan = backend.plan_capture(&ab::InputWish { device: audio.input.clone(), rate: audio.sample_rate, period: audio.buffer_size })?;
        // The chosen buffer size first; if the device refuses it, its default.
        let mut failure = "no usable input stream".to_string();
        let mut opened = None;
        for (index, request) in plan.attempts.iter().enumerate() {
            match Recorder::build(&*backend, &plan.endpoint, request, None, None, crate::system_audio::requested(audio)) {
                Ok(recorder) => {
                    opened = Some(recorder);
                    break;
                }
                Err(error) => {
                    if index + 1 < plan.attempts.len() {
                        log::warn!("cannot open the input with buffer {:?}: {error}; using the device default", request.period);
                    }
                    failure = error.to_string();
                }
            }
        }
        let mut recorder = opened.ok_or(failure)?;
        recorder.start()?;
        // The session's output already runs: the loopback may open now (see `crate::system_audio`).
        if crate::system_audio::requested(audio) {
            recorder.attach_system_audio(crate::system_audio::open(audio));
        }
        Ok(recorder)
    }

    /// Build the input stream on `endpoint` (the output's own ASIO device) at `rate` and exactly
    /// `period`, without starting it: [`Player`](crate::Player) builds it before the output so
    /// the driver creates both directions' buffers once, then starts both ([`Recorder::start`]).
    /// `mode` is the output's: both streams open in the same one.
    /// The buffer must be the output's: cpal sizes the input's scratch buffer at build time,
    /// and the output's build recreates the buffers at its own size. `loop_probe` is the Player's
    /// loopback calibration probe, which the capture callback feeds.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_on(
        backend: &dyn ab::Backend,
        endpoint: &ab::Endpoint,
        rate: u32,
        period: ab::Period,
        mode: ab::Mode,
        progress: start::InputProgress,
        calibration: Option<ab::Calibration>,
        loop_probe: Option<Arc<crate::loop_probe::LoopProbe>>,
        system_audio: bool,
    ) -> Result<Recorder, ab::OpenError> {
        let format = backend.capture_format(endpoint, Some(rate)).map_err(ab::OpenError::Other)?;
        if format.rate != rate {
            return Err(ab::OpenError::Other(format!("the input does not run at {rate} Hz")));
        }
        let request = ab::OpenRequest { format, period, mode, origin: ab::HostOrigin::default(), calibration };
        Recorder::build(backend, endpoint, &request, Some(progress), loop_probe, system_audio)
    }

    /// The recorder around a new, not yet started input stream on `endpoint`.
    pub(crate) fn build(
        backend: &dyn ab::Backend,
        endpoint: &ab::Endpoint,
        request: &ab::OpenRequest,
        progress: Option<start::InputProgress>,
        loop_probe: Option<Arc<crate::loop_probe::LoopProbe>>,
        system_audio: bool,
    ) -> Result<Recorder, ab::OpenError> {
        let format = request.format;
        // The duplex input ordinal is eligible only where the backend guarantees that each device
        // cycle's capture precedes its render (ASIO, JACK): a paired input whose capture and render
        // loops are separate (paired WASAPI) publishes no input position, so its starts carry none.
        // The strip reader's own position is published for every duplex input all the same: an
        // External Instrument's round trip `T` is measured to it (ADR 0073 amendment 2026-12-16),
        // and it is no input ordinal (it never places a start).
        let reader_progress = progress.clone();
        let progress = progress.filter(|_| backend.capture_precedes_render(endpoint));
        let device_channels = usize::from(format.channels).max(1);
        // System Audio rides on this input as two more channels (see `crate::system_audio`): the
        // pair is reserved now and filled once the loopback is attached.
        let (system, tap) = if system_audio {
            let (state, tap) = crate::system_audio::reserve(device_channels, format.rate);
            (state, Some(tap))
        } else {
            (crate::system_audio::SystemAudio::Off, None)
        };
        let channels = tap.as_ref().map_or(device_channels, crate::system_audio::Tap::channels);
        let ring = CaptureRing::new((format.rate as usize).saturating_mul(channels * RING_SECONDS).min(history::MAX_SAMPLES));
        // A new history for every open: a reopen, a new rate or a new channel count never reads
        // the last open's frames.
        let shared = Arc::new(Shared::with_history(ring, history::InputHistory::new(format.rate, channels)));
        let monitor = InputRing::with_pairing(channels, format.rate, backend.capture_precedes_render(endpoint));
        if tap.is_some() {
            monitor.set_system_channel(device_channels);
        }
        // Before the capture can run: an input that may carry the computer's own playback is not
        // heard until the output it feeds has judged it.
        monitor.set_source(crate::input_source::source(&crate::input_source::OpenedInput {
            system: backend.system(),
            name: &endpoint.name,
            id: &endpoint.id,
            channel_names: &backend.channel_names(endpoint, ab::Direction::Input),
            virtual_ports: &backend.guarded_ports(endpoint),
        }));
        let (callback_clock, clock) = crate::device_clock::stream_clock(crate::device_clock::Direction::Input, format.rate)
            .map_err(|error| ab::OpenError::Other(error.into()))?;
        if let Some(progress) = &reader_progress {
            monitor.set_progress(progress.clone());
        }
        let (capture, on_error) = capture_callbacks(&shared, &monitor, callback_clock, progress, loop_probe, tap);
        let (stream, achieved) = backend.open_capture(endpoint, request, capture, on_error)?;
        let input_identity = stream.opened_capture().unwrap_or_else(|| ab::CaptureEndpoint { id: endpoint.id.clone(), name: endpoint.name.clone() });
        let input_ports = backend.guarded_ports(endpoint);
        let clock = crate::device_clock::MaintainedClock::start(clock)
            .map_err(|error| {
                log::warn!("input clock maintenance unavailable: {error}");
            })
            .ok();
        if let Some(latency) = achieved.latency {
            let frames = (latency.as_nanos() * u128::from(format.rate)).div_ceil(1_000_000_000);
            shared.latency_frames.store(u64::try_from(frames).unwrap_or(NO_LATENCY - 1), Ordering::Relaxed);
        }
        let seen = (0, Instant::now());
        Ok(Recorder {
            monitor,
            shared,
            _stream: Some(stream),
            clock,
            record_start: None,
            latch_input: None,
            placement: None,
            device_name: endpoint.name.clone(),
            input_identity,
            input_ports,
            sample_rate: format.rate,
            channels,
            system_audio: system,
            buffer_frames: achieved.period.frames(),
            latency: achieved.latency,
            sample_format: Some(achieved.format.sample),
            writer: None,
            unplaced: None,
            apart: Vec::new(),
            files: Vec::new(),
            restarts: pass_writer::Restarts::on(backend.capture_precedes_render(endpoint)),
            silent: false,
            seen,
            delivered: None,
        })
    }

    /// This input's history (ADR 0073 rule 3.13): the last four seconds of every channel, kept
    /// whenever the input runs, across takes; bound to this open.
    pub fn input_history(&self) -> &history::InputHistory {
        &self.shared.history
    }

    /// The same, for the audio thread, which writes down how much of the input it had received.
    pub(crate) fn input_history_shared(&self) -> Arc<history::InputHistory> {
        Arc::clone(&self.shared.history)
    }

    /// The first live input channel of the System Audio pair, when this input carries one (it is
    /// silent until the loopback runs).
    pub fn system_channel(&self) -> Option<usize> {
        self.monitor.system_channel()
    }

    /// The device's own input channels (the live input without the System Audio pair).
    pub fn device_channels(&self) -> usize {
        self.system_channel().unwrap_or(self.channels)
    }

    /// Hand the loopback capture to this input's reserved pair (control thread, once, after the
    /// session's output started).
    pub fn attach_system_audio(&mut self, opened: crate::system_audio::Opened) {
        self.system_audio.attach(opened);
        // The pair is not heard until the output this input feeds has compared the endpoints.
        self.monitor.set_system_capture(self.system_audio.captured().cloned());
    }

    /// What Audio Devices shows of System Audio (reading it resets the level meter's peaks).
    pub fn system_audio_report(&self) -> crate::system_audio::Report {
        crate::system_audio::Report { monitoring: self.monitor.system_monitoring(), ..self.system_audio.report(self.sample_rate) }
    }

    /// Whether the System Audio pair of this input is heard, and why not; `None` when the input
    /// carries no capture that runs and still delivers (a capture whose output went away records
    /// nothing any more). Reads no meter (unlike [`Self::system_audio_report`]).
    pub fn system_audio_monitoring(&self) -> Option<crate::system_audio::Monitoring> {
        self.system_audio.capturing().then(|| self.monitor.system_monitoring())
    }

    /// What this input is heard as, where it may carry the computer's own playback
    /// ([`crate::input_source`]); `None` for an input that is heard as the tracks ask.
    pub fn input_monitoring(&self) -> Option<crate::input_source::InputMonitoring> {
        self.monitor.input_monitoring()
    }

    /// The user turns monitoring of this input on or off, for `connection` of
    /// [`Self::input_monitoring`] alone: it is not kept anywhere and ends with the connection.
    /// `false`, and nothing changes, for any other connection and for the monitor of the output
    /// the session plays to.
    pub fn monitor_input(&self, connection: u64, on: bool) -> bool {
        self.monitor.choose_input_monitoring(connection, on)
    }

    /// Start the input stream.
    pub(crate) fn start(&self) -> Result<(), String> {
        if let Some(stream) = &self._stream {
            stream.start().map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// A recorder without a device, for tests.
    #[cfg(test)]
    pub(crate) fn detached(name: &str) -> Recorder {
        Recorder {
            shared: Arc::new(Shared::new(CaptureRing::new(8))),
            monitor: InputRing::new(1, 48_000),
            _stream: None,
            clock: None,
            record_start: None,
            latch_input: None,
            placement: None,
            device_name: name.into(),
            input_identity: ab::CaptureEndpoint { id: name.into(), name: name.into() },
            input_ports: Vec::new(),
            sample_rate: 48_000,
            channels: 1,
            system_audio: crate::system_audio::SystemAudio::Off,
            buffer_frames: None,
            latency: None,
            sample_format: None,
            writer: None,
            unplaced: None,
            apart: Vec::new(),
            files: Vec::new(),
            restarts: pass_writer::Restarts::default(),
            silent: false,
            seen: (0, Instant::now()),
            delivered: None,
        }
    }

    /// Create each take's file and start recording into them: a track's take records the given
    /// input channels into a new file.
    pub fn arm(&mut self, takes: Vec<(TrackId, Vec<usize>, PathBuf)>) -> Result<(), String> {
        self.arm_with(takes, None, None)
    }

    /// Prepare files and bounded input history. Only the applied audio transaction
    /// supplies the timestamp at which samples start belonging to the take.
    pub fn prepare(&mut self, takes: Vec<(TrackId, Vec<usize>, PathBuf)>, start: start::Reader) -> Result<(), String> {
        self.prepare_origin(takes, start, None)
    }

    /// [`Self::prepare`] for a pass with an identity: when `start` carries a press (a punch in on
    /// the fly), each take's file carries the take-origin chunk naming `origin`, the take's index in
    /// `takes` as its member and its track (ADR 0073 amendment 2026-12-13, part 2); otherwise the
    /// files are ordinary.
    pub fn prepare_origin(
        &mut self,
        takes: Vec<(TrackId, Vec<usize>, PathBuf)>,
        start: start::Reader,
        origin: Option<press::PassOrigin>,
    ) -> Result<(), String> {
        let mut followed = self.restarts.next.take();
        if self.has_pending_take() {
            return Err("already recording".into());
        }
        {
            let clock = self.clock.as_mut().ok_or("input clock is unavailable for recording")?;
            // The key, not a validated map: the audio thread falls back to the degraded policy
            // when the clock has not fitted, and says why when there is no fallback.
            let input = clock.key();
            start.mark_audio();
            if input.direction != crate::device_clock::Direction::Input {
                return Err("recording requires this input device's clock".into());
            }
            // Two devices, two clocks: the input's own timing tells what was heard at each boundary.
            let input_start = if followed.is_some() && !self.restarts.duplex {
                let (input_start, edges) = clock.prepare_recording_with_edges(start.clone(), pass_writer::EDGES)?;
                if let Some(pass) = &mut followed {
                    pass.edges = Some(edges);
                }
                input_start
            } else {
                clock.prepare_recording(start.clone())?
            };
            let history = start::History::for_input(self.sample_rate, self.channels).with_early_cap(u64::from(self.sample_rate) / 10);
            let gate = WriterStart::new(start, history, input_start);
            let origin = origin.filter(|_| gate.reader.press().is_some());
            self.restarts.next = followed;
            self.arm_with(takes, Some(gate), origin)
        }
    }

    /// The latch of the take prepared for this pass, for a MIDI pass that must start with it.
    pub fn start_reader(&self) -> Option<start::Reader> {
        self.record_start.clone()
    }

    /// The applied origin survives Stop until the caller has collected the take.
    pub(crate) fn prepared_start(&self) -> Option<start::Ticket> {
        self.record_start.as_ref().map(start::Reader::ticket)
    }

    /// Was the applied start placed without a validated device clock (see
    /// [`start::Reader::fallback`])? Such a take is approximate by up to one audio block.
    pub fn start_approximate(&self) -> bool {
        self.record_start.as_ref().and_then(start::Reader::fallback).is_some_and(|f| f.approximate)
    }

    /// The interface round trip today's placement already removes (ADR 0073 amendment 2026-12-16,
    /// `T`), in input device frames, once the latch is placed: the input frame placed at the latch
    /// (captured when the latch's output frame was presented) less the input frame the strip reads
    /// while it renders that output frame (the monitor reader's own position, published with the
    /// latch), whatever backlog that reader keeps (an unpaired device keeps a block more than the
    /// newest capture block's beginning). None before the latch is placed, and without a duplex
    /// input (an input on another device), where the mapping gives no such pair.
    ///
    /// When the reader's position was not known at the latch (no read yet, or a read about to
    /// realign), the newest capture block's beginning stands in: [`RoundTrip::exact`] is false
    /// and the figure may be short by the reader's backlog.
    pub fn latch_round_trip(&self) -> Option<RoundTrip> {
        let placed = self.latch_input.as_ref()?.frame()?;
        let start = self.record_start.as_ref()?;
        let (read, exact) = match start.strip_frame() {
            Some(read) => (read, true),
            None => (start.fallback()?.input_frame?, false),
        };
        Some(RoundTrip { frames: placed.saturating_sub(read), exact })
    }

    /// Which opening of the input this recorder is: a new value each time an input stream is
    /// built, kept while the opened input moves between the app and the player (held on ASIO).
    pub fn opening(&self) -> u64 {
        self.shared.opening
    }

    /// Whether the take's start has been applied but its input placement is not decided yet (the
    /// observed placement waits for the input's timing): the musician is told after 300 ms.
    pub fn placement_pending(&self) -> bool {
        self.applied_start().is_some() && self.placement.as_ref().is_some_and(|placement| placement.frame() == Ok(None))
    }

    /// Why this pass's takes hold their audio but cannot be placed (#846): the start lies before
    /// the audio the input captured, further than the writer may move it. Their files keep every
    /// frame captured after arm; the caller keeps the pass, not placed, with this reason. Read after
    /// [`Self::finish`]; None for a take placed at its start.
    pub fn unplaced(&self) -> Option<String> {
        self.shared.unplaced.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The applied origin survives Stop until the caller has collected the take.
    pub fn applied_start(&self) -> Option<start::Point> {
        match self.record_start.as_ref()?.status() {
            start::Status::Started(point) => Some(point),
            _ => None,
        }
    }

    fn arm_with(
        &mut self,
        takes: Vec<(TrackId, Vec<usize>, PathBuf)>,
        gate: Option<WriterStart>,
        origin: Option<press::PassOrigin>,
    ) -> Result<(), String> {
        let followed = self.restarts.next.take();
        if self.writer.is_some() {
            return Err("already recording".into());
        }
        let member = |i: usize| u32::try_from(i).map_err(|_| "too many takes in one pass".to_string());
        let takes = takes
            .into_iter()
            .enumerate()
            .map(|(i, (id, inputs, path))| {
                let origin = origin.map(|o| member(i).map(|m| (m, o))).transpose()?;
                TakeWriter::create_origin(id, inputs, path, self.sample_rate, origin)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let live = takes.iter().map(|t| (t.id, Arc::clone(&t.live))).collect();
        let ring = &self.shared.ring;
        ring.tail.store(ring.head.load(Ordering::Acquire), Ordering::Release);
        *self.shared.failed.lock().unwrap_or_else(PoisonError::into_inner) = None;
        *self.shared.refused.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.unplaced = None;
        (self.apart, self.files, self.silent) = (Vec::new(), Vec::new(), false);
        self.shared.files.lock().unwrap_or_else(PoisonError::into_inner).clear();
        *self.shared.unplaced.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.shared.first_frame.store(u64::MAX, Ordering::Relaxed);
        self.shared.lead.reset();
        *self.shared.heard.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.record_start = gate.as_ref().map(|gate| gate.reader.clone());
        self.latch_input = gate.as_ref().map(|gate| gate.input_start.placed());
        self.placement = gate.as_ref().map(|gate| gate.input_start.watch());
        let pass = followed.zip(takes.first()).map(|(pass, first)| PassWriter::new(pass, self.sample_rate, &first.path));
        self.shared.ending.store(false, Ordering::Relaxed);
        *self.shared.followed.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.restarts.running = pass.is_some();
        self.shared.start_capture();
        let (shared, channels) = (Arc::clone(&self.shared), self.channels);
        match std::thread::Builder::new().name("take writer".into()).spawn(move || write_pass_with(&shared, takes, channels, gate, pass)) {
            Ok(w) => self.writer = Some((w, live)),
            Err(e) => {
                self.shared.stop_capture();
                // No writer exists to join. Quiesce any admitted callback before a later arm
                // resets the ring/debt. This waits on the control thread, never the callback.
                self.shared.wait_for_capture();
                return Err(e.to_string());
            }
        }
        Ok(())
    }

    /// What the take recording onto `track` holds so far.
    pub fn live_take(&self, track: TrackId) -> Option<MutexGuard<'_, LiveTake>> {
        let (_, take) = self.writer.as_ref()?.1.iter().find(|(id, _)| *id == track)?;
        Some(take.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Why the input can't go on, if it can't: the device went away or, while recording, stopped
    /// sending audio; its callback hit a bug; or writing a take failed (reported once).
    pub fn trouble(&mut self) -> Option<Trouble> {
        self.trouble_at(Instant::now())
    }

    /// [`Self::trouble`] with the capture-stall watchdog read at `now` (the host's clock: a test
    /// steps it, so no outcome waits on a real instant).
    pub fn trouble_at(&mut self, now: Instant) -> Option<Trouble> {
        self.delivered = Some(Delivered::seen(self.delivered, self.shared.beats.load(Ordering::Relaxed), now));
        if let Some(why) = self.shared.refused.lock().unwrap_or_else(PoisonError::into_inner).take() {
            return Some(Trouble::Clock(why));
        }
        if let Some(e) = self.shared.failed.lock().unwrap_or_else(PoisonError::into_inner).take() {
            return Some(Trouble::Disk(e));
        }
        if let Some(why) = self.fault_text() {
            return Some(Trouble::Device(why));
        }
        let beats = self.shared.beats.load(Ordering::Relaxed);
        if beats != self.seen.0 || !self.shared.armed() {
            self.seen = (beats, now);
        }
        if now.saturating_duration_since(self.seen.1) < STALL {
            return None;
        }
        self.silent = true;
        Some(Trouble::Device(format!("“{}” stopped sending audio", self.device_name)))
    }

    /// What the input's callbacks reported that ends it.
    fn fault_text(&self) -> Option<String> {
        Some(match self.shared.fault.load(Ordering::Relaxed) {
            GONE => format!("“{}” was disconnected", self.device_name),
            BROKEN => "the audio input hit an internal error (see the log)".into(),
            RESET => crate::RESET_REQUESTED_TEXT.into(),
            DRIVER_STALLED => crate::DRIVER_STALLED_TEXT.into(),
            _ => return None,
        })
    }

    /// Why the input of the take being recorded is not known to deliver at `now` (the host's clock), as
    /// [`crate::Player::delivers_at`] says it of the output: it reported a failure, or no block came
    /// lately, long before [`Self::trouble_at`] calls that a stall. None: it delivers, or no take is
    /// recorded. What an input that is not known to deliver lacks up to its end is then not known.
    pub fn failing_at(&mut self, now: Instant) -> Option<InputFailing> {
        self.writer.as_ref()?;
        let (beats, frames) = (self.shared.beats.load(Ordering::Relaxed), self.shared.block_frames.load(Ordering::Relaxed));
        let delivery = Delivered::delivery(self.delivered, beats, now, frames, self.sample_rate);
        if let Some(why) = self.fault_text() {
            return Some(InputFailing::Failed(why));
        }
        self.silent |= delivery != Delivery::Runs;
        match delivery {
            Delivery::Runs => None,
            Delivery::Silent => Some(InputFailing::Failed(format!("“{}” was sending no audio", self.device_name))),
            Delivery::Unconfirmed => Some(InputFailing::Unconfirmed),
        }
    }

    /// Input the current take has lost so far (the full ring refused it, or the backend lost it
    /// and substituted zeros), in milliseconds.
    pub fn lost_ms(&self) -> u64 {
        let frames = self.shared.dropped.load(Ordering::Relaxed) / self.channels.max(1) + self.shared.losses.substituted_frames();
        (frames as u64).saturating_mul(1000) / u64::from(self.sample_rate.max(1))
    }

    /// What the current take has lost so far and from where (see [`Self::finish`]), for the log
    /// line when the loss begins; None while nothing is lost.
    pub fn loss_report(&self) -> Option<String> {
        self.shared.losses.report(self.shared.dropped.load(Ordering::Relaxed) / self.channels.max(1), self.sample_rate)
    }

    /// What a refused recording start is logged with (#429), on the control thread: the applied
    /// start's host time and output frame, both clock maps' quality, residual, offset and revision,
    /// and both streams' reported latencies (`output` and `output_latency` are the Player's).
    pub fn start_figures(&mut self, output: Option<crate::device_clock::ClockReport>, output_latency: Option<Duration>) -> String {
        let map = |m: Option<crate::device_clock::ClockMap>| {
            m.map_or_else(
                || "no map".to_string(),
                |m| format!("{:?}, residual {:.0} ns, offset {:.0} ns, revision {}", m.quality, m.residual_ns, m.offset_ns(), m.revision),
            )
        };
        let start =
            self.applied_start().map_or_else(|| "not applied".to_string(), |p| format!("at host {} ns, output frame {}", p.host_ns, p.output_frame));
        let input = self.clock_report().and_then(|r| r.map);
        format!(
            "recording start {start}; output clock: {}, latency {output_latency:?}; input clock: {}, latency {:?}",
            map(output.and_then(|r| r.map)),
            map(input),
            self.latency
        )
    }

    /// Independently maintained input clock snapshot; separate from output at every rate.
    pub fn clock_report(&mut self) -> Option<crate::device_clock::ClockReport> {
        self.clock.as_mut().map(crate::device_clock::MaintainedClock::report)
    }

    /// A prepared or active take must be finalized and collected before handing
    /// this input back to its device owner.
    pub fn has_pending_take(&self) -> bool {
        self.writer.is_some()
    }

    /// The press of a punch in on the fly admitted now (ADR 0073 definition 1.6 and rule 3.13):
    /// host time now, or `arrival` (a mapped controller's arrival time), and the input's newest
    /// committed frame for the degraded fallback. None without an input clock. An arrival of 0 is
    /// an event without a host stamp: the press is then the admission's (review N9).
    pub fn press(&self, arrival: Option<u64>) -> Option<start::Press> {
        let host_ns = arrival.filter(|&a| a != 0).or_else(|| self.clock.as_ref().and_then(crate::device_clock::MaintainedClock::now_ns))?;
        Some(start::Press { host_ns, fallback: self.press_fallback() })
    }

    /// The input's newest committed frame now, the degraded fallback of a press the host took on
    /// the Player's clock (N7 ruling 4); None before the input committed a frame.
    pub fn press_fallback(&self) -> Option<start::PressFallback> {
        self.shared.history.committed().and_then(|c| Some(start::PressFallback { generation: c.generation, frame: c.end.checked_sub(1)? }))
    }

    /// Main: the press lead could not be placed through the transport history in full; the take is
    /// approximate (ADR 0073 rule 3.13).
    pub fn mark_press_approximate(&self) {
        if let Some(start) = &self.record_start {
            start.mark_approximate();
        }
    }

    /// The take writer's finalized decision on this pass's press lead, once it has written it into
    /// its punch takes' descriptors (ADR 0073 amendment 2026-12-13, part 2.6); None before, and for
    /// a pass without a press. It governs the pass's audio only: the MIDI journal never waits for
    /// it.
    pub fn press_decision(&self) -> Option<press::PressDecision> {
        self.shared.lead.decision()
    }

    /// What became of this pass's press lead (ADR 0073 rule 3.13).
    pub fn press_lead(&self) -> press::PressLead {
        self.shared.lead.report()
    }

    pub fn finish(&mut self) -> Takes {
        // A test feeds the input block by block, not in time: no outcome of it waits on a real instant.
        #[cfg(any(test, feature = "test-hooks"))]
        let now = self.shared.heard.lock().unwrap_or_else(PoisonError::into_inner).map_or_else(Instant::now, |(_, at)| at);
        #[cfg(not(any(test, feature = "test-hooks")))]
        let now = Instant::now();
        self.finish_at(now)
    }

    /// [`Self::finish`] with the time of Stop read at `now`: an input that fell silent before it,
    /// polled or not, leaves what it delivered up to Stop not known.
    fn finish_at(&mut self, now: Instant) -> Takes {
        self.silent |= self.shared.fell_silent(now, self.sample_rate);
        if let Some(start) = &self.record_start {
            start.cancel();
        }
        // What was heard before the last part ended is still to be received: the writer ends the capture then.
        let running = std::mem::take(&mut self.restarts.running);
        if running {
            self.shared.ending.store(true, Ordering::Release);
        } else {
            self.shared.stop_capture();
        }
        #[cfg(feature = "test-hooks")]
        self.hold_writer_for_test(false);
        if !running {
            self.shared.wait_for_capture();
        }
        let ((takes, problem), unplaced) = self.writer.take().map_or_else(Written::default, |(w, _)| {
            w.join().unwrap_or_else(|_| ((Vec::new(), Some("the recording writer stopped unexpectedly; check the take files".into())), None))
        });
        // Closed already, but for a writer that broke off.
        self.shared.stop_capture();
        self.shared.wait_for_capture();
        self.unplaced = unplaced;
        self.apart = self.unplaced.as_mut().map(|unplaced| std::mem::take(&mut unplaced.apart)).unwrap_or_default();
        if !self.apart.is_empty() {
            // Nothing more than parts of takes that have audio: no start was refused.
            self.unplaced = self.unplaced.take().filter(|unplaced| !unplaced.kept.is_empty() || !unplaced.lost.is_empty());
        }
        // A refusal the host had not polled yet is told by the pass's report, never after it.
        *self.shared.refused.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let lost = self.shared.dropped.swap(0, Ordering::Relaxed) / self.channels.max(1);
        // Lost input is silence in every kept file, as in a take.
        let gaps = lost.saturating_add(self.shared.losses.substituted_frames()) as u64;
        // An input that went away, asked for a reset or fell silent stopped counting: what is
        // missing up to Stop is then not known, whatever the counters say.
        let counted = self.shared.fault.load(Ordering::Relaxed) == 0 && !self.silent;
        self.files = std::mem::take(&mut *self.shared.files.lock().unwrap_or_else(PoisonError::into_inner));
        for file in &mut self.files {
            file.capture.gaps = gaps;
            file.capture.known &= counted;
        }
        if let Some(unplaced) = &mut self.unplaced {
            unplaced.files.clone_from(&self.files);
        }
        // Never one in place of the other: a failed write must not hide lost input (#184).
        (takes, loss::join(problem, self.shared.losses.report(lost, self.sample_rate)))
    }

    /// Tests: a disk that stops taking the take files' writes. From the next block on, each take
    /// fails through the writer's own error path (as a failed `write_all` does): no later sample is
    /// written, the failure is reported once ([`Self::trouble`]) and the take keeps what it holds.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn fail_writes_for_test(&self) {
        self.shared.fail_writes.store(true, Ordering::Release);
    }

    /// Tests: a take writer the scheduler does not run. While held it takes no input, writes nothing
    /// and decides nothing; the input's callback goes on. Whatever ends the take releases it first, so
    /// the join never waits for the test.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn hold_writer_for_test(&self, hold: bool) {
        self.shared.writer_held.store(hold, Ordering::Release);
    }

    /// Tests: the take writer has refused the recording start and the host has not taken the reason
    /// yet ([`Self::trouble`] takes it, once).
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn start_refusal_waits_for_test(&self) -> bool {
        self.shared.refused.lock().unwrap_or_else(PoisonError::into_inner).is_some()
    }

    /// Tests: a crash of the process, made deterministic. Capture stops, the writer drains
    /// everything the input delivered before this call and writes it to the take files, then ends
    /// without the final header or the empty-file cleanup, as if killed there; the call returns
    /// once the writer has ended (a join, no timing). What a crash recovery then finds is exactly
    /// what was captured, on any machine.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn kill_writer_for_test(&mut self) {
        // Before the cancellation, which only ends the writer's wait: a writer that sees it knows
        // that it is no Stop, and keeps nothing that a crash would not leave.
        self.shared.killed.store(true, Ordering::Release);
        if let Some(start) = &self.record_start {
            start.cancel();
        }
        self.shared.stop_capture();
        self.hold_writer_for_test(false);
        self.shared.wait_for_capture();
        if let Some((w, _)) = self.writer.take() {
            let _ = w.join();
        }
    }
}

impl Recorder {
    /// What became of the captured audio of the last finished pass whose recording start was
    /// refused (none when its start was placed, or it had none); taken once.
    pub fn take_unplaced(&mut self) -> Option<Unplaced> {
        self.unplaced.take()
    }

    /// Every file the last finished pass left, the takes' own and the kept ones, each with what it
    /// holds of the recording (#846).
    pub fn files(&self) -> &[RecordedFile] {
        &self.files
    }

    /// How many frames after its press the placed take begins: its lead is that much shorter than
    /// the press asked for. 0 before the writer decided, and for a take without a press. How the take
    /// is placed does not depend on it.
    pub fn press_missing(&self) -> u64 {
        self.shared.lead.short()
    }

    /// The takes of the last finished pass whose files hold audio, but not all of it: which part,
    /// how much, and the file beside the take that holds it (#846). Apart from
    /// [`Self::take_unplaced`]: these takes' own files are placed, or not, as any other. Taken once.
    pub fn take_apart(&mut self) -> Vec<Apart> {
        std::mem::take(&mut self.apart)
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        // What is still queued for a plan that holds the ring is not heard on an earlier choice.
        self.monitor.connect_input(None);
        self.finish();
    }
}

#[cfg(test)]
fn write_takes(shared: &Shared, takes: Vec<TakeWriter>, channels: usize) -> Takes {
    write_takes_started(shared, takes, channels, None)
}

#[cfg(test)]
fn write_takes_started(shared: &Shared, takes: Vec<TakeWriter>, channels: usize, gate: Option<WriterStart>) -> Takes {
    write_pass(shared, takes, channels, gate).0
}

#[cfg(test)]
fn write_pass(shared: &Shared, takes: Vec<TakeWriter>, channels: usize, gate: Option<WriterStart>) -> Written {
    write_pass_with(shared, takes, channels, gate, None)
}

fn write_block(shared: &Shared, gate: &mut Option<WriterStart>, takes: &mut [TakeWriter], block: &[f32], channels: usize) {
    #[cfg(feature = "test-hooks")]
    if !block.is_empty() && shared.fail_writes.load(Ordering::Acquire) {
        takes.iter_mut().for_each(|take| take.fail("the take could not be written (test seam)"));
    }
    if let Some(gate) = gate {
        if let Err(error) = gate.write(shared, takes, block, channels) {
            shared.stop_capture();
            takes.iter_mut().for_each(|take| take.fail(&error));
        }
    } else {
        takes.iter_mut().for_each(|take| take.write(block, channels));
        // Without a start gate the take begins at the first captured frame.
        let first = shared.first_frame.load(Ordering::Acquire);
        if first != u64::MAX && !block.is_empty() {
            shared.losses.set_origin(first);
        }
    }
}

fn write_pass_with(
    shared: &Shared,
    mut takes: Vec<TakeWriter>,
    channels: usize,
    mut gate: Option<WriterStart>,
    mut pass: Option<PassWriter>,
) -> Written {
    let (mut block, mut header_written, mut reported) = (Vec::new(), Instant::now(), false);
    loop {
        #[cfg(feature = "test-hooks")]
        if shared.writer_held.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        shared.hear(Instant::now());
        if let Some(pass) = &mut pass {
            pass.look();
        }
        let stopping = shared.drain_capture(&mut block);
        // The ring holds interleaved samples and a pop can end mid-frame: write whole frames and
        // keep the remainder for the next pop, so channels never shift.
        let whole = block.len() - block.len() % channels.max(1);
        write_block(shared, &mut gate, &mut takes, &block[..whole], channels);
        block.drain(..whole);
        if let Some((pass, gate)) = pass.as_mut().zip(gate.as_ref())
            && (pass.round(shared, gate, &takes) || (shared.ending.load(Ordering::Acquire) && pass.stopped(gate)))
        {
            shared.stop_capture();
        }
        // A file that keeps audio whose start is not decided or not placed fails as a take's does:
        // said at once, everything written before it kept (#846).
        let failure = || takes.iter().find_map(|t| t.error.clone()).or_else(|| gate.as_ref().and_then(WriterStart::error));
        if !reported && let Some(e) = failure() {
            *shared.failed.lock().unwrap_or_else(PoisonError::into_inner) = Some(e);
            reported = true;
        }
        if stopping {
            // No producer remains. Preserve the final overflow duration even if the device
            // never calls us again. Bound writer scratch instead of allocating the entire debt.
            let mut owed = shared.pending_silence.swap(0, Ordering::Relaxed);
            let chunk = 8192 * channels.max(1);
            while owed > 0 && takes.iter().any(|t| t.error.is_none()) {
                let n = owed.min(chunk);
                block.resize(block.len() + n, 0.0);
                let whole = block.len() - block.len() % channels.max(1);
                write_block(shared, &mut gate, &mut takes, &block[..whole], channels);
                block.drain(..whole);
                owed -= n;
            }
            // An applied start may still be in the independent clock worker.
            // Preserve the final input history until that worker acknowledges;
            // no further audio callback is required. Worker teardown fails the
            // pending mapping explicitly instead of leaving this join stranded,
            // and a worker that does not run is given up after a bounded wait
            // counted here: the take is then kept, not placed.
            #[cfg(test)]
            tests::on_finalize_gate();
            let finished = match gate.as_ref().map_or(Ok(true), WriterStart::finished) {
                Ok(false) if gate.as_mut().is_some_and(WriterStart::waited_out) => Err(start::UNANSWERED),
                finished => finished,
            };
            let finished = match finished {
                Ok(finished) => finished,
                // Refused at Stop: everything captured is in the history by now.
                Err(reason) => {
                    if let Some(gate) = gate.as_mut() {
                        gate.refuse(shared, &takes, &[], channels, reason, writer_start::Told::AtStop);
                    }
                    true
                }
            };
            if finished || takes.iter().all(|take| take.error.is_some()) {
                break;
            }
            #[cfg(test)]
            tests::on_placement_wait();
        }
        if header_written.elapsed() >= Duration::from_secs(1) {
            header_written = Instant::now();
            takes.iter_mut().for_each(TakeWriter::write_header);
            if let Some(gate) = gate.as_mut() {
                gate.write_headers();
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // A killed writer (tests) leaves its files as they are, header and all.
    #[cfg(feature = "test-hooks")]
    if shared.killed.load(Ordering::Acquire) {
        return Written::default();
    }
    if let Some((pass, gate)) = pass.zip(gate.as_mut()) {
        gate.finish_moving(&mut takes);
        *shared.followed.lock().unwrap_or_else(PoisonError::into_inner) = pass.finish(gate, &takes);
    }
    let mut files = Vec::new();
    let written = close_into(takes, gate, &mut files);
    *shared.files.lock().unwrap_or_else(PoisonError::into_inner) = files;
    written
}

/// The pass's files once the writer is done: each take's header, an empty take's file removed, a
/// refused start's kept files closed ([`unplaced::Refused::finish`]).
/// `files`: every file that is left, with what it holds of the recording.
fn close_into(mut takes: Vec<TakeWriter>, gate: Option<WriterStart>, files: &mut Vec<RecordedFile>) -> Written {
    // Without a start gate the takes begin at the first captured frame.
    let beginning = gate.as_ref().map_or((0, true), WriterStart::beginning);
    let before_press = gate.as_ref().map_or_else(press::BeforePress::default, WriterStart::before_press);
    let from_latch = gate.as_ref().and_then(WriterStart::begins_from_latch);
    let mut unplaced = gate.and_then(|gate| gate.close(&mut takes));
    let mut own = unplaced::takes_left(&takes, beginning, from_latch, &mut unplaced);
    own.iter_mut().for_each(|file| (file.capture.before_press, file.capture.latency_unreported) = before_press.in_file(file.frames));
    files.extend(unplaced.iter().flat_map(|unplaced| unplaced.files.iter().cloned()).chain(own));
    let (mut done, mut problem) = (Vec::new(), None);
    for mut t in takes {
        t.write_header();
        let file = t.path.file_name().map_or_else(|| t.path.display().to_string(), |n| n.to_string_lossy().into_owned());
        if let Some(note) = t.zeros.note(&file, t.rate) {
            log::info!("recording: {note}");
        }
        if t.frames != 0 {
            done.push((t.id, t.path));
        } else if !t.kept_without_audio() {
            let _ = std::fs::remove_file(&t.path);
        }
        problem = problem.or(t.error);
    }
    ((done, problem), unplaced)
}

/// [`close_into`] for a pass whose files nobody asks for.
#[cfg(test)]
fn close_pass(takes: Vec<TakeWriter>, gate: Option<WriterStart>) -> Written {
    close_into(takes, gate, &mut Vec::new())
}

#[cfg(test)]
mod history_capture_tests;
mod loss;
mod pass_lines;
pub(crate) mod pass_writer;
use pass_writer::PassWriter;
pub use pass_writer::{Followed, FollowedPass};
mod take_writer;
use take_writer::TakeWriter;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::{KeptForTest, keep_for_test};
mod unplaced;
#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
pub use unplaced::partially_kept_for_test;
pub use unplaced::{Apart, Part, RecordedFile, Unplaced};
mod writer_start;
use writer_start::WriterStart;

mod input_levels;
pub use input_levels::InputLevels;
mod monitor;
pub use monitor::{ALIGNED_BACKLOG_BLOCKS_PAIRED, ALIGNED_BACKLOG_BLOCKS_UNPAIRED, Coordinates, InputRing, MonitorTelemetry};
