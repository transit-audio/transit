//! Instrument outputs feeding tracks (ADR 0068): an aux track takes one extra output of a hosted
//! instrument ([`Track::audio_from`]) instead of a bus. This module holds the session field, which
//! tracks can be a source or a receiver (decision 1.4), the effective input (decision 1.7), a
//! route's state as a loaded session or a restored snapshot holds it (decision 3), the refusal
//! wordings of decisions 1.6, 1.7 and 5, and the load repairs and notes of decisions 1.3 and 3.
//!
//! **The invariant (decision 1.3):** while a track's `audio_from` is set, its `mixer.input` is
//! [`Route::None`]. Every command that sets the field clears the bus in the same step, every command
//! that gives the track a bus or hardware input clears the field, and a loaded file that has both
//! keeps the field and loads the bus as `None` ([`repair_on_load`]). So every reader of
//! `mixer.input` alone already gets the right answer for a receiving track (no bus), and only the
//! queries that must see the output edge read the field, through [`Session::effective_input`].
//!
//! A route is **connected** when it is not parked, its receiver is an aux track, its source is
//! another track that can be a source (decision 1.4), and the source's instrument slot holds the
//! plug-in the route names. A connected route is an edge of the route graph
//! ([`crate::EdgeKind::InstrumentOutput`]). Whether the plug-in declares the output is known only
//! to its live instance: the mix gives an output it does not declare no buffer, so the receiving
//! track plays silence, as a disconnected one does.

use crate::{Bus, BusId, ChannelFormat, Route, Session, Track, TrackId, TrackKind};

/// The instance a route takes its output from (decision 1.5). In M1 to M5 only the instrument slot;
/// from M6 an insert, by its saved key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceSlot {
    /// The track's instrument slot: the track and this name identify the instance.
    #[default]
    Instrument,
}

impl SourceSlot {
    /// The name the commands and their replies use (decision 1.6).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            SourceSlot::Instrument => "instrument",
        }
    }
}

/// One output of a plug-in, as a route stores it (decision 1.5): its bus or element index (output 2
/// and up; output 1 is the main bus and is never taken), the CLAP port's stable id when the format
/// has one, and its declared name and width.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct OutputKey {
    /// The output's index among the plug-in's declared output buses, the main one included (the
    /// main is index 0, so a takeable output has index 1 or more; shown to a person as index + 1).
    /// A file without it (a hand edit) loads [`NO_INDEX`]: the route names no output, so it is
    /// disconnected with a load note, never connected to whatever port 0 is; it is saved without
    /// the index again, as it was loaded.
    #[serde(default = "no_index", skip_serializing_if = "is_no_index")]
    pub index: u32,
    /// The CLAP port's stable `id`, resolved first when present (decision 1.1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
    /// The declared name, for display and for the reasons a disconnected track gives.
    #[serde(default)]
    pub name: String,
    /// The declared width when the route was made: a receiving track made from the output takes it.
    #[serde(default)]
    pub channels: u16,
}

/// The index of an output key whose file gave none: no plug-in declares it (decision 6 caps the
/// outputs at 64), and a route holding it is disconnected ([`Unresolved::NoOutput`]).
pub const NO_INDEX: u32 = u32::MAX;

fn no_index() -> u32 {
    NO_INDEX
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_no_index(index: &u32) -> bool {
    *index == NO_INDEX
}

/// A key with no index ([`NO_INDEX`]), no id, no name and no width: what a route whose file has no
/// `output` loads, a route that names no output.
impl Default for OutputKey {
    fn default() -> Self {
        OutputKey { index: NO_INDEX, id: None, name: String::new(), channels: 0 }
    }
}

impl OutputKey {
    /// Whether the key names an output at all (a file without the index names none).
    #[must_use]
    pub fn has_index(&self) -> bool {
        self.index != NO_INDEX
    }

    /// Whether `self` and `other` name one output: by the CLAP id when both have one, else by index.
    /// A key without an index names no output, so it is the same as none.
    #[must_use]
    pub fn same_output(&self, other: &OutputKey) -> bool {
        if !self.has_index() || !other.has_index() {
            return false;
        }
        match (self.id, other.id) {
            (Some(a), Some(b)) => a == b,
            _ => self.index == other.index,
        }
    }

    /// The number a person sees for the output: the format's order counted from 1, so the main bus
    /// is output 1 and the first extra output is output 2.
    #[must_use]
    pub fn number(&self) -> u32 {
        self.index.saturating_add(1)
    }
}

/// Where a receiving track takes its audio from (decision 1.5).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub struct AudioFrom {
    /// The source track. A file without it names track 0, the disconnected sentinel (see
    /// [`AudioFrom::source`]).
    #[serde(default)]
    pub track: TrackId,
    /// The source instance on that track.
    #[serde(default)]
    pub slot: SourceSlot,
    /// The slot's plug-in identity as the slot stores it ([`crate::Insert::plugin`]): only to see that
    /// the instance in the slot was replaced by a different plug-in (decision 3).
    #[serde(default)]
    pub plugin: String,
    /// The plug-in's display name when the route was made (the name its card showed), for the
    /// reason a replaced instrument gives ([`Unresolved::Replaced`]). Empty in a file written
    /// before the field: the reason then says it in words, never by the identifier.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub plugin_name: String,
    /// The output taken.
    #[serde(default)]
    pub output: OutputKey,
    /// A parked route (decisions 1.5 and 3a): never resolved, feeds nothing, activates nothing.
    #[serde(default, skip_serializing_if = "is_false")]
    pub parked: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(value: &bool) -> bool {
    !*value
}

impl AudioFrom {
    /// The source track, `None` for track 0: a route stored without its source names no track, even
    /// in a hand-edited file that holds a track with id 0. Every reading of a route's source goes
    /// through here.
    #[must_use]
    pub fn source(&self) -> Option<TrackId> {
        (self.track.0 != 0).then_some(self.track)
    }

    /// Whether this route takes `output` of `source`'s slot `slot` (parked or not).
    #[must_use]
    pub fn names(&self, source: TrackId, slot: SourceSlot, output: &OutputKey) -> bool {
        self.source() == Some(source) && self.slot == slot && self.output.same_output(output)
    }
}

/// Why `t` has no outputs to give (decision 1.4), `None` when it can be a source. The reasons are
/// decision 1.6's; "it is not an instrument track" is the wording for the kinds the record gives no
/// reason for (audio, aux, folder, master, VCA), as ADR 0065's source list words the same fact.
/// Whether its instrument declares any extra output is the live instance's to say (the engine's
/// output table), not this function's.
#[must_use]
pub fn source_problem(s: &Session, t: &Track) -> Option<&'static str> {
    if t.is_rack() || s.rack_of(t).is_some() {
        Some("it is a rack")
    } else if t.external_instrument().is_some() {
        Some("it holds an External Instrument")
    } else if !matches!(t.kind, TrackKind::Instrument | TrackKind::Midi) {
        Some("it is not an instrument track")
    } else if t.freeze.is_some() {
        Some("it is frozen")
    } else if t.instrument.is_none() {
        Some(ONE_OUTPUT)
    } else {
        None
    }
}

/// Decision 1.6's reason for an instrument with no extra output.
pub const ONE_OUTPUT: &str = "its instrument declares one output";

/// Decision 1.6: "<track> has no extra outputs: <reason>".
#[must_use]
pub fn no_outputs_refusal(name: &str, reason: &str) -> String {
    format!("{name} has no extra outputs: {reason}")
}

/// Decision 1.2: "Snare already feeds Drums Snare".
#[must_use]
pub fn taken_refusal(output: &str, taker: &str) -> String {
    format!("{output} already feeds {taker}")
}

/// Decision 1.7: converting a receiving track to a folder.
#[must_use]
pub fn folder_refusal(name: &str) -> String {
    format!("{name} takes an instrument output: clear its input first")
}

/// The receiving tracks of `source` (unparked routes naming it, whatever their state: connected,
/// frozen, inactive, muted), in session order: the tracks that make a source's freeze, flatten
/// and deactivating Bounce in Place refused (decisions 5.3 to 5.5). A parked route does not take
/// the output (another track holds it, or the user has not chosen it again), so it is not counted.
pub fn receivers(s: &Session, source: TrackId) -> impl Iterator<Item = &Track> {
    s.tracks.iter().filter(move |t| t.id != source && t.audio_from.as_ref().is_some_and(|a| !a.parked && a.source() == Some(source)))
}

/// Decision 5.3: "Drums can't be frozen while 4 tracks take its outputs: clear their inputs first".
/// `None` when no track takes an output of `source`.
#[must_use]
pub fn freeze_refusal(s: &Session, source: TrackId) -> Option<String> {
    let n = receivers(s, source).count();
    (n > 0).then(|| format!("{} can't be frozen while {} its outputs: clear their inputs first", track_name(s, source), takes(n)))
}

/// Decision 5.4: the flatten (Commit) refusal, in 5.3's shape: "Drums can't be flattened while 4
/// tracks take its outputs: remove those routes first". `None` when no track takes an output.
#[must_use]
pub fn flatten_refusal(s: &Session, source: TrackId) -> Option<String> {
    let n = receivers(s, source).count();
    (n > 0).then(|| format!("{} can't be flattened while {} its outputs: remove those routes first", track_name(s, source), takes(n)))
}

/// Decision 5.5: Bounce in Place's (and Commit's) source options that deactivate the source, refused
/// for a source whose outputs are taken: "Deactivating Drums would silence Drums Snare and Drums
/// Hat, which take its outputs: choose Mute instead". `None` when no track takes an output.
#[must_use]
pub fn deactivate_refusal(s: &Session, source: TrackId) -> Option<String> {
    let names: Vec<&str> = receivers(s, source).map(|t| t.name.as_str()).collect();
    if names.is_empty() {
        return None;
    }
    let verb = if names.len() == 1 { "takes" } else { "take" };
    Some(format!("Deactivating {} would silence {}, which {verb} its outputs: choose Mute instead", track_name(s, source), and_list(&names)))
}

/// Decision 5.5: the note after Bounce in Place of a source's clips: "Bounce in Place printed the
/// main output; Drums also feeds 4 tracks". `None` when no track takes an output.
#[must_use]
pub fn bounce_note(s: &Session, source: TrackId) -> Option<String> {
    let n = receivers(s, source).count();
    (n > 0).then(|| format!("Bounce in Place printed the main output; {} also feeds {}", track_name(s, source), crate::counted(n, "track")))
}

/// "1 track takes" / "4 tracks take".
fn takes(n: usize) -> String {
    format!("{} {}", crate::counted(n, "track"), if n == 1 { "takes" } else { "take" })
}

/// "A", "A and B", "A, B and C".
fn and_list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn track_name(s: &Session, id: TrackId) -> String {
    s.track(id).map_or_else(|| format!("track {id}"), |t| t.name.clone())
}

/// Why a receiving track hears nothing from its route (decision 3), apart from a loop cut, which is
/// the route graph's, and an output the live instance does not declare, which only the host knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unresolved {
    /// The source track is not in the session (deleted, or a hand-edited file).
    SourceMissing,
    /// The track names itself (a hand-edited file).
    OwnSource,
    /// The receiving track is not an aux track (a hand-edited file).
    NotAux,
    /// The source's slot is empty or holds a different plug-in than the route names.
    Replaced,
    /// The route names no output: its file has no output index (a hand-edited file).
    NoOutput,
    /// The source cannot give outputs (decision 1.4), with decision 1.6's reason. A frozen source
    /// (only from a hand-edited file) makes its routes inert (decision 5.3).
    BadSource(&'static str),
}

/// The state of a track's route (decision 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioRouteState {
    /// The track takes no instrument output.
    None,
    /// The route is parked (decisions 1.5, 3a): no input.
    Parked,
    /// The route is connected: `source` is the index of its source in [`Session::tracks`].
    Connected { source: usize },
    /// The route names a source it cannot resolve: no input.
    Disconnected(Unresolved),
}

/// A track's effective input (decision 1.7): its route when it has one, else its `mixer.input`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectiveInput<'a> {
    /// The track reads this route (a bus, hardware, the main mix or nothing): it takes no output.
    Route(&'a Route),
    /// The track takes `output` of the track at index `source`, connected.
    Output { source: usize, output: &'a OutputKey },
    /// The track has a route that feeds it nothing (parked or disconnected): no input.
    Nothing,
}

impl EffectiveInput<'_> {
    /// The bus the track reads, `None` when its effective input is not a bus.
    #[must_use]
    pub fn bus(&self) -> Option<BusId> {
        match self {
            EffectiveInput::Route(Route::Bus(b)) => Some(*b),
            _ => None,
        }
    }
}

impl Session {
    /// The state of the route of the track at index `i` (see [`AudioRouteState`]).
    #[must_use]
    pub fn audio_route_state(&self, i: usize) -> AudioRouteState {
        let Some(t) = self.tracks.get(i) else { return AudioRouteState::None };
        let Some(from) = &t.audio_from else { return AudioRouteState::None };
        if from.parked {
            return AudioRouteState::Parked;
        }
        let Some(k) = from.source().and_then(|id| self.track_index(id)) else { return AudioRouteState::Disconnected(Unresolved::SourceMissing) };
        if k == i {
            return AudioRouteState::Disconnected(Unresolved::OwnSource);
        }
        if t.kind != TrackKind::Aux {
            return AudioRouteState::Disconnected(Unresolved::NotAux);
        }
        let Some(src) = self.tracks.get(k) else { return AudioRouteState::Disconnected(Unresolved::SourceMissing) };
        if let Some(reason) = source_problem(self, src).filter(|r| *r != ONE_OUTPUT) {
            return AudioRouteState::Disconnected(Unresolved::BadSource(reason));
        }
        match &src.instrument {
            Some(ins) if ins.plugin != from.plugin => AudioRouteState::Disconnected(Unresolved::Replaced),
            None => AudioRouteState::Disconnected(Unresolved::Replaced),
            Some(_) if !from.output.has_index() => AudioRouteState::Disconnected(Unresolved::NoOutput),
            Some(_) => AudioRouteState::Connected { source: k },
        }
    }

    /// The effective input of the track at index `i` (decision 1.7).
    #[must_use]
    pub fn effective_input(&self, i: usize) -> EffectiveInput<'_> {
        let Some(t) = self.tracks.get(i) else { return EffectiveInput::Route(&Route::None) };
        match (&t.audio_from, self.audio_route_state(i)) {
            (None, _) => EffectiveInput::Route(&t.mixer.input),
            (Some(from), AudioRouteState::Connected { source }) => EffectiveInput::Output { source, output: &from.output },
            (Some(_), _) => EffectiveInput::Nothing,
        }
    }

    /// The track that takes `output` of `source`'s slot `slot` by an unparked route, if any
    /// (decision 1.2: an output feeds at most one track).
    #[must_use]
    pub fn output_taker(&self, source: TrackId, slot: SourceSlot, output: &OutputKey) -> Option<&Track> {
        self.tracks.iter().find(|t| t.audio_from.as_ref().is_some_and(|a| !a.parked && a.names(source, slot, output)))
    }

    /// The outputs routed from the instrument of the track at index `source` (decision 4.1): the
    /// output index of every connected route naming it, whatever the receiving track's state
    /// (frozen, inactive, muted, or its edge cut as a loop on load), in session order. A parked or
    /// disconnected route activates nothing. What a host keeps active beside its main and sidechain
    /// buses; the mix's taps are the subset it reads ([`Session::output_taps`]).
    ///
    /// The same in a plan's session ([`Session::with_frozen_audio`]), where a frozen receiving
    /// track has become an audio track of its render: its route, which would read as disconnected
    /// there (not an aux), still counts while its freeze does, so freezing a receiver keeps its
    /// output active (decision 4.1: its sound must not return to the source's main output).
    #[must_use]
    pub fn routed_outputs(&self, source: usize) -> Vec<u32> {
        (0..self.tracks.len())
            .filter(|&i| match self.audio_route_state(i) {
                AudioRouteState::Connected { source: k } => k == source,
                AudioRouteState::Disconnected(Unresolved::NotAux) => {
                    self.tracks.get(i).is_some_and(|t| t.freeze.is_some()) && self.frozen_route_source(i) == Some(source)
                }
                _ => false,
            })
            .filter_map(|i| self.tracks.get(i)?.audio_from.as_ref().map(|a| a.output.index))
            .collect()
    }

    /// The source a frozen receiving track's route would resolve to if the track were the aux it
    /// was before its freeze lowered it (see [`Session::routed_outputs`]).
    fn frozen_route_source(&self, i: usize) -> Option<usize> {
        let from = self.tracks.get(i)?.audio_from.as_ref().filter(|a| !a.parked)?;
        let k = self.track_index(from.source()?).filter(|&k| k != i)?;
        let src = self.tracks.get(k)?;
        let resolves =
            source_problem(self, src).is_none_or(|r| r == ONE_OUTPUT) && src.instrument.as_ref().is_some_and(|ins| ins.plugin == from.plugin);
        resolves.then_some(k)
    }

    /// Whether any track has the field (the `plugin_outputs` need, decision 1.5).
    #[must_use]
    pub fn has_audio_routes(&self) -> bool {
        self.tracks.iter().any(|t| t.audio_from.is_some())
    }

    /// The input a person sees for the track at index `i`: "Drums · Snare" for a connected route,
    /// `None` for a track without a route, and "No input" for a parked or disconnected one (its tip
    /// is [`Session::audio_route_tip`]).
    #[must_use]
    pub fn audio_route_label(&self, i: usize) -> Option<String> {
        let t = self.tracks.get(i)?;
        let from = t.audio_from.as_ref()?;
        Some(match self.audio_route_state(i) {
            AudioRouteState::Connected { source } => {
                format!("{} · {}", self.tracks.get(source).map_or("", |x| x.name.as_str()), output_name(&from.output))
            }
            _ => NO_INPUT.to_string(),
        })
    }

    /// The tip a parked or disconnected receiving track shows (decisions 3 and 3a), and "Drums is
    /// inactive" for a connected route whose source is inactive (connected but silent, decision 3's
    /// table); `None` for any other connected route or a track without one.
    #[must_use]
    pub fn audio_route_tip(&self, i: usize) -> Option<String> {
        let t = self.tracks.get(i)?;
        let from = t.audio_from.as_ref()?;
        let source = from.source().and_then(|id| self.track(id));
        let src = source.map_or_else(|| format!("track {}", from.track), |x| x.name.clone());
        match self.audio_route_state(i) {
            AudioRouteState::None => None,
            AudioRouteState::Connected { source } => self.tracks.get(source).filter(|x| x.inactive).map(|x| format!("{} is inactive", x.name)),
            AudioRouteState::Parked => {
                let taker = from.source().and_then(|id| self.output_taker(id, from.slot, &from.output));
                Some(match (taker, source) {
                    (Some(x), _) => format!("{} feeds {}", output_name(&from.output), x.name),
                    (None, Some(_)) => format!("{} · {} is free: choose it again to take it", src, output_name(&from.output)),
                    // Pasted from another session without its source (decision 3a.4).
                    (None, None) => format!("The track {} came from is not in this session", output_name(&from.output)),
                })
            }
            AudioRouteState::Disconnected(why) => Some(match why {
                Unresolved::SourceMissing => "The track it took audio from was deleted".to_string(),
                Unresolved::OwnSource => format!("{} cannot take audio from itself", t.name),
                Unresolved::NotAux => format!("{} is not an aux track", t.name),
                Unresolved::Replaced => replaced_reason(&src, &from.plugin_name),
                Unresolved::NoOutput => format!("The session file names no output of {src}"),
                Unresolved::BadSource("it is frozen") => format!("{src} is frozen; unfreeze it to hear this output"),
                Unresolved::BadSource(reason) => no_outputs_refusal(&src, reason),
            }),
        }
    }

    /// The plan's session with every connected route lowered onto a bus of its own (control thread;
    /// allocates). Each receiving track's `mixer.input` becomes that bus, so the mix renders it as an
    /// aux reading a bus (its source, channel mapping, delay compensation, storage and the render
    /// graph's rows all read the bus), while the source strip fills the bus from its taken output
    /// ([`Session::output_taps`]). A route the route graph cuts (a loaded loop) gets no bus. The
    /// session the user edits never holds these busses: their ids are out of the session's range
    /// ([`is_output_bus`]). Without routes this is `self`.
    #[must_use]
    pub fn with_output_busses(self: &std::sync::Arc<Self>) -> std::sync::Arc<Session> {
        if !self.tracks.iter().any(|t| t.audio_from.as_ref().is_some_and(|a| !a.parked)) {
            return std::sync::Arc::clone(self);
        }
        let cut: Vec<usize> = self
            .route_graph()
            .layering()
            .cut
            .iter()
            .filter_map(|e| match (e.kind, e.to) {
                (crate::EdgeKind::InstrumentOutput, crate::RouteNode::Track(to)) => Some(to),
                _ => None,
            })
            .collect();
        let mut s = (**self).clone();
        for i in 0..self.tracks.len() {
            let (AudioRouteState::Connected { .. }, Some(t)) = (self.audio_route_state(i), self.tracks.get(i)) else { continue };
            if cut.contains(&i) {
                continue;
            }
            let Some(from) = &t.audio_from else { continue };
            let id = output_bus_id(t.id);
            let channels = usize::from(from.output.channels.max(1));
            s.busses.push(Bus { id, name: format!("{} output", t.name), format: ChannelFormat::for_channels(channels) });
            if let Some(r) = s.tracks.get_mut(i) {
                r.mixer.input = Route::Bus(id);
            }
        }
        std::sync::Arc::new(s)
    }

    /// In a plan's session ([`Session::with_output_busses`]): the outputs the track at index
    /// `source` gives, each with the bus the receiving track reads, in session order of the
    /// receiving tracks. Empty for every track of a session the lowering did not touch.
    #[must_use]
    pub fn output_taps(&self, source: usize) -> Vec<(OutputKey, BusId)> {
        let Some(src) = self.tracks.get(source) else { return Vec::new() };
        self.tracks
            .iter()
            .filter_map(|t| {
                let from = t.audio_from.as_ref().filter(|a| !a.parked && a.source() == Some(src.id))?;
                match &t.mixer.input {
                    Route::Bus(b) if is_output_bus(*b) => Some((from.output.clone(), *b)),
                    _ => None,
                }
            })
            .collect()
    }
}

/// The input label of a track with no input.
pub const NO_INPUT: &str = "No input";

/// The bus a plan's session gives the receiving track `receiver` ([`Session::with_output_busses`]).
#[must_use]
pub fn output_bus_id(receiver: TrackId) -> BusId {
    BusId(OUTPUT_BUS_BIT | receiver.0)
}

/// Whether `id` is a bus [`Session::with_output_busses`] made (never one of the session's own: ids
/// come from one session counter, far below this bit).
#[must_use]
pub fn is_output_bus(id: BusId) -> bool {
    id.0 & OUTPUT_BUS_BIT != 0
}

const OUTPUT_BUS_BIT: u64 = 1 << 61;

/// An output's name for a person: its declared name, else "Output <n>", or "no output" for a key
/// whose file gave neither a name nor an index.
#[must_use]
pub fn output_name(o: &OutputKey) -> String {
    match (o.name.trim().is_empty(), o.has_index()) {
        (false, _) => o.name.clone(),
        (true, true) => format!("Output {}", o.number()),
        (true, false) => "no output".to_string(),
    }
}

/// Why a route whose source's slot was emptied or given another plug-in hears nothing, with the
/// next step: "Drums no longer holds Battery; put it back or pick another input". The plug-in is
/// named by the display name the route saved; a route saved without one (an older file) says it
/// in words. Never the plug-in's identifier, which a person cannot read.
fn replaced_reason(src: &str, plugin_name: &str) -> String {
    match plugin_name.trim() {
        "" => format!("{src} no longer holds the instrument this output came from; pick another input"),
        name => format!("{src} no longer holds {name}; put it back or pick another input"),
    }
}

/// Whether loading `s` must change it (decisions 1.3 and 3): a track with both a route and a bus or
/// hardware input, or two unparked routes naming one output. The session then opens as modified.
#[must_use]
pub fn load_repairs_needed(s: &Session) -> bool {
    s.tracks.iter().any(|t| t.audio_from.is_some() && t.mixer.input != Route::None) || first_double(s).is_some()
}

/// The first track (by index) whose unparked route names an output an earlier track's unparked
/// route already names.
fn first_double(s: &Session) -> Option<(usize, usize)> {
    for (i, t) in s.tracks.iter().enumerate() {
        let Some(a) = t.audio_from.as_ref().filter(|a| !a.parked) else { continue };
        let Some(src) = a.source() else { continue };
        if let Some(k) = s.tracks[..i].iter().position(|x| x.audio_from.as_ref().is_some_and(|b| !b.parked && b.names(src, a.slot, &a.output))) {
            return Some((k, i));
        }
    }
    None
}

/// The load repairs of decisions 1.3 and 3, with one load note each: a track with both fields keeps
/// its route and loads `mixer.input` as `None`; of two unparked routes naming one output the first
/// in session order keeps it and each other loads parked. Returns the notes.
pub fn repair_on_load(s: &mut Session) -> Vec<String> {
    let mut notes = Vec::new();
    for t in &mut s.tracks {
        if t.audio_from.is_some() && t.mixer.input != Route::None {
            t.mixer.input = Route::None;
            notes.push(format!("{} had a bus input and an instrument output; it keeps the instrument output and no longer reads the bus.", t.name));
        }
    }
    while let Some((keeper, other)) = first_double(s) {
        let keeper_name = s.tracks.get(keeper).map_or_else(String::new, |t| t.name.clone());
        let Some(t) = s.tracks.get_mut(other) else { break };
        let Some(a) = t.audio_from.as_mut() else { break };
        a.parked = true;
        notes.push(format!("{} and {} took the same instrument output; {} keeps it and {} has no input.", keeper_name, t.name, keeper_name, t.name));
    }
    notes
}

/// The load notes of decision 3 for every route that cannot be resolved (one per track, the field
/// saved unchanged), in session order. Parked routes and connected ones give none. An output the
/// plug-in does not declare is the host's to report once the instance exists (decision 4.5).
#[must_use]
pub fn audio_route_load_notes(s: &Session) -> Vec<String> {
    if !s.has_audio_routes() {
        return Vec::new();
    }
    let mut notes = Vec::new();
    for (i, t) in s.tracks.iter().enumerate() {
        if let AudioRouteState::Disconnected(_) = s.audio_route_state(i)
            && let Some(tip) = s.audio_route_tip(i)
        {
            notes.push(format!("{} has no input: {}.", t.name, tip));
        }
    }
    notes
}

/// Duplication and paste (decision 3a): `copies` maps each copied track's original id to its copy's
/// id, for every track one command copied together. Each copy whose route's source was copied with
/// it is re-pointed at the copied source (the same slot and output), so the copies form their own
/// set; each copy whose source was not copied is parked. Copies without a route are left alone.
pub fn follow_copies(s: &mut Session, copies: &[(TrackId, TrackId)]) {
    for &(_, copy) in copies {
        let Some(t) = s.track_mut(copy) else { continue };
        let Some(a) = t.audio_from.as_mut() else { continue };
        match a.source().and_then(|src| copies.iter().find(|(orig, _)| *orig == src)) {
            Some(&(_, new_source)) if !a.parked => a.track = new_source,
            _ => a.parked = true,
        }
    }
}

#[cfg(test)]
#[path = "audio_from_tests.rs"]
mod tests;
