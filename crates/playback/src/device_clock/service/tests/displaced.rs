//! A recording start under displaced input stamps: a device-free stream rig and a frame-truth
//! oracle that never uses the fitter's or any placement estimator's arithmetic.
//!
//! The stream's true capture line is `opened + frame / rate` (optionally scaled: a device whose
//! frames take longer than nominal), moved forward for good by every dropout (frames lost, ordinals
//! continuous, nothing declared). Each callback reports the capture instant of its first frame, its
//! backend callback instant and its host callback instant; a [`Shift`] or a per-callback pattern
//! displaces some of those stamps without moving the truth. The oracle places a start from the
//! truth alone: integer arithmetic over the true line, `None` for a start inside a dropout or
//! before the stream began.
use crate::device_clock::{Quality, Stamp};

/// The host time of frame 0's capture unless a case opens elsewhere.
pub(super) const OPENED: u64 = 1_000_000_000;
pub(super) const MS: i64 = 1_000_000;
/// A callback runs this long after its block's last frame was captured.
pub(super) const WAKE: u64 = 500_000;
const EIGHTHS: [u64; 6] = [8, 6, 10, 8, 7, 9];
const NS: u128 = 1_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// Only the capture stamp (the backend's first-frame time) moves.
    Capture,
    /// Only the host callback stamp moves.
    Host,
    /// Capture, backend callback and host stamps move alike (all stamps, not the frames).
    Common,
    /// The backend's callback and first-frame times move alike (a backend clock correction): the
    /// paired capture time `host + frame - callback` stays truthful.
    Backend,
    /// The callback is dispatched late: it is delivered, host-stamped and backend-callback-stamped
    /// later; the capture stamp stays truthful.
    Dispatch,
    /// A dropout: the frames were captured later; truth moves with every stamp, for good.
    Gap,
}

/// Displace `kind` stamps by `ns` for callbacks `from..from + len`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Shift {
    pub kind: Kind,
    pub ns: i64,
    pub from: u64,
    pub len: u64,
}

impl Shift {
    pub(super) const fn new(kind: Kind, ns: i64, from: u64, len: u64) -> Self {
        Self { kind, ns, from, len }
    }
    /// Displace `kind` stamps by `ns` from callback `from` on.
    pub(super) const fn onward(kind: Kind, ns: i64, from: u64) -> Self {
        Self { kind, ns, from, len: u64::MAX }
    }
    /// A dropout of `ns` before callback `from`'s block.
    pub(super) const fn gap(ns: i64, from: u64) -> Self {
        Self { kind: Kind::Gap, ns, from, len: u64::MAX }
    }
    fn covers(&self, callback: u64) -> bool {
        callback >= self.from && callback - self.from < self.len
    }
}

/// Block lengths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Blocks {
    /// Every block is one period.
    Fixed,
    /// Lengths cycle through 1, 3/4, 5/4, 1, 7/8 and 9/8 of the period.
    Eighths,
    /// Even callbacks deliver the first length, odd ones the second.
    Alternate(u64, u64),
}

/// When the clock worker services its pump.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Cadence {
    /// Once after every delivered callback.
    EveryCallback,
    /// Every 5 ms of host time (the worker's park period).
    Every5Ms,
    /// Once after every third delivered callback (a worker that fell behind).
    EveryThird,
    /// Every 50 ms through a publication lane of four observations: publication overflows (holes).
    Every50MsOverflow,
    /// Only at these absolute host times, then every 5 ms after the last.
    Steps(Vec<u64>),
}

/// The device shape a start is recorded on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shape {
    /// A separate input: the start carries no input ordinal.
    Separate,
    /// Paired WASAPI: a duplex open whose capture and render loops are separate
    /// (`capture_precedes_render` false).
    PairedWasapi,
    /// ASIO or JACK: a duplex open whose capture callback precedes its render callback in each
    /// device cycle (`capture_precedes_render` true).
    Eligible,
}

impl Shape {
    /// The backend capability the placement design keys ordinal eligibility on.
    pub(super) fn capture_precedes_render(self) -> bool {
        self == Self::Eligible
    }
}

#[derive(Clone, Debug)]
pub(super) struct Case {
    pub period: u64,
    pub rate: u64,
    pub blocks: Blocks,
    pub cadence: Cadence,
    pub shape: Shape,
    pub shifts: Vec<Shift>,
    /// Per-callback displacements of one kind (never [`Kind::Gap`]), in ns.
    pub patterns: Vec<(Kind, fn(u64) -> i64)>,
    /// The start's host time, after `opened`.
    pub latch: u64,
    /// Callbacks whose stamps are invalid (no declaration).
    pub invalid: Option<fn(u64) -> bool>,
    /// These callbacks' stamps are invalid too (no declaration): a generated cut.
    pub unusable: Vec<u64>,
    /// Callbacks whose stamps declare a reset of acquisition (invalid with the declaration).
    pub declared: Vec<u64>,
    /// Callbacks whose observation is lost from publication (the ordinal still advances).
    pub dropped: Option<fn(u64) -> bool>,
    /// The host time of frame 0's capture.
    pub opened: u64,
    /// The stream delivers only this many callbacks.
    pub callbacks: Option<u64>,
    /// The backend clock runs at `num / den` of host time (both backend stamps).
    pub backend_scale: Option<(u64, u64)>,
    /// Each frame truly takes `num / den` of its nominal duration.
    pub line_scale: Option<(u64, u64)>,
    /// The device ordinal of the stream's first frame.
    pub base_frame: u64,
    /// Subtracted from both backend stamps (a backend clock with its own origin).
    pub backend_offset: i64,
    /// How the backend stamps a block's capture: [`Convention::End`] by default.
    pub convention: Convention,
    /// Invalid stamps carry all-zero times, as `Stamp::INVALID` (a native WASAPI timestamp error, a
    /// clock that could not be read); otherwise they keep the rig's times.
    pub zero_invalid: bool,
}

/// A backend's stamping convention for a captured block (the code's own backends).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Convention {
    /// The capture stamp is the true first frame's capture time, at or before the callback by at
    /// least the block's duration: native ASIO, native WASAPI, cpal (CoreAudio, ALSA).
    End,
    /// The capture stamp IS the backend callback stamp (one reading: the cycle start), so the
    /// block's later frames end after it: native JACK, and PipeWire through its JACK interface
    /// (`audio-jack/src/engine.rs`, "the frame times are the callback time"). The paired capture
    /// time `host + capture - callback` is then the host stamp itself: the evidence lags the true
    /// line by the block and the wake-up ([`Case::lag`]), a constant offset no placement can see
    /// (the maintainer's accepted limitation: "Exact is relative to the available device timing
    /// evidence"), so the oracle judges a `Start` stream on that evidence line. A late dispatch does
    /// not move the reading (JACK reads the cycle start, not the arrival). Fixed blocks only (a JACK
    /// period is fixed).
    Start,
}

impl Case {
    pub(super) fn new(period: u64, rate: u64, latch: u64, shifts: &[Shift]) -> Self {
        Self {
            period,
            rate,
            blocks: Blocks::Fixed,
            cadence: Cadence::Every5Ms,
            shape: Shape::Separate,
            shifts: shifts.to_vec(),
            patterns: Vec::new(),
            latch,
            invalid: None,
            unusable: Vec::new(),
            declared: Vec::new(),
            dropped: None,
            opened: OPENED,
            callbacks: None,
            backend_scale: None,
            line_scale: None,
            base_frame: 0,
            backend_offset: 0,
            convention: Convention::End,
            zero_invalid: false,
        }
    }
    /// How far the device's timing evidence lags the true line: none under [`Convention::End`];
    /// the block and the wake-up under [`Convention::Start`]. The oracle's line (`truth`,
    /// `true_ns`, `middle`) is the evidence line.
    pub(super) fn lag(&self) -> u64 {
        match self.convention {
            Convention::End => 0,
            Convention::Start => self.line(self.period) + WAKE,
        }
    }
    /// The start's host time.
    pub(super) fn at(&self) -> u64 {
        self.opened + self.latch
    }
    pub(super) fn frames(&self, callback: u64) -> u64 {
        match self.blocks {
            Blocks::Fixed => self.period,
            Blocks::Eighths => self.period * EIGHTHS[(callback % 6) as usize] / 8,
            Blocks::Alternate(even, odd) => {
                if callback.is_multiple_of(2) {
                    even
                } else {
                    odd
                }
            }
        }
    }
    /// The first frame of callback `callback`'s block, counted from the stream's first frame.
    pub(super) fn first_frame(&self, callback: u64) -> u64 {
        match self.blocks {
            Blocks::Fixed => callback * self.period,
            // A whole cycle of the pattern is six periods.
            Blocks::Eighths => callback / 6 * 6 * self.period + (0..callback % 6).map(|k| self.frames(k)).sum::<u64>(),
            Blocks::Alternate(even, odd) => callback / 2 * (even + odd) + callback % 2 * even,
        }
    }
    /// The callback whose block holds the frame at `after` ns past the open (no dropout before it).
    pub(super) fn callback_at(&self, after: u64) -> u64 {
        let frame = after * self.rate / 1_000_000_000;
        (0..).find(|&k| self.first_frame(k + 1) > frame).unwrap_or(0)
    }
    /// The middle of callback `callback`'s block, in ns past the open, by the true line.
    pub(super) fn middle(&self, callback: u64) -> u64 {
        self.true_ns(self.first_frame(callback) + self.frames(callback) / 2) - self.opened
    }
    /// The nominal-rate duration of `frames` frames on the true line (scaled), floored.
    fn line(&self, frames: u64) -> u64 {
        let (num, den) = self.line_scale.unwrap_or((1, 1));
        (u128::from(frames) * NS * u128::from(num) / (u128::from(self.rate) * u128::from(den))) as u64
    }
    fn gaps(&self) -> impl Iterator<Item = &Shift> {
        self.shifts.iter().filter(|s| s.kind == Kind::Gap)
    }
    /// Time lost to dropouts before `frame` (relative) was captured.
    fn lost_before(&self, frame: u64) -> u64 {
        self.gaps().filter(|s| self.first_frame(s.from) <= frame).map(|s| s.ns.unsigned_abs()).sum()
    }
    /// When frame `frame` (relative to the stream's first) was truly captured, on the host clock.
    /// On the evidence line ([`Case::lag`]).
    pub(super) fn true_ns(&self, frame: u64) -> u64 {
        self.opened + self.line(frame) + self.lost_before(frame) + self.lag()
    }
    /// The oracle: the device frame truly captured at host time `host` (nearest), from the true
    /// line alone. `None` before the stream began, inside a dropout, or after the stream's last
    /// block (no frame was captured then).
    pub(super) fn truth(&self, host: u64) -> Option<u64> {
        let host = host.checked_sub(self.lag())?;
        if host < self.opened {
            return None;
        }
        let mut gaps: Vec<&Shift> = self.gaps().collect();
        gaps.sort_by_key(|s| s.from);
        let mut lost = 0;
        for gap in gaps {
            let edge = self.opened + self.line(self.first_frame(gap.from)) + lost;
            let ns = gap.ns.unsigned_abs();
            if host >= edge + ns {
                lost += ns;
            } else if host >= edge {
                return None;
            } else {
                break;
            }
        }
        let (num, den) = self.line_scale.unwrap_or((1, 1));
        let elapsed = u128::from(host - self.opened - lost);
        let unit = NS * u128::from(num);
        let frame = ((2 * elapsed * u128::from(self.rate) * u128::from(den) + unit) / (2 * unit)) as u64;
        // A stream that stopped delivering never captured the frames after its last block.
        if self.callbacks.is_some_and(|n| frame >= self.first_frame(n)) {
            return None;
        }
        Some(self.base_frame + frame)
    }
    /// The placement limit: 2 ms at the input rate, rounded up, plus one frame of rounding.
    pub(super) fn limit(&self) -> u64 {
        (2_000_000 * self.rate).div_ceil(1_000_000_000) + 1
    }
    /// Callback `callback`'s displacements: (capture, backend callback, host, delivery), in ns.
    fn displacement(&self, callback: u64) -> (i64, i64, i64, i64) {
        let (mut capture, mut backend, mut host, mut delivery) = (0, 0, 0, 0);
        let patterns = self.patterns.iter().map(|&(kind, error)| Shift::new(kind, error(callback), callback, 1));
        for shift in self.shifts.iter().copied().filter(|s| s.covers(callback)).chain(patterns) {
            match shift.kind {
                Kind::Capture => capture += shift.ns,
                Kind::Host => host += shift.ns,
                Kind::Common => {
                    capture += shift.ns;
                    backend += shift.ns;
                    host += shift.ns;
                }
                Kind::Backend => {
                    capture += shift.ns;
                    backend += shift.ns;
                }
                Kind::Dispatch => delivery += shift.ns,
                Kind::Gap => {}
            }
        }
        (capture, backend, host, delivery)
    }
    /// A host-clock instant moved by `by` and read on the backend clock.
    fn backend_ns(&self, at: u64, by: i64) -> i64 {
        let shifted = i128::from(at) + i128::from(by);
        let (num, den) = self.backend_scale.unwrap_or((1, 1));
        let opened = i128::from(self.opened);
        let read = opened + (shifted - opened) * i128::from(num) / i128::from(den);
        i64::try_from(read - i128::from(self.backend_offset)).expect("the rig's backend stamp fits an i64")
    }
    /// Whether callback `callback` declares a reset of its stream's acquisition.
    pub(super) fn declares(&self, callback: u64) -> bool {
        self.declared.contains(&callback)
    }
    /// Callback `callback`'s delivery time and stamps.
    pub(super) fn stamp(&self, callback: u64) -> (u64, Stamp) {
        let first = self.first_frame(callback);
        let end = first + self.frames(callback);
        // The block ends one frame after its last frame: on this block's side of any later dropout.
        let woke = self.opened + self.line(end) + self.lost_before(first) + WAKE;
        let (capture, backend, host, delivery) = self.displacement(callback);
        let due = u64::try_from(i128::from(woke) + i128::from(delivery)).expect("the rig's delivery time is positive");
        let invalid = self.invalid.is_some_and(|invalid| invalid(callback)) || self.unusable.contains(&callback);
        let (backend_callback_ns, backend_frame_ns) = match self.convention {
            Convention::End => (self.backend_ns(due, backend), self.backend_ns(self.true_ns(first), capture)),
            // One reading for both, moved apart only by a capture-only displacement (which no
            // `Start` backend produces: the stream then fails the convention).
            Convention::Start => {
                let reading = self.backend_ns(self.true_ns(first), backend);
                (reading, reading.saturating_add(capture - backend))
            }
        };
        let mut stamp = Stamp {
            host_callback_ns: u64::try_from(i128::from(due) + i128::from(host)).expect("the rig's host stamp is positive"),
            backend_callback_ns,
            backend_frame_ns,
            quality: if invalid || self.declares(callback) { Quality::Invalid } else { Quality::BackendEstimate },
            offset_uncertainty_ns: None,
            discontinuity: self.declares(callback),
        };
        if self.zero_invalid && stamp.quality == Quality::Invalid {
            (stamp.host_callback_ns, stamp.backend_callback_ns, stamp.backend_frame_ns) = (0, 0, 0);
        }
        (due, stamp)
    }
    /// Whether the first `callbacks` callbacks are a stream the code's own backends can deliver: the
    /// REALISTIC PLACEMENT QUALIFICATION population (the maintainer's ruling of 2026-12-16, the
    /// conditions redefined from the backends' documented conventions in b076j). Each condition
    /// ADMITS a real behavior and EXCLUDES only what no convention produces; an invalid stamp claims
    /// nothing (`Stamp::INVALID`), so only valid stamps are compared, with the last valid one:
    ///
    /// | Condition | Admits | Excludes | Source |
    /// |---|---|---|---|
    /// | Host stamps strictly increase | transit's own monotonic read in each callback; native backends hold it at least 1 ns past the previous | an equal or earlier host stamp (no backend delivers one: the native `Held` adds 1 ns; cpal reads `Instant` per callback, ns or 100 ns resolution, while a block lasts at least 20 us) | `audio-asio/src/engine.rs` `Held::hold`, `audio-jack/src/engine.rs` `Held`, `audio-wasapi/src/render_loop.rs` `Held`, `playback/src/backend/cpal.rs` `Stamper` |
    /// | Each backend stamp steps back by at most `MAX_ESTIMATE_BACKSTEP_NS` (2 ms) | a driver's small backward tick reaching the stamps unclamped (cpal: CoreAudio, ALSA; the recorded Focusrite ASIO trace's 155,424 ns, which native ASIO itself holds flat) | one backend stamp stepping back beyond it while the other does not | `device_clock.rs` `MAX_ESTIMATE_BACKSTEP_NS`; `device_clock/tests/focusrite_asio_trace.csv` 60-61 |
    /// | ...or both backend stamps step back beyond it together (a RESTART), host time continuing | ALSA's trigger timestamp restarting after xrun recovery (cpal, nothing declared) | - | `service/tests/contract_dropouts.rs` `alsa_restart`; kernel timestamping design |
    /// | One block convention throughout: END (capture stamp plus the block's duration at or before the callback) or START (capture stamp equal to the callback stamp) | END: native ASIO, native WASAPI, cpal; START: native JACK and PipeWire through it, whose blocks end up to one block after the stamp | a capture stamp that is neither (a block ending after its callback whose stamp is not the callback's reading), or a stream mixing the two | `audio-jack/src/engine.rs` (frame = callback), `audio-asio/src/engine.rs` and `audio-wasapi/src/capture_loop.rs` (frame at or before the callback) |
    /// | Invalid stamps skipped | WASAPI's all-zero `Stamp::INVALID` after a valid packet on a timestamp error ([`Case::zero_invalid`]) | - | `audio-wasapi/src/capture_loop.rs` `CaptureStamper::stamp`, `audio-backend/src/time.rs` |
    ///
    /// Streams a driver may report against these are robustness fixtures, not qualification
    /// (`displaced_witness.rs`).
    pub(super) fn stream_valid(&self, callbacks: u64) -> bool {
        let tolerance = crate::device_clock::MAX_ESTIMATE_BACKSTEP_NS;
        let mut previous: Option<Stamp> = None;
        let mut convention: Option<Convention> = None;
        (0..callbacks).all(|k| {
            let (_, s) = self.stamp(k);
            if s.quality == Quality::Invalid {
                return true;
            }
            let duration = i64::try_from(u128::from(self.frames(k)) * NS / u128::from(self.rate)).unwrap_or(i64::MAX);
            let this = if s.backend_frame_ns == s.backend_callback_ns {
                Convention::Start
            } else if s.backend_frame_ns.saturating_add(duration) <= s.backend_callback_ns {
                Convention::End
            } else {
                return false;
            };
            if *convention.get_or_insert(this) != this {
                return false;
            }
            let ok = previous.is_none_or(|p| {
                let callback_back = i128::from(p.backend_callback_ns) - i128::from(s.backend_callback_ns);
                let frame_back = i128::from(p.backend_frame_ns) - i128::from(s.backend_frame_ns);
                let small = callback_back <= tolerance && frame_back <= tolerance;
                let restart = callback_back > tolerance && frame_back > tolerance;
                s.host_callback_ns > p.host_callback_ns && (small || restart)
            });
            previous = Some(s);
            ok
        })
    }
    /// Whether every callback before `callbacks` keeps its capture stamp at or before its callback
    /// stamp (an input stamp sequence a backend can report).
    pub(super) fn direction_valid(&self, callbacks: u64) -> bool {
        (0..callbacks).all(|k| {
            let (_, s) = self.stamp(k);
            s.backend_frame_ns <= s.backend_callback_ns
        })
    }
}

/// Capture stamps 2.5 ms early and late on alternate callbacks (even early).
pub(super) fn bursty(callback: u64) -> i64 {
    if callback.is_multiple_of(2) { -2_500_000 } else { 2_500_000 }
}
