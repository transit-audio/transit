//! A scripted backend for tests: no device, deterministic blocks, controllable stamps and
//! failures on demand. The test drives each callback with [`FakeBackend::pump_render`] and
//! [`FakeBackend::pump_capture`], supplying the stamp and the sink or source, so a test can use
//! the real conversion of an adapter or plain `f32` slices ([`SliceSink`], [`SliceSource`]).

use crate::{
    Achieved, Backend, BackendFactory, Calibration, CaptureBlock, CaptureCallback, CaptureEndpoint, CaptureSource, Direction, Endpoint,
    ErrorCallback, Format, InputWish, LinkSnapshot, Mode, OpenError, OpenRequest, OutputWish, Period, Plan, RenderBlock, RenderCallback, RenderSink,
    SCRATCH_FRAMES, SampleFormat, Stamp, Stream, StreamError, StreamStats, WorkerPriority,
};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

#[derive(Default)]
struct State {
    render: Option<RenderCallback>,
    capture: Option<CaptureCallback>,
    render_error: Option<ErrorCallback>,
    capture_error: Option<ErrorCallback>,
    fail_open: Option<OpenError>,
    fail_start: Option<OpenError>,
    host_blocked: bool,
    opens: Vec<(Direction, OpenRequest)>,
    started: [bool; 2],
    /// The snapshot each direction's stream reports (output, input): a pump counts a wake; a test
    /// can script the rest.
    stats: [StreamStats; 2],
    /// Every [`Stream::set_calibration`] so far, in order, with the direction of its stream.
    calibrations: Vec<(Direction, Option<Calibration>)>,
    /// The loopback capture (System Audio): its callback, whether it runs, the endpoint each open
    /// asked for, and the failure the next open meets.
    loopback: Option<CaptureCallback>,
    loopback_error: Option<ErrorCallback>,
    loopback_started: bool,
    loopback_opens: Vec<Option<String>>,
    fail_loopback: Option<OpenError>,
    /// The render endpoint a loopback open without a name records ([`FakeBackend::set_default_output`]);
    /// `None`: this device.
    default_output: Option<CaptureEndpoint>,
    /// Loopback streams do not say which endpoint they record ([`FakeBackend::hide_loopback_endpoint`]).
    loopback_unnamed: bool,
    /// The endpoint name of every capture open, in order.
    capture_endpoints: Vec<String>,
    /// The capture endpoint a capture open on this device reports it opened, as native WASAPI
    /// reports the endpoint paired with its render endpoint ([`Stream::opened_capture`]).
    paired_capture: Option<CaptureEndpoint>,
    /// Links other programs made to the device's ports (one description each), which a render
    /// stream snapshots before a reopen ([`Stream::snapshot_links`]); and what a restore received.
    links: Vec<String>,
    restored: Vec<String>,
    /// Other input devices a duplex open may record from instead of this device's own inputs, as
    /// one JACK client links its inputs to any port group ([`Backend::duplex_capture_endpoint`]).
    inputs: Vec<FakeInput>,
    /// What every stream reports once started, as native JACK's active client does: the buffer it
    /// settled on ([`Stream::period`]), a rebuild it latched ([`Stream::needs_rebuild`]) and a
    /// declined buffer request ([`Stream::period_declined`]).
    started_period: Option<u32>,
    needs_rebuild: bool,
    period_declined: bool,
    /// The streams of the next this-many device opens (counted at each render open, the second of
    /// a duplex open) report a latched rebuild, as native JACK's do when the graph runs another rate.
    latch_opens: u32,
    /// The display-only lines every stream reports ([`Stream::device_lines`]).
    device_lines: Vec<String>,
    /// The live rate every device stream reports ([`Stream::rate`]), as native JACK's sample rate
    /// callback publishes the server's; `None`: the opened rate holds.
    live_rate: Option<u32>,
}

/// One more input device of a JACK-like client: its ports in order, and whether it is a virtual
/// device (its ports guard its paths, [`Backend::guarded_ports`]).
#[derive(Debug, Clone)]
struct FakeInput {
    name: String,
    ports: Vec<String>,
    virtual_device: bool,
}

/// The scripted backend. Clones share one script and one set of streams.
#[derive(Clone)]
pub struct FakeBackend {
    state: Arc<Mutex<State>>,
    name: String,
    /// The device's endpoint identifier when it is not its name ([`Self::with_endpoint_id`]).
    endpoint_id: Option<String>,
    system: String,
    attempts: Vec<OpenRequest>,
    capture_channels: u16,
    duplex: bool,
    /// Channel names (inputs, outputs) the device reports.
    names: (Vec<String>, Vec<String>),
    /// The latency each opened stream reports.
    latency: Option<Duration>,
    /// Every device name but this device's is not installed ([`Backend::missing_device`]).
    strict: bool,
    /// The buffer every stream opens with whatever was asked, as a fixed-size ASIO driver (or its
    /// panel's size for the default period); `None` grants the request.
    fixed_buffer: Option<Arc<Mutex<u32>>>,
    /// The mix format of the render endpoint a loopback capture records; `None` refuses loopback.
    loopback_format: Option<Format>,
    /// The client records from other input devices too (any was added, [`Self::with_capture_device`]),
    /// as JACK's one client: a chosen input that is not there then opens no input (ADR 0015,
    /// amendment for #431, rule 4). Without, the trait's default.
    jack_like: bool,
    /// The duplex input's capture and the render run on callbacks of their own (native WASAPI's
    /// two loops), not one driver cycle: [`Backend::capture_precedes_render`] is false.
    independent: bool,
}

impl FakeBackend {
    /// A system named "Fake" with one device that opens in `format`.
    pub fn new(format: Format) -> Self {
        let request = OpenRequest { format, period: Period::Default, mode: Mode::Shared, origin: crate::HostOrigin::default(), calibration: None };
        Self {
            state: Arc::default(),
            name: "Fake device".into(),
            endpoint_id: None,
            system: "Fake".into(),
            attempts: vec![request],
            capture_channels: 0,
            duplex: false,
            independent: false,
            names: (Vec::new(), Vec::new()),
            latency: None,
            strict: false,
            fixed_buffer: None,
            loopback_format: None,
            jack_like: false,
        }
    }
    /// One more input device `name` with `channels` inputs that a duplex open records from when
    /// the input wish names it (see the field). Its channels are named `name:capture_1..`.
    pub fn with_capture_device(self, name: &str, channels: u16) -> Self {
        let ports = (1..=channels).map(|i| format!("{name}:capture_{i}")).collect();
        self.with_input(FakeInput { name: name.into(), ports, virtual_device: false })
    }
    /// One more input device `name` that is a JACK virtual device with `ports`, in order.
    pub fn with_virtual_device(self, name: &str, ports: &[&str]) -> Self {
        self.with_input(FakeInput { name: name.into(), ports: ports.iter().map(|p| (*p).to_owned()).collect(), virtual_device: true })
    }
    fn with_input(mut self, input: FakeInput) -> Self {
        self.lock().inputs.push(input);
        self.jack_like = true;
        self
    }
    /// From the next open on, the input device `name` has `ports` (in this order), or is gone
    /// (`None`), as a JACK group whose ports changed or that went away.
    pub fn set_input_ports(&self, name: &str, ports: Option<&[&str]>) {
        let mut state = self.lock();
        match (state.inputs.iter().position(|i| i.name == name), ports) {
            (Some(at), Some(ports)) => state.inputs[at].ports = ports.iter().map(|p| (*p).to_owned()).collect(),
            (Some(at), None) => {
                state.inputs.remove(at);
            }
            (None, Some(ports)) => {
                state.inputs.push(FakeInput { name: name.into(), ports: ports.iter().map(|p| (*p).to_owned()).collect(), virtual_device: true });
            }
            (None, None) => {}
        }
    }
    /// From the next capture open on, the stream reports that it opened the capture endpoint `id`
    /// named `name` (`None`: the endpoint passed), as native WASAPI does for the input paired with
    /// its render endpoint, resolved afresh at each open.
    /// The device has links other programs made (`links`, one description each), as a JACK server
    /// does: a render stream snapshots them and a restore on another render stream records them.
    pub fn set_links(&self, links: &[&str]) {
        self.lock().links = links.iter().map(|l| (*l).to_string()).collect();
    }
    /// What restores have received so far, in order.
    pub fn restored_links(&self) -> Vec<String> {
        self.lock().restored.clone()
    }
    pub fn pair_capture(&self, endpoint: Option<(&str, &str)>) {
        self.lock().paired_capture = endpoint.map(|(id, name)| CaptureEndpoint { id: id.into(), name: name.into() });
    }
    /// The endpoint name of every capture open so far, in order.
    pub fn capture_opens(&self) -> Vec<String> {
        self.lock().capture_endpoints.clone()
    }
    fn capture_device(&self, name: &str) -> Option<Endpoint> {
        let state = self.lock();
        let input = state.inputs.iter().find(|i| i.name == name)?;
        let channels = u16::try_from(input.ports.len()).unwrap_or(u16::MAX);
        Some(Endpoint::new(input.name.clone(), input.name.clone(), self.system.clone(), channels, 0, Vec::new(), Arc::new(())))
    }
    /// The ports of the other input device `name` now; `None` when there is none of that name.
    fn input_ports(&self, name: &str) -> Option<(Vec<String>, bool)> {
        self.lock().inputs.iter().find(|i| i.name == name).map(|i| (i.ports.clone(), i.virtual_device))
    }
    /// Loopback captures open at `format` (the render endpoint's mix format).
    pub fn with_loopback(mut self, format: Format) -> Self {
        self.loopback_format = Some(format);
        self
    }
    /// The next loopback open fails with `error`.
    pub fn fail_next_loopback(&self, error: OpenError) {
        self.lock().fail_loopback = Some(error);
    }
    /// The system's default output from now on: the render endpoint a loopback open without a
    /// name records ([`Stream::opened_capture`] of its stream). Streams already open stay on the
    /// endpoint they resolved, as a real loopback client does.
    pub fn set_default_output(&self, id: &str, name: &str) {
        self.lock().default_output = Some(CaptureEndpoint { id: id.into(), name: name.into() });
    }
    /// Loopback streams opened from now on do not say which endpoint they record.
    pub fn hide_loopback_endpoint(&self) {
        self.lock().loopback_unnamed = true;
    }
    /// The endpoint every loopback open asked for, in order.
    pub fn loopback_opens(&self) -> Vec<Option<String>> {
        self.lock().loopback_opens.clone()
    }
    /// Deliver a stream fault to the loopback stream's error callback (the captured output went
    /// away). False when no loopback was opened.
    pub fn inject_loopback_error(&self, error: StreamError) -> bool {
        self.lock().loopback_error.as_mut().map(|callback| callback(error)).is_some()
    }
    /// Run one loopback callback. False when no started loopback stream exists.
    pub fn pump_loopback(&self, frames: usize, source: &mut dyn CaptureSource) -> bool {
        let mut state = self.lock();
        let (Some(format), true) = (self.loopback_format, state.loopback_started) else { return false };
        let Some(capture) = state.loopback.as_mut() else { return false };
        let mut block = CaptureBlock::new(frames, Stamp::INVALID, format, source);
        capture(&mut block);
        true
    }
    /// Every stream opens with a buffer of `frames` whatever it asked for, until
    /// [`Self::set_fixed_buffer`] changes it (a driver whose panel sets the size).
    pub fn with_fixed_buffer(mut self, frames: u32) -> Self {
        self.fixed_buffer = Some(Arc::new(Mutex::new(frames)));
        self
    }
    /// The size a driver of [`Self::with_fixed_buffer`] runs from its next open on.
    pub fn set_fixed_buffer(&self, frames: u32) {
        if let Some(size) = &self.fixed_buffer {
            *size.lock().unwrap_or_else(PoisonError::into_inner) = frames;
        }
    }
    /// The system and device names (for example "ASIO" and a driver's registry name).
    pub fn named(mut self, system: &str, device: &str) -> Self {
        (self.system, self.name) = (system.into(), device.into());
        self
    }
    /// The device's endpoint identifier is `id`, not its name, as on a system whose endpoints
    /// carry an opaque identifier beside the name the user reads. Its endpoint reports it, and a
    /// loopback of this device (by its name, or as the default no test moved) records it.
    pub fn with_endpoint_id(mut self, id: &str) -> Self {
        self.endpoint_id = Some(id.into());
        self
    }
    fn own_id(&self) -> String {
        self.endpoint_id.clone().unwrap_or_else(|| self.name.clone())
    }
    /// Names other than this device's are not installed: [`Backend::missing_device`] says so, as
    /// the native ASIO backend does for a driver that is not in the registry.
    pub fn strict_names(mut self) -> Self {
        self.strict = true;
        self
    }
    /// The channel names the device reports (inputs, outputs), as `getChannelInfo` would.
    pub fn with_channel_names(mut self, inputs: Vec<String>, outputs: Vec<String>) -> Self {
        self.names = (inputs, outputs);
        self
    }
    /// The latency every stream reports in its [`Achieved`] and [`Stream::latency`].
    pub fn with_latency(mut self, latency: Duration) -> Self {
        self.latency = Some(latency);
        self
    }
    /// Plan these requests, in order, instead of one.
    pub fn with_attempts(mut self, attempts: Vec<OpenRequest>) -> Self {
        self.attempts = attempts;
        self
    }
    /// The device has this many inputs, and (with `duplex`) they open together with the output.
    pub fn with_capture(mut self, channels: u16, duplex: bool) -> Self {
        (self.capture_channels, self.duplex) = (channels, duplex);
        self
    }
    /// The duplex input's capture and the render run on callbacks of their own, as native
    /// WASAPI's capture and render loops (no one-cycle pairing).
    pub fn with_independent_callbacks(mut self) -> Self {
        self.independent = true;
        self
    }
    /// The next open of either direction fails with `error`.
    pub fn fail_next_open(&self, error: OpenError) {
        self.lock().fail_open = Some(error);
    }
    /// The backend reports its host thread blocked ([`Backend::host_blocked`]), as an ASIO driver's
    /// open settings panel leaves it.
    pub fn set_host_blocked(&self, blocked: bool) {
        self.lock().host_blocked = blocked;
    }
    /// The next stream start fails with `error`.
    pub fn fail_next_start(&self, error: OpenError) {
        self.lock().fail_start = Some(error);
    }
    /// From now on every stream reports `period` as the buffer it settled on once started
    /// ([`Stream::period`]; `None`: `Achieved` holds), as native JACK's active client.
    pub fn set_started_period(&self, period: Option<u32>) {
        self.lock().started_period = period;
    }
    /// From now on every device stream reports `rate` as the rate the device runs at now
    /// ([`Stream::rate`]), as a JACK server whose rate changed before the reopen.
    pub fn set_live_rate(&self, rate: Option<u32>) {
        self.lock().live_rate = rate;
    }
    /// From now on every stream reports that it latched a rebuild ([`Stream::needs_rebuild`]): the
    /// running rate is not the one the caller prepared for.
    pub fn set_needs_rebuild(&self, latched: bool) {
        self.lock().needs_rebuild = latched;
    }
    /// The streams of the next `opens` device opens report a latched rebuild
    /// ([`Stream::needs_rebuild`]); later opens do not (unless [`Self::set_needs_rebuild`]).
    pub fn latch_next_opens(&self, opens: u32) {
        self.lock().latch_opens = opens;
    }
    /// From now on every stream reports these display-only lines ([`Stream::device_lines`]), as
    /// native JACK's report the graph, the latency reported at startup and the link check.
    pub fn set_device_lines(&self, lines: &[&str]) {
        self.lock().device_lines = lines.iter().map(|l| (*l).to_owned()).collect();
    }
    /// From now on every stream reports its buffer request declined ([`Stream::period_declined`]).
    pub fn set_period_declined(&self, declined: bool) {
        self.lock().period_declined = declined;
    }
    /// Every open so far, in order.
    pub fn opens(&self) -> Vec<(Direction, OpenRequest)> {
        self.lock().opens.clone()
    }
    /// Whether a stream of `direction` is open and started.
    pub fn running(&self, direction: Direction) -> bool {
        let state = self.lock();
        state.started[slot(direction)] && if direction == Direction::Output { state.render.is_some() } else { state.capture.is_some() }
    }
    /// Run one render callback. False when no started render stream exists.
    pub fn pump_render(&self, frames: usize, stamp: Stamp, sink: &mut dyn RenderSink) -> bool {
        self.pump_render_at(frames, stamp, None, sink)
    }
    /// [`Self::pump_render`] of a block at the device frame `position` (the driver's sample
    /// position, as the native ASIO backend reports it).
    pub fn pump_render_at(&self, frames: usize, stamp: Stamp, position: Option<u64>, sink: &mut dyn RenderSink) -> bool {
        let mut state = self.lock();
        let (started, format) = (state.started[slot(Direction::Output)], self.attempts.first().map(|a| a.format));
        let (Some(render), Some(format), true) = (state.render.as_mut(), format, started) else { return false };
        let mut block = RenderBlock::new(frames, stamp, format, sink);
        block.device_position = position;
        render(&mut block);
        state.stats[slot(Direction::Output)].wakes += 1;
        true
    }
    /// Run one capture callback. False when no started capture stream exists.
    pub fn pump_capture(&self, frames: usize, stamp: Stamp, format: Format, source: &mut dyn CaptureSource) -> bool {
        self.pump_capture_at(frames, stamp, None, format, source)
    }
    /// [`Self::pump_capture`] of a block at the device frame `position`.
    pub fn pump_capture_at(&self, frames: usize, stamp: Stamp, position: Option<u64>, format: Format, source: &mut dyn CaptureSource) -> bool {
        let mut state = self.lock();
        let started = state.started[slot(Direction::Input)];
        let (Some(capture), true) = (state.capture.as_mut(), started) else { return false };
        let mut block = CaptureBlock::new(frames, stamp, format, source);
        block.device_position = position;
        capture(&mut block);
        state.stats[slot(Direction::Input)].wakes += 1;
        true
    }
    /// Every calibration a stream of this backend was handed while open, in order.
    pub fn live_calibrations(&self) -> Vec<(Direction, Option<Calibration>)> {
        self.lock().calibrations.clone()
    }
    /// Script the snapshot the stream of `direction` reports from [`Stream::stats`].
    pub fn set_stream_stats(&self, direction: Direction, stats: StreamStats) {
        self.lock().stats[slot(direction)] = stats;
    }
    /// Deliver a stream fault to the error callback of `direction`.
    pub fn inject_error(&self, direction: Direction, error: StreamError) -> bool {
        let mut state = self.lock();
        let callback = if direction == Direction::Output { state.render_error.as_mut() } else { state.capture_error.as_mut() };
        callback.map(|callback| callback(error)).is_some()
    }
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn endpoint(&self, direction: Direction) -> Endpoint {
        let (inputs, outputs) = (self.capture_channels, self.attempts.first().map_or(0, |a| a.format.channels));
        let _ = direction;
        Endpoint::new(self.own_id(), self.name.clone(), self.system.clone(), inputs, outputs, Vec::new(), Arc::new(()))
    }
    fn open(&self, direction: Direction, request: &OpenRequest) -> Result<(Box<dyn Stream>, Achieved), OpenError> {
        let mut state = self.lock();
        state.opens.push((direction, *request));
        if let Some(error) = state.fail_open.take() {
            return Err(error);
        }
        let period = match &self.fixed_buffer {
            Some(size) => Period::Frames(*size.lock().unwrap_or_else(PoisonError::into_inner)),
            None => request.period,
        };
        let opened = if direction == Direction::Input { state.paired_capture.clone() } else { None };
        let latched = state.latch_opens > 0;
        if latched && direction == Direction::Output {
            state.latch_opens -= 1;
        }
        Ok((
            Box::new(FakeStream { state: Arc::clone(&self.state), direction, latency: self.latency, loopback: false, opened, latched }),
            Achieved { buffer_frames: period.frames(), latency: self.latency, ..Achieved::requested(request.format, period) },
        ))
    }
}

fn slot(direction: Direction) -> usize {
    usize::from(direction == Direction::Input)
}

impl Backend for FakeBackend {
    fn system(&self) -> &str {
        &self.system
    }
    fn endpoints(&self, direction: Direction) -> Result<Vec<Endpoint>, OpenError> {
        Ok(vec![self.endpoint(direction)])
    }
    fn host_blocked(&self) -> bool {
        self.lock().host_blocked
    }
    fn missing_device(&self, name: &str) -> Option<String> {
        (self.strict && name != self.name)
            .then(|| format!("no {} device named \"{name}\" is installed; the installed ones are: \"{}\"", self.system, self.name))
    }
    fn plan_render(&self, _wish: &OutputWish) -> Result<Plan, String> {
        Ok(Plan { endpoint: self.endpoint(Direction::Output), attempts: self.attempts.clone() })
    }
    fn plan_capture(&self, _wish: &InputWish) -> Result<Plan, String> {
        let format = self.capture_format(&self.endpoint(Direction::Input), None)?;
        let request = OpenRequest { format, ..self.attempts.first().copied().ok_or("no input")? };
        Ok(Plan { endpoint: self.endpoint(Direction::Input), attempts: vec![request] })
    }
    fn capture_with_render(&self, _render: &Endpoint) -> bool {
        self.duplex && (self.capture_channels > 0 || self.jack_like)
    }
    /// With other input devices (the JACK backend's order): the wished one, this device's own
    /// inputs when it names this device, and no input at all for a wish that is not there (rule
    /// 4); with no wish, this device's own inputs, else the first other one that is not virtual.
    /// Without any, the trait's default.
    fn duplex_capture_endpoint(&self, render: &Endpoint, wish: &InputWish) -> Result<Endpoint, String> {
        if !self.jack_like {
            return Ok(render.clone());
        }
        if let Some(name) = wish.device.as_deref() {
            if name == self.name && self.capture_channels > 0 {
                return Ok(render.clone());
            }
            return self.capture_device(name).ok_or_else(|| crate::absent_input(name));
        }
        if self.capture_channels > 0 {
            return Ok(render.clone());
        }
        let first = self.lock().inputs.iter().find(|i| !i.virtual_device).map(|i| i.name.clone());
        first.and_then(|name| self.capture_device(&name)).ok_or_else(|| "no input device".into())
    }
    fn guarded_ports(&self, endpoint: &Endpoint) -> Vec<String> {
        self.input_ports(&endpoint.name).filter(|(_, virtual_device)| *virtual_device).map(|(ports, _)| ports).unwrap_or_default()
    }
    /// A duplex fake is pumped as one driver cycle: the test delivers the capture, then the render.
    fn capture_precedes_render(&self, endpoint: &Endpoint) -> bool {
        !self.independent && self.capture_with_render(endpoint)
    }
    fn channel_names(&self, endpoint: &Endpoint, direction: Direction) -> Vec<String> {
        match direction {
            Direction::Input if endpoint.name != self.name => self
                .input_ports(&endpoint.name)
                .map(|(ports, _)| ports)
                .unwrap_or_else(|| (1..=endpoint.inputs).map(|i| format!("{}:capture_{i}", endpoint.name)).collect()),
            Direction::Input => self.names.0.clone(),
            Direction::Output => self.names.1.clone(),
        }
    }
    /// The endpoint's inputs: this device's own, or another input device's.
    fn capture_format(&self, endpoint: &Endpoint, rate: Option<u32>) -> Result<Format, String> {
        let first = self.attempts.first().ok_or("no input")?.format;
        if endpoint.inputs == 0 {
            return Err("the audio input has no channels".into());
        }
        Ok(Format::new(rate.unwrap_or(first.rate), endpoint.inputs, SampleFormat::F32))
    }
    fn open_render(
        &self,
        _endpoint: &Endpoint,
        request: &OpenRequest,
        render: RenderCallback,
        error: ErrorCallback,
    ) -> Result<(Box<dyn Stream>, Achieved), OpenError> {
        let opened = self.open(Direction::Output, request)?;
        let mut state = self.lock();
        (state.render, state.render_error) = (Some(render), Some(error));
        Ok(opened)
    }
    fn open_capture(
        &self,
        endpoint: &Endpoint,
        request: &OpenRequest,
        capture: CaptureCallback,
        error: ErrorCallback,
    ) -> Result<(Box<dyn Stream>, Achieved), OpenError> {
        let opened = self.open(Direction::Input, request)?;
        let mut state = self.lock();
        state.capture_endpoints.push(endpoint.name.clone());
        (state.capture, state.capture_error) = (Some(capture), Some(error));
        Ok(opened)
    }
    fn loopback_endpoints(&self) -> Result<Vec<Endpoint>, OpenError> {
        Ok(if self.loopback_format.is_some() { vec![self.endpoint(Direction::Output)] } else { Vec::new() })
    }
    fn open_loopback(
        &self,
        endpoint: Option<&str>,
        capture: CaptureCallback,
        error: ErrorCallback,
    ) -> Result<(Box<dyn Stream>, Achieved), OpenError> {
        let mut state = self.lock();
        state.loopback_opens.push(endpoint.map(str::to_owned));
        if let Some(error) = state.fail_loopback.take() {
            return Err(error);
        }
        let format = self.loopback_format.ok_or_else(|| OpenError::Other("the fake device has no loopback".into()))?;
        state.loopback = Some(capture);
        state.loopback_error = Some(error);
        // A named output is that endpoint (this device by its name, with its identifier; any
        // other name is its own identifier); none is the default output of this moment, this
        // device unless a test moved the default.
        let own = || CaptureEndpoint { id: self.own_id(), name: self.name.clone() };
        let resolved = match endpoint {
            Some(name) if name == self.name || Some(name) == self.endpoint_id.as_deref() => own(),
            Some(name) => CaptureEndpoint { id: name.into(), name: name.into() },
            None => state.default_output.clone().unwrap_or_else(own),
        };
        let stream = FakeStream {
            state: Arc::clone(&self.state),
            direction: Direction::Input,
            latency: self.latency,
            loopback: true,
            opened: (!state.loopback_unnamed).then_some(resolved),
            latched: false,
        };
        Ok((Box::new(stream), Achieved { latency: self.latency, ..Achieved::requested(format, Period::Default) }))
    }
}

impl BackendFactory for FakeBackend {
    fn backend(&self, _system: Option<&str>) -> Option<Box<dyn Backend>> {
        Some(Box::new(self.clone()))
    }
}

struct FakeStream {
    state: Arc<Mutex<State>>,
    direction: Direction,
    latency: Option<Duration>,
    /// A loopback capture's stream (its own slot, apart from the device's two directions).
    loopback: bool,
    /// What a capture stream reports it opened ([`FakeBackend::pair_capture`] at its open).
    opened: Option<CaptureEndpoint>,
    /// This stream latched a rebuild ([`FakeBackend::latch_next_opens`]).
    latched: bool,
}

impl FakeStream {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Stream for FakeStream {
    fn start(&self) -> Result<(), OpenError> {
        let mut state = self.lock();
        if let Some(error) = state.fail_start.take() {
            return Err(error);
        }
        if self.loopback {
            state.loopback_started = true;
            return Ok(());
        }
        state.started[slot(self.direction)] = true;
        Ok(())
    }
    fn stop(&self) -> Result<(), OpenError> {
        if self.loopback {
            self.lock().loopback_started = false;
            return Ok(());
        }
        self.lock().started[slot(self.direction)] = false;
        Ok(())
    }
    fn latency(&self) -> Option<Duration> {
        self.latency
    }
    fn thread_priority(&self) -> WorkerPriority {
        WorkerPriority::Unobserved
    }
    fn stats(&self) -> Option<StreamStats> {
        Some(self.lock().stats[slot(self.direction)])
    }
    fn set_calibration(&self, calibration: Option<Calibration>) -> bool {
        self.lock().calibrations.push((self.direction, calibration));
        true
    }
    fn opened_capture(&self) -> Option<CaptureEndpoint> {
        self.opened.clone()
    }
    fn period(&self) -> Option<u32> {
        let state = self.lock();
        state.started_period.filter(|_| !self.loopback && !state.needs_rebuild && !self.latched)
    }
    fn needs_rebuild(&self) -> bool {
        !self.loopback && (self.latched || self.lock().needs_rebuild)
    }
    fn period_declined(&self) -> bool {
        !self.loopback && self.lock().period_declined
    }
    fn rate(&self) -> Option<u32> {
        if self.loopback { None } else { self.lock().live_rate }
    }
    fn device_lines(&self) -> Vec<String> {
        if self.loopback { Vec::new() } else { self.lock().device_lines.clone() }
    }
    fn snapshot_links(&self) -> Option<LinkSnapshot> {
        let links = self.lock().links.clone();
        (self.direction == Direction::Output && !links.is_empty()).then(|| Box::new(links) as LinkSnapshot)
    }
    fn restore_links(&self, snapshot: LinkSnapshot) -> Option<String> {
        let links = snapshot.downcast::<Vec<String>>().ok()?;
        self.lock().restored.extend(*links);
        None
    }
}

impl Drop for FakeStream {
    fn drop(&mut self) {
        let mut state = self.lock();
        if self.loopback {
            (state.loopback, state.loopback_started) = (None, false);
            return;
        }
        state.started[slot(self.direction)] = false;
        if self.direction == Direction::Output {
            (state.render, state.render_error) = (None, None);
        } else {
            (state.capture, state.capture_error) = (None, None);
        }
    }
}

/// A render sink over plain `f32` samples, chunked like an adapter's scratch.
pub struct SliceSink<'a> {
    pub data: &'a mut [f32],
    pub channels: usize,
}

impl RenderSink for SliceSink<'_> {
    fn render(&mut self, fill: &mut dyn FnMut(&mut [f32])) {
        for chunk in self.data.chunks_mut(SCRATCH_FRAMES * self.channels.max(1)) {
            fill(chunk);
        }
    }
}

/// A capture source over plain `f32` samples, chunked like an adapter's scratch.
pub struct SliceSource<'a> {
    pub data: &'a [f32],
    pub channels: usize,
}

impl CaptureSource for SliceSource<'_> {
    fn chunks(&mut self, each: &mut dyn FnMut(usize, &[f32])) {
        let channels = self.channels.max(1);
        for (index, chunk) in self.data.chunks(SCRATCH_FRAMES * channels).enumerate() {
            each(index * SCRATCH_FRAMES, chunk);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake() -> FakeBackend {
        FakeBackend::new(Format::new(48_000, 2, SampleFormat::F32))
    }

    /// A capture stream reports the endpoint paired at its open, as native WASAPI does; a render
    /// stream and an unpaired capture report none (the endpoint passed is the one opened).
    #[test]
    fn a_capture_stream_reports_the_endpoint_paired_at_its_open() {
        let fake = fake().with_capture(2, true);
        let plan = fake.plan_render(&OutputWish::default()).unwrap();
        let open = |fake: &FakeBackend| fake.open_capture(&plan.endpoint, &plan.attempts[0], Box::new(|_| {}), Box::new(|_| {})).unwrap().0;
        assert_eq!(open(&fake).opened_capture(), None);
        fake.pair_capture(Some(("capture-a", "Mic (A)")));
        let a = open(&fake);
        fake.pair_capture(Some(("capture-b", "Mic (B)")));
        assert_eq!(a.opened_capture(), Some(CaptureEndpoint { id: "capture-a".into(), name: "Mic (A)".into() }), "fixed at its open");
        assert_eq!(open(&fake).opened_capture().map(|e| e.id), Some("capture-b".into()));
        let render = fake.open_render(&plan.endpoint, &plan.attempts[0], Box::new(|_| {}), Box::new(|_| {})).unwrap().0;
        assert_eq!(render.opened_capture(), None);
    }

    /// A device whose endpoint identifier is not its name reports that identifier as its
    /// endpoint's, and a loopback of it records that endpoint whichever way it was asked for.
    #[test]
    fn a_device_with_an_endpoint_id_reports_it_and_its_loopback_records_it() {
        let fake = fake().named("WASAPI", "Speakers").with_endpoint_id("{endpoint-1}").with_loopback(Format::new(48_000, 2, SampleFormat::F32));
        let plan = fake.plan_render(&OutputWish::default()).unwrap();
        assert_eq!((plan.endpoint.id.as_str(), plan.endpoint.name.as_str()), ("{endpoint-1}", "Speakers"));
        let recorded = |asked: Option<&str>| fake.open_loopback(asked, Box::new(|_| {}), Box::new(|_| {})).unwrap().0.opened_capture();
        let own = Some(CaptureEndpoint { id: "{endpoint-1}".into(), name: "Speakers".into() });
        assert_eq!([recorded(None), recorded(Some("Speakers")), recorded(Some("{endpoint-1}"))], [own.clone(), own.clone(), own]);
        assert_eq!(recorded(Some("Headphones")).map(|e| e.id), Some("Headphones".into()), "another output keeps its name as its identifier");
        fake.set_default_output("{endpoint-2}", "Speakers");
        assert_eq!(recorded(None).map(|e| e.id), Some("{endpoint-2}".into()), "a moved default");
    }

    #[test]
    fn scripted_blocks_reach_the_render_callback_with_their_stamps() {
        let fake = fake();
        let plan = fake.plan_render(&OutputWish::default()).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let render: RenderCallback = Box::new(move |block| {
            let stamp = block.stamp;
            block.render(&mut |chunk| chunk.fill(0.5));
            log.lock().unwrap().push((block.frames, stamp.backend_callback_ns));
        });
        let (stream, achieved) = fake.open_render(&plan.endpoint, &plan.attempts[0], render, Box::new(|_| {})).unwrap();
        assert_eq!(achieved.format.channels, 2);
        let mut data = vec![0.0f32; 8];
        let mut sink = SliceSink { data: &mut data, channels: 2 };
        assert!(!fake.pump_render(4, Stamp::INVALID, &mut sink), "not started yet");
        stream.start().unwrap();
        let stamp = Stamp { backend_callback_ns: -7, ..Stamp::INVALID };
        assert!(fake.pump_render(4, stamp, &mut sink));
        assert_eq!(*seen.lock().unwrap(), [(4, -7)]);
        assert_eq!(data, [0.5; 8]);
        drop(stream);
        assert!(!fake.running(Direction::Output));
    }

    #[test]
    fn failures_and_stream_errors_are_scripted() {
        let fake = fake();
        let plan = fake.plan_render(&OutputWish::default()).unwrap();
        fake.fail_next_open(OpenError::DeviceNotAvailable("gone".into()));
        let open = |fake: &FakeBackend, error: ErrorCallback| fake.open_render(&plan.endpoint, &plan.attempts[0], Box::new(|_| {}), error);
        assert_eq!(open(&fake, Box::new(|_| {})).err(), Some(OpenError::DeviceNotAvailable("gone".into())));
        let errors = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&errors);
        let (stream, _) = open(&fake, Box::new(move |e| log.lock().unwrap().push(e))).unwrap();
        fake.fail_next_start(OpenError::Other("busy".into()));
        assert_eq!(stream.start().unwrap_err().to_string(), "busy");
        stream.start().unwrap();
        assert!(fake.inject_error(Direction::Output, StreamError::DeviceNotAvailable));
        assert_eq!(*errors.lock().unwrap(), [StreamError::DeviceNotAvailable]);
        assert_eq!(fake.opens().len(), 2);
    }

    #[test]
    fn a_stream_reports_a_snapshot_that_counts_pumps_and_can_be_scripted() {
        let fake = fake();
        let plan = fake.plan_render(&OutputWish::default()).unwrap();
        let (stream, _) = fake.open_render(&plan.endpoint, &plan.attempts[0], Box::new(|_| {}), Box::new(|_| {})).unwrap();
        stream.start().unwrap();
        let mut data = [0.0f32; 8];
        let mut sink = SliceSink { data: &mut data, channels: 2 };
        assert!(fake.pump_render(4, Stamp::INVALID, &mut sink));
        assert!(fake.pump_render(4, Stamp::INVALID, &mut sink));
        assert_eq!(stream.stats().map(|s| s.wakes), Some(2));
        fake.set_stream_stats(Direction::Output, StreamStats { skipped_wakes: 3, ..Default::default() });
        assert_eq!(stream.stats().map(|s| (s.wakes, s.skipped_wakes)), Some((0, 3)));
    }

    #[test]
    fn capture_chunks_carry_frame_offsets() {
        let fake = fake().with_capture(2, true);
        let plan = fake.plan_capture(&InputWish::default()).unwrap();
        assert!(fake.capture_with_render(&plan.endpoint));
        let got = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&got);
        let capture: CaptureCallback = Box::new(move |block| block.chunks(&mut |offset, samples| log.lock().unwrap().push((offset, samples.len()))));
        let (stream, _) = fake.open_capture(&plan.endpoint, &plan.attempts[0], capture, Box::new(|_| {})).unwrap();
        stream.start().unwrap();
        let data = vec![0.25f32; (SCRATCH_FRAMES + 3) * 2];
        let mut source = SliceSource { data: &data, channels: 2 };
        assert!(fake.pump_capture(SCRATCH_FRAMES + 3, Stamp::INVALID, plan.attempts[0].format, &mut source));
        assert_eq!(*got.lock().unwrap(), [(0, SCRATCH_FRAMES * 2), (SCRATCH_FRAMES, 6)]);
    }
}
