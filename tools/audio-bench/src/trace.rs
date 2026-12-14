//! `--stamp-trace <file.csv>`: record the stamp of every device callback, per direction, as the
//! CSV of the saved Focusrite trace (`transit_playback::device_clock::stamp_trace`), to qualify
//! recording-start placement against real driver timing.
//!
//! The callbacks only push one fixed-size [`Row`] into a ring prepared before the stream starts
//! (a full ring counts the drop and never blocks). A control thread drains the rings, keeps the
//! rows as text and measures the stamp-phase jump; the file is written once the streams stopped,
//! because its header names devices the driver reports only when it opens. The file holds no
//! audio and nothing that names the user or the machine.

use crate::midi_roundtrip::Interrupt;
use crate::session::{Callbacks, Opened, Request};
use crate::{Config, Kind, asio_backend, cpal_backend, fake, resolve_asio_device, session, wasapi_backend};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use transit_audio_backend as ab;
use transit_playback::device_clock::stamp_trace::{Row, column_header, comment};

/// The measurement time of `--stamp-trace` when `--seconds` is not given.
pub const DEFAULT_SECONDS: f64 = 60.0;
/// The longest `--stamp-trace` run: the ring and the text stay small, and a forgotten run ends.
pub const MAX_SECONDS: f64 = 600.0;
/// The rate a capture asks for when `--rate` is not given: what transit asks for a new session
/// (the session rate first; a device that cannot open it runs at its own rate).
pub const DEFAULT_RATE: u32 = 48_000;
/// The rate of the fake backend when `--stamp-trace` is given none.
pub const FAKE_DEFAULT_RATE: u32 = DEFAULT_RATE;
/// Rows each direction's ring holds: seconds of slack for a stalled drain at small periods.
pub const RING_ROWS: usize = 16_384;

/// What the tester was doing during the capture: a fixed list, so a label can carry nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Condition {
    #[default]
    Idle,
    Load,
    Xrun,
    DeviceChange,
}

impl Condition {
    pub fn name(self) -> &'static str {
        match self {
            Condition::Idle => "idle",
            Condition::Load => "load",
            Condition::Xrun => "xrun",
            Condition::DeviceChange => "device-change",
        }
    }
}

impl std::str::FromStr for Condition {
    type Err = String;
    fn from_str(text: &str) -> Result<Self, String> {
        [Condition::Idle, Condition::Load, Condition::Xrun, Condition::DeviceChange]
            .into_iter()
            .find(|c| c.name() == text)
            .ok_or_else(|| format!("--condition: expected idle, load, xrun or device-change, got {text:?}"))
    }
}

/// How one capture runs.
#[derive(Debug, Clone)]
pub struct Options {
    /// Rows each direction's ring holds.
    pub capacity: usize,
    pub condition: Condition,
    /// Ctrl+C: ends the wait early; the file is still written.
    pub interrupt: Option<Arc<Interrupt>>,
}

impl Default for Options {
    fn default() -> Self {
        Self { capacity: RING_ROWS, condition: Condition::default(), interrupt: None }
    }
}

const INPUT: usize = 0;
const OUTPUT: usize = 1;

fn lane_of(direction: ab::Direction) -> usize {
    if direction == ab::Direction::Input { INPUT } else { OUTPUT }
}

/// The callback side of one direction: counts callbacks and frames and pushes one row each.
/// Nothing in [`Lane::record`] allocates, locks or waits.
pub struct Lane {
    direction: ab::Direction,
    producer: rtrb::Producer<Row>,
    dropped: Arc<AtomicU64>,
    rate: Arc<AtomicU32>,
    index: u64,
    next_frame: u64,
}

/// The control side of one direction's ring.
pub struct Sink {
    consumer: rtrb::Consumer<Row>,
    dropped: Arc<AtomicU64>,
}

/// A ring of `capacity` rows for `direction`; `rate` is read at each callback (the nominal rate,
/// set once the stream opened).
pub fn lane(direction: ab::Direction, capacity: usize, rate: Arc<AtomicU32>) -> (Lane, Sink) {
    let (producer, consumer) = rtrb::RingBuffer::new(capacity);
    let dropped = Arc::new(AtomicU64::new(0));
    (Lane { direction, producer, dropped: Arc::clone(&dropped), rate, index: 0, next_frame: 0 }, Sink { consumer, dropped })
}

impl Lane {
    /// One callback of `frames` frames with `stamp` (callback side).
    pub fn record(&mut self, stamp: ab::Stamp, frames: usize) {
        let row = Row {
            open: 0,
            direction: self.direction,
            index: self.index,
            first_frame: self.next_frame,
            frames: u32::try_from(frames).unwrap_or(u32::MAX),
            nominal_rate: self.rate.load(Ordering::Relaxed),
            stamp,
        };
        // Counted in the index and the frame ordinal either way, so a drop shows as a gap.
        self.index += 1;
        self.next_frame += frames as u64;
        if self.producer.push(row).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// What the control side keeps of a run: the rows as text and the figures of the summary.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Collected {
    pub text: String,
    pub rows: [u64; 2],
    pub dropped: [u64; 2],
    /// Faults the backend reported to the streams' error callbacks during the run.
    pub stream_errors: u64,
    /// Whether Ctrl+C ended the run before its time was up.
    pub interrupted: bool,
    /// The largest change of `host_callback_ns - backend_callback_ns` between adjacent callbacks
    /// of one direction, nanoseconds (valid stamps only).
    pub max_phase_jump_ns: u64,
    last_phase: [Option<i128>; 2],
}

impl Collected {
    /// Keep one row (control side).
    pub fn push(&mut self, row: &Row) {
        let lane = lane_of(row.direction);
        self.text.push_str(&row.line());
        self.text.push('\n');
        self.rows[lane] += 1;
        if row.stamp.quality == ab::Quality::Invalid {
            return;
        }
        let phase = i128::from(row.stamp.host_callback_ns) - i128::from(row.stamp.backend_callback_ns);
        if let Some(last) = self.last_phase[lane] {
            let jump = u64::try_from((phase - last).unsigned_abs()).unwrap_or(u64::MAX);
            self.max_phase_jump_ns = self.max_phase_jump_ns.max(jump);
        }
        self.last_phase[lane] = Some(phase);
    }

    /// Move what the rings hold into `self`; whether any row moved.
    pub fn drain(&mut self, sinks: &mut [Sink; 2]) -> bool {
        let mut any = false;
        for sink in sinks.iter_mut() {
            while let Ok(row) = sink.consumer.pop() {
                self.push(&row);
                any = true;
            }
        }
        any
    }

    /// Read the final drop counts (after the streams stopped and the last drain).
    pub fn finish(&mut self, sinks: &[Sink; 2]) {
        for (count, sink) in self.dropped.iter_mut().zip(sinks) {
            *count = sink.dropped.load(Ordering::Relaxed);
        }
    }

    /// The trailer comment line: what a reader checks before trusting the rows.
    pub fn trailer(&self) -> String {
        comment(&format!(
            "trailer: rows_input={} rows_output={} dropped_input={} dropped_output={} stream_errors={} interrupted={}",
            self.rows[INPUT],
            self.rows[OUTPUT],
            self.dropped[INPUT],
            self.dropped[OUTPUT],
            self.stream_errors,
            u8::from(self.interrupted)
        ))
    }
}

/// The callbacks of a run: silence out, input read and dropped, one row per callback.
pub struct Recorder {
    capacity: usize,
    rates: [Arc<AtomicU32>; 2],
    sinks: [Mutex<Option<Sink>>; 2],
    errors: Arc<AtomicU64>,
}

impl Recorder {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            rates: [Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0))],
            sinks: [Mutex::new(None), Mutex::new(None)],
            errors: Arc::new(AtomicU64::new(0)),
        }
    }

    fn lane(&self, direction: ab::Direction) -> Lane {
        let index = lane_of(direction);
        let (lane, sink) = lane(direction, self.capacity, Arc::clone(&self.rates[index]));
        // A later attempt replaces an earlier one that failed to open and recorded nothing.
        if let Ok(mut slot) = self.sinks[index].lock() {
            *slot = Some(sink);
        }
        lane
    }

    fn take_sinks(&self) -> Result<[Sink; 2], String> {
        let take = |index: usize| self.sinks[index].lock().ok().and_then(|mut slot| slot.take()).ok_or_else(|| "a stream did not open".to_string());
        Ok([take(INPUT)?, take(OUTPUT)?])
    }
}

impl Callbacks for Recorder {
    fn render(&self, _channel: usize) -> ab::RenderCallback {
        let mut lane = self.lane(ab::Direction::Output);
        Box::new(move |block| {
            block.render(&mut |chunk| chunk.fill(0.0));
            lane.record(block.stamp, block.frames);
        })
    }
    fn capture(&self, _channel: usize) -> ab::CaptureCallback {
        let mut lane = self.lane(ab::Direction::Input);
        Box::new(move |block| {
            block.chunks(&mut |_, _| {});
            lane.record(block.stamp, block.frames);
        })
    }
    fn error(&self, _render: bool) -> ab::ErrorCallback {
        let errors = Arc::clone(&self.errors);
        Box::new(move |_| {
            errors.fetch_add(1, Ordering::Relaxed);
        })
    }
    fn render_opened(&self, achieved: &ab::Achieved) -> Result<(), String> {
        self.rates[OUTPUT].store(achieved.format.rate, Ordering::Relaxed);
        Ok(())
    }
    fn capture_opened(&self, achieved: &ab::Achieved) -> Result<(), String> {
        self.rates[INPUT].store(achieved.format.rate, Ordering::Relaxed);
        Ok(())
    }
}

/// What a finished capture holds.
#[derive(Debug, Clone)]
pub struct Capture {
    pub kind: Kind,
    pub system: String,
    pub opened: Opened,
    pub requested_period: Option<u32>,
    pub seconds: f64,
    pub condition: Condition,
    /// What the run asked of the backend; a rate of 0 is "not given" (the capture asked for
    /// [`DEFAULT_RATE`]), no period is the driver's own.
    pub request: Request,
    pub collected: Collected,
}

/// A named device must be one the backend lists: the cpal and WASAPI plans fall back to the default
/// output for an unknown name, which would record on a device the tester did not choose.
fn require_listed(backend: &dyn ab::Backend, request: &Request) -> Result<(), String> {
    for (flag, name, direction) in [("--device", &request.device, ab::Direction::Output), ("--in-device", &request.in_device, ab::Direction::Input)] {
        let Some(name) = name else { continue };
        let Ok(listed) = backend.endpoints(direction) else { continue };
        if !listed.is_empty() && !listed.iter().any(|e| e.name == *name || e.id == *name) {
            return Err(format!("{flag} \"{name}\" is not a listed device: run audio-bench --list-devices and give a name exactly as listed"));
        }
    }
    Ok(())
}

/// Run one capture on `backend`. `pace` runs while the streams run (it waits, or in a fake run
/// pumps the blocks) and returns when the measurement time is over.
pub fn capture_on(
    kind: Kind,
    backend: &dyn ab::Backend,
    request: &Request,
    seconds: f64,
    options: &Options,
    pace: &mut dyn FnMut() -> Result<(), String>,
) -> Result<Capture, String> {
    require_listed(backend, request)?;
    let recorder = Recorder::new(options.capacity);
    let stop = Arc::new(AtomicBool::new(false));
    let mut drain: Option<std::thread::JoinHandle<(Collected, [Sink; 2])>> = None;
    // Not given: what transit asks for a new session; every backend falls back to the device's own
    // rate when it cannot open it. The input then asks for the rate the output opened, as the product does.
    let asked = Request { rate: if request.rate == 0 { DEFAULT_RATE } else { request.rate }, ..request.clone() };
    let started = session::run_with_input(backend, &asked, true, &recorder, &mut || {
        let mut sinks = recorder.take_sinks()?;
        let stop = Arc::clone(&stop);
        drain = Some(std::thread::spawn(move || {
            let mut collected = Collected::default();
            loop {
                let stopping = stop.load(Ordering::Acquire);
                let any = collected.drain(&mut sinks);
                if stopping && !any {
                    break;
                }
                if !any {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            }
            (collected, sinks)
        }));
        pace()
    });
    // The streams have stopped: no callback pushes any more, and the drain's last pass takes the rest.
    stop.store(true, Ordering::Release);
    let drained = drain.map(|handle| handle.join().map_err(|_| "the drain thread panicked".to_string())).transpose()?;
    let opened = started?;
    let (mut collected, sinks) = drained.ok_or("the streams never started")?;
    collected.finish(&sinks);
    collected.stream_errors = recorder.errors.load(Ordering::Relaxed);
    collected.interrupted = options.interrupt.as_ref().is_some_and(|i| i.stopped());
    Ok(Capture {
        kind,
        system: ab::Backend::system(backend).to_string(),
        opened,
        requested_period: request.period,
        seconds,
        condition: options.condition,
        request: request.clone(),
        collected,
    })
}

/// Wait `time`, or until `interrupt` (Ctrl+C) asks to stop; whether it did.
pub fn wait_or_interrupt(time: std::time::Duration, interrupt: Option<&Interrupt>) -> bool {
    let end = std::time::Instant::now() + time;
    loop {
        if interrupt.is_some_and(Interrupt::stopped) {
            return true;
        }
        let left = end.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return false;
        }
        std::thread::sleep(left.min(std::time::Duration::from_millis(50)));
    }
}

/// `--stamp-trace`: open the chosen backend as every other mode does and record for
/// `config.seconds`.
pub fn run(config: &Config, options: &Options) -> Result<Capture, String> {
    run_resolved(config, options)
}

fn run_resolved(config: &Config, options: &Options) -> Result<Capture, String> {
    let seconds = config.seconds;
    // One capture records both directions: the output opens beside the input.
    let request = Request { loopback: true, ..config.request.clone() };
    let interrupt = options.interrupt.clone();
    let sleep = move || {
        wait_or_interrupt(std::time::Duration::from_secs_f64(seconds), interrupt.as_deref());
        Ok(())
    };
    match config.kind {
        Kind::Fake => {
            // The fake's own defaults; `request` keeps a rate of 0 for the header.
            let fake_request = Request { rate: if request.rate == 0 { FAKE_DEFAULT_RATE } else { request.rate }, ..request.clone() };
            let period = request.period.unwrap_or(crate::FAKE_DEFAULT_PERIOD);
            let backend = fake::backend(&fake_request, period);
            let script = fake::Script { seconds, ..config.fake.clone() };
            let handle = backend.clone();
            capture_on(config.kind, &backend, &request, seconds, options, &mut || fake::drive(&handle, &fake_request, period, &script))
        }
        Kind::Asio => {
            if request.device.is_none() {
                return Err(
                    "--backend asio needs --device \"<driver name>\" (list the drivers with: audio-bench --list-devices --system ASIO)".into()
                );
            }
            let backend = asio_backend()?;
            let request = resolve_asio_device(&request)?;
            capture_on(config.kind, backend.as_ref(), &request, seconds, options, &mut { sleep })
        }
        Kind::Wasapi => {
            let backend = wasapi_backend()?;
            capture_on(config.kind, backend.as_ref(), &request, seconds, options, &mut { sleep })
        }
        Kind::Cpal => {
            let backend = cpal_backend(config.system.as_deref())?;
            capture_on(config.kind, backend.as_ref(), &request, seconds, options, &mut { sleep })
        }
    }
}

/// Where a Linux stream goes, from the device name the backend reports: an ALSA hardware device,
/// or a plug that a sound server may serve. Only the name is read; nothing is probed.
pub fn linux_route(device: &str) -> &'static str {
    let name = device.trim().to_ascii_lowercase();
    if name.starts_with("hw:") {
        "ALSA hardware device (hw)"
    } else if name.starts_with("plughw:") {
        "ALSA hardware device through the plug converter (plughw)"
    } else if name.starts_with("pipewire") || name.starts_with("pulse") {
        "sound-server plug (PipeWire or PulseAudio)"
    } else if name == "default" || name.starts_with("sysdefault") || name.starts_with("dmix") || name.starts_with("front") {
        "ALSA default plug (goes through a sound server when one runs)"
    } else {
        "unknown (the device name does not say)"
    }
}

fn period_text(achieved: Option<&ab::Achieved>) -> String {
    achieved.and_then(|a| a.period.frames()).map_or_else(|| "unknown".to_string(), |frames| frames.to_string())
}

impl Capture {
    /// Where the rate came from: `given` (`--rate`, opened as asked), `given-fallback` (`--rate`, but
    /// the device opened another), `transit-default` ([`DEFAULT_RATE`], opened as asked) or `device`
    /// (no `--rate`, and the device could not open [`DEFAULT_RATE`], so it ran at its own).
    pub fn rate_source(&self) -> &'static str {
        match (self.request.rate, self.opened.render_rate) {
            (0, rate) if rate == DEFAULT_RATE => "transit-default",
            (0, _) => "device",
            (asked, rate) if asked == rate => "given",
            _ => "given-fallback",
        }
    }

    /// The `#` header: the version, the backend, the devices as the driver names them, the format
    /// and the run. No audio, no user, machine or path.
    pub fn header(&self) -> Vec<String> {
        let mut lines = vec![
            comment("transit audio-bench stamp trace: one row per device callback"),
            comment("Metadata only; no audio. Names the gear and the transit version, never the user or the machine."),
            comment(&format!("transit_version={}", env!("CARGO_PKG_VERSION"))),
            comment(&format!("build={}", crate::BUILD)),
            comment(&format!("backend={}", self.kind.name())),
            comment(&format!("audio_system={}", self.system)),
            comment(&format!("os_family={}", os_family())),
        ];
        if cfg!(target_os = "linux") {
            lines.push(comment(&format!("linux_audio_route={} (read from the device name)", linux_route(&self.opened.device))));
        }
        lines.push(comment(&format!("output_device={}", self.opened.device)));
        lines.push(comment(&format!("input_device={}", self.opened.capture_device.as_deref().unwrap_or("none"))));
        let source = |given: bool| if given { "given" } else { "default" };
        lines.push(comment(&format!("sample_rate_hz={} (rate_source={})", self.opened.render_rate, self.rate_source())));
        lines
            .push(comment(&format!("input_sample_rate_hz={}", self.opened.capture_rate.map_or_else(|| "none".to_string(), |rate| rate.to_string()))));
        lines.push(comment(&format!("mode={:?} (mode_source={})", self.request.mode, source(self.request.mode != ab::Mode::Shared))));
        lines.push(comment(&format!(
            "device_source: output={} input={}",
            source(self.request.device.is_some()),
            source(self.request.in_device.is_some() || self.request.device.is_some())
        )));
        lines.push(comment(&format!(
            "requested_period_frames={} (period_source={})",
            self.requested_period.map_or_else(|| "driver default".to_string(), |p| p.to_string()),
            source(self.requested_period.is_some())
        )));
        lines.push(comment(&format!(
            "output_period_frames={} input_period_frames={}",
            period_text(Some(&self.opened.render)),
            period_text(self.opened.capture.as_ref())
        )));
        lines.push(comment(&format!("capture_seconds={}", self.seconds)));
        lines.push(comment(&format!("condition={}", self.condition.name())));
        lines.push(comment("Rows are in callback order within a direction; across the two directions they are not in time order."));
        lines.push(comment(
            "Uncalibrated: no loopback calibration is applied, so ASIO and paired WASAPI show BackendEstimate where the product may show Measured.",
        ));
        lines.push(comment(
            "The output plays silence; the input is the subject. A row with frames=0 is a callback that delivered no frames: a replay skips it (it leaves the ordinal unchanged).",
        ));
        lines.push(comment(
            "Times are nanoseconds. Backend times are signed offsets from the stream's first callback; host times are from the process start.",
        ));
        lines.push(column_header());
        lines
    }

    /// The whole file: header, rows, trailer.
    pub fn file_text(&self) -> String {
        let mut text = self.header().join("\n");
        text.push('\n');
        text.push_str(&self.collected.text);
        text.push_str(&self.collected.trailer());
        text.push('\n');
        text
    }

    /// The one line a tester reads: did it work.
    pub fn summary(&self) -> String {
        let c = &self.collected;
        format!(
            "stamp trace{} (build {}): input {} callbacks, output {} callbacks, dropped {} (input {}, output {}), stream errors {}, largest adjacent stamp-phase jump {:.3} ms",
            if c.interrupted { " (ended early by Ctrl+C)" } else { "" },
            crate::BUILD,
            c.rows[INPUT],
            c.rows[OUTPUT],
            c.dropped[INPUT] + c.dropped[OUTPUT],
            c.dropped[INPUT],
            c.dropped[OUTPUT],
            c.stream_errors,
            c.max_phase_jump_ns as f64 / 1e6
        )
    }
}

/// `windows`, `macos` or `linux`.
pub fn os_family() -> &'static str {
    std::env::consts::OS
}
