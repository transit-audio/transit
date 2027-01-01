//! Following a MIDI input (ADR 0043 amendment 2026-12-07 (2), items 3, 5 and 6; installment 1f):
//! the one state derivation the Follow rows, the sync source line, EXT, its hover pane, the
//! command replies and the runtime read.
//!
//! - [`StudioApp::follow_view`]: item 3, rule 2's seven states from the stored preferences
//!   ([`SyncPrefs::request_state`]: none, ambiguous, unavailable, off, or an effective source), the
//!   connection, and the guard configuration in force the MIDI side reports
//!   ([`transit_playback::player::MidiGuardView`]): an effective source is `missing` while its port
//!   is not connected, `pending` until the configuration in force follows it with the current
//!   source generation and holds no output of its device and its port is attached (control's
//!   buttons switch, which the input callback and the ingress worker read for every message, is
//!   then what judges a fresh Start), then `following`.
//! - [`StudioApp::push_sync_source`]: the effective source handed to the Player every frame and
//!   after every sync change, with its **source generation** (rule 6): a new one at every change of
//!   the effective source (its appearance, its disappearance, another port or mode), at its port's
//!   reconnection and for a new Player's MIDI side. The MIDI side makes each change a guard
//!   revision, so the source's port is `blocked` until it is acknowledged.
//! - The texts: the input captions, the sync source line and its warning card (item 5), EXT's
//!   look and its hover pane (item 6), the output caption and Resync refusal of a suspended output.

use super::*;
use transit_model::midi_sync::RequestState;
use transit_playback::player::MidiGuardSource;

/// Input captions (item 5), one under a Follow row.
pub(crate) const CAPTION_IN_DISCONNECTED: &str = "Not connected. Your settings are kept. Transport will not start by itself when it returns.";
pub(crate) const CAPTION_SET_NOT_FOLLOWED: &str = "Set, not followed.";
pub(crate) const CAPTION_UNAVAILABLE: &str = "Transport and Clock is not available in this build. Your choice is kept.";
pub(crate) const CAPTION_OFF: &str = "Chosen as the sync source. Following is off: switch on EXT in the transport bar.";
pub(crate) const CAPTION_PENDING: &str = "Starting to follow this device.";
pub(crate) const CAPTION_FOLLOWING_IGNORED: &str =
    "Following, but Transport buttons is off: this device's Start, Stop, Continue and Song Position are ignored.";
pub(crate) const CAPTION_FOLLOWING: &str = "Following this device's Start, Stop, Continue and Song Position.";
/// The warning card under the sync source line in state `ambiguous`.
pub(crate) const WARNING_AMBIGUOUS: &str = "More than one input was set to follow sync, so none is followed. Choose one.";
/// An output of the effective source's device (item 5, caption row 2; item 4, Resync check 4).
pub(crate) const CAPTION_SUSPENDED: &str = "Sending is suspended: this device is the sync source.";
/// A sending output while transit follows an external clock (the maintainer, 2026-12-18: sending
/// and following at once is deferred past 0.8.0): its row's caption and EXT's hover pane line.
pub(crate) const CAPTION_NOT_SENDING: &str = "Not sending sync while following an external clock.";
pub(crate) const RESYNC_SUSPENDED: &str = "Sending to {} is suspended: this device is the sync source.";
/// A real-time render refused while there is an effective source (item 6).
pub(crate) const RENDER_REFUSED: &str = "Switch off EXT to render in real time: transit must run on its own transport.";
/// The hover pane's last line.
pub(crate) const PANE_SETUP: &str = "Set up in Audio Devices > MIDI";
/// Clock Lost (slice 6): the hover pane's state line, and the status line's Note when it happens.
pub(crate) const CLOCK_LOST_STATE: &str = "Clock lost: no clock came from this device for a beat, so transit stopped.";
pub(crate) const CLOCK_LOST_NOTE: &str = "Clock lost: no clock from the sync source for a beat, so transit stopped.";
/// Item 10.2's what-to-do line once the device's position is lost (item 5.9 b).
pub(crate) const TODO_POSITION_LOST: &str = "Stop the device and start it again.";

/// The source generation and what it was taken for, between frames.
#[derive(Default, Debug)]
pub(crate) struct Tracker {
    /// The current source generation (rule 6).
    pub(crate) generation: u64,
    /// The effective source last seen (stored port and mode) with the Player MIDI side it was
    /// handed to, and whether its port was connected.
    last: Option<(Option<(SyncPort, SyncMode)>, u32, bool)>,
    /// The effective source as handed to the Player now.
    pub(crate) current: Option<MidiGuardSource>,
    /// The followed source's state the ingress worker published for the current generation (clock
    /// follow slice 1; `super::clock_tempo`).
    pub(crate) clock: Option<transit_playback::player::FollowState>,
    /// Clock follow (slice 3): the last places and tempo the streamed clips were
    /// primed for while following and stopped (Start target, retained position, BPM x 10).
    pub(crate) primed: Option<(i64, i64, i64)>,
    /// Clock follow: the tempo the followed source was last tracked at, with its port, kept for
    /// priming streamed clips while the source has no tracked tempo (`super::clock_tempo`'s
    /// `priming_tempo`, the one place that reads or writes it). No surface shows it.
    pub(crate) priming_tempo: Option<(SyncPort, f64)>,
    /// Clock follow (slice 4): a local Play pending while the master owns transport
    /// (a join, or Waiting for external start; `super::follow_wait`).
    pub(crate) wait: Option<super::follow_wait::Wait>,
    /// Clock follow: the status line shows "Waiting for clock" (item 5.2).
    pub(crate) clock_wait: bool,
    /// Clock follow (slice 6): the callback stopped followed playback of the current
    /// generation at Clock Lost, and nothing has started it since.
    pub(crate) lost: bool,
}

/// An input mode's name in texts (`<mode>`).
pub(crate) fn mode_text(mode: SyncMode) -> &'static str {
    match mode {
        SyncMode::TransportAndClock => "Transport and Clock",
        _ => "Transport",
    }
}

/// The state every following surface reads (item 3, rule 2).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FollowView {
    /// `none`, `ambiguous`, `unavailable`, `off`, `missing`, `pending` or `following`.
    pub state: &'static str,
    /// The requested port as stored (`None` in `none` and `ambiguous`).
    pub source: Option<SyncPort>,
    /// `<port>`: its display name.
    pub display: String,
    pub connected: bool,
    pub mode: SyncMode,
    /// Stored following is on.
    pub following: bool,
    /// The source port's message route (`None` in `none` and `ambiguous`).
    pub route: Option<&'static str>,
    /// The display names of the outputs served with Transport.
    pub served: Vec<String>,
    /// Clock Lost (slice 6): followed playback stopped for lack of clock.
    pub clock_lost: bool,
    /// Sending outputs are configured, and none is sent to while following a clock.
    pub not_sending: bool,
}

impl FollowView {
    /// The state is `missing`, `pending` or `following`: there is an effective source.
    pub(crate) fn effective(&self) -> bool {
        matches!(self.state, "missing" | "pending" | "following")
    }

    /// `<port>`, or `<port> (disconnected)`.
    fn port_text(&self) -> String {
        if self.connected { self.display.clone() } else { format!("{} (disconnected)", self.display) }
    }

    /// The sync source line (item 5).
    pub(crate) fn source_line(&self) -> String {
        let mode = mode_text(self.mode);
        match self.state {
            "none" | "ambiguous" => "Sync source: none".to_owned(),
            "unavailable" => format!("Sync source: {} · {mode} (not available in this build)", self.port_text()),
            "off" => format!("Sync source: {} · {mode} · following off", self.port_text()),
            _ => format!("Sync source: {} · {mode} · following", self.port_text()),
        }
    }

    /// The caption under the Follow row of `port` (item 5): for a disconnected requesting row and
    /// an ambiguous requesting row any row; the others only for the requested source's row.
    pub(crate) fn input_caption(&self, port: &SyncPort, mode: SyncMode, connected: bool) -> Option<&'static str> {
        if mode != SyncMode::Off && !connected {
            return Some(CAPTION_IN_DISCONNECTED);
        }
        if self.state == "ambiguous" {
            return (mode != SyncMode::Off).then_some(CAPTION_SET_NOT_FOLLOWED);
        }
        if !self.source.as_ref().is_some_and(|s| s.same_port(port)) {
            return None;
        }
        match (self.state, self.route) {
            ("unavailable", _) => Some(CAPTION_UNAVAILABLE),
            ("off", _) => Some(CAPTION_OFF),
            ("pending", _) => Some(CAPTION_PENDING),
            ("following", Some("ignored")) => Some(CAPTION_FOLLOWING_IGNORED),
            ("following", Some("follow")) => Some(CAPTION_FOLLOWING),
            _ => None,
        }
    }

    /// EXT's look (item 6): `None` when nothing is shown, else (lit, triangle, dashed).
    pub(crate) fn ext_look(&self) -> Option<ExtLook> {
        let look = |lit, warning, dashed| Some(ExtLook { lit, warning, dashed });
        match self.state {
            "none" => None,
            "ambiguous" => look(false, true, false),
            "unavailable" => look(false, false, false),
            "off" => look(false, false, !self.connected),
            "missing" => look(true, true, true),
            "following" if self.route == Some("ignored") || self.clock_lost => look(true, true, false),
            _ => look(true, false, false),
        }
    }

    /// EXT's hover pane (item 6).
    pub(crate) fn pane(&self) -> Pane {
        let mode = mode_text(self.mode).to_owned();
        let port = self.port_text();
        let on = "On: Start, Stop, Continue and Song Position follow this device.";
        let (warning, title, rows, state, todo): (bool, &str, bool, String, Option<&str>) = match self.state {
            "ambiguous" => (true, "No source", false, "More than one input is set to follow sync, so none is followed.".into(), Some("Choose one.")),
            "unavailable" => (
                false,
                "Not following",
                true,
                "Transport and Clock is not available in this build. Your choice is kept.".into(),
                Some("Choose Transport or Off for this device."),
            ),
            "off" => {
                let route = match self.route {
                    Some("buttons") => Some("This device's transport buttons still work: Start plays from the cursor."),
                    Some("ignored") => {
                        Some("This device's Transport buttons switch is off, so its Start, Stop, Continue and Song Position are ignored.")
                    }
                    Some("suspended") => Some("This device's transport buttons are suspended while transit sends transport to it."),
                    Some("blocked") => Some("This device's messages are ignored until the change has taken effect."),
                    _ => None,
                };
                let state = "Off: transit runs on its own clock and transport.";
                (false, "Not following", true, route.map_or_else(|| state.to_owned(), |r| format!("{state} {r}")), None)
            }
            "missing" => (
                true,
                "Source not connected",
                true,
                "Missing: the device is not connected. Your settings are kept.".into(),
                Some("Plug it back in, or choose another source. Playback will not start by itself when it returns."),
            ),
            "pending" => {
                (false, "Starting to follow", true, "Starting: this device's messages are ignored until following has started.".into(), None)
            }
            "following" if self.route == Some("ignored") => (
                true,
                "Following, but buttons are off",
                true,
                "On, but this device's Transport buttons switch is off, so its Start, Stop, Continue and Song Position are ignored.".into(),
                Some("Turn on Transport buttons for this device."),
            ),
            "following" if self.clock_lost => (true, "Clock lost", true, CLOCK_LOST_STATE.into(), Some(TODO_POSITION_LOST)),
            _ if self.served.is_empty() => (false, "Following transport", true, on.into(), None),
            _ => (false, "Following and sending", true, on.into(), None),
        };
        let mut lines = Vec::new();
        if rows {
            lines.push(("Source", port));
            lines.push(("Mode", mode));
        }
        if !self.served.is_empty() {
            lines.push(("Outputs", self.served.join(", ")));
        }
        if self.not_sending {
            lines.push(("Sync out", CAPTION_NOT_SENDING.to_owned()));
        }
        lines.push(("State", state));
        // Item 10.2's Device row (Transport and Clock): Position lost after Clock Lost.
        if self.clock_lost {
            lines.push(("Device", "Position lost".to_owned()));
        }
        Pane { warning, title, rows: lines, todo }
    }
}

/// EXT's look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExtLook {
    pub lit: bool,
    pub warning: bool,
    pub dashed: bool,
}

/// EXT's hover pane: a title (with a triangle-alert when `warning`), label/value rows, at most one
/// what-to-do line and, always last, [`PANE_SETUP`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pane {
    pub warning: bool,
    pub title: &'static str,
    pub rows: Vec<(&'static str, String)>,
    pub todo: Option<&'static str>,
}

/// The input route of `port` (item 3, rule 2's table): `disconnected`, `ignored` (its device's
/// Transport buttons switch off), `blocked` (moved by an unresolved transition, or the effective
/// source while the configuration in force does not yet follow it with the current generation, or
/// the source with an output of its device in the guard set, or the source whose port is not
/// attached yet), then its route in the
/// configuration in force: `follow`, `suspended` or `buttons`. `current` is the effective source
/// handed to the Player.
pub(crate) fn route(
    port: &SyncPort,
    connected: bool,
    profiles: &TransportProfiles,
    guard: Option<&MidiGuardView>,
    current: Option<&MidiGuardSource>,
) -> &'static str {
    if !connected {
        return "disconnected";
    }
    if profiles.get(&port.name).is_some_and(|p| !p.transport_buttons) {
        return "ignored";
    }
    let is_current = current.is_some_and(|s| s.port.same_port(port));
    let Some(guard) = guard else { return if is_current { "blocked" } else { "buttons" } };
    if guard.unresolved
        && guard
            .affected
            .iter()
            .any(|k| SyncPort { backend: k.backend.as_str().into(), name: k.name.clone(), ordinal: k.ordinal, id: k.id.clone() }.same_port(port))
    {
        return "blocked";
    }
    let device = guard.in_force.iter().any(|out| transit_model::same_midi_device(&port.backend, &port.name, &port.id, out));
    let in_force = guard.source.as_ref().is_some_and(|s| s.port.same_port(port));
    // The effective source is followed only once the configuration in force has it with the
    // current generation, holds no output of its device, and its port is attached (the view names
    // its opening only then).
    if is_current && (guard.source.as_ref() != current || device || guard.source_opening.is_none()) {
        return "blocked";
    }
    match (in_force, device) {
        (true, true) => "blocked",
        (true, false) => "follow",
        (false, true) => "suspended",
        (false, false) => "buttons",
    }
}

impl StudioApp {
    /// EXT is on (there is an effective source): a real-time render is refused with
    /// [`RENDER_REFUSED`]. Admission and the Bounce question both ask this.
    pub(crate) fn ext_refuses_render(&self) -> bool {
        self.ui.midi_sync.effective_source().is_some()
    }

    /// The derivation of item 3, rule 2 every following surface reads.
    pub(crate) fn follow_view(&self, world: &World) -> FollowView {
        let prefs = &self.ui.midi_sync;
        let current = self.midi_sync.follow.current.as_ref();
        let (state, entry) = match prefs.request_state() {
            RequestState::None => ("none", None),
            RequestState::Ambiguous => ("ambiguous", None),
            RequestState::Unavailable(i) => ("unavailable", Some(i)),
            RequestState::Off(i) => ("off", Some(i)),
            RequestState::Effective(i) => ("effective", Some(i)),
        };
        let connected = entry.is_some_and(|i| world.inputs.iter().any(|p| p.same_port(&i.port)));
        let route = entry.map(|i| route(&i.port, connected, &self.ui.midi_transport, world.guard.as_ref(), current));
        let state = match state {
            "effective" if !connected => "missing",
            "effective" => {
                let source = entry.map(|i| &i.port);
                let device = |g: &MidiGuardView| {
                    source.is_some_and(|p| g.in_force.iter().any(|out| transit_model::same_midi_device(&p.backend, &p.name, &p.id, out)))
                };
                // The port's opening matters only where its messages are taken: with its Transport
                // buttons off they are ignored, and the port may not be open at all.
                let ready = |g: &MidiGuardView| route == Some("ignored") || g.source_opening.is_some();
                let follows = world.guard.as_ref().is_some_and(|g| current.is_some() && g.source.as_ref() == current && !device(g) && ready(g));
                if follows { "following" } else { "pending" }
            }
            other => other,
        };
        let display = entry.map_or_else(String::new, |i| self.input_display(world, &i.port));
        let view = self.sync_view_outputs_served(world);
        FollowView {
            state,
            source: entry.map(|i| i.port.clone()),
            display,
            connected,
            mode: entry.map_or(SyncMode::Off, |i| i.mode),
            following: prefs.following_on(),
            route,
            served: view,
            clock_lost: state == "following" && self.midi_sync.follow.lost,
            not_sending: self.sync_send_held() && self.ui.midi_sync.output_ports().any(|o| o.transport || o.clock),
        }
    }

    /// `<port>` for the input `port`: its name, or `<name> · port <ordinal + 1>` when two listed
    /// input ports of its backend share it.
    pub(crate) fn input_display(&self, world: &World, port: &SyncPort) -> String {
        let mut ports: Vec<SyncPort> = world.inputs.clone();
        for entry in &self.ui.midi_sync.inputs {
            if !ports.iter().any(|p| p.same_port(&entry.port)) {
                ports.push(entry.port.clone());
            }
        }
        let names = display_names(&ports);
        ports.iter().zip(names).find(|(p, _)| p.same_port(port)).map_or_else(|| port.name.clone(), |(_, n)| n)
    }

    /// The display names of the outputs served with Transport.
    fn sync_view_outputs_served(&self, world: &World) -> Vec<String> {
        if self.sync_send_held() {
            return Vec::new();
        }
        let connected = world.outputs.clone().unwrap_or_default();
        let served = served_outputs(&self.ui.midi_sync, &connected);
        let mut ports: Vec<SyncPort> = connected.clone();
        for o in self.ui.midi_sync.output_ports() {
            if !ports.iter().any(|p| p.same_port(&o.port)) {
                ports.push(o.port.clone());
            }
        }
        let names = display_names(&ports);
        ports.iter().zip(names).filter(|(p, _)| served.iter().any(|s| sync_port_of(&s.port).same_port(p))).map(|(_, n)| n).collect()
    }

    /// Hands the effective source to the Player (rule 6), first taking a new source generation
    /// when the effective source changed, its port reconnected, or the Player's MIDI side is a new
    /// one. Runs every frame and after every sync change, so a change shows its state at once.
    pub(crate) fn push_sync_source(&mut self, world: &World) {
        let effective = self.ui.midi_sync.effective_source().map(|i| (i.port.clone(), i.mode));
        let present = effective.as_ref().and_then(|(port, _)| world.inputs.iter().find(|p| p.same_port(port)).cloned());
        let side = self.player.as_ref().map_or(0, transit_playback::Player::midi_map_generation);
        let tracker = &mut self.midi_sync.follow;
        // Unknown inputs this time (the MIDI side busy) say nothing about a connection.
        let connected = if world.inputs_known { present.is_some() } else { tracker.last.as_ref().is_some_and(|(_, _, c)| *c) };
        let changed = match &tracker.last {
            None => effective.is_some(),
            Some((was, was_side, was_connected)) => *was != effective || *was_side != side || (connected && !was_connected),
        };
        if changed {
            tracker.generation += 1;
        }
        tracker.last = Some((effective.clone(), side, connected));
        tracker.current = effective.map(|(port, _)| MidiGuardSource { port: present.unwrap_or(port), generation: tracker.generation });
        if let Some(player) = &self.player {
            player.configure_midi_sync_source(tracker.current.clone());
        }
        self.push_clock_follow();
    }

    /// The followed source as ingress validation sees it (record section 6), built from the
    /// effective source handed over and the configuration in force: `None` without an effective
    /// source; feedback eligibility fails unless the in-force configuration follows the current
    /// source generation on the port's current opening (route `follow`).
    pub(crate) fn followed_source(&self) -> Option<(lifecycle_source::SelectedSource, String)> {
        let current = self.midi_sync.follow.current.as_ref()?;
        let guard = self.player.as_ref().and_then(transit_playback::Player::midi_guard_view);
        let world = World { inputs: vec![current.port.clone()], inputs_known: true, guard: guard.clone(), ..World::default() };
        let route = route(&current.port, true, &self.ui.midi_transport, world.guard.as_ref(), Some(current));
        let opening = guard.as_ref().and_then(|g| g.source_opening);
        let selected = lifecycle_source::SelectedSource {
            source_generation: current.generation,
            port_generation: opening.map_or(0, |(id, _)| id),
            cutoff: opening.map(|(id, cutoff)| lifecycle_source::IngressCutoff { generation: id, offered_sequence: cutoff }),
            transport_buttons: self.ui.midi_transport.get(&current.port.name).is_none_or(|p| p.transport_buttons),
            feedback_suspended: route != "follow" && route != "ignored",
        };
        Some((selected, current.port.name.clone()))
    }
}

/// A port as the Player names an output, as sync preferences name it.
fn sync_port_of(port: &MidiOutPort) -> SyncPort {
    SyncPort { backend: port.backend.clone(), name: port.name.clone(), ordinal: port.ordinal, id: port.id.clone() }
}

/// The lifecycle's source types, under one name here.
pub(crate) use crate::host::lifecycle as lifecycle_source;
