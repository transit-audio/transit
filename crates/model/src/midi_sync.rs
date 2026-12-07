//! Per-machine MIDI sync preferences (ADR 0043 sections 1, 5 and 6): each input port's sync mode
//! and input delay, each output port's Clock, Transport, Song Position and Idle clock switches and
//! output delay. Never part of a Session; kept in the machine preferences (`ui.json`) and written
//! there only when something differs from the defaults, so a machine that never touched sync
//! writes exactly what it wrote before.
//!
//! What is here:
//! - [`SyncPrefs`]: the stored preferences, keyed by [`SyncPort`] (backend, then the backend's
//!   stable port id when it has one, otherwise name plus ordinal; a missing port keeps its entry).
//! - [`SyncPrefs::transact`]: the one way to change them, a single transaction refused as a whole.
//!   Every change needs `exclusive_ok` (ADR 0062 section 8); a refused transaction leaves every
//!   preference unchanged with [`SyncRefusal::NotExclusive`]'s text. Transport and Clock cannot be
//!   chosen in this build ([`SyncRefusal::ClockFollowUnavailable`]); a stored request for it, read
//!   from the preferences, stays stored but contributes nothing, and choosing another port's
//!   available non-Off mode turns it Off in the same transaction (ADR 0043 amendment 2026-12-06,
//!   ruling 8). At most one input requests a source: a non-Off choice turns every other input Off.
//!   Only a mode choice selects or repairs: a delay edit never changes which input requests a
//!   source, even when a hand-edited file names one port in several entries, and removes none of
//!   those entries (one left at its defaults stays while another names its port).
//! - The effective accessors ([`SyncPrefs::effective_source`], [`SyncPrefs::effective_output`]):
//!   what the app acts on. Until the activation of ADR 0043 slice 1 they answer Off whatever is
//!   stored, so restored preferences cannot start following a source or sending sync.

/// The refusal of a sync-setting change without `exclusive_ok` (ADR 0043 section 1).
pub const REFUSED_NOT_EXCLUSIVE: &str = "Stop the transport and finish pending work before changing sync settings.";
/// The refusal of an attempted Transport and Clock activation before clock follow (ADR 0043
/// section 1).
pub const CLOCK_FOLLOW_UNAVAILABLE: &str = "Transport and Clock is not available in this build.";
/// The largest input or output delay either way, in milliseconds (ADR 0043 section 6).
pub const MAX_SYNC_DELAY_MS: f32 = 500.0;

/// A MIDI port as sync preferences name it: backend, name, ordinal among same-name ports, and the
/// backend's stable id when it has one. Identity ([`SyncPort::same_port`]): within one backend a
/// nonempty id identifies the port; without one, name plus ordinal does. A port with an id and a
/// port without one are never the same. Every field defaults (the new-field rule of the model's
/// serialized structs): an entry missing one loads with that field at its default and is matched
/// as such, so an entry without `id` and `ordinal` names the anonymous port of that name at
/// ordinal zero.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SyncPort {
    pub backend: String,
    pub name: String,
    pub ordinal: u32,
    pub id: String,
}

impl SyncPort {
    /// `self` and `other` name the same port (see the type's identity rule).
    #[must_use]
    pub fn same_port(&self, other: &SyncPort) -> bool {
        if self.backend != other.backend || self.id.is_empty() != other.id.is_empty() {
            return false;
        }
        if self.id.is_empty() { self.name == other.name && self.ordinal == other.ordinal } else { self.id == other.id }
    }
}

/// An input port's sync mode (Audio/MIDI settings: Off / Transport / Transport and Clock).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncMode {
    /// Not a sync source (its transport buttons still work as local controls).
    #[default]
    Off,
    /// Follow the port's Start, Continue, Stop and Song Position.
    Transport,
    /// Follow transport and clock. Not available in this build: a stored request stays inactive.
    TransportAndClock,
}

/// A delay as the app uses it: finite, within [`MAX_SYNC_DELAY_MS`] either way, 0 otherwise.
/// Files are hostile, as for a track's MIDI output offset.
fn sane_delay(ms: f32) -> f32 {
    if ms.is_finite() { ms.clamp(-MAX_SYNC_DELAY_MS, MAX_SYNC_DELAY_MS) } else { 0.0 }
}

/// One input port's stored sync preferences.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct InputSync {
    pub port: SyncPort,
    pub mode: SyncMode,
    /// Positive: the tick's phase anchor is later (transit plays later). Never changes note or
    /// capture stamps.
    pub input_delay_ms: f32,
}

impl InputSync {
    fn new(port: SyncPort) -> Self {
        Self { port, mode: SyncMode::Off, input_delay_ms: 0.0 }
    }

    /// The input delay, finite and within range.
    #[must_use]
    pub fn input_delay_ms(&self) -> f32 {
        sane_delay(self.input_delay_ms)
    }

    fn is_default(&self) -> bool {
        self.mode == SyncMode::Off && self.input_delay_ms == 0.0
    }
}

/// One output port's stored sync preferences. Clock and Transport are off by default; Song
/// Position on locate defaults on and acts only with Transport; Idle clock defaults on and acts
/// only with Clock, and an explicit false is kept across Clock off and on (ADR 0043 sections 5
/// and 6).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct OutputSync {
    pub port: SyncPort,
    pub clock: bool,
    pub transport: bool,
    pub song_position: bool,
    pub idle_clock: bool,
    /// Positive: sync is sent later. Never borrows a track's offset or changes note stamps.
    pub output_delay_ms: f32,
}

impl Default for OutputSync {
    fn default() -> Self {
        Self::new(SyncPort::default())
    }
}

impl OutputSync {
    fn new(port: SyncPort) -> Self {
        Self { port, clock: false, transport: false, song_position: true, idle_clock: true, output_delay_ms: 0.0 }
    }

    /// The output delay, finite and within range.
    #[must_use]
    pub fn output_delay_ms(&self) -> f32 {
        sane_delay(self.output_delay_ms)
    }

    fn is_default(&self) -> bool {
        !self.clock && !self.transport && self.song_position && self.idle_clock && self.output_delay_ms == 0.0
    }
}

/// An output switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncSwitch {
    Clock,
    Transport,
    SongPosition,
    IdleClock,
}

/// One change inside a sync-settings transaction.
#[derive(Debug, Clone, PartialEq)]
pub enum SyncChange {
    InputMode { port: SyncPort, mode: SyncMode },
    InputDelay { port: SyncPort, ms: f32 },
    OutputSwitch { port: SyncPort, switch: SyncSwitch, on: bool },
    OutputDelay { port: SyncPort, ms: f32 },
}

/// Why a sync-settings transaction was refused; every preference is unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncRefusal {
    /// The host's `exclusive_ok` does not hold (busy, finalizing, faulted, rendering, not stopped).
    NotExclusive,
    /// A change would activate Transport and Clock.
    ClockFollowUnavailable,
}

impl SyncRefusal {
    /// The refusal's text (ADR 0043 section 1).
    #[must_use]
    pub fn text(self) -> &'static str {
        match self {
            Self::NotExclusive => REFUSED_NOT_EXCLUSIVE,
            Self::ClockFollowUnavailable => CLOCK_FOLLOW_UNAVAILABLE,
        }
    }
}

impl std::fmt::Display for SyncRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.text())
    }
}

/// The output switches as the app acts on them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EffectiveOutput {
    pub clock: bool,
    pub transport: bool,
    pub song_position: bool,
    pub idle_clock: bool,
}

impl EffectiveOutput {
    /// Nothing is sent.
    pub const OFF: Self = Self { clock: false, transport: false, song_position: false, idle_clock: false };
}

/// The machine's MIDI sync preferences (`UiState.midi_sync`).
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SyncPrefs {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<InputSync>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<OutputSync>,
}

impl SyncPrefs {
    /// Nothing stored: the preferences write nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inputs.is_empty() && self.outputs.is_empty()
    }

    /// The stored preferences of the input `port`, if any.
    #[must_use]
    pub fn input(&self, port: &SyncPort) -> Option<&InputSync> {
        self.inputs.iter().find(|i| i.port.same_port(port))
    }

    /// The stored preferences of the output `port`, if any.
    #[must_use]
    pub fn output(&self, port: &SyncPort) -> Option<&OutputSync> {
        self.outputs.iter().find(|o| o.port.same_port(port))
    }

    /// The single requested-source slot: the one input whose stored mode is not Off, including a
    /// stored, inactive Transport and Clock request (ruling 8). `None` when no input requests a
    /// source, or when a hand-edited file names more than one (an ambiguous request binds
    /// nothing until one is chosen explicitly).
    #[must_use]
    pub fn requested_source(&self) -> Option<&InputSync> {
        let mut requested = self.inputs.iter().filter(|i| i.mode != SyncMode::Off);
        let first = requested.next()?;
        requested.next().is_none().then_some(first)
    }

    /// The sync source the app follows. Off (`None`) whatever is stored until the activation of
    /// ADR 0043 slice 1; a stored Transport and Clock request contributes no source even then.
    #[must_use]
    pub fn effective_source(&self) -> Option<&InputSync> {
        None
    }

    /// The switches the app acts on for the output `port`. Off whatever is stored until the
    /// activation of ADR 0043 slice 1.
    #[must_use]
    pub fn effective_output(&self, _port: &SyncPort) -> EffectiveOutput {
        EffectiveOutput::OFF
    }

    /// Whether the app wants applied transport evidence from playback (ADR 0043 section 5,
    /// installment 1c): an effective selected source, or an output that effectively sends Clock or
    /// Transport. A selected source with every output Off still wants it. False whatever is stored
    /// until the activation, because both effective accessors are Off until then.
    #[must_use]
    pub fn evidence_wanted(&self) -> bool {
        Self::wants_evidence(self.effective_source().is_some(), self.outputs.iter().map(|o| self.effective_output(&o.port)))
    }

    /// The rule behind [`Self::evidence_wanted`], over effective facts.
    #[must_use]
    pub fn wants_evidence(source: bool, outputs: impl IntoIterator<Item = EffectiveOutput>) -> bool {
        source || outputs.into_iter().any(|o| o.clock || o.transport)
    }

    /// Apply `changes` as one transaction: all of them, or (refused) none. `exclusive_ok` is the
    /// host's capability (ADR 0062 section 8). An attempted Transport and Clock activation is
    /// refused first: no host state makes it available. Then every change needs `exclusive_ok`.
    pub fn transact(&mut self, changes: &[SyncChange], exclusive_ok: bool) -> Result<(), SyncRefusal> {
        if changes.iter().any(|c| matches!(c, SyncChange::InputMode { mode: SyncMode::TransportAndClock, .. })) {
            return Err(SyncRefusal::ClockFollowUnavailable);
        }
        if !exclusive_ok {
            return Err(SyncRefusal::NotExclusive);
        }
        for change in changes {
            self.apply(change);
        }
        // An entry at its defaults is dropped, except one whose input port another entry also names
        // (a hand-edited file): those entries stay together until an explicit mode choice repairs
        // them, so no delay edit (of this port or another) removes one of them and the file keeps
        // each kept entry's own unknown fields in place (round 4 review).
        let named_twice = |inputs: &[InputSync], i: &InputSync| inputs.iter().filter(|o| o.port.same_port(&i.port)).count() > 1;
        let keep: Vec<bool> = self.inputs.iter().map(|i| !i.is_default() || named_twice(&self.inputs, i)).collect();
        let mut keep = keep.into_iter();
        self.inputs.retain(|_| keep.next().unwrap_or(true));
        self.outputs.retain(|o| !o.is_default());
        Ok(())
    }

    /// The first stored entry of each output port, in stored order: the entries the app acts on.
    /// A later entry naming the same port is a hand-edited duplicate that [`Self::output`] never
    /// reads; any change to that port collapses it (round 4 review: effective outputs keep the first
    /// matching entry).
    pub fn output_ports(&self) -> impl Iterator<Item = &OutputSync> {
        self.outputs.iter().enumerate().filter(|(at, o)| !self.outputs[..*at].iter().any(|earlier| earlier.port.same_port(&o.port))).map(|(_, o)| o)
    }

    /// The one entry of the input `port` for an explicit mode choice, created at its defaults when
    /// there is none. A hand-edited file may name one port in several entries: the choice keeps the
    /// first (the one [`Self::input`] reads) and removes the others, so it can never leave a later
    /// duplicate's mode requesting a source (ADR 0043 amendment 2026-12-06, installment 1b ruling 4:
    /// the duplicate repair on an explicit choice). The removed entries' delays and unknown fields
    /// are gone from the next save. Only a mode choice repairs: a delay edit is not a selection.
    fn input_mut(&mut self, port: &SyncPort) -> &mut InputSync {
        let mut seen = false;
        self.inputs.retain(|i| !i.port.same_port(port) || !std::mem::replace(&mut seen, true));
        match self.inputs.iter().position(|i| i.port.same_port(port)) {
            Some(at) => &mut self.inputs[at],
            None => {
                self.inputs.push(InputSync::new(port.clone()));
                let last = self.inputs.len() - 1;
                &mut self.inputs[last]
            }
        }
    }

    /// The one entry of the output `port`, created at its defaults when there is none; later
    /// duplicates of that port are removed, as for [`Self::input_mut`].
    fn output_mut(&mut self, port: &SyncPort) -> &mut OutputSync {
        let mut seen = false;
        self.outputs.retain(|o| !o.port.same_port(port) || !std::mem::replace(&mut seen, true));
        match self.outputs.iter().position(|o| o.port.same_port(port)) {
            Some(at) => &mut self.outputs[at],
            None => {
                self.outputs.push(OutputSync::new(port.clone()));
                let last = self.outputs.len() - 1;
                &mut self.outputs[last]
            }
        }
    }

    fn apply(&mut self, change: &SyncChange) {
        match change {
            SyncChange::InputMode { port, mode } => {
                if *mode != SyncMode::Off {
                    // One requested source: every other input, a stored inactive Transport and
                    // Clock request included, turns Off in the same transaction.
                    for other in self.inputs.iter_mut().filter(|i| !i.port.same_port(port)) {
                        other.mode = SyncMode::Off;
                    }
                }
                self.input_mut(port).mode = *mode;
            }
            SyncChange::InputDelay { port, ms } => {
                // Not a selection (round 3 review finding 5): every entry naming the port takes the
                // delay and none is removed, so which input requests a source (or that restored
                // duplicates leave it ambiguous) is unchanged.
                let ms = sane_delay(*ms);
                let mut found = false;
                for entry in self.inputs.iter_mut().filter(|i| i.port.same_port(port)) {
                    entry.input_delay_ms = ms;
                    found = true;
                }
                if !found {
                    self.inputs.push(InputSync { input_delay_ms: ms, ..InputSync::new(port.clone()) });
                }
            }
            SyncChange::OutputSwitch { port, switch, on } => {
                let output = self.output_mut(port);
                match switch {
                    SyncSwitch::Clock => output.clock = *on,
                    SyncSwitch::Transport => output.transport = *on,
                    SyncSwitch::SongPosition => output.song_position = *on,
                    SyncSwitch::IdleClock => output.idle_clock = *on,
                }
            }
            SyncChange::OutputDelay { port, ms } => self.output_mut(port).output_delay_ms = sane_delay(*ms),
        }
    }
}

#[cfg(test)]
#[path = "midi_sync_tests.rs"]
mod midi_sync_tests;
