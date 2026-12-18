//! The cpal adapter of the audio backend trait (ADR 0016 slice a). It owns device selection
//! (`choose_output`, `output_attempts`), the sample-format fan-out and conversion, the mapping of cpal timestamps to stamps, the
//! observation of the device worker's scheduling, and the platform cfgs (FreeBSD has no capture).
//! The cpal-typed helpers live here too since ADR 0046 (slice 1 moved them from `devices.rs`): the
//! format preference (`FORMATS`, `format_rank`), device naming, description and lookup, the
//! process-wide hosts (`shared_host`, `host_named`, `cpal_system_for`) and the buffer-size rule
//! (`buffer_size`, `buffer_size_on`). Outside this module, `devices::cpal_audio_systems` (the
//! cpal enumeration) and the adapter's entry points still name cpal.
//!
//! CPAL owns Windows device-worker promotion before the first data callback and releases the
//! registration on the same worker at exit. The pinned fork exposes its actual helper result.
//! No transit-rt promotion is called on that worker. Render-pool workers have a separate
//! policy; their Pro Audio benchmark results do not describe this MMCSS Audio registration.

#[cfg(test)]
use crate::devices::AudioConfig;
use crate::devices::{DeviceInfo, JACK_SYSTEM, NATIVE_JACK_COMPILED, STANDARD_RATES, is_jack_system};
use crate::{devices, telemetry};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::{Arc, Mutex, PoisonError};
use transit_audio_backend as ab;
use transit_model::MAX_DEVICE_CHANNELS;

/// Sample types the adapter converts to and from `f32`.
pub(crate) trait Sample: cpal::SizedSample + cpal::FromSample<f32> {}
impl<T: cpal::SizedSample + cpal::FromSample<f32>> Sample for T {}

/// Creates the cpal backend of the audio system named (else the default one).
pub struct CpalFactory;

impl ab::BackendFactory for CpalFactory {
    fn backend(&self, system: Option<&str>) -> Option<Box<dyn ab::Backend>> {
        #[cfg(test)]
        super::asks::count();
        host_named(system).map(|host| Box::new(CpalBackend { host }) as Box<dyn ab::Backend>)
    }
}

/// One cpal host (audio system).
pub struct CpalBackend {
    host: &'static cpal::Host,
}

/// The device reference an endpoint carries.
struct CpalDevice(Mutex<cpal::Device>);

fn device_of(endpoint: &ab::Endpoint) -> Result<cpal::Device, ab::OpenError> {
    let device = endpoint.handle::<CpalDevice>().ok_or_else(|| ab::OpenError::Other("the endpoint is not a cpal device".into()))?;
    Ok(device.0.lock().unwrap_or_else(PoisonError::into_inner).clone())
}

fn endpoint(device: cpal::Device, name: String, system: &str, inputs: u16, outputs: u16, formats: Vec<ab::FormatRange>) -> ab::Endpoint {
    ab::Endpoint::new(name.clone(), name, system.to_string(), inputs, outputs, formats, Arc::new(CpalDevice(Mutex::new(device))))
}

fn sample_of(format: cpal::SampleFormat) -> Option<ab::SampleFormat> {
    use cpal::SampleFormat as C;
    Some(match format {
        C::I8 => ab::SampleFormat::I8,
        C::I16 => ab::SampleFormat::I16,
        C::I24 => ab::SampleFormat::I24,
        C::I32 => ab::SampleFormat::I32,
        C::I64 => ab::SampleFormat::I64,
        C::U8 => ab::SampleFormat::U8,
        C::U16 => ab::SampleFormat::U16,
        C::U32 => ab::SampleFormat::U32,
        C::U64 => ab::SampleFormat::U64,
        C::F32 => ab::SampleFormat::F32,
        C::F64 => ab::SampleFormat::F64,
        _ => return None,
    })
}

fn period_of(size: cpal::BufferSize) -> ab::Period {
    match size {
        cpal::BufferSize::Fixed(n) => ab::Period::Frames(n),
        cpal::BufferSize::Default => ab::Period::Default,
    }
}

fn request(config: &cpal::StreamConfig, format: cpal::SampleFormat) -> Result<ab::OpenRequest, String> {
    let sample = sample_of(format).ok_or_else(|| format!("unsupported device sample format: {format}"))?;
    Ok(ab::OpenRequest {
        format: ab::Format::new(config.sample_rate.0, config.channels, sample),
        period: period_of(config.buffer_size),
        mode: ab::Mode::Shared,
        origin: ab::HostOrigin::default(),
        calibration: None,
    })
}

fn stream_config(request: &ab::OpenRequest) -> cpal::StreamConfig {
    cpal::StreamConfig {
        channels: request.format.channels,
        sample_rate: cpal::SampleRate(request.format.rate),
        buffer_size: match request.period {
            ab::Period::Frames(n) => cpal::BufferSize::Fixed(n),
            ab::Period::Default => cpal::BufferSize::Default,
        },
    }
}

fn stream_error(error: &cpal::StreamError) -> ab::StreamError {
    if matches!(error, cpal::StreamError::DeviceNotAvailable) { ab::StreamError::DeviceNotAvailable } else { ab::StreamError::Other }
}

/// cpal opens shared streams only: exclusive mode is the native WASAPI backend's.
fn shared_only(request: &ab::OpenRequest) -> Result<(), ab::OpenError> {
    if request.mode == ab::Mode::Shared { Ok(()) } else { Err(ab::OpenError::Other("exclusive mode needs the native backend".into())) }
}

fn open_error(error: cpal::BuildStreamError) -> ab::OpenError {
    match error {
        cpal::BuildStreamError::DeviceNotAvailable => ab::OpenError::DeviceNotAvailable(error.to_string()),
        error => ab::OpenError::Other(error.to_string()),
    }
}

#[allow(deprecated)]
fn name_of(device: &cpal::Device) -> Option<String> {
    device.name().ok()
}

/// What an output stream is opened with: the configuration, the buffer sizes it allows, the format.
type OutputChoice = (cpal::StreamConfig, cpal::SupportedBufferSize, cpal::SampleFormat);

/// Hosts whose channel order is the driver's physical order, so opening every channel puts
/// device channel 1 on output 1 (ADR 0015). Elsewhere (ALSA, CoreAudio, others) a wide config may
/// map the first channels to something other than the front pair (PipeWire's 32-channel
/// "default", aggregate devices).
// TODO(ADR 0015): validate each remaining host's channel order, then add it here.
fn physical_channel_order(host: &str) -> bool {
    host == devices::ASIO_SYSTEM || host == "WASAPI"
}

/// The best output configuration at one of `rates` (tried in order): the best sample format first
/// (f32, else 32- or 16-bit integers), then the most channels. On ASIO and WASAPI
/// ([`physical_channel_order`]) that is the widest offered from stereo up to
/// [`MAX_DEVICE_CHANNELS`] (ADR 0015: every output opens; paths other than Main stay silent in
/// this slice). On every other host the previous rule holds: stereo up to `want_ch`, the session's
/// width. A stereo-only device gets its two channels exactly as before. WASAPI shared mode lists
/// only the system mix format's channel count, so on Windows more than that is ASIO.
fn choose_output(configs: &[cpal::SupportedStreamConfigRange], rates: &[u32], host: &str, want_ch: u16) -> Option<OutputChoice> {
    let most = if physical_channel_order(host) { MAX_DEVICE_CHANNELS } else { usize::from(want_ch.max(2)) };
    let better = |c: &cpal::SupportedStreamConfigRange, x: &OutputChoice| {
        let (rc, rx) = (format_rank(c.sample_format()).unwrap_or(usize::MAX), format_rank(x.2).unwrap_or(usize::MAX));
        rc < rx || (rc == rx && c.channels() > x.0.channels)
    };
    for &rate in rates {
        let mut chosen: Option<OutputChoice> = None;
        for c in configs {
            if format_rank(c.sample_format()).is_some()
                && c.min_sample_rate().0 <= rate
                && c.max_sample_rate().0 >= rate
                && c.channels() >= 2
                && usize::from(c.channels()) <= most
                && chosen.as_ref().is_none_or(|x| better(c, x))
            {
                chosen = Some((c.with_sample_rate(cpal::SampleRate(rate)).config(), *c.buffer_size(), c.sample_format()));
            }
        }
        if chosen.is_some() {
            return chosen;
        }
    }
    None
}

/// The stream configurations to try, in order: the chosen one with its buffer size, then with the
/// device's default buffer; and, when the chosen width is wider than the session's (every output
/// opened, ADR 0015), the same two at `session_width` (at least 2), so a driver that refuses a
/// wide buffer set still opens as it did before.
fn output_attempts(config: &cpal::StreamConfig, session_width: u16) -> Vec<cpal::StreamConfig> {
    let narrow = session_width.max(2);
    let widths: Vec<u16> = if config.channels > narrow { vec![config.channels, narrow] } else { vec![config.channels] };
    let mut attempts = Vec::new();
    for channels in widths {
        attempts.push(cpal::StreamConfig { channels, ..config.clone() });
        if config.buffer_size != cpal::BufferSize::Default {
            attempts.push(cpal::StreamConfig { channels, buffer_size: cpal::BufferSize::Default, ..config.clone() });
        }
    }
    attempts
}

/// Whether an input config can be opened: some drivers report a default input with no channels,
/// and building a stream with 0 channels reaches `unreachable!` in asio-sys.
fn input_usable(config: &cpal::SupportedStreamConfig) -> bool {
    config.channels() > 0
}

/// The ALSA server and default PCMs, whose input converts one source to whatever width is asked
/// (cpal lists them under these names; a card is listed under its card name as `plughw:N`).
#[cfg(any(test, not(target_os = "freebsd")))]
fn server_pcm(device: &str) -> bool {
    matches!(device, "default" | "pipewire" | "pulse") || device.starts_with("sysdefault")
}

/// The input config at `rate`, or `None` when the device offers none we read there.
///
/// The rule (#429): a server or default PCM that converts opens stereo (else mono), and only one
/// identified by BOTH its name ([`server_pcm`]: "default", "pipewire", "pulse", `sysdefault*`) and
/// its widths, a contiguous run from 1 (the signature of a converting plug-in: PipeWire's PCMs
/// list 1 to 32 there, an upmix of one source, not 32 inputs). Every other device, every `hw:` and
/// `plughw:` device and every sparse width list, keeps the rule from before: the best format, then
/// the widest width. cpal's ALSA host lists widths from the unconstrained hardware space crossed
/// with every rate, so an interface with one width per rate band lists them all "at" each rate;
/// the widest is kept for it (a band whose widest width does not exist at the rate is an older,
/// separate limit).
#[cfg(any(test, not(target_os = "freebsd")))]
fn choose_input(configs: &[cpal::SupportedStreamConfigRange], rate: u32, host: &str, device: &str) -> Option<cpal::SupportedStreamConfig> {
    let usable: Vec<&cpal::SupportedStreamConfigRange> = configs
        .iter()
        .filter(|c| {
            c.channels() > 0
                && usize::from(c.channels()) <= MAX_DEVICE_CHANNELS
                && format_rank(c.sample_format()).is_some()
                && c.min_sample_rate().0 <= rate
                && c.max_sample_rate().0 >= rate
        })
        .collect();
    let mut widths: Vec<u16> = usable.iter().map(|c| c.channels()).collect();
    widths.sort_unstable();
    widths.dedup();
    let contiguous_from_one = widths.iter().zip(1u16..).all(|(&w, n)| w == n);
    let converting = !physical_channel_order(host) && server_pcm(device) && contiguous_from_one && widths.len() > 1;
    let chosen = if converting {
        let width = if widths.contains(&2) { 2 } else { 1 };
        usable.into_iter().filter(|c| c.channels() == width).min_by_key(|c| format_rank(c.sample_format()))
    } else {
        usable.into_iter().min_by_key(|c| (format_rank(c.sample_format()), std::cmp::Reverse(c.channels())))
    };
    chosen.map(|c| c.with_sample_rate(cpal::SampleRate(rate)))
}

/// The input config at `rate` when the device offers it (so input and output run together; the
/// width by [`choose_input`]), else the device default, in a format we read.
#[cfg(not(target_os = "freebsd"))]
fn input_config(device: &cpal::Device, rate: Option<u32>, host: &str) -> Result<cpal::SupportedStreamConfig, String> {
    let name = name_of(device).unwrap_or_default();
    let at_rate = rate.and_then(|r| choose_input(&device.supported_input_configs().ok()?.collect::<Vec<_>>(), r, host, &name));
    let cfg = match at_rate {
        Some(c) => c,
        None => device.default_input_config().map_err(|e| e.to_string())?,
    };
    if !input_usable(&cfg) {
        return Err("the audio input has no channels".to_string());
    }
    let format = cfg.sample_format();
    if format_rank(format).is_none() {
        return Err(format!("unsupported input sample format {format:?}"));
    }
    Ok(cfg)
}

#[cfg(target_os = "freebsd")]
const NO_CAPTURE: &str = "recording is not supported on this platform yet";

fn ranges(configs: impl Iterator<Item = cpal::SupportedStreamConfigRange>) -> Vec<ab::FormatRange> {
    configs
        .filter_map(|c| {
            let period = match c.buffer_size() {
                cpal::SupportedBufferSize::Range { min, max } => Some((*min, *max)),
                cpal::SupportedBufferSize::Unknown => None,
            };
            Some(ab::FormatRange {
                sample: sample_of(c.sample_format())?,
                channels: c.channels(),
                min_rate: c.min_sample_rate().0,
                max_rate: c.max_sample_rate().0,
                period,
            })
        })
        .collect()
}

/// How cpal's output stamps know the output delay on host `host` (ADR 0072 rule 2.15): ALSA's
/// status timestamp plus `snd_pcm_delay` (reported by the driver), Core Audio's callback time plus one
/// buffer (buffer only); any other host is not declared to report one.
pub(crate) fn output_provenance(host: &str) -> ab::OutputProvenance {
    match host {
        "ALSA" => ab::OutputProvenance::ReportedByDriver,
        "CoreAudio" => ab::OutputProvenance::BufferOnly,
        _ => ab::OutputProvenance::NotReported,
    }
}

impl ab::Backend for CpalBackend {
    fn system(&self) -> &str {
        self.host.id().name()
    }

    fn output_provenance(&self) -> ab::OutputProvenance {
        output_provenance(self.host.id().name())
    }

    fn endpoints(&self, direction: ab::Direction) -> Result<Vec<ab::Endpoint>, ab::OpenError> {
        let output = direction == ab::Direction::Output;
        let devices = if output { self.host.output_devices() } else { self.host.input_devices() }.map_err(|e| ab::OpenError::Other(e.to_string()))?;
        Ok(devices
            .filter_map(|device| {
                let name = name_of(&device)?;
                let formats = if output { ranges(device.supported_output_configs().ok()?) } else { ranges(device.supported_input_configs().ok()?) };
                let channels = formats.iter().map(|f| f.channels).max().unwrap_or(0);
                Some(endpoint(device, name, self.system(), if output { 0 } else { channels }, if output { channels } else { 0 }, formats))
            })
            .collect())
    }

    fn plan_render(&self, wish: &ab::OutputWish) -> Result<ab::Plan, String> {
        let device = device_on(self.host, wish.device.as_deref(), true).ok_or_else(|| "no output device".to_string())?;
        let name = name_of(&device).unwrap_or_else(|| "Audio device".into());
        let chosen = device
            .supported_output_configs()
            .ok()
            .and_then(|configs| choose_output(&configs.collect::<Vec<_>>(), &wish.rates, self.host.id().name(), wish.channels));
        let (config, format) = match chosen {
            Some((mut c, buffers, format)) => {
                c.buffer_size = buffer_size_on(wish.period, &buffers, self.host.id().name(), &name);
                (c, format)
            }
            None => {
                let d = device.default_output_config().map_err(|e| e.to_string())?;
                if format_rank(d.sample_format()).is_none() {
                    return Err(format!("unsupported device sample format {:?}", d.sample_format()));
                }
                let buffers = *d.buffer_size();
                let format = d.sample_format();
                let mut c = d.config();
                c.buffer_size = buffer_size_on(wish.period, &buffers, self.host.id().name(), &name);
                (c, format)
            }
        };
        let attempts = output_attempts(&config, wish.channels).iter().map(|c| request(c, format)).collect::<Result<Vec<_>, _>>()?;
        Ok(ab::Plan { endpoint: endpoint(device, name, self.system(), 0, config.channels, Vec::new()), attempts })
    }

    #[cfg(not(target_os = "freebsd"))]
    fn plan_capture(&self, wish: &ab::InputWish) -> Result<ab::Plan, String> {
        // ADR 0015, amendment for #431, rule 8: a chosen input that is not present opens no input
        // (never another device), and two present inputs of one name have no identity.
        let devices: Vec<cpal::Device> = self.host.input_devices().map(Iterator::collect).unwrap_or_default();
        let names: Vec<Option<String>> = devices.iter().map(device_name).collect();
        let default = self.host.default_input_device();
        let (device, unique) = match pick_input(&names, wish.device.as_deref(), default.as_ref().and_then(device_name).as_deref())? {
            InputPick::Listed { at, unique } => (devices.get(at).cloned().ok_or("no audio input device")?, unique),
            InputPick::Default { unique } => (default.ok_or("no audio input device")?, unique),
        };
        let cfg = input_config(&device, wish.rate, self.host.id().name())?;
        let buffer = buffer_size_on(wish.period, cfg.buffer_size(), self.host.id().name(), &name_of(&device).unwrap_or_default());
        // The chosen buffer size first; if the device refuses it, its default.
        let mut sizes = vec![buffer];
        if buffer != cpal::BufferSize::Default {
            sizes.push(cpal::BufferSize::Default);
        }
        let attempts = sizes
            .into_iter()
            .map(|buffer_size| request(&cpal::StreamConfig { buffer_size, ..cfg.config() }, cfg.sample_format()))
            .collect::<Result<_, _>>()?;
        let name = name_of(&device).unwrap_or_else(|| "Input".into());
        let mut endpoint = endpoint(device, name, self.system(), cfg.channels(), 0, Vec::new());
        // An ambiguous name is no identity: the input gets this open's defaults and no saved table
        // or measurement of either device (the app reads an empty identity so).
        if !unique {
            endpoint.id.clear();
        }
        Ok(ab::Plan { endpoint, attempts })
    }

    #[cfg(target_os = "freebsd")]
    fn plan_capture(&self, _wish: &ab::InputWish) -> Result<ab::Plan, String> {
        Err(NO_CAPTURE.into())
    }

    /// cpal opens the input on demand, as its own device (only ASIO needs both directions together,
    /// and ASIO is served by the native backend).
    fn capture_with_render(&self, _render: &ab::Endpoint) -> bool {
        false
    }

    #[cfg(not(target_os = "freebsd"))]
    fn capture_format(&self, endpoint: &ab::Endpoint, rate: Option<u32>) -> Result<ab::Format, String> {
        let device = device_of(endpoint).map_err(|e| e.to_string())?;
        let cfg = input_config(&device, rate, self.host.id().name())?;
        let sample = sample_of(cfg.sample_format()).ok_or("unsupported input sample format")?;
        Ok(ab::Format::new(cfg.sample_rate().0, cfg.channels(), sample))
    }

    #[cfg(target_os = "freebsd")]
    fn capture_format(&self, _endpoint: &ab::Endpoint, _rate: Option<u32>) -> Result<ab::Format, String> {
        Err(NO_CAPTURE.into())
    }

    fn open_render(
        &self,
        endpoint: &ab::Endpoint,
        request: &ab::OpenRequest,
        render: ab::RenderCallback,
        error: ab::ErrorCallback,
    ) -> Result<(Box<dyn ab::Stream>, ab::Achieved), ab::OpenError> {
        use ab::SampleFormat as S;
        shared_only(request)?;
        let device = device_of(endpoint)?;
        let config = stream_config(request);
        let built = match request.format.sample {
            S::I8 => build_render::<i8>(&device, &config, request, render, error),
            S::I16 => build_render::<i16>(&device, &config, request, render, error),
            S::I24 => build_render::<cpal::I24>(&device, &config, request, render, error),
            S::I32 => build_render::<i32>(&device, &config, request, render, error),
            S::I64 => build_render::<i64>(&device, &config, request, render, error),
            S::U8 => build_render::<u8>(&device, &config, request, render, error),
            S::U16 => build_render::<u16>(&device, &config, request, render, error),
            S::U32 => build_render::<u32>(&device, &config, request, render, error),
            S::U64 => build_render::<u64>(&device, &config, request, render, error),
            S::F32 => build_render::<f32>(&device, &config, request, render, error),
            S::F64 => build_render::<f64>(&device, &config, request, render, error),
            _ => return Err(ab::OpenError::Other(format!("unsupported device sample format: {:?}", request.format.sample))),
        };
        let stream = built.map_err(open_error)?;
        Ok((Box::new(CpalStream(stream)), ab::Achieved::requested(request.format, request.period)))
    }

    #[cfg(not(target_os = "freebsd"))]
    fn open_capture(
        &self,
        endpoint: &ab::Endpoint,
        request: &ab::OpenRequest,
        capture: ab::CaptureCallback,
        error: ab::ErrorCallback,
    ) -> Result<(Box<dyn ab::Stream>, ab::Achieved), ab::OpenError> {
        use ab::SampleFormat as S;
        shared_only(request)?;
        let device = device_of(endpoint)?;
        let config = stream_config(request);
        let built = match request.format.sample {
            S::I32 => build_capture::<i32>(&device, &config, request, capture, error),
            S::I16 => build_capture::<i16>(&device, &config, request, capture, error),
            _ => build_capture::<f32>(&device, &config, request, capture, error),
        };
        let stream = built.map_err(open_error)?;
        Ok((Box::new(CpalStream(stream)), ab::Achieved::requested(request.format, request.period)))
    }

    #[cfg(target_os = "freebsd")]
    fn open_capture(
        &self,
        _endpoint: &ab::Endpoint,
        _request: &ab::OpenRequest,
        _capture: ab::CaptureCallback,
        _error: ab::ErrorCallback,
    ) -> Result<(Box<dyn ab::Stream>, ab::Achieved), ab::OpenError> {
        Err(ab::OpenError::Other(NO_CAPTURE.into()))
    }
}

struct CpalStream(cpal::Stream);

impl ab::Stream for CpalStream {
    fn start(&self) -> Result<(), ab::OpenError> {
        self.0.play().map_err(|e| match e {
            cpal::PlayStreamError::DeviceNotAvailable => ab::OpenError::DeviceNotAvailable(e.to_string()),
            e => ab::OpenError::Other(e.to_string()),
        })
    }
    fn stop(&self) -> Result<(), ab::OpenError> {
        self.0.pause().map_err(|e| ab::OpenError::Other(e.to_string()))
    }
    fn latency(&self) -> Option<std::time::Duration> {
        None
    }
    fn thread_priority(&self) -> ab::WorkerPriority {
        observe(&self.0)
    }
}

/// Callback-local storage, prepared before starting the stream. Keeping the conversion here lets
/// tests exercise the same chunking and conversion as the real device.
pub(crate) struct OutputCallback {
    scratch: Vec<f32>,
}

impl OutputCallback {
    pub(crate) fn new(channels: usize) -> Self {
        // Initialise the platform clock (including any frequency cache) before callbacks run.
        let _ = telemetry::Timer::start().elapsed();
        Self { scratch: vec![0.0; ab::SCRATCH_FRAMES * channels.max(1)] }
    }

    /// Render the device block chunk by chunk through the scratch and convert each chunk.
    pub(crate) fn convert<T: Sample>(&mut self, data: &mut [T], render: &mut dyn FnMut(&mut [f32])) {
        for out in data.chunks_mut(self.scratch.len()) {
            let Some(s) = self.scratch.get_mut(..out.len()) else { break };
            render(s);
            for (o, x) in out.iter_mut().zip(s.iter()) {
                *o = T::from_sample(*x);
            }
        }
    }

    /// One device callback scope, shared by all scratch conversion chunks; it must never be
    /// reconstructed inside a chunk.
    #[cfg(test)]
    pub(crate) fn fill_with<T: Sample>(
        &mut self,
        data: &mut [T],
        mut render: impl FnMut(&mut [f32], &mut crate::plan_bridge::CallbackBudget, &mut crate::action_lane::Budget),
    ) {
        let mut budget = crate::plan_bridge::callback_scope();
        let mut actions = crate::action_lane::callback_scope();
        self.convert(data, &mut |s| render(s, &mut budget, &mut actions));
    }
}

/// The render sink of one device callback.
pub(crate) struct ConvertSink<'a, T> {
    pub(crate) convert: &'a mut OutputCallback,
    pub(crate) data: &'a mut [T],
}

impl<T: Sample> ab::RenderSink for ConvertSink<'_, T> {
    fn render(&mut self, fill: &mut dyn FnMut(&mut [f32])) {
        self.convert.convert(self.data, fill);
    }
}

/// The capture source of one device callback: converts through `scratch` chunk by chunk.
pub(crate) struct ConvertSource<'a, T> {
    pub(crate) scratch: &'a mut [f32],
    pub(crate) channels: usize,
    pub(crate) data: &'a [T],
}

impl<T: cpal::SizedSample> ab::CaptureSource for ConvertSource<'_, T>
where
    f32: cpal::FromSample<T>,
{
    fn chunks(&mut self, each: &mut dyn FnMut(usize, &[f32])) {
        use cpal::Sample as _;
        let chunk = self.scratch.len();
        for (index, part) in self.data.chunks(chunk).enumerate() {
            let Some(s) = self.scratch.get_mut(..part.len()) else { return };
            for (o, x) in s.iter_mut().zip(part) {
                *o = f32::from_sample(*x);
            }
            each(index * (chunk / self.channels), s);
        }
    }
}

fn build_render<T: Sample>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    request: &ab::OpenRequest,
    mut render: ab::RenderCallback,
    mut error: ab::ErrorCallback,
) -> Result<cpal::Stream, cpal::BuildStreamError> {
    let channels = usize::from(config.channels).max(1);
    let (format, origin) = (request.format, request.origin);
    let mut convert = OutputCallback::new(channels);
    let mut stamper = Stamper::default();
    device.build_output_stream(
        config,
        move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
            let frames = data.len() / channels;
            let stamp = stamper.output(frames, info, origin.now_ns());
            let mut sink = ConvertSink { convert: &mut convert, data };
            render(&mut ab::RenderBlock::new(frames, stamp, format, &mut sink));
        },
        move |e| error(stream_error(&e)),
        None,
    )
}

#[cfg(not(target_os = "freebsd"))]
fn build_capture<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    request: &ab::OpenRequest,
    mut capture: ab::CaptureCallback,
    mut error: ab::ErrorCallback,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    let channels = usize::from(config.channels).max(1);
    let (format, origin) = (request.format, request.origin);
    // The scratch is allocated here, so the callback never allocates.
    let mut scratch = vec![0.0f32; ab::SCRATCH_FRAMES * channels];
    let mut stamper = Stamper::default();
    device.build_input_stream(
        config,
        move |data: &[T], info: &cpal::InputCallbackInfo| {
            let frames = data.len() / channels;
            let stamp = stamper.input(frames, info, origin.now_ns());
            let mut source = ConvertSource { scratch: &mut scratch, channels, data };
            capture(&mut ab::CaptureBlock::new(frames, stamp, format, &mut source));
        },
        move |e| {
            log::warn!("input stream error: {e}");
            error(stream_error(&e));
        },
        None,
    )
}

/// The mapping from cpal timestamps to stamps: signed offsets from the first callback's instant.
/// The same extraction serves real callbacks and the fake-device tests.
#[derive(Default)]
pub(crate) struct Stamper {
    pub(crate) backend_origin: Option<cpal::StreamInstant>,
}

pub(crate) fn relative_ns(instant: cpal::StreamInstant, origin: cpal::StreamInstant) -> Option<i64> {
    if let Some(elapsed) = instant.duration_since(&origin) {
        i64::try_from(elapsed.as_nanos()).ok()
    } else {
        let elapsed = origin.duration_since(&instant)?;
        i64::try_from(-i128::try_from(elapsed.as_nanos()).ok()?).ok()
    }
}

impl Stamper {
    pub(crate) fn input(&mut self, frames: usize, info: &cpal::InputCallbackInfo, host_ns: Option<u64>) -> ab::Stamp {
        let time = info.timestamp();
        self.stamp(frames, time.callback, time.capture, host_ns)
    }
    pub(crate) fn output(&mut self, frames: usize, info: &cpal::OutputCallbackInfo, host_ns: Option<u64>) -> ab::Stamp {
        let time = info.timestamp();
        self.stamp(frames, time.callback, time.playback, host_ns)
    }
    fn stamp(&mut self, frames: usize, callback: cpal::StreamInstant, frame: cpal::StreamInstant, host_ns: Option<u64>) -> ab::Stamp {
        if frames == 0 {
            return ab::Stamp::INVALID;
        }
        let origin = *self.backend_origin.get_or_insert(callback);
        let callback = relative_ns(callback, origin);
        let frame = relative_ns(frame, origin);
        let valid = callback.is_some() && frame.is_some() && host_ns.is_some();
        ab::Stamp {
            host_callback_ns: host_ns.unwrap_or(0),
            backend_callback_ns: callback.unwrap_or(0),
            backend_frame_ns: frame.unwrap_or(0),
            // Pinned CPAL does not expose the validity flags or calibrated ADC/DAC offset.
            quality: if valid { ab::Quality::BackendEstimate } else { ab::Quality::Invalid },
            offset_uncertainty_ns: None,
            discontinuity: false,
        }
    }
}

fn observe(stream: &cpal::Stream) -> ab::WorkerPriority {
    #[cfg(target_os = "windows")]
    {
        use cpal::platform::StreamInner;
        match stream.as_inner() {
            StreamInner::Wasapi(stream) => observed_wasapi(stream.thread_priority_observation().status()),
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = stream;
        ab::WorkerPriority::Unobserved
    }
}

#[cfg(target_os = "windows")]
fn observed_wasapi(status: cpal::platform::WasapiThreadPriorityStatus) -> ab::WorkerPriority {
    use cpal::platform::WasapiThreadPriorityStatus as Status;
    match status {
        Status::Unobserved => ab::WorkerPriority::Unobserved,
        Status::Pending => ab::WorkerPriority::Pending,
        Status::Promoted => ab::WorkerPriority::MmcssAudio,
        Status::PromotionFailed => ab::WorkerPriority::PromotionFailed,
        Status::Released => ab::WorkerPriority::Released,
        Status::ReleaseFailed => ab::WorkerPriority::ReleaseFailed,
        // The fork marks its API non-exhaustive. Unknown future states are not success.
        _ => ab::WorkerPriority::Unobserved,
    }
}

/// Which input device a capture open takes (ADR 0015, amendment for #431, rule 8), over the
/// input device names in enumeration order (`None`: the device reports no name).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(target_os = "freebsd", allow(dead_code))]
pub(crate) enum InputPick {
    /// The listed device at `at`, the first of the chosen name; `unique` when no other has it.
    Listed { at: usize, unique: bool },
    /// No input is chosen: the system's default input; `unique` when no listed device shares its name.
    Default { unique: bool },
}

/// The input device to open for the chosen name `wish`: the listed device of that name (ambiguous
/// when two share it), and an error naming it when none is present: never the default instead.
/// With no choice, the system default (`default` is its name).
#[cfg_attr(target_os = "freebsd", allow(dead_code))]
pub(crate) fn pick_input(names: &[Option<String>], wish: Option<&str>, default: Option<&str>) -> Result<InputPick, String> {
    let count = |want: &str| names.iter().filter(|n| n.as_deref() == Some(want)).count();
    match wish {
        Some(want) => {
            let at = names.iter().position(|n| n.as_deref() == Some(want)).ok_or_else(|| format!("the input `{want}` is not connected"))?;
            Ok(InputPick::Listed { at, unique: count(want) == 1 })
        }
        None => Ok(InputPick::Default { unique: default.is_none_or(|d| count(d) <= 1) }),
    }
}

/// The named output (or input) device of `host`, else its default device.
pub(crate) fn device_on(host: &cpal::Host, name: Option<&str>, output: bool) -> Option<cpal::Device> {
    find_device(host, name, output)
}

/// Sample formats the streams convert to and from, best first (ASIO drivers usually run in
/// 32-bit integers, WASAPI and Core Audio in float).
pub(crate) const FORMATS: [cpal::SampleFormat; 3] = [cpal::SampleFormat::F32, cpal::SampleFormat::I32, cpal::SampleFormat::I16];

/// Preference of a sample format (lower is better); `None` when it is not supported.
pub(crate) fn format_rank(f: cpal::SampleFormat) -> Option<usize> {
    FORMATS.iter().position(|x| *x == f)
}

#[allow(deprecated)]
pub(crate) fn device_name(d: &cpal::Device) -> Option<String> {
    d.name().ok()
}

pub(crate) fn describe(d: &cpal::Device, default_name: Option<&str>, output: bool) -> Option<DeviceInfo> {
    let name = device_name(d)?;
    let ranges: Vec<cpal::SupportedStreamConfigRange> = if output {
        d.supported_output_configs().ok()?.filter(|c| format_rank(c.sample_format()).is_some()).collect()
    } else {
        d.supported_input_configs().ok()?.filter(|c| format_rank(c.sample_format()).is_some()).collect()
    };
    let max_channels = ranges.iter().map(cpal::SupportedStreamConfigRange::channels).max().unwrap_or(0);
    let sample_rates =
        STANDARD_RATES.iter().copied().filter(|r| ranges.iter().any(|c| c.min_sample_rate().0 <= *r && c.max_sample_rate().0 >= *r)).collect();
    let (mut buffer_min, mut buffer_max) = (None::<u32>, None::<u32>);
    for c in &ranges {
        if let cpal::SupportedBufferSize::Range { min, max } = c.buffer_size() {
            buffer_min = Some(buffer_min.map_or(*min, |m| m.min(*min)));
            buffer_max = Some(buffer_max.map_or(*max, |m| m.max(*max)));
        }
    }
    Some(DeviceInfo {
        is_default: default_name == Some(name.as_str()),
        name,
        max_channels,
        sample_rates,
        buffer_min,
        buffer_max,
        channel_names: Vec::new(),
    })
}

/// One cpal host per audio system for the whole process, created on first use (a handful at most,
/// kept for good). ASIO needs this: the SDK holds a single global driver and loading any driver
/// first unloads it, while each cpal ASIO host only knows the drivers it loaded itself. With a
/// fresh host per call, listing devices or opening a new stream unloaded the driver a running
/// stream used (its control panel then reported no driver). One host returns the open driver
/// instead, and refuses to load another while it is in use.
pub(crate) fn shared_host(id: cpal::HostId) -> Option<&'static cpal::Host> {
    static HOSTS: Mutex<Vec<&'static cpal::Host>> = Mutex::new(Vec::new());
    let mut hosts = HOSTS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(h) = hosts.iter().find(|h| h.id() == id) {
        return Some(h);
    }
    let host: &'static cpal::Host = Box::leak(Box::new(cpal::host_from_id(id).ok()?));
    hosts.push(host);
    Some(host)
}

/// The cpal host name that serves `system`. The JACK system belongs to the native JACK backend; in a
/// build with it, cpal has no JACK host (its `jack` feature is off), so `Auto` and cpal on that
/// system open the same ALSA host they use without the feature (`Auto` on that system opens the
/// native backend instead when a server answers, ADR 0021 slice 2).
pub(crate) fn cpal_system_for(system: Option<&str>) -> Option<&str> {
    if NATIVE_JACK_COMPILED && is_jack_system(system) && !cpal::available_hosts().iter().any(|id| id.name().eq_ignore_ascii_case(JACK_SYSTEM)) {
        return Some("ALSA");
    }
    system
}

/// The named audio system, else the default one.
pub(crate) fn host_named(system: Option<&str>) -> Option<&'static cpal::Host> {
    let system = cpal_system_for(system);
    let chosen = system.and_then(|want| cpal::available_hosts().into_iter().find(|id| id.name().eq_ignore_ascii_case(want))).and_then(shared_host);
    chosen.or_else(|| {
        if let Some(s) = system {
            log::warn!("audio system `{s}` is not available; using the default");
        }
        shared_host(cpal::default_host().id())
    })
}

/// The chosen audio system, else the default one.
#[cfg(test)]
pub(crate) fn host(cfg: &AudioConfig) -> Option<&'static cpal::Host> {
    host_named(cfg.system.as_deref())
}

pub(crate) fn find_device(host: &cpal::Host, name: Option<&str>, output: bool) -> Option<cpal::Device> {
    if let Some(want) = name {
        let found = if output { host.output_devices().ok() } else { host.input_devices().ok() }
            .and_then(|mut ds| ds.find(|d| device_name(d).as_deref() == Some(want)));
        if found.is_some() {
            return found;
        }
        log::warn!("audio device `{want}` is not available; using the default");
    }
    if output { host.default_output_device() } else { host.default_input_device() }
}

/// [`buffer_size`] on a device whose range the PipeWire server narrows (#230): the same range the
/// window's list offers ([`crate::pipewire::alsa_server_range`]), so a saved size the list snaps
/// opens at the size the window says.
pub(crate) fn buffer_size_on(want: Option<u32>, supported: &cpal::SupportedBufferSize, system: &str, device: &str) -> cpal::BufferSize {
    let narrowed = match (crate::pipewire::alsa_server_range(system, device), supported) {
        (Some((lo, hi)), cpal::SupportedBufferSize::Range { min, max }) if lo.max(*min) <= hi.min(*max) => {
            cpal::SupportedBufferSize::Range { min: lo.max(*min), max: hi.min(*max) }
        }
        (Some((lo, hi)), cpal::SupportedBufferSize::Unknown) => cpal::SupportedBufferSize::Range { min: lo, max: hi },
        _ => *supported,
    };
    buffer_size(want, &narrowed)
}

/// The buffer to request: the chosen size, clamped into the device's range (#230: a saved size the
/// device no longer allows opens at the nearest one it does, and the window says so, instead of
/// silently falling to the device's default).
pub(crate) fn buffer_size(want: Option<u32>, supported: &cpal::SupportedBufferSize) -> cpal::BufferSize {
    match (want, supported) {
        (Some(n), cpal::SupportedBufferSize::Range { min, max }) if min <= max => cpal::BufferSize::Fixed(n.clamp(*min, *max)),
        // The device does not say: ask anyway, inside the sizes any backend takes (cpal reports an
        // error if it cannot, and the caller falls back to the default).
        (Some(n), cpal::SupportedBufferSize::Unknown) => cpal::BufferSize::Fixed(n.clamp(16, 8192)),
        _ => cpal::BufferSize::Default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::STANDARD_BUFFERS;

    /// ADR 0015, amendment for #431, rule 8 over a device list: a chosen input that is not present
    /// opens nothing (named in the error, never the default); two present inputs of one name are
    /// ambiguous whichever comes first; no choice opens the default, ambiguous when it shares its name.
    #[test]
    fn an_input_pick_never_substitutes_and_flags_two_devices_of_one_name() {
        let list = |names: &[&str]| names.iter().map(|n| Some((*n).to_string())).collect::<Vec<_>>();
        let two = list(&["Built-in Microphone", "USB Audio", "USB Audio", "Line In"]);
        assert_eq!(pick_input(&two, Some("Headset"), Some("Built-in Microphone")), Err("the input `Headset` is not connected".into()));
        assert_eq!(pick_input(&two, Some("Line In"), None), Ok(InputPick::Listed { at: 3, unique: true }));
        assert_eq!(pick_input(&two, Some("USB Audio"), None), Ok(InputPick::Listed { at: 1, unique: false }));
        let swapped = list(&["USB Audio", "Line In", "Built-in Microphone", "USB Audio"]);
        assert_eq!(pick_input(&swapped, Some("USB Audio"), None), Ok(InputPick::Listed { at: 0, unique: false }), "order swapped: still ambiguous");
        assert_eq!(pick_input(&swapped, Some("Line In"), None), Ok(InputPick::Listed { at: 1, unique: true }));
        assert_eq!(pick_input(&two, None, Some("Built-in Microphone")), Ok(InputPick::Default { unique: true }), "first run opens the default");
        assert_eq!(pick_input(&two, None, Some("USB Audio")), Ok(InputPick::Default { unique: false }));
        assert_eq!(pick_input(&[], None, None), Ok(InputPick::Default { unique: true }));
    }
    use cpal::{SampleFormat, SupportedBufferSize, SupportedStreamConfigRange};

    fn range(channels: u16, format: SampleFormat) -> SupportedStreamConfigRange {
        SupportedStreamConfigRange::new(
            channels,
            cpal::SampleRate(44_100),
            cpal::SampleRate(96_000),
            SupportedBufferSize::Range { min: 64, max: 1024 },
            format,
        )
    }

    #[test]
    fn choose_output_prefers_float_then_width_within_the_hosts_rule() {
        let configs = [range(2, SampleFormat::I16), range(2, SampleFormat::F32), range(10, SampleFormat::I32), range(8, SampleFormat::F32)];
        let pick = |host, want| choose_output(&configs, &[48_000], host, want).map(|(c, _, f)| (c.channels, f));
        assert_eq!(pick("ALSA", 2), Some((2, SampleFormat::F32)), "other hosts stop at the session width");
        assert_eq!(pick("ALSA", 8), Some((8, SampleFormat::F32)));
        assert_eq!(pick("ASIO", 2), Some((8, SampleFormat::F32)), "physical-order hosts open every channel, best format first");
        assert_eq!(pick("WASAPI", 2), Some((8, SampleFormat::F32)));
        assert_eq!(choose_output(&configs, &[192_000], "ASIO", 2).map(|c| c.0.channels), None);
        assert_eq!(choose_output(&configs, &[192_000, 48_000], "ALSA", 2).map(|c| c.0.sample_rate.0), Some(48_000), "rates are tried in order");
        assert!(choose_output(&[range(2, SampleFormat::U8)], &[48_000], "ASIO", 2).is_none(), "unsupported formats are skipped");
    }

    #[test]
    fn output_attempts_retry_narrower_and_with_the_default_buffer() {
        let wide = cpal::StreamConfig { channels: 10, sample_rate: cpal::SampleRate(48_000), buffer_size: cpal::BufferSize::Fixed(128) };
        let seen: Vec<_> = output_attempts(&wide, 2).iter().map(|c| (c.channels, c.buffer_size)).collect();
        let (fixed, default) = (cpal::BufferSize::Fixed(128), cpal::BufferSize::Default);
        assert_eq!(seen, [(10, fixed), (10, default), (2, fixed), (2, default)]);
        let stereo = cpal::StreamConfig { channels: 2, buffer_size: cpal::BufferSize::Default, ..wide };
        assert_eq!(output_attempts(&stereo, 2).len(), 1);
    }

    /// #429: the input's width per device as cpal lists it. Only a server or default PCM named so
    /// whose widths run contiguously from 1 (PipeWire's "default" and "pipewire": 1 to 32, an upmix
    /// of one source) opens stereo; everything else keeps the rule from before, best format then
    /// widest, including `plughw:` and a `hw:` interface whose widths change per rate band (cpal
    /// lists {10, 14, 18} at every rate for one with three USB altsettings).
    #[test]
    fn only_a_converting_server_pcm_opens_stereo_and_every_other_input_keeps_its_widest() {
        let run = |widths: &[u16]| -> Vec<SupportedStreamConfigRange> {
            widths.iter().flat_map(|&ch| [range(ch, SampleFormat::I16), range(ch, SampleFormat::F32)]).collect()
        };
        let all: Vec<u16> = (1..=32).collect();
        let rows: &[(&[u16], &str, &str, u16)] = &[
            (&all, "ALSA", "default", 2),
            (&all, "ALSA", "pipewire", 2),
            (&all, "ALSA", "pulse", 2),
            (&all, "ALSA", "sysdefault:CARD=X", 2),
            (&[1, 2], "ALSA", "default", 2),
            (&[1, 4, 6], "ALSA", "default", 6),
            (&all, "ALSA", "plughw:CARD=X", 32),
            (&all, "ALSA", "Scarlett 18i20 USB", 32),
            (&[10, 14, 18], "ALSA", "hw:CARD=X", 18),
            (&[10, 14, 18], "ALSA", "default", 18),
            (&[2, 18], "ALSA", "hw:CARD=X,DEV=0", 18),
            (&[18], "ALSA", "hw:CARD=X", 18),
            (&[1], "ALSA", "default", 1),
            (&all, "ASIO", "Focusrite USB ASIO", 32),
            (&all, "ASIO", "default", 32),
            (&[2], "WASAPI", "Microphone (USB)", 2),
        ];
        // Every row is checked before the assertion, so a wrong rule names every row it breaks.
        let wrong: Vec<String> = rows
            .iter()
            .filter_map(|&(widths, host, device, want)| {
                let got = choose_input(&run(widths), 48_000, host, device).map(|c| (c.channels(), c.sample_format()));
                (got != Some((want, SampleFormat::F32))).then(|| format!("{device} on {host} listing {widths:?}: {got:?}, want {want}"))
            })
            .collect();
        assert!(wrong.is_empty(), "{wrong:#?}");
        assert_eq!(choose_input(&run(&all), 192_000, "ALSA", "default").map(|c| c.channels()), None, "no config at the rate");
        assert_eq!(choose_input(&run(&all), 48_000, "ALSA", "default").map(|c| c.sample_rate().0), Some(48_000));
    }

    /// A device whose input reports no channels is not an input (asio-sys would hit `unreachable!`).
    #[test]
    fn an_input_with_no_channels_is_unusable() {
        let cfg = |ch| cpal::SupportedStreamConfig::new(ch, cpal::SampleRate(48_000), cpal::SupportedBufferSize::Unknown, SampleFormat::F32);
        assert!(!input_usable(&cfg(0)));
        assert!(input_usable(&cfg(2)));
    }

    #[test]
    fn capture_converts_integer_devices_to_f32_in_chunks_with_frame_offsets() {
        use ab::CaptureSource as _;
        let data: Vec<i16> = (0..(ab::SCRATCH_FRAMES * 2 + 6) as i32).map(|i| (i * 7 - 9_000) as i16).collect();
        let mut scratch = vec![0.0f32; ab::SCRATCH_FRAMES * 2];
        let mut source = ConvertSource { scratch: &mut scratch, channels: 2, data: &data };
        let mut seen = Vec::new();
        source.chunks(&mut |offset, samples| seen.push((offset, samples.to_vec())));
        assert_eq!(seen.iter().map(|(o, s)| (*o, s.len())).collect::<Vec<_>>(), [(0, ab::SCRATCH_FRAMES * 2), (ab::SCRATCH_FRAMES, 6)]);
        let want: Vec<f32> = data.iter().map(|s| cpal::Sample::from_sample(*s)).collect();
        assert_eq!(seen.into_iter().flat_map(|(_, s)| s).collect::<Vec<_>>(), want);
    }

    #[test]
    fn conversion_chunks_a_long_block_through_one_scratch() {
        let mut callback = OutputCallback::new(2);
        let mut data = vec![0i16; 20_000 * 2];
        let mut chunks = Vec::new();
        callback.convert(&mut data, &mut |s| {
            chunks.push(s.len());
            s.fill(0.5);
        });
        assert_eq!(chunks, [16_384, 16_384, 7_232]);
        let half: i16 = cpal::Sample::from_sample(0.5f32);
        assert!(data.iter().all(|s| *s == half));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn only_observed_promotion_reports_mmcss_audio() {
        use cpal::platform::WasapiThreadPriorityStatus as Status;
        let states = [
            (Status::Unobserved, ab::WorkerPriority::Unobserved),
            (Status::Pending, ab::WorkerPriority::Pending),
            (Status::Promoted, ab::WorkerPriority::MmcssAudio),
            (Status::PromotionFailed, ab::WorkerPriority::PromotionFailed),
            (Status::Released, ab::WorkerPriority::Released),
            (Status::ReleaseFailed, ab::WorkerPriority::ReleaseFailed),
        ];
        for (status, expected) in states {
            let actual = observed_wasapi(status);
            assert_eq!(actual, expected, "fork status: {status:?}");
            assert_eq!(actual == ab::WorkerPriority::MmcssAudio, status == Status::Promoted);
        }
    }

    #[test]
    fn auto_and_cpal_on_the_jack_system_use_alsa_in_a_native_jack_build() {
        if NATIVE_JACK_COMPILED && !cpal::available_hosts().iter().any(|id| id.name() == JACK_SYSTEM) {
            assert_eq!(cpal_system_for(Some("JACK")), Some("ALSA"));
            assert_eq!(cpal_system_for(Some("jack")), Some("ALSA"));
        } else {
            assert_eq!(cpal_system_for(Some("JACK")), Some("JACK"));
        }
        assert_eq!(cpal_system_for(Some("ALSA")), Some("ALSA"));
        assert_eq!(cpal_system_for(None), None);
    }

    #[test]
    fn buffer_sizes_follow_the_device_range() {
        let r = cpal::SupportedBufferSize::Range { min: 64, max: 1024 };
        assert_eq!(buffer_size(Some(256), &r), cpal::BufferSize::Fixed(256));
        // A saved size outside the range opens at the nearest end of it (#230), not the default.
        assert_eq!(buffer_size(Some(32), &r), cpal::BufferSize::Fixed(64));
        assert_eq!(buffer_size(Some(4096), &r), cpal::BufferSize::Fixed(1024));
        assert_eq!(buffer_size(None, &r), cpal::BufferSize::Default);
        assert_eq!(buffer_size(Some(128), &cpal::SupportedBufferSize::Unknown), cpal::BufferSize::Fixed(128));
        assert_eq!(buffer_size(Some(1 << 20), &cpal::SupportedBufferSize::Unknown), cpal::BufferSize::Fixed(8192));
        let d = DeviceInfo {
            name: "x".into(),
            is_default: true,
            max_channels: 2,
            sample_rates: vec![48_000],
            buffer_min: Some(64),
            buffer_max: Some(1024),
            channel_names: Vec::new(),
        };
        assert_eq!(d.buffer_sizes(), [64, 128, 256, 512, 1024]);
        let open = DeviceInfo { buffer_min: None, buffer_max: None, ..d };
        assert_eq!(open.buffer_sizes().len(), STANDARD_BUFFERS.len());
    }

    #[test]
    #[ignore = "hardware enumeration: opt in only on a test audio machine"]
    fn unknown_systems_and_devices_fall_back_to_the_defaults() {
        let cfg = AudioConfig { system: Some("No Such System".into()), ..Default::default() };
        assert_eq!(host(&cfg).map(|h| h.id()), Some(cpal::default_host().id()));
        // No device with this name exists: the default (or none, on a machine without audio).
        let h = cpal::default_host();
        let fallback = crate::backend::cpal::device_on(&h, Some("No Such Device 1234"), true).as_ref().and_then(device_name);
        assert_eq!(fallback, h.default_output_device().as_ref().and_then(device_name));
    }
}
