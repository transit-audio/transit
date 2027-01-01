//! Device facade for the prepared runtime. All factories, editors and reclamation
//! belong to this creating-thread owner; the device borrows its anchored audio state.
#[cfg(feature = "test-hooks")]
use super::audio;
use super::audio::{ActionResult, Audio, Command, CountIn};
use super::native;
use super::{MidiStatus, PlayedMidi, PlayedNote, monitor};
use super::{Notice, PlayerError, RuntimeControl, ServiceReport, SessionRequestId, sources};
use crate::backend::native::NativeKind;
use crate::record::start::Status;
use crate::{AudioConfig, EditorEdit, Fault, HeldInput, MeterSnapshot, OutputTrouble, PluginStates, Shared};
use crate::{action_lane, device_clock, devices, plan_bridge, record, scheduling, telemetry};
use std::cell::{Cell, RefCell, RefMut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use transit_audio_backend as ab;
use transit_mix::{Arrival, DeviceGeneration, Due, EngineEpoch, InstrumentEvent, Message, NoteId, PlanLimits, RenderTarget, Source};
use transit_model::{IoMap, Session, TrackId};
use transit_rt::handoff::{Anchor, AudioAccess};
use transit_time::{Range, Samples};

type Owner = RuntimeControl<Command, ActionResult>;
pub type PlayerNotice = Notice<Command, ActionResult>;

/// Why a test Player's input does not open (#363): it has no fake backend for it, and a test never
/// opens the machine's real devices.
const TEST_PLAYER_INPUT: &str = "this test Player has no audio input device";
/// A prepared MIDI recording pass.
/// The live controller table of a Player being dropped, on its way to the replacement that carries
/// its MIDI inputs (ADR 0069 section 4.3, S1; #760). Control thread only.
pub(super) type CarriedTable = Arc<std::sync::Mutex<Option<Box<crate::live_controllers::LiveControllers>>>>;

struct MidiPass {
    reader: record::start::Reader,
    tracks: Vec<TrackId>,
    /// The routes live input reached the pass's tracks through when it was prepared: the
    /// controller snapshot's entries go to the tracks by them, with the routes at the pass's end
    /// (ADR 0069 section 4.3, S1).
    routes: Vec<crate::live_controllers::Route>,
}

/// What a MIDI recording pass captured.
#[derive(Debug, Clone)]
pub struct MidiTake {
    /// The armed instrument tracks the pass recorded.
    pub tracks: Vec<TrackId>,
    /// The record-start latch the audio thread applied; None if it never started.
    pub start: Option<record::start::Point>,
    pub events: Vec<crate::midi_capture::CapturedEvent>,
    /// Events lost to a full queue.
    pub dropped: u64,
    pub device_rate: u32,
    /// The live controller snapshot written when the pass's capture started (ADR 0069 section
    /// 4.3, S1), in sending order: a record of its own, never timed.
    pub snapshot: Vec<crate::live_controllers::SnapshotEntry>,
}

impl MidiTake {
    /// The events of the pass's tracks, each with the session samples since the latch: the device
    /// frames since the latch frame, converted at the session rate (the same latch the audio take
    /// is placed from). The device frame runs on through the record count-in, so an event played
    /// over the click (a pickup, #327) comes out negative, before the latch by the count-in left
    /// when it was played, before bar 1 too when the latch is near it (ADR 0052 decision 8:
    /// nothing is clamped).
    pub fn timed(&self, session_rate: u32) -> Vec<(i64, crate::midi_capture::CapturedEvent)> {
        self.timed_by(session_rate, &[])
    }

    /// As [`MidiTake::timed`], with each event of a track in `arrival` at its arrival, `frame -
    /// lead`, converted from the latch on its own (ADR 0073 amendment 2026-12-12, Part 1.1: a HEARD
    /// take); every other event at its delivery stamp.
    pub fn timed_by(&self, session_rate: u32, arrival: &[TrackId]) -> Vec<(i64, crate::midi_capture::CapturedEvent)> {
        let Some(point) = self.start else { return Vec::new() };
        self.events
            .iter()
            .filter(|e| self.tracks.contains(&e.track))
            .filter_map(|e| {
                let frame = if arrival.contains(&e.track) { e.frame.saturating_sub(u64::from(e.lead)) } else { e.frame };
                Some((latch_offset(frame, point.output_frame, self.device_rate, session_rate)?, *e))
            })
            .collect()
    }
}

/// Session samples from the latch at device frame `latch` to device frame `frame` (negative
/// before the latch), rounded to the nearest sample.
pub(in crate::player) fn latch_offset(frame: u64, latch: u64, device_rate: u32, session_rate: u32) -> Option<i64> {
    let rate = i128::from(device_rate.max(1));
    let frames = i128::from(frame) - i128::from(latch);
    i64::try_from((frames * i128::from(session_rate) + rate / 2).div_euclid(rate)).ok()
}

/// Main-thread facade. RuntimeControl deliberately makes this type !Send/!Sync.
/// The remaining native lifecycle migration moves stream/writer joins off main;
/// it does not move this owner or its plug-ins to that worker.
pub struct Player {
    shared: Arc<Shared>,
    fault: Arc<Fault>,
    failure_signal: Option<plan_bridge::RuntimeIdentity>,
    owner: RefCell<Option<Owner>>,
    midi: RefCell<Option<super::native::Native>>,
    midi_error: Option<String>,
    /// The host's lane of this runtime's application evidence (ADR 0043 section 5).
    applied: RefCell<Option<super::applied::Consumer>>,
    /// The heard records of the open output (ADR 0072 rule 2.12): the reader of the triple buffer
    /// the callback writes once per callback.
    heard: RefCell<Option<triple_buffer::Output<crate::heard::HeardPublication>>>,
    /// The heard reader's map book and watermark (ADR 0072 rule 2.13), with the open output.
    heard_maps: Option<heard_api::HeardMaps>,
    /// The External Instrument tracks the last plan was told have no MIDI port (ADR 0020).
    external_off: RefCell<Vec<TrackId>>,
    record_start: RefCell<Option<record::start::Control>>,
    /// MIDI recording capture (control side) and the pass it is collecting.
    capture: RefCell<Option<crate::midi_capture::Capture>>,
    /// Where this Player's live controller table goes when it is dropped, set when its MIDI inputs
    /// are taken for a replacement ([`Self::take_midi_inputs`]): the table travels with them.
    carried_table: RefCell<Option<CarriedTable>>,
    midi_pass: RefCell<Option<MidiPass>>,
    /// What keeps a recording over its master's restarts; none yet in what a musician runs.
    restarts: RefCell<Option<restarts_api::Restarts>>,
    /// The last record-start ticket issued when the next MIDI pass's capture was begun
    /// ([`Self::begin_midi_capture`]), until the pass is prepared on it.
    midi_capture_begun: Cell<Option<u64>>,
    /// The last complete position and map fingerprint [`Self::position_and_map`] read: what it
    /// answers while a publication stays half done. A fresh runtime's pair until the first read.
    position_read: Cell<(Samples, u64)>,
    state: Option<Anchor<Audio>>,
    #[cfg(feature = "test-hooks")]
    test_output: RefCell<Option<DeviceOutput>>,
    #[cfg(feature = "test-hooks")]
    delivery: RefCell<drain::DeliveryHold>,
    stream: Option<Box<dyn ab::Stream>>,
    input: RefCell<HeldInput>,
    clock: RefCell<Option<device_clock::MaintainedClock>>,
    origin: device_clock::HostOrigin,
    epoch: EngineEpoch,
    audition: Option<sources::Token>,
    arrival: Cell<u64>,
    initial_error: Option<String>,
    watch: RefCell<Option<(u64, std::time::Instant)>>,
    /// What the host's looks at the output's blocks say of its last one ([`Self::delivers_at`]).
    delivered: Cell<Option<crate::delivered::Delivered>>,
    /// The host waits for the audio thread to answer something ([`Self::await_blocks`]).
    awaited: Cell<bool>,
    silent_worker: Option<std::thread::JoinHandle<()>>,
    silent_stop: Arc<AtomicBool>,
    pub device_name: String,
    /// The name of the capture endpoint the backend paired with the open output (the user's
    /// pairing, else the shared container); `None` when the backend does not pair.
    pub paired_input: Option<String>,
    /// The audio system (cpal host) of the open device: "ASIO", "WASAPI", ...; empty for the silent clock.
    pub device_system: String,
    /// The render endpoint the output stream opened, as the open resolved it (the default output
    /// of that moment when none was chosen), by the audio system's own identifier; `None` for the
    /// silent clock and for an output opened through the cpal backend, which does not report
    /// that identifier. What System Audio's captured endpoint is compared with
    /// ([`crate::system_audio::monitoring`]).
    pub output_endpoint: Option<crate::system_audio::RenderEndpoint>,
    /// The open device is served by a native backend (WASAPI or ASIO, ADR 0016 and its draft ASIO
    /// amendment), not cpal; `device_system` says which.
    pub native_backend: bool,
    /// Which native backend serves the device (`None`: cpal, or the silent clock).
    native_kind: Option<NativeKind>,
    /// The native backend that serves the device, kept for the input when it opens on demand.
    native_factory: Option<Box<dyn ab::BackendFactory>>,
    /// A Player of the tests' fakes (device-free, a scripted backend, or this crate's unit tests): an
    /// input it has no fake backend for is refused, never opened on the machine's real devices (#363).
    fake_only: bool,
    /// The output stream's latency as the backend reported it at open (ASIO: `getLatencies`).
    pub output_latency: Option<std::time::Duration>,
    /// How the open backend's output stamps know the output delay (ADR 0072 rule 2.15): what the
    /// Audio Devices Output latency line says of the figure. Not reported for the silent clock.
    pub output_provenance: ab::OutputProvenance,
    /// The device sample format the output stream converts to.
    pub output_sample: Option<ab::SampleFormat>,
    /// The names of the open device's output and input channels, in channel order, where the
    /// backend reports them (ASIO `getChannelInfo`); empty otherwise.
    pub output_channel_names: Vec<String>,
    pub input_channel_names: Vec<String>,
    /// The open device was opened in WASAPI exclusive mode (native backend only; false when the
    /// user asked to share the device or the open fell back to shared).
    pub device_exclusive: bool,
    /// What the open says beside the device: an exclusive-mode ladder step ("Exclusive mode
    /// unavailable: ..."), or native JACK falling back to cpal ("Native JACK failed: ..."). Never a
    /// backend fallback on Windows (ADR 0046).
    pub backend_note: Option<String>,
    pub device_rate: u32,
    pub device_channels: u16,
    /// This machine's paths on the open device (ADR 0015).
    io: RefCell<Arc<IoMap>>,
    /// The hardware-insert round-trip probe (ADR 0015 section 5); the audio thread plays and records it.
    probe: Option<Arc<crate::hardware_probe::HwProbe>>,
    /// The External Instrument Measure (ADR 0020 decision 3); see `external_measure`.
    ext_probe: Option<Arc<crate::external_probe::ExtProbe>>,
    /// The real-time render's capture (ADR 0027); see `realtime_render`.
    render_tap: Option<Arc<crate::realtime_render::RenderTap>>,
    /// The browser's preview (#211); `None` when its feeder thread did not start.
    preview: Option<crate::preview::Preview>,
    /// The real-time render running, with its writer thread.
    render_job: RefCell<Option<realtime_render::Job>>,
    /// The loopback calibration probe (native ASIO, #20): the device callbacks play and record it
    /// by sample position ([`crate::loop_probe`]).
    loop_probe: Option<Arc<crate::loop_probe::LoopProbe>>,
    /// The key a loopback calibration of the open pair is stored under (a duplex open whose mode
    /// a calibration names); see [`Self::start_loop_calibration`].
    pub calibration_key: Option<devices::CalibrationKey>,
    /// The calibration the open streams use: the one saved for the key at the open, or one handed
    /// to them since ([`Self::apply_calibration`]).
    pub calibration: Option<ab::Calibration>,
    /// A live input ring feeds the plan (from `set_input` until that input closes): the probe has
    /// something to read.
    plan_input: Cell<bool>,
    /// That ring, for how its reads are aligned (#709, [`Self::input_alignment`]).
    plan_ring: RefCell<Option<Arc<record::InputRing>>>,
    /// The first live input channel of the System Audio pair (#268) the input carries, which every
    /// table handed to the plan gets ([`IoMap::system_audio`]).
    system_audio: Cell<Option<u16>>,
    pub device_buffer: Option<u32>,
    /// The buffer size the open asked for was not fulfilled: refused, or accepted and not kept
    /// (native JACK under PipeWire, [`ab::Stream::period_declined`]).
    pub device_buffer_declined: bool,
    pub silent: bool,
    /// The silent device of a `--null-audio` run ([`Self::with_null_device`]): no hardware, no
    /// input, no MIDI ports; also set on its silent fallback, so no path of this Player reaches a
    /// system audio backend.
    null_device: bool,
    /// Tests: the open's output and input lines, as logged.
    #[cfg(test)]
    pub(super) open_lines: Vec<String>,
}

impl Player {
    fn owner(&self) -> Result<RefMut<'_, Owner>, PlayerError> {
        let owner = self.owner.try_borrow_mut().map_err(|_| PlayerError::Busy)?;
        let mut owner = RefMut::filter_map(owner, Option::as_mut).map_err(|_| PlayerError::Faulted)?;
        if self.fault.failed.load(Ordering::Acquire) || self.fault.gone.load(Ordering::Acquire) {
            owner.fault();
        }
        Ok(owner)
    }
    pub fn initial_error(&self) -> Option<&str> {
        self.initial_error.as_deref()
    }
    /// Whether this Player runs the silent device of a `--null-audio` run.
    pub fn null_device(&self) -> bool {
        self.null_device
    }
    pub fn update_session(&self, session: Arc<Session>) -> Result<SessionRequestId, PlayerError> {
        #[cfg(feature = "test-hooks")]
        self.test_refusal(drain::TestRefusal::UpdateSession)?;
        self.owner()?.update_session(session)
    }
    /// Restore an explicitly replaced document without reopening a same-rate device.
    pub fn replace_session(&self, session: Arc<Session>) -> Result<SessionRequestId, PlayerError> {
        #[cfg(feature = "test-hooks")]
        self.test_refusal(drain::TestRefusal::UpdateSession)?;
        #[cfg(feature = "test-hooks")]
        self.run_before_replacement();
        self.end_input_choice();
        self.owner()?.replace_session(session)
    }
    /// Whether the session last requested holds the same tempo events as `tempo` (ADR 0066 section
    /// 4: a loop the document moved with a tempo edit not yet requested travels with that plan).
    pub fn requested_tempo_is(&self, tempo: &transit_time::TempoMap) -> bool {
        self.owner().is_ok_and(|owner| owner.requested_session().tempo.tempos() == tempo.tempos())
    }
    /// Includes view-only copy-on-write changes that do not advance Engine::revision.
    pub fn has_requested_session(&self, session: &Arc<Session>) -> bool {
        self.owner().is_ok_and(|owner| Arc::ptr_eq(owner.requested_session(), session))
    }
    /// The path table in use: this machine's, once the app has set it, else the defaults for the
    /// opened device.
    pub fn io_map(&self) -> Arc<IoMap> {
        Arc::clone(&self.io.borrow())
    }
    /// Use `io` as the path table. The opened output count stays the stream's (a different count
    /// is a reopen), so output paths that do not fit are dropped; the input half is the input
    /// device's and is left as it is (paths past the open input are unavailable, not dropped). The
    /// table reaches the audio thread as a plan, with no device reopen.
    pub fn set_io(&self, mut io: IoMap) -> Result<SessionRequestId, PlayerError> {
        #[cfg(feature = "test-hooks")]
        self.test_refusal(drain::TestRefusal::SetIo)?;
        let opened = if self.silent { io.outputs } else { self.device_channels };
        io.reconcile_outputs(opened);
        // The buffer the device runs: part of an External Instrument measurement's key (ADR 0020
        // decision 5), so the plan picks the measurement made at this buffer.
        io.buffer = if self.silent { None } else { self.device_buffer };
        // The rate the device runs at: the running #709 term of a figure with term provenance
        // (ADR 0015, Amendment 2026-11-16, rule 5).
        io.device_rate = (!self.silent && self.device_rate > 0).then_some(self.device_rate);
        // Where System Audio sits in the live input: a fact of the open input, not of the table.
        io.system_audio = self.system_audio.get();
        let io = Arc::new(io);
        let id = self.owner()?.set_io(Arc::clone(&io))?;
        if let Ok(mut held) = self.io.try_borrow_mut() {
            *held = io;
        }
        Ok(id)
    }
    pub fn set_input(&self, input: Arc<record::InputRing>) -> Result<SessionRequestId, PlayerError> {
        let system = input.system_channel().and_then(|c| u16::try_from(c).ok());
        // Before the plan can read the ring: what of it is heard beside this output (its System
        // Audio pair, and an input that may carry playback, are not until this says so).
        self.judge_input(&input);
        let id = self.owner()?.set_input(Some(Arc::clone(&input)))?;
        self.plan_input.set(true);
        if let Ok(mut ring) = self.plan_ring.try_borrow_mut() {
            *ring = Some(input);
        }
        // An input with (or without) System Audio moves where its route reads: the table follows.
        if self.system_audio.replace(system) != system {
            return self.set_io((*self.io_map()).clone());
        }
        Ok(id)
    }

    /// Whether a live input feeds the plan: the device is duplex and its input is open, so a
    /// hardware insert's return has something to read.
    pub fn duplex(&self) -> bool {
        !self.silent && (self.plan_input.get() || self.holds_input()) && self.io_map().inputs > 0
    }

    /// How the live input feeding the plan is aligned (#709; ADR 0015, Amendment 2026-11-16, rules 1,
    /// 5 and 10): `Valid` while a paired input is read from the output converter's coordinates with
    /// the term in force, `Invalid` while that alignment is not valid (another speed since the last
    /// converter restart at 1x, or a capture loss not yet re-anchored), `None` without a paired
    /// input. A relaxed atomic read.
    pub fn input_alignment(&self) -> transit_model::Alignment {
        if self.silent {
            return transit_model::Alignment::None;
        }
        self.plan_ring.try_borrow().ok().and_then(|r| r.as_ref().map(|r| r.alignment())).unwrap_or_default()
    }

    /// The rate the device runs at now: the backend's live figure where it publishes one (native
    /// JACK: the server's sample rate callback, [`ab::Stream::rate`]), else the rate it opened at.
    /// Measure compares it at the end of a run, so a server rate change that arrives before the
    /// reopen refuses the result instead of stamping it with the old rate.
    pub fn running_device_rate(&self) -> u32 {
        self.stream.as_ref().and_then(|s| s.rate()).filter(|r| *r > 0).unwrap_or(self.device_rate)
    }

    /// Whether the player holds the input it opened with the output (native ASIO and native
    /// WASAPI duplex): it is open and running although the recorder has not taken it yet.
    pub fn holds_input(&self) -> bool {
        self.input.try_borrow().is_ok_and(|held| matches!(*held, HeldInput::Held(Some(_))))
    }

    /// The capture endpoint the held input opened (ADR 0015, amendment for #431, rule 8), while the
    /// player holds it.
    pub fn held_input_identity(&self) -> Option<transit_audio_backend::CaptureEndpoint> {
        self.with_held_input(|r| r.input_identity.clone())
    }

    /// Reads the held input (rate, channels, buffer, latency, stats) while the player has it;
    /// `None` once the recorder has taken it, or when there is none.
    pub fn with_held_input<R>(&self, read: impl FnOnce(&record::Recorder) -> R) -> Option<R> {
        match &*self.input.try_borrow().ok()? {
            HeldInput::Held(Some(recorder)) => Some(read(recorder)),
            _ => None,
        }
    }

    /// Start measuring the round trip of a hardware insert: a click train plays on the device
    /// channels of the send path (0-based `send`) and the probe records those of the return path
    /// (`ret`) for about two seconds and a third. Poll [`Self::hardware_probe_result`]. Refuses
    /// when the transport is playing, there is no live input, the speed is not 1x, or a
    /// measurement is already running. Control side only; the audio thread allocates nothing.
    pub fn start_hardware_probe(&self, send: &[u16], ret: &[u16]) -> Result<(), String> {
        let probe = self.probe.as_ref().filter(|_| !self.silent).ok_or("there is no audio device to measure through")?;
        let io = self.io_map();
        if !self.plan_input.get()
            && let Some(ring) = self.with_held_input(|recorder| Arc::clone(&recorder.monitor))
        {
            // The probe reads the live input ring: the held input feeds the plan for it.
            self.set_input(ring).map_err(|e| format!("the held input could not feed the probe ({e:?})"))?;
        }
        if !self.plan_input.get() || io.inputs == 0 {
            return Err("this device has no live input open (hardware inserts need a duplex device)".into());
        }
        if self.is_playing() {
            return Err("stop the transport before measuring".into());
        }
        if self.speed() != 1.0 {
            return Err("set the playback speed to 1x before measuring".into());
        }
        if send.iter().any(|c| *c >= self.device_channels) || ret.iter().any(|c| *c >= io.inputs) {
            return Err("a path names a channel the device did not open".into());
        }
        if self.loop_calibration_running() || self.external_measure_running() {
            return Err("a measurement is already running".into());
        }
        if !probe.arm(send, ret) {
            return Err("a measurement is already running".into());
        }
        Ok(())
    }

    /// The result of the measurement started by [`Self::start_hardware_probe`] once it is done
    /// (`None` while it runs, and after it has been taken).
    pub fn hardware_probe_result(&self) -> Option<Result<crate::hardware_probe::Measured, crate::hardware_probe::ProbeError>> {
        self.probe.as_ref()?.take_result()
    }

    /// Whether a measurement is running.
    pub fn hardware_probe_running(&self) -> bool {
        self.probe.as_ref().is_some_and(|p| p.armed())
    }

    /// Clicks sent so far and in all, for a running measurement; (0, total) otherwise. Reads
    /// atomics only.
    pub fn hardware_probe_progress(&self) -> (u32, u32) {
        self.probe.as_ref().map_or((0, 0), |p| p.progress())
    }

    /// Stop a measurement in progress.
    pub fn cancel_hardware_probe(&self) {
        if let Some(p) = &self.probe {
            p.cancel();
        }
    }
    pub fn service(&self) -> Result<ServiceReport, PlayerError> {
        let mut owner = self.owner()?;
        if self.fault.failed.load(Ordering::Acquire) || self.fault.gone.load(Ordering::Acquire) {
            owner.fault();
        }
        let report = owner.service();
        {
            let mut midi = self.midi.try_borrow_mut().map_err(|_| PlayerError::Busy)?;
            let status = midi.as_mut().map(|midi| {
                midi.service(&mut owner, self.epoch, self.position());
                midi.output_status()
            });
            drop(midi);
            self.follow_external_ports(&mut owner, status.as_ref());
        }
        Ok(report)
    }

    /// An External Instrument whose MIDI port is missing (unplugged), will not open (held by
    /// another program), or cannot be reached because MIDI itself is unavailable (`status` None)
    /// plays silent with no latency, so delay compensation does not wait for a synth that cannot
    /// play (ADR 0020 decision 6). When the set of such tracks changes, the plan is prepared again.
    fn follow_external_ports(&self, owner: &mut Owner, status: Option<&super::midi_out::OutputStatus>) {
        let session = Arc::clone(owner.requested_session());
        let Ok(mut held) = self.external_off.try_borrow_mut() else { return };
        if held.is_empty() && !session.tracks.iter().any(|t| t.external_instrument().is_some()) {
            return;
        }
        let off = external_unavailable(&session, status);
        if off != *held && owner.set_external_unavailable(Arc::from(off.clone())).is_ok() {
            *held = off;
        }
    }
    pub fn set_speed(&self, speed: f32) {
        let value = if speed.is_finite() { (speed.clamp(0.1, 4.0) * 1000.0) as u32 } else { 1000 };
        self.shared.speed.store(value, Ordering::Relaxed);
    }
    pub fn speed(&self) -> f32 {
        self.shared.speed.load(Ordering::Relaxed) as f32 / 1000.0
    }
    /// Clock follow (slice 3): the cycle Play would loop now (`wanted_loop`), handed
    /// over every frame; while following, the callback starts at its start and loops it (ADR 0043
    /// follow amendment 5.6). Plain atomic stores, only on a change.
    pub fn set_follow_cycle(&self, cycle: Option<transit_time::Range>) {
        self.shared.follow_cycle.set(cycle);
    }
    /// Clock follow: the host follows a source under Transport and Clock, present or
    /// missing (its master owns transport). One atomic store.
    pub fn set_master_owns_transport(&self, owned: bool) {
        self.shared.follow_cycle.set_owned(owned);
    }
    /// Clock follow: whether the host follows a clock (Transport and Clock in force). While it
    /// does not, the callback follows nothing, whatever the ingress worker still publishes about
    /// the source followed before: the worker takes the end of following on its own schedule, and
    /// a transport command submitted meanwhile must be transit's own. Called every frame and
    /// before a transport command is submitted. One atomic store.
    pub fn set_follows_clock(&self, follows: bool) {
        self.shared.follow_cycle.set_released(!follows);
    }
    /// Clock follow (#928): the host is about to replace its session, and the new one begins at `at`.
    /// Called before the Stop that ends the old one: when that Stop is applied the callback knows
    /// that the place following stopped at is not the new session's; and again before each retry of a
    /// Stop that was refused. Never later: once the Stop is applied a master's Continue may already
    /// play the new session, and a call then would end that session's own place. Two atomic stores.
    pub fn begin_followed_session(&self, at: Samples) {
        self.shared.follow_cycle.begin_session(at);
    }
    /// Clock follow (#928): where the host's session stands, handed over every frame. A master's
    /// Continue resumes there in a session that replaced another one, until following has played in
    /// it. One atomic store.
    pub fn set_followed_session_position(&self, at: Samples) {
        self.shared.follow_cycle.set_resume(at);
    }
    /// Clock follow (slice 4): a local Play while following a running master. The
    /// callback joins it on its grid at the first block boundary after the request (ADR 0043
    /// follow amendment 5.8); with no running master the request is dropped there (the host shows
    /// the wait). One atomic increment.
    pub fn request_follow_join(&self) {
        self.shared.follow_cycle.request_join();
    }
    /// Clock follow (S7): the FOLLOWED session sample at which the record-off that
    /// ended the pass `ticket` was applied, when that pass latched at a followed position and
    /// following played then (the MIDI's end of a punch-out while following; the audio's is the
    /// receipt's frame). `None` otherwise. Read with that record-off's receipt.
    pub fn follow_record_off(&self, ticket: record::start::Ticket) -> Option<Samples> {
        self.shared.follow_cycle.record_off(ticket.sequence())
    }
    /// The click's level in dB, on top of Setup > Click/Countoff. Reaches the audio thread with
    /// one atomic store; no session change, no undo.
    pub fn set_metronome_db(&self, db: f32) {
        let gain = if db.is_finite() { 10f32.powf(db.clamp(-60.0, 12.0) / 20.0) } else { 1.0 };
        self.shared.metro.gain.store(gain.to_bits(), Ordering::Relaxed);
    }
    /// The main bus monitoring set (#366): Mono, Dim, Ref, the monitor levels and the live
    /// integrated loudness. Atomic stores and loads; never a session change or an undo step.
    pub fn monitor(&self) -> &crate::monitor_path::MonitorControls {
        &self.shared.monitor
    }
    /// A record count-in under way: (samples left, whole length) in project samples.
    pub fn count_in(&self) -> Option<(Samples, Samples)> {
        let left = self.shared.metro.count_in_left.load(Ordering::Relaxed);
        (left > 0).then(|| (left, self.shared.metro.count_in_total.load(Ordering::Relaxed)))
    }
    pub fn position(&self) -> Samples {
        self.shared.position.load(Ordering::Relaxed)
    }
    /// The position with the fingerprint of the tempo map it is a sample of
    /// ([`transit_time::TempoMap::fingerprint`]; 0 before the first plan that changed the tempos),
    /// read as one pair: a host that edits the tempo converts a position read under an older map
    /// (ADR 0066, the automation stamp). Never waits for the audio thread: while a publication
    /// stays half done (an audio thread suspended or ended between its two stores) this is the
    /// last complete pair read, and before any was read the pair of a fresh runtime.
    pub fn position_and_map(&self) -> (Samples, u64) {
        if let Some(pair) = self.shared.read_position() {
            self.position_read.set(pair);
        }
        self.position_read.get()
    }
    /// The newest heard record (ADR 0072 rule 2.12): the position of the audio leaving Main, with
    /// its plan, heard frame, play state and whether it is approximate. `None` without an open
    /// output stream. Control side, once per step: never blocks the callback. The host reads it
    /// with its plan's map through [`Self::heard_reading`].
    pub fn heard(&self) -> Option<crate::heard::HeardRecord> {
        self.heard.borrow_mut().as_mut().map(|out| out.read().record)
    }
    /// The compensation entries the newest heard record was computed from, each with its output
    /// frames, accumulated bound and unknown flag (ADR 0072 rule 2.2 as built; read by ADR 0073's
    /// take placement): look up the entry containing an output frame with
    /// [`crate::heard::CompensationRing::entry_at`]. Control side; `None` without an open output.
    pub fn heard_ring(&self) -> Option<crate::heard::CompensationRing> {
        self.heard.borrow_mut().as_mut().map(|out| out.read().ring)
    }
    /// The newest heard record and the compensation ring it was computed from, from one read of
    /// the buffer (rule 2.12): calling [`Player::heard`] and [`Player::heard_ring`] apart can pair a
    /// record with a later callback's ring. Control side; `None` without an open output.
    pub fn heard_publication(&self) -> Option<crate::heard::HeardPublication> {
        self.heard.borrow_mut().as_mut().map(|out| *out.read())
    }
    /// Session samples (at `session_rate`) from the recording latch `latch` to the output frame
    /// the transport has consumed to: how far a pass has run, laps included, read from the clock
    /// the audio thread already keeps, so no wrap between two reads is missed (#522). The MIDI
    /// take's offsets are measured the same way ([`MidiTake::timed`]).
    pub fn samples_since(&self, latch: record::start::Point, session_rate: u32) -> Option<Samples> {
        latch_offset(self.shared.output_frame.load(Ordering::Relaxed), latch.output_frame, self.device_rate, session_rate)
    }
    /// Session samples (at `session_rate`) from the recording latch `latch` to the output frame
    /// `frame`, by the conversion [`Player::samples_since`] uses: a record-off's applied frame
    /// ([`ActionResult::RecordingStopped`]) becomes the pass's latch-relative end (ADR 0069
    /// section 1.5).
    pub fn samples_to(&self, latch: record::start::Point, frame: u64, session_rate: u32) -> Option<Samples> {
        latch_offset(frame, latch.output_frame, self.device_rate, session_rate)
    }
    /// The browser's preview player (#211): outside the plan and the session.
    pub fn preview(&self) -> Option<&crate::preview::Preview> {
        self.preview.as_ref()
    }
    /// Playback runs, as of the callback's last word. Seen stopped, so is everything the callback said
    /// before it, where a followed clock ended the recording among it.
    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Acquire)
    }
    pub fn copy_meters(&self, out: &mut MeterSnapshot) -> Result<(), PlayerError> {
        self.owner()?.copy_meters(out);
        Ok(())
    }
    /// The scope taps of the open device's plans; `None` while the player is busy or faulted.
    pub fn scope_hub(&self) -> Option<Arc<transit_mix::ScopeHub>> {
        self.owner().ok().map(|o| o.scope_hub())
    }
    /// Switches the scope tap of an insert (by `Insert.uid`) on or off, with no recompile; false when
    /// the insert has no tap yet.
    pub fn scope_enable(&self, track: TrackId, uid: u64, on: bool) -> bool {
        self.scope_hub().is_some_and(|h| h.set_enabled(track, uid, on))
    }
    /// Copies the last `out.len()` frames of an insert's scope tap into `out` (see
    /// [`transit_mix::ScopeTap::read`]); 0 while there is no tap.
    pub fn scope_frames(&self, track: TrackId, uid: u64, out: &mut [f32]) -> usize {
        self.scope_hub().map_or(0, |h| h.frames(track, uid, out))
    }
    /// The gain reduction in dB an insert last reported to its tap.
    pub fn scope_gain_reduction_db(&self, track: TrackId, uid: u64) -> f32 {
        self.scope_hub().map_or(0.0, |h| h.gain_reduction_db(track, uid))
    }
    pub fn meters(&self) -> Result<MeterSnapshot, PlayerError> {
        let mut out = MeterSnapshot::default();
        self.copy_meters(&mut out)?;
        Ok(out)
    }
    pub fn thread_priority(&self) -> scheduling::WorkerPriority {
        self.stream.as_ref().map_or(scheduling::WorkerPriority::NoWorker, |stream| stream.thread_priority())
    }
    pub fn clock_report(&self) -> Option<device_clock::ClockReport> {
        self.clock.try_borrow_mut().ok()?.as_mut().map(device_clock::MaintainedClock::report)
    }
    /// The host waits for the output to answer a request it made (a Stop), or no longer does: until it
    /// does, the output must deliver blocks, playing or not ([`Self::trouble_at`]).
    pub fn await_blocks(&self, awaited: bool) {
        self.awaited.set(awaited);
    }
    /// Is the output known to deliver at `now` (the host's clock)? Nothing is wrong with it, and a block
    /// came since the host last looked ([`Self::trouble_at`], every frame), or the look that saw its last
    /// one is no longer ago than 100 ms, or four of its blocks when those are longer. An output that may
    /// have died is not known to deliver: nor is one the host did not look at for the 2 s of a stall
    /// ([`Self::unconfirmed_at`]), until the next look sees it go on.
    pub fn delivers_at(&self, now: std::time::Instant) -> bool {
        self.delivery_at(now) == crate::delivered::Delivery::Runs
    }
    /// Nothing is known to be wrong with the output, but the host did not look at it for as long as a
    /// stall takes, and cannot tell whether it still delivers at `now`.
    pub fn unconfirmed_at(&self, now: std::time::Instant) -> bool {
        self.delivery_at(now) == crate::delivered::Delivery::Unconfirmed
    }
    fn delivery_at(&self, now: std::time::Instant) -> crate::delivered::Delivery {
        use crate::delivered::{Delivered, Delivery};
        let fault = &self.fault;
        if [&fault.failed, &fault.gone, &fault.reset, &fault.driver_stalled].iter().any(|wrong| wrong.load(Ordering::Acquire)) {
            return Delivery::Silent;
        }
        if self.silent {
            return Delivery::Runs;
        }
        let (beats, frames) = (fault.beats.load(Ordering::Relaxed), u64::from(self.device_buffer.unwrap_or(0)));
        Delivered::delivery(self.delivered.get(), beats, now, frames, self.device_rate)
    }
    pub fn trouble(&self) -> Option<OutputTrouble> {
        self.trouble_at(std::time::Instant::now())
    }
    /// [`Self::trouble`] with the stall watchdog read at `now` (the host's clock: a test steps it).
    /// The output must deliver blocks while it plays, and while a record start waits for it: in its
    /// count-in, or before it is taken up, the transport is not playing yet, and nothing else would
    /// ever end a recording whose output died there (#846). While the host waits for an answer too
    /// ([`Self::await_blocks`]): a Stop that a dead output never takes would otherwise never end.
    pub fn trouble_at(&self, now: std::time::Instant) -> Option<OutputTrouble> {
        let expected = !self.silent && (self.is_playing() || self.awaited.get() || self.record_start_undecided());
        let beats = self.fault.beats.load(Ordering::Relaxed);
        self.delivered.set(Some(crate::delivered::Delivered::seen(self.delivered.get(), beats, now)));
        let stalled = self.watch.try_borrow_mut().is_ok_and(|mut seen| crate::stalled(&mut seen, beats, expected, now));
        let trouble = self.fault.trouble(stalled);
        if trouble.is_some()
            && let Ok(mut owner) = self.owner()
        {
            owner.fault();
        }
        trouble
    }
    /// Whether the open device must be reopened because its driver asked for it, and why. Unlike
    /// [`Self::trouble`] this is not said once: it holds for the life of this Player, which the
    /// app replaces to reopen the device ([`crate::reopen`]). `None` for a silent runtime and for
    /// any other trouble (a bug, a lost device).
    pub fn reopen_cause(&self) -> Option<crate::reopen::ReopenCause> {
        let fault = &self.fault;
        if self.silent || fault.failed.load(Ordering::Acquire) {
            return None;
        }
        if fault.reset.load(Ordering::Acquire) {
            Some(crate::reopen::ReopenCause::DriverReset)
        } else {
            fault.driver_stalled.load(Ordering::Acquire).then_some(crate::reopen::ReopenCause::DriverStalled)
        }
    }
    /// Whether the native backend that serves the device has its host thread blocked in a driver
    /// call (an ASIO driver's settings panel is open): a reopen now would be refused, so the app
    /// waits for it. False for cpal and for a silent runtime.
    pub fn host_blocked(&self, config: &AudioConfig) -> bool {
        self.native_factory.as_ref().and_then(|native| native.backend(config.system.as_deref())).is_some_and(|backend| backend.host_blocked())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if let Some(anchor) = &self.state {
            anchor.close();
        }
        drop(self.midi.get_mut().take());
        {
            self.silent_stop.store(true, Ordering::Release);
            if let Some(worker) = &self.silent_worker {
                worker.thread().unpark();
            }
        }
        if let Some(stream) = &self.stream {
            let _ = stream.stop();
        }
        // Admission, not the backend's pause semantics, establishes quiescence.
        if let Some(anchor) = &self.state {
            anchor.quiesce();
        }
        // Retain the anchor through ordinary stream/worker teardown. A backend
        // may retain its callback even after a failed build, so endpoint loss is
        // not a prerequisite for reclaiming Audio on Main after quiescence.
        let input = std::mem::replace(self.input.get_mut(), HeldInput::No);
        drop(input);
        drop(self.stream.take());
        if let Some(worker) = self.silent_worker.take() {
            let _ = worker.join();
        }
        // Retained endpoints can only produce silence. Their eventual teardown
        // may free the empty handoff allocation, outside timed rendering; it
        // cannot destroy Audio, plug-ins or retained panic payloads.
        let mut audio = self.state.take().map(Anchor::take);
        // The live controller table goes with the MIDI inputs a replacement carries (#760).
        if let (Some(slot), Some(audio)) = (self.carried_table.get_mut().take(), audio.as_mut())
            && let (Some(table), Ok(mut held)) = (audio.take_live_controllers(), slot.lock())
        {
            *held = Some(Box::new(table));
        }
        if let (Some(owner), Some(audio)) = (self.owner.get_mut().take(), audio) {
            owner.retire(audio.into_ports());
        }
    }
}

fn render_held(
    access: &mut AudioAccess<Audio>,
    fault: &Fault,
    shared: &Shared,
    out: &mut [f32],
    channels: usize,
    plans: &mut plan_bridge::CallbackBudget,
    actions: &mut action_lane::Budget,
) -> bool {
    let Some(mut audio) = access.enter() else {
        fault.telemetry.unavailable_silence_frames.fetch_add((out.len() / channels.max(1)) as u64, Ordering::Relaxed);
        out.fill(0.0);
        return false;
    };
    if fault.failed.load(Ordering::Acquire) || fault.gone.load(Ordering::Acquire) {
        audio.fault();
    }
    if audio.fill(out, channels, plans, actions).is_err() {
        fault.failed.store(true, Ordering::Release);
    }
    if fault.failed.load(Ordering::Acquire) || fault.gone.load(Ordering::Acquire) {
        shared.playing.store(false, Ordering::Release);
        fault.telemetry.fault_silence_frames.fetch_add((out.len() / channels.max(1)) as u64, Ordering::Relaxed);
    }
    true
}

/// The real backend and silent worker share this preallocated render adapter.
/// Its sole endpoint borrows Audio; the Player's anchor remains its final owner.
struct DeviceOutput {
    access: AudioAccess<Audio>,
    channels: usize,
    timing: telemetry::Accumulator,
    shared: Arc<Shared>,
    fault: Arc<Fault>,
    /// The loopback calibration probe: its click goes on top of the block, by sample position.
    loop_probe: Option<Arc<crate::loop_probe::LoopProbe>>,
    /// Typed device buffers in tests convert through the scratch of the adapter; real streams
    /// convert inside their adapter.
    #[cfg(test)]
    convert: crate::OutputCallback,
}

impl DeviceOutput {
    fn new(access: AudioAccess<Audio>, player: &Player, channels: usize) -> Self {
        // Initialise the platform clock (including any frequency cache) before callbacks run.
        let _ = telemetry::Timer::start().elapsed();
        Self {
            access,
            channels: channels.max(1),
            timing: telemetry::Accumulator::default(),
            shared: Arc::clone(&player.shared),
            fault: Arc::clone(&player.fault),
            loop_probe: player.loop_probe.clone(),
            #[cfg(test)]
            convert: crate::OutputCallback::new(channels),
        }
    }

    /// One device callback: the callback scope is shared by every conversion chunk of the
    /// block; it must never be reconstructed inside a chunk.
    fn render(&mut self, block: &mut ab::RenderBlock<'_>) {
        let mut plans = plan_bridge::callback_scope();
        let mut actions = action_lane::callback_scope();
        let (access, fault, shared, channels) = (&mut self.access, &*self.fault, &*self.shared, self.channels);
        let (probe, position, frames) = (self.loop_probe.as_deref(), block.device_position, block.frames);
        plans.set_output_delay(block.stamp);
        let mut offset = 0u64;
        block.render(&mut |buffer| {
            // The live input's anchor pairs the callback's last frame, not a chunk's (#709).
            let chunk = (buffer.len() / channels) as u64;
            plans.set_rest(usize::try_from((frames as u64).saturating_sub(offset + chunk)).unwrap_or(0));
            render_held(access, fault, shared, buffer, channels, &mut plans, &mut actions);
            fault.telemetry.marker().enter(telemetry::Phase::DeviceIo, None);
            if let Some(probe) = probe {
                probe.play(buffer, channels, position.map(|p| p + offset));
            }
            offset += (buffer.len() / channels) as u64;
        });
    }

    /// The same callback scope over `f32` samples with no device conversion (the silent clock).
    fn fill_f32(&mut self, data: &mut [f32]) {
        let mut plans = plan_bridge::callback_scope();
        let mut actions = action_lane::callback_scope();
        for buffer in data.chunks_mut(ab::SCRATCH_FRAMES * self.channels) {
            render_held(&mut self.access, &self.fault, &self.shared, buffer, self.channels, &mut plans, &mut actions);
        }
    }

    /// A typed device buffer through the conversion of the adapter.
    #[cfg(test)]
    fn fill<T: crate::backend::cpal::Sample>(&mut self, data: &mut [T]) {
        let mut plans = plan_bridge::callback_scope();
        let mut actions = action_lane::callback_scope();
        let (access, fault, shared, channels) = (&mut self.access, &*self.fault, &*self.shared, self.channels);
        self.convert.convert(data, &mut |buffer| {
            render_held(access, fault, shared, buffer, channels, &mut plans, &mut actions);
        });
    }
}

/// The render and error callbacks the backend runs on its audio thread.
fn render_callbacks(
    player: &Player,
    access: AudioAccess<Audio>,
    mut clock: device_clock::CallbackClock,
    channels: usize,
    rate: u32,
) -> (ab::RenderCallback, ab::ErrorCallback) {
    let mut output = DeviceOutput::new(access, player, channels);
    let fault = Arc::clone(&player.fault);
    let error = error_callback(Arc::clone(&player.fault), Arc::clone(&player.shared), player.failure_signal.clone());
    let render = move |block: &mut ab::RenderBlock<'_>| {
        crate::mark_audio_thread();
        telemetry::callback_entered(block.frames, rate);
        let started = telemetry::Timer::start();
        fault.telemetry.marker().begin();
        let creating_before = transit_mix::creating_instance();
        let frames = block.frames;
        clock.observer.record(frames, block.stamp);
        fault.beats.fetch_add(1, Ordering::Relaxed);
        output.render(block);
        let creating = creating_before || transit_mix::creating_instance();
        fault.telemetry.marker().end();
        let editor_open = output.shared.editors_open.load(Ordering::Relaxed);
        output.timing.record_overlap(&fault.telemetry, frames, rate, started.elapsed(), creating, editor_open);
    };
    (Box::new(render), Box::new(error))
}

/// Virtual fallback pacing, not a physical device clock. Keep sub-frame time
/// and bounded-work backlog rather than rounding/dropping them on every wake.
#[derive(Default)]
struct SilentPacer {
    scaled_nanoseconds: u128,
}
impl SilentPacer {
    fn advance(&mut self, elapsed: std::time::Duration, rate: u32, limit: usize) -> Option<usize> {
        let added = elapsed.as_nanos().checked_mul(u128::from(rate))?;
        let total = self.scaled_nanoseconds.checked_add(added)?;
        let frames = (total / 1_000_000_000).min(limit as u128) as usize;
        self.scaled_nanoseconds = total.checked_sub((frames as u128).checked_mul(1_000_000_000)?)?;
        Some(frames)
    }
}

/// Registered directly with the backend. Device loss must revoke admission even
/// when no further render callback or Main service occurs. No logging/formatting.
fn error_callback(
    fault: Arc<Fault>,
    shared: Arc<Shared>,
    signal: Option<plan_bridge::RuntimeIdentity>,
) -> impl FnMut(ab::StreamError) + Send + 'static {
    move |error| {
        crate::mark_audio_thread();
        // A driver's reset request (ASIO) stops the output like a lost device, but is said as
        // itself: the app reopens the device ([`crate::reopen`], `Player::reopen_cause`). So does
        // a driver the backend's watchdog found had stopped calling back.
        let reset = matches!(error, ab::StreamError::ResetRequested);
        let stalled = matches!(error, ab::StreamError::Stalled);
        if reset {
            fault.reset.store(true, Ordering::Release);
        }
        if stalled {
            fault.driver_stalled.store(true, Ordering::Release);
        }
        let gone = reset || stalled || matches!(error, ab::StreamError::DeviceNotAvailable);
        if gone {
            device_gone(&fault, &shared, signal.as_ref());
        }
        fault.telemetry.error(matches!(error, ab::StreamError::DeviceNotAvailable));
    }
}

/// The device stopped delivering: the plan is told, the output goes silent and the transport
/// stops. No logging or formatting (the error callback runs it on the backend's thread).
fn device_gone(fault: &Fault, shared: &Shared, signal: Option<&plan_bridge::RuntimeIdentity>) {
    if let Some(signal) = signal {
        signal.fault();
    }
    fault.gone.store(true, Ordering::Release);
    shared.playing.store(false, Ordering::Release);
}

impl Player {
    /// A started device that latched a rebuild ([`ab::Stream::needs_rebuild`]: native JACK found
    /// the graph at another rate than the Player was built for, ADR 0021, amendment for #760, rule
    /// 1): the Player is left as a driver's reset request leaves it, Play and Record refused, until
    /// the app's reopen builds a new one at the running rate.
    pub(super) fn latch_rebuild(&self) {
        self.fault.reset.store(true, Ordering::Release);
        device_gone(&self.fault, &self.shared, self.failure_signal.as_ref());
    }
}

mod calibrate;
mod drain;
#[cfg(test)]
mod golden;
#[cfg(feature = "test-hooks")]
pub use drain::TestRefusal;
mod external_measure;
mod fault_api;
mod heard_api;
mod input_api;
mod links_api;
mod low_latency;
mod midi_api;
mod midi_handoff_api;
pub use midi_handoff_api::MidiInputs;
mod input_source;
mod midi_map_api;
#[cfg(test)]
mod midi_map_tests;
mod null_open;
mod plugin_api;
mod plugin_state_api;
mod realtime_render;
mod recording_api;
mod restarts_api;
#[cfg(any(test, feature = "test-hooks"))]
pub use restarts_api::KeptForTest;
pub use restarts_api::{KeptEvent, KeptNews, RecordingOver};
mod system_audio;
mod telemetry_api;
mod transport_api;

/// The External Instrument tracks of `session` that cannot play: their MIDI port is Missing or
/// Failed, or MIDI is unavailable (`status` None). A port the output thread has not looked at yet
/// counts as present.
fn external_unavailable(session: &Session, status: Option<&super::midi_out::OutputStatus>) -> Vec<TrackId> {
    use super::midi_out::DestinationState;
    session
        .tracks
        .iter()
        .filter(|t| t.external_instrument().is_some())
        .filter(|t| status.is_none_or(|status| matches!(status.track(t.id), Some(DestinationState::Missing | DestinationState::Failed(_)))))
        .map(|t| t.id)
        .collect()
}

#[cfg(test)]
mod external_measure_tests;
#[cfg(test)]
mod external_tests;
#[cfg(test)]
mod input_source_tests;
#[cfg(test)]
mod monitor_armed_tests;
#[cfg(test)]
mod realtime_render_tests;
#[cfg(test)]
mod system_audio_tests;
#[cfg(test)]
mod tests;

mod open;
