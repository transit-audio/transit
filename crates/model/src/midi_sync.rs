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
//!   what the app acts on. Output activation (installment 1e) makes `effective_output` answer an
//!   output's stored Transport and Song Position within the limit, and clock output (slice 2) its
//!   Clock and Idle clock; input following (installment
//!   1f) makes `effective_source` answer the one requested source whose mode this build offers
//!   (Transport) while stored following is on ([`SyncPrefs::request_state`]).
//! - `following` (ADR 0043 amendment 2026-12-07 (2), item 3): whether transit follows the requested
//!   source, stored as the mode it was switched on for and kept exactly as read; an explicit input
//!   mode choice updates it by the request before and after the transaction (rule 4), and
//!   [`SyncPrefs::set_following`] (`midi.sync_follow` and the EXT click) sets it (rule 3).
//! - The refusals before `exclusive_ok` ([`SyncPrefs::admissible`]): a field this build does not
//!   offer, then the limit of [`MAX_SENDING_OUTPUTS`] configured sending outputs; a restored file
//!   beyond the limit keeps the first sixteen in stored order and the others act on nothing.

/// The refusal of a sync-setting change without `exclusive_ok` (ADR 0043 section 1).
pub const REFUSED_NOT_EXCLUSIVE: &str = "Stop the transport and finish pending work before changing sync settings.";
/// The refusal of an attempted Transport and Clock activation before clock follow (ADR 0043
/// section 1).
pub const CLOCK_FOLLOW_UNAVAILABLE: &str = "Transport and Clock is not available in this build.";
/// The largest input or output delay either way, in milliseconds (ADR 0043 section 6).
pub const MAX_SYNC_DELAY_MS: f32 = 500.0;
/// The refusal of a Transport following choice before input following is built (ADR 0043
/// amendment 2026-12-07 (2), item 4).
pub const FOLLOW_UNAVAILABLE: &str = "Following a MIDI input is not available in this build.";
/// The refusal of an input delay before clock follow (item 4).
pub const INPUT_DELAY_UNAVAILABLE: &str = "Input delay is not available in this build.";
/// The refusal of a Clock or Idle clock field before clock output (item 4).
pub const CLOCK_OUTPUT_UNAVAILABLE: &str = "Clock output is not available in this build.";
/// The refusal of a transaction that would configure one sending output more than the limit
/// (item 4, refusal 5).
pub const CAPACITY_REFUSED: &str = "Sync can be set for at most 16 MIDI outputs. Turn one off first.";
/// The most configured sending outputs that act (item 2, rule 6): one output worker hosts at most
/// this many sync ports.
pub const MAX_SENDING_OUTPUTS: usize = 16;
/// Following an input in Transport mode is available in this build (ADR 0043 amendment
/// 2026-12-07 (2), item 2: from installment 1f).
pub const FOLLOW_AVAILABLE: bool = true;
/// `midi.sync_follow` and the EXT click with more than one input requesting a source (item 4,
/// refusal 4; item 6).
pub const FOLLOW_AMBIGUOUS: &str = "More than one input is set to follow sync. Choose one in Audio Devices > MIDI.";
/// `midi.sync_follow` with no input requesting a source (item 4, refusal 4).
pub const FOLLOW_NO_SOURCE: &str = "No sync source is chosen. Choose one in Audio Devices > MIDI.";
/// Clock output (Clock and Idle clock) is available in this build (from slice 2).
pub const CLOCK_OUTPUT_AVAILABLE: bool = true;
/// Input delay and Transport and Clock are available in this build (from slice 3).
pub const CLOCK_FOLLOW_AVAILABLE: bool = false;
/// This is a rig build (the `clock-follow-rig` feature, clock follow slice 1): Transport and Clock
/// can be chosen and followed for the hardware test rig. It never ships: the release and package
/// builds refuse the feature (`apps/transit/build.rs`, `cargo xtask layers`).
pub const RIG_BUILD: bool = cfg!(feature = "clock-follow-rig");

/// Whether Transport and Clock can be chosen and followed: [`CLOCK_FOLLOW_AVAILABLE`], or a rig
/// build ([`RIG_BUILD`]), or, with the `test-hooks` feature (tests only), a test thread that turned
/// it on ([`set_clock_follow_available_for_tests`]). Input delay stays [`CLOCK_FOLLOW_AVAILABLE`]'s
/// alone: slice 1 does not build it.
#[must_use]
pub fn clock_follow_available() -> bool {
    #[cfg(feature = "test-hooks")]
    if TEST_CLOCK_FOLLOW.with(std::cell::Cell::get) {
        return true;
    }
    CLOCK_FOLLOW_AVAILABLE || RIG_BUILD
}

#[cfg(feature = "test-hooks")]
thread_local! {
    static TEST_CLOCK_FOLLOW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Tests only: Transport and Clock available on this thread.
#[cfg(feature = "test-hooks")]
pub fn set_clock_follow_available_for_tests(on: bool) {
    TEST_CLOCK_FOLLOW.with(|c| c.set(on));
}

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
        same_identity((&self.backend, &self.name, self.ordinal, &self.id), (&other.backend, &other.name, other.ordinal, &other.id))
    }

    /// The MIDI output port this names (the same identity fields).
    #[must_use]
    pub fn out_port(&self) -> crate::MidiOutPort {
        crate::MidiOutPort { backend: self.backend.clone(), name: self.name.clone(), ordinal: self.ordinal, id: self.id.clone() }
    }
}

/// The identity rule of [`SyncPort::same_port`] over (backend, name, ordinal, id), shared with
/// [`crate::MidiOutPort::same_port`] so every sync lookup matches ports one way.
pub(crate) fn same_identity(a: (&str, &str, u32, &str), b: (&str, &str, u32, &str)) -> bool {
    let ((backend, name, ordinal, id), (other_backend, other_name, other_ordinal, other_id)) = (a, b);
    if backend != other_backend || id.is_empty() != other_id.is_empty() {
        return false;
    }
    if id.is_empty() { name == other_name && ordinal == other_ordinal } else { id == other_id }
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

/// How a MIDI output's device is connected, for the estimate of when the synth state the
/// controller chase restores has reached it (ADR 0071 C2). Per machine, set by the musician: the
/// backend cannot tell a USB MIDI port from a DIN interface's port. Stored as `"din"` or `"usb"`;
/// anything else reads as DIN.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputWire {
    /// A 5-pin MIDI cable, or a DIN interface: the slowest link, assumed when nothing is said.
    #[default]
    Din,
    /// The device itself is connected by USB.
    Usb,
}

impl OutputWire {
    fn is_din(&self) -> bool {
        *self == OutputWire::Din
    }
}

impl<'de> serde::Deserialize<'de> for OutputWire {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(d)?;
        Ok(if value.as_str() == Some("usb") { OutputWire::Usb } else { OutputWire::Din })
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
    /// How the device is connected (DIN unless set; DIN is not written, so a file without it is
    /// written back as stored).
    #[serde(skip_serializing_if = "OutputWire::is_din")]
    pub wire: OutputWire,
}

impl Default for OutputSync {
    fn default() -> Self {
        Self::new(SyncPort::default())
    }
}

impl OutputSync {
    fn new(port: SyncPort) -> Self {
        Self { port, clock: false, transport: false, song_position: true, idle_clock: true, output_delay_ms: 0.0, wire: OutputWire::Din }
    }

    /// The output delay, finite and within range.
    #[must_use]
    pub fn output_delay_ms(&self) -> f32 {
        sane_delay(self.output_delay_ms)
    }

    fn is_default(&self) -> bool {
        !self.clock && !self.transport && self.song_position && self.idle_clock && self.output_delay_ms == 0.0 && self.wire == OutputWire::Din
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
    OutputWire { port: SyncPort, wire: OutputWire },
}

/// Why a sync-settings transaction was refused; every preference is unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncRefusal {
    /// The host's `exclusive_ok` does not hold (busy, finalizing, faulted, rendering, not stopped).
    NotExclusive,
    /// A change would activate Transport and Clock.
    ClockFollowUnavailable,
    /// A change would choose Transport following before it is available.
    FollowUnavailable,
    /// A change would set an input delay before it is available.
    InputDelayUnavailable,
    /// A change would set an output's Clock or Idle clock before clock output is available.
    ClockOutputUnavailable,
    /// The transaction would configure more than [`MAX_SENDING_OUTPUTS`] sending outputs.
    Capacity,
    /// Following was set with no input requesting a source.
    NoSource,
    /// Following was set with more than one input requesting a source.
    Ambiguous,
}

impl SyncRefusal {
    /// The refusal's text (ADR 0043 section 1; amendment 2026-12-07 (2), item 4).
    #[must_use]
    pub fn text(self) -> &'static str {
        match self {
            Self::NotExclusive => REFUSED_NOT_EXCLUSIVE,
            Self::ClockFollowUnavailable => CLOCK_FOLLOW_UNAVAILABLE,
            Self::FollowUnavailable => FOLLOW_UNAVAILABLE,
            Self::InputDelayUnavailable => INPUT_DELAY_UNAVAILABLE,
            Self::ClockOutputUnavailable => CLOCK_OUTPUT_UNAVAILABLE,
            Self::Capacity => CAPACITY_REFUSED,
            Self::NoSource => FOLLOW_NO_SOURCE,
            Self::Ambiguous => FOLLOW_AMBIGUOUS,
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

/// The requested-source slot as a transaction compares it (ADR 0043 amendment 2026-12-07 (2),
/// item 3, rule 4): no input requests a source, more than one entry does, or one port does in one
/// mode.
#[derive(Debug, Clone)]
enum Request {
    None,
    Ambiguous,
    One(SyncPort, SyncMode),
}

/// The requested-source slot and stored following, the stored half of item 3's state derivation
/// (rule 2, its first four rows and whether the source is effective); connection and the guard
/// configuration in force, which split an effective source into `missing`, `pending` and
/// `following`, are the runtime's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RequestState<'a> {
    /// No stored input entry is not Off.
    None,
    /// More than one stored input entry is not Off.
    Ambiguous,
    /// One request, its mode not available in this build.
    Unavailable(&'a InputSync),
    /// One available request, stored following off.
    Off(&'a InputSync),
    /// One available request followed: the effective source.
    Effective(&'a InputSync),
}

/// The input `mode` can be requested and followed in this build: Transport from installment 1f,
/// Transport and Clock from slice 3.
#[must_use]
pub fn mode_available(mode: SyncMode) -> bool {
    match mode {
        SyncMode::Off => true,
        SyncMode::Transport => FOLLOW_AVAILABLE,
        SyncMode::TransportAndClock => clock_follow_available(),
    }
}

/// An input mode's stored spelling (`"transport"`, `"transport_and_clock"`), as `following` stores
/// it.
fn spelling(mode: SyncMode) -> serde_json::Value {
    serde_json::to_value(mode).unwrap_or(serde_json::Value::Null)
}

/// The machine's MIDI sync preferences (`UiState.midi_sync`).
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SyncPrefs {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<InputSync>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<OutputSync>,
    /// Whether transit follows the requested source (ADR 0043 amendment 2026-12-07 (2), item 3,
    /// rule 1): absent when following is off, otherwise the input mode it was switched on for, in
    /// the stored spelling of input modes. Kept exactly as read, whatever it is (a mode this build
    /// offers or not, an unknown spelling, any other JSON value): reading it never fails, and every
    /// save writes it back unchanged unless a transaction changed following. Inert in this build
    /// (no input mode can be followed), but cleared with the request it names (rule 4). A stored
    /// JSON `null` is a value like any other (`Some(Value::Null)`), kept apart from the absent key
    /// (`None`).
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "present_value")]
    pub following: Option<serde_json::Value>,
}

/// A field that is present holds its value exactly, `null` included (`Some(Value::Null)`); only an
/// absent field is `None` (the struct's `#[serde(default)]`).
fn present_value<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<serde_json::Value>, D::Error> {
    <serde_json::Value as serde::Deserialize>::deserialize(deserializer).map(Some)
}

impl SyncPrefs {
    /// Nothing stored: the preferences write nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inputs.is_empty() && self.outputs.is_empty() && self.following.is_none()
    }

    /// Stored following is on (item 3, rule 1): the stored value equals the requested source's
    /// stored mode. A value naming another mode, or any other value, reads as off.
    #[must_use]
    pub fn following_on(&self) -> bool {
        match (&self.following, self.requested_source()) {
            (Some(value), Some(source)) => *value == spelling(source.mode),
            _ => false,
        }
    }

    fn request(&self) -> Request {
        let mut requested = self.inputs.iter().filter(|i| i.mode != SyncMode::Off);
        match (requested.next(), requested.next()) {
            (None, _) => Request::None,
            (Some(one), None) => Request::One(one.port.clone(), one.mode),
            (Some(_), Some(_)) => Request::Ambiguous,
        }
    }

    /// The configured sending outputs (item 2, rule 6): the first stored entry of each output port
    /// whose stored Transport or (from slice 2) Clock is on, connected or not, in stored order.
    pub fn configured_sending(&self) -> impl Iterator<Item = &OutputSync> {
        self.output_ports().filter(|o| o.transport || (o.clock && CLOCK_OUTPUT_AVAILABLE))
    }

    /// The output `port` is a configured sending output beyond the limit: one of those after the
    /// first [`MAX_SENDING_OUTPUTS`] in stored order. Its stored switches stay; nothing it stores
    /// acts.
    #[must_use]
    pub fn beyond_limit(&self, port: &SyncPort) -> bool {
        self.configured_sending().skip(MAX_SENDING_OUTPUTS).any(|o| o.port.same_port(port))
    }

    /// What the stored switches of the output `port` make act: from its first entry, within the
    /// limit, Transport, Song Position on locate (only with Transport), Clock, and Idle clock (only
    /// with Clock).
    #[must_use]
    pub fn sending_switches(&self, port: &SyncPort) -> EffectiveOutput {
        let clock_on = |o: &OutputSync| o.clock && CLOCK_OUTPUT_AVAILABLE;
        match self.output(port) {
            Some(o) if (o.transport || clock_on(o)) && !self.beyond_limit(port) => EffectiveOutput {
                clock: clock_on(o),
                transport: o.transport,
                song_position: o.transport && o.song_position,
                idle_clock: o.idle_clock && clock_on(o),
            },
            _ => EffectiveOutput::OFF,
        }
    }

    /// The refusals a transaction meets before `exclusive_ok`, in the order of ADR 0043 amendment
    /// 2026-12-07 (2), item 4: a field unavailable in this build (in field order: an input mode,
    /// then an input delay, then an output's Clock or Idle clock; Off is never refused), then the
    /// capacity of sending outputs.
    pub fn admissible(&self, changes: &[SyncChange]) -> Result<(), SyncRefusal> {
        for change in changes {
            match change {
                SyncChange::InputMode { mode: SyncMode::TransportAndClock, .. } if !clock_follow_available() => {
                    return Err(SyncRefusal::ClockFollowUnavailable);
                }
                SyncChange::InputMode { mode: SyncMode::Transport, .. } if !FOLLOW_AVAILABLE => return Err(SyncRefusal::FollowUnavailable),
                _ => {}
            }
        }
        if !CLOCK_FOLLOW_AVAILABLE && changes.iter().any(|c| matches!(c, SyncChange::InputDelay { .. })) {
            return Err(SyncRefusal::InputDelayUnavailable);
        }
        if !CLOCK_OUTPUT_AVAILABLE
            && changes.iter().any(|c| matches!(c, SyncChange::OutputSwitch { switch: SyncSwitch::Clock | SyncSwitch::IdleClock, .. }))
        {
            return Err(SyncRefusal::ClockOutputUnavailable);
        }
        self.capacity(changes)
    }

    /// Refusal 5: the transaction would configure a sending output beyond the limit, that is, more
    /// than [`MAX_SENDING_OUTPUTS`] configured sending outputs and more than before it. A restored
    /// file already beyond the limit can still be edited and switched off.
    fn capacity(&self, changes: &[SyncChange]) -> Result<(), SyncRefusal> {
        if !changes.iter().any(|c| matches!(c, SyncChange::OutputSwitch { .. })) {
            return Ok(());
        }
        let before = self.configured_sending().count();
        let mut after = self.clone();
        for change in changes {
            after.apply(change);
        }
        let after = after.configured_sending().count();
        if after > MAX_SENDING_OUTPUTS && after > before { Err(SyncRefusal::Capacity) } else { Ok(()) }
    }

    /// [`Self::admissible`], then [`Self::transact`]: every refusal of a sync-setting command in its
    /// order (item 4), and the transaction when none applies.
    pub fn transact_admissible(&mut self, changes: &[SyncChange], exclusive_ok: bool) -> Result<(), SyncRefusal> {
        self.admissible(changes)?;
        self.transact(changes, exclusive_ok)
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

    /// The stored half of item 3's state derivation (see [`RequestState`]).
    #[must_use]
    pub fn request_state(&self) -> RequestState<'_> {
        let mut requested = self.inputs.iter().filter(|i| i.mode != SyncMode::Off);
        match (requested.next(), requested.next()) {
            (None, _) => RequestState::None,
            (Some(_), Some(_)) => RequestState::Ambiguous,
            (Some(one), None) if !mode_available(one.mode) => RequestState::Unavailable(one),
            (Some(one), None) if !self.following_on() => RequestState::Off(one),
            (Some(one), None) => RequestState::Effective(one),
        }
    }

    /// The sync source the app follows (item 3, rule 2): the one requested source whose mode this
    /// build offers, while stored following is on, connected or not (a disconnected one is the
    /// effective source in state `missing`). A stored Transport and Clock request contributes no
    /// source before slice 3, nor does an ambiguous request or following off.
    #[must_use]
    pub fn effective_source(&self) -> Option<&InputSync> {
        match self.request_state() {
            RequestState::Effective(source) => Some(source),
            _ => None,
        }
    }

    /// Item 3, rule 3 (`midi.sync_follow` and the EXT click): sets stored following on (`Some(true)`:
    /// the requested source's mode is written), off (`Some(false)`: the key is removed) or flips it
    /// (`None`). Refusals in item 4's order: no request, an ambiguous request, a request whose mode
    /// is not available, then not `exclusive_ok`; a refused call changes nothing. A value equal to
    /// the stored one is still a transaction, refused like any other while not `exclusive_ok`.
    pub fn set_following(&mut self, value: Option<bool>, exclusive_ok: bool) -> Result<(), SyncRefusal> {
        let source = match self.request_state() {
            RequestState::None => return Err(SyncRefusal::NoSource),
            RequestState::Ambiguous => return Err(SyncRefusal::Ambiguous),
            RequestState::Unavailable(_) => return Err(SyncRefusal::ClockFollowUnavailable),
            RequestState::Off(source) | RequestState::Effective(source) => source.mode,
        };
        if !exclusive_ok {
            return Err(SyncRefusal::NotExclusive);
        }
        let on = value.unwrap_or(!self.following_on());
        if on != self.following_on() {
            self.following = on.then(|| spelling(source));
        }
        Ok(())
    }

    /// The switches the app acts on for the output `port` (ADR 0043 amendment 2026-12-07 (2),
    /// installment 1e and slice 2): [`Self::sending_switches`]. Whether a port is served also needs
    /// it connected, which the app decides.
    #[must_use]
    pub fn effective_output(&self, port: &SyncPort) -> EffectiveOutput {
        self.sending_switches(port)
    }

    /// The outputs set to a wire other than DIN, by their first stored entries (a port not listed
    /// is DIN): for the controller chase's restoration estimate (ADR 0071 C2).
    #[must_use]
    pub fn wire_rates(&self) -> Vec<(crate::MidiOutPort, OutputWire)> {
        self.output_ports().filter(|o| o.wire != OutputWire::Din).map(|o| (o.port.out_port(), o.wire)).collect()
    }

    /// The outputs configured sending (effective Transport or Clock) whose device the `connected`
    /// ports do not list, by their first stored entries: the hosted sender keeps an output
    /// reconnect's hold only for these (ADR 0043 section 6; amendment 2026-12-09, item 8), so a port
    /// turned off while its device was gone is an initial open when it is turned on again.
    #[must_use]
    pub fn absent_outputs(&self, connected: &[SyncPort]) -> Vec<crate::MidiOutPort> {
        self.output_ports()
            .filter(|o| !connected.iter().any(|c| c.same_port(&o.port)))
            .filter(|o| {
                let effective = self.effective_output(&o.port);
                effective.transport || effective.clock
            })
            .map(|o| o.port.out_port())
            .collect()
    }

    /// Whether the app wants applied transport evidence from playback (ADR 0043 section 5,
    /// installment 1c): an effective selected source, or an output that effectively sends Clock or
    /// Transport. A selected source with every output Off still wants it.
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
    /// refused first where it is not available ([`clock_follow_available`]): no host state makes it
    /// available. Then every change needs `exclusive_ok`.
    pub fn transact(&mut self, changes: &[SyncChange], exclusive_ok: bool) -> Result<(), SyncRefusal> {
        if !clock_follow_available() && changes.iter().any(|c| matches!(c, SyncChange::InputMode { mode: SyncMode::TransportAndClock, .. })) {
            return Err(SyncRefusal::ClockFollowUnavailable);
        }
        if !exclusive_ok {
            return Err(SyncRefusal::NotExclusive);
        }
        let before = self.request();
        for change in changes {
            self.apply(change);
        }
        self.follow_choice(changes, &before);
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

    /// Item 3, rule 4: a transaction holding an explicit input mode choice (Off included) compares
    /// the requested-source slot before and after it. No request after it: following is removed.
    /// One request whose port or mode differs from before: following is set to that mode when the
    /// transaction's choice names that port and that mode, and removed otherwise. The same single
    /// request, or still ambiguous: following is unchanged. Other changes never touch it (rule 5).
    fn follow_choice(&mut self, changes: &[SyncChange], before: &Request) {
        if !changes.iter().any(|c| matches!(c, SyncChange::InputMode { .. })) {
            return;
        }
        match self.request() {
            Request::None => self.following = None,
            Request::Ambiguous => {}
            Request::One(port, mode) => {
                if matches!(before, Request::One(was, m) if *m == mode && was.same_port(&port)) {
                    return;
                }
                let chosen = changes.iter().any(|c| matches!(c, SyncChange::InputMode { port: p, mode: m } if *m == mode && p.same_port(&port)));
                self.following = chosen.then(|| spelling(mode));
            }
        }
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
            SyncChange::OutputWire { port, wire } => self.output_mut(port).wire = *wire,
        }
    }
}

#[cfg(test)]
#[path = "midi_sync_tests.rs"]
mod midi_sync_tests;
