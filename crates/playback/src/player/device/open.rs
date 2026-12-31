use super::input_api::log_input_open;
use super::*;
use crate::monitor_path::MonitorSettings;

impl Player {
    pub fn new(session: Arc<Session>) -> Self {
        Self::with_config(session, &AudioConfig::default())
    }

    /// Device failure falls back to an explicitly silent runtime. Initialization
    /// or identity exhaustion instead returns a faulted facade that rejects work.
    pub fn with_config(session: Arc<Session>, cfg: &AudioConfig) -> Self {
        Self::with_config_and_monitor(session, cfg, &MonitorSettings::default())
    }

    /// [`Self::with_config`], the device's monitor stage at rest at `monitor` from its first block
    /// (#366): the app opens and reopens with its saved monitoring set, so Dim or a low monitor
    /// level holds across a reopen instead of unity until the next UI frame stores it.
    pub fn with_config_and_monitor(session: Arc<Session>, cfg: &AudioConfig, monitor: &MonitorSettings) -> Self {
        match Self::open(Arc::clone(&session), cfg, monitor) {
            Ok(player) => player,
            Err(error) => {
                log::warn!("audio output unavailable: {error}");
                Self::silent_runtime(session, error)
            }
        }
    }

    /// Prepare the real Player without discovering or opening any device.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn prepare_device_free(session: Arc<Session>) -> Result<Self, String> {
        let rate = session.sample_rate.hz();
        Self::prepare_with(session, rate, IoMap::default(), true, &MonitorSettings::default()).map(|(mut player, access, _clock)| {
            let output = DeviceOutput::new(access, &player, 2);
            *player.test_output.get_mut() = Some(output);
            player.fake_only = true;
            player
        })
    }

    /// Runs this Player's MIDI side on `io` (a fake backend in caller integration tests) instead of
    /// the system's MIDI devices.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn enable_midi_for_test(&mut self, io: transit_midi_io::MidiIo) {
        if let Some(midi) = self.midi.get_mut().as_mut() {
            midi.enable(io);
        }
    }

    /// [`Self::enable_midi_for_test`] with the MIDI output thread on a host time the test steps,
    /// starting at `now_ns` (the crate's own stepped clock, `midi_out::stepped`): a sync or note
    /// message due at T goes out when the test steps the returned clock to T, never on a real
    /// instant.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn enable_midi_stepped_for_test(&mut self, io: transit_midi_io::MidiIo, now_ns: u64) -> crate::player::SteppedMidiClock {
        let clock = crate::player::midi_out::stepped::MidiClock::new(now_ns);
        let _installed = crate::player::midi_out::stepped::install(&clock);
        self.enable_midi_for_test(io);
        crate::player::SteppedMidiClock(clock)
    }

    /// The device-free blocks this thread steps ([`Self::step_device_free`]) present output frame
    /// `f` at `base_ns + f / device rate` exactly (`Some`), or read the device clock as before
    /// (`None`): applied records and external MIDI stamps then follow the frames rendered.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn present_device_free_by_frame(base_ns: Option<u64>) {
        crate::player::audio::FRAME_PRESENTATION.set(base_ns);
    }

    /// Refuse (`true`) or accept again every guard-and-cutoff update the MIDI side queues for its
    /// ingress worker, as an unavailable queue would: the hosted transport sender's guard request
    /// stays unacknowledged while refused.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn refuse_midi_guard_for_test(&self, refuse: bool) {
        if let Ok(midi) = self.midi.try_borrow()
            && let Some(native) = midi.as_ref()
        {
            native.refuse_guard_for_test(refuse);
        }
    }

    /// Stop (`true`) the MIDI output worker at the top of its loop, before it reads its queues or
    /// the applied records, until released (`false`): a test of a rig that steps the stepped MIDI
    /// clock shows the rig cannot step past records the worker has not read.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn hold_midi_output_for_test(&self, hold: bool) {
        if let Ok(midi) = self.midi.try_borrow()
            && let Some(native) = midi.as_ref()
        {
            native.hold_output_for_test(hold);
        }
    }

    /// The MIDI output worker is held at the top of its loop ([`Self::hold_midi_output_for_test`]).
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn midi_output_held_for_test(&self) -> bool {
        self.midi.try_borrow().ok().is_some_and(|m| m.as_ref().is_some_and(|n| n.output_held_for_test()))
    }

    /// Stop (`true`) the MIDI ingress worker's next pass after it took its queued configuration
    /// updates and before it scans its inputs' transport messages, until released (`false`): a
    /// configuration queued meanwhile is not applied to what that scan sees.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn hold_midi_ingress_scan_for_test(&self, hold: bool) {
        if let Ok(midi) = self.midi.try_borrow()
            && let Some(native) = midi.as_ref()
        {
            native.hold_ingress_scan_for_test(hold);
        }
    }

    /// The MIDI ingress worker is stopped before its transport scan
    /// ([`Self::hold_midi_ingress_scan_for_test`]).
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn midi_ingress_scan_held_for_test(&self) -> bool {
        self.midi.try_borrow().ok().and_then(|m| m.as_ref().map(crate::player::native::Native::ingress_scan_held_for_test)).unwrap_or(false)
    }

    /// The passes the MIDI ingress worker has completed (`None`: no MIDI side), and a wake for its
    /// next one: a caller test that delivers to a fake input and then steps the callback waits
    /// until the count is two past the one it read after delivering, so the callback sees what the
    /// worker published from that delivery (the worker is a real thread on its own schedule).
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn midi_ingress_passes_for_test(&self) -> Option<u64> {
        let midi = self.midi.try_borrow().ok()?;
        let native = midi.as_ref()?;
        native.wake_ingress_for_test();
        Some(native.ingress_passes_for_test())
    }

    /// ADR 0066 section 5, step 3 (test seam): how many plans with another tempo map the callbacks
    /// of this process have adopted while a take, a count-in or a waiting start held the transport
    /// (the admission fence should have kept each back). Process-wide: compare before and after.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn fence_breaches_for_test() -> u64 {
        crate::player::audio::FENCE_BREACHES.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Consume one complete stereo block for device-free caller integration tests.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn step_device_free(&self) {
        self.step_device_free_frames(512);
    }

    /// [`Self::step_device_free`] with a block of `frames` stereo frames: a caller test steps the
    /// device at the buffer size it names.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn step_device_free_frames(&self, frames: usize) {
        let _ = self.step_device_free_output(frames);
    }

    /// [`Self::step_device_free_frames`], returning the block's interleaved stereo output (a caller
    /// test asserts what the device would have played).
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn step_device_free_output(&self, frames: usize) -> Vec<f32> {
        // Made before the thread is marked as the audio thread: the block itself allocates nothing.
        let mut block = vec![0.0f32; frames * 2];
        // The caller's thread is the audio thread for this block only: left marked, its later
        // panics would be swallowed by the engine's audio-thread panic hook (no message at all
        // for a failing test) and its log records deferred.
        let was = crate::on_audio_thread();
        crate::mark_audio_thread();
        let mut ran = false;
        if let Ok(mut output) = self.test_output.try_borrow_mut()
            && let Some(output) = output.as_mut()
        {
            // The preview's feeder runs here too, before the block: no thread to wait for.
            if let Some(preview) = &self.preview {
                preview.pump();
            }
            // A real driver hands back the memory it played before, never zeros: the block starts
            // dirty, and the device caller must overwrite all of it.
            for (i, x) in block.iter_mut().enumerate() {
                *x = device_free_sentinel(i);
            }
            output.fill_f32(&mut block);
            ran = true;
        }
        if !was {
            transit_mix::unmark_audio_thread();
        }
        let survivor = block.iter().enumerate().position(|(i, x)| ran && x.to_bits() == device_free_sentinel(i).to_bits());
        assert!(
            survivor.is_none(),
            "the device callback left sample {survivor:?} of {} unwritten (the driver's previous block would play again)",
            block.len()
        );
        block
    }

    fn shared() -> Arc<Shared> {
        Arc::new(Shared {
            position: AtomicI64::new(0),
            position_map: std::sync::atomic::AtomicU64::new(0),
            position_seq: std::sync::atomic::AtomicU64::new(0),
            output_frame: std::sync::atomic::AtomicU64::new(0),
            playing: AtomicBool::new(false),
            speed: AtomicU32::new(1000),
            editors_open: AtomicBool::new(false),
            monitor_armed: AtomicBool::new(true),
            metro: crate::Metro::default(),
            monitor: Default::default(),
            #[cfg(feature = "test-hooks")]
            skip_actions: AtomicBool::new(false),
            follow_cycle: Default::default(),
        })
    }

    pub(super) fn empty(rate: u32) -> Self {
        Self {
            shared: Self::shared(),
            fault: Arc::default(),
            failure_signal: None,
            owner: RefCell::new(None),
            midi: RefCell::new(None),
            midi_error: None,
            applied: RefCell::new(None),
            heard: RefCell::new(None),
            heard_maps: None,
            external_off: RefCell::new(Vec::new()),
            record_start: RefCell::new(None),
            capture: RefCell::new(None),
            carried_table: RefCell::new(None),
            midi_pass: RefCell::new(None),
            restarts: RefCell::new(None),
            midi_capture_begun: Cell::new(None),
            // What `Self::shared` starts at.
            position_read: Cell::new((0, 0)),
            state: None,
            #[cfg(feature = "test-hooks")]
            test_output: RefCell::new(None),
            #[cfg(feature = "test-hooks")]
            delivery: RefCell::default(),
            stream: None,
            input: RefCell::new(HeldInput::No),
            clock: RefCell::new(None),
            origin: device_clock::HostOrigin::default(),
            epoch: EngineEpoch(0),
            audition: None,
            arrival: Cell::new(0),
            initial_error: None,
            watch: RefCell::new(None),
            delivered: Cell::new(None),
            awaited: Cell::new(false),
            silent_worker: None,
            silent_stop: Arc::new(AtomicBool::new(false)),
            device_name: "No audio device (silent)".into(),
            paired_input: None,
            device_system: String::new(),
            output_endpoint: None,
            native_backend: false,
            native_kind: None,
            native_factory: None,
            // This crate's unit tests never open an input on the machine's devices (#363).
            fake_only: cfg!(test),
            output_latency: None,
            output_provenance: ab::OutputProvenance::NotReported,
            output_sample: None,
            output_channel_names: Vec::new(),
            input_channel_names: Vec::new(),
            device_exclusive: false,
            backend_note: None,
            device_rate: rate,
            device_channels: 0,
            io: RefCell::new(Arc::new(IoMap::default())),
            probe: None,
            ext_probe: None,
            render_tap: None,
            preview: None,
            render_job: RefCell::new(None),
            loop_probe: None,
            calibration_key: None,
            calibration: None,
            plan_input: Cell::new(false),
            plan_ring: RefCell::new(None),
            system_audio: Cell::new(None),
            device_buffer: None,
            device_buffer_declined: false,
            silent: true,
            null_device: false,
            #[cfg(test)]
            open_lines: Vec::new(),
        }
    }

    /// The stream clock is allocated BEFORE the engine; its exact generation is
    /// shared by the target, event identity, and consumed-output timeline.
    pub(super) fn prepare(
        session: Arc<Session>,
        device_rate: u32,
        io: IoMap,
    ) -> Result<(Self, AudioAccess<Audio>, device_clock::CallbackClock), String> {
        Self::prepare_with(session, device_rate, io, false, &MonitorSettings::default())
    }

    /// [`Self::prepare`]; `manual_preview` runs the preview's feeder in `step_device_free` instead
    /// of on its thread (device-free tests); the monitor controls hold `monitor` before the audio
    /// state (and its monitor stage, at rest where they point) is built.
    fn prepare_with(
        session: Arc<Session>,
        device_rate: u32,
        io: IoMap,
        manual_preview: bool,
        monitor: &MonitorSettings,
    ) -> Result<(Self, AudioAccess<Audio>, device_clock::CallbackClock), String> {
        let (callback_clock, reader) = device_clock::stream_clock(device_clock::Direction::Output, device_rate)?;
        let key = reader.key();
        let target = RenderTarget {
            device: DeviceGeneration(key.generation),
            sample_rate: session.sample_rate.hz(),
            max_block: 512,
            out_channels: io.outputs,
            in_channels: io.inputs,
        };
        let mut player = Self::empty(device_rate);
        player.shared.monitor.store(monitor);
        player.shared.monitor_armed.store(monitor.monitor_armed, std::sync::atomic::Ordering::Relaxed);
        player.epoch = EngineEpoch(key.generation);
        player.origin = reader.host_origin();
        let (mut owner, ports) = Owner::new(session, None, target, PlanLimits::default()).map_err(|e| e.to_string())?;
        owner.set_monitor_armed(monitor.monitor_armed);
        let audition = match owner.register_source(sources::AUDITION_PORT) {
            Ok(token) => token,
            Err(error) => {
                owner.retire(ports);
                return Err(error.to_string());
            }
        };
        let io = Arc::new(io);
        owner.use_io(Arc::clone(&io));
        *player.io.get_mut() = io;
        // Every plan's tempo map is in the book before the plan reaches the callback (ADR 0043
        // section 5): the output worker's transport sender reads it from there.
        let map_book = Arc::new(crate::plan_bridge::MapBook::default());
        owner.set_map_book(Arc::clone(&map_book));
        // The heard reader (ADR 0072 rule 2.13) takes its watermark when the book is made, before
        // any sync worker binds.
        player.heard_maps = Some(super::heard_api::HeardMaps::watch(&map_book));
        owner.service();
        if owner.faulted() {
            owner.retire(ports);
            return Err("initial audio plan preparation faulted".into());
        }
        let (mut audio, record_start) = match Audio::from_ports(ports, key, device_rate, Arc::clone(&player.shared)) {
            Ok(audio) => audio,
            Err(failure) => {
                owner.retire(*failure.ports);
                return Err(format!("invalid output timeline: {:?}", failure.error));
            }
        };
        *player.clock.get_mut() =
            device_clock::MaintainedClock::start(reader).map_err(|error| log::warn!("output clock maintenance unavailable: {error}")).ok();
        audio.set_clock(player.clock.get_mut().as_mut().and_then(device_clock::MaintainedClock::take_audio_reader), player.origin);
        // Application evidence (ADR 0043 section 5): one lane for the host's ledger, one for the
        // output worker's transport sender, each with its own loss.
        let (publisher, lanes) = crate::player::applied::fan_out(next_runtime());
        audio.set_applied(publisher);
        *player.applied.get_mut() = Some(lanes.ledger);
        // The heard records (ADR 0072 rule 2.12): the callback writes, the host reads once per step.
        let (heard_in, heard_out) = triple_buffer::triple_buffer(&crate::heard::HeardPublication::none());
        audio.set_heard(heard_in);
        *player.heard.get_mut() = Some(heard_out);
        match owner.midi_lane() {
            Ok((control, endpoint)) => match super::native::Native::new(control, player.origin) {
                Ok(mut native) => {
                    // Clock follow: this Player's callback slot, shared with its own
                    // ingress worker only.
                    {
                        let slot = Arc::new(crate::player::audio::follow::FollowSlot::default());
                        audio.set_follow(Some(Arc::clone(&slot)));
                        native.bind_follow_slot(Some(slot));
                    }
                    audio.set_midi(endpoint);
                    if let Some(out) = native.take_playback() {
                        audio.set_midi_out(out);
                        audio.announce_plans();
                    }
                    native.bind_sync(lanes.sender, map_book);
                    *player.midi.get_mut() = Some(native);
                }
                Err(error) => player.midi_error = Some(error.to_string()),
            },
            Err(error) => player.midi_error = Some(error.to_string()),
        }
        *player.record_start.get_mut() = Some(record_start);
        let (capture, sink) = crate::midi_capture::pair(crate::midi_capture::CAPACITY);
        audio.set_midi_capture(sink);
        if restarts_api::installed() {
            let (boundaries, staging) = crate::player::restarts::boundaries();
            audio.set_pass_boundaries(boundaries);
            *player.restarts.get_mut() = Some(restarts_api::Restarts::new(staging, target.sample_rate));
        }
        let probe = Arc::new(crate::hardware_probe::HwProbe::new(target.sample_rate));
        audio.set_probe(Arc::clone(&probe));
        player.probe = Some(probe);
        let ext_probe = Arc::new(crate::external_probe::ExtProbe::new(target.sample_rate));
        audio.set_ext_probe(Arc::clone(&ext_probe));
        player.ext_probe = Some(ext_probe);
        let render_tap = Arc::new(crate::realtime_render::RenderTap::new(target.sample_rate));
        audio.set_render_tap(Arc::clone(&render_tap));
        audio.set_phase_marker(Arc::clone(player.fault.telemetry.marker()));
        player.render_tap = Some(render_tap);
        let preview =
            if manual_preview { Ok(crate::preview::Preview::manual(target.sample_rate)) } else { crate::preview::Preview::new(target.sample_rate) };
        match preview {
            Ok((preview, voice)) => {
                audio.set_preview(voice);
                player.preview = Some(preview);
            }
            Err(error) => log::warn!("the browser preview is unavailable: {error}"),
        }
        player.loop_probe = Some(Arc::new(crate::loop_probe::LoopProbe::new(device_rate)));
        *player.capture.get_mut() = Some(capture);
        let (anchor, access) = Anchor::new(audio);
        player.state = Some(anchor);
        player.failure_signal = Some(owner.failure_signal());
        *player.owner.get_mut() = Some(owner);
        player.audition = Some(audition);
        Ok((player, access, callback_clock))
    }

    /// Open `cfg` through the native backend of its effective backend; off Windows through cpal when
    /// no native backend serves it. On Windows nothing else opens (ADR 0046): no native backend for
    /// the system (the ASIO system of a 32-bit build) is an error.
    fn open(session: Arc<Session>, cfg: &AudioConfig, monitor: &MonitorSettings) -> Result<Self, String> {
        let cfg = crate::backend::native::open_config(cfg);
        if let Some((native, kind)) = crate::backend::native::factory_for(&cfg) {
            return Self::open_native_monitored(session, &cfg, native, &crate::backend::cpal::CpalFactory, kind, monitor, SystemMidi::Start);
        }
        if cfg!(windows) {
            return Err(crate::backend::native::unserved(&cfg));
        }
        Self::open_with(session, &cfg, &crate::backend::cpal::CpalFactory, monitor, SystemMidi::Start)
    }

    /// A native ASIO Player over a scripted duplex driver, for the caller's device-free tests: the
    /// input opens with the output and the player holds it.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn open_fake_native_asio(session: Arc<Session>, cfg: &AudioConfig, driver: &ab::fake::FakeBackend) -> Result<Self, String> {
        let fallback = ab::fake::FakeBackend::new(ab::Format::new(48_000, 2, ab::SampleFormat::F32));
        let mut player = Self::open_native(session, cfg, Box::new(driver.clone()), &fallback, NativeKind::Asio)?;
        player.fake_only = true;
        Ok(player)
    }

    /// A native JACK Player over a scripted client (a fake named "JACK" whose other port groups are
    /// [`ab::fake::FakeBackend::with_capture_device`]), for the caller's device-free tests.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn open_fake_native_jack(session: Arc<Session>, cfg: &AudioConfig, client: &ab::fake::FakeBackend) -> Result<Self, String> {
        let fallback = ab::fake::FakeBackend::new(ab::Format::new(48_000, 2, ab::SampleFormat::F32));
        let mut player = Self::open_native(session, cfg, Box::new(client.clone()), &fallback, NativeKind::Jack)?;
        player.fake_only = true;
        Ok(player)
    }

    /// A native WASAPI Player over a scripted render endpoint whose paired capture endpoint the
    /// fake reports at each open ([`ab::fake::FakeBackend::pair_capture`]), for the caller's
    /// device-free tests.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn open_fake_native_wasapi(session: Arc<Session>, cfg: &AudioConfig, endpoint: &ab::fake::FakeBackend) -> Result<Self, String> {
        let fallback = ab::fake::FakeBackend::new(ab::Format::new(48_000, 2, ab::SampleFormat::F32));
        let mut player = Self::open_native(session, cfg, Box::new(endpoint.clone()), &fallback, NativeKind::Wasapi)?;
        player.fake_only = true;
        Ok(player)
    }

    /// [`Self::open_fake_native_asio`], or the silent runtime with its error when it does not open
    /// (as [`Self::with_config`] does), for the caller's device-free tests.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn with_fake_native_asio(session: Arc<Session>, cfg: &AudioConfig, driver: &ab::fake::FakeBackend) -> Self {
        match Self::open_fake_native_asio(Arc::clone(&session), cfg, driver) {
            Ok(player) => player,
            Err(error) => {
                let mut player = Self::silent_runtime(session, error);
                player.fake_only = true;
                player
            }
        }
    }

    /// [`Self::open_native`] for native WASAPI with a scripted backend (tests); `fallback` stands in
    /// the old cpal fallback's position, which native WASAPI never reaches (ADR 0046).
    #[cfg(test)]
    pub(super) fn open_native_or_cpal(
        session: Arc<Session>,
        cfg: &AudioConfig,
        native: &ab::fake::FakeBackend,
        fallback: &dyn ab::BackendFactory,
    ) -> Result<Self, String> {
        Self::open_native_kind(session, cfg, native, fallback, NativeKind::Wasapi)
    }

    /// [`Self::open_native`] for `kind` with a scripted backend (tests).
    #[cfg(test)]
    pub(super) fn open_native_kind(
        session: Arc<Session>,
        cfg: &AudioConfig,
        native: &ab::fake::FakeBackend,
        fallback: &dyn ab::BackendFactory,
        kind: NativeKind,
    ) -> Result<Self, String> {
        Self::open_native(session, cfg, Box::new(native.clone()), fallback, kind)
    }

    /// [`Self::open_native_kind`], or the silent runtime with its error when it does not open, as
    /// [`Self::with_config`] does (tests).
    #[cfg(test)]
    pub(super) fn with_native_kind(
        session: Arc<Session>,
        cfg: &AudioConfig,
        native: &ab::fake::FakeBackend,
        fallback: &dyn ab::BackendFactory,
        kind: NativeKind,
    ) -> Self {
        match Self::open_native_kind(Arc::clone(&session), cfg, native, fallback, kind) {
            Ok(player) => player,
            Err(error) => Self::silent_runtime(session, error),
        }
    }

    /// [`Self::open_native_monitored`] at unity (the tests' and the test hooks' opens). A scripted
    /// backend never starts the system's MIDI backend (#777): the policy is set here, before the
    /// open, and holds through the ladder and the cpal fallback.
    #[cfg(any(test, feature = "test-hooks"))]
    pub(super) fn open_native(
        session: Arc<Session>,
        cfg: &AudioConfig,
        native: Box<dyn ab::BackendFactory>,
        fallback: &dyn ab::BackendFactory,
        kind: NativeKind,
    ) -> Result<Self, String> {
        Self::open_native_monitored(session, cfg, native, fallback, kind, &MonitorSettings::default(), SystemMidi::Never)
    }

    /// A native backend (WASAPI, ASIO or JACK, through the same [`Self::open_stepped`] ladder).
    /// When native WASAPI or native ASIO cannot open (before `start()` succeeded) and the ladder has
    /// no step left, the open fails with the backend's reason and the caller runs silent with it:
    /// nothing else opens (ADR 0046). Only native JACK, off Windows, still falls back to cpal with
    /// the same choices and says why (`fallback`). WASAPI starts shared or exclusive as the user
    /// chose and steps down the exclusive-mode ladder; ASIO has one mode (the driver's), so it opens
    /// as planned and has no step. The failed attempt's streams are dropped here, on the control thread: dropping a
    /// native stream joins its thread or waits for the driver's host thread (see
    /// `transit-audio-wasapi`'s `RenderStream`, `transit-audio-asio`'s `AsioStream`) and must never
    /// happen on a callback thread.
    /// The monitor controls hold `monitor` from the first block; `midi` holds for every attempt.
    pub(super) fn open_native_monitored(
        session: Arc<Session>,
        cfg: &AudioConfig,
        native: Box<dyn ab::BackendFactory>,
        fallback: &dyn ab::BackendFactory,
        kind: NativeKind,
        monitor: &MonitorSettings,
        midi: SystemMidi,
    ) -> Result<Self, String> {
        // WASAPI: shared unless the user asked for exclusive control of the device; each step down
        // the ladder (`exclusive_fallback`) reopens the whole device, before any stream has started.
        let mut step = match kind {
            NativeKind::Wasapi => {
                OpenStep { mode: Some(if cfg.share_device { ab::Mode::Shared } else { ab::Mode::Exclusive }), default_period: false, native: true }
            }
            // ASIO and JACK have one mode (the driver's or the server's).
            NativeKind::Asio | NativeKind::Jack => OpenStep { native: true, ..OpenStep::PLANNED },
        };
        // A device the native backend knows is not installed (an ASIO driver removed since it was
        // saved) is said as such: neither another device nor the cpal backend opens instead.
        if let Some(why) = cfg.output.as_deref().and_then(|name| native.backend(cfg.system.as_deref())?.missing_device(name)) {
            log::warn!("{} did not open: {why}", kind.label());
            return Err(why);
        }
        let mut notes: Vec<String> = Vec::new();
        loop {
            match Self::open_stepped(Arc::clone(&session), cfg, &*native, step, monitor, midi) {
                Ok(mut player) => {
                    player.native_backend = true;
                    player.native_kind = Some(kind);
                    player.native_factory = Some(native);
                    player.backend_note = (!notes.is_empty()).then(|| notes.join("; "));
                    return Ok(player);
                }
                Err(failure) => {
                    if let Some((next, note)) = failure.error.as_ref().and_then(|error| exclusive_fallback(step, cfg, error)) {
                        log::warn!("{note} ({})", failure.text);
                        notes.push(note);
                        step = next;
                        continue;
                    }
                    // A host thread stuck in a driver call (its settings panel is open) refuses the
                    // open; the cpal fallback would load the same driver a second time.
                    if native.backend(cfg.system.as_deref()).is_some_and(|backend| backend.host_blocked()) {
                        log::warn!("{} did not open ({}); not falling back to cpal", kind.label(), failure.text);
                        return Err("the ASIO driver's settings panel is open; close it and reconnect".to_owned());
                    }
                    let reason = failure.text;
                    // The ladder's last step (ADR 0016, step 4) is the visible error (ADR 0046).
                    if !kind.falls_back_to_cpal() {
                        log::warn!("{} did not open: {reason}", kind.label());
                        return Err(reason);
                    }
                    log::warn!("{} did not open ({reason}); using the cpal backend", kind.label());
                    let mut player = Self::open_with(session, cfg, fallback, monitor, midi)?;
                    player.backend_note = Some(kind.fallback_note(&reason));
                    return Ok(player);
                }
            }
        }
    }

    /// Open the output through the audio system `factory` makes. Every device call goes through
    /// the backend trait; the adapter owns the sample format, the ASIO duplex order and the
    /// timestamps of the clocks.
    pub(super) fn open_with(
        session: Arc<Session>,
        cfg: &AudioConfig,
        factory: &dyn ab::BackendFactory,
        monitor: &MonitorSettings,
        midi: SystemMidi,
    ) -> Result<Self, String> {
        Self::open_stepped(session, cfg, factory, OpenStep::PLANNED, monitor, midi).map_err(|failure| failure.text)
    }

    /// [`Self::open_with`] with `step` applied to every planned request; the failure keeps the
    /// backend's own error for the exclusive-mode ladder.
    ///
    /// **Open order.** For a duplex backend (`capture_with_render`: cpal's and the native ASIO
    /// driver, one set of buffers for both directions) both streams are opened before either
    /// starts: the input is built first ([`record::Recorder::build_on`], `open_capture`, on the
    /// endpoint `Backend::duplex_capture_endpoint` gives: the output's own, or JACK's chosen input), then the
    /// output (`open_render`), then the input starts, then the output. That is the ASIO open-order
    /// rule of `transit-audio-asio` (`createBuffers` once for both directions, the driver started
    /// by the first `start`) and the order cpal's ASIO host needs; native WASAPI pairs two
    /// endpoints the same way. Recording later takes the held input without touching the streams.
    fn open_stepped(
        session: Arc<Session>,
        cfg: &AudioConfig,
        factory: &dyn ab::BackendFactory,
        step: OpenStep,
        monitor: &MonitorSettings,
        midi: SystemMidi,
    ) -> Result<Self, OpenFailure> {
        let want_ch = u16::try_from(transit_mix::main_channels(&session)).unwrap_or(2);
        let backend = factory.backend(cfg.system.as_deref()).ok_or_else(|| "no audio system".to_string())?;
        // Prefer a config at the chosen (else session) rate; else the device default (we resample).
        let rates = cfg.sample_rate.into_iter().chain(Some(session.sample_rate.hz())).collect();
        let plan = backend.plan_render(&ab::OutputWish { device: cfg.output.clone(), rates, channels: want_ch, period: cfg.buffer_size })?;
        let (endpoint, system, name) = (&plan.endpoint, backend.system().to_owned(), plan.endpoint.name.clone());
        let first = plan.attempts.first().ok_or("no usable output stream")?;
        let duplex = backend.capture_with_render(endpoint);
        let paired = if duplex { backend.paired_input_name(endpoint) } else { None };
        // The duplex input's own endpoint: the output's on ASIO and WASAPI, the chosen input's on
        // JACK (#682), whose one client records from any port group.
        let capture = if duplex {
            let wish = ab::InputWish { device: cfg.input.clone(), rate: Some(first.format.rate), period: cfg.buffer_size };
            Some(backend.duplex_capture_endpoint(endpoint, &wish))
        } else {
            None
        };
        // On JACK a calibration is keyed by the input group that opened, not by a pairing (#683).
        let jack = devices::is_jack_system(Some(&system));
        let opened_input = match &capture {
            Some(Ok(input)) if jack => Some(input.name.as_str()),
            _ => None,
        };
        // A virtual input's ordered port names: its calibration was measured through exactly these
        // (amendment for #431, rule 13); empty for a hardware group.
        let input_ports = match &capture {
            Some(Ok(input)) if jack => backend.guarded_ports(input),
            _ => Vec::new(),
        };
        // Every output the stream opened, and the duplex input's channels, get default paths; the
        // app replaces them with this machine's saved table (`set_io`), keyed by the output.
        let inputs = match &capture {
            Some(Ok(input)) => backend.capture_format(input, Some(first.format.rate)).map_or(0, |format| format.channels),
            _ => 0,
        };
        let wide = first.format.channels;
        let mut error = "no usable output stream".to_owned();
        // The first backend error decides the ladder: the first attempt is the device's own rate.
        let mut typed: Option<ab::OpenError> = None;
        for attempt in &plan.attempts {
            // A measured loopback of this exact pair, mode, rate and period makes both streams `Measured`.
            let mut request = *attempt;
            if let Some(mode) = step.mode {
                request.mode = mode;
            }
            if step.default_period {
                request.period = ab::Period::Default;
            }
            // On ASIO the loop depends on the buffer the driver runs, which it may choose itself (its
            // panel's size for "driver buffer", a fixed-size driver's one size): the calibration is
            // looked up by the achieved buffer after the open and handed to both streams then. On
            // JACK the buffer is known only once the client is active: the calibration is looked up
            // after the starts by the settled buffer (ADR 0021, amendment for #760, rule 7), and no
            // request carries one.
            let asio = system == devices::ASIO_SYSTEM;
            request.calibration = if !duplex || asio || jack { None } else { cfg.calibration_for(&system, &name, paired.as_deref(), &request) };
            let (rate, channels) = (request.format.rate, request.format.channels);
            let mut io = IoMap::for_device(&system, &name, inputs, channels);
            // System Audio (#268) rides on the duplex input as the pair after its channels; the
            // loopback itself opens once the output runs (below).
            let system_audio = duplex && crate::system_audio::requested(cfg);
            if system_audio {
                io.system_audio = Some(inputs);
            }
            let (mut player, access, clock) = Self::prepare_with(Arc::clone(&session), rate, io, false, monitor)?;
            player.output_provenance = backend.output_provenance();
            player.system_audio.set(player.io.get_mut().system_audio);
            *player.input.get_mut() = if let Some(input) = &capture {
                let progress = player.record_start.get_mut().as_ref().map(record::start::Control::input_progress);
                let input = input.as_ref().map_err(|why| ab::OpenError::Other(why.clone()));
                let built = input.and_then(|input| {
                    let progress = progress.ok_or_else(|| ab::OpenError::Other("the record start latch is missing".to_owned()))?;
                    record::Recorder::build_on(
                        &*backend,
                        input,
                        rate,
                        request.period,
                        request.mode,
                        progress,
                        request.calibration,
                        player.loop_probe.clone(),
                        system_audio,
                    )
                });
                match built {
                    Ok(recorder) => HeldInput::Held(Some(Box::new(recorder))),
                    // Both streams must open in the same mode: an exclusive output beside a shared
                    // input would have the Windows mixer holding the device the output owns. So an
                    // exclusive input the ladder can answer fails the whole open, and the next
                    // step reopens output and input together. Any other input failure stays soft.
                    Err(error) if request.mode == ab::Mode::Exclusive && exclusive_fallback(step, cfg, &error).is_some() => {
                        return Err(OpenFailure { text: error.to_string(), error: Some(error) });
                    }
                    Err(error) => HeldInput::Failed(format!("the audio input did not open with the output ({error})")),
                }
            } else if system == devices::ASIO_SYSTEM {
                HeldInput::Failed("the ASIO output has no usable input".into())
            } else {
                HeldInput::No
            };
            let (render, on_error) = render_callbacks(&player, access, clock, usize::from(channels).max(1), rate);
            let (stream, achieved) = match backend.open_render(endpoint, &request, render, on_error) {
                Ok(opened) => opened,
                Err(failure) => {
                    error = failure.to_string();
                    typed.get_or_insert(failure);
                    continue;
                }
            };
            player.stream = Some(stream);
            // The key of a calibration of this pair: on ASIO the buffer the driver runs.
            let mut keyed = request;
            if asio && let Some(frames) = achieved.period.frames() {
                keyed.period = ab::Period::Frames(frames);
            }
            let calibration = match (duplex, asio) {
                (true, true) => cfg.calibration_for(&system, &name, None, &keyed),
                (true, false) => request.calibration,
                (false, _) => None,
            };
            if asio && calibration.is_some() {
                let output = player.stream.as_ref().is_some_and(|stream| stream.set_calibration(calibration));
                let input = match player.input.get_mut() {
                    HeldInput::Held(Some(recorder)) => recorder.set_calibration(calibration),
                    _ => false,
                };
                if !(output && input) {
                    log::warn!("the ASIO calibration of {name} could not be handed to both streams; the driver's figures are used");
                }
            }
            if let HeldInput::Held(Some(recorder)) = player.input.get_mut()
                && let Err(failure) = recorder.start()
            {
                // Keep the already-built ASIO direction owned until output closes;
                // removing it here could rebuild the shared driver's buffers.
                log::warn!("audio input did not start: {failure}");
                error = failure.to_string();
                continue;
            }
            let started = player.stream.as_ref().ok_or("output stream disappeared")?.start();
            if let Err(failure) = started {
                error = failure.to_string();
                typed.get_or_insert(failure);
                continue;
            }
            // The endpoint this open resolved, before any input of it is judged. Only a native
            // backend names an endpoint by the system's own identifier, the one a loopback capture
            // reports; the cpal backend names devices by their display names, which say nothing
            // about which endpoint that is.
            player.output_endpoint = step.native.then(|| crate::system_audio::RenderEndpoint::new(&system, &endpoint.id));
            if system_audio && let HeldInput::Held(Some(recorder)) = player.input.get_mut() {
                recorder.attach_system_audio(crate::system_audio::open(cfg));
                let ring = Arc::clone(&recorder.monitor);
                player.judge_system_audio(&ring);
            }
            // Native JACK settles its rate and buffer once the client is active (ADR 0021, amendment
            // for #760, rule 1): read once, here, after both starts. A rate the Player was not
            // built for latched a rebuild; otherwise the settled buffer (a stream that reports none
            // keeps `Achieved`) is the device's and keys the calibration, resolved now and handed to
            // both directions (rule 7).
            let (mut settled, mut rebuild) = (None, false);
            let mut calibration = calibration;
            if jack && let Some(stream) = player.stream.as_ref() {
                rebuild = stream.needs_rebuild();
                settled = stream.period().or(achieved.period.frames()).filter(|_| !rebuild);
                player.device_buffer_declined = stream.period_declined();
                if let Some(frames) = settled {
                    keyed.period = ab::Period::Frames(frames);
                }
                calibration = if duplex && !rebuild {
                    devices::CalibrationKey::of(&system, &name, opened_input, &keyed)
                        .map(|key| key.with_ports(&input_ports).settled())
                        .and_then(|key| cfg.jack_calibration(&key).and_then(devices::LoopbackCalibration::to_backend))
                } else {
                    None
                };
                if calibration.is_some() {
                    let output = stream.set_calibration(calibration);
                    let input = match player.input.get_mut() {
                        HeldInput::Held(Some(recorder)) => recorder.set_calibration(calibration),
                        _ => false,
                    };
                    // The JACK engine's frame times do not use a calibration yet (ADR 0021, 2026-10-25
                    // amendment); the Player keeps it for its clock map and the page.
                    log::debug!("the JACK calibration of {name} handed to the output ({output}) and the input ({input})");
                }
                if let (HeldInput::Held(Some(recorder)), Some(frames)) = (player.input.get_mut(), settled) {
                    recorder.buffer_frames = Some(frames);
                }
            }
            // One open, one buffer size (#760): on JACK the output's line gives the settled buffer, as
            // the input's line and the device report do, not the open's provisional figure (the
            // listing's, read through an inactive probe client).
            let got = match settled.filter(|_| jack) {
                Some(frames) => ab::Achieved { period: ab::Period::Frames(frames), buffer_frames: Some(frames), ..achieved },
                None => achieved,
            };
            let output_line = crate::open_log::describe(&crate::open_log::OpenReport {
                direction: "output",
                backend: if step.native {
                    "native"
                } else if system == crate::backend::null::SYSTEM {
                    "none"
                } else {
                    "cpal"
                },
                host: &system,
                device: &name,
                asked: request,
                got,
            });
            log::info!("{output_line}");
            #[cfg(test)]
            player.open_lines.push(output_line);
            if wide != achieved.format.channels {
                log::info!("audio output: asked for {wide} channels, opened with {}", achieved.format.channels);
            }
            if let HeldInput::Held(Some(recorder)) = player.input.get_mut() {
                let input_line = log_input_open(recorder, step.native, &system, request.period, request.mode);
                #[cfg(test)]
                player.open_lines.push(input_line);
                #[cfg(not(test))]
                drop(input_line);
            }
            // The default table's input half is the input that opened (ADR 0015, amendment for
            // #431, rule 8): its identity as the backend reported it, or none when it did not open.
            let input_identity = match player.input.get_mut() {
                HeldInput::Held(Some(recorder)) => recorder.input_identity.id.clone(),
                _ => String::new(),
            };
            Arc::make_mut(player.io.get_mut()).input_device = input_identity;
            player.device_name = name.clone();
            player.paired_input.clone_from(&paired);
            player.device_system = system.clone();
            player.device_channels = achieved.format.channels;
            player.device_buffer = if jack { settled } else { achieved.period.frames() };
            // The render workers' share follows the device's callback length, which the engine
            // learns at the first callback (#172); said here, on control, with the same rule.
            if let Some(frames) = player.device_buffer.filter(|_| !transit_mix::MixEngine::serial_forced()) {
                let overridden = transit_mix::strip_deadline_override();
                let rate = achieved.format.rate;
                let percent = transit_mix::resolve_strip_deadline_percent(overridden, frames, rate);
                log::info!(
                    "audio output: strip deadline {}",
                    transit_mix::strip_deadline_text(u64::from(percent), u64::from(frames), u64::from(rate), overridden.is_some())
                );
            }
            // Hosted plug-ins are told the most frames one call carries on this device, before the
            // first of them is made: the first service queued their creations, a later one submits
            // them (`Handles::stage`). Until the buffer is known they are told the engine's 512.
            if let (Some(frames), Some(owner)) = (player.device_buffer, player.owner.get_mut().as_mut()) {
                let hosted = owner.follow_device(frames, achieved.format.rate);
                log::info!("{}", crate::player::hosted_block::open_line(hosted, frames, achieved.format.rate, session.sample_rate.hz()));
            }
            player.output_latency = achieved.latency;
            player.output_sample = Some(achieved.format.sample);
            player.output_channel_names = backend.channel_names(endpoint, ab::Direction::Output);
            player.input_channel_names = match &capture {
                Some(Ok(input)) => backend.channel_names(input, ab::Direction::Input),
                _ => Vec::new(),
            };
            player.device_exclusive = request.mode == ab::Mode::Exclusive;
            // On ASIO the input is the driver's own: its calibration names none. On JACK it names the
            // group that opened (#683).
            let key_input = if system == devices::ASIO_SYSTEM {
                None
            } else if jack {
                opened_input
            } else {
                cfg.input_pairing.as_deref().or(paired.as_deref())
            };
            // On JACK the key holds the settled buffer, so a measurement stored under it says its
            // period is the running one; none while a rebuild is due.
            player.calibration_key = match (duplex, jack) {
                (false, _) => None,
                (true, false) => devices::CalibrationKey::of(&system, &name, key_input, &keyed).map(|key| key.with_ports(&input_ports)),
                (true, true) if rebuild => None,
                (true, true) => devices::CalibrationKey::of(&system, &name, key_input, &keyed).map(|key| key.with_ports(&input_ports).settled()),
            };
            player.calibration = calibration;
            player.silent = false;
            if rebuild {
                log::warn!("audio output: {name} runs at another rate than the one prepared; reopening before any audio");
                player.latch_rebuild();
            }
            // A test enables a fake MIDI backend itself: no Player open in a test reaches the system's MIDI
            // ports (a
            // session naming a real synth's port would otherwise open it and play it). This crate's
            // unit tests never start it; a scripted backend never does (`midi`, #777), in any crate.
            // Nor does the silent device's run (`--null-audio`): it is a diagnostic beside the user's
            // own instance, whose MIDI ports it must not take.
            if midi == SystemMidi::Start
                && !cfg!(test)
                && system != crate::backend::null::SYSTEM
                && let Some(native) = player.midi.get_mut()
            {
                start_system_midi(native);
            }
            return Ok(player);
        }
        Err(OpenFailure { text: error, error: typed })
    }

    pub(super) fn silent_runtime(session: Arc<Session>, error: String) -> Self {
        let rate = session.sample_rate.hz();
        let (mut player, access, _clock) = match Self::prepare(session, rate, IoMap::default()) {
            Ok(prepared) => prepared,
            Err(failure) => {
                let mut player = Self::empty(rate);
                player.initial_error = Some(format!("{error}; silent runtime failed: {failure}"));
                player.fault.failed.store(true, Ordering::Release);
                return player;
            }
        };
        // A timer-driven fallback never claims a physical output clock map.
        *player.clock.get_mut() = None;
        player.initial_error = Some(error);
        player.start_silent(access, |task| std::thread::Builder::new().name("transit-silent-clock".into()).spawn(task));
        player
    }

    pub(super) fn start_silent(
        &mut self,
        access: AudioAccess<Audio>,
        spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<std::thread::JoinHandle<()>>,
    ) {
        let rate = self.device_rate;
        let mut callback = DeviceOutput::new(access, self, 2);
        let (shared, fault, stop) = (Arc::clone(&self.shared), Arc::clone(&self.fault), Arc::clone(&self.silent_stop));
        let failure_signal = self.failure_signal.clone();
        let spawn = spawn(Box::new(move || {
            let mut data = vec![0.0f32; 16_384];
            let mut last = std::time::Instant::now();
            let mut pacer = SilentPacer::default();
            while !stop.load(Ordering::Acquire) {
                std::thread::park_timeout(std::time::Duration::from_millis(10));
                if stop.load(Ordering::Acquire) {
                    break;
                }
                let now = std::time::Instant::now();
                let frames = pacer.advance(now - last, rate, data.len() / 2);
                last = now;
                let Some(frames) = frames else {
                    if let Some(signal) = &failure_signal {
                        signal.fault();
                    }
                    fault.failed.store(true, Ordering::Release);
                    shared.playing.store(false, Ordering::Release);
                    break;
                };
                let len = frames * 2;
                fault.beats.fetch_add(1, Ordering::Relaxed);
                if let Some(data) = data.get_mut(..len) {
                    callback.fill_f32(data);
                }
            }
        }));
        match spawn {
            Ok(worker) => self.silent_worker = Some(worker),
            Err(error) => {
                self.fault.failed.store(true, Ordering::Release);
                if let Some(owner) = self.owner.get_mut() {
                    owner.fault();
                }
                self.initial_error = Some(format!("silent clock did not start: {error}"));
            }
        }
    }
}

/// Whether an open may start the system's MIDI backend (#777). Chosen by the caller before the
/// open and passed down unchanged through the exclusive-mode ladder and the cpal fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SystemMidi {
    /// A real open: the system's MIDI ports run with the audio device.
    Start,
    /// A scripted backend (tests): the Player's MIDI side stays off until a test enables a fake.
    /// Absent from a build without tests or the test hooks: there every open selects `Start`; the
    /// null-system exclusion still applies.
    #[cfg(any(test, feature = "test-hooks"))]
    Never,
}

/// Starts the system's MIDI backend on `native`: the only place a Player does (#777). With the
/// test hooks, every call is counted before any backend is made, and an armed trap
/// ([`Player::trap_system_midi`]) returns before one is: a caller's test that reaches here by
/// mistake fails on the count without enumerating or opening a port.
fn start_system_midi(native: &mut native::Native) {
    #[cfg(feature = "test-hooks")]
    {
        system_midi_hooks::STARTS.fetch_add(1, Ordering::SeqCst);
        if system_midi_hooks::TRAPPED.load(Ordering::SeqCst) {
            log::warn!("the system MIDI backend was not started: a test armed the trap");
            return;
        }
    }
    native.enable(transit_midi_io::MidiIo::new("transit"));
}

/// The device-free step's dirty buffer: a value no render produces (every sample the callback
/// writes is clamped to [-1, 1]).
#[cfg(feature = "test-hooks")]
fn device_free_sentinel(i: usize) -> f32 {
    2.0 + (i % 61) as f32 * 0.25
}

#[cfg(feature = "test-hooks")]
mod system_midi_hooks {
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    /// Calls of [`super::start_system_midi`] in this process.
    pub(super) static STARTS: AtomicUsize = AtomicUsize::new(0);
    /// Set once by [`super::Player::trap_system_midi`]; never cleared.
    pub(super) static TRAPPED: AtomicBool = AtomicBool::new(false);
}

#[cfg(feature = "test-hooks")]
impl Player {
    /// Arms a process-wide trap: from now on no Player in this process starts the system's MIDI
    /// backend, and each attempt is still counted ([`Self::system_midi_starts`]). For a caller's
    /// test binary that must prove it never reaches the system's MIDI ports; never cleared.
    #[doc(hidden)]
    pub fn trap_system_midi() {
        system_midi_hooks::TRAPPED.store(true, Ordering::SeqCst);
    }

    /// How many times a Player in this process asked to start the system's MIDI backend (counted
    /// before the trap decides).
    #[doc(hidden)]
    pub fn system_midi_starts() -> usize {
        system_midi_hooks::STARTS.load(Ordering::SeqCst)
    }
}

/// How one open attempt departs from what the backend planned: the exclusive-mode ladder's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OpenStep {
    /// The mode to request; `None` keeps the planned one (the cpal backend has only shared).
    mode: Option<ab::Mode>,
    /// Open at the device's own period instead of the chosen buffer size.
    default_period: bool,
    /// The native backend (WASAPI or ASIO) opens, not cpal (the log line says which).
    native: bool,
}

impl OpenStep {
    const PLANNED: Self = Self { mode: None, default_period: false, native: false };
}

/// Why an open failed: the text, and the backend's error when it gave one.
struct OpenFailure {
    text: String,
    /// Read by the native backend's ladder only.
    error: Option<ab::OpenError>,
}

impl From<String> for OpenFailure {
    fn from(text: String) -> Self {
        Self { text, error: None }
    }
}

impl From<&str> for OpenFailure {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

/// The next step down the exclusive-mode ladder (ADR 0016) for an open at `step` that failed with
/// `error`, and what to tell the user; `None` when `error` is not one the ladder answers (the
/// open fails with it; native JACK alone then falls back to cpal, ADR 0046). Only before `start()` succeeded: a running stream is never reopened.
fn exclusive_fallback(step: OpenStep, cfg: &AudioConfig, error: &ab::OpenError) -> Option<(OpenStep, String)> {
    if step.mode != Some(ab::Mode::Exclusive) {
        return None;
    }
    let shared = OpenStep { mode: Some(ab::Mode::Shared), default_period: false, ..step };
    match error {
        ab::OpenError::PeriodRefused { .. } => {
            let frames = cfg.buffer_size.filter(|_| !step.default_period)?;
            Some((OpenStep { default_period: true, ..step }, format!("Exclusive mode could not use {frames} frames; using the device period")))
        }
        ab::OpenError::InUse(_) => {
            Some((shared, "Exclusive mode unavailable: another app holds the device; opened shared (higher latency)".to_owned()))
        }
        ab::OpenError::ExclusiveDisallowed(_) => Some((shared, "Exclusive mode is turned off for this device in Windows; opened shared".to_owned())),
        _ => None,
    }
}

/// A number for each runtime this process opens: the identity its application evidence carries.
fn next_runtime() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
