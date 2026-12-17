//! The SoundCraft command engine.
//!
//! Every user-visible action is a registered command ([`cmd::CommandSpec`]): menus, shortcuts, the
//! CLI, the JSON control channel and MCP all dispatch the same commands by id with JSON params.
//! The engine owns the [`Session`] behind an `Arc` (copy-on-write), so undo snapshots are cheap.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod autosave;
pub mod capabilities;
pub mod catalog;
pub mod catalog_more;
pub mod clip_group_file;
pub mod cmd;
pub mod demo;
pub mod device_pages;
mod dirty;
pub mod edit;
pub mod emergency;
pub mod file_access;
pub mod file_tags;
mod gesture;
pub mod import;
pub mod inspect;
pub mod io;
pub mod kept;
pub mod kept_pass;
pub mod locks;
pub mod midi_journal;
pub mod midi_take;
mod midi_undo;
pub mod notice;
pub(crate) mod orphan_takes;
pub mod path_latency;
mod plugin_hosts;
pub mod presets;
pub(crate) mod press_lead;
mod punch_edges;
pub mod recording_notice;
pub mod retime;
pub mod score;
pub mod slice_detect;
pub mod step_input;
pub mod take_laps;
pub(crate) mod take_origin;
pub mod take_placement;
pub mod takes;
pub mod tempo_lock;
pub mod zone_read;

use serde_json::{Value, json};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use transit_model::{Clip, Session, TrackId, ZoomState};
use transit_time::Samples;

pub use capabilities::Capabilities;
pub use cmd::{CommandInfo, CommandSpec, command_specs, find_command};
pub use dirty::{STATE_NOISE_BYTES_PER_POSITION, STATE_NOISE_MAX_POSITIONS};
pub use plugin_hosts::{PLUGIN_HOST_SHUTDOWN_BOUND, PluginHostsShutdown, begin_shutdown_plugin_hosts, shutdown_plugin_hosts};
pub use tempo_lock::TempoLock;
pub use transit_model as model;
pub use transit_plugin_host::Waiting as PluginHostWaiting;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum EngineError {
    #[error("unknown command `{0}`")]
    UnknownCommand(String),
    #[error("`{0}` is not available: {1}")]
    Disabled(String, String),
    #[error("bad parameters for `{0}`: {1}")]
    BadParams(String, String),
    #[error("{0}")]
    Io(String),
    #[error("internal error in `{0}`: {1}")]
    Internal(String, String),
    #[error("Track is frozen; unfreeze to edit")]
    TrackFrozen,
    /// A tempo-map change refused while a take is engaged or a real-time render runs (ADR 0066
    /// rule 1.10). `again`: a later step of a merged gesture whose refusal was already said.
    #[error("{}", .lock.text())]
    TempoLocked { lock: TempoLock, again: bool },
    /// A refusal whose text is the whole message, for the status line (ADR 0028 decision 19).
    #[error("{0}")]
    Refused(String),
}

/// A placement over a locked clip (#819) is refused with the notice naming the track as the whole
/// message, as the status line shows the other refusals.
impl From<edit::LockedDestination> for EngineError {
    fn from(why: edit::LockedDestination) -> Self {
        EngineError::Refused(why.to_string())
    }
}

pub type Result<T> = std::result::Result<T, EngineError>;

/// Requests for the transport/audio engine, drained by the host app each frame.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum TransportRequest {
    /// Stop the old session's transport without applying stop-time edits to the new document.
    ResetSession,
    Play,
    /// Play at exactly this position, preserving Cycle without pre-roll or cursor substitution.
    PlayExact(Samples),
    Stop,
    TogglePlay,
    Record,
    Locate(Samples),
    PlaySelection,
    Pause,
    HalfSpeed,
    Scrub(Samples),
    AllNotesOff,
}

/// Snapshot of the transport reported back by the host (playback position etc.).
#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize)]
pub struct TransportStatus {
    pub playing: bool,
    pub recording: bool,
    /// The render position (ADR 0072 definition 1): scheduling, recording, meters and the
    /// metronome pulse read it.
    pub position: Samples,
    /// The heard position while playing (ADR 0072 rules 2.12 and 2.14): where the playhead is
    /// drawn, the position of Main's audio leaving the converter, through the document's tempo
    /// map. `None` when the host has no playing heard record (no Player, the simulated transport,
    /// the step a start straddles); readers then use `position`.
    #[serde(rename = "heard_position")]
    pub heard: Option<Samples>,
}

impl TransportStatus {
    /// Where a command "at the playhead" acts while playing (ADR 0072 section 3): the drawn
    /// playhead, the heard position, else the render position.
    #[must_use]
    pub fn playhead(&self) -> Samples {
        self.heard.unwrap_or(self.position)
    }
}

/// Clipboard contents: per-track clip copies relative to the copied range start.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Clipboard {
    pub length: Samples,
    pub tracks: Vec<Vec<Clip>>,
    pub automation: Vec<Vec<transit_model::AutomationLane>>,
    /// Copy Special › Clip Gain: per track, (offset from the copied range start, dB) breakpoints.
    pub clip_gain: Vec<Vec<(Samples, f32)>>,
    /// Copy Special › Clip Effects: clip-effect settings (`param` → value) of the first copied clip.
    pub clip_effects: Vec<(String, f64)>,
    /// Markers inside the copied range (starts relative to it), for Paste Special › Merge Markers.
    pub markers: Vec<transit_model::MemoryLocation>,
    /// How far the copied range started after a grid line; Relative Grid pastes keep it.
    pub grid_offset: Samples,
    /// Copy Special › Automation: pasting it leaves the clips alone, in Shuffle mode too.
    pub automation_only: bool,
}

impl Clipboard {
    /// An empty clipboard for material copied from `range`.
    pub fn of_range(s: &Session, range: transit_time::Range) -> Clipboard {
        let line = s.edit.grid.line_at_or_before(range.start, s.sample_rate, &s.tempo, s.frame_rate);
        Clipboard { length: range.len(), grid_offset: range.start.saturating_sub(line), ..Clipboard::default() }
    }

    /// Drops what only means something in the session it was copied from (#476). Audio clips name
    /// a source of that session's pool, so a paste into another document would place clips that
    /// are silent or play a different sound; the copy is one unit, so all its clips go, and Paste
    /// answers as for an empty clipboard. Everything else is stored as values and pastes the same
    /// anywhere: MIDI clips (notes in ticks), automation points, clip gain, clip effects, markers.
    pub fn forget_session_sources(&mut self) {
        let audio = self.tracks.iter().flatten().any(|c| matches!(c.content, transit_model::ClipContent::Audio { .. }));
        if audio {
            self.tracks.clear();
        }
        // The numbers of a clip group, a loop and a take are the old session's: a later Group or
        // Loop in the new one can reuse them and would pull the pasted clips in (#479).
        for clip in self.tracks.iter_mut().flatten() {
            clip.group = None;
            clip.loop_id = None;
            clip.take = None;
        }
    }
}

/// A tempo change being dragged (see `execute_merged`): the document the gesture started from,
/// the document its last step left, and the journal length after that step.
struct TempoGesture {
    key: String,
    source: Arc<Session>,
    result: Arc<Session>,
    journal_len: usize,
}

/// The document and its history at one moment, to put back when a composite edit fails part way
/// ([`Engine::checkpoint`], [`Engine::roll_back`]). Only these: it is not a transaction over every
/// engine field (the command log and other command bookkeeping are outside it).
pub(crate) struct Checkpoint {
    doc: Arc<Session>,
    undo: Vec<HistoryEntry>,
    redo: Vec<HistoryEntry>,
    undo_pushes: u64,
    merge_key: Option<String>,
    dirty: bool,
}

#[derive(Debug, Clone)]
struct HistoryEntry {
    label: String,
    doc: Arc<Session>,
    /// Hosted plug-in slots whose stored state this step loaded (issue #68): undoing or redoing
    /// it asks the UI to load the stored state into the live instance.
    states: Vec<(TrackId, usize)>,
    /// This machine's controller profile as the step changed it (a mapping moved between the
    /// session and the profile): undoing or redoing the step changes the profile back or again.
    profile: Vec<midi_undo::ProfileEdit>,
}

/// An armed MIDI Learn: the next controller message becomes a mapping of `target` in `scope`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearnArm {
    pub target: transit_model::ControlTarget,
    pub scope: transit_model::Scope,
}

/// Engine state: the document, history, clipboard and transport plumbing.
pub struct Engine {
    pub path_latency: path_latency::PathLatency,
    doc: Arc<Session>,
    undo: Vec<HistoryEntry>,
    redo: Vec<HistoryEntry>,
    /// Undo steps pushed since creation; unlike the history length it still counts at `history_limit`.
    undo_pushes: u64,
    pub history_limit: usize,
    /// Commands write it with [`Engine::set_clipboard`], so a refused command leaves it as it was.
    pub clipboard: Clipboard,
    /// The clipboard as it was before the command running now replaced it ([`Engine::set_clipboard`]).
    clipboard_before: Option<Clipboard>,
    /// How many commands are running, one inside another ([`Engine::execute_unspared`]).
    exec_depth: u32,
    pub transport_requests: Vec<TransportRequest>,
    pub transport: TransportStatus,
    /// The capabilities a host attached (ADR 0062 section 8); `None`: computed from `transport`.
    pub capabilities: Option<Capabilities>,
    /// Command journal (id, params) for macro recording / agents.
    pub journal: Vec<(String, Value)>,
    /// Path of the session file, if saved.
    pub path: Option<String>,
    /// Revision counter; bumps on every document change but zoom/scroll (UI caches key on it).
    pub revision: u64,
    dirty: bool,
    /// The document as last opened or saved, for `is_dirty`.
    saved: Arc<Session>,
    /// `is_dirty` as of a revision.
    dirty_at: Cell<(u64, bool)>,
    /// A hosted plug-in said its own state changed since the session was opened or saved
    /// ([`Engine::mark_plugin_state_changed`], issue #574).
    plugin_state_changed: bool,
    /// How many plug-in state-change notices arrived (issue #574: the timed read tells a plug-in
    /// that changed on its own from one that said so).
    plugin_notices: u64,
    /// The learned varying bytes of hosted devices' states, by (track, uid) (`dirty.rs`).
    state_noise: dirty::NoiseMap,
    /// Gesture key for undo coalescing (see `execute_merged`).
    merge_key: Option<String>,
    /// The key every merged gesture takes while held (see `hold_merge`).
    merge_hold: Option<String>,
    /// The tempo gesture in progress, so each step retimes from the gesture's start.
    tempo_gesture: Option<TempoGesture>,
    /// While a gesture step runs: the document its retime converts from.
    retime_base: Option<Arc<Session>>,
    /// Set by a command that retimed material for a tempo change.
    retimed: bool,
    /// The merged gesture whose tempo refusal was said ([`tempo_lock`]).
    tempo_refused: Option<String>,
    /// Messages for the UI status line / agents.
    pub messages: Vec<String>,
    /// Messages pushed since creation; unlike `messages.len()` it still counts once the list is full.
    message_pushes: u64,
    /// Take files placed with a last lap too short to be a take (#634), counted since creation:
    /// exact however many messages the 100-entry list has dropped since.
    short_laps: u64,
    /// What the engine said to the musician as notices (`notice`; recording outcomes first).
    notices: notice::NoticeLog,
    /// Ordinals given to recording passes without an identity, for their notices' occurrence.
    local_passes: u64,
    /// The edit selection (range, tracks) before the last change, for Restore Last Selection.
    /// Kept out of the document so selecting never marks the session modified.
    pub last_selection: Option<(transit_time::Range, Vec<TrackId>)>,
    /// Audio imports being prepared on worker threads (L30); emptied when the session is replaced.
    pub imports: import::Imports,
    /// This machine's I/O paths for the open audio device (ADR 0015). Per machine, not part of
    /// the document: editing it neither dirties the session nor makes an undo step.
    io: transit_model::IoMap,
    io_revision: u64,
    /// The controller profile: MIDI Learn mappings for this machine (ADR 0028), saved by the host
    /// in its preferences. Not part of the document: editing it neither dirties the session nor
    /// makes an undo step.
    midi_profile: transit_model::MappingSet,
    midi_transport: transit_model::TransportProfiles,
    midi_profile_revision: u64,
    /// The control a MIDI Learn is waiting to map (the host arms the ingress worker and answers
    /// the next candidate with `midi.map`). Not part of the document.
    learn: Option<LearnArm>,
    command_targets: cmd::CommandTargets,
    transient_cache: cmd::TransientCache,
    /// The `acid` tempo of each slice loop file read so far (not part of the document).
    acid_cache: cmd::AcidCache,
    plugin_discovery: cmd::PluginDiscovery,
    /// The outputs each live instrument declares (ADR 0068), told by the host; per machine, never
    /// part of the document (`Engine::set_plugin_outputs`).
    plugin_outputs: cmd::PluginOutputs,
    /// Sampler slice detection candidates (one per track); never part of the document.
    pub(crate) slice_candidates: slice_detect::Candidates,
    /// Hosted plug-in slots whose stored state an undo or redo changed (issue #68: a preset load
    /// undone), for the UI to load into the live instances ([`Engine::take_state_restores`]).
    state_restores: Vec<(TrackId, usize)>,
    /// Slots the command running now loaded a state into ([`Engine::mark_state_load`]); its undo
    /// step takes them.
    state_marks: Vec<(TrackId, usize)>,
    /// The profile changes the command running now made that its undo step takes
    /// ([`Engine::note_profile_edit`]).
    profile_marks: Vec<midi_undo::ProfileEdit>,
    /// The machine's Middle C setting for text a command writes for a person (ADR 0051 decision
    /// 5): the app sets it from `ui.json` at startup and on every `options.middle_c`. Only
    /// `note_name` calls that build message text read it; no parser does, and no result field
    /// carries a name. Not in the session, not in undo.
    message_middle_c: transit_midi::MiddleC,
    /// Kept-pass identities a test injected, minted in order before any random one ([`kept_pass`]).
    pass_ids: std::collections::VecDeque<transit_model::PassId>,
}

/// Logs the routing loops a document holds as it is opened (an older file: the mix renders it
/// with each loop's feedback edge dropped). Control side only, never the audio thread.
fn log_route_loops(s: &Session) {
    let g = s.route_graph();
    for l in g.layering().loops {
        log::warn!("session `{}`: routing loop {}; it plays without its feedback edge", s.name, l.describe(s));
    }
}

impl Default for Engine {
    fn default() -> Self {
        Engine::new(Session::default())
    }
}

/// Why no measurement runs or is stored through the open input: it has no identity (two connected
/// input devices share its name, cpal), so a figure could not be tied to one of them (ADR 0015,
/// amendment for #431, rules 8 and 13).
pub const NO_INPUT_IDENTITY: &str =
    "Two connected inputs share this name, so a measurement cannot be tied to one of them: nothing is measured or stored.";
/// Why Use the current ports (ADR 0015, amendment for #431, rule 5) is refused while the
/// transport runs.
pub const USE_PORTS_STOPPED: &str = "Stop the transport to use the current ports.";

impl Engine {
    pub fn new(session: Session) -> Self {
        install_panic_hook();
        log_route_loops(&session);
        let doc = Arc::new(session);
        Engine {
            saved: Arc::clone(&doc),
            doc,
            undo: Vec::new(),
            redo: Vec::new(),
            undo_pushes: 0,
            message_pushes: 0,
            short_laps: 0,
            notices: notice::NoticeLog::default(),
            local_passes: 0,
            history_limit: 200,
            clipboard: Clipboard::default(),
            clipboard_before: None,
            exec_depth: 0,
            transport_requests: Vec::new(),
            transport: TransportStatus::default(),
            capabilities: None,
            journal: Vec::new(),
            path: None,
            revision: 1,
            dirty: false,
            dirty_at: Cell::new((0, false)),
            plugin_state_changed: false,
            plugin_notices: 0,
            state_noise: dirty::NoiseMap::new(),
            merge_key: None,
            merge_hold: None,
            tempo_gesture: None,
            retime_base: None,
            retimed: false,
            tempo_refused: None,
            messages: Vec::new(),
            last_selection: None,
            imports: import::Imports::default(),
            io: transit_model::IoMap::default(),
            io_revision: 0,
            path_latency: Default::default(),
            midi_profile: Default::default(),
            midi_transport: Default::default(),
            midi_profile_revision: 0,
            learn: None,
            command_targets: cmd::CommandTargets::default(),
            transient_cache: cmd::TransientCache::default(),
            acid_cache: cmd::AcidCache::default(),
            plugin_discovery: cmd::PluginDiscovery::default(),
            plugin_outputs: cmd::PluginOutputs::default(),
            slice_candidates: slice_detect::Candidates::default(),
            state_restores: Vec::new(),
            state_marks: Vec::new(),
            profile_marks: Vec::new(),
            message_middle_c: transit_midi::MiddleC::C3,
            pass_ids: std::collections::VecDeque::new(),
        }
    }

    /// The machine's I/O map. Headless and test engines hold the stereo default until the host
    /// hands over the opened device's table (`set_io_map`, `setup.io_map`).
    pub fn io_map(&self) -> &transit_model::IoMap {
        &self.io
    }

    /// Output route names (tracks, buses' tracks and sends) that name no output path this machine
    /// has, each once, in track order. They render as silent sinks and the session keeps the
    /// names, so the machine they came from restores them; renaming a path leaves routes alone, so
    /// they show up here until the route or the path is changed back. For the UI and status.
    pub fn unresolved_routes(&self) -> Vec<String> {
        transit_mix::unresolved_routes(&self.doc, &self.io, self.io.outputs)
    }

    /// Counts every change to the I/O map, so a host can pass it on to the audio device.
    pub fn io_revision(&self) -> u64 {
        self.io_revision
    }

    /// Replace the machine's I/O map (the host, after opening a device).
    pub fn set_io_map(&mut self, io: transit_model::IoMap) {
        self.io = io;
        self.io_revision = self.io_revision.wrapping_add(1);
    }

    /// The convention message text names notes in (ADR 0051 decision 5); C3 until the app sets it.
    pub fn message_middle_c(&self) -> transit_midi::MiddleC {
        self.message_middle_c
    }

    /// Sets the message convention: the app's `options.middle_c` adapter and its startup.
    /// Changes no document, no undo step, and nothing any command accepts or returns.
    pub fn set_message_middle_c(&mut self, convention: transit_midi::MiddleC) {
        self.message_middle_c = convention;
    }

    /// The controller profile (per machine MIDI Learn mappings).
    pub fn midi_profile(&self) -> &transit_model::MappingSet {
        &self.midi_profile
    }

    pub fn midi_transport(&self) -> &transit_model::TransportProfiles {
        &self.midi_transport
    }

    pub fn set_midi_transport(&mut self, profiles: transit_model::TransportProfiles) {
        self.midi_transport = profiles;
        self.midi_profile_revision = self.midi_profile_revision.wrapping_add(1);
    }

    /// Counts every change to the controller profile or the armed learn, so a host can pass the
    /// resolved mappings on to the MIDI input worker. Session mapping changes bump `revision`.
    pub fn midi_profile_revision(&self) -> u64 {
        self.midi_profile_revision
    }

    /// Replace the controller profile (the host, from its preferences).
    pub fn set_midi_profile(&mut self, profile: transit_model::MappingSet) {
        self.midi_profile = profile;
        self.midi_profile_revision = self.midi_profile_revision.wrapping_add(1);
    }

    /// The control a MIDI Learn is waiting for, if one is armed.
    pub fn learn(&self) -> Option<LearnArm> {
        self.learn.clone()
    }

    /// Check a request to measure the round trip of a hardware insert on `send` (an output path)
    /// and `ret` (an input path) of this machine, and return their 0-based device channels. Refuses
    /// an unknown path, a path of the wrong direction and a running transport. The measurement
    /// itself needs the live device (the app's `io.measure_hardware_latency`).
    pub fn hardware_measurement(&self, send: &str, ret: &str) -> Result<(Vec<u16>, Vec<u16>)> {
        use transit_model::IoDirection;
        let id = "io.measure_hardware_latency";
        let find = |name: &str, direction: IoDirection, what: &str| {
            self.io
                .path(name)
                .filter(|p| p.direction == direction)
                .map(|p| p.channels.clone())
                .ok_or_else(|| cmd::bad(id, format!("no {what} path `{name}` on this device")))
        };
        let out = find(send, IoDirection::Output, "output")?;
        // A return that clashes with an output path or lies past the open input is refused
        // (amendment for #431, rule 10): the click is never timed on another channel.
        let back = match self.io.input_state(ret) {
            Some(Ok(p)) => p.channels.clone(),
            Some(Err(why)) => return Err(cmd::bad(id, format!("the input path `{ret}` is unavailable ({why})"))),
            None => find(ret, IoDirection::Input, "input")?,
        };
        // A measurement is tied to the input it came back through; without an identity it would
        // read as a figure from before inputs were recorded (amendment for #431, rule 13).
        if self.io.input_device.is_empty() {
            return Err(cmd::bad(id, NO_INPUT_IDENTITY));
        }
        if !self.capabilities().exclusive_ok {
            return Err(cmd::bad(id, "stop the transport before measuring"));
        }
        Ok((out, back))
    }

    /// Keep a measured round trip for the pair at the session's rate (per machine: no undo step,
    /// the session stays clean). The host passes the table on to the audio thread. Nothing is
    /// stored, and `false` returned, when the open input has no identity ([`NO_INPUT_IDENTITY`]):
    /// an empty identity on a figure means "stored before inputs were recorded", never "unknown".
    /// `device_rate` is the rate the audio device ran at while measuring (ADR 0015, Amendment
    /// 2026-11-16 on the #709 converter term, rule 5); `term`, whether the term was in force for the
    /// whole measurement, which stores the normalized figure beside the measured total.
    pub fn store_hardware_latency(&mut self, send: &str, ret: &str, round_trip_frames: u32, device_rate: u32, term: bool) -> bool {
        if self.io.input_device.is_empty() {
            return false;
        }
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut io = self.io.clone();
        io.set_hardware_latency(transit_model::HardwareLatency {
            send: send.into(),
            ret: ret.into(),
            round_trip_frames,
            rate: self.doc.sample_rate.hz(),
            measured_at: at,
            // The input the click came back through (ADR 0015, amendment for #431, rule 13).
            input_device: self.io.input_device.clone(),
            // And over which ports, for a virtual input (rule 13).
            input_ports: self.io.input_ports.clone(),
            device_rate,
            normalized_frames: term.then(|| round_trip_frames.saturating_sub(transit_model::converter_term(self.doc.sample_rate.hz(), device_rate))),
        });
        self.set_io_map(io);
        true
    }

    /// Keep an External Instrument measurement (per machine: no undo step, the session stays
    /// clean), replacing the one with the same port, return, rate and buffer (ADR 0020 decision
    /// 5). The host passes the table on to the audio thread.
    /// A figure that names no input is stamped with the one open now; the app names the input the
    /// measurement started through (amendment for #431, rule 13).
    /// Nothing is stored, and `false` returned, without an input identity ([`NO_INPUT_IDENTITY`]).
    pub fn store_external_latency(&mut self, mut m: transit_model::ExternalLatency) -> bool {
        // No store while the open input has no identity, even for a figure that names one.
        if self.io.input_device.is_empty() {
            return false;
        }
        if m.input_device.is_empty() {
            m.input_device.clone_from(&self.io.input_device);
        }
        // A virtual input's ports, when the figure came back through the input open now.
        if m.input_ports.is_empty() && m.input_device == self.io.input_device {
            m.input_ports.clone_from(&self.io.input_ports);
        }
        let mut io = self.io.clone();
        io.set_external_latency(m);
        self.set_io_map(io);
        true
    }

    pub fn session(&self) -> &Session {
        &self.doc
    }

    pub fn session_arc(&self) -> Arc<Session> {
        Arc::clone(&self.doc)
    }

    /// Mutable access (copy-on-write). Callers outside commands should prefer `execute`.
    pub fn session_mut(&mut self) -> &mut Session {
        self.revision = self.revision.wrapping_add(1);
        self.dirty = true;
        Arc::make_mut(&mut self.doc)
    }

    /// Runtime state (#188, ADR 0011): the automated parameters whose controls the user holds on
    /// each listed track (`Mixer::touched`; tracks not listed keep theirs). Not a document edit:
    /// no undo step, no journal entry, not dirty, no new revision, and a running gesture or write
    /// pass goes on. The new document pointer reaches the audio thread with the next publish.
    pub fn set_touched(&mut self, held: &[(TrackId, Vec<transit_model::AutoParam>)]) {
        let changed = |(id, ps): &(TrackId, Vec<transit_model::AutoParam>)| self.doc.track(*id).is_some_and(|t| t.mixer.touched != *ps);
        if !held.iter().any(changed) {
            return;
        }
        let doc = Arc::make_mut(&mut self.doc);
        for (id, ps) in held {
            if let Some(t) = doc.track_mut(*id) {
                t.mixer.touched.clone_from(ps);
            }
        }
    }

    /// Runtime state (ADR 0058, amendment 2026-12-10, P.8): a write pass step names the lanes it is
    /// writing on each listed track (`Mixer::writing`; every track not listed names none) and gives
    /// the snapshot the step's number (`Session::write_serial`), so the mix reports where each named
    /// lane's new value took effect. Not a document edit, as for [`Engine::set_touched`]: no undo
    /// step, no journal entry, not dirty, no new revision; the new document pointer reaches the
    /// audio thread with the next publish.
    pub fn set_writing(&mut self, serial: u64, names: &[(TrackId, Vec<transit_model::AutoParam>)]) {
        let named = |id: TrackId| names.iter().find(|(t, _)| *t == id).map_or(&[][..], |(_, ps)| ps.as_slice());
        if self.doc.write_serial == serial && self.doc.tracks.iter().all(|t| t.mixer.writing == named(t.id)) {
            return;
        }
        let doc = Arc::make_mut(&mut self.doc);
        doc.write_serial = serial;
        for t in &mut doc.tracks {
            let ps = named(t.id);
            if t.mixer.writing != ps {
                t.mixer.writing = ps.to_vec();
            }
        }
    }

    /// The running write pass's floor (`Session::write_floor`: the render ordinal of the heard sample
    /// where the pass began, ADR 0072 section 4.2), runtime state like [`Engine::set_writing`]: no
    /// undo step, not dirty.
    pub fn set_write_floor(&mut self, floor: i64) {
        if self.doc.write_floor != floor {
            Arc::make_mut(&mut self.doc).write_floor = floor;
        }
    }

    /// A relative grab of `track`'s Volume control begins (`Some`) or ends (`None`) (ADR 0058 P.8
    /// and P.11, the grab rule): runtime state like [`Engine::set_writing`], no undo step, not dirty.
    pub fn set_grab(&mut self, track: TrackId, grab: Option<transit_model::Grab>) {
        if self.doc.track(track).is_some_and(|t| t.mixer.grab != grab)
            && let Some(t) = Arc::make_mut(&mut self.doc).track_mut(track)
        {
            t.mixer.grab = grab;
        }
    }

    /// Like `session_mut`, for `edit.zoom` only and without bumping `revision`.
    pub fn zoom_mut(&mut self) -> &mut ZoomState {
        self.dirty = true;
        &mut Arc::make_mut(&mut self.doc).edit.zoom
    }

    /// Replace the whole document (open / new); clears history.
    pub fn replace_session(&mut self, s: Session) {
        self.transient_cache = cmd::TransientCache::default();
        self.acid_cache = cmd::AcidCache::default();
        log_route_loops(&s);
        // A stored position floors at the session start on read (ADR 0052 decision 7).
        self.transport = TransportStatus { position: s.edit.selection.start.max(s.start()), ..TransportStatus::default() };
        self.transport_requests.clear();
        self.transport_requests.push(TransportRequest::ResetSession);
        // A hardware insert that cannot work here (a send path in use, a loop through the device)
        // opens disabled, with a warning (K18).
        let mut s = s;
        // A document created or loaded without an identity gets one (ADR 0039 amendment
        // 2026-12-08, O.4.6); its next save or autosave writes it.
        io::give_identity(&mut s);
        let disabled = transit_model::disable_hardware_conflicts(&mut s);
        self.messages.extend(disabled);
        self.doc = Arc::new(s);
        self.saved = Arc::clone(&self.doc);
        self.undo.clear();
        self.redo.clear();
        self.state_restores.clear();
        self.last_selection = None;
        self.clipboard.forget_session_sources();
        self.imports.clear();
        self.slice_candidates.clear();
        // An armed MIDI Learn names a control of the old session; the host disarms the worker.
        if self.learn.take().is_some() {
            self.midi_profile_revision = self.midi_profile_revision.wrapping_add(1);
        }
        self.revision = self.revision.wrapping_add(1);
        self.dirty = false;
        self.plugin_state_changed = false;
        self.state_noise.clear();
    }

    /// Whether the document changed since it was opened or saved (what counts: `dirty.rs`).
    /// Selecting, locating and zooming don't count, and undoing back to the saved state makes it
    /// clean again. A hosted plug-in whose own state changed ([`Engine::mark_plugin_state_changed`])
    /// keeps it modified until the next save, whatever is undone: its state is not in the undo
    /// history.
    pub fn is_dirty(&self) -> bool {
        if self.plugin_state_changed {
            return true;
        }
        if !self.dirty {
            return false;
        }
        let (rev, dirty) = self.dirty_at.get();
        if rev == self.revision {
            return dirty;
        }
        let dirty = !dirty::same_document(&self.saved, &self.doc, &self.state_noise);
        self.dirty_at.set((self.revision, dirty));
        dirty
    }
    pub fn mark_clean(&mut self) {
        self.dirty = false;
        self.plugin_state_changed = false;
        self.saved = Arc::clone(&self.doc);
    }

    /// A hosted plug-in said its own state changed (issue #574: CLAP `mark_dirty`, VST3
    /// `setDirty`): something the document cannot show until a capture stores it. The session
    /// reads modified (title, save prompt, autosave) until it is saved or replaced. Not a document
    /// change: no revision, no undo step. A plug-in that reports this all the time makes its
    /// session read modified again soon after every save.
    pub fn mark_plugin_state_changed(&mut self) {
        self.plugin_state_changed = true;
        self.plugin_notices += 1;
    }

    /// How many plug-in state-change notices arrived so far ([`Engine::mark_plugin_state_changed`]).
    pub fn plugin_notices(&self) -> u64 {
        self.plugin_notices
    }

    /// Whether a held merge gesture is open ([`Engine::hold_merge`]: the automation write pass).
    pub fn merge_held(&self) -> bool {
        self.merge_hold.is_some()
    }

    /// The document Undo would bring back (issue #574: the UI reads hosted plug-in states before
    /// an undo that drops their instances).
    pub fn undo_doc(&self) -> Option<&Arc<Session>> {
        self.undo.last().map(|h| &h.doc)
    }

    /// The document `back` more Undos after the next one would bring back (`0`: the next one, as
    /// [`Engine::undo_doc`]), for a jump through the history (issue #574).
    pub fn undo_doc_back(&self, back: usize) -> Option<&Arc<Session>> {
        self.undo.len().checked_sub(back + 1).and_then(|i| self.undo.get(i)).map(|h| &h.doc)
    }

    /// The document Redo would bring back (see [`Engine::undo_doc`]).
    pub fn redo_doc(&self) -> Option<&Arc<Session>> {
        self.redo.last().map(|h| &h.doc)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|h| h.label.as_str())
    }
    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|h| h.label.as_str())
    }
    /// How many undo steps have been pushed so far (a counter to diff around a composite edit).
    pub fn undo_pushes(&self) -> u64 {
        self.undo_pushes
    }
    pub fn undo_history(&self) -> Vec<String> {
        self.undo.iter().map(|h| h.label.clone()).collect()
    }

    pub fn undo(&mut self) -> bool {
        if self.history_tempo_refused(false).is_some() || self.history_profile_refused(false).is_some() {
            return false;
        }
        let Some(h) = self.undo.pop() else { return false };
        let cur = std::mem::replace(&mut self.doc, h.doc);
        self.keep_edit_mode(&cur);
        self.keep_runtime_state(&cur);
        self.note_state_restores(&h.states);
        self.apply_profile_edits(&h.profile, false);
        self.redo.push(HistoryEntry { label: h.label, doc: cur, states: h.states, profile: h.profile });
        self.slice_candidates.observe(&self.doc);
        self.revision = self.revision.wrapping_add(1);
        self.dirty = true;
        true
    }

    pub fn redo(&mut self) -> bool {
        if self.history_tempo_refused(true).is_some() || self.history_profile_refused(true).is_some() {
            return false;
        }
        let Some(h) = self.redo.pop() else { return false };
        let cur = std::mem::replace(&mut self.doc, h.doc);
        self.keep_edit_mode(&cur);
        self.keep_runtime_state(&cur);
        self.note_state_restores(&h.states);
        self.apply_profile_edits(&h.profile, true);
        self.undo.push(HistoryEntry { label: h.label, doc: cur, states: h.states, profile: h.profile });
        self.slice_candidates.observe(&self.doc);
        self.revision = self.revision.wrapping_add(1);
        self.dirty = true;
        true
    }

    /// Undo and Redo never change the Edit mode or its settings (Shuffle Lock above all).
    fn keep_edit_mode(&mut self, from: &Session) {
        use edit::{RELATIVE_GRID, SHUFFLE_LOCK, SNAP_TO_GRID};
        let flags = [SNAP_TO_GRID, SHUFFLE_LOCK, RELATIVE_GRID];
        let ed = &self.doc.edit;
        if ed.edit_mode != from.edit.edit_mode || flags.iter().any(|f| ed.flag(f) != from.edit.flag(f)) {
            let ed = &mut Arc::make_mut(&mut self.doc).edit;
            ed.edit_mode = from.edit.edit_mode;
            for f in flags {
                ed.set_flag(f, from.edit.flag(f));
            }
        }
    }

    /// Keep references to refused take files even across existing Undo and Redo steps (#192).
    /// Source-backed unplaced takes instead belong to their recording's ordinary history (#705).
    pub(crate) fn remember_unplaced_takes(&mut self, entries: &[transit_model::UnplacedTake]) {
        if entries.is_empty() {
            return;
        }
        self.session_mut();
        for doc in std::iter::once(&mut self.doc).chain(self.undo.iter_mut().chain(&mut self.redo).map(|h| &mut h.doc)) {
            for entry in entries {
                if !doc.unplaced_takes.contains(entry) {
                    Arc::make_mut(doc).unplaced_takes.push(entry.clone());
                }
            }
        }
    }

    /// Saving relocates files outside history. Snapshots that already contain an unplaced take
    /// follow its saved file too; snapshots before that recording still contain neither entry
    /// nor source. Absolute paths work with each snapshot's original session folder.
    pub(crate) fn follow_unplaced_history(&mut self, saved: &Session) {
        let folder = saved.folder.as_deref().unwrap_or_else(|| std::path::Path::new(""));
        for h in self.undo.iter_mut().chain(&mut self.redo).filter(|h| !h.doc.unplaced_takes.is_empty()) {
            let doc = Arc::make_mut(&mut h.doc);
            for src in &mut doc.sources {
                let Some(new) = saved.source(src.id) else { continue };
                // An ID alone is not enough if an earlier edit replaced its audio.
                if !matches!((doc.pool.get(src.id), saved.pool.get(src.id)), (Some(a), Some(b)) if Arc::ptr_eq(a, b)) {
                    continue;
                }
                let Ok(path) = std::path::absolute(folder.join(&new.path)) else { continue };
                let path = path.to_string_lossy();
                let old_absolute = doc.folder.as_deref().and_then(|folder| std::path::absolute(folder.join(&src.path)).ok());
                let mut followed = false;
                for entry in &mut doc.unplaced_takes {
                    followed |= entry.follow_source(src.id, &src.path, &path)
                        || old_absolute.as_ref().is_some_and(|old| entry.follow_source(src.id, &old.to_string_lossy(), &path));
                }
                if followed {
                    src.path = path.into_owned();
                    src.unsaved = new.unsaved;
                }
            }
        }
    }

    /// Undo and Redo never change record-arm or input-monitor, which are runtime state:
    /// tracks keep what they have now, whatever the restored snapshot held.
    fn keep_runtime_state(&mut self, from: &Session) {
        // The document's identity is not an edit (O.4.6): undo and redo keep the current one.
        if self.doc.id != from.id {
            Arc::make_mut(&mut self.doc).id = from.id;
        }
        let differs = |t: &transit_model::Track| {
            from.track(t.id).is_some_and(|f| {
                f.mixer.record_arm != t.mixer.record_arm
                    || f.mixer.input_monitor != t.mixer.input_monitor
                    || f.mixer.touched != t.mixer.touched
                    || f.mixer.writing != t.mixer.writing
                    || f.mixer.grab != t.mixer.grab
            })
        };
        if self.doc.tracks.iter().any(differs) {
            for t in &mut Arc::make_mut(&mut self.doc).tracks {
                if let Some(f) = from.track(t.id) {
                    t.mixer.record_arm = f.mixer.record_arm;
                    t.mixer.input_monitor = f.mixer.input_monitor;
                    t.mixer.touched.clone_from(&f.mixer.touched);
                    t.mixer.writing.clone_from(&f.mixer.writing);
                    t.mixer.grab = f.mixer.grab;
                }
            }
        }
        // A write pass's step number is runtime state too (ADR 0058, amendment 2026-12-10, P.8).
        if self.doc.write_serial != from.write_serial {
            Arc::make_mut(&mut self.doc).write_serial = from.write_serial;
        }
        // So are a relative grab (above) and a pass's floor (ADR 0072 section 4.2): an undo or redo
        // never brings back another gesture's grab or another pass's floor (review, B2).
        if self.doc.write_floor != from.write_floor {
            Arc::make_mut(&mut self.doc).write_floor = from.write_floor;
        }
    }

    /// After an undo or redo of a step that loaded states: the slots whose live instances must
    /// take the stored state again (issue #68), where the slot still holds a stored state. A hosted
    /// MIDI effect stage's slot is its key in the mix ([`transit_mix::midi_fx_slot`], ADR 0064 8.5).
    fn note_state_restores(&mut self, slots: &[(TrackId, usize)]) {
        for &(t, slot) in slots {
            let stored = self.doc.track(t).and_then(|tr| match transit_mix::midi_fx_of_slot(slot) {
                Some(i) => tr.midi_effects.get(i).map(|fx| fx.state.is_some()),
                None if slot == transit_mix::INSTRUMENT_SLOT => tr.instrument.as_ref().map(|i| i.state.is_some()),
                None => tr.mixer.inserts.get(slot)?.as_ref().map(|i| i.state.is_some()),
            });
            if stored == Some(true) && !self.state_restores.contains(&(t, slot)) {
                self.state_restores.push((t, slot));
            }
        }
    }

    /// Called by a command that loads a state into a hosted plug-in slot (a preset): undoing or
    /// redoing its step asks for the stored state to be loaded live ([`Self::take_state_restores`]).
    pub(crate) fn mark_state_load(&mut self, track: TrackId, slot: usize) {
        if !self.state_marks.contains(&(track, slot)) {
            self.state_marks.push((track, slot));
        }
    }

    /// The hosted plug-in slots whose stored state an undo or redo changed since the last call:
    /// the UI loads each one's stored state into its live instance.
    pub fn take_state_restores(&mut self) -> Vec<(TrackId, usize)> {
        std::mem::take(&mut self.state_restores)
    }

    /// Record an undo point manually (for interactive gestures committed by the UI).
    pub fn push_undo(&mut self, label: &str, before: Arc<Session>) {
        if Arc::ptr_eq(&before, &self.doc) {
            return;
        }
        let states = std::mem::take(&mut self.state_marks);
        let profile = std::mem::take(&mut self.profile_marks);
        self.undo.push(HistoryEntry { label: label.to_string(), doc: before, states, profile });
        self.undo_pushes += 1;
        self.redo.clear();
        if self.undo.len() > self.history_limit {
            let excess = self.undo.len() - self.history_limit;
            self.undo.drain(..excess);
        }
    }

    /// The document and its history as they are now, for [`Engine::roll_back`].
    pub(crate) fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            doc: Arc::clone(&self.doc),
            undo: self.undo.clone(),
            redo: self.redo.clone(),
            undo_pushes: self.undo_pushes,
            merge_key: self.merge_key.clone(),
            dirty: self.dirty,
        }
    }

    /// Put the document and its history back as `c` holds them: every edit and undo step since is
    /// gone. The revision moves on, as for any document change.
    pub(crate) fn roll_back(&mut self, c: Checkpoint) {
        self.doc = c.doc;
        self.undo = c.undo;
        self.redo = c.redo;
        self.undo_pushes = c.undo_pushes;
        self.merge_key = c.merge_key;
        self.dirty = c.dirty;
        self.revision = self.revision.wrapping_add(1);
    }

    /// Make everything done since `c` (taken before a composite began) one undo step labeled
    /// `label`, whose snapshot is the document `c` holds: the history goes back to what `c` holds
    /// and the step is pushed on it (none when the document is the same). Steps the composite
    /// pushed on its own (a playlist copy, a trim) are dropped, so a step from before it is never
    /// folded in, and the composite counts as one push.
    pub(crate) fn one_step_since(&mut self, c: Checkpoint, label: &str) {
        self.undo = c.undo;
        self.redo = c.redo;
        self.undo_pushes = c.undo_pushes;
        self.merge_key = c.merge_key;
        if *c.doc != *self.doc {
            self.merge_key = None;
            self.push_undo(label, c.doc);
        }
    }

    /// Fold the last `n` undo steps into one labeled `label`, for a composite built from several
    /// commands (the oldest step's snapshot is kept, so one undo returns to before all of them).
    /// Clears redo as any new edit would; the document is unchanged.
    pub fn squash_undo(&mut self, n: usize, label: &str) -> Result<()> {
        let bad = |m: String| EngineError::BadParams("edit.squash_undo".into(), m);
        if n == 0 {
            return Err(bad("n must be at least 1".into()));
        }
        if n > self.undo.len() {
            return Err(bad(format!("n is {n} but the history holds {}", transit_model::counted(self.undo.len(), "step"))));
        }
        // ADR 0028 decision 19: records that would conflict among themselves stay separate steps.
        self.squash_profile_refused(n)?;
        let keep = self.undo.len() - n;
        let folded: Vec<HistoryEntry> = self.undo.drain(keep + 1..).collect();
        for h in folded {
            for s in h.states {
                if !self.undo[keep].states.contains(&s) {
                    self.undo[keep].states.push(s);
                }
            }
            self.undo[keep].profile.extend(h.profile);
        }
        self.undo[keep].label = label.to_string();
        self.redo.clear();
        self.merge_key = None;
        Ok(())
    }

    /// Whether command `id` must wait for the take being recorded: nothing may replace the
    /// session or quit under it.
    pub fn blocked_while_recording(&self, id: &str) -> bool {
        self.capabilities().record_engaged && matches!(id, "session.new" | "session.open" | "session.close" | "session.revert" | "app.quit")
    }

    /// Run a command by id. Never panics: escaped panics become `EngineError::Internal` and the
    /// document is restored.
    pub fn execute(&mut self, id: &str, params: &Value) -> Result<Value> {
        self.execute_scoped(id, params, None)
    }

    /// Run a command as [`Engine::execute`] does, but with the Edit mode `mode` for this command
    /// alone. The undo snapshot and any rollback keep the document's own mode, and the result
    /// carries it too, unless the command itself changed the mode.
    pub fn execute_with_mode(&mut self, id: &str, params: &Value, mode: transit_model::EditMode) -> Result<Value> {
        self.execute_scoped(id, params, Some(mode))
    }

    /// [`Engine::execute_unspared`], with the edit-locked clips of a selection left out of a
    /// command that changes clips one by one, or the locked clips of one that moves them, and the
    /// result's `notice` saying so (#819).
    fn execute_scoped(&mut self, id: &str, params: &Value, mode: Option<transit_model::EditMode>) -> Result<Value> {
        let Some((params, notice)) = locks::spare_locked(self, id, params)? else { return self.execute_unspared(id, params, mode) };
        let mut v = self.execute_unspared(id, &params, mode)?;
        if let Some(o) = v.as_object_mut() {
            o.insert("notice".into(), notice.into());
            o.insert("kept_locked".into(), true.into());
        }
        Ok(v)
    }

    fn execute_unspared(&mut self, id: &str, params: &Value, mode: Option<transit_model::EditMode>) -> Result<Value> {
        let spec = find_command(id).ok_or_else(|| EngineError::UnknownCommand(id.to_string()))?;
        self.check_enabled(spec, params)?;
        if spec.view {
            return self.execute_view(spec, params);
        }
        let before = Arc::clone(&self.doc);
        let saved = Arc::clone(&self.saved);
        let rev = self.revision;
        let dirty = self.dirty;
        self.state_marks.clear();
        self.profile_marks.clear();
        let outer_clipboard = self.clipboard_before.take();
        self.exec_depth += 1;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let scoped = mode.filter(|m| *m != before.edit.edit_mode).map(|m| {
                Arc::make_mut(&mut self.doc).edit.edit_mode = m;
                (m, Arc::clone(&self.doc))
            });
            let result = (spec.run)(self, params);
            if let Some((m, set)) = scoped {
                if Arc::ptr_eq(&set, &self.doc) {
                    // Nothing else changed: the document is the original again, pointer and all.
                    drop(set);
                    self.doc = Arc::clone(&before);
                } else if self.doc.edit.edit_mode == m {
                    Arc::make_mut(&mut self.doc).edit.edit_mode = before.edit.edit_mode;
                }
            }
            result
        }));
        let result = result.map(|result| {
            result.and_then(|value| {
                self.validate_edit(id, &before, &saved)?;
                Ok(value)
            })
        });
        self.exec_depth -= 1;
        self.settle_clipboard(outer_clipboard, matches!(result, Ok(Ok(_))));
        let result = match result {
            Ok(r) => r,
            Err(p) => {
                self.undo_profile_marks();
                self.doc = before;
                self.revision = rev.wrapping_add(1);
                self.dirty = dirty;
                return Err(EngineError::Internal(id.to_string(), panic_message(&*p)));
            }
        };
        match result {
            Ok(v) => {
                if !Arc::ptr_eq(&before, &self.doc) {
                    // Only a change to the document ends a gesture, so Stop doesn't split the pass
                    // it ends. A refused command is rolled back below and ends nothing.
                    self.merge_key = None;
                    self.tempo_gesture = None;
                    // A changed patch makes its track's detection candidate stale (ADR 0041).
                    self.slice_candidates.observe(&self.doc);
                }
                cmd::remember_selection(self, &before);
                if spec.undoable && !Arc::ptr_eq(&before, &self.doc) {
                    self.push_undo(spec.label, before);
                }
                self.state_marks.clear();
                self.profile_marks.clear();
                if spec.journal {
                    self.journal.push((id.to_string(), params.clone()));
                }
                Ok(v)
            }
            Err(e) => {
                // Commands must not leave half-applied edits behind, in the profile either.
                self.undo_profile_marks();
                if !Arc::ptr_eq(&before, &self.doc) {
                    self.doc = before;
                    self.revision = self.revision.wrapping_add(1);
                    self.dirty = dirty;
                }
                Err(e)
            }
        }
    }

    /// Put `cb` on the clipboard from inside a command. If the command is refused or fails, the
    /// clipboard goes back to what it was: a refused command changes nothing (#819).
    pub(crate) fn set_clipboard(&mut self, cb: Clipboard) {
        let old = std::mem::replace(&mut self.clipboard, cb);
        if self.exec_depth > 0 && self.clipboard_before.is_none() {
            self.clipboard_before = Some(old);
        }
    }

    /// After a command ends: when it failed, the clipboard it replaced comes back; when it
    /// succeeded inside another command, the clipboard to restore stays the outer one's
    /// (`outer`, the oldest), so a refusal of the outer command still restores it.
    fn settle_clipboard(&mut self, outer: Option<Clipboard>, ok: bool) {
        let replaced = self.clipboard_before.take();
        if !ok && let Some(old) = replaced {
            self.clipboard = old;
            self.clipboard_before = outer;
        } else if self.exec_depth > 0 {
            self.clipboard_before = outer.or(replaced);
        }
    }

    /// The checks every edit gets after it runs ([`Engine::validate_edit`]), run now by a command
    /// about to do what a refusal afterwards could not undo (take a staged import, push its own
    /// undo step), so that the refusal comes first (#819).
    pub(crate) fn validate_now(&self, id: &str, before: &Arc<Session>) -> Result<()> {
        self.validate_edit(id, before, &Arc::clone(&self.saved))
    }

    fn validate_edit(&self, id: &str, before: &Arc<Session>, saved: &Arc<Session>) -> Result<()> {
        // Opening a document replaces the saved snapshot too; existing route problems are
        // reported on open. Ordinary edits may introduce neither loops nor insert conflicts.
        if Arc::ptr_eq(before, &self.doc) || !Arc::ptr_eq(saved, &self.saved) {
            return Ok(());
        }
        // The edit lock (#819): no command changes or removes an edit-locked clip.
        if let Some(refused) = locks::edit_lock_violation(id, before, &self.doc, self.retime_base.as_deref()) {
            return Err(refused);
        }
        // ADR 0066 rule 1.10: the map is held while a take is engaged or a real-time render runs.
        if let Some(refused) = self.tempo_change_refused(before, &self.doc) {
            return Err(refused);
        }
        if let Some(path) = transit_model::new_cycle(before, &self.doc) {
            return Err(cmd::bad(id, format!("that route would create a routing loop: {}", transit_model::describe_cycle(&self.doc, &path))));
        }
        if let Some(why) = transit_model::new_hardware_problem(before, &self.doc) {
            return Err(cmd::bad(id, why));
        }
        // ADR 0065 decision 1.5: no path puts an external MIDI output or an External Instrument on
        // a track that takes a route (a preset, a duplicate, a kind change).
        if let Some(why) = transit_model::new_hardware_route(before, &self.doc) {
            return Err(cmd::bad(id, why));
        }
        if cmd::edits_frozen(before, &self.doc) {
            return Err(EngineError::TrackFrozen);
        }
        // ADR 0056 decision 5.5: an edit whose result leaves a clip's mapping outside the numeric
        // bounds is refused, whole, never clamped.
        if let Some(why) = transit_model::new_clip_domain_problem(before, &self.doc) {
            return Err(cmd::bad(id, why));
        }
        Ok(())
    }

    fn check_enabled(&mut self, spec: &CommandSpec, params: &Value) -> Result<()> {
        if self.blocked_while_recording(spec.id) {
            return Err(EngineError::Disabled(spec.id.to_string(), "stop recording first".into()));
        }
        // Only selection predicates consume explicit targets. Clipboard, history and other
        // prerequisites still run, regardless of the parameter names supplied by the caller.
        self.command_targets = cmd::CommandTargets::from_params(params);
        let enabled = (spec.enabled)(self);
        self.command_targets = cmd::CommandTargets::default();
        enabled.map_err(|reason| EngineError::Disabled(spec.id.to_string(), reason))
    }

    fn execute_view(&mut self, spec: &CommandSpec, params: &Value) -> Result<Value> {
        let zoom = self.doc.edit.zoom;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (spec.run)(self, params)))
            .unwrap_or_else(|p| Err(EngineError::Internal(spec.id.to_string(), panic_message(&*p))));
        if result.is_err() && self.doc.edit.zoom != zoom {
            Arc::make_mut(&mut self.doc).edit.zoom = zoom;
        }
        result
    }

    /// Convenience: execute with `{}` params.
    pub fn run(&mut self, id: &str) -> Result<Value> {
        self.execute(id, &json!({}))
    }

    pub fn message(&mut self, m: impl Into<String>) {
        let m = m.into();
        log::info!("{m}");
        self.push_message(m);
    }

    /// [`Engine::message`] for something that went wrong: the log line is a warning.
    pub fn warn(&mut self, m: impl Into<String>) {
        let m = m.into();
        log::warn!("{m}");
        self.push_message(m);
    }

    /// Messages pushed since creation (see [`Engine::messages_since`]).
    pub fn message_pushes(&self) -> u64 {
        self.message_pushes
    }

    /// Take files placed so far with a last lap too short to be a take (#634); compare two
    /// readings for the count of one placement.
    pub fn short_laps(&self) -> u64 {
        self.short_laps
    }

    /// One more take file placed with a last lap too short to be a take, said in `note`.
    pub(crate) fn short_lap(&mut self, note: String) {
        self.short_laps += 1;
        self.warn(note);
    }

    /// The messages pushed since [`Engine::message_pushes`] said `mark`, oldest first (those
    /// still held: the list keeps the last 100).
    pub fn messages_since(&self, mark: u64) -> &[String] {
        let n = usize::try_from(self.message_pushes.saturating_sub(mark)).unwrap_or(usize::MAX).min(self.messages.len());
        &self.messages[self.messages.len() - n..]
    }

    fn push_message(&mut self, m: String) {
        self.message_pushes += 1;
        self.messages.push(m);
        if self.messages.len() > 100 {
            self.messages.remove(0);
        }
    }

    /// Tracks targeted by an edit: the selected tracks, or all tracks with playlists if none.
    pub fn target_tracks(&self) -> Vec<TrackId> {
        let s = self.session();
        if s.edit.selected_tracks.is_empty() {
            Vec::new()
        } else {
            s.tracks.iter().filter(|t| s.edit.selected_tracks.contains(&t.id)).map(|t| t.id).collect()
        }
    }
}

static AUDIO_THREAD_PANICS: AtomicU64 = AtomicU64::new(0);

/// Process-wide count of panics observed on audio callbacks and render workers since the
/// first [`Engine`] installed its panic hook. Read on the control side for UI/telemetry;
/// reporting a retained unwind payload is the responsibility of the caller that caught it.
#[must_use]
pub fn audio_thread_panics() -> u64 {
    AUDIO_THREAD_PANICS.load(Ordering::Relaxed)
}

fn install_panic_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if transit_mix::on_audio_thread() {
                // Neither backtrace/logging nor the previous hook (usually stderr) is realtime
                // safe. Leave the payload to catch_unwind and report it on the control side.
                AUDIO_THREAD_PANICS.fetch_add(1, Ordering::Relaxed);
                return;
            }
            log::error!("panic: {info}\n{}", std::backtrace::Backtrace::force_capture());
            prev(info);
        }));
    });
}

fn panic_message(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_else(|| "panic".into())
}

#[cfg(test)]
mod anchor_tests;
#[cfg(test)]
mod audio_zone_tests;
#[cfg(test)]
mod hidden_edge_activation_tests;
#[cfg(test)]
mod hidden_edge_tests;
#[cfg(test)]
mod lock_invariant_tests;
#[cfg(test)]
mod lock_mixed_tests;
#[cfg(test)]
mod lock_render_tests;
#[cfg(test)]
mod lock_rulings_tests;
#[cfg(test)]
mod lock_spared_order_tests;
#[cfg(test)]
mod lock_sweep_tests;
#[cfg(test)]
mod lock_table_tests;
#[cfg(test)]
mod locked_destination_tests;
#[cfg(test)]
mod loop_edit_tests;
#[cfg(test)]
mod pre_count_tests;
#[cfg(test)]
mod refused_effects_tests;
#[cfg(test)]
mod tempo_playhead_tests;
#[cfg(test)]
mod tests_clipboard_session;
#[cfg(test)]
mod tests_count_in_take;
#[cfg(test)]
mod tests_pre_count_followups;
#[cfg(test)]
mod tests_pre_count_output;
#[cfg(test)]
mod tests_zone_selection;
#[cfg(test)]
mod trim_floor_tests;
#[cfg(test)]
mod merge_tests {
    use super::*;

    #[test]
    fn merged_gesture_is_one_undo_step() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Mono, None);
        for db in [-1.0, -2.0, -3.0, -4.0] {
            e.execute_merged("mix.volume", &json!({"track": t.0, "db": db}), "fader").unwrap();
        }
        e.end_merge();
        assert_eq!(e.undo_history().len(), 1);
        e.undo();
        assert_eq!(e.session().track(t).unwrap().mixer.volume_db, 0.0);
    }

    #[test]
    fn squash_undo_folds_the_last_steps_into_one_labeled_step() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Mono, None);
        e.execute("mix.pan", &json!({"track": t.0, "pan": 0.5})).unwrap();
        for db in [-1.0, -2.0, -3.0] {
            e.execute("mix.volume", &json!({"track": t.0, "db": db})).unwrap();
        }
        assert_eq!(e.undo_history().len(), 4);
        e.execute("edit.squash_undo", &json!({"n": 3, "label": "Take"})).unwrap();
        assert_eq!((e.undo_history().len(), e.undo_label()), (2, Some("Take")));
        assert_eq!(e.journal.last().map(|j| j.0.as_str()), Some("edit.squash_undo"));
        e.undo();
        let m = &e.session().track(t).unwrap().mixer;
        assert_eq!((m.volume_db, m.pan.clone()), (0.0, vec![0.5]));
        assert!(e.redo_label() == Some("Take"));
        e.redo();
        assert_eq!(e.session().track(t).unwrap().mixer.volume_db, -3.0);
        e.undo();
        e.execute("mix.pan", &json!({"track": t.0, "pan": 0.1})).unwrap();
        assert!(!e.can_redo(), "squashing or editing clears redo");
    }

    #[test]
    fn squash_undo_clears_redo_and_rejects_bad_counts() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Mono, None);
        assert!(e.squash_undo(1, "x").is_err());
        e.execute("mix.volume", &json!({"track": t.0, "db": -1.0})).unwrap();
        e.execute("mix.volume", &json!({"track": t.0, "db": -2.0})).unwrap();
        e.undo();
        assert!(e.can_redo());
        assert!(e.squash_undo(0, "x").is_err());
        assert!(e.squash_undo(2, "x").is_err());
        assert!(e.execute("edit.squash_undo", &json!({"n": 9, "label": "x"})).is_err());
        assert!(e.can_redo(), "a rejected squash changes nothing");
        e.squash_undo(1, "Solo").unwrap();
        assert_eq!((e.undo_label(), e.can_redo()), (Some("Solo"), false));
    }

    #[test]
    fn a_held_merge_joins_other_gestures_into_its_step() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Mono, None);
        e.hold_merge(Some("pass"));
        for db in [-1.0, -2.0, -3.0] {
            e.execute_merged("mix.volume", &json!({"track": t.0, "db": db}), "fader").unwrap();
            e.execute_merged("mix.pan", &json!({"track": t.0, "pan": db / 4.0}), "pan").unwrap();
        }
        assert_eq!(e.undo_history().len(), 1);
        e.hold_merge(None);
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -6.0}), "fader").unwrap();
        assert_eq!(e.undo_history().len(), 2);
    }

    #[test]
    fn only_a_change_to_the_document_ends_a_gesture() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Mono, None);
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -1.0}), "fader").unwrap();
        e.execute("transport.stop", &json!({})).unwrap();
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -2.0}), "fader").unwrap();
        assert_eq!(e.undo_history().len(), 1);
        e.execute("mix.mute", &json!({"track": t.0})).unwrap();
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -3.0}), "fader").unwrap();
        assert_eq!(e.undo_history().len(), 3);
    }
}

#[cfg(test)]
#[path = "plugin_dirty_tests.rs"]
mod plugin_dirty_tests;

#[cfg(test)]
mod dirty_tests {
    use super::*;

    #[test]
    fn selecting_locating_and_zooming_leave_the_session_clean() {
        let mut e = crate::demo::demo_engine();
        for (id, p) in [
            ("edit.select", json!({"tracks": ["Kick"], "start": 0, "end": 48_000})),
            ("edit.select_none", json!({})),
            ("transport.locate", json!({"at": 96_000})),
            ("view.zoom_in", json!({})),
            ("view.scroll", json!({"to": 48_000})),
        ] {
            e.execute(id, &p).unwrap();
            assert!(!e.is_dirty(), "{id}");
        }
        e.execute("mix.mute", &json!({"track": "Kick"})).unwrap();
        assert!(e.is_dirty());
        e.undo();
        assert!(!e.is_dirty());
    }

    /// #188: holding a control is runtime state. No undo step, not dirty, no journal entry, a
    /// running gesture goes on, and undo keeps what is held now.
    #[test]
    fn a_held_control_is_runtime_state() {
        use transit_model::AutoParam;
        let mut e = crate::demo::demo_engine();
        let t = e.session().tracks[0].id;
        e.execute_merged("mix.volume", &json!({"tracks": [t.0], "db": -3.0}), "fader").unwrap();
        let (undo, journal, rev) = (e.undo_history().len(), e.journal.len(), e.revision);
        let before = e.session_arc();
        e.set_touched(&[(t, vec![AutoParam::Volume])]);
        assert!(!Arc::ptr_eq(&before, &e.session_arc()), "a new document pointer, so the next publish carries it");
        assert_eq!(e.session().track(t).unwrap().mixer.touched, vec![AutoParam::Volume]);
        assert_eq!((e.undo_history().len(), e.journal.len(), e.revision), (undo, journal, rev));
        e.execute_merged("mix.volume", &json!({"tracks": [t.0], "db": -4.0}), "fader").unwrap();
        assert_eq!(e.undo_history().len(), undo, "the drag is still one step");
        e.mark_clean();
        e.set_touched(&[(t, Vec::new())]);
        assert!(!e.is_dirty(), "holding is not an edit");
        e.set_touched(&[(t, vec![AutoParam::Volume])]);
        e.undo();
        assert_eq!(e.session().track(t).unwrap().mixer.touched, vec![AutoParam::Volume], "undo keeps what is held now");
        let same = e.session_arc();
        e.set_touched(&[(t, vec![AutoParam::Volume])]);
        assert!(Arc::ptr_eq(&same, &e.session_arc()), "no change, no copy");
    }

    /// ADR 0058 P.8: the lanes a write pass step names, and its number, are runtime state like a
    /// held control: no undo step, not dirty, no new revision, a new document pointer for the next
    /// publish, undo keeps them, every track not named names none, and the same names give no copy.
    #[test]
    fn the_lanes_a_write_pass_names_are_runtime_state() {
        use transit_model::AutoParam;
        let mut e = crate::demo::demo_engine();
        let (a, b) = (e.session().tracks[0].id, e.session().tracks[1].id);
        e.execute_merged("mix.volume", &json!({"tracks": [a.0], "db": -3.0}), "fader").unwrap();
        e.mark_clean();
        let (undo, journal, rev) = (e.undo_history().len(), e.journal.len(), e.revision);
        let before = e.session_arc();
        e.set_writing(7, &[(a, vec![AutoParam::Volume, AutoParam::Mute])]);
        assert!(!Arc::ptr_eq(&before, &e.session_arc()), "a new document pointer, so the next publish carries it");
        assert_eq!(e.session().write_serial, 7);
        assert_eq!(e.session().track(a).unwrap().mixer.writing, vec![AutoParam::Volume, AutoParam::Mute]);
        assert_eq!((e.undo_history().len(), e.journal.len(), e.revision), (undo, journal, rev));
        assert!(!e.is_dirty(), "naming lanes is not an edit");
        e.set_writing(8, &[(b, vec![AutoParam::Volume])]);
        assert!(e.session().track(a).unwrap().mixer.writing.is_empty(), "a track not named names none");
        e.undo();
        assert_eq!(e.session().write_serial, 8, "undo keeps the step number");
        assert_eq!(e.session().track(b).unwrap().mixer.writing, vec![AutoParam::Volume], "undo keeps the named lanes");
        let same = e.session_arc();
        e.set_writing(8, &[(b, vec![AutoParam::Volume])]);
        assert!(Arc::ptr_eq(&same, &e.session_arc()), "no change, no copy");
        let saved = serde_json::to_value(e.session()).unwrap().to_string();
        assert!(!saved.contains("write_serial") && !saved.contains("\"writing\""), "never saved");
    }

    /// A relative grab (`Mixer::grab`) and a write pass's floor (`Session::write_floor`) are
    /// runtime state like the named lanes (review of the A1/H2 integration, B2): undo and redo keep
    /// the current ones. A grab begun before a drag's first edit is in that edit's stored
    /// document; undoing the drag after the grab ended must not bring the grab back (a later
    /// absolute move would take its displacement), and undoing during a pass must not bring back
    /// another pass's floor (the mix would flag every report).
    /// Negative control: `keep_runtime_state` not carrying them (undo restores the stored grab and
    /// floor).
    #[test]
    fn undo_and_redo_keep_the_current_grab_and_write_floor() {
        let mut e = crate::demo::demo_engine();
        let a = e.session().tracks[0].id;
        e.set_write_floor(0);
        e.set_grab(a, Some(transit_model::Grab { id: 3, shown_db: -10.0 }));
        e.execute_merged("mix.volume", &json!({"tracks": [a.0], "db": -9.0}), "fader").unwrap();
        e.end_merge();
        e.set_grab(a, None);
        e.set_write_floor(7_000);
        e.undo();
        assert_eq!(e.session().track(a).unwrap().mixer.grab, None, "undo keeps the grab ended");
        assert_eq!(e.session().write_floor, 7_000, "undo keeps the pass's floor");
        e.set_grab(a, Some(transit_model::Grab { id: 4, shown_db: -2.0 }));
        e.set_write_floor(9_000);
        e.redo();
        assert_eq!(e.session().track(a).unwrap().mixer.grab, Some(transit_model::Grab { id: 4, shown_db: -2.0 }), "redo keeps the current grab");
        assert_eq!(e.session().write_floor, 9_000, "redo keeps the current floor");
    }
}
