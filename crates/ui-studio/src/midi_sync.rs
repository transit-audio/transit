//! MIDI sync (ADR 0043 section 5; amendment 2026-12-07 (2), installments 1e and 1f): the state
//! every surface reads (the Audio Devices > MIDI rows, EXT in the transport bar, the `midi.sync`
//! command family's replies, the status line), derived from the stored preferences and what the
//! runtime publishes.
//!
//! One derivation ([`StudioApp::sync_view`]) gives each output port its configured-sending, served,
//! suspended, hosted and open facts, its caption (item 5's ordered table) or fault card, its fault
//! identity and Resync readiness (item 4's checks 3 to 9), and each input port its route (item 3,
//! rule 2, from the guard configuration in force). Input following ([`follow`]) gives the source
//! state, the source generation handed to the Player and the followed source's texts.
//!
//! What runs here: the commands ([`commands`]), the settings rows ([`rows`], [`follow_rows`]), EXT
//! ([`ext`]), the followed source's messages through admission ([`source_input`]), the served
//! outputs handed to the Player every step ([`StudioApp::served_sync_outputs`]) and the status line
//! shown once per fault identity ([`StudioApp::announce_sync_faults`]).

pub(crate) mod commands;
pub(crate) mod ext;
pub(crate) mod follow;
pub(crate) mod follow_rows;
pub(crate) mod rows;
pub(crate) mod source_input;

use crate::StudioApp;
use serde_json::{Value, json};
use transit_model::midi_sync::{EffectiveOutput, OutputSync, SyncMode, SyncPort, SyncPrefs};
use transit_model::{MidiOutPort, TransportProfiles};
use transit_playback::player::midi_out::sync::Status;
use transit_playback::player::{LastResync, MidiGuardView, ResyncResult, SyncOpenState, SyncStatus};

/// Output captions (item 5), in the table's order.
pub(crate) const CAPTION_DISCONNECTED: &str =
    "Not connected. Your settings are kept. When it returns it stays stopped until transit starts, or until you press Resync if a sync fault shows.";
pub(crate) const CAPTION_BEYOND_LIMIT: &str = "Not sending: sync can be set for at most 16 MIDI outputs.";
pub(crate) const CAPTION_NOT_RUNNING: &str = "Not sending: MIDI output is not running.";
pub(crate) const CAPTION_WAITING: &str = "Not sending: waiting for MIDI output.";
pub(crate) const CAPTION_OPEN_FAILED: &str = "Not sending: could not open this port.";
pub(crate) const CAPTION_PREPARING: &str = "Not sending yet: transit is preparing this output.";
pub(crate) const CAPTION_NO_TIMING: &str = "Waiting for audio timing: the device stays stopped until transit's audio timing is available.";
pub(crate) use transit_playback::player::midi_out::sync::{
    OUTSIDE_SPP_RANGE as CAPTION_OUTSIDE, PATTERN_RESTART as CAPTION_PATTERN, SYNC_FAULT, WAITING_FOR_SIXTEENTH as CAPTION_SIXTEENTH,
};
/// The fault card's line when the last Resync for this fault was uncertain.
pub(crate) const CARD_UNCERTAIN: &str = "Resync did not run: transit's position is not certain yet. Start the transport, or press Resync again.";
/// The input block's caption while sending transport to that device suspends its buttons.
pub(crate) const BUTTONS_SUSPENDED: &str = "Transport buttons suspended: sending transport to this device";
/// The output group's heading and its empty state.
pub(crate) const HEADING: &str = "Send sync to MIDI devices";
pub(crate) const NO_OUTPUTS: &str = "No MIDI outputs available";
/// The disabled Song Position on locate's hover.
pub(crate) const SONG_POSITION_NEEDS_TRANSPORT: &str = "Turn on Transport to send Song Position.";
/// The disabled Idle clock's hover (slice 2).
pub(crate) const IDLE_CLOCK_NEEDS_CLOCK: &str = "Turn on Clock to send tempo while stopped.";
/// The fault card's second line for a Clock-only port (slice 2): no transport byte can reset it.
pub(crate) const CARD_CLOCK_ONLY: &str = "The device's song position must be reset on the device itself.";
/// The not-exclusive reason's last case (installment 1b; ADR 0043 section 1).
pub(crate) use transit_model::midi_sync::REFUSED_NOT_EXCLUSIVE;

/// A successful sync change that could not be saved (item 4: a successful change saves `ui.json`):
/// the command's error, followed by the file error; the change is rolled back.
pub(crate) const SAVE_FAILED: &str = "Sync settings could not be saved, so nothing was changed";

/// Resync refusals (item 4), in the checks' order; `{}` is the port's display name.
pub(crate) const RESYNC_TRANSPORT_OFF: &str = "Transport is off for {}: there is nothing to resync.";
pub(crate) const RESYNC_DISCONNECTED: &str = "{} is not connected. Resync after it returns.";
pub(crate) const RESYNC_BEYOND_LIMIT: &str = "{} is not sending: sync can be set for at most 16 MIDI outputs.";
pub(crate) const RESYNC_NOT_RUNNING: &str = "Resync could not be requested: MIDI output is not running.";
pub(crate) const RESYNC_NO_STATUS: &str = "Resync is not ready yet: waiting for MIDI output status.";
pub(crate) const RESYNC_OPEN_FAILED: &str = "{} could not be opened: there is nothing to resync yet.";
pub(crate) const RESYNC_PREPARING: &str = "Resync is not ready yet: transit is preparing this output.";
pub(crate) const RESYNC_NO_FAULT: &str = "There is no sync fault on {}.";
pub(crate) const RESYNC_NOT_SENDING_YET: &str = "Resync could not be requested: {} is not sending yet. Try again.";
pub(crate) const RESYNC_TRY_AGAIN: &str = "Resync could not be requested. Try again.";

/// `text` with its `{}` replaced by `port`.
pub(crate) fn named(text: &str, port: &str) -> String {
    text.replacen("{}", port, 1)
}

/// What the runtime published, read once for a frame or a command.
#[derive(Clone, Debug, Default)]
pub(crate) struct World {
    /// The MIDI backend the Player's MIDI side opened.
    pub backend: Option<String>,
    /// The output ports the current backend enumerates (`None`: unknown this time, the MIDI side
    /// was busy).
    pub outputs: Option<Vec<SyncPort>>,
    /// The input ports the current backend enumerates.
    pub inputs: Vec<SyncPort>,
    /// `inputs` is known this time (false: the MIDI side was busy or there is no Player).
    pub inputs_known: bool,
    pub read: Read,
    pub guard: Option<MidiGuardView>,
    /// The current output worker's instance (`None`: not known, every status read counts): a status
    /// another worker published counts as none (item 5, row 5; Resync check 6).
    pub worker: Option<u64>,
}

/// The hosted transport sender's state as the interface reads it.
#[derive(Clone, Debug, Default)]
pub(crate) enum Read {
    /// No Player.
    #[default]
    NoPlayer,
    /// The Player has no MIDI output worker.
    NoMidi,
    /// The MIDI side was busy: no status this time.
    Busy,
    Status(SyncStatus),
}

impl Read {
    /// MIDI output is known not to run (caption row 4, Resync check 5).
    fn not_running(&self) -> bool {
        matches!(self, Self::NoPlayer | Self::NoMidi)
    }

    fn status(&self) -> Option<&SyncStatus> {
        match self {
            Self::Status(s) => Some(s),
            _ => None,
        }
    }
}

/// The interface's sync state between frames.
#[derive(Default)]
pub(crate) struct State {
    /// Fault identities (worker instance, port, count) already met: each begins a status line at
    /// most once, whether its line was shown or throttled.
    announced: Vec<(u64, MidiOutPort, u64)>,
    /// The message channel's per-device throttle for fault lines: each device's last emitted
    /// line's arrival stamp (the host's monotonic time when the fault was first seen), in ns.
    fault_lines: std::collections::BTreeMap<String, u64>,
    /// A sync row's refused command, shown at the top of the sync rows until the next accepted
    /// sync change or until the window closes (item 5, Availability).
    pub(crate) error: Option<String>,
    /// The source generation and the effective source handed to the Player (item 3, rule 6).
    pub(crate) follow: follow::Tracker,
    /// What EXT drew this frame (none in state `none`): its rect, look and hover pane.
    pub(crate) ext_drawn: Option<ext::ExtDrawn>,
    /// Tests: the runtime facts instead of the Player's.
    #[cfg(test)]
    pub(crate) world: Option<World>,
    /// Tests: the Player's Resync admission outcome instead of a Player, and the requests made.
    #[cfg(test)]
    pub(crate) resync: Option<(transit_playback::player::SyncResyncAdmission, Vec<(MidiOutPort, u64, u64)>)>,
}

/// A port as the Player names an output.
pub(crate) fn out_port(port: &SyncPort) -> MidiOutPort {
    MidiOutPort { backend: port.backend.clone(), name: port.name.clone(), ordinal: port.ordinal, id: port.id.clone() }
}

/// A port the MIDI side enumerates, as sync preferences name it.
macro_rules! sync_port {
    ($key:expr) => {{
        let key = $key;
        SyncPort { backend: key.backend.as_str().into(), name: key.name.clone(), ordinal: key.ordinal, id: key.id.clone() }
    }};
}

/// A port in replies (`{backend, name, ordinal, id}`).
pub(crate) fn port_json(port: &SyncPort) -> Value {
    json!({"backend": port.backend, "name": port.name, "ordinal": port.ordinal, "id": port.id})
}

/// What shows under a configured sending output's row (item 5's table), or the fault card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Caption {
    Text(&'static str),
    FaultCard,
}

/// One output port as every surface reads it.
#[derive(Clone, Debug)]
pub(crate) struct OutputView {
    pub port: SyncPort,
    /// `<port>`: the name, or `<name> · port <ordinal + 1>` when two listed ports share it.
    pub display: String,
    pub connected: bool,
    /// The first stored entry (defaults when none).
    pub entry: OutputSync,
    /// Configured sending: its stored Transport or Clock is on.
    pub sending: bool,
    pub served: bool,
    /// Same device as the effective source: not served (12-06 ruling 6).
    pub suspended: bool,
    pub hosted: bool,
    pub open: Option<SyncOpenState>,
    /// The unresolved fault's identity (worker instance, count) while served.
    pub fault: Option<(u64, u64)>,
    pub last_resync: Option<LastResync>,
    pub caption: Option<Caption>,
    /// The first Resync check from 3 to 9 that fails, `None` when Resync is ready.
    pub resync_block: Option<String>,
    pub effective: EffectiveOutput,
}

/// One input port.
#[derive(Clone, Debug)]
pub(crate) struct InputView {
    pub port: SyncPort,
    pub connected: bool,
    pub mode: SyncMode,
    pub delay_ms: f32,
    pub requested: bool,
    pub entries: usize,
    pub route: &'static str,
}

/// Everything the surfaces read.
#[derive(Clone, Debug)]
pub(crate) struct SyncView {
    pub exclusive_ok: bool,
    pub not_exclusive: Option<String>,
    pub rendering: bool,
    pub outputs: Vec<OutputView>,
    pub inputs: Vec<InputView>,
    pub backend: Option<String>,
    /// The worker instance whose status was read.
    pub instance: Option<u64>,
}

fn mode_name(mode: SyncMode) -> &'static str {
    match mode {
        SyncMode::Off => "off",
        SyncMode::Transport => "transport",
        SyncMode::TransportAndClock => "transport_and_clock",
    }
}

/// The route of input `port` (item 3, rule 2) for a port that is not the effective source handed
/// to the Player: [`follow::route`] without a current source.
pub(crate) fn input_route(port: &SyncPort, connected: bool, profiles: &TransportProfiles, guard: Option<&MidiGuardView>) -> &'static str {
    follow::route(port, connected, profiles, guard, None)
}

/// The output `out` is a device of the effective source `source` (12-06 ruling 6).
pub(crate) fn same_device_as(source: Option<&SyncPort>, out: &SyncPort) -> bool {
    source.is_some_and(|s| transit_model::same_midi_device(&s.backend, &s.name, &s.id, &out_port(out)))
}

/// Display names: two listed ports of one backend sharing a name read `<name> · port <n>`.
fn display_names(ports: &[SyncPort]) -> Vec<String> {
    ports
        .iter()
        .map(|p| {
            let shared = ports.iter().filter(|o| o.backend == p.backend && o.name == p.name).count() > 1;
            if shared { format!("{} · port {}", p.name, u64::from(p.ordinal) + 1) } else { p.name.clone() }
        })
        .collect()
}

impl StudioApp {
    /// What the runtime published now (tests: the injected facts).
    pub(crate) fn sync_world(&self) -> World {
        #[cfg(test)]
        if let Some(world) = &self.midi_sync.world {
            return world.clone();
        }
        let Some(player) = &self.player else { return World::default() };
        let status = player.midi_status().ok();
        let backend = status.as_ref().and_then(|s| s.backend).map(|b| b.as_str().to_owned());
        // The output worker lists its backend's output ports; the device thread its input ports.
        let outputs = status.as_ref().map(|s| s.output.ports.iter().map(|p| sync_port!(&p.key)).collect());
        let inputs = status.as_ref().map(|s| s.inputs.iter().map(|p| sync_port!(&p.key)).collect()).unwrap_or_default();
        let inputs_known = status.is_some();
        let read = match player.midi_sync_read() {
            transit_playback::player::SyncRead::NoMidi => Read::NoMidi,
            transit_playback::player::SyncRead::Busy => Read::Busy,
            transit_playback::player::SyncRead::Status(s) => Read::Status(s),
        };
        World { backend, outputs, inputs, inputs_known, read, guard: player.midi_guard_view(), worker: player.midi_sync_instance() }
    }

    /// The not-exclusive reason (item 4), `None` while `exclusive_ok`: Rendering, then the host's
    /// fault refusal, then the stop sentence.
    pub(crate) fn sync_not_exclusive(&self) -> Option<String> {
        if self.host_capabilities().exclusive_ok {
            return None;
        }
        Some(if self.render_in_progress() {
            crate::finish::REALTIME_REFUSED_TRANSPORT.to_owned()
        } else if self.player.is_some() && self.lifecycle.faulted {
            transit_playback::PlayerError::Faulted.to_string()
        } else {
            REFUSED_NOT_EXCLUSIVE.to_owned()
        })
    }

    /// The derivation every surface reads.
    pub(crate) fn sync_view(&self, world: &World) -> SyncView {
        let prefs = &self.ui.midi_sync;
        let not_exclusive = self.sync_not_exclusive();
        let rendering = self.render_in_progress();
        let connected_outputs = world.outputs.clone().unwrap_or_default();
        // Outputs: the connected ports of the current backend, then every stored port (any
        // backend), one entry per port, from its first stored entry.
        let mut ports: Vec<SyncPort> = Vec::new();
        for p in connected_outputs.iter().chain(prefs.output_ports().map(|o| &o.port)) {
            if !ports.iter().any(|q| q.same_port(p)) {
                ports.push(p.clone());
            }
        }
        let names = display_names(&ports);
        // Only the current worker's status counts (a retired worker's is none).
        let status = world.read.status().filter(|s| world.worker.is_none_or(|w| w == s.instance));
        let source = prefs.effective_source().map(|i| &i.port);
        let outputs = ports
            .iter()
            .zip(names)
            .map(|(port, display)| {
                let connected = connected_outputs.iter().any(|c| c.same_port(port));
                let entry = prefs.output(port).cloned().unwrap_or_else(|| OutputSync { port: port.clone(), ..OutputSync::default() });
                let sending = entry.transport || entry.clock;
                let beyond = prefs.beyond_limit(port);
                let suspended = same_device_as(source, port);
                let served = sending && !beyond && connected && !suspended;
                let key = out_port(port);
                let hosted_status = status.and_then(|s| s.hosted(&key));
                let record = status.and_then(|s| s.record(&key));
                let fault =
                    (served && record.is_some_and(|r| r.unresolved)).then(|| (status.map_or(0, |s| s.instance), record.map_or(0, |r| r.faults)));
                let caption = sending.then(|| {
                    if !connected {
                        Some(Caption::Text(CAPTION_DISCONNECTED))
                    } else if suspended {
                        Some(Caption::Text(follow::CAPTION_SUSPENDED))
                    } else if beyond {
                        Some(Caption::Text(CAPTION_BEYOND_LIMIT))
                    } else if world.read.not_running() {
                        Some(Caption::Text(CAPTION_NOT_RUNNING))
                    } else if hosted_status.is_none() {
                        Some(Caption::Text(CAPTION_WAITING))
                    } else if hosted_status.is_some_and(|h| h.open == Some(SyncOpenState::Failed)) {
                        Some(Caption::Text(CAPTION_OPEN_FAILED))
                    } else if hosted_status.is_some_and(|h| h.status == Status::GuardPending) {
                        Some(Caption::Text(CAPTION_PREPARING))
                    } else if fault.is_some() {
                        Some(Caption::FaultCard)
                    } else {
                        match hosted_status.map(|h| h.status) {
                            Some(Status::NoPresentation) => Some(Caption::Text(CAPTION_NO_TIMING)),
                            Some(Status::OutsideSppRange) => Some(Caption::Text(CAPTION_OUTSIDE)),
                            Some(Status::WaitingForSixteenth) => Some(Caption::Text(CAPTION_SIXTEENTH)),
                            _ if entry.transport && !entry.song_position => Some(Caption::Text(CAPTION_PATTERN)),
                            _ => None,
                        }
                    }
                });
                let resync_block = if rendering {
                    Some(crate::finish::REALTIME_REFUSED_TRANSPORT.to_owned())
                } else if !sending {
                    Some(named(RESYNC_TRANSPORT_OFF, &display))
                } else if !connected {
                    Some(named(RESYNC_DISCONNECTED, &display))
                } else if suspended {
                    Some(named(follow::RESYNC_SUSPENDED, &display))
                } else if beyond {
                    Some(named(RESYNC_BEYOND_LIMIT, &display))
                } else if world.read.not_running() {
                    Some(RESYNC_NOT_RUNNING.to_owned())
                } else if hosted_status.is_none() {
                    Some(RESYNC_NO_STATUS.to_owned())
                } else if hosted_status.is_some_and(|h| h.open == Some(SyncOpenState::Failed)) {
                    Some(named(RESYNC_OPEN_FAILED, &display))
                } else if hosted_status.is_some_and(|h| h.status == Status::GuardPending) {
                    Some(RESYNC_PREPARING.to_owned())
                } else if fault.is_none() {
                    Some(named(RESYNC_NO_FAULT, &display))
                } else {
                    None
                };
                let switches = prefs.effective_output(port);
                OutputView {
                    port: port.clone(),
                    display,
                    connected,
                    sending,
                    served,
                    suspended,
                    hosted: hosted_status.is_some(),
                    open: hosted_status.and_then(|h| h.open),
                    fault,
                    last_resync: record.and_then(|r| r.last_resync),
                    caption: caption.flatten(),
                    resync_block,
                    effective: if served { switches } else { EffectiveOutput::OFF },
                    entry,
                }
            })
            .collect();
        // Inputs: the connected ports of the current backend and every stored input entry, one
        // entry per port.
        let mut inputs: Vec<SyncPort> = world.inputs.clone();
        for entry in &prefs.inputs {
            if !inputs.iter().any(|p| p.same_port(&entry.port)) {
                inputs.push(entry.port.clone());
            }
        }
        let inputs = inputs
            .into_iter()
            .map(|port| {
                let entries: Vec<_> = prefs.inputs.iter().filter(|i| i.port.same_port(&port)).collect();
                let connected = world.inputs.iter().any(|p| p.same_port(&port));
                let mode = entries.iter().find(|i| i.mode != SyncMode::Off).map_or(SyncMode::Off, |i| i.mode);
                InputView {
                    route: follow::route(&port, connected, &self.ui.midi_transport, world.guard.as_ref(), self.midi_sync.follow.current.as_ref()),
                    connected,
                    mode,
                    delay_ms: entries.first().map_or(0.0, |i| i.input_delay_ms()),
                    requested: mode != SyncMode::Off,
                    entries: entries.len(),
                    port,
                }
            })
            .collect();
        SyncView {
            exclusive_ok: not_exclusive.is_none(),
            not_exclusive,
            rendering,
            outputs,
            inputs,
            backend: world.backend.clone(),
            instance: status.map(|s| s.instance),
        }
    }

    /// The state every `midi.sync` command answers (item 4).
    pub(crate) fn sync_reply(&self) -> Value {
        let world = self.sync_world();
        let view = self.sync_view(&world);
        let follow = self.follow_view(&world);
        let outputs: Vec<Value> = view
            .outputs
            .iter()
            .map(|o| {
                json!({
                    "port": port_json(&o.port),
                    "connected": o.connected,
                    "transport": o.entry.transport,
                    "song_position": o.entry.song_position,
                    "clock": o.entry.clock,
                    "idle_clock": o.entry.idle_clock,
                    "delay_ms": o.entry.output_delay_ms(),
                    "effective": {"transport": o.effective.transport, "song_position": o.effective.song_position, "clock": o.effective.clock, "idle_clock": o.effective.idle_clock},
                    "sending": o.sending,
                    "served": o.served,
                    "hosted": o.hosted,
                    "open": o.open.map(|s| match s { SyncOpenState::Open => "open", SyncOpenState::Failed => "failed" }),
                    "suspended": o.suspended,
                    "status": o.caption.map(|c| match c { Caption::Text(t) => t, Caption::FaultCard => SYNC_FAULT }),
                    "fault": o.fault.map(|(worker, count)| json!({"worker": worker, "count": count})),
                    "resync_ready": o.resync_block.is_none(),
                    "last_resync": o.last_resync.map(|r| json!({"worker": r.worker, "count": r.count, "outcome": match r.result {
                        ResyncResult::Recovered => "recovered",
                        ResyncResult::Uncertain => "uncertain",
                        ResyncResult::Stale => "stale",
                        ResyncResult::Inactive => "inactive",
                    }})),
                })
            })
            .collect();
        let inputs: Vec<Value> = view
            .inputs
            .iter()
            .map(|i| {
                json!({
                    "port": port_json(&i.port),
                    "connected": i.connected,
                    "mode": mode_name(i.mode),
                    "delay_ms": i.delay_ms,
                    "requested": i.requested,
                    "entries": i.entries,
                    "route": i.route,
                })
            })
            .collect();
        json!({
            "exclusive_ok": view.exclusive_ok,
            "not_exclusive_reason": view.not_exclusive,
            "follow": {
                "available": transit_model::midi_sync::FOLLOW_AVAILABLE,
                "state": follow.state,
                "effective": follow.effective(),
                "source": follow.source.as_ref().map(port_json),
                "mode": mode_name(follow.mode),
                "following": follow.following,
                "route": follow.route,
            },
            "inputs": inputs,
            "outputs": outputs,
        })
    }

    /// The outputs the hosted transport sender serves (item 2, rule 6): configured sending, within
    /// the limit and connected, each from its first stored entry with its effective switches.
    /// `None` when the connected ports are not known this time (the MIDI side was busy): the
    /// configuration already handed over stays.
    pub(crate) fn served_sync_outputs(&self, world: &World) -> Option<Vec<transit_playback::player::SyncOutput>> {
        let connected = world.outputs.as_ref()?;
        Some(served_outputs(&self.ui.midi_sync, connected))
    }

    /// The configured sending outputs whose device is not connected (handed to the sender with the
    /// served ones, [`absent_outputs`]); `None` when the connected ports are not known this time.
    pub(crate) fn absent_sync_outputs(&self, world: &World) -> Option<Vec<MidiOutPort>> {
        let connected = world.outputs.as_ref()?;
        Some(absent_outputs(&self.ui.midi_sync, connected))
    }

    /// The status line when a fault begins (item 5): `<port>: MIDI sync fault: resync required`
    /// for a served port's unresolved fault with a new identity, through the message channel and
    /// its per-device throttle (ADR 0043, the 2026-12-05 status rules): stamped with its arrival
    /// (the host's monotonic time of the frame that first sees it), emitted when it is that
    /// device's first line or its stamp is at least 1 s after the device's last emitted line,
    /// otherwise suppressed (never delayed). A kept fault shown again (the same identity) begins no
    /// line, nor does a suppressed one later.
    pub(crate) fn announce_sync_faults(&mut self, view: &SyncView) {
        let instance = view.instance;
        let stamp = u64::try_from(self.host_now.as_nanos()).unwrap_or(u64::MAX);
        for o in &view.outputs {
            let Some((worker, count)) = o.fault else { continue };
            let key = (worker, out_port(&o.port), count);
            if self.midi_sync.announced.contains(&key) {
                continue;
            }
            self.midi_sync.announced.push(key);
            if self.midi_sync.fault_lines.get(&o.display).is_some_and(|last| stamp.saturating_sub(*last) < 1_000_000_000) {
                continue;
            }
            self.midi_sync.fault_lines.insert(o.display.clone(), stamp);
            self.status.set(format!("{}: {SYNC_FAULT}", o.display));
        }
        // Identities of a retired worker can never come back.
        if let Some(instance) = instance {
            self.midi_sync.announced.retain(|(worker, _, _)| *worker == instance);
        }
    }
}

/// The served outputs from the stored preferences and the connected ports (see
/// [`StudioApp::served_sync_outputs`]). Each is named by the connected port's identity (the one the
/// backend enumerates now, so a saved port whose device was renamed is served, looked up, guarded
/// and resynced under its current name); every lookup matches ports by [`SyncPort::same_port`]. An
/// output of the effective source's device is never served (12-06 ruling 6): following that
/// device suspends sending to it.
pub(crate) fn served_outputs(prefs: &SyncPrefs, connected: &[SyncPort]) -> Vec<transit_playback::player::SyncOutput> {
    let source = prefs.effective_source().map(|i| &i.port);
    prefs
        .output_ports()
        .filter_map(|o| {
            let present = connected.iter().find(|c| c.same_port(&o.port))?;
            if same_device_as(source, present) || same_device_as(source, &o.port) {
                return None;
            }
            let effective = prefs.effective_output(&o.port);
            (effective.transport || effective.clock).then(|| transit_playback::player::SyncOutput {
                port: out_port(present),
                config: transit_playback::player::midi_out::sync::PortConfig {
                    transport: effective.transport,
                    song_position: effective.song_position,
                    clock: effective.clock,
                    idle_clock: effective.idle_clock,
                    output_delay_ms: f64::from(o.output_delay_ms()),
                },
            })
        })
        .collect()
}

/// The outputs configured sending (effective Transport or Clock) whose device the connected ports do
/// not list: the hosted sender keeps an output reconnect's hold only for these (ADR 0043 section 6),
/// so a port turned off while its device was gone is an initial open when it is turned on again.
pub(crate) fn absent_outputs(prefs: &SyncPrefs, connected: &[SyncPort]) -> Vec<MidiOutPort> {
    prefs
        .output_ports()
        .filter(|o| !connected.iter().any(|c| c.same_port(&o.port)))
        .filter(|o| {
            let effective = prefs.effective_output(&o.port);
            effective.transport || effective.clock
        })
        .map(|o| out_port(&o.port))
        .collect()
}

#[cfg(test)]
mod app_follow_admission_tests;
#[cfg(test)]
mod app_follow_ingress_tests;
#[cfg(test)]
mod app_follow_tests;
#[cfg(test)]
mod app_sync_tests;
#[cfg(test)]
mod command_tests;
#[cfg(test)]
mod follow_tests;
#[cfg(test)]
mod save_tests;
#[cfg(test)]
mod tests;
