//! Prepared callback integration. This is exercised before replacing the device
//! adapter: ownership, command budgets and render-ahead boundaries are shared.
use super::{AudioPorts, sources};
#[cfg(test)]
use super::{Control, endpoints};
use crate::{Shared, action_lane, device_clock::ClockKey, plan_bridge, timeline_map};
use crate::{device_clock, record::start};
use std::sync::Arc;
use std::sync::atomic::Ordering;
#[cfg(test)]
use transit_mix::{PlanLimits, RenderTarget};
use transit_time::{MAX_POSITION, Range, Samples};

mod phase;
/// The transport's speed range, in thousandths (0.1x to 4x).
const MIN_SPEED: u32 = 100;
const MAX_SPEED: u32 = 4000;
use phase::{HOLD_CHANNELS, History, Phase};
mod align;
pub mod applied;
mod external;
mod heard;
mod pass_boundary;
mod pass_history;
mod pass_publication;
/// What the recorder and the Player use of a recording kept over its master's restarts (#940).
pub(crate) mod restarts {
    pub(crate) use super::pass_boundary::{Boundary, Captured, ClosedBy, PARTS, Spot, Staging, What, boundaries};
    #[cfg(test)]
    pub(crate) use super::pass_boundary::{EndedBy, RECORDS};
    #[cfg(test)]
    pub(crate) use super::pass_publication::Publisher;
    pub(crate) use super::pass_publication::{Events, Reader};
}
/// A punch's press on the audio thread (ADR 0073 rule 3.13).
mod press;
#[cfg(test)]
pub(in crate::player) use external::FRAME_CLOCK_BASE;
#[cfg(feature = "test-hooks")]
pub(in crate::player) use external::FRAME_PRESENTATION;
#[cfg(test)]
pub(in crate::player) use external::MEASURE_NOTE_STAMPS;
pub(in crate::player) mod follow;
mod follow_played;
mod follow_slot;
mod midi;
mod render;
mod tempo;
#[cfg(feature = "test-hooks")]
pub(in crate::player) use tempo::FENCE_BREACHES;
mod transport;

#[derive(Debug, Clone, Copy)]
pub enum Command {
    Play {
        from: Samples,
        end: Option<Samples>,
        looped: Option<Range>,
    },
    Record {
        ticket: start::Ticket,
        from: Option<Samples>,
        end: Option<Samples>,
        looped: Option<Range>,
        /// Click for this long first, with the transport parked at `from` (ignored when `from` is
        /// `None`, a punch in on the fly).
        count_in: Option<CountIn>,
    },
    Locate(Samples),
    /// Retarget (or clear) the loop while running, without reseeking. The second field is the loop
    /// revision the control side gave it (ADR 0066 section 4): a SetLoop no newer than the loop the
    /// callback holds changes nothing.
    SetLoop(Option<Range>, u64),
    Recording(bool),
    Note(transit_mix::InstrumentEvent),
}

/// A record count-in, measured on Main from the tempo map at the record start. The audio thread
/// only counts samples: the click phase ends, and Play with the recording latch begins, at exactly
/// `frames` project samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CountIn {
    /// Length of the whole count-in in project samples.
    pub frames: Samples,
    /// Samples per beat.
    pub beat: Samples,
    /// Beats per bar (the first beat of each bar is accented).
    pub per_bar: u32,
}

/// A count-in under way: what to start when it ends.
#[derive(Debug, Clone, Copy)]
struct Counting {
    ticket: start::Ticket,
    from: Samples,
    end: Option<Samples>,
    looped: Option<Range>,
    plan: CountIn,
    left: Samples,
}

pub use crate::record::start::StartFailure;

impl StartFailure {
    /// The reason an action result refuses a recording start for; `None` when it gives none.
    fn of(result: ActionResult) -> Option<Self> {
        match result {
            ActionResult::RecordingClock(_) => Some(Self::Clock),
            ActionResult::Timeline(_) => Some(Self::Timeline),
            ActionResult::InvalidPosition => Some(Self::Position),
            ActionResult::RecordingSpeed => Some(Self::Speed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionResult {
    Applied,
    RecordingStarted(start::Point),
    /// A record-off applied while a pass recorded (ADR 0069 section 1.5): the pass's record-start
    /// `ticket` and the output frame it was applied at, the first frame the pass no longer
    /// captures. A record-off with no pass recording answers [`ActionResult::Applied`].
    RecordingStopped {
        ticket: start::Ticket,
        output_frame: u64,
    },
    RecordingClock(device_clock::Unavailable),
    RecordingNotPlaying,
    /// The transport's applied speed stayed other than 1x for the whole wait (#522).
    RecordingSpeed,
    RecordingCancelled,
    MidiClock(device_clock::Unavailable),
    MidiTimeline(timeline_map::MapError),
    MidiBuffered,
    /// Buffered using callback-relative scheduling, without a usable fitted map.
    MidiBufferedApproximate,
    MidiFull,
    InvalidPosition,
    Timeline(timeline_map::MapError),
    Event(transit_mix::EventOutcome),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderError {
    Timeline(timeline_map::MapError),
    HandlerFault,
    Panicked,
}

struct Transport {
    timeline: timeline_map::Timeline,
    history: timeline_map::History,
    epoch: u64,
    rate: timeline_map::Rate,
    /// The speed (x 1000) `rate` was made for: the one requested when it was last applied.
    speed: u32,
    /// The session and device rates `rate` is made from, at `speed`.
    sample_rate: u32,
    device_rate: u32,
    render_position: Samples,
    playing: bool,
    recording: bool,
    /// The record-start ticket of the pass recording now, set with `recording` by its latch and
    /// cleared by whatever clears `recording` (a record-off reports it, ADR 0069 section 1.5).
    pass: Option<start::Ticket>,
    /// The press of `pass`'s ticket, read at its latch (ADR 0073 rule 3.13): once latched, the
    /// ticket is no longer pending, and this is how the press path still sees a press published
    /// after its last look ([`Audio::follow_press`]). Read only with `pass`.
    pass_press: Option<u64>,
    /// A latched ticket and its latch's output frame whose heard delay is not published yet: it is
    /// published once a block keyed at or after that frame was rendered (ADR 0073 definition 1.3,
    /// [`Transport::publish_heard_delay`]).
    heard_latch: Option<(start::Ticket, u64)>,
    /// The heard delay last published ([`Transport::publish_heard_delay`]), in session samples, with its
    /// ticket's sequence.
    heard_delay: Option<(u64, Samples)>,
    end: Option<Samples>,
    looped: Option<Range>,
    loop_engaged: bool,
    /// The revision of the loop held (ADR 0066 section 4, "Loop revisions"): 0 before the first.
    loop_revision: u64,
    /// The real-time render's tap, when the device has one: a Play applied while it is armed is
    /// the render's own start.
    render_tap: Option<Arc<crate::realtime_render::RenderTap>>,
    /// The exact position minus the rounded `render_position` after a re-anchor (under half a
    /// sample), added at the next one (ADR 0066 rule 1.3); cleared by a Start, Locate, Wrap, Stop,
    /// End or count-in.
    remainder: f64,
    /// The fingerprint of the tempo map the position is a sample of: the first plan's, then the
    /// adopted plan's at every adoption that changes the tempos; published with the position.
    map_fp: u64,
    discard_pending: bool,
    count_in: Option<Counting>,
    timeline_fault: Option<timeline_map::MapError>,
    record_start: start::Publisher,
    /// The transport history copied for a pending punch press (ADR 0073 rule 3.13).
    press: press::PressState,
    clock_key: ClockKey,
    clock_map: Option<device_clock::ClockMap>,
    clock_now: Option<u64>,
    /// A recording start waiting for the output clock to validate, retried each block.
    waiting: Option<Waiting>,
    /// Clock follow (S7): a Record from stopped while following, held (its ticket
    /// Waiting, no deadline) until the followed start, where it latches.
    follow_record: Option<Waiting>,
    /// Clock follow (S7): while following plays, the followed session sample the next
    /// consumed output frame presents (the playhead's mapping); a punch latches there.
    follow_at: Option<Samples>,
    /// Clock follow (S7 B2): the pass latched at a followed position (`follow_at`): its
    /// ticket's sequence, the latch's output frame and session sample. While that pass records and
    /// following plays, each captured MIDI event's frame is the frame a unit-rate clock from this
    /// latch gives its followed position ([`follow::FollowStamp`]).
    follow_pass: Option<(u64, u64, Samples)>,
    /// How long such a start may wait, in output frames (one second).
    wait_frames: u64,
    /// The shown position while a start leads in (#725): until the output frame `until`, which
    /// presents the start, the playhead shows `sample` rather than the frames before it, which
    /// still present what was rendered earlier.
    hold: Option<Hold>,
    /// A start led in during this action pass: at unit rate the converter's phase is rounded to the
    /// frame presenting it ([`Phase::realign`]), so equal rates pass samples through again after a
    /// fraction left by another speed (#725).
    realign: bool,
    /// The output converter's alignment for the #709 term is valid (ADR 0015, Amendment
    /// 2026-11-16, rule 10): leaving speed 1 invalidates it, and only a converter restart at speed 1
    /// restores it ([`Audio::restart_converter`]).
    aligned: bool,
    /// Applied transport evidence (ADR 0043 section 5), when Main installed a publisher; nothing in
    /// production installs one before the record's activation, and without one nothing is published.
    applied: Option<applied::Publisher>,
    /// The boundaries of a pass over a followed clock (#940), when Main installed them; nothing in
    /// production does, and without them nothing is kept or written.
    boundaries: Option<Box<pass_boundary::PassBoundaries>>,
    /// The action whose application is under way (its evidence carries it); `None` otherwise.
    cause: Option<action_lane::Sequence>,
    /// The Record command that began the count-in under way, for its start's evidence.
    count_in_cause: Option<action_lane::Sequence>,
    /// The heard position of this stream generation (ADR 0072): made on Main with the `Audio`.
    heard: Box<heard::AudioHeard>,
}

/// See [`Transport::hold`].
#[derive(Debug, Clone, Copy)]
struct Hold {
    until: u64,
    sample: Samples,
}

/// A recording start that needs the device clock and is waiting for it to validate.
#[derive(Debug, Clone, Copy)]
struct Waiting {
    ticket: start::Ticket,
    from: Option<Samples>,
    end: Option<Samples>,
    looped: Option<Range>,
    /// The output frame after which the start falls back or fails.
    deadline: u64,
    /// The Record command that began it (applied evidence, ADR 0043).
    cause: Option<action_lane::Sequence>,
}

/// What the latch publishes besides the output frame and the session position.
#[derive(Debug, Clone, Copy)]
struct Basis {
    /// Host time of the output frame; 0 when the output clock has no validated map.
    host_ns: u64,
    /// The input frame chosen from the duplex stream's own position, when there is one.
    input_frame: Option<u64>,
    /// The input frame the strip reads with that output block (the monitor reader's position).
    read_frame: Option<u64>,
    approximate: bool,
}

pub(super) struct Audio {
    pub(super) plans: plan_bridge::Audio,
    pub(super) actions: action_lane::Audio<Command, ActionResult>,
    pub(super) sources: sources::Audio,
    midi: Option<action_lane::Audio<super::ingress::Packet, ActionResult>>,
    midi_inbox: midi::Inbox,
    /// Clip events for external MIDI destinations (#61), to the MIDI output thread.
    external: Option<external::External>,
    /// Live MIDI copied out for a MIDI recording (preallocated by Main).
    capture: Option<crate::midi_capture::Sink>,
    /// A punch's press on the MIDI side: its window and the replay ring (ADR 0073 rule 3.13).
    press_midi: press::PressMidi,
    /// The hardware-insert round-trip probe (control arms it; this thread plays and records).
    probe: Option<Arc<crate::hardware_probe::HwProbe>>,
    /// The probe's plan frame at the start of the pending block, while it is running.
    probe_block: Option<u64>,
    /// The pending block's live input was read with the #709 term in force: only then does the
    /// probe's click go through the output converter's reader (elsewhere it is the click as before).
    probe_aligned: bool,
    /// Converter restarts so far (tests read it: a re-anchor whose lead the timeline cannot
    /// represent restarts the converter, [`Transport::re_anchor`]).
    #[cfg(test)]
    restarts: u64,
    /// Test seam: the next fill fails after it rendered (a fault the callback reports), so what it
    /// rendered was never presented.
    #[cfg(test)]
    fail_next_fill: bool,
    /// Tests: a closure the callback runs at each point of its press path ([`PressHookAt`]),
    /// standing in for Main acting between two of the callback's steps (kept, never dropped in it;
    /// the closure decides at which points it acts).
    #[cfg(test)]
    pub(super) press_hook: Option<Box<dyn FnMut(PressHookAt) + Send>>,
    /// The External Instrument Measure (control arms it; this thread sends its notes through
    /// the MIDI output ring and records the return).
    ext_probe: Option<Arc<crate::external_probe::ExtProbe>>,
    /// The real-time render's capture (ADR 0027): control arms it; this thread copies the blocks
    /// the render keeps into its preallocated ring.
    render_tap: Option<Arc<crate::realtime_render::RenderTap>>,
    /// The browser's preview (#211): Main asks, a feeder decodes, this thread adds it after Main's
    /// master section. Never part of the plan.
    preview: Option<crate::preview::PreviewVoice>,
    /// Mono, Dim, Ref and the monitor level on Main's way to the device, and the live loudness of
    /// the mix (#366). Never part of the plan or of a render.
    monitor: Box<crate::monitor_path::MonitorStage>,
    /// The callback's phase marker (#162).
    marker: Option<Arc<crate::telemetry::PhaseMarker>>,
    transport: Transport,
    shared: Arc<Shared>,
    pending: usize,
    read: Phase,
    /// The rendered frames before the pending block that the converter's taps still reach (#525,
    /// #601). Cleared with `read` whenever the pending block is discarded.
    history: Box<History>,
    /// One output frame of the converter, every channel of the block.
    frame: Box<[f32; HOLD_CHANNELS]>,
    /// The largest rate a read can run at on this device: the session over the device rate at the
    /// fastest speed (4x). It bounds the history tail a block keeps.
    q_max: f64,
    /// The channel layout of the pending block (its width and where Main's and the sinks' channels
    /// go): a change clears the history, so no frame of an older layout is read into a new channel.
    layout: u64,
    sample_rate: u32,
    device_rate: u32,
    /// Output frames this Audio's callbacks consumed since the stream started: the output side of
    /// the live input's same-cycle anchor (#709).
    output_ordinal: u64,
    /// The #709 converter term of this session and device rate, in plan frames.
    term: u32,
    faulted: bool,
    /// An escaped panic may own a heap payload. Retain it with the audio holder
    /// until main reclaims that holder; do not destroy it during error handling.
    panic_payload: RetainedPanic,
    clock_reader: Option<device_clock::service::SnapshotReader>,
    clock_origin: device_clock::HostOrigin,
    /// Clock follow (slice 1 checkpoint 1b): the followed source and transit's
    /// arrangement position while following.
    follow: follow::Follow,
}

/// Tests: where [`Audio::press_hook`] runs.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PressHookAt {
    /// In a look (`look`), just after it read the pending press.
    AfterView,
    /// In an actions service, after its `follow_press` and before its lanes.
    BeforeLanes,
    /// In an actions service's lanes, after the revocations and the entry's reads and just before
    /// the action lane is drained: where the host can write and submit between the entry and a pop.
    BeforeActions,
    /// In the action lane's loop, just after a command changed the pass, recording or count-in
    /// state (a latch publishes `Started` here) and before the look that follows it (T1'): review
    /// delta4 section 2's stall.
    BeforeTransitionLook,
    /// In a MIDI service, after its `follow_press` read the press and owner and before its lane
    /// (review delta4 section 3B's stall).
    BeforeMidiService,
    /// In a MIDI service, just before an admitted event is pushed into the capture (review 1A's
    /// stall: Main drains the pass, then the push lands).
    BeforeCapturePush,
    /// In the action lane's loop, just after a Record latched or a record-off ended a pass and the
    /// look that follows it (T1'), before the loop takes its next action: where Main could first
    /// see the receipt (review delta3 items 1 and 2).
    AfterRecordAction,
}

/// Payload ownership follows Audio back to Main. This separate field wrapper
/// also protects partial moves in test/retirement paths; Audio itself remains
/// movable into its matching endpoint bundle.
struct RetainedPanic(Option<Box<dyn std::any::Any + Send>>);
impl Drop for RetainedPanic {
    fn drop(&mut self) {
        if let Some(payload) = self.0.take()
            && let Err(secondary) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(payload)))
        {
            std::mem::forget(secondary);
        }
    }
}

pub(super) struct InitError {
    pub(super) error: timeline_map::MapError,
    // A failed initialization returns every endpoint to main for retirement.
    pub(super) ports: Box<AudioPorts<Command, ActionResult>>,
}
impl std::fmt::Debug for InitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InitError").field("error", &self.error).finish_non_exhaustive()
    }
}

#[cfg(test)]
pub(super) fn pair(
    target: RenderTarget,
    limits: PlanLimits,
    key: ClockKey,
    device_rate: u32,
    shared: Arc<Shared>,
) -> Result<(Control<Command, ActionResult>, Audio), timeline_map::MapError> {
    let (control, plans, actions) = endpoints(target, limits);
    let (_, sources) = sources::pair(&control.sessions.bridge).map_err(|_| timeline_map::MapError::Arithmetic)?;
    Audio::from_ports(AudioPorts { plans, actions, sources }, key, device_rate, shared)
        .map(|(audio, _)| (control, audio))
        .map_err(|failure| failure.error)
}

impl Audio {
    pub(super) fn fault(&mut self) {
        if let Some(publisher) = &mut self.transport.applied {
            publisher.runtime_fault();
        }
        self.faulted = true;
        self.plans.fault();
        self.actions.fault();
        self.sources.fault();
        if let Some(midi) = &mut self.midi {
            midi.fault();
        }
        self.shared.playing.store(false, Ordering::Release);
        self.publish_count_in();
    }
    /// Construct on main from the owner's exact endpoint bundle, before starting
    /// a callback. No second compiler, action lane or source registry is created.
    pub(super) fn from_ports(
        ports: AudioPorts<Command, ActionResult>,
        key: ClockKey,
        device_rate: u32,
        shared: Arc<Shared>,
    ) -> Result<(Self, start::Control), InitError> {
        let target = ports.plans.engine().active().target;
        let init = || {
            if target.device.0 != key.generation {
                return Err(timeline_map::MapError::WrongGeneration);
            }
            let rate = timeline_map::Rate::new(u64::from(target.sample_rate), u64::from(device_rate))?;
            let timeline = timeline_map::Timeline::new(key, 0, 0, 0, rate)?;
            Ok::<_, timeline_map::MapError>((rate, timeline, Phase::new(device_rate)?))
        };
        let (rate, timeline, read) = match init() {
            Ok(value) => value,
            Err(error) => return Err(InitError { error, ports: Box::new(ports) }),
        };
        let (record_control, record_start) = start::pair(transit_mix::EngineEpoch(key.generation));
        let heard = Box::new(heard::AudioHeard::new(ports.plans.engine().max_block(), ports.plans.engine().active().generation.get()));
        let monitor = crate::monitor_path::MonitorStage::new(target.sample_rate, &shared.monitor);
        let map_fp = ports.plans.engine().session().tempo.fingerprint();
        Ok((
            Self {
                plans: ports.plans,
                actions: ports.actions,
                sources: ports.sources,
                midi: None,
                midi_inbox: midi::Inbox::new(),
                external: None,
                capture: None,
                press_midi: press::PressMidi::new(),
                probe: None,
                probe_block: None,
                probe_aligned: false,
                #[cfg(test)]
                restarts: 0,
                #[cfg(test)]
                fail_next_fill: false,
                #[cfg(test)]
                press_hook: None,
                ext_probe: None,
                render_tap: None,
                preview: None,
                monitor,
                marker: None,
                shared,
                pending: 0,
                read,
                history: Box::new(History::new()),
                frame: Box::new([0.0; HOLD_CHANNELS]),
                q_max: f64::from(target.sample_rate) * f64::from(MAX_SPEED) / (f64::from(device_rate.max(1)) * 1000.0),
                layout: 0,
                sample_rate: target.sample_rate,
                device_rate,
                output_ordinal: 0,
                term: transit_model::converter_term(target.sample_rate, device_rate),
                faulted: false,
                panic_payload: RetainedPanic(None),
                clock_reader: None,
                clock_origin: device_clock::HostOrigin::default(),
                follow: follow::Follow::default(),
                transport: Transport {
                    timeline,
                    history: timeline_map::History::default(),
                    epoch: 0,
                    rate,
                    speed: 1000,
                    sample_rate: target.sample_rate,
                    device_rate,
                    render_position: 0,
                    playing: false,
                    recording: false,
                    pass: None,
                    pass_press: None,
                    heard_latch: None,
                    heard_delay: None,
                    end: None,
                    looped: None,
                    loop_engaged: false,
                    loop_revision: 0,
                    render_tap: None,
                    remainder: 0.0,
                    map_fp,
                    discard_pending: false,
                    count_in: None,
                    timeline_fault: None,
                    record_start,
                    press: press::PressState::new(),
                    clock_key: key,
                    clock_map: None,
                    clock_now: None,
                    waiting: None,
                    follow_record: None,
                    follow_at: None,
                    follow_pass: None,
                    wait_frames: u64::from(device_rate),
                    hold: None,
                    realign: false,
                    aligned: true,
                    applied: None,
                    boundaries: None,
                    cause: None,
                    count_in_cause: None,
                    heard,
                },
            },
            record_control,
        ))
    }

    pub(super) fn set_clock(&mut self, reader: Option<device_clock::service::SnapshotReader>, origin: device_clock::HostOrigin) {
        self.clock_reader = reader;
        self.clock_origin = origin;
    }

    /// Where the heard records go (ADR 0072 rule 2.12). Main, before the callback starts.
    pub(super) fn set_heard(&mut self, input: triple_buffer::Input<crate::heard::HeardPublication>) {
        self.transport.heard.set_output(input);
    }

    /// Install the applied-evidence publisher (ADR 0043 section 5). Main, before the callback starts.
    pub(super) fn set_applied(&mut self, publisher: applied::Publisher) {
        self.transport.applied = Some(publisher);
    }

    /// The plan the next applied records name (only with a publisher). Every action service starts
    /// here ([`Self::applied_basis`] in `service_lanes`), and an action service follows every plan
    /// service, so a command applied right after an adoption carries the adopted plan, unsettled
    /// until a block renders under it (ADR 0043 section 5; installment 1d review finding 4). A few
    /// scalar assignments; nothing is published here.
    fn applied_plan(&mut self) {
        if self.transport.applied.is_none() {
            return;
        }
        let engine = self.plans.engine();
        let (plan, compensation) = (engine.active().generation, engine.latency as u64);
        if let Some(publisher) = &mut self.transport.applied {
            publisher.set_basis(plan, compensation);
        }
    }

    /// The plan generation and delay compensation the next applied records carry (only with a
    /// publisher); while playing, a basis that changed since the last record (plan, compensation,
    /// its settlement or presentation validity) is published as a Basis record (ADR 0043 section 5),
    /// and otherwise, with a valid presentation mapping, a running span once its interval went by
    /// since the last record (slice 2: a comparison per call, one Copy push per span).
    fn applied_basis(&mut self) {
        self.applied_plan();
        if self.transport.applied.is_none() {
            return;
        }
        let next = self.transport.timeline.next_output();
        let presented = self.transport.presents(next);
        let span_frames = self.transport.device_rate / applied::SPANS_PER_SECOND;
        let Some(publisher) = self.transport.applied.as_ref() else { return };
        if !self.transport.playing {
            // Stopped: the device clock observation the idle clock is anchored in (ADR 0043 section
            // 5: "Stopped idle generation requires clock observations, not transport render spans"),
            // a stopped span with the fitted map's host time and time per frame, at most one per
            // interval (one Copy push).
            if presented && publisher.observation_due(next, span_frames) {
                self.transport.publish(applied::AppliedKind::Span, None, None, next);
            }
            return;
        }
        if publisher.basis_changed(presented) {
            self.transport.publish(applied::AppliedKind::Basis, None, None, next);
        } else if presented && publisher.span_due(next, span_frames) {
            self.transport.publish(applied::AppliedKind::Span, None, None, next);
        }
    }

    pub(super) fn set_midi(&mut self, midi: action_lane::Audio<super::ingress::Packet, ActionResult>) {
        self.midi = Some(midi);
    }

    /// The MIDI output thread's playback producer (#61). Main, before the callback starts.
    pub(super) fn set_midi_out(&mut self, out: super::midi_out::Producer) {
        self.external = Some(external::External::new(out));
    }

    /// The MIDI output follows the plans this callback plays ([`external::External::announce_plans`]).
    pub(super) fn announce_plans(&mut self) {
        if let Some(external) = &mut self.external {
            external.announce_plans();
        }
    }

    pub(super) fn set_probe(&mut self, probe: Arc<crate::hardware_probe::HwProbe>) {
        self.probe = Some(probe);
    }

    pub(super) fn set_ext_probe(&mut self, probe: Arc<crate::external_probe::ExtProbe>) {
        self.ext_probe = Some(probe);
    }

    pub(super) fn set_render_tap(&mut self, tap: Arc<crate::realtime_render::RenderTap>) {
        self.transport.render_tap = Some(Arc::clone(&tap));
        self.render_tap = Some(tap);
    }

    pub(super) fn set_preview(&mut self, voice: crate::preview::PreviewVoice) {
        self.preview = Some(voice);
    }

    pub(super) fn set_midi_capture(&mut self, capture: crate::midi_capture::Sink) {
        self.capture = Some(capture);
    }

    /// Main only, after callback quiescence: the live controller table, for the replacement of a
    /// Player being dropped across an audio device reopen (ADR 0069 section 4.3, S1).
    pub(super) fn take_live_controllers(&mut self) -> Option<crate::live_controllers::LiveControllers> {
        self.capture.take().map(crate::midi_capture::Sink::into_table)
    }

    /// Main only, after callback quiescence. Retained panic payloads are dropped
    /// here; plugin and session owners travel back through RuntimeControl::retire.
    pub(super) fn into_ports(self) -> AudioPorts<Command, ActionResult> {
        AudioPorts { plans: self.plans, actions: self.actions, sources: self.sources }
    }
    fn consumed(&mut self, frames: usize) -> Result<(), timeline_map::MapError> {
        self.applied_basis();
        // The frames just given to the device are presented, whatever happens to the rest of the
        // block (#614, confirmed writes): the frontier is the render ordinal after the last one.
        if frames > 0 && self.transport.playing && self.pending > 0 {
            let step = u64::from(self.sample_rate) * u64::from(self.transport.speed);
            let block = self.plans.engine().heard_block().ordinal;
            self.plans.write_presented_to(block.saturating_add(self.read.last_consumed(step)).saturating_add(1));
        }
        self.transport.consumed(frames, &self.shared)?;
        self.follow_playhead()?;
        if self.transport.playing
            && !self.transport.loop_engaged
            && let Some(end) = self.transport.end
            && self.transport.timeline.position()?.sample >= end
        {
            self.transport.change(Some(end), false, None)?;
            self.transport.end = None;
            self.transport.render_position = end;
            let next = self.transport.timeline.next_output();
            self.transport.publish(applied::AppliedKind::End, None, None, next);
            self.restart_converter();
            self.plans.processing().set_transport_epoch(transit_mix::TransportEpoch(self.transport.epoch));
            self.plans.reset();
            self.shared.publish_position(end, self.transport.map_fp);
            self.shared.playing.store(false, Ordering::Release);
        }
        Ok(())
    }

    /// The pending block's channel layout as one number: its width and the device channel of each of
    /// Main's and the sinks' channels (FNV-1a; no allocation).
    fn layout_key(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let mut eat = |v: u64| {
            h ^= v;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        };
        eat(self.plans.output().len() as u64);
        for &d in self.plans.main_dest() {
            eat(u64::from(d));
        }
        eat(u64::MAX);
        for &d in self.plans.sink_dest() {
            eat(u64::from(d));
        }
        h
    }

    /// Discard the pending block and the converter's history: the next output frame reads frame 0
    /// of a fresh render. On a locate, a stop or a count-in start (`discard_pending`) and at the
    /// transport's end; a new device or stream builds a new `Audio`. Play and Record run the
    /// converter on instead and lead in to the frame presenting their start (#725), unless the
    /// timeline cannot represent that lead.
    fn restart_converter(&mut self) {
        #[cfg(test)]
        {
            self.restarts += 1;
        }
        // What was rendered past the presentation frontier is never presented (#614).
        self.plans.write_discard_unpresented();
        self.pending = 0;
        self.read.reset();
        self.history.reset();
        // Rule 10: a restart at speed 1 restores the #709 alignment; the live input is then read
        // from the new coordinates.
        self.transport.aligned = self.transport.speed == 1000;
    }

    /// After commands or a start at a block boundary: restart the converter when one asked for it
    /// (`discard_pending`), else, after a start that led in, round its phase at unit rate so equal
    /// rates pass samples through from the frame presenting the start ([`Phase::realign`], #725).
    fn converter_follows_starts(&mut self) {
        let realign = std::mem::take(&mut self.transport.realign);
        if std::mem::take(&mut self.transport.discard_pending) {
            self.restart_converter();
        } else if realign {
            self.read.realign(self.pending, u64::from(self.sample_rate) * u64::from(self.transport.speed));
        }
    }

    /// The callback enters `phase` (#162): one clock read and relaxed stores.
    fn mark(&self, phase: crate::telemetry::Phase) {
        if let Some(marker) = &self.marker {
            marker.enter(phase, None);
        }
    }

    pub(super) fn set_phase_marker(&mut self, marker: Arc<crate::telemetry::PhaseMarker>) {
        self.plans.set_phase_marker(Arc::clone(&marker));
        self.marker = Some(marker);
    }

    /// Apply the speed requested now to the transport at a block boundary (#522).
    fn follow_speed(&mut self) -> Result<(), timeline_map::MapError> {
        self.applied_basis();
        let requested = self.shared.speed.load(Ordering::Relaxed);
        let mut live = self.plans.processing();
        self.transport.apply_speed(requested, &mut live)
    }

    fn service_actions(&mut self, budget: &mut action_lane::Budget) {
        // Tests only: this actions service applies nothing, as if every command submitted so far
        // reached the lane just after it; the MIDI service below still runs (one atomic swap per
        // call; this service runs several times per callback).
        #[cfg(feature = "test-hooks")]
        let skip = self.shared.skip_actions.swap(false, Ordering::AcqRel);
        #[cfg(not(feature = "test-hooks"))]
        let skip = false;
        if !skip {
            // A press is observed before the transport can consume it (N7 judgment 4.B): a punch
            // whose Record latches in the first callback that sees its press still replays the
            // ring and opens its window.
            self.follow_press();
            #[cfg(test)]
            self.run_press_hook(PressHookAt::BeforeLanes);
            self.service_lanes(budget);
        }
        self.service_midi(budget);
        self.shared.playing.store(self.transport.playing && !self.faulted, Ordering::Release);
        self.publish_count_in();
    }

    /// The source and action lanes: revocations, then transport and note commands.
    fn service_lanes(&mut self, budget: &mut action_lane::Budget) {
        self.applied_basis();
        let source_report = self.sources.service(budget, &mut self.plans, &mut |port, generation, live| {
            live.revoke_source(port, generation);
            Ok(())
        });
        if source_report.faulted {
            self.faulted = true;
            self.plans.fault();
        }
        // The host's word on following, for what this service does before its commands (the
        // latched position) and for the follow step when no command comes.
        self.follow.release(self.shared.follow_cycle.released());
        self.follow_latch_position();
        let transport = &mut self.transport;
        let sources = &self.sources;
        let requested = &self.shared.speed;
        let (read, pending, sample_rate) = (self.read, self.pending, u64::from(self.sample_rate));
        let follow = &mut self.follow;
        let follow_shared = &self.shared.follow_cycle;
        #[cfg(test)]
        let press_hook = &mut self.press_hook;
        let (press_midi, capture) = (&mut self.press_midi, &mut self.capture);
        #[cfg(test)]
        if let Some(hook) = press_hook.as_mut() {
            hook(PressHookAt::BeforeActions);
        }
        let report = self.actions.service(budget, &mut self.plans, &mut |event, live| {
            // The host's word is read for each command, after it was popped: the host writes its
            // word and then submits, so a command meets the word written before it even when both
            // land while this service is under way. A command submitted after following ended is
            // not held for, or swallowed on behalf of, a master the host no longer follows. Per
            // command or note: two relaxed loads (this word, and the ownership below), one plain
            // store, and three more plain stores while the host follows no clock.
            follow.release(follow_shared.released());
            // Clock follow: while a source is followed its master owns the transport (Pattern
            // mode), so a local Play or Locate does not move it; Stop still stops. Its cycle is the
            // follow step's (read from the host's wanted cycle at every block, slice 3), so a
            // SetLoop does not engage the timeline's own loop either.
            let following = follow.active();
            // The master owns transport even while its source is missing (no follower runs).
            let owned = following || follow_shared.owned();
            if following
                && matches!(event, action_lane::Event::Action { payload: Command::Play { .. } | Command::Locate(_) | Command::SetLoop(..), .. })
            {
                return ActionResult::Applied;
            }
            // S7: a Record from stopped while following does not start transit (the
            // master owns the transport): it is held until the followed start and latches there
            // (no count-in, no pre-roll). While following plays it is a punch at the followed
            // position (a start the callback made before the host saw it playing).
            let event = match event {
                action_lane::Event::Action { sequence, payload: Command::Record { ticket, from: Some(_), .. } } if owned && !transport.playing => {
                    return transport.follow_hold_record(ticket, sequence);
                }
                action_lane::Event::Action { sequence, payload: Command::Record { ticket, from: Some(_), .. } } if following => {
                    action_lane::Event::Action { sequence, payload: Command::Record { ticket, from: None, end: None, looped: None, count_in: None } }
                }
                other => other,
            };
            if let action_lane::Event::Action { payload: Command::Note(note), .. } = event
                && !sources.permits(note.source.port, note.source.generation)
            {
                return ActionResult::Event(transit_mix::EventOutcome::RevokedSource);
            }
            // The speed requested when this command is applied, wherever the callback services
            // it (#522): never one read earlier in the callback.
            if let Err(error) = transport.apply_speed(requested.load(Ordering::Relaxed), live) {
                transport.timeline_fault = Some(error);
                live.fault();
                return ActionResult::Timeline(error);
            }
            // A start presents its first block where the converter, running on, reaches the frame
            // after the pending block (#725); none is left once an earlier command of this pass
            // asked for a restart.
            let ahead = if transport.discard_pending { 0 } else { read.ahead_after(pending, sample_rate * u64::from(transport.speed)) };
            let before = (transport.pass, transport.recording, transport.count_in.is_some());
            let result = transport.command(event, live, ahead);
            // S7: a punch-out while following also publishes its followed position.
            if let ActionResult::RecordingStopped { ticket, .. } = result {
                transport.follow_record_off(ticket, follow_shared);
            }
            // T1', a look after every transition (ADR 0073 S5, review delta3 items 1 and 2): a
            // command that changed the pass, recording or count-in state (a latch, a record-off, a
            // count-in, a Stop) is followed by a press look here, before the loop takes another
            // action and before this command's receipt can reach Main (the receipt is the value
            // this closure returns). So two press transitions never happen without a look between
            // them. No latency, no placement change: the look only reads the press and replays.
            if (transport.pass, transport.recording, transport.count_in.is_some()) != before {
                #[cfg(test)]
                if let Some(hook) = press_hook.as_mut() {
                    hook(PressHookAt::BeforeTransitionLook);
                }
                look(
                    transport,
                    press_midi,
                    capture,
                    #[cfg(test)]
                    press_hook,
                );
            }
            #[cfg(test)]
            if matches!(result, ActionResult::RecordingStarted(_) | ActionResult::RecordingStopped { .. })
                && let Some(hook) = press_hook.as_mut()
            {
                hook(PressHookAt::AfterRecordAction);
            }
            result
        });
        self.faulted |= report.faulted || self.transport.timeline_fault.is_some();
        self.converter_follows_starts();
    }

    /// What the UI reads of the count-in: samples left, and the whole length.
    fn publish_count_in(&self) {
        let (left, total) = self.transport.count_in.filter(|_| !self.faulted).map_or((0, 0), |c| (c.left, c.plan.frames));
        self.shared.metro.count_in_total.store(total, Ordering::Relaxed);
        self.shared.metro.count_in_left.store(left, Ordering::Relaxed);
    }

    /// Tests: run the press hook at `at` (the closure decides whether it acts there).
    #[cfg(test)]
    fn run_press_hook(&mut self, at: PressHookAt) {
        if let Some(hook) = &mut self.press_hook {
            hook(at);
        }
    }

    /// The capture's state and the press window, before the lanes, after every transition the lanes
    /// apply ([`look`], T1') and again before a MIDI service (idempotent: a ticket's ring is
    /// replayed once). Returns the press window.
    ///
    /// One look, one view: the press is read once here (the pending ticket's, else, once latched,
    /// the recording pass's own), and the replay, the window, the capture start with its snapshot
    /// and the retirement of the press's overrides all follow from that one read. A press Main
    /// publishes after this read (with or without its Record, which may latch before the next
    /// look) is handled whole at the next look, which always precedes the next MIDI service.
    fn follow_press(&mut self) -> (Option<u64>, Option<start::Ticket>) {
        look(
            &mut self.transport,
            &mut self.press_midi,
            &mut self.capture,
            #[cfg(test)]
            &mut self.press_hook,
        )
    }

    fn service_midi(&mut self, budget: &mut action_lane::Budget) {
        let (press, owner_ticket) = self.follow_press();
        let owner = owner_ticket.map_or(0, start::Ticket::sequence);
        #[cfg(test)]
        self.run_press_hook(PressHookAt::BeforeMidiService);
        // S7 B2: while a followed pass records, captured events carry its stamp.
        let stamp = self.follow_stamp();
        let Some(midi) = &mut self.midi else { return };
        let sources = &self.sources;
        let inbox = &mut self.midi_inbox;
        let capture = &mut self.capture;
        let press_midi = &mut self.press_midi;
        #[cfg(test)]
        let press_hook = &mut self.press_hook;
        let follow = &self.follow;
        // Whether this service pushed an event for `owner` (K1 after the service, review 1A).
        let mut pushed = false;
        // Out of the transport while the service runs; put back below.
        let mut boundaries = self.transport.boundaries.take();
        let clock_from = boundaries.as_ref().and_then(|_| self.follow.origin_ns());
        let state = &self.transport;
        let report = midi.service(budget, &mut self.plans, &mut |event, live| {
            let action_lane::Event::Action { payload: packet, .. } = event else {
                live.all_notes_off();
                return ActionResult::Applied;
            };
            // Worker admission is provisional: Stop can capture raw input after
            // the worker popped it and before this final dispatch.
            if !sources.permits_sequence(packet.source.port, packet.source.generation, packet.raw.seq) {
                return ActionResult::Event(transit_mix::EventOutcome::RevokedSource);
            }
            // Every live controller updates its stream's row of the snapshot table, recording or
            // not, whatever track the route feeds (S1); after the capture start, so a value sent at
            // the start is an event, not an entry.
            // The write keeps the slot's prior entry for a press not seen yet (G8 as amended).
            let write =
                capture.as_mut().and_then(|c| c.observe_at(packet.stream, packet.source.channel, &packet.message, packet.raw.host_arrival_ns));
            let mapped =
                state.clock_map.zip(state.clock_now).and_then(|(map, now)| map.host_to_frame(state.clock_key, packet.raw.host_arrival_ns, now).ok());
            // Live playing remains available during warmup, invalid estimates or
            // expiry. Use the consumed device ordinal at audio admission, plus
            // the same explicit frame lookahead. This is approximate monitoring,
            // not a replacement clock map or a recording-placement calibration.
            // Original arrival/sequence and every source check remain intact.
            let output = mapped.unwrap_or_else(|| state.timeline.next_output());
            let Some(output) = output.checked_add(u64::from(packet.lookahead)) else {
                return ActionResult::MidiTimeline(timeline_map::MapError::Arithmetic);
            };
            // A track with an external destination (#61) gets its live input from the MIDI
            // output thread's echo; here it is only captured for a recording.
            let result = if packet.deliver {
                inbox.admit(packet, output, mapped.is_none(), sources)
            } else if mapped.is_none() {
                ActionResult::MidiBufferedApproximate
            } else {
                ActionResult::MidiBuffered
            };
            // A MIDI recording keeps what the instrument is given, at the frame it is given it:
            // while the transport records, and during a record count-in (#327: pickups played
            // over the click join the take, Logic's behavior), never blocking. The output frame
            // runs on through the count-in to the latch, so a pickup lands before the latch by
            // the count-in left when it was played. A rack's input is not recorded yet (ADR 0034,
            // slice 1): the rack holds no takes.
            let admitted =
                matches!(result, ActionResult::MidiBuffered | ActionResult::MidiBufferedApproximate) && packet.target.1 != transit_mix::RACK_SLOT;
            // Press lead: it arrived at or after the pass's press (ADR 0073 rule 3.13, judge 1.4:
            // eligibility by arrival; never dropped for a negative placed offset).
            let pressed = press.is_some_and(|at| packet.raw.host_arrival_ns >= at);
            let event = crate::midi_capture::CapturedEvent {
                frame: output,
                track: packet.target.0,
                channel: packet.source.channel,
                message: packet.message,
                approximate: result == ActionResult::MidiBufferedApproximate,
                lead: packet.lookahead,
                tempo_shift: 0,
                unmapped: mapped.is_none(),
                press: pressed,
                // The ticket whose pass captures it (T2 (c)); a replay names its own press's.
                ticket: crate::midi_capture::ticket_of(owner),
            };
            if let Some(boundaries) = &mut boundaries {
                let arrived = pass_boundary::Arrived {
                    event,
                    host_ns: packet.raw.host_arrival_ns,
                    owner,
                    admitted,
                    wrote: write.map(|w| w.order()),
                    with_clock: clock_from.is_some_and(|from| packet.raw.host_arrival_ns >= from),
                };
                boundaries.arrived(arrived, &pass_boundary::placing(live.engine().session()));
            }
            if admitted
                && (state.count_in.is_some() || (state.recording && state.playing) || pressed)
                && let Some(capture) = capture
            {
                #[cfg(test)]
                if let Some(hook) = press_hook.as_mut() {
                    hook(PressHookAt::BeforeCapturePush);
                }
                // S7 B2: at its followed position, measured from the pass's latch at the device rate.
                let event = stamp
                    .and_then(|s| {
                        let session = live.engine().session();
                        let at = s.place((output, event.lead, event.press), follow, &session.tempo, session.sample_rate)?;
                        Some(crate::midi_capture::CapturedEvent { frame: at.frame, lead: at.lead, tempo_shift: at.tempo_shift, ..event })
                    })
                    .unwrap_or(event);
                capture.push(event);
                pushed = true;
            } else if press.is_none() && (admitted || write.is_some()) {
                // Kept for a mapped controller's press the audio thread has not seen yet: an
                // admitted event to replay, a controller write observed only for its prior entry.
                press_midi.keep(packet.raw.host_arrival_ns, event, admitted, write);
            }
            #[cfg(feature = "test-hooks")]
            if let Some(capture) = capture {
                capture.note_decided();
            }
            result
        });
        self.transport.boundaries = boundaries;
        self.faulted |= report.faulted;
        // K1 and K2 (option B): was `owner`'s pass drained before this service's pushes landed (review
        // 1A), and did a later pass's capture begin while this service acted for `owner`?
        self.press_midi.check_service(owner_ticket, pushed, self.capture.as_ref(), &self.transport.record_start);
    }
}

/// One press look ([`Audio::follow_press`]), as a function of the parts it reads, so the action
/// lane can also run it right after a transition (T1'): the capture's state, the press window and
/// the sequence of the ticket the capture runs for (0: none).
///
/// One look, one view: the press is read once here (the pending ticket's, else, once latched, the
/// recording pass's own), and the replay, the window, the capture start with its snapshot and the
/// retirement of the press's overrides all follow from that one read.
fn look(
    transport: &mut Transport,
    press_midi: &mut press::PressMidi,
    capture: &mut Option<crate::midi_capture::Sink>,
    #[cfg(test)] press_hook: &mut Option<Box<dyn FnMut(PressHookAt) + Send>>,
) -> (Option<u64>, Option<start::Ticket>) {
    // The capture runs during a record count-in and while recording plays; when it starts, the
    // live controller table goes into it once (ADR 0069 section 4.3, S1).
    let capturing = transport.count_in.is_some() || (transport.recording && transport.playing);
    // A punch's press (ADR 0073 rule 3.13): while it is pending, and through its pass, events that
    // arrive at or after it are captured as press lead; the capture starts at the press.
    let view = transport.record_start.pending_press().or(transport.pass.zip(transport.pass_press));
    // The ticket whose pass the capture runs for (T2 (b)): a pressed ticket from its press, else the
    // recording pass's, else the count-in's; 0 for a pass without one.
    let owner_ticket = view.map(|(ticket, _)| ticket).or(transport.pass).or(transport.count_in.as_ref().map(|c| c.ticket));
    let owner = owner_ticket.map_or(0, start::Ticket::sequence);
    #[cfg(test)]
    if let Some(hook) = press_hook {
        hook(PressHookAt::AfterView);
    }
    if let Some(capture) = capture.as_mut() {
        // A table carried across a device reopen is in place before any message is observed.
        capture.take_seed();
    }
    // The replay runs before the capture start, so a snapshot copied here holds each slot as it
    // stood at the press (G8 as amended 2026-12-16); the overrides are spent after it.
    let replayed = press_midi.replayed();
    if let Some((ticket, press)) = view.filter(|(ticket, _)| replayed != Some(*ticket))
        && let Some(boundaries) = &mut transport.boundaries
    {
        press_midi.kept_since(press, true, |arrival, event| boundaries.pressed(ticket.sequence(), arrival, event));
    }
    let window = press_midi.begin(view, &transport.record_start, transport.recording, capture.as_mut());
    // This look replayed a new ticket's ring, or begins a capture (its snapshot) for its owner.
    let mut fresh = press_midi.replayed() != replayed;
    if let Some(capture) = capture.as_mut() {
        let runs = capturing || window.is_some();
        fresh |= runs && capture.capturing() != Some(owner);
        capture.follow_capture_at(runs.then_some(owner), Some(press_midi.at_press()));
    }
    press_midi.retire();
    // K1 and K2 (option B): a stall inside this look is reported on the take it cost.
    press_midi.check_look(owner_ticket, fresh, capture.as_ref(), &transport.record_start);
    (window, owner_ticket)
}

/// Tests: increasing loop revisions for the SetLoop commands tests send (ADR 0066 section 4).
#[cfg(test)]
pub(crate) fn next_loop_revision() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[cfg(test)]
mod follow_audio_tests;
#[cfg(test)]
mod follow_baseline_tests;
#[cfg(test)]
mod follow_blocks;
#[cfg(test)]
mod follow_compensation_tests;
#[cfg(all(test, debug_assertions))]
mod follow_contention_tests;
#[cfg(test)]
mod follow_cycle_tests;
#[cfg(all(test, debug_assertions))]
mod follow_end_contention_tests;
#[cfg(test)]
mod follow_end_tests;
#[cfg(test)]
mod follow_external_tests;
#[cfg(test)]
mod follow_handover_tests;
#[cfg(test)]
mod follow_join_tests;
#[cfg(test)]
mod follow_order_tests;
#[cfg(test)]
mod follow_press_tests;
#[cfg(test)]
mod follow_rate_tests;
#[cfg(test)]
mod follow_record_tests;
#[cfg(test)]
mod follow_recovery_tests;
#[cfg(test)]
mod follow_replay_tests;
#[cfg(test)]
mod follow_session_tests;
#[cfg(all(test, debug_assertions))]
mod follow_slot_gate;
#[cfg(all(test, feature = "publish-test-hooks"))]
mod follow_slot_stop_tests;
#[cfg(all(test, debug_assertions))]
mod follow_slot_tests;
#[cfg(test)]
mod follow_spp_tests;
#[cfg(test)]
mod follow_step_tests;
#[cfg(test)]
mod follow_stop_tests;
#[cfg(test)]
mod follow_tests;
#[cfg(test)]
mod replay871;
#[cfg(test)]
mod tests;
