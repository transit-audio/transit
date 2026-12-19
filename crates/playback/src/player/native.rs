//! Native MIDI device ownership. Enumeration/open/close run off Main; the
//! independent ingress worker handles timestamped input even while UI is busy.
use super::monitor::{self, Dir, MonitorEvent};
use super::{ActionResult, RuntimeControl, ingress, midi_out, sources};
use crate::{device_clock::HostOrigin, player::audio::Command};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::time::{Duration, Instant};
use transit_midi_io::{Direction, InputBoundary, InputConfig, InputConsumer, InputHandle, MidiIo, PortInfo, PortKey};
use transit_mix::{EngineEpoch, INSTRUMENT_SLOT, SlotGen};
use transit_model::{MidiInput, MidiOutPort, MidiPort};

type Owner = RuntimeControl<Command, ActionResult>;
const POLL: Duration = Duration::from_millis(100);
/// The ingress lookahead every native MIDI input route gives its events, in output-device frames.
pub(crate) const LOOKAHEAD: u32 = 128;
#[cfg(feature = "clock-follow-rig")]
mod follow_log;
mod handoff;
mod transport;
pub use transport::ButtonEvent;
pub use transport::{GuardPending, GuardSource, GuardUpdate, GuardView};

#[derive(Default, Clone, Debug)]
pub struct Status {
    pub inputs: Vec<PortInfo>,
    pub open_inputs: usize,
    /// The input ports open now (the diagnostics report lists them, #127).
    pub open_input_ports: Vec<PortKey>,
    pub routes: usize,
    pub counts: ingress::Counters,
    pub error: Option<String>,
    pub timing_quality: Option<crate::device_clock::Quality>,
    /// The bound of a `Measured` map: the calibration's uncertainty in nanoseconds.
    pub timing_uncertainty_ns: Option<u64>,
    /// The output device clock has settled ([`crate::device_clock::ClockReport::settled`]): one
    /// steady answer while single fits come and go. What the External Instrument's Measure gates on.
    pub timing_settled: bool,
    /// External MIDI destinations (#61): output ports, per-track state, counters.
    pub output: midi_out::OutputStatus,
    /// Input ports muted by the feedback storm detector (#99), until the user re-enables them.
    pub muted_inputs: Vec<MutedInput>,
    /// Tracks with an external destination whose MIDI input takes a port of the destination's own
    /// device ([`transit_model::same_midi_device`], #99), and whether the track allows the echo
    /// there. Not allowed: the echo to that port is off, to prevent a feedback loop.
    pub self_echo: Vec<(transit_model::TrackId, bool)>,
    /// The MIDI backend this side opened (`None` until enabled): ports of another backend are not
    /// connected (ADR 0043 amendment 2026-12-07 (2), item 3, rule 2).
    pub backend: Option<transit_midi_io::BackendId>,
}

/// An input port muted by the feedback storm detector (#99). It admits no route (no echo, no
/// instrument, no recording) until [`MutedInput::reenable`].
#[derive(Clone, Debug)]
pub struct MutedInput {
    pub key: PortKey,
    /// The port as the UI lists it.
    pub name: String,
    /// Tracks whose MIDI input takes this port.
    pub tracks: Vec<transit_model::TrackId>,
    reenable: Arc<AtomicBool>,
}

impl MutedInput {
    /// The UI's re-enable: the next `Player::service` routes the port again, with a fresh count.
    pub fn reenable(&self) {
        self.reenable.store(true, Ordering::Release);
    }
}

/// What the UI says about a port the detector muted.
#[must_use]
pub fn storm_text(name: &str) -> String {
    format!("{name} muted: feedback storm detected (recording from it stops too); click to re-enable")
}

impl Status {
    /// How MIDI events are timed, as the UI says it: a loopback-calibrated device clock with its bound,
    /// an estimated one, or the callback's scheduling.
    pub fn timing_label(&self) -> String {
        use crate::device_clock::Quality;
        match (self.timing_quality, self.timing_uncertainty_ns) {
            (Some(Quality::Measured), Some(ns)) => format!("calibrated (\u{b1}{:.1} ms)", ns as f64 / 1e6),
            (Some(Quality::Measured), None) => "calibrated".to_string(),
            (Some(Quality::BackendEstimate), _) => "estimated device clock".to_string(),
            _ => "approximate (callback scheduling)".to_string(),
        }
    }
}

enum Request {
    Open { id: u64, key: PortKey },
    Close(u64),
}
enum Reply {
    Ports(Vec<PortInfo>),
    Opened { id: u64, consumer: InputConsumer, boundary: InputBoundary },
    Failed { id: u64, error: String },
    Error(String),
    Gone(u64),
}

struct IoThread {
    send: SyncSender<Request>,
    receive: Receiver<Reply>,
    stop: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
    /// Tests: the device thread takes no request (its queue fills), as one stuck in a driver would.
    #[cfg(test)]
    stall: Arc<AtomicBool>,
    /// Tests: set by a pass of the device thread that took no request because of `stall` (any
    /// reply it held was offered first in that pass).
    #[cfg(test)]
    held: Arc<AtomicBool>,
}

impl IoThread {
    fn start(io: MidiIo, origin: HostOrigin) -> std::io::Result<Self> {
        let (send, requests) = mpsc::sync_channel(sources::PORTS);
        let (replies, receive) = mpsc::sync_channel(sources::PORTS);
        let stop = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let (end, done) = (Arc::clone(&stop), Arc::clone(&finished));
        #[cfg(test)]
        let stall = Arc::new(AtomicBool::new(false));
        #[cfg(test)]
        let stalled = Arc::clone(&stall);
        #[cfg(test)]
        let held = Arc::new(AtomicBool::new(false));
        #[cfg(test)]
        let holding = Arc::clone(&held);
        let thread = std::thread::Builder::new().name("transit-midi-devices".into()).spawn(move || {
            struct Finished(Arc<AtomicBool>);
            impl Drop for Finished {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::Release);
                }
            }
            let _finished = Finished(done);
            let mut watcher = None;
            let mut handles: Vec<(u64, InputHandle)> = Vec::with_capacity(sources::PORTS);
            let mut pending = None;
            let mut last_poll = None;
            while !end.load(Ordering::Acquire) {
                if last_poll.is_none_or(|last: Instant| last.elapsed() >= POLL) {
                    last_poll = Some(Instant::now());
                    if watcher.is_none() {
                        match io.watcher() {
                            Ok(value) => watcher = Some(value),
                            Err(error) => {
                                let _ = replies.try_send(Reply::Error(error.to_string()));
                            }
                        }
                    }
                    if let Some(watcher) = &mut watcher {
                        match watcher.poll() {
                            Ok(_) => {
                                let inputs = watcher.ports().filter(|port| port.direction == Direction::Input).cloned().collect();
                                let _ = replies.try_send(Reply::Ports(inputs));
                            }
                            Err(error) => {
                                let _ = replies.try_send(Reply::Error(error.to_string()));
                            }
                        }
                    }
                    for (id, handle) in &handles {
                        if handle.is_disconnected() || handle.counters().dropped_releases != 0 || handle.boundary().is_exhausted() {
                            let _ = replies.try_send(Reply::Gone(*id));
                        }
                    }
                }
                // Keep an open result until Main receives it. A full UI queue
                // must not orphan a device or stop independent unplug detection.
                if let Some(reply) = pending.take() {
                    match replies.try_send(reply) {
                        Ok(()) => {}
                        Err(TrySendError::Full(reply)) => pending = Some(reply),
                        Err(TrySendError::Disconnected(_)) => break,
                    }
                }
                #[cfg(test)]
                let take = !stalled.load(Ordering::Acquire);
                #[cfg(test)]
                holding.store(!take, Ordering::Release);
                #[cfg(not(test))]
                let take = true;
                if pending.is_none() && take {
                    match requests.try_recv() {
                        Ok(Request::Open { id, key }) => {
                            pending = Some(if handles.len() >= sources::PORTS {
                                Reply::Failed { id, error: "MIDI device capacity exhausted".into() }
                            } else {
                                match io.open_input(&key, InputConfig { host_origin: origin.instant(), ..InputConfig::default() }) {
                                    Ok((handle, consumer)) => {
                                        let boundary = handle.boundary();
                                        handles.push((id, handle));
                                        Reply::Opened { id, consumer, boundary }
                                    }
                                    Err(error) => Reply::Failed { id, error: error.to_string() },
                                }
                            });
                        }
                        Ok(Request::Close(id)) => handles.retain(|(open, _)| *open != id),
                        Err(mpsc::TryRecvError::Disconnected) => break,
                        Err(mpsc::TryRecvError::Empty) => {}
                    }
                }
                std::thread::park_timeout(Duration::from_millis(2));
            }
            // Every native device destructor runs here, including failed opens,
            // unplug and application shutdown. No Main/audio join is required.
            drop(handles);
        })?;
        Ok(Self {
            send,
            receive,
            stop,
            finished,
            thread,
            #[cfg(test)]
            stall,
            #[cfg(test)]
            held,
        })
    }

    fn request(&self, request: Request) -> Result<(), &'static str> {
        self.send.try_send(request).map_err(|_| "MIDI device request queue unavailable")?;
        self.thread.thread().unpark();
        Ok(())
    }
}

impl Drop for IoThread {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.thread.thread().unpark();
    }
}

struct Binding {
    port: ingress::Port,
    route: ingress::Route,
}
struct Input {
    id: u64,
    key: PortKey,
    attached: Option<(u64, InputBoundary)>,
    routes: Vec<Binding>,
    dirty: bool,
    routes_applied: Option<Arc<AtomicBool>>,
    failed: bool,
    closed: bool,
    lost: bool,
    /// Set by the ingress worker when the port's storm detector trips (#99).
    storm: Arc<AtomicBool>,
    /// The open was in flight at an audio device handover and is kept (#760).
    carried: bool,
    /// A button cutoff was taken while the open was in flight (its reply not yet consumed): the
    /// reply takes the cutoff when it attaches the input ([`Native::cancel_buttons`]).
    cut_on_attach: bool,
}

/// A port the storm detector muted (#99). Kept by key, so closing and reopening the port (an
/// unplug, the monitor turned off) does not unmute it.
struct Muted {
    key: PortKey,
    tracks: Vec<transit_model::TrackId>,
    reenable: Arc<AtomicBool>,
}

pub(super) struct Native {
    buttons: transport::Buttons,
    worker: ingress::Worker,
    /// The MIDI output thread (#61) and, until the audio side takes it, its playback producer.
    out: midi_out::Out,
    playback: Option<midi_out::Producer>,
    io: Option<IoThread>,
    inputs: Vec<Input>,
    retired: Vec<sources::Revocation>,
    next_id: u64,
    status: Status,
    origin: HostOrigin,
    /// The MIDI Monitor's control side (#91).
    monitor: monitor::Hub,
    /// Input ports muted by the storm detector (#99).
    muted: Vec<Muted>,
    /// The MIDI Learn mappings Main wants matched (ADR 0028).
    wanted: super::midi_map::Wanted,
    /// What ties the worker to this Player's runtime, until it has all gone through at a service:
    /// a replacement Player hands it to the worker of the Native it adopts instead (#760).
    unbound: Option<handoff::Bind>,
    /// Audio device handovers so far (#760): the token of the latest.
    handovers: u64,
    /// Each input's cutoff at a replacement's boundary, for the routes that service registers.
    floor: Vec<(u64, u64)>,
    /// The hosted transport sender's guard request last acknowledged, as (output worker instance,
    /// request revision) ([`Native::settle_sync_guard`]): a revision means nothing without the
    /// worker that numbered it, and a #760 adoption brings a fresh worker numbering from zero.
    sync_guard: Option<(u64, u64)>,
    /// The guard transition as control follows it (ADR 0043 amendment 2026-12-07 (2), item 3,
    /// rule 2): revisions read, the configuration in force and the affected inputs.
    guard_view: transport::GuardTransition,
    /// Closes the device thread's full queue refused at a handover, sent again before any open.
    closing: Vec<u64>,
    /// The followed source last handed to the ingress worker for clock follow (slice 1).
    follow_sent: Option<ingress::FollowConfig>,
    /// Clock follow (rig builds): the rig's log of the followed source and the callback.
    #[cfg(feature = "clock-follow-rig")]
    follow_log: follow_log::FollowLog,
}

impl Native {
    pub(super) fn new(lane: crate::action_lane::Control<ingress::Packet, ActionResult>, origin: HostOrigin) -> std::io::Result<Self> {
        Self::new_with_idle(lane, origin, ingress::IDLE)
    }

    pub(super) fn new_with_idle(
        lane: crate::action_lane::Control<ingress::Packet, ActionResult>,
        origin: HostOrigin,
        idle: Duration,
    ) -> std::io::Result<Self> {
        let worker = ingress::Worker::start_unbound(idle)?;
        let (mut out, playback, echo) = midi_out::Out::new();
        let (monitor, tap_in, tap_out) = monitor::Hub::new();
        out.set_monitor(tap_out);
        Ok(Self {
            buttons: transport::Buttons::default(),
            worker,
            out,
            playback: Some(playback),
            io: None,
            inputs: Vec::with_capacity(sources::PORTS),
            retired: Vec::with_capacity(sources::PORTS),
            next_id: 0,
            status: Status::default(),
            origin,
            monitor,
            muted: Vec::new(),
            wanted: super::midi_map::Wanted::new(),
            unbound: Some(handoff::Bind::new(lane, echo, tap_in)),
            handovers: 0,
            floor: Vec::new(),
            closing: Vec::new(),
            sync_guard: None,
            guard_view: transport::GuardTransition::default(),
            follow_sent: None,
            #[cfg(feature = "clock-follow-rig")]
            follow_log: follow_log::FollowLog::default(),
        })
    }

    /// The hosted transport sender follows this runtime's sender lane, scheduling with the tempo
    /// maps of the runtime's issued plans from `book` (ADR 0043 section 5).
    pub(super) fn bind_sync(&mut self, lane: super::applied::Consumer, book: Arc<crate::plan_bridge::MapBook>) {
        self.out.sync_bind(lane, book);
    }

    /// Clock follow (rig builds): the followed source publishes to `slot`, this runtime's callback
    /// slot (one per Player: no other Player's callback reads it). A follower already handed to
    /// the worker is handed over again, so it publishes there too.
    #[cfg(feature = "clock-follow-rig")]
    pub(super) fn bind_follow_slot(&mut self, slot: Option<Arc<crate::player::audio::follow::FollowSlot>>) {
        self.worker.set_follow_slot(slot);
        self.follow_sent = None;
    }

    /// The sync outputs and their switches (none absent: [`Self::configure_sync_absent`]).
    #[cfg(test)]
    pub(super) fn configure_sync(&mut self, outputs: Vec<midi_out::sync_host::SyncOutput>) {
        self.configure_sync_absent(outputs, Vec::new());
    }

    /// The sync outputs and their switches, and the configured sending outputs whose device is not
    /// connected.
    pub(super) fn configure_sync_absent(&mut self, outputs: Vec<midi_out::sync_host::SyncOutput>, absent: Vec<MidiOutPort>) {
        self.out.sync_outputs_absent(outputs, absent);
    }

    /// An explicit Resync of a sync output for the fault identity (`worker`, `count`); `None`
    /// without a running output worker.
    pub(super) fn resync(&mut self, port: MidiOutPort, worker: u64, count: u64) -> Option<midi_out::sync_host::ResyncAdmission> {
        self.out.sync_running().then(|| self.out.sync_resync(port, worker, count))
    }

    /// A real-time render's admission fences Resync: the requests still in the mailbox are canceled.
    pub(super) fn cancel_resyncs(&mut self) -> usize {
        self.out.sync_cancel_resyncs()
    }

    /// Tests: the ingress worker refuses (or accepts again) every guard-and-cutoff update.
    #[cfg(feature = "test-hooks")]
    pub(super) fn refuse_guard_for_test(&self, refuse: bool) {
        self.worker.refuse_buttons(refuse);
    }

    /// Tests: the ingress worker's next pass stops before its transport scan (`true`) until
    /// released (`false`); whether it is stopped there now.
    #[cfg(feature = "test-hooks")]
    pub(super) fn hold_ingress_scan_for_test(&self, hold: bool) {
        self.worker.hold_scan(hold);
    }
    #[cfg(feature = "test-hooks")]
    pub(super) fn ingress_scan_held_for_test(&self) -> bool {
        self.worker.scan_held()
    }
    /// Tests: the ingress worker's completed passes; a wake for its next one.
    #[cfg(feature = "test-hooks")]
    pub(super) fn ingress_passes_for_test(&self) -> u64 {
        self.worker.passes()
    }
    #[cfg(feature = "test-hooks")]
    pub(super) fn wake_ingress_for_test(&self) {
        self.worker.wake();
    }
    /// Tests: the output worker is held at the top of its loop (`true`) until let go; whether it
    /// is held there now.
    #[cfg(feature = "test-hooks")]
    pub(super) fn hold_output_for_test(&self, hold: bool) {
        self.out.stall(hold);
    }
    #[cfg(feature = "test-hooks")]
    pub(super) fn output_held_for_test(&self) -> bool {
        self.out.stalled()
    }

    /// The current output worker's instance.
    pub(super) fn sync_instance(&self) -> u64 {
        self.out.sync_instance()
    }

    /// The output worker runs.
    pub(super) fn sync_running(&self) -> bool {
        self.out.sync_running()
    }

    /// The host's newest stopped position, for stopped SPP.
    pub(super) fn sync_stopped(&mut self, locate: midi_out::sync::StoppedLocate) {
        self.out.sync_stopped(locate);
    }

    /// The host's idle tempo, for idle clock.
    pub(super) fn sync_idle_tempo(&mut self, bpm: f64) {
        self.out.sync_idle_tempo(bpm);
    }

    /// The wire rate of each named output port (the rest DIN), for the controller chase's
    /// restoration estimate; an unchanged list is not sent again.
    pub(super) fn wire_rates(&mut self, rates: Vec<(MidiOutPort, midi_out::WireRate)>) {
        self.out.wire_rates(rates);
    }

    pub(super) fn sync_stopped_taken(&self, reset_generation: u64, revision: u64) -> bool {
        self.out.sync_stopped_taken(reset_generation, revision)
    }

    /// The host's reset fence, for stopped SPP.
    pub(super) fn sync_fence(&self, reset_generation: u64) {
        self.out.sync_fence(reset_generation);
    }

    #[cfg(feature = "test-hooks")]
    pub(super) fn sync_fence_now(&self) -> u64 {
        self.out.sync_fence_now()
    }

    pub(super) fn sync_status(&self) -> midi_out::sync_host::SyncStatus {
        self.out.sync_status()
    }

    pub(super) fn enable(&mut self, io: MidiIo) {
        self.status.backend = Some(io.backend());
        if let Err(error) = self.out.start(io.clone(), self.origin) {
            self.status.error = Some(error.to_string());
        }
        match IoThread::start(io, self.origin) {
            Ok(thread) => self.io = Some(thread),
            Err(error) => self.status.error = Some(error.to_string()),
        }
    }

    /// The playback producer for the audio side, once.
    pub(super) fn take_playback(&mut self) -> Option<midi_out::Producer> {
        self.playback.take()
    }

    /// All notes off on every external destination now (Stop, the panic button).
    pub(super) fn panic_outputs(&self) {
        self.out.panic();
    }

    /// Release what `track` holds on its MIDI destination, through the output thread.
    pub(super) fn release_track(&self, track: transit_model::TrackId) {
        self.out.release_track(track);
    }

    /// The routes live input reaches `tracks` through, as the controller snapshot gives its
    /// entries to tracks (ADR 0069 section 4.3, S1): each attached input's stream identity and the
    /// channels the route admits.
    pub(super) fn snapshot_routes(&self, tracks: &[transit_model::TrackId]) -> Vec<crate::live_controllers::Route> {
        let mut out = Vec::new();
        for input in &self.inputs {
            let Some((stream, _)) = &input.attached else { continue };
            for binding in input.routes.iter().filter(|binding| tracks.contains(&binding.route.target.0)) {
                out.push(crate::live_controllers::Route { track: binding.route.target.0, stream: *stream, channels: binding.route.channels });
            }
        }
        out
    }

    pub(super) fn take_notes(&self) -> Vec<super::PlayedNote> {
        self.worker.take_notes()
    }

    /// Turns the MIDI Monitor taps on or off and sets whether Clock pulses show as events (#91).
    /// While on, every present input port is opened (with no routes) so the monitor sees
    /// controllers no track listens to.
    pub(super) fn set_monitor(&self, enabled: bool, show_clock: bool) {
        self.monitor.set_enabled(enabled);
        self.monitor.set_show_clock(show_clock);
    }

    /// Replaces the mappings the ingress worker matches (ADR 0028). Ports they name are opened
    /// like routed ones; an equal list changes nothing.
    pub(super) fn set_mappings(&mut self, specs: Vec<super::midi_map::MapSpec>) {
        self.wanted.set(specs);
    }

    pub(super) fn map_epoch(&self) -> u32 {
        self.wanted.epoch()
    }

    pub(super) fn map_heard(&self) -> Vec<super::midi_map::Heard> {
        self.wanted.heard()
    }

    pub(super) fn map_ports_open(&self) -> Option<Vec<bool>> {
        self.wanted.ports_open()
    }

    /// MIDI Learn: while armed every present input port is opened and the worker forwards the
    /// next CC or note-on once.
    pub(super) fn set_learn(&mut self, armed: bool) {
        self.wanted.learning = armed;
        self.worker.arm_learn(armed);
    }

    /// Main's view of each mapped control's value and how many events it has applied, in the
    /// order of the mappings.
    pub(super) fn sync_map_values(&self, values: &[(f32, u32)]) {
        self.wanted.set_values(values);
    }

    /// The MIDI Learn events since the last call, with the candidate's port named.
    pub(super) fn take_map_events(&self) -> Vec<super::MapMsg> {
        use super::midi_map::MapEvent;
        if self.before_boundary() {
            // Published from what arrived while no runtime was open (#760): no effect.
            drop(self.worker.take_map_events());
            drop(self.wanted.take_moves());
            return Vec::new();
        }
        let epoch = self.wanted.epoch();
        let moves = self.wanted.take_moves().into_iter().map(|(index, value, seq)| super::MapMsg::Move { epoch, index, value, seq });
        moves
            .chain(self.worker.take_map_events().into_iter().filter_map(|event| {
                Some(match event {
                    MapEvent::Press { epoch, index, set } => super::MapMsg::Press { epoch, index, set },
                    MapEvent::Candidate { port, channel, kind, number } => {
                        let input = self.inputs.iter().find(|i| i.attached.as_ref().is_some_and(|(id, _)| *id == port))?;
                        super::MapMsg::Candidate { port: input.key.to_string(), channel, kind, number }
                    }
                })
            }))
            .collect()
    }

    /// Tells this Native from the one a reconnect replaces.
    /// Grows whenever the controller made the worker publish something.
    pub(super) fn map_activity(&self) -> u64 {
        self.wanted.activity().wrapping_add(self.worker.map_pushed())
    }

    pub(super) fn map_generation(&self) -> u32 {
        self.wanted.generation()
    }

    pub(super) fn learn_armed(&self) -> bool {
        self.worker.learn_armed()
    }

    pub(super) fn map_dropped(&self) -> u64 {
        self.worker.map_dropped()
    }

    /// The header LED's counter and the port name behind the last message.
    pub(super) fn monitor_activity(&self) -> (monitor::Activity, String) {
        let a = self.monitor.activity();
        let name = self.inputs.iter().find(|i| i.attached.as_ref().is_some_and(|(id, _)| *id as u16 == a.port)).map(|i| i.key.to_string());
        (a, name.unwrap_or_default())
    }

    pub(super) fn monitor_enabled(&self) -> bool {
        self.monitor.enabled()
    }

    /// The monitor's pending events of both directions, and its counters and port list.
    pub(super) fn take_monitor(&self, events: &mut Vec<MonitorEvent>, max: usize) -> monitor::Report {
        self.take_monitor_at(events, max, self.origin.now_ns().unwrap_or(0))
    }

    /// [`Self::take_monitor`] judging Clock and Active Sensing freshness at `now` on this origin's
    /// host clock, so a caller that injected pulse stamps reads at a time consistent with them.
    pub(super) fn take_monitor_at(&self, events: &mut Vec<MonitorEvent>, max: usize, now: u64) -> monitor::Report {
        self.monitor.drain(events, max);
        let (dropped_in, dropped_out) = self.monitor.dropped();
        let mut ports = Vec::new();
        for (i, input) in self.inputs.iter().enumerate() {
            let tracks = input.routes.iter().map(|b| b.route.target.0.0).collect();
            if let Some((id, _)) = &input.attached {
                let (clock, sensing) = self.monitor.input_rate(*id, now);
                let state = if input.lost { monitor::PortState::Missing } else { monitor::PortState::Open };
                ports.push(monitor::PortReport { state, tracks, dir: Dir::In, id: *id as u16, name: input.key.to_string(), clock, sensing });
            } else if input.failed || input.lost {
                let state = if input.lost { monitor::PortState::Missing } else { monitor::PortState::Failed };
                let id = 0xF000 + i as u16;
                ports.push(monitor::PortReport { state, tracks, dir: Dir::In, id, name: input.key.to_string(), clock: None, sensing: false });
            }
        }
        for (i, name) in self.out.port_labels().into_iter().enumerate() {
            let ports_state = monitor::PortState::Open;
            ports.push(monitor::PortReport {
                state: ports_state,
                tracks: Vec::new(),
                dir: Dir::Out,
                id: i as u16,
                name,
                clock: None,
                sensing: false,
            });
        }
        monitor::Report { dropped_in, dropped_out, ports, sysex: self.monitor.take_sysex(), sysex_truncated: self.monitor.sysex_truncated() }
    }

    /// Tests: turns the ingress worker's storm detector off, so a feedback loop can form.
    #[cfg(test)]
    pub(super) fn disable_storm_detector(&self) {
        self.worker.disable_storm_detector();
    }

    pub(super) fn take_midi(&self) -> Vec<super::PlayedMidi> {
        self.worker.take_midi()
    }

    pub(super) fn take_midi_stamped(&self) -> Vec<(super::PlayedMidi, std::time::Instant)> {
        self.worker.take_midi_stamped()
    }

    /// The MIDI output thread's status alone (destinations and ports).
    pub(super) fn output_status(&self) -> midi_out::OutputStatus {
        self.out.status()
    }

    pub(super) fn status(&self) -> Status {
        let mut status = self.status.clone();
        status.counts = self.worker.counters();
        status.output = self.out.status();
        status.open_input_ports = self.inputs.iter().filter(|input| input.attached.is_some()).map(|input| input.key.clone()).collect();
        status.open_inputs = status.open_input_ports.len();
        status.muted_inputs = self
            .muted
            .iter()
            .map(|m| MutedInput { key: m.key.clone(), name: self.port_name(&m.key), tracks: m.tracks.clone(), reenable: Arc::clone(&m.reenable) })
            .collect();
        status.routes = self
            .inputs
            .iter()
            .filter(|input| !input.dirty && input.routes_applied.as_ref().is_some_and(|applied| applied.load(Ordering::Acquire)))
            .map(|input| input.routes.len())
            .sum();
        status
    }

    pub(super) fn cutoff(&self, owner: &mut Owner) -> Result<(), super::PlayerError> {
        for input in &self.inputs {
            // One physical cutoff covers every route of the same backend offer.
            if let Some((_, boundary)) = &input.attached {
                let cutoff = boundary.cutoff();
                for binding in &input.routes {
                    owner.cancel_source_before(binding.port.token(), cutoff)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn service(&mut self, owner: &mut Owner, epoch: EngineEpoch) {
        // The hosted transport sender's guard request (the maps reach it through the book).
        self.settle_sync_guard();
        // Clock follow (rig builds): the rig's log line.
        #[cfg(feature = "clock-follow-rig")]
        if let Some(slot) = self.worker.follow_slot() {
            self.follow_log.service(self.follow_sent.map(|c| (c.input, c.generation)), slot);
        }
        // No route of this runtime before the worker has taken all of it (#760).
        if !self.bind() {
            return;
        }
        self.follow_storms();
        let Some(io) = &self.io else { return };
        if io.finished.load(Ordering::Acquire) || owner.faulted() {
            for input in &self.inputs {
                for binding in &input.routes {
                    binding.port.invalidate();
                }
            }
            self.status.error = Some("MIDI devices stopped; reconnect audio to reopen MIDI".into());
            return;
        }
        // An open the handover let go is closed before a port is opened again (#760).
        self.closing.retain(|id| io.request(Request::Close(*id)).is_err());
        for _ in 0..sources::PORTS {
            match io.receive.try_recv() {
                Ok(Reply::Ports(ports)) => self.status.inputs = ports,
                Ok(Reply::Opened { id, consumer, boundary }) => {
                    if let Some(input) = self.inputs.iter_mut().find(|input| input.id == id) {
                        // An open a handover carried in flight completed while no runtime was open:
                        // nothing it received before now acts (#760). The routes this service
                        // makes take a cutoff drawn later still.
                        let floor = if input.carried { boundary.cutoff() } else { 0 };
                        // A cutoff taken while the open was in flight (a reset, a Stop) covers what
                        // the port offered before now.
                        let cut = if input.carried {
                            floor
                        } else if input.cut_on_attach {
                            boundary.cutoff()
                        } else {
                            0
                        };
                        // The port's switch as control holds it, before the worker sees the port.
                        boundary.set_transport_enabled(self.buttons.enabled(&input.key));
                        match self.worker.attach_input(consumer, Arc::clone(&input.storm), floor) {
                            Ok(id) => {
                                if std::mem::take(&mut input.carried) | std::mem::take(&mut input.cut_on_attach) {
                                    self.buttons.cutoffs.insert(id, cut);
                                }
                                input.attached = Some((id, boundary));
                                input.dirty = true;
                            }
                            Err(error) => {
                                input.failed = true;
                                self.status.error = Some(error.into());
                            }
                        }
                    }
                }
                Ok(Reply::Failed { id, error }) => {
                    if let Some(input) = self.inputs.iter_mut().find(|input| input.id == id) {
                        input.failed = true;
                    }
                    self.status.error = Some(error);
                }
                Ok(Reply::Error(error)) => self.status.error = Some(error),
                Ok(Reply::Gone(id)) => {
                    if let Some(input) = self.inputs.iter_mut().find(|input| input.id == id) {
                        input.lost = true;
                    }
                }
                Err(_) => break,
            }
        }
        self.retired.retain(|request| {
            if owner.source_status(*request) == Ok(sources::State::Revoked) { owner.release_source(*request).is_err() } else { true }
        });
        self.out.configure(midi_out::Destination::of_session(owner.requested_session()));
        Self::follow_session(&mut self.muted, &mut self.status, owner.requested_session());
        let mut echo_revoked = Vec::new();
        let routes: Vec<_> = owner
            .requested_session()
            .tracks
            .iter()
            .filter(|track| (track.kind.is_midi() || track.is_rack()) && !track.inactive && (track.mixer.record_arm || track.mixer.input_monitor))
            .filter_map(|track| {
                let channels = match track.midi_input.channel {
                    None => u16::MAX,
                    Some(channel) if channel < 16 => 1 << channel,
                    Some(_) => return None,
                };
                // An external destination (#61) echoes live input through the output thread and
                // keeps it from the instrument; the route still feeds a MIDI recording, so it
                // needs no instrument binding.
                let external = track.midi_output.is_external() && !track.is_rack();
                // A rack (ADR 0034) has no instrument: the engine fans its input out to the members.
                // A track whose instrument has no binding (loading, being replaced, failed, or none)
                // keeps its input through a capture-only route, as an external destination does: its
                // input stays open, a recording takes what is played and the controller state stays
                // current, and nothing is delivered (#760: input ownership follows the selection).
                let bound = if track.is_rack() || external { None } else { owner.binding(track.id, INSTRUMENT_SLOT) };
                let capture_only = !track.is_rack() && !external && bound.is_none();
                let target = if track.is_rack() {
                    Some(transit_mix::rack_binding(track.id))
                } else if external || capture_only {
                    Some((track.id, INSTRUMENT_SLOT, SlotGen::VACANT))
                } else {
                    bound
                };
                // No self-echo (#99): the echo is held back per input port when it is the same
                // device as the destination, unless the track allows it.
                let guard = match &track.midi_output {
                    transit_model::MidiOutput::External { port, .. } => Some((port.clone(), track.allow_echo_to_device)),
                    transit_model::MidiOutput::Internal => None,
                };
                target.map(|target| {
                    (
                        track.midi_input.clone(),
                        ingress::Route {
                            engine: epoch,
                            target,
                            channels,
                            lookahead: LOOKAHEAD,
                            deliver: !external && !capture_only,
                            echo: external,
                            self_echo: false,
                        },
                        guard,
                    )
                })
            })
            .collect();
        for input in &mut self.inputs {
            let present = self.status.inputs.iter().any(|port| same_port(&port.key, &input.key));
            let routes = port_routes(&routes, &input.key, &self.status.inputs, &self.muted);
            input.routes.retain(|binding| {
                if present && !input.failed && !input.lost && binding.port.admitted() && routes.contains(&binding.route) {
                    return true;
                }
                // The key-up for a note this route echoed can no longer reach the output thread
                // (disarm, monitor off, input or filter change, input unplugged): end what the
                // echo holds, as revoking the source does for an instrument.
                if binding.route.echo && !echo_revoked.contains(&binding.route.target.0) {
                    echo_revoked.push(binding.route.target.0);
                }
                binding.port.invalidate();
                if let Ok(request) = owner.revoke_source(binding.port.token()) {
                    self.retired.push(request);
                }
                input.dirty = true;
                false
            });
            if (!present
                || input.failed
                || input.lost
                || (routes.is_empty()
                    && !self.monitor.enabled()
                    && !self.wanted.wants_port(&input.key.to_string())
                    && !self.buttons.enabled(&input.key)))
                && !input.closed
                && io.request(Request::Close(input.id)).is_ok()
            {
                input.closed = true;
                input.attached = None;
            }
        }
        for track in echo_revoked {
            self.out.release_echo(track);
        }
        // Failed opens remain visible until a reconnect or a port identity change;
        // do not spin native opens at UI repaint frequency.
        self.inputs
            .retain(|input| !input.closed || (input.failed && !input.lost && self.status.inputs.iter().any(|port| same_port(&port.key, &input.key))));
        let monitoring = self.monitor.enabled();
        if self.closing.is_empty()
            && (!routes.is_empty() || monitoring || self.wanted.wants_any() || self.status.inputs.iter().any(|p| self.buttons.enabled(&p.key)))
        {
            for port in &self.status.inputs {
                if self.inputs.len() == sources::PORTS
                    || !(monitoring
                        || self.buttons.enabled(&port.key)
                        || self.wanted.wants_port(&port.key.to_string())
                        || !port_routes(&routes, &port.key, &self.status.inputs, &self.muted).is_empty())
                    || self.inputs.iter().any(|input| same_port(&input.key, &port.key))
                {
                    continue;
                }
                let Some(id) = self.next_id.checked_add(1) else {
                    self.status.error = Some("MIDI input identities exhausted".into());
                    break;
                };
                self.next_id = id;
                match io.request(Request::Open { id, key: port.key.clone() }) {
                    Ok(()) => self.inputs.push(Input {
                        id,
                        key: port.key.clone(),
                        attached: None,
                        routes: Vec::new(),
                        dirty: true,
                        routes_applied: None,
                        failed: false,
                        closed: false,
                        lost: false,
                        storm: Arc::default(),
                        carried: false,
                        cut_on_attach: false,
                    }),
                    Err(error) => {
                        self.status.error = Some(error.into());
                        break;
                    }
                }
            }
        }
        let mut used = [false; sources::PORTS];
        for token in self
            .inputs
            .iter()
            .flat_map(|input| &input.routes)
            .map(|binding| binding.port.token())
            .chain(self.retired.iter().map(|request| request.source))
        {
            if let Some(slot) = used.get_mut(usize::from(token.port())) {
                *slot = true;
            }
        }
        for input in &mut self.inputs {
            let Some((id, boundary)) = &input.attached else { continue };
            for route in &port_routes(&routes, &input.key, &self.status.inputs, &self.muted) {
                if input.routes.iter().any(|binding| binding.route == *route) {
                    continue;
                }
                let Some(port) = used.iter().position(|used| !used) else {
                    self.status.error = Some("MIDI routing capacity exhausted".into());
                    break;
                };
                let token = match owner.register_source(port as u16) {
                    Ok(token) => token,
                    Err(error) => {
                        self.status.error = Some(error.to_string());
                        break;
                    }
                };
                used[port] = true;
                // At a replacement's boundary every input's routes take the cutoff drawn there.
                let cutoff = self.floor.iter().find(|(open, _)| open == id).map_or_else(|| boundary.cutoff(), |(_, cutoff)| *cutoff);
                if let Err(error) = owner.cancel_source_before(token, cutoff) {
                    self.status.error = Some(error.to_string());
                    if let Ok(request) = owner.revoke_source(token) {
                        self.retired.push(request);
                    }
                    break;
                }
                match owner.source_permit(token) {
                    Ok(permit) => input.routes.push(Binding { port: ingress::Port::new(permit, boundary.clone()), route: *route }),
                    Err(error) => {
                        self.status.error = Some(error.to_string());
                        if let Ok(request) = owner.revoke_source(token) {
                            self.retired.push(request);
                        }
                    }
                }
                input.dirty = true;
            }
            if input.dirty {
                let routes = input.routes.iter().map(|binding| (binding.port.permit(), binding.route)).collect();
                match self.worker.set_routes(*id, routes) {
                    Ok(applied) => {
                        input.routes_applied = Some(applied);
                        input.dirty = false;
                    }
                    Err(error) => self.status.error = Some(error.into()),
                }
            }
        }
        self.floor.clear();
        // MIDI Learn: hand the worker a fresh snapshot when the list or the open ports changed.
        let ids = self.map_ids();
        let cutoffs = self.input_cutoffs();
        if let Some(snapshot) = self.wanted.rebuild(ids, |id| cutoff_of(&cutoffs, id))
            && let Err(error) = self.worker.set_maps(snapshot)
        {
            self.wanted.unsent();
            self.status.error = Some(error.into());
        }
    }
}

/// The cutoff of ingress input `id` among `cutoffs`: where a mapping new to it starts matching.
fn cutoff_of(cutoffs: &[(u64, u64)], id: u64) -> u64 {
    cutoffs.iter().find(|(input, _)| *input == id).map_or(0, |(_, cutoff)| *cutoff)
}

impl Native {
    /// Each attached input's ingress id and its cutoff now.
    fn input_cutoffs(&self) -> Vec<(u64, u64)> {
        self.inputs.iter().filter_map(|input| input.attached.as_ref().map(|(id, open)| (*id, open.cutoff()))).collect()
    }

    /// The ingress input id of each wanted mapping's port, `None` for a port not open.
    fn map_ids(&self) -> Vec<Option<u64>> {
        (0..self.wanted.len())
            .map(|spec| {
                let name = self.wanted.port_of(spec)?;
                self.inputs.iter().find(|i| !i.closed && !i.lost && i.key.to_string() == name).and_then(|i| i.attached.as_ref().map(|(id, _)| *id))
            })
            .collect()
    }

    fn port_name(&self, key: &PortKey) -> String {
        self.status.inputs.iter().find(|p| same_port(&p.key, key)).map_or_else(|| key.to_string(), |p| p.display_name.clone())
    }

    /// What the UI says about the session's routing (#99): the tracks a muted port feeds, and the
    /// tracks whose input and destination are one device. Armed or not, so the card says it first.
    fn follow_session(muted: &mut [Muted], status: &mut Status, session: &transit_model::Session) {
        let ports = &status.inputs;
        let midi = || session.tracks.iter().filter(|t| t.kind.is_midi() && !t.inactive);
        for m in muted {
            m.tracks = midi().filter(|t| accepts_port(&t.midi_input, &m.key, ports)).map(|t| t.id).collect();
        }
        status.self_echo = midi()
            .filter_map(|t| match &t.midi_output {
                transit_model::MidiOutput::External { port, .. } => ports
                    .iter()
                    .any(|p| {
                        accepts_port(&t.midi_input, &p.key, ports)
                            && transit_model::same_midi_device(p.key.backend.as_str(), &p.key.name, &p.key.id, port)
                    })
                    .then_some((t.id, t.allow_echo_to_device)),
                transit_model::MidiOutput::Internal => None,
            })
            .collect();
    }

    /// Takes up ports the worker muted and the user's re-enables (#99). A newly muted port's routes
    /// are revoked by the route pass after this (they no longer appear in [`port_routes`]), which
    /// releases what they hold through the usual path.
    fn follow_storms(&mut self) {
        for i in 0..self.inputs.len() {
            let Some(input) = self.inputs.get(i) else { continue };
            if input.storm.load(Ordering::Acquire) && !self.muted.iter().any(|m| same_port(&m.key, &input.key)) {
                let key = input.key.clone();
                log::warn!("{}", storm_text(&self.port_name(&key)));
                self.muted.push(Muted { key, tracks: Vec::new(), reenable: Arc::default() });
            }
        }
        let mut reenabled = Vec::new();
        self.muted.retain(|m| {
            let keep = !m.reenable.load(Ordering::Acquire);
            if !keep {
                reenabled.push(m.key.clone());
            }
            keep
        });
        for key in reenabled {
            for input in self.inputs.iter_mut().filter(|input| same_port(&input.key, &key)) {
                // Cleared before the new routes go out: the worker resets its count when it applies them.
                input.storm.store(false, Ordering::Release);
                input.dirty = true;
            }
        }
    }
}

/// The routes an input port gets: those whose selection accepts it, none while the port is muted
/// (#99), and where the port and the destination are one device
/// ([`transit_model::same_midi_device`]) with the echo off, or marked `self_echo` when the
/// track allows it (the storm detector correlates what comes back).
fn port_routes(
    routes: &[(MidiInput, ingress::Route, Option<(MidiOutPort, bool)>)],
    key: &PortKey,
    ports: &[PortInfo],
    muted: &[Muted],
) -> Vec<ingress::Route> {
    if muted.iter().any(|m| same_port(&m.key, key)) {
        return Vec::new();
    }
    routes
        .iter()
        .filter(|(selection, _, _)| accepts_port(selection, key, ports))
        .map(|(_, route, guard)| match guard {
            Some((port, allow)) if route.echo && transit_model::same_midi_device(key.backend.as_str(), &key.name, &key.id, port) => {
                if *allow {
                    ingress::Route { self_echo: true, ..*route }
                } else {
                    ingress::Route { echo: false, ..*route }
                }
            }
            _ => *route,
        })
        .collect()
}

fn accepts_port(selection: &MidiInput, key: &PortKey, ports: &[PortInfo]) -> bool {
    match &selection.port {
        MidiPort::All => true,
        MidiPort::None => false,
        MidiPort::Device { backend, name, ordinal, id } => {
            if backend != key.backend.as_str() {
                return false;
            }
            if !id.is_empty() {
                return id == &key.id;
            }
            // Match midi-io's legacy resolver: anonymous ports take precedence;
            // an anonymous miss must never select an identified namesake.
            let anonymous = ports.iter().any(|port| port.key.backend == key.backend && port.key.name == *name && port.key.id.is_empty());
            key.name == *name && key.ordinal == *ordinal && (!anonymous || key.id.is_empty())
        }
    }
}

fn same_port(a: &PortKey, b: &PortKey) -> bool {
    a.backend == b.backend
        && if a.id.is_empty() || b.id.is_empty() {
            a.id.is_empty() && b.id.is_empty() && a.name == b.name && a.ordinal == b.ordinal
        } else {
            a.id == b.id
        }
}

impl Drop for Native {
    fn drop(&mut self) {
        for input in &self.inputs {
            for binding in &input.routes {
                binding.port.invalidate();
            }
        }
        // Fields then close worker admission and signal the device owner; no
        // device connection or plug-in crosses to the callback during teardown.
    }
}

#[cfg(test)]
mod tests;
