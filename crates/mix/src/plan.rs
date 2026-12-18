//! Prepared render plans (F01b, mix side): the types a control-thread [`PlanCompiler`] fills and
//! a realtime [`MixEngine`] adopts in place with [`MixEngine::adopt_plan`].
//!
//! A [`PlanEnvelope`] carries one plan from the control thread to the audio thread and back. On
//! the audio thread the engine validates it without changing anything, then only swaps values
//! between itself and the envelope: reused cells (strip state, plug-in slots) move into the new
//! tables, the new tables and the Session take the place of the old ones, and the old ones,
//! with everything they still own, go back in the same envelope. Nothing is allocated or freed
//! on the audio thread, and at every instant each owner is either in the engine or in the
//! envelope, also if a commit unwinds.
//!
//! [`PlanCompiler`]: crate::PlanCompiler

use super::{APPLIED_INLINE, BusTable, ChannelFormat, KeyBank, PluginSlot, Session, Sink, Strip, StripMeter, TrackId};
use std::sync::Arc;
use transit_dsp::Plugin;
use transit_model::IoMap;

/// A plan's place in the sequence of plans an engine adopts. [`PlanGeneration::EMPTY`] is a
/// fresh engine's. Generations only advance, with checked arithmetic, and never wrap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct PlanGeneration(u64);

impl PlanGeneration {
    /// A fresh engine's generation (no plan adopted yet).
    pub const EMPTY: Self = PlanGeneration(0);

    /// A generation from its number.
    #[must_use]
    pub const fn from_raw(n: u64) -> Self {
        PlanGeneration(n)
    }

    /// The generation's number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The next generation, `None` once the counter is exhausted (it never wraps).
    #[must_use]
    pub fn checked_next(self) -> Option<Self> {
        self.0.checked_add(1).map(PlanGeneration)
    }
}

/// Playback's runtime device/rate generation. A new device or rate is a new engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct DeviceGeneration(pub u64);

/// What an engine renders for: fixed for the lifetime of a [`MixEngine`] and its
/// [`PlanCompiler`](crate::PlanCompiler).
///
/// [`MixEngine`]: crate::MixEngine
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderTarget {
    pub device: DeviceGeneration,
    pub sample_rate: u32,
    /// Largest block rendered at once. Clamped to 16..=16384 by the engine and the compiler alike.
    pub max_block: u32,
    /// Output and input channels the device opened (ADR 0015); 0 when there is no device (headless,
    /// offline), where the mix renders at Main's width.
    pub out_channels: u16,
    pub in_channels: u16,
}

impl RenderTarget {
    /// The target with `max_block` clamped the way [`MixEngine::new`](crate::MixEngine::new) clamps it.
    pub(crate) fn normalized(self) -> Self {
        RenderTarget { max_block: self.max_block.clamp(16, 16_384), ..self }
    }

    pub(crate) fn block(self) -> usize {
        self.max_block as usize
    }
}

/// Which plan this is, which one it replaces, and what it was compiled for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanIdentity {
    pub generation: PlanGeneration,
    /// The active generation the plan was compiled against: adoption requires it.
    pub base: PlanGeneration,
    pub target: RenderTarget,
}

/// Identity of a strip's state or a plug-in slot across plans. A plan may move a cell only when
/// its generation is the one the compiler saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct SlotGen(pub(crate) u64);

/// One plug-in instance: its track, its slot ([`INSTRUMENT_SLOT`](crate::INSTRUMENT_SLOT), an
/// insert index or a [`clip_fx_slot`](crate::clip_fx_slot)), and its [`SlotGen`]. The compiler
/// gives each instance its generation before the factory makes it, so playback can bind handles
/// (editors, state readers) to exactly that instance.
pub type SlotBinding = (TrackId, usize, SlotGen);

impl SlotGen {
    /// Not a cell: a strip shell waiting for its state.
    pub const VACANT: Self = SlotGen(0);

    /// The generation's number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// What a cell holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CellKind {
    /// A strip's running state (held notes, delay lines, meter, ...).
    Strip,
    Insert,
    Instrument,
    ClipEq,
    ClipComp,
    /// A hosted MIDI effect stage's instance (ADR 0064, 8.2), by chain position.
    MidiFx,
}

/// A cell's kind, channel count and channel-format code. A move needs equal shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Shape {
    pub(crate) kind: CellKind,
    pub(crate) ch: u16,
    pub(crate) layout: u16,
}

/// Where a cell sits in a plan's tables: its strip and, for an insert its slot index, for a clip
/// module its entry in the strip's clip-effect table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CellLoc {
    pub(crate) strip: u16,
    pub(crate) index: u16,
    pub(crate) shape: Shape,
}

/// Move the cell `from` of the active plan into the vacant cell `to` of the new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CellMove {
    pub(crate) kind: CellKind,
    pub(crate) from: u16,
    pub(crate) to: u16,
    pub(crate) expect: SlotGen,
}

/// Storage swapped into a cell of the new tables that is live after the moves. `from_move` is the index
/// of the move that fills the cell (`None` for a fresh instance), so validation is O(1) per attachment.
pub(crate) enum Attach {
    /// NaN-filled parameter storage of the slot's new (long) map length.
    Applied { cell: u16, from_move: Option<u16>, storage: Vec<f32> },
}

/// Every table a realtime engine renders from, sized off the audio thread.
#[derive(Default)]
pub(crate) struct PlanTables {
    pub(crate) low_latency: bool,
    pub(crate) saved_latency: usize,
    /// Render order: `..phase1` the live tracks other than auxes (processing order), then
    /// `phase1..aux_end` every aux and folder (dependency order), then the rest (masters, VCAs,
    /// inactive tracks) in track order.
    pub(crate) strips: Vec<Strip>,
    pub(crate) phase1: usize,
    pub(crate) aux_end: usize,
    /// The end (exclusive) of each layer of `..phase1`: a strip keyed from another renders in a
    /// later layer than its source. One entry when no strip is keyed.
    pub(crate) layers: Box<[u16]>,
    /// The key buffers of the keyed inserts.
    pub(crate) keys: KeyBank,
    pub(crate) inputs: crate::graph::snapshots::Snapshots,
    /// The phase-1 task graph of the key edges and its per-block state (issue #174): the render
    /// workers' schedule of a keyed plan ([`crate::graph`]).
    pub(crate) graph: crate::graph::StripGraph,
    /// Cell index → location: the strips first (cell `i` is strip `i`), then the slots.
    pub(crate) cells: Box<[CellLoc]>,
    /// Sorted by track id: the strip of each track.
    pub(crate) tracks: Box<[(TrackId, u16)]>,
    pub(crate) busses: BusTable,
    pub(crate) main: Vec<Vec<f32>>,
    /// Main as it was before the metronome click joined it, for the block that had a click: the
    /// live loudness measures the program, as a render does (#399). Sized like `main`.
    pub(crate) pre_click: Vec<Vec<f32>>,
    /// The last block mixed a click into `main`, so `pre_click` holds that block's program.
    pub(crate) clicked: bool,
    /// The metronome click on its way to Main, delayed with the music it counts (#801).
    pub(crate) click: crate::click::ClickLine,
    pub(crate) main_fmt: ChannelFormat,
    pub(crate) main_meter: StripMeter,
    /// The output paths the session routes to, as laid out for this machine (ADR 0015).
    pub(crate) sinks: Vec<Sink>,
    /// The machine's I/O paths the plan was made with: input routes resolve their names here.
    pub(crate) io: Arc<IoMap>,
}

impl PlanTables {
    pub(crate) fn strip_of(&self, track: TrackId) -> Option<usize> {
        let i = self.tracks.binary_search_by_key(&track, |(t, _)| *t).ok()?;
        self.tracks.get(i).map(|(_, s)| usize::from(*s))
    }

    /// The slot cell at `loc` (not a strip cell).
    pub(crate) fn slot(&self, loc: &CellLoc) -> Option<&Option<PluginSlot>> {
        let st = self.strips.get(usize::from(loc.strip))?;
        let i = usize::from(loc.index);
        match loc.shape.kind {
            CellKind::Strip => None,
            CellKind::Insert => st.plugins.get(i),
            CellKind::Instrument => Some(&st.instrument),
            CellKind::ClipEq => st.clip_fx.0.get(i).map(|(_, fx)| &fx.eq),
            CellKind::ClipComp => st.clip_fx.0.get(i).map(|(_, fx)| &fx.comp),
            CellKind::MidiFx => st.midi_fx.get(i),
        }
    }

    pub(crate) fn slot_mut(&mut self, loc: &CellLoc) -> Option<&mut Option<PluginSlot>> {
        let st = self.strips.get_mut(usize::from(loc.strip))?;
        let i = usize::from(loc.index);
        match loc.shape.kind {
            CellKind::Strip => None,
            CellKind::Insert => st.plugins.get_mut(i),
            CellKind::Instrument => Some(&mut st.instrument),
            CellKind::ClipEq => st.clip_fx.0.get_mut(i).map(|(_, fx)| &mut fx.eq),
            CellKind::ClipComp => st.clip_fx.0.get_mut(i).map(|(_, fx)| &mut fx.comp),
            CellKind::MidiFx => st.midi_fx.get_mut(i),
        }
    }

    /// Every plug-in instance in the tables.
    pub(crate) fn plugins(&self) -> impl Iterator<Item = &PluginSlot> {
        self.strips.iter().flat_map(|st| {
            st.plugins
                .iter()
                .flatten()
                .chain(st.instrument.iter())
                .chain(st.clip_fx.0.iter().flat_map(|(_, fx)| fx.eq.iter().chain(fx.comp.iter())))
                .chain(st.midi_fx.iter().flatten())
        })
    }

    /// The binding (track, slot, generation) of every instance in the tables.
    pub(crate) fn bindings(&self) -> Vec<SlotBinding> {
        let mut out = Vec::new();
        for st in &self.strips {
            for (i, p) in st.plugins.iter().enumerate() {
                if let Some(p) = p {
                    out.push((st.id, i, p.generation));
                }
            }
            if let Some(p) = &st.instrument {
                out.push((st.id, crate::INSTRUMENT_SLOT, p.generation));
            }
            for (clip, fx) in &st.clip_fx.0 {
                for (m, comp) in [(&fx.eq, false), (&fx.comp, true)] {
                    if let (Some(p), Some(k)) = (m, crate::clip_fx_slot(*clip, comp)) {
                        out.push((st.id, k, p.generation));
                    }
                }
            }
            for (i, p) in st.midi_fx.iter().enumerate() {
                if let (Some(p), Some(k)) = (p, crate::midi_fx_slot(i)) {
                    out.push((st.id, k, p.generation));
                }
            }
        }
        out
    }
}

/// One compiled plan: the Session, the new tables (none when the structure is unchanged), the
/// cell moves and attachments that carry state over, and the claim scratch validation marks.
pub struct PreparedPlan {
    pub(crate) id: PlanIdentity,
    pub(crate) session: Arc<Session>,
    pub(crate) tables: Option<PlanTables>,
    pub(crate) moves: Box<[CellMove]>,
    pub(crate) attach: Box<[Attach]>,
    /// One per cell of the active plan.
    pub(crate) src_claimed: Box<[bool]>,
    /// One per cell of `tables`.
    pub(crate) dst_claimed: Box<[bool]>,
    /// Sorted by id: each track and its strip index in the plan.
    pub(crate) tracks: Box<[(TrackId, u16)]>,
    /// The group indexes of the plan's mixer gain lanes and clip envelopes and each track's resolved
    /// fader lanes (ADR 0058 G1a, G1), built and admitted by the compiler with every plan, structural
    /// or not, from the plan's own session. Adoption swaps it into the active plan together with the
    /// session, so the displaced table returns in the envelope.
    pub(crate) gain_indexes: Arc<crate::compile::GainIndexes>,
    /// Each MIDI track's empty ownership shells (ADR 0066 section 3), made from the plan's own
    /// session with every plan, structural or not; adoption fills and swaps them in, and the
    /// displaced ones return here.
    pub(crate) ownership: crate::midi_own::Ownerships,
    /// Each track's empty suppression shell of the audio continuation (ADR 0066 section 7), made
    /// from the plan's own session with every plan; adoption swaps them in, and the displaced ones
    /// return here.
    pub(crate) continuation: crate::continuation::Continuations,
    /// The write stamps' state of each Master and VCA track, made from the plan's own session with
    /// every plan; adoption swaps it in, and the displaced storage returns here.
    pub(crate) bus_runs: crate::write_stamp::BusRuns,
}

impl PreparedPlan {
    /// The plan's identity.
    #[must_use]
    pub fn id(&self) -> &PlanIdentity {
        &self.id
    }

    /// The plan's Session; after its adoption, the Session it displaced (ADR 0066: the callback
    /// compares the two tempo maps inside the adoption, where both are held).
    #[must_use]
    pub fn session(&self) -> &Arc<Session> {
        &self.session
    }

    /// True when the plan carries new tables (a structural edit), false for a Session-only plan.
    #[must_use]
    pub fn is_structural(&self) -> bool {
        self.tables.is_some()
    }

    /// Plug-in instances in the plan's tables: before adoption the fresh ones, after it the ones
    /// the plan displaced.
    #[must_use]
    pub fn instances(&self) -> usize {
        self.tables.as_ref().map_or(0, |t| t.plugins().count())
    }
}

/// Where an envelope is in its round trip. A state, not a variant holding the plan: the plan
/// never moves between variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvelopeState {
    /// Sent, not serviced yet.
    Pending,
    /// Adopted: the envelope now holds what the plan displaced.
    Returned { replaced: PlanGeneration },
    /// Refused whole: the envelope still holds its entire input.
    Rejected { reason: RejectReason, active: PlanGeneration },
}

/// Why [`MixEngine::adopt_plan`](crate::MixEngine::adopt_plan) refused a plan. Nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    /// The plan was not compiled against the active generation (or does not advance it).
    BaseMismatch,
    /// Compiled for another device generation, rate or maximum block.
    TargetMismatch,
    /// A move or the claim scratch names a cell that does not exist.
    MoveOutOfRange,
    /// Two moves take the same active cell.
    DuplicateSource,
    /// Two moves fill the same new cell.
    DuplicateDestination,
    /// A move's source cell holds nothing.
    SourceNotLive,
    /// A move's source holds another generation than the compiler saw.
    SlotGenMismatch,
    /// A move's destination is already filled.
    DestinationNotVacant,
    /// A move's source and destination differ in kind, channel count or channel format.
    ShapeMismatch,
    /// An attachment targets a cell that is not a live slot of its kind after the moves.
    AttachInvalid,
    /// An earlier adoption unwound: the engine may be half-adopted and adopts nothing more.
    Faulted,
    /// A render worker still holds a strip (an overrun, ADR 0029): nothing moves until it is
    /// back. Playback defers adoption while [`MixEngine::render_workers_settled`] is false, so
    /// only a caller that does not ask first sees this.
    ///
    /// [`MixEngine::render_workers_settled`]: crate::MixEngine::render_workers_settled
    StripsInFlight,
}

/// What [`MixEngine::adopt_plan`](crate::MixEngine::adopt_plan) did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adoption {
    Adopted,
    Rejected(RejectReason),
    /// The envelope was not pending (adopted or rejected before): nothing done.
    AlreadyServiced,
}

/// The owning envelope of one plan, from the control thread to the audio thread and back.
pub struct PlanEnvelope {
    pub(crate) plan: PreparedPlan,
    pub(crate) state: EnvelopeState,
    /// Set when a commit starts. Still `Pending` with this set means the commit unwound: the
    /// envelope is torn (it may hold old and new cells alike) and nothing in it is reused.
    pub(crate) committing: bool,
}

impl std::fmt::Debug for PlanEnvelope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlanEnvelope")
            .field("id", &self.plan.id)
            .field("state", &self.state)
            .field("structural", &self.plan.tables.is_some())
            .finish()
    }
}

impl PlanEnvelope {
    pub(crate) fn new(plan: PreparedPlan) -> Self {
        PlanEnvelope { plan, state: EnvelopeState::Pending, committing: false }
    }

    /// The envelope's state.
    #[must_use]
    pub fn state(&self) -> EnvelopeState {
        self.state
    }

    /// The plan inside (after adoption: the new plan's identity, the displaced contents).
    #[must_use]
    pub fn plan(&self) -> &PreparedPlan {
        &self.plan
    }

    /// True when an adoption of this envelope unwound mid-commit: it is still `Pending`, the
    /// engine is faulted, and the envelope may hold cells of both plans. Tear down both.
    #[must_use]
    pub fn torn(&self) -> bool {
        self.committing && self.state == EnvelopeState::Pending
    }
}

/// Plan-mode problems the audio thread noticed, in fixed storage. `Copy`; playback copies it to
/// telemetry. Reset when a plan is adopted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanStatus {
    /// Adopted mode and shared-latency saving from its control-side snapshot.
    pub low_latency: bool,
    pub saved_latency: u32,
    /// Current shared path latency, after bypass and compensation.
    pub engine_latency: u32,
    /// Running master-chain contribution.
    pub master_latency: u32,
    /// Shared alignment is meaningful only with Delay Compensation on.
    pub aligned: bool,
    /// Changes in raw available slot latency, including bypassed slots and shrinkage.
    pub raw_latency_revision: u64,
    /// Blocks in which a delay line had to clamp a delay to its capacity.
    pub capacity_exceeded: u32,
    /// The largest delay asked for beyond capacity (samples): what the next plan should hold.
    pub required_latency: u32,
    /// The strip (track and strip generation) that asked for it last.
    pub affected: Option<(TrackId, SlotGen)>,
    /// Parameter maps whose length did not match their prepared storage.
    pub applied_mismatch: u32,
}

impl Default for PlanStatus {
    fn default() -> Self {
        Self {
            low_latency: false,
            saved_latency: 0,
            engine_latency: 0,
            master_latency: 0,
            aligned: true,
            raw_latency_revision: 0,
            capacity_exceeded: 0,
            required_latency: 0,
            affected: None,
            applied_mismatch: 0,
        }
    }
}

/// Everything an adopted plan displaced, or a torn-down engine held: drop it on the control
/// thread (the plug-in lifecycle thread).
pub struct Retired {
    pub(crate) session: Option<Arc<Session>>,
    pub(crate) tables: Option<PlanTables>,
    /// Displaced attachment storage: held so it drops with the rest, on the control thread.
    pub(crate) _attach: Box<[Attach]>,
}

impl Retired {
    /// The plug-in instances inside.
    pub fn plugins(&self) -> impl Iterator<Item = &dyn Plugin> {
        self.tables.iter().flat_map(PlanTables::plugins).map(|s| &*s.plugin)
    }

    /// The Session inside (the displaced one).
    #[must_use]
    pub fn session(&self) -> Option<&Arc<Session>> {
        self.session.as_ref()
    }

    /// The binding of every plan-mode instance inside: dropping `self` destroys them, so
    /// playback releases their handles.
    #[must_use]
    pub fn instances(&self) -> Vec<SlotBinding> {
        self.tables.as_ref().map(PlanTables::bindings).unwrap_or_default()
    }
}

/// A refused or never-serviced plan, whole.
pub struct Rejected {
    /// `None` when the plan was never serviced.
    pub reason: Option<RejectReason>,
    /// The engine's active generation when it refused.
    pub active: PlanGeneration,
    pub(crate) plan: Box<PreparedPlan>,
}

impl Rejected {
    /// The refused plan.
    #[must_use]
    pub fn plan(&self) -> &PreparedPlan {
        &self.plan
    }
}

/// The active plan of a realtime engine.
pub(crate) struct ActivePlan {
    pub(crate) id: PlanIdentity,
    pub(crate) session: Arc<Session>,
    /// The session's group indexes and resolved fader lanes, swapped with `session` at adoption: the
    /// audio thread never reads a table built for another session, and never frees one (render
    /// workers hold a clone only while they hold a strip, as they hold the session).
    pub(crate) gain_indexes: Arc<crate::compile::GainIndexes>,
    pub(crate) tables: PlanTables,
    /// Each MIDI track's ownership of its clip events on its external output (ADR 0066 section 3),
    /// sorted by track; the instrument path's lives in the strips.
    pub(crate) external: Box<[(TrackId, crate::midi_own::MidiOwnership)]>,
    pub(crate) status: PlanStatus,
    /// Set while a commit runs; still set after an unwind out of one. Render and adoption stop.
    pub(crate) faulted: bool,
}

/// Parameter maps longer than this need prepared storage (`Attach::Applied`).
pub(crate) const fn needs_storage(params: usize) -> bool {
    params > APPLIED_INLINE
}
