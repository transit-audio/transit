//! External MIDI output (#61): a dedicated thread owns every open output port and sends
//! timestamped events at their wall-clock instant.
//!
//! Two lock-free SPSC rings feed it, both preallocated before the producers run:
//!
//! * **playback** (audio thread): clip events of tracks with an external destination, stamped
//!   with the host time H at which the audio they belong with is presented, plus `Release`
//!   (loop wrap, locate) and `Stop` markers. Pushing is wait-free and never allocates; a full
//!   ring drops the event and counts it, keeping a reserve for releases.
//! * **echo** (MIDI ingress thread): live input on armed or monitored tracks with an external
//!   destination, forwarded as soon as the ingress worker pops it, never through the audio thread.
//!
//! The audio thread never calls into `transit-midi-io`; only this thread does. Control (Main)
//! sends the destination table and panics through a bounded channel and reads a status
//! snapshot. Timing model, safety rules and reconnects: `docs/contributing/knowledge/midi-output.md`.
use super::monitor::{Dir, MonitorEvent, Tap};
use crate::device_clock::HostOrigin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use transit_midi_io::{Direction, MidiIo, OutputHandle, PortInfo, PortKey, PortWatcher};
use transit_mix::WithheldWhy;
use transit_model::{MidiOutChannel, MidiOutPort, Session, TrackId};

/// Events each ring holds. At 3125 messages a second (a saturated DIN link) this is over a
/// second of backlog; playback renders at most a few blocks ahead of presentation.
pub const QUEUE: usize = 4096;
/// Ring slots only releases (note-offs, pedal-ups, Release/Stop markers) may use.
const RELEASE_RESERVE: usize = 256;
/// The most events waiting for their send instant; past it new non-release events are dropped.
const PENDING: usize = 4 * QUEUE;
const PORT_POLL: Duration = Duration::from_millis(250);
/// The thread sleeps until this long before a deadline and yields for the rest.
const SPIN_NS: u64 = 300_000;
/// A send this late against its deadline counts as late.
pub(in crate::player) const LATE_NS: u64 = 2_000_000;
/// The per-track deadline clamp (`Track::last`) never holds an event more than this past now, so
/// one bogus far-future stamp cannot hold back the rest of a track's playback.
const CLAMP_CAP_NS: u64 = 2_000_000_000;
/// Destinations in one table; tracks beyond it get no external output.
pub const MAX_DESTINATIONS: usize = 256;
/// Slots in the control queue to the output thread.
const CONTROL: usize = 64;
/// The most a note may sound late at the synth because its channel's state is still being restored
/// (ADR 0071 C2; the maintainer's first-note rulings 1 and 2: "a correctly sounding note within a
/// bounded delay", 6 ms "a provisional prototype threshold", to be settled by listening to 3, 6 and
/// 10 ms). Measured as heard lateness: the estimated instant the channel's last restoration byte has
/// left the port ([`WireRate`]) minus the note's deadline. Beyond it the note is withheld.
pub const RESTORE_BOUND_NS: u64 = 6_000_000;

/// How fast a port's bytes leave, for the estimate of when a restoration has reached the synth.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WireRate {
    /// A 5-pin DIN link (and any interface that drives one): 31.25 kbaud, ten bits a byte, 320 us.
    /// The default: no port is assumed faster than it.
    #[default]
    Din,
    /// A synth on its own USB MIDI connection: [`FAST_BYTE_NS`] a byte, an ASSUMED figure until the
    /// standalone hardware probe measures a real one.
    Fast,
}

/// ASSUMED, not measured: a USB full-speed MIDI class device carries at most 16 event packets (one
/// three-byte message each) per 1 ms frame, about 62.5 us a message, taken as 21 us a byte.
pub const FAST_BYTE_NS: u64 = 21_000;

impl WireRate {
    /// The time one byte takes to leave a port of this rate.
    #[must_use]
    pub const fn byte_ns(self) -> u64 {
        match self {
            WireRate::Din => 320_000,
            WireRate::Fast => FAST_BYTE_NS,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    /// A MIDI message for `track`.
    #[default]
    Message,
    /// A loop wrap or locate at `at_ns`: end every note the playback path holds (#47's rule;
    /// the next lap starts the notes that sound across its start again).
    Release,
    /// The transport stopped: drop scheduled playback, then release everything on every
    /// destination (note-offs, sustain off, All Notes Off per used channel).
    Stop,
    /// A controller chase message for `track` (ADR 0071 C2): restoration of the state in force at
    /// a start, locate or wrap, scheduled as playback. An ordinary message whatever its value (a
    /// pedal chased up never takes the release reserve). With `quiet` (a loop wrap) it is not sent
    /// when the port was last sent that value ([`transit_mix::SentState::holds`]).
    Restore { quiet: bool },
    /// The chase's bank and program group of the channel in `bytes[0]`'s low nibble, sent whole
    /// as its messages ([`transit_mix::BankProgram::messages`]); with `quiet`, decided against
    /// what the port was last sent at the group's send time.
    RestorePatch { quiet: bool, group: transit_mix::BankProgram },
    /// A note-on for `track` (in `bytes`) the audio side did not push: its channel's chase was still
    /// continuing in later blocks, beyond the bound ([`RESTORE_BOUND_NS`]). Reported, never sent; its
    /// note-off is not pushed either.
    Withheld { why: WithheldWhy },
    /// The state pushed so far for `track`, which became heard while playing (#888), is what its notes
    /// wait for; other tracks' do not.
    Opened,
    /// From `at_ns` on (as a `Release`'s) the audio side plays this plan: every event before this one
    /// in the ring is for the destinations of the plan before, every one after it for this plan's
    /// ([`crate::plan_bridge::MapBook::destinations`], #888).
    Plan(transit_mix::PlanGeneration),
    /// The bank and program groups of the zero-based channels `live` (one bit each) of the port of `track`
    /// are still to come, for a track that became heard or after a jump: a live bank select or program
    /// that arrives there after this waits for the group ([`opening`], #888), on the channels `clips` (all
    /// of them in `live` too) also playback's, until a later event for the same `port` (its key at the
    /// audio side) no longer names the channel.
    Banks { port: u64, clips: u16, live: u16 },
}

/// [`OutEvent::delay_ns`] of a restoration for a track that became heard while playing.
pub const YIELDS: u64 = 1;

impl Kind {
    /// A message for a track (playback's own, or the chase's restoration of it), as opposed to a
    /// release or Stop marker.
    #[must_use]
    pub fn for_track(self) -> bool {
        matches!(self, Kind::Message | Kind::Restore { .. } | Kind::RestorePatch { .. } | Kind::Withheld { .. })
    }
}

/// A track and port with a withheld note in a playing run (ADR 0071 C2): what the musician is told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WithheldOn {
    /// The playing run, counted by the output thread from its first event after a Stop.
    pub run: u64,
    pub track: TrackId,
    /// The port's index at the output thread (part of the report's identity) and its name; the name
    /// is empty for a track past the [`MAX_DESTINATIONS`] served, which has no port there.
    pub port: usize,
    pub label: String,
    /// The first withheld note's reason here; [`WithheldWhy::PatchRefused`], once it happens, in its place.
    pub why: WithheldWhy,
}

/// One entry of either ring. Copy and fixed size, so pushing never allocates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutEvent {
    pub kind: Kind,
    /// `TrackId.0` (unused for markers).
    pub track: u64,
    /// Host time H (the runtime's [`HostOrigin`]) the event belongs to, before the destination
    /// offset; 0 means "now". Echo events carry their arrival time and are sent at once. A
    /// `Release` carries P(R) of the wrap, before the mix's delay compensation.
    pub at_ns: u64,
    pub bytes: [u8; 3],
    pub len: u8,
    /// `Release` only: the mix's delay compensation A / r. A bare MIDI-out destination releases
    /// at `at_ns + delay_ns`, with its notes; one holding an External Instrument at `at_ns`
    /// (ADR 0020 decision 2). On an echo `Message` the same word is its route generation
    /// ([`Producer::echo_generation`], read before the route check): nonzero, and the output
    /// thread drops it when that track's echo was released since. 0 means untagged, always sent.
    /// On a restoration, [`YIELDS`]: it goes out behind everything else due on its port.
    pub delay_ns: u64,
}

impl OutEvent {
    #[must_use]
    pub fn message(&self) -> &[u8] {
        self.bytes.get(..usize::from(self.len).min(3)).unwrap_or(&[])
    }
    /// A restoration for a track that became heard while playing.
    fn yields(&self) -> bool {
        matches!(self.kind, Kind::Restore { .. } | Kind::RestorePatch { .. }) && self.delay_ns == YIELDS
    }
    fn protected(&self) -> bool {
        matches!(self.kind, Kind::Release | Kind::Stop | Kind::Plan(_) | Kind::Banks { .. })
            || (self.kind == Kind::Message && transit_midi_io::is_release(self.message()))
    }
}

#[derive(Default)]
struct Counters {
    sent: AtomicU64,
    /// Ring full (either producer).
    dropped: AtomicU64,
    /// A release that did not fit the ring: a note may hang until the next Stop.
    dropped_releases: AtomicU64,
    /// Sent more than [`LATE_NS`] after the deadline (a negative offset beyond the render-ahead,
    /// or a starved thread).
    late: AtomicU64,
    max_late_ns: AtomicU64,
    /// Events for a destination whose port is missing.
    unsent: AtomicU64,
    /// Sends from this thread while marked as an audio thread. Must stay 0.
    audio_thread_sends: AtomicU64,
    /// Echo events dropped because their route was revoked and released after the route check.
    stale_echo: AtomicU64,
    /// Echo route revocations so far; the echo route generation is this plus 1 (never 0).
    echo_revocations: AtomicU64,
    /// Note-ons not sent because their channel's restoration would have reached the synth more than
    /// [`RESTORE_BOUND_NS`] after them (their note-offs are not sent either), and the bank selects and
    /// programs whose bank did not come, with the notes behind them ([`opening`], [`refused`]).
    withheld: AtomicU64,
    /// Note-ons sent late within the bound, behind their channel's restoration.
    restore_late: AtomicU64,
    /// The largest such lateness, ns.
    max_restore_late_ns: AtomicU64,
}

/// The producing end of a ring: the audio thread's, or the ingress worker's for echo.
pub struct Producer {
    tx: rtrb::Producer<OutEvent>,
    counters: Arc<Counters>,
    /// Test seam: this many of the next restorations find the ring full, and room is there again after.
    #[cfg(test)]
    pub(in crate::player) refuse: usize,
    /// The same for the next bank select of a clip.
    #[cfg(test)]
    pub(in crate::player) refuse_bank: bool,
}

impl Producer {
    /// Wait-free; no allocation, lock or system call. False when dropped (and counted).
    pub fn push(&mut self, event: OutEvent) -> bool {
        let free = self.tx.slots();
        let room = if event.protected() { free > 0 } else { free > RELEASE_RESERVE };
        #[cfg(test)]
        let room = if self.refuse > 0 && matches!(event.kind, Kind::Restore { .. } | Kind::RestorePatch { .. }) {
            self.refuse -= 1;
            false
        } else if self.refuse_bank && matches!(event, OutEvent { kind: Kind::Message, bytes: [0xB0..=0xBF, 0 | 32, _], .. }) {
            self.refuse_bank = false;
            false
        } else {
            room
        };
        if room && self.tx.push(event).is_ok() {
            return true;
        }
        self.counters.dropped.fetch_add(1, Ordering::Relaxed);
        if event.protected() {
            self.counters.dropped_releases.fetch_add(1, Ordering::Relaxed);
        }
        false
    }

    /// The current echo route generation, nonzero. The ingress worker reads it before it checks
    /// a route and stamps the echo event with it (`OutEvent::delay_ns`): a revocation between that
    /// check and the push makes the event older than the release, and the output thread drops it.
    #[must_use]
    pub fn echo_generation(&self) -> u64 {
        self.counters.echo_revocations.load(Ordering::Acquire) + 1
    }
}

impl std::fmt::Debug for Producer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Producer").finish_non_exhaustive()
    }
}

/// One track's external destination, as control resolved it from the session.
#[derive(Clone, Debug, PartialEq)]
pub struct Destination {
    pub track: TrackId,
    pub port: MidiOutPort,
    pub channel: MidiOutChannel,
    /// Added to every playback event's instant (not to echo).
    pub offset_ns: i64,
    /// Live input is echoed (the track is armed or monitored). Going false ends what the echo
    /// holds; while false, echoed note-ons and pedal-downs are not sent.
    pub echo: bool,
    /// The mix silences the track (muted, in a muted group or on a muted VCA, or soloed out:
    /// [`transit_mix::external_silent_at`], the rule its clips follow, at the playhead): live input
    /// starts nothing on the port, while the key-ups and pedal-ups of what already sounds, and a
    /// controller's return to rest, still pass (ADR 0022 decision 2).
    pub silent: bool,
    /// The track holds an External Instrument: its playback is stamped without the mix's delay
    /// compensation, and so are its releases (ADR 0020 decision 2).
    pub device: bool,
}

impl Destination {
    /// Every active MIDI track of `session` with an external destination, as it is with the playhead at
    /// `at` (a Mute lane that reaches a track silences its live input while it is muted there).
    #[must_use]
    pub fn of_session(session: &Session, at: transit_time::Samples) -> Vec<Self> {
        let any_solo = transit_mix::any_solo(session);
        session
            .tracks
            .iter()
            .filter(|t| t.kind.is_midi() && !t.inactive)
            .filter_map(|t| match &t.midi_output {
                transit_model::MidiOutput::External { port, channel, .. } => Some(Self {
                    track: t.id,
                    port: port.clone(),
                    channel: *channel,
                    // Held at 0 on an External Instrument track (ADR 0020 decision 1).
                    offset_ns: (f64::from(t.midi_out_offset_ms()) * 1e6) as i64,
                    echo: t.mixer.record_arm || t.mixer.input_monitor,
                    silent: transit_mix::external_silent_at(session, t, any_solo, at),
                    device: t.external_instrument().is_some(),
                }),
                transit_model::MidiOutput::Internal => None,
            })
            .take(MAX_DESTINATIONS)
            .collect()
    }
}

/// What a track's destination is doing now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DestinationState {
    /// Waiting for the output thread's first look.
    Pending,
    /// The port is open.
    Connected,
    /// The port is not present (never was, or unplugged). Nothing is sent; it reopens when the
    /// port appears again.
    Missing,
    /// The port is present but would not open (another program may hold it).
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackOutput {
    pub track: TrackId,
    /// The port as the session names it.
    pub port: String,
    pub state: DestinationState,
}

/// The output side as the UI sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutputStatus {
    /// Output ports present at the thread's last poll.
    pub ports: Vec<PortInfo>,
    pub tracks: Vec<TrackOutput>,
    pub sent: u64,
    pub dropped: u64,
    pub dropped_releases: u64,
    pub late: u64,
    pub max_late_ns: u64,
    pub unsent: u64,
    pub audio_thread_sends: u64,
    /// Echo events dropped by route generation (a note-on that lost the race with a release).
    pub stale_echo: u64,
    /// Messages withheld and reported, not only note-ons. Note-ons: those that restoring their synth's
    /// state would have made later than [`RESTORE_BOUND_NS`] (ADR 0071 C2) or that the audio side held
    /// back (their note-offs are not sent either), and those whose program was not sent. And the bank
    /// selects and programs themselves whose bank did not come: given up, or refused at a limit.
    pub withheld: u64,
    /// The tracks and ports with a withheld note in the current playing run and the one before it
    /// (kept past Stop until the next run starts, so a report made just before Stop is still read).
    pub withheld_on: Vec<WithheldOn>,
    /// Note-ons sent late within the bound behind their channel's restoration, and the most late.
    pub restore_late: u64,
    pub max_restore_late_ns: u64,
    pub error: Option<String>,
}

impl OutputStatus {
    /// The state of `track`'s destination; `None` when it has none (internal) or the thread has
    /// not seen it yet.
    #[must_use]
    pub fn track(&self, track: TrackId) -> Option<&DestinationState> {
        self.tracks.iter().find(|t| t.track == track).map(|t| &t.state)
    }
}

enum Control {
    Destinations(Vec<Destination>),
    /// All notes off now on every open destination (Stop and the panic button, from Main).
    Panic,
    /// An echo route of this track was revoked: end every note and pedal its echo holds.
    /// `generation` is the route generation after the revocation: echo events of this track
    /// stamped with an older one are dropped.
    ReleaseEcho {
        track: TrackId,
        generation: u64,
    },
    /// End everything this track holds and drop its scheduled playback, then Sustain off and All
    /// Notes Off on its used channels (an External Instrument Measure that stopped early).
    ReleaseTrack(TrackId),
    /// The wire rate of each named port (a port not named is [`WireRate::Din`]).
    WireRates(Vec<(MidiOutPort, WireRate)>),
    /// The hosted transport sender's outputs ([`sync_host`]; the rest of its control is retained in
    /// [`Shared::mail`], never refused).
    /// The served sync outputs, and the configured sending outputs whose device is not connected.
    SyncOutputs(Vec<sync_host::SyncOutput>, Vec<MidiOutPort>),
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    finished: AtomicBool,
    /// A panic Main could not queue (control queue full): the thread honors it as soon as it
    /// drains, so Stop and All Notes Off always release.
    panic_pending: AtomicBool,
    /// `releases` holds echo releases Main could not queue.
    releases_pending: AtomicBool,
    /// `track_releases` holds track releases (Measure) Main could not queue, one per track.
    track_releases_pending: AtomicBool,
    track_releases: Mutex<Vec<u64>>,
    /// (track, generation) pairs, one per track (the newest generation). Main writes, the
    /// output thread swaps the vector out with its own preallocated one.
    releases: Mutex<Vec<(u64, u64)>>,
    /// Tests: holds the thread away from its queues, as a driver call that does not return would.
    #[cfg(any(test, feature = "test-hooks"))]
    stall: AtomicBool,
    #[cfg(any(test, feature = "test-hooks"))]
    stalled: AtomicBool,
    /// Ports, tracks, error, and the MIDI Monitor's output port names indexed by the port id its
    /// events carry (#91): one lock for the whole snapshot.
    status: Mutex<(Vec<PortInfo>, Vec<TrackOutput>, Option<String>, Vec<String>, Vec<WithheldOn>)>,
    /// The hosted transport sender's state ([`sync_host`]).
    sync: Mutex<sync_host::SyncStatus>,
    /// This output worker's instance, unique in the process: it scopes the sender's guard request
    /// revisions and holds sync port leases ([`sync_link`]).
    instance: u64,
    /// The sender's control retained for the worker ([`sync_link::Mail`]); `mail_pending` says it
    /// holds something.
    mail: Mutex<sync_link::Mail>,
    mail_pending: AtomicBool,
    /// The host's reset fence: the newest session reset generation it admitted
    /// ([`sync::Sender::fenced`], [`Out::sync_fence`]).
    reset_fence: Arc<AtomicU64>,
}

/// Control's handle (Main). Dropping it stops the thread, which first releases every held note
/// on every open port; the drop waits briefly for that and never joins a stuck driver.
pub struct Out {
    control: SyncSender<Control>,
    receive: Option<Receiver<Control>>,
    rings: Option<(rtrb::Consumer<OutEvent>, rtrb::Consumer<OutEvent>)>,
    counters: Arc<Counters>,
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
    last: Option<Vec<Destination>>,
    /// The sync outputs last sent ([`Out::sync_outputs`]).
    /// The served sync outputs and the absent ones last handed to the worker.
    sync_last: Option<(Vec<sync_host::SyncOutput>, Vec<MidiOutPort>)>,
    /// The newest stopped position handed to the worker: (reset generation, revision).
    sync_stopped_last: Option<(u64, u64)>,
    /// The idle tempo last handed to the worker.
    sync_idle_last: Option<f64>,
    /// The wire rates last handed to the worker ([`Out::wire_rates`]).
    wire_last: Option<Vec<(MidiOutPort, WireRate)>>,
    error: Option<String>,
    monitor: Option<Tap>,
}

impl std::fmt::Debug for Out {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Out").field("running", &self.thread.is_some()).finish_non_exhaustive()
    }
}

impl Out {
    /// Main, before any producer runs: the handle, the audio thread's producer and the ingress
    /// worker's echo producer. Nothing is sent until [`Out::start`].
    #[must_use]
    pub fn new() -> (Self, Producer, Producer) {
        let counters = Arc::new(Counters::default());
        let (playback_tx, playback_rx) = rtrb::RingBuffer::new(QUEUE);
        let (echo_tx, echo_rx) = rtrb::RingBuffer::new(QUEUE);
        let (control, receive) = mpsc::sync_channel(CONTROL);
        static INSTANCES: AtomicU64 = AtomicU64::new(0);
        let shared = Shared {
            releases: Mutex::new(Vec::with_capacity(MAX_DESTINATIONS)),
            track_releases: Mutex::new(Vec::with_capacity(MAX_DESTINATIONS)),
            instance: INSTANCES.fetch_add(1, Ordering::Relaxed) + 1,
            ..Shared::default()
        };
        (
            Self {
                control,
                receive: Some(receive),
                rings: Some((playback_rx, echo_rx)),
                counters: Arc::clone(&counters),
                shared: Arc::new(shared),
                thread: None,
                last: None,
                sync_last: None,
                sync_stopped_last: None,
                sync_idle_last: None,
                wire_last: None,
                error: None,
                monitor: None,
            },
            Producer {
                tx: playback_tx,
                counters: Arc::clone(&counters),
                #[cfg(test)]
                refuse: 0,
                #[cfg(test)]
                refuse_bank: false,
            },
            Producer {
                tx: echo_tx,
                counters,
                #[cfg(test)]
                refuse: 0,
                #[cfg(test)]
                refuse_bank: false,
            },
        )
    }

    /// Gives the thread the MIDI Monitor's output tap (#91). Before [`Out::start`].
    pub fn set_monitor(&mut self, tap: Tap) {
        self.monitor = Some(tap);
    }

    /// The names of the ports the thread has used, indexed by the monitor's port id.
    #[must_use]
    pub fn port_labels(&self) -> Vec<String> {
        self.shared.status.lock().map(|s| s.3.clone()).unwrap_or_else(|p| p.into_inner().3.clone())
    }

    /// Starts the output thread on `io`, timing against `origin` (the runtime's host clock).
    pub fn start(&mut self, io: MidiIo, origin: HostOrigin) -> std::io::Result<()> {
        let (Some(receive), Some((playback, echo))) = (self.receive.take(), self.rings.take()) else {
            return Ok(());
        };
        let counters = Arc::clone(&self.counters);
        let shared = Arc::clone(&self.shared);
        let monitor = self.monitor.take();
        #[cfg(any(test, feature = "test-hooks"))]
        let clock = stepped::installed();
        #[cfg(any(test, feature = "test-hooks"))]
        let attach = clock.clone();
        let thread = std::thread::Builder::new().name("transit-midi-out".into()).spawn(move || {
            let mut worker = Worker::new(io, origin, receive, playback, echo, counters, Arc::clone(&shared));
            worker.monitor = monitor;
            #[cfg(any(test, feature = "test-hooks"))]
            {
                worker.clock = clock;
            }
            worker.run();
            drop(worker);
            shared.finished.store(true, Ordering::Release);
        });
        match thread {
            Ok(thread) => {
                #[cfg(any(test, feature = "test-hooks"))]
                if let Some(clock) = attach {
                    clock.attach(thread.thread().clone());
                }
                self.thread = Some(thread);
                Ok(())
            }
            Err(error) => {
                self.error = Some(error.to_string());
                Err(error)
            }
        }
    }

    /// Sends the destination table when it changed. Control side, non-blocking.
    pub fn configure(&mut self, destinations: Vec<Destination>) {
        if self.last.as_ref() == Some(&destinations) {
            return;
        }
        match self.control.try_send(Control::Destinations(destinations.clone())) {
            Ok(()) => {
                self.last = Some(destinations);
                self.wake();
            }
            // Full: try again at the next service; the thread drains the queue every millisecond.
            Err(_) => self.error = Some("MIDI output control queue is full".into()),
        }
    }

    /// Ends every note and pedal live input holds on `track`'s destination. Main calls it when
    /// it revokes an echo route, since the key-up can no longer arrive.
    pub fn release_echo(&self, track: TrackId) {
        // The new generation first: echo events checked against the old route and pushed after
        // the release are older than it and get dropped.
        let generation = self.counters.echo_revocations.fetch_add(1, Ordering::AcqRel) + 2;
        if self.control.try_send(Control::ReleaseEcho { track, generation }).is_ok() {
            self.wake();
            return;
        }
        // The queue is full of unprocessed updates (the thread is stuck in a driver). The release
        // is not skipped: it stays pending per track and the thread honors it as soon as it
        // drains. The warning is for the diagnostic log; this is Main, not an RT thread.
        log::warn!("MIDI output control queue is full; echo release for track {} is pending until the thread drains", track.0);
        {
            let mut releases = self.shared.releases.lock().unwrap_or_else(PoisonError::into_inner);
            match releases.iter_mut().find(|(t, _)| *t == track.0) {
                Some(entry) => entry.1 = entry.1.max(generation),
                None => releases.push((track.0, generation)),
            }
            self.shared.releases_pending.store(true, Ordering::Release);
        }
        self.wake();
    }

    /// Ends everything `track` holds on its destination (both origins), drops its scheduled
    /// playback and sends Sustain off and All Notes Off on the channels it used. Main calls it when
    /// a Measure stops early (Cancel, a device loss), since the audio thread may not run again.
    /// Never skipped: with the control queue full it stays pending per track and the thread
    /// honors it as soon as it drains.
    pub fn release_track(&self, track: TrackId) {
        if self.control.try_send(Control::ReleaseTrack(track)).is_ok() {
            self.wake();
            return;
        }
        log::warn!("MIDI output control queue is full; release for track {} is pending until the thread drains", track.0);
        {
            let mut pending = self.shared.track_releases.lock().unwrap_or_else(PoisonError::into_inner);
            if !pending.contains(&track.0) {
                pending.push(track.0);
            }
            self.shared.track_releases_pending.store(true, Ordering::Release);
        }
        self.wake();
    }

    /// The wire rate of each named port, for the restoration estimate ([`WireRate`]); a port not
    /// named is DIN. A list equal to the last one handed over sends nothing, so the host may hand
    /// it every frame. Control side, non-blocking (full: kept as it was, the error says so, and the
    /// next call tries again).
    pub fn wire_rates(&mut self, rates: Vec<(MidiOutPort, WireRate)>) {
        if self.wire_last.as_ref() == Some(&rates) {
            return;
        }
        match self.control.try_send(Control::WireRates(rates.clone())) {
            Ok(()) => {
                self.wire_last = Some(rates);
                self.wake();
            }
            Err(_) => self.error = Some("MIDI output control queue is full".into()),
        }
    }

    /// All notes off on every open destination, now. Never skipped: with the control queue full
    /// it stays pending and the thread honors it as soon as it drains.
    pub fn panic(&self) {
        if self.control.try_send(Control::Panic).is_err() {
            log::warn!("MIDI output control queue is full; all notes off is pending until the thread drains");
            self.shared.panic_pending.store(true, Ordering::Release);
        }
        self.wake();
    }

    fn wake(&self) {
        if let Some(thread) = &self.thread {
            thread.thread().unpark();
        }
    }

    #[must_use]
    pub fn status(&self) -> OutputStatus {
        let (ports, tracks, error, _, withheld_on) = self.shared.status.lock().map(|s| s.clone()).unwrap_or_else(|p| p.into_inner().clone());
        let c = &self.counters;
        OutputStatus {
            ports,
            tracks,
            sent: c.sent.load(Ordering::Relaxed),
            dropped: c.dropped.load(Ordering::Relaxed),
            dropped_releases: c.dropped_releases.load(Ordering::Relaxed),
            late: c.late.load(Ordering::Relaxed),
            max_late_ns: c.max_late_ns.load(Ordering::Relaxed),
            unsent: c.unsent.load(Ordering::Relaxed),
            audio_thread_sends: c.audio_thread_sends.load(Ordering::Relaxed),
            stale_echo: c.stale_echo.load(Ordering::Relaxed),
            withheld: c.withheld.load(Ordering::Relaxed),
            withheld_on,
            restore_late: c.restore_late.load(Ordering::Relaxed),
            max_restore_late_ns: c.max_restore_late_ns.load(Ordering::Relaxed),
            error: error.or_else(|| self.error.clone()),
        }
    }

    /// The thread has exited (after its final releases).
    #[must_use]
    pub fn finished(&self) -> bool {
        self.shared.finished.load(Ordering::Acquire)
    }

    /// Tests: hold the output thread at the top of its loop (before it takes its queues or
    /// publishes its status) or let it go. Armed before [`Self::start`], the thread publishes
    /// nothing, not even its first status, until it is let go.
    #[cfg(any(test, feature = "test-hooks"))]
    pub(in crate::player) fn stall(&self, on: bool) {
        self.shared.stall.store(on, Ordering::Release);
    }

    /// Tests: the output thread is held at the top of its loop ([`Self::stall`]).
    #[cfg(feature = "test-hooks")]
    pub(in crate::player) fn stalled(&self) -> bool {
        self.shared.stalled.load(Ordering::Acquire)
    }
}

impl Drop for Out {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.wake();
        // Let the final releases go out before the process can exit; never wait on a stuck
        // driver for long, and never join it.
        let deadline = Instant::now() + Duration::from_millis(500);
        while self.thread.is_some() && !self.finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        if self.finished()
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        }
    }
}

/// Which ring an event came from: wraps release only what playback holds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Playback,
    Echo,
}

#[derive(Clone, Copy)]
struct Pending {
    deadline: u64,
    /// The musical deadline: `deadline` as first scheduled. A note waiting for its channel's
    /// restoration from another track (and what follows it on its track) is scheduled again behind
    /// that restoration; its lateness is still measured from here.
    due: u64,
    /// Scheduled again once behind a restoration: never again (withheld if still waiting).
    waited: bool,
    seq: u64,
    /// `seq` when first scheduled, kept when scheduled again behind a restoration: the order events
    /// arrived from the rings in.
    arrival: u64,
    /// Of a bank and program group that was waited for before it came ([`Kind::Banks`]), since when; 0:
    /// it was not ([`Pending::since`]). Of a message, not 0: it was played live, and its route ended
    /// while it waited ([`Worker::end_echo`]).
    awaited: u64,
    origin: Origin,
    event: OutEvent,
}

impl Pending {
    /// A bank select or program that arrived after this waits for this bank and program group.
    fn since(&self) -> u64 {
        if self.awaited == 0 { self.arrival } else { self.awaited }
    }
}

struct Port {
    /// The key as the session names it (by name, and id when there is one).
    key: PortKey,
    label: String,
    handle: Option<OutputHandle>,
    state: DestinationState,
    /// Channels sent on since the port opened: All Notes Off goes to these.
    used: u16,
    /// The session names a port of another backend (a session from another OS): never opened.
    foreign: bool,
    /// What the device was last successfully sent, per channel and controller (ADR 0071 C2, quiet
    /// wraps): recorded after each successful send in this thread's send order, whatever sent it,
    /// and cleared when the device's state becomes unknown (Stop, the port lost or opened again).
    sent: transit_mix::SentState,
    /// How fast this port's bytes leave ([`WireRate`]).
    rate: WireRate,
    /// The estimated instant every byte sent so far has left the port.
    wire_free: u64,
    /// Per channel, the estimated instant the latest restoration message sent there has left the
    /// port: a note-on due before it waits for it, within [`RESTORE_BOUND_NS`].
    ready: [u64; 16],
    /// For each of [`PEDALS`] the channels the device was last sent it down on. Kept when the port is
    /// lost, for a synth behind it may go on holding it: it goes up when the port opens again.
    down: [u16; PEDALS.len()],
}

/// A destination's held state, per origin: the open note-ons per channel and key (an off closes
/// one, so a key struck twice before its first off still counts one open note, #292), and for each of
/// [`PEDALS`] the channels it is down on.
#[derive(Clone, Copy)]
struct Held {
    notes: [[[u8; 128]; 16]; 2],
    pedals: [[u16; PEDALS.len()]; 2],
}

impl Default for Held {
    fn default() -> Self {
        Held { notes: [[[0; 128]; 16]; 2], pedals: [[0; PEDALS.len()]; 2] }
    }
}

/// The controllers that stay down until their writer lifts them: sustain, sostenuto, soft and hold 2.
pub(in crate::player) const PEDALS: [u8; 4] = [64, 66, 67, 69];

/// Which of [`PEDALS`] `message` moves.
pub(in crate::player) fn pedal(message: &[u8]) -> Option<usize> {
    match *message {
        [status, number, _] if status & 0xF0 == 0xB0 => PEDALS.iter().position(|p| *p == number),
        _ => None,
    }
}

impl Held {
    /// Whether what came from `origin` holds the pedal `message` moves down on `channel`.
    fn holds_pedal(&self, origin: usize, message: &[u8], channel: usize) -> bool {
        let down = self.pedals.get(origin).zip(pedal(message)).and_then(|(of, p)| of.get(p));
        down.is_some_and(|on| on & (1 << channel) != 0)
    }
}

struct Track {
    /// What events name it by: the track's id, or for the place it left while playing a key of its own
    /// ([`Worker::leave`]).
    key: u64,
    destination: Destination,
    port: usize,
    held: Held,
    /// Channels this track sent on: a destination change ends notes only on these, so another
    /// track sharing the port keeps playing.
    used: u16,
    /// The latest deadline of playback queued for this track. A playback event is never
    /// scheduled before it: when the mix's delay compensation A drops during playback (a latent
    /// insert removed, a manual latency lowered, another device's port lost), a note-off stamped
    /// with the new A would otherwise fall due before its note-on stamped with the old one, and
    /// the synth would hold the note. Events bunch at the old instant instead, for at most the
    /// drop in A. Reset by Stop, Panic and a destination change; set by a wrap or locate release.
    last: u64,
    /// The instant a note of this track waits until behind a shared channel's restoration
    /// ([`Worker::wait_for`]): its later arrivals are scheduled no earlier (so a note-off never
    /// overtakes it), but keep their own musical deadline (`Pending::due`), which the bound is
    /// measured from. Reset with `last`.
    hold: u64,
    /// The oldest echo route generation still accepted: raised by an echo release.
    echo_floor: u64,
    /// Playback note-ons withheld (beyond [`RESTORE_BOUND_NS`]) per channel and key whose note-off
    /// has not come yet: that note-off is dropped. Cleared with what playback holds.
    withheld: [[u8; 128]; 16],
    /// The arrival of the latest restoration its notes wait for ([`Kind::Opened`]).
    opened: u64,
    /// As [`Port::ready`], for what this track's openings restored.
    ready: [u64; 16],
}

struct Worker {
    io: MidiIo,
    origin: HostOrigin,
    receive: Receiver<Control>,
    playback: rtrb::Consumer<OutEvent>,
    echo: rtrb::Consumer<OutEvent>,
    counters: Arc<Counters>,
    shared: Arc<Shared>,
    watcher: Option<PortWatcher>,
    last_poll: Option<Instant>,
    ports: Vec<Port>,
    tracks: Vec<Track>,
    pending: Vec<Pending>,
    /// Restorations that yield, due and not sent yet, and the playback that waits for them, each in
    /// order ([`opening`]).
    owed: Vec<opening::Owed>,
    waiting: Vec<opening::Waiting>,
    /// The channels whose bank and program group is still to come ([`Kind::Banks`]).
    banks: Vec<opening::BankToCome>,
    /// The channels a bank select, a program or a group of them was refused for ([`refused`]).
    refused: Vec<refused::Refused>,
    seq: u64,
    /// The destinations control asked for last, and the plan whose destinations `tracks` holds
    /// (`None`: no plan was announced, `tracks` follows control; [`table`]).
    requested: Option<Vec<Destination>>,
    plan: Option<transit_mix::PlanGeneration>,
    /// Places left while playing, so far: each gets its own key.
    left: u64,
    error: Option<String>,
    dirty: bool,
    /// Preallocated stand-in for `Shared::releases`, swapped with it so honoring a pending
    /// release never allocates.
    releases: Vec<(u64, u64)>,
    /// The same for `Shared::track_releases`.
    track_releases: Vec<u64>,
    /// The MIDI Monitor's output ring (#91): every successful send is copied here.
    monitor: Option<Tap>,
    /// Tests: the scheduler's clock, stepped by the test (`None`: the host clock), so a test of
    /// what is due when drives the scheduler, on this thread or synchronously, without the wall
    /// clock (#423, E49, E81). See [`stepped`].
    #[cfg(any(test, feature = "test-hooks"))]
    clock: Option<stepped::MidiClock>,
    /// The hosted transport sender (ADR 0043 section 5, installment 1d).
    sync: sync_host::SyncHost,
    /// The wire rate of each port named by control ([`Control::WireRates`]).
    rates: Vec<(MidiOutPort, WireRate)>,
    /// (run, track, port index, reason) with a withheld note, one entry each per run: the current
    /// run's and the one before it ([`OutputStatus::withheld_on`]).
    withheld_on: Vec<(u64, u64, usize, WithheldWhy)>,
    /// The playing run (see [`WithheldOn::run`]), and whether a Stop ended it.
    run: u64,
    stopped: bool,
}

mod opening;
mod refused;
mod restore;
pub mod sync;
pub mod sync_host;
mod sync_link;
mod table;
mod worker;

/// A playback ring with no thread behind it, for tests of what the audio thread pushes. Note-ons
/// need more than the release reserve free.
#[cfg(test)]
pub(super) fn test_ring(capacity: usize) -> (Producer, rtrb::Consumer<OutEvent>) {
    let (tx, rx) = rtrb::RingBuffer::new(capacity);
    (Producer { tx, counters: Arc::default(), refuse: 0, refuse_bank: false }, rx)
}

#[cfg(any(test, feature = "test-hooks"))]
pub(in crate::player) mod stepped;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(in crate::player) mod wire;
