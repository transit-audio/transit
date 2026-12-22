//! The control-thread plan compiler: turns an `Arc<Session>` plus the confirmed active plan into
//! a [`PlanEnvelope`] whose tables are sized and bounded before the audio thread sees them.

use super::plan::{Attach, CellKind, CellLoc, CellMove, PlanTables, PreparedPlan, Shape, SlotBinding, needs_storage};
use super::scope::INSTRUMENT_UID;
use super::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use transit_model::{IoDirection, IoMap, IoPath};

mod build;
mod gain_index;
mod mute_lanes;
mod storage;
pub(crate) use gain_index::{GainIndexes, LaneIx, TrackGain};
pub(crate) use mute_lanes::ruling as ruling_mute_lane;
use storage::measure;
#[cfg(test)]
pub(crate) use storage::strip_bytes;

/// Whether compilation edits the active document or restores a document's saved state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompileMode {
    /// Keep matching live instances and running state, including across Save snapshots.
    Update,
    /// Open/replace a document or explicitly restore its state. Rebuild every slot and strip
    /// with fresh identities, even when track IDs, topology, and saved bytes are identical.
    NewDocument,
}

/// Resource limits of one plan. Every size is checked (with checked arithmetic) before anything
/// is allocated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanLimits {
    pub tracks: u16,
    pub buses: u16,
    /// Insert slots per strip.
    pub slots_per_strip: u16,
    /// Clips with clip effects per strip.
    pub clip_fx_per_strip: u16,
    /// Largest delay-line capacity (samples per channel) a plan prepares.
    pub delay_samples: u32,
    /// Cap on the bytes one plan prepares (buffers, delay lines, parameter storage, tables).
    pub prepared_bytes: usize,
}

impl Default for PlanLimits {
    fn default() -> Self {
        PlanLimits {
            tracks: 1024,
            buses: 1024,
            slots_per_strip: 64,
            clip_fx_per_strip: 4096,
            delay_samples: MAX_LATENCY as u32,
            prepared_bytes: 1 << 30,
        }
    }
}

/// Why [`PlanCompiler::compile`] made no plan. Nothing was published and the compiler is unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompileError {
    /// `base` is not the confirmed active generation.
    BaseNotActive { base: PlanGeneration, active: PlanGeneration },
    /// `next` does not advance past the last generation this compiler issued.
    GenerationNotIncreasing { last: PlanGeneration, next: PlanGeneration },
    /// The generation counter is at its end; it never wraps.
    GenerationExhausted,
    /// The Session's sample rate is not the compiler's target rate (a runtime transition).
    TargetMismatch { compiler: RenderTarget },
    /// A count or the prepared bytes exceed the limits (`need` is `usize::MAX` on overflow).
    ResourceLimit { what: &'static str, need: usize, limit: usize },
    /// A plan is still in flight (N = 1): reclaim its envelope first.
    InFlight { pending: PlanGeneration },
    /// A torn envelope was reclaimed ([`PlanCompiler::faulted`]): the engine is faulted and only
    /// teardown remains. No plan is made, so nothing can list a destroyed instance as pending.
    Faulted,
}

/// Smallest delay-line capacity a plan prepares (samples per channel).
pub const MIN_DELAY_CAPACITY: usize = 8_192;

/// A slot the compiler knows the active plan holds.
#[derive(Clone)]
struct ShadowSlot {
    cell: u16,
    /// [`SlotGen::VACANT`]: the factory made nothing for it (not retried until the spec changes).
    generation: SlotGen,
    spec: InstanceSpec,
    kind: CellKind,
    layout: u16,
    /// Length of its prepared long-map storage (0: none).
    heap: usize,
    latency: usize,
    raw_latency: Arc<std::sync::atomic::AtomicUsize>,
}

#[derive(Clone)]
struct ShadowStrip {
    track: TrackId,
    generation: SlotGen,
    ch: u16,
    layout: u16,
    /// Capacity of its live delay lines (samples per channel).
    cap: usize,
}

/// One strip of a plan's structure: track, track index, region, channels, layout, insert count,
/// delay capacity, clips with effects (id, eq, comp).
type StripDesc = (TrackId, u16, u8, u16, u16, usize, usize, Vec<(u64, bool, bool)>);

/// The structure a plan has, compared to decide whether a new plan needs tables at all.
#[derive(Clone, Default, PartialEq)]
struct Desc {
    low_latency: bool,
    bypass: BTreeSet<u64>,
    tail: Vec<crate::graph::tail::Row>,
    strips: Vec<StripDesc>,
    /// Per slot: key, kind, plugin id, channels, layout, long map length (0 inline), insert
    /// identity (a reordered chain is a new structure), Sampler core seed.
    slots: Vec<((TrackId, usize), CellKind, String, usize, u16, usize, u64, Option<u32>)>,
    busses: Vec<(BusId, ChannelFormat)>,
    /// The end (exclusive) of each phase-1 layer, in strip table order (see [`render_rows`]).
    layers: Vec<u16>,
    /// The keyed inserts: where each takes its key from.
    keys: Vec<KeySpec>,
    main: Option<ChannelFormat>,
    /// The output paths the session routes to on this machine.
    sinks: Vec<SinkSpec>,
    /// Resolved output/send sink indices, in strip render order.
    sink_routes: Vec<Vec<Option<usize>>>,
    /// Each strip's destinations, in strip render order: its output and each send slot's target
    /// (ADR 0072 requirement H1-D). `tail` describes the aux rows and `sink_routes` the output
    /// paths only, so without these a track rerouted from one bus to another, or to Main, would be
    /// a Session-only plan, which keeps every edge's tap and line with no change observed.
    destinations: Vec<(Route, Vec<Option<Route>>)>,
    /// The machine's input paths.
    inputs: Vec<IoPath>,
    /// Each strip's monitored input channels for a named input route, resolved here (control
    /// thread) so the render reads indices only (see `Strip::input_route`), in strip render order.
    input_routes: Vec<Option<Vec<Option<u16>>>>,
    /// The hardware inserts: their sinks, return channels and measured latency (ADR 0015 section 5).
    hardware: Vec<(TrackId, crate::hardware::HwSpec)>,
    /// The External Instruments: their return channels and latency (ADR 0020).
    external: Vec<(TrackId, crate::external::ExtSpec)>,
    /// The latency each MIDI effect chain asks for and the plan provisions, by track, for the
    /// chains with a stage that asks for one (ADR 0057, decision 7; [`crate::midi_fx::latency`]).
    /// Part of the structure, so changed figures always bring new tables.
    midi: Vec<(TrackId, crate::midi_fx::latency::Figures)>,
    /// The click line's capacity: the longest delay compensation it holds (#801).
    click: usize,
    /// The taken outputs of each instrument (ADR 0068 decisions 2.2 and 4.1), by source track in
    /// render order, for the sources with any: each tap's output index with the bus its receiving
    /// track reads (what `build` gives the strip's `outs` and `out_busses`), and the routed set the
    /// instrument is handed (its `out_set`). Invariant: a tap is identified by its source (the
    /// source track here; the instrument instance is that slot's uid in `slots`) and its output
    /// index, never by the receiving bus and its width alone. A receiving track moved to another
    /// output of the same width keeps its bus id and width, so without the index here the plan would
    /// take the Session-only shortcut and keep the old tap and activation set (#808).
    outputs: Vec<(TrackId, Vec<(u32, BusId)>, transit_dsp::OutputSet)>,
}

/// What the compiler knows of one plan's tables.
#[derive(Clone, Default)]
struct Shadow {
    generation: PlanGeneration,
    /// `None` for the empty plan of a fresh engine.
    desc: Option<Desc>,
    strips: Vec<ShadowStrip>,
    slots: HashMap<(TrackId, usize), ShadowSlot>,
    cells: usize,
    tracks: Box<[(TrackId, u16)]>,
}

impl Shadow {
    /// The latency of a track's MIDI effect chain, instrument and inserts in this plan.
    fn track_latency(&self, track: &Track, bypass: &BTreeSet<u64>, selecting: bool) -> usize {
        let midi = self.desc.as_ref().and_then(|d| d.midi.iter().find(|(t, _)| *t == track.id)).map_or(0, |(_, f)| crate::midi_fx::latency::sum(f));
        self.slots
            .iter()
            .filter(|((t, k), sl)| {
                *t == track.id
                    && (sl.kind == CellKind::Instrument
                        || (sl.kind == CellKind::Insert
                            && !selecting
                            && track
                                .mixer
                                .inserts
                                .get(*k)
                                .and_then(Option::as_ref)
                                .is_some_and(|ins| ins.active && !ins.bypass && !bypass.contains(&ins.uid.get()))))
            })
            .fold(midi, |a, (_, sl)| a.saturating_add(sl.raw_latency.load(std::sync::atomic::Ordering::Acquire)))
    }

    /// Each instrument and insert slot's reported latency in this plan, an External Instrument's
    /// latency (with live input), and each running MIDI effect chain's: what the plan's
    /// compensation was built from (as `build` collects it).
    fn raw_latencies(&self, live_input: bool) -> SlotLatencies {
        let mut raw: SlotLatencies = self
            .slots
            .iter()
            .filter(|(_, sl)| matches!(sl.kind, CellKind::Insert | CellKind::Instrument))
            .map(|(k, sl)| (*k, sl.raw_latency.load(std::sync::atomic::Ordering::Acquire)))
            .collect();
        if let Some(d) = &self.desc {
            for (track, spec) in &d.external {
                raw.insert((*track, INSTRUMENT_SLOT), if live_input && !spec.src.is_empty() { spec.latency as usize } else { 0 });
            }
            for (track, figures) in &d.midi {
                if self.slots.iter().any(|((t, _), sl)| t == track && sl.kind == CellKind::Instrument) {
                    raw.insert((*track, crate::MIDI_CHAIN_SLOT), crate::midi_fx::latency::sum(figures));
                }
            }
        }
        raw
    }

    /// The live strip of `track` a new strip of this shape takes over (its index), if any.
    fn movable_strip(&self, track: TrackId, ch: u16, layout: u16) -> Option<(usize, &ShadowStrip)> {
        self.strips.iter().enumerate().find(|(_, x)| x.track == track && x.ch == ch && x.layout == layout && x.generation != SlotGen::VACANT)
    }

    /// Every live instance, sorted.
    fn bindings(&self) -> Vec<SlotBinding> {
        let mut out: Vec<SlotBinding> =
            self.slots.iter().filter(|(_, s)| s.generation != SlotGen::VACANT).map(|((t, k), s)| (*t, *k, s.generation)).collect();
        out.sort_unstable();
        out
    }
}

/// The plan in flight: its generation and shadow (`None`: Session-only, same tables).
struct Pending {
    generation: PlanGeneration,
    shadow: Option<Shadow>,
}

/// A fresh instance from a refused plan, kept for the next compile.
struct Pooled {
    key: (TrackId, usize),
    spec: InstanceSpec,
    slot: PluginSlot,
}

/// Reports the bindings of a plan under construction if an unwind drops it.
struct ReleaseOnUnwind<'a> {
    released: &'a mut Vec<SlotBinding>,
    fresh: Vec<SlotBinding>,
}

impl Drop for ReleaseOnUnwind<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.released.append(&mut self.fresh);
        }
    }
}

/// Compiles Sessions into plans for one realtime engine (one [`RenderTarget`]). Control thread.
///
/// Holds the shadow of the confirmed active plan plus at most one plan in flight, and a bounded
/// pool of the fresh instances of the last refused plan. Every instance it hands the factory a
/// [`SlotGen`] for and later destroys is reported once by [`PlanCompiler::take_released`].
pub struct PlanCompiler {
    live_input: bool,
    low_latency_limit: Option<f64>,
    /// Options > Monitor Armed Tracks: which tracks seed the low-latency path ([`low_latency_bypass`]).
    monitor_armed: bool,
    bypass: BTreeSet<u64>,
    target: RenderTarget,
    limits: PlanLimits,
    /// Headless compile (an offline render): tracks the render never processes get no plug-in
    /// instances. A live compile keeps them warm so an inactive track can come back instantly.
    skip_inactive: bool,
    active: Shadow,
    pending: Option<Pending>,
    last: PlanGeneration,
    slot_gen: u64,
    pool: Vec<Pooled>,
    released: Vec<SlotBinding>,
    /// Delay a strip asked for beyond its capacity ([`PlanCompiler::observe`]), by track: the
    /// next plans size that strip's lines for it. Cleared once a confirmed plan holds it, and
    /// dropped when it does not fit the limits.
    hints: HashMap<TrackId, usize>,
    /// Delay the click asked for beyond its line's capacity (#801), kept like `hints`.
    click_hint: usize,
    /// Teardown began ([`PlanCompiler::clear_pool`]): reclaimed instances are released, not pooled.
    closing: bool,
    /// A torn envelope came back: the engine is faulted and the active plan is what it still owns.
    faulted: Option<Vec<SlotBinding>>,
    /// Routing loops the last compiled session was loaded with (logged when they change).
    loops: Vec<RouteCycle>,
    /// The write path table's identities across plans (#614): the last table's only.
    write_paths: crate::write_paths::PathInterner,
    /// This machine's I/O paths: output routes by name become sinks, input names resolve here.
    io: Arc<IoMap>,
    /// The External Instrument tracks whose MIDI port the playback layer reports missing: they
    /// are silent and report no latency (ADR 0020 decision 6).
    no_port: Arc<[TrackId]>,
    /// Where the scope taps of the instances are found (see [`ScopeHub`]).
    scopes: Arc<ScopeHub>,
    /// Vacant active slots the next compile asks the factory for again
    /// ([`PlanCompiler::retry_vacant`]).
    retry: Vec<(TrackId, usize)>,
    /// The control side of every core-mode Sampler instance this compiler made (ADR 0041).
    pub(crate) samplers: crate::sampler_link::Links,
}

/// The planned content of one slot cell.
enum SlotPlan {
    /// `old` is the key the instance has in the active plan (not `key` when its insert moved).
    Move {
        old: (TrackId, usize),
        from: u16,
        generation: SlotGen,
        applied: Option<usize>,
    },
    Fresh(Box<PluginSlot>),
    Absent,
}

/// The planned content of one slot cell, with what the shadow needs.
struct PlannedSlot {
    key: (TrackId, usize),
    kind: CellKind,
    index: u16,
    spec: InstanceSpec,
    params: usize,
    plan: SlotPlan,
    /// A fresh instance's latency, read once when it is made.
    latency: usize,
}

/// The planned slots of one strip: its track index, layout, slots and clip entries.
type PlannedStrip = (usize, u16, Vec<PlannedSlot>, Vec<(u64, Option<InstanceSpec>, Option<InstanceSpec>)>);

/// Stable code of a channel format (its place in [`ChannelFormat::ALL`]).
pub(crate) fn layout_code(f: ChannelFormat) -> u16 {
    ChannelFormat::ALL.iter().position(|x| *x == f).map_or(u16::MAX, |i| u16::try_from(i + 1).unwrap_or(u16::MAX))
}

/// The strip index of each track in render order: live tracks other than auxes (processing
/// order), every aux and folder (dependency order), then the rest in track order. Also the
/// number of each of the first two groups.
/// A sidechain key edge the render honors: keyed track index, insert slot, source, pre-fader.
type RawKey = (usize, usize, transit_model::RouteNode, bool);

struct RenderOrder {
    rows: Vec<usize>,
    phase1: usize,
    aux_end: usize,
    loops: Vec<RouteCycle>,
    layers: Vec<u16>,
    keys: Vec<RawKey>,
}

struct Description {
    desc: Desc,
    order: RenderOrder,
    specs: HashMap<(TrackId, usize), InstanceSpec>,
}

struct BuiltPlan {
    tables: PlanTables,
    moves: Vec<CellMove>,
    attach: Vec<Attach>,
    shadow: Shadow,
}

/// The render order's strip rows of `s` (track indexes), as [`render_rows`] makes them.
#[cfg(test)]
pub(crate) fn render_order_rows(s: &Session) -> Vec<usize> {
    render_rows(s).rows
}

/// The strip index of each track in render order (see below), the end of each phase-1 layer (a
/// track keyed from another renders in a later layer than its source), and the key edges not cut.
fn render_rows(s: &Session) -> RenderOrder {
    let mut order = Vec::new();
    let mut route = RouteScratch::new();
    route.reserve(s);
    processing_order(s, &mut route, &mut order);
    let loops = if route.has_loops() { s.route_graph().layering().loops } else { Vec::new() };
    let track = |i: &usize| s.tracks.get(*i);
    let mut rows: Vec<usize> = order.iter().copied().filter(|i| track(i).is_some_and(|t| live(t) && !is_aux(t))).collect();
    let phase1 = rows.len();
    rows.extend(order.iter().copied().filter(|i| track(i).is_some_and(is_aux)));
    let aux_end = rows.len();
    rows.extend((0..s.tracks.len()).filter(|i| track(i).is_some_and(|t| !is_aux(t) && !live(t))));
    let mut layers = Vec::new();
    for (k, &i) in rows.iter().enumerate().take(phase1) {
        if rows.get(k + 1).filter(|_| k + 1 < phase1).is_none_or(|&n| route.depth(n) != route.depth(i)) {
            layers.push(u16::try_from(k + 1).unwrap_or(u16::MAX));
        }
    }
    let cut: Vec<transit_model::RouteEdge> = route.dropped().copied().collect();
    let keys = route
        .edges()
        .iter()
        .filter(|e| !cut.contains(e))
        .filter_map(|e| match (e.kind, e.to) {
            (transit_model::EdgeKind::Key { slot, pre_fader }, transit_model::RouteNode::Track(to)) => Some((to, slot, e.from, pre_fader)),
            _ => None,
        })
        .collect();
    RenderOrder { rows, phase1, aux_end, loops, layers, keys }
}

/// The instance specs a compile of `s` describes ([`realtime_instance_specs`]); with
/// `skip_inactive` (an offline compile, [`PlanCompiler::skipping_inactive_instances`]) without the
/// tracks `render_rows` never processes: inactive, and not an aux, folder or master.
pub(crate) fn compiled_instance_specs(s: &Session, skip_inactive: bool) -> Vec<InstanceSpec> {
    let idle: Vec<TrackId> = if skip_inactive {
        s.tracks.iter().filter(|t| t.inactive && !is_aux(t) && t.kind != TrackKind::Master).map(|t| t.id).collect()
    } else {
        Vec::new()
    };
    realtime_instance_specs(s).into_iter().filter(|x| !idle.contains(&x.track)).collect()
}

impl PlanCompiler {
    /// Whether the upcoming live plan has an input ring, independent of opened channels.
    pub fn set_live_input(&mut self, present: bool) {
        self.live_input = present;
    }

    /// Whether a record-armed audio track is a live path for Low Latency (see [`MixEngine::monitor_armed`]).
    pub fn set_monitor_armed(&mut self, on: bool) {
        self.monitor_armed = on;
    }

    /// Live-only preference. A fresh offline compiler keeps the empty override.
    pub fn set_low_latency(&mut self, limit_ms: Option<f64>) {
        self.low_latency_limit = limit_ms;
        self.bypass.clear();
    }

    /// Explicit control-computed override, independent of document compile mode.
    pub fn set_low_latency_bypass(&mut self, bypass: BTreeSet<u64>) {
        self.low_latency_limit = None;
        self.bypass = bypass;
    }

    /// The confirmed plan's mode-only insert identities, never the pending preference.
    pub fn low_latency_bypasses(&self) -> BTreeSet<u64> {
        self.active.desc.as_ref().map(|d| d.bypass.clone()).unwrap_or_default()
    }

    /// The latency on `track`'s own path to Main in the active plan (ADR 0073 rule 3.1, step S2):
    /// the longest running route from the track to Main and through the master chain, or to an
    /// output path, as Low Latency walks it: its own strip (MIDI effect chain, instrument, running
    /// inserts, hardware inserts), every bus aux and group it feeds, and the master chain, each at
    /// the latency its slots report now, Low Latency's bypassed slots left out. `s` is the session
    /// the plan was compiled from. 0 for a track the session does not hold.
    #[must_use]
    pub fn own_latency(&self, s: &Session, track: TrackId) -> usize {
        let bypass = self.low_latency_bypasses();
        let target = RenderTarget { in_channels: if self.live_input { self.target.in_channels } else { 0 }, ..self.target };
        crate::low_latency::route_latency(s, &self.io, target, &self.active.raw_latencies(self.live_input), &bypass, track)
    }

    /// The delay the active plan executes before the hardware insert at `slot` of `track` sends
    /// (ADR 0073 rule 2.3's SENT shift for a take recording its return): the strip's input arrival
    /// (an aux's bus arrival), its instrument and MIDI effect chain, and its running slots before
    /// `slot`, as the plan's compensation counts them. None when the slot holds no running insert.
    #[must_use]
    pub fn hardware_send_delay(&self, s: &Session, track: TrackId, slot: usize) -> Option<usize> {
        let bypass = self.low_latency_bypasses();
        let target = RenderTarget { in_channels: if self.live_input { self.target.in_channels } else { 0 }, ..self.target };
        crate::low_latency::send_age(s, &self.io, target, &self.active.raw_latencies(self.live_input), &bypass, track, slot)
    }

    /// The heard delay of the newest plan this compiler made (the pending plan, else the active
    /// one) for session `s`: Main's compensation with Delay Compensation on, the master chain's
    /// latency with it off (ADR 0073 definition 1.2), counted as Low Latency's walk counts it. What
    /// a recording prepared now starts with, before any block of that plan is presented.
    #[must_use]
    pub fn planned_heard_delay(&self, s: &Session) -> usize {
        let shadow = self.pending.as_ref().and_then(|p| p.shadow.as_ref()).unwrap_or(&self.active);
        let bypass = shadow.desc.as_ref().map(|d| d.bypass.clone()).unwrap_or_default();
        let target = RenderTarget { in_channels: if self.live_input { self.target.in_channels } else { 0 }, ..self.target };
        crate::low_latency::heard_latency(s, &self.io, target, &shadow.raw_latencies(self.live_input), &bypass)
    }

    /// A compiler for an engine made with [`MixEngine::realtime`]`(target)`.
    #[must_use]
    pub fn new(target: RenderTarget, limits: PlanLimits) -> Self {
        PlanCompiler {
            live_input: target.in_channels > 0,
            low_latency_limit: None,
            monitor_armed: true,
            bypass: BTreeSet::new(),
            target: target.normalized(),
            limits,
            skip_inactive: false,
            active: Shadow::default(),
            pending: None,
            last: PlanGeneration::EMPTY,
            slot_gen: 0,
            pool: Vec::new(),
            released: Vec::new(),
            hints: HashMap::new(),
            click_hint: 0,
            closing: false,
            faulted: None,
            loops: Vec::new(),
            write_paths: crate::write_paths::PathInterner::default(),
            io: Arc::new(IoMap::default()),
            no_port: Arc::from(Vec::new()),
            scopes: Arc::new(ScopeHub::default()),
            retry: Vec::new(),
            samplers: crate::sampler_link::Links::default(),
        }
    }

    /// The scope taps of this compiler's instances: the UI switches one on while a panel is open.
    #[must_use]
    pub fn scope_hub(&self) -> Arc<ScopeHub> {
        Arc::clone(&self.scopes)
    }

    /// Compile for a headless render: an inactive track is never processed, so it gets no plug-in
    /// instances (a bounce of a session with large hosted instruments no longer loads the idle ones).
    #[must_use]
    pub fn skipping_inactive_instances(mut self) -> Self {
        self.skip_inactive = true;
        self
    }

    /// The path table the next plans are made with. A changed table is a structural change of the
    /// next plan (when a sink or an input path differs), adopted like any other; the caller
    /// compiles the session again. Playback's buffers use the same table for the block layout.
    pub fn set_io(&mut self, io: Arc<IoMap>) {
        self.io = io;
    }

    /// The External Instrument tracks whose MIDI port is missing on this machine now: the next
    /// plans play them silent with no latency, so delay compensation does not wait for a synth
    /// that cannot play (ADR 0020 decision 6). The caller compiles the session again.
    pub fn set_external_unavailable(&mut self, tracks: Arc<[TrackId]>) {
        self.no_port = tracks;
    }

    /// The confirmed active generation.
    #[must_use]
    pub fn active(&self) -> PlanGeneration {
        self.active.generation
    }

    /// The generation in flight, if any.
    #[must_use]
    pub fn pending(&self) -> Option<PlanGeneration> {
        self.pending.as_ref().map(|p| p.generation)
    }

    /// True once a torn envelope (its commit unwound, see [`PlanEnvelope::torn`]) was reclaimed:
    /// the engine is faulted and must be torn down. Distinguishes that from a plan that simply
    /// came back unserviced.
    #[must_use]
    pub fn faulted(&self) -> bool {
        self.faulted.is_some()
    }

    /// Whether a plan for `spec` takes its instance from the active plan or the pool (or leaves a
    /// slot the factory already failed for absent) instead of calling the factory. The control
    /// thread uses it to create the other instances ahead of the compile, one per frame. It does
    /// not know the strip layout, so a slot that moves for layout reasons is still made by the
    /// factory, inline.
    #[must_use]
    pub fn reuses(&self, spec: &InstanceSpec) -> bool {
        let same = |o: &ShadowSlot| o.spec.id == spec.id && o.spec.uid == spec.uid && o.spec.ch == spec.ch;
        let key = (spec.track, spec.slot);
        if self.retry.contains(&key) {
            return false;
        }
        self.active.slots.get(&key).is_some_and(same)
            || (spec.uid != 0 && self.active.slots.iter().any(|(k, o)| k.0 == spec.track && o.kind == CellKind::Insert && same(o)))
            || self.pool.iter().any(|p| p.key == key && p.spec == *spec)
    }

    /// Asks the next compile to call the factory again for `spec`'s slot, which the active plan
    /// holds vacant because the factory made nothing for it then (issue #56: the control thread
    /// left an instance it did not predict to be made on the plug-in host thread, and it is
    /// ready now). [`Self::reuses`] is false for it until that compile. False when the active
    /// plan has no vacant slot for this spec (the spec changed meanwhile).
    pub fn retry_vacant(&mut self, spec: &InstanceSpec) -> bool {
        let key = (spec.track, spec.slot);
        let vacant = self
            .active
            .slots
            .get(&key)
            .is_some_and(|o| o.generation == SlotGen::VACANT && o.spec.id == spec.id && o.spec.uid == spec.uid && o.spec.ch == spec.ch);
        if vacant && !self.retry.contains(&key) {
            self.retry.push(key);
        }
        vacant
    }

    /// Every instance of the confirmed active plan, sorted. After a torn reclaim
    /// ([`PlanCompiler::faulted`]), exactly the instances the faulted engine still owns (what
    /// [`MixEngine::into_retired`] will hand back): never one [`PlanCompiler::take_released`] reported.
    #[must_use]
    pub fn active_bindings(&self) -> Vec<SlotBinding> {
        match &self.faulted {
            Some(live) => live.clone(),
            None => self.active.bindings(),
        }
    }

    /// Every instance of the plan in flight (the active ones for a Session-only plan), sorted;
    /// `None` with no plan in flight.
    #[must_use]
    pub fn pending_bindings(&self) -> Option<Vec<SlotBinding>> {
        self.pending.as_ref().map(|p| p.shadow.as_ref().unwrap_or(&self.active).bindings())
    }

    /// Fresh instances kept from the last refused plan.
    #[must_use]
    pub fn pooled(&self) -> usize {
        self.pool.len()
    }

    /// Takes a status the engine reported: when a delay line had to clamp, every confirmed strip
    /// whose lines hold less than the delay asked for gets lines for it in the next structural
    /// plan, so one plan restores alignment for all of them (delay compensation can ask any strip
    /// for up to that much). Strips that already hold enough are left as they are.
    pub fn observe(&mut self, status: &PlanStatus) {
        let need = status.required_latency as usize;
        if status.capacity_exceeded == 0 || need == 0 {
            return;
        }
        for st in &self.active.strips {
            if st.generation != SlotGen::VACANT && st.cap < need {
                let h = self.hints.entry(st.track).or_default();
                *h = (*h).max(need);
            }
        }
        if self.active.desc.as_ref().is_some_and(|d| d.click < need) {
            self.click_hint = self.click_hint.max(need);
        }
    }

    /// The click line's capacity for a delay of `need` samples, raised to the click's hint when
    /// `hints` (#801).
    fn click_cap(&self, need: usize, hints: bool, mode: CompileMode) -> usize {
        let hint = if hints && mode == CompileMode::Update { self.click_hint } else { 0 };
        self.delay_capacity(need.max(hint))
    }

    /// A new instance or strip generation. Never wraps: an exhausted counter is an error.
    fn fresh_gen(&mut self) -> Result<SlotGen, CompileError> {
        self.slot_gen = self.slot_gen.checked_add(1).ok_or(CompileError::GenerationExhausted)?;
        Ok(SlotGen(self.slot_gen))
    }

    /// Delay-line capacity for a delay of `need` samples: a power of two, at least
    /// [`MIN_DELAY_CAPACITY`], at most the limit.
    fn delay_capacity(&self, need: usize) -> usize {
        capacity_for(need, self.limits.delay_samples)
    }

    /// The delay capacity of `t`'s strip in the next plan, and whether the strip keeps its live
    /// lines (it moves, and they hold at least that much). Lines never shrink under a moved
    /// strip, so a tail in them survives every plan.
    fn strip_cap(&self, t: &Track, ch: usize, need: usize, hints: bool, mode: CompileMode) -> (usize, bool) {
        let hint = if hints && mode == CompileMode::Update { self.hints.get(&t.id).copied().unwrap_or(0) } else { 0 };
        let want = self.delay_capacity(need.max(hint));
        let ch16 = u16::try_from(ch).unwrap_or(u16::MAX);
        match self.active.movable_strip(t.id, ch16, layout_code(strip_format(t, ch))) {
            Some((_, old)) if mode == CompileMode::Update && old.cap >= want => (old.cap, true),
            _ => (want, false),
        }
    }

    /// The pool holds at most one plan's slots.
    fn pool_bound(&self) -> usize {
        let per = usize::from(self.limits.clip_fx_per_strip).checked_mul(2).and_then(|c| c.checked_add(usize::from(self.limits.slots_per_strip) + 1));
        per.and_then(|p| p.checked_mul(usize::from(self.limits.tracks))).unwrap_or(usize::MAX)
    }

    /// Teardown: reports and drops (on this thread) what the pool holds, and stops pooling. Every
    /// envelope reclaimed afterwards has its instances dropped and reported instead of kept, so
    /// none dies unreported with the compiler.
    pub fn clear_pool(&mut self) {
        self.closing = true;
        self.drop_pool();
    }

    /// Reports and drops (on this thread) what the pool still holds.
    fn drop_pool(&mut self) {
        let leftovers = std::mem::take(&mut self.pool);
        self.released.extend(leftovers.iter().map(|p| (p.key.0, p.key.1, p.slot.generation)));
        drop(leftovers);
    }

    /// Reports and drops every fresh instance of planned slots that will not be published.
    fn release_planned(&mut self, planned: Vec<PlannedStrip>) {
        for (_, _, slots, _) in &planned {
            for p in slots {
                if let SlotPlan::Fresh(slot) = &p.plan {
                    self.released.push((p.key.0, p.key.1, slot.generation));
                }
            }
        }
        drop(planned);
    }

    /// Compiles `session` into a plan replacing `base` (the confirmed active generation) with
    /// generation `next`. `make` creates, restores and prepares each new instance on this (the
    /// format-required) thread; it gets the [`SlotGen`] the instance will carry, so playback can
    /// bind handles to it before it is published.
    ///
    /// Every count, and the prepared bytes without delay lines, are checked before anything is
    /// allocated; the bytes with the delay lines are checked once the route graph has given the
    /// delay the active instances are known to need (its walk allocates scratch). Fresh instances can report more latency
    /// than that; if the larger delay lines then exceed the limits, the plan fails after `make`
    /// ran, and those instances are dropped here and reported by [`PlanCompiler::take_released`].
    pub fn compile(
        &mut self,
        session: Arc<Session>,
        base: PlanGeneration,
        next: PlanGeneration,
        make: &mut dyn FnMut(&InstanceSpec, SlotGen) -> Option<NewInstance>,
    ) -> Result<PlanEnvelope, CompileError> {
        self.compile_with_mode(session, base, next, CompileMode::Update, make)
    }

    /// Compiles with an explicit document/state-restore boundary.
    ///
    /// `Update` has the same semantics as [`Self::compile`]: saved state changes alone never
    /// reset live plug-ins. Use `NewDocument` for opening/replacing a project or explicitly
    /// restoring saved state. It calls `make` for every slot with the incoming saved state and
    /// a fresh [`SlotGen`], without reusing active or rejected-plan instances. The factory must
    /// restore that state before returning the prepared instance (as with initial compilation).
    /// Old instances remain active until adoption, then retire through the returned envelope.
    ///
    /// The render target/device clock is unchanged. `next` must still increase; the caller must
    /// retain `NewDocument` through request coalescing until the restore is actually adopted.
    /// An ordinary edit or Save snapshot must use `Update`, not `NewDocument`.
    pub fn compile_with_mode(
        &mut self,
        session: Arc<Session>,
        base: PlanGeneration,
        next: PlanGeneration,
        mode: CompileMode,
        make: &mut dyn FnMut(&InstanceSpec, SlotGen) -> Option<NewInstance>,
    ) -> Result<PlanEnvelope, CompileError> {
        self.compile_with_bypass(session, base, next, mode, self.bypass.clone(), make)
    }

    /// Compile with a control-owned numeric insert override, separate from document mode.
    /// A live limit selects this input after fresh instances report latency; otherwise the
    /// supplied set is used verbatim. A fresh headless compiler supplies an empty set.
    pub fn compile_with_bypass(
        &mut self,
        session: Arc<Session>,
        base: PlanGeneration,
        next: PlanGeneration,
        mode: CompileMode,
        bypass: BTreeSet<u64>,
        make: &mut dyn FnMut(&InstanceSpec, SlotGen) -> Option<NewInstance>,
    ) -> Result<PlanEnvelope, CompileError> {
        self.bypass = bypass;
        // The clip reader's table (ADR 0056 decision 8), built here so a stretched clip's first
        // read on the audio thread allocates nothing (#604).
        transit_model::disk::prepare_reader();
        if self.faulted.is_some() {
            return Err(CompileError::Faulted);
        }
        if let Some(p) = &self.pending {
            return Err(CompileError::InFlight { pending: p.generation });
        }
        if base != self.active.generation {
            return Err(CompileError::BaseNotActive { base, active: self.active.generation });
        }
        if self.last.checked_next().is_none() {
            return Err(CompileError::GenerationExhausted);
        }
        if next <= self.last {
            return Err(CompileError::GenerationNotIncreasing { last: self.last, next });
        }
        if session.sample_rate.hz() != self.target.sample_rate {
            return Err(CompileError::TargetMismatch { compiler: self.target });
        }
        // A frozen track plays its render: no instrument or inserts to instance (the plan's session
        // is the one the mix plays).
        let session = session.with_frozen_audio();
        // A receiving track reads its taken output as a bus of its own (ADR 0068; the plan's session
        // only, `Session::with_output_busses`): counted, allocated and rendered as busses are.
        let session = session.with_output_busses();
        let block = self.target.block();
        // Every count, and the bytes with the smallest delay lines (a lower bound), before anything
        // is allocated: walking the route graph below allocates its scratch.
        let least = |t: &Track, ch: usize| match self.strip_cap(t, ch, 0, false, mode) {
            (_, true) => 0,
            (cap, false) => cap,
        };
        measure(&session, &self.limits, block, &least, &|_, _| 0, self.delay_capacity(0))?;
        // Path-based (F05): the slowest path into any summing point bounds every edge's delay.
        let latency = |t: &Track| {
            let rate = self.target.sample_rate;
            let hw = crate::hardware::latency_of(t, &self.io, rate).saturating_add(crate::external::latency_of(t, &self.io, rate));
            match &t.freeze {
                Some(f) => f.latency as usize,
                None if mode == CompileMode::Update => {
                    self.active.track_latency(t, &self.bypass, self.low_latency_limit.is_some()).saturating_add(hw)
                }
                None => hw,
            }
        };
        let need = path_need(&session, &latency);
        // The click line holds Main's whole delay, the masters' inserts included (#801).
        let click_need = main_need(&session, need, &latency);
        let sized = |me: &Self, hints: bool| {
            let cap_of = |t: &Track, ch: usize| match me.strip_cap(t, ch, need, hints, mode) {
                (_, true) => 0,
                (cap, false) => cap,
            };
            let key_cap = |t: &Track, ch: usize| me.strip_cap(t, ch, need, hints, mode).0;
            measure(&session, &me.limits, block, &cap_of, &key_cap, me.click_cap(click_need, hints, mode))
        };
        if let Err(e) = sized(self, true) {
            // A hinted delay that does not fit is dropped: the strip stays clamped and reported.
            if self.hints.is_empty() && self.click_hint == 0 {
                return Err(e);
            }
            sized(self, false)?;
            log::warn!("mix: dropping delay-capacity hints that exceed the plan limits ({e:?})");
            self.hints.clear();
            self.click_hint = 0;
        }
        let click = self.click_cap(click_need, true, mode);
        // Admitted by `measure` above (ADR 0058 G1a, G1): the fader stage reads it from the active plan.
        let gain_indexes = Arc::new(GainIndexes { snapshot: next.get(), ..gain_index::build(&session) });

        let id = PlanIdentity { generation: next, base, target: self.target };
        let mut description = self.describe(&session, need, mode);
        description.desc.click = click;
        let loops = std::mem::take(&mut description.order.loops);
        let write_paths = {
            let sinks = &description.desc.sinks;
            let sink = |n: &str| sinks.iter().find(|x| x.name.eq_ignore_ascii_case(n)).map(|x| x.name.clone());
            crate::write_paths::build(&session, &description.order.rows, &sink, &description.desc.keys, &mut self.write_paths)
        };
        // A session loaded with a routing loop: say so once, not on every plan.
        if loops != self.loops {
            log_loops(&session, &loops);
            self.loops = loops;
        }
        if self.low_latency_limit.is_none()
            && mode == CompileMode::Update
            && self.active.desc.as_ref() == Some(&description.desc)
            && self.retry.is_empty()
        {
            let ownership = crate::midi_own::Ownerships::prepare(&session);
            let continuation = crate::continuation::Continuations::prepare(&session);
            let bus_runs = crate::write_stamp::BusRuns::prepare(&session).with_paths(write_paths);
            let plan = PreparedPlan {
                id,
                session,
                bus_runs,
                tables: None,
                moves: Box::new([]),
                attach: Box::new([]),
                src_claimed: Box::new([]),
                dst_claimed: Box::new([]),
                tracks: self.active.tracks.clone(),
                gain_indexes,
                ownership,
                continuation,
            };
            self.drop_pool();
            sync_samplers(&mut self.samplers, &plan.session, &self.active.slots);
            self.last = next;
            self.pending = Some(Pending { generation: next, shadow: None });
            return Ok(PlanEnvelope::new(plan));
        }
        let built = self.build(&session, description, make, need, mode);
        // A retry is for this compile only (made or not, the slot's outcome is in its shadow).
        self.retry.clear();
        let BuiltPlan { tables, moves, attach, shadow } = match built {
            Ok(b) => b,
            Err(e) => {
                self.drop_pool();
                return Err(e);
            }
        };
        sync_samplers(&mut self.samplers, &session, &shadow.slots);
        let fresh = tables.bindings();
        let tracks = tables.tracks.clone();
        let ownership = crate::midi_own::Ownerships::prepare(&session);
        let continuation = crate::continuation::Continuations::prepare(&session);
        let bus_runs = crate::write_stamp::BusRuns::prepare(&session).with_paths(write_paths);
        let plan = PreparedPlan {
            id,
            session,
            bus_runs,
            src_claimed: vec![false; self.active.cells].into_boxed_slice(),
            dst_claimed: vec![false; tables.cells.len()].into_boxed_slice(),
            tables: Some(tables),
            moves: moves.into_boxed_slice(),
            attach: attach.into_boxed_slice(),
            tracks,
            ownership,
            continuation,
            gain_indexes,
        };
        // The pool goes before the plan is committed: a plug-in destructor that unwinds here
        // leaves no plan in flight (and the plan's own instances reported), not a wedge.
        let leftovers = std::mem::take(&mut self.pool);
        self.released.extend(leftovers.iter().map(|p| (p.key.0, p.key.1, p.slot.generation)));
        {
            let _guard = ReleaseOnUnwind { released: &mut self.released, fresh };
            drop(leftovers);
        }
        self.last = next;
        self.pending = Some(Pending { generation: next, shadow: Some(shadow) });
        Ok(PlanEnvelope::new(plan))
    }

    /// The structure `s` needs: its description, the strips' tracks in render order (with the
    /// sizes of the first two groups), and the instance specs by slot.
    fn describe(&self, s: &Session, need: usize, mode: CompileMode) -> Description {
        let main_ch = main_channels(s);
        let specs: HashMap<(TrackId, usize), InstanceSpec> =
            compiled_instance_specs(s, self.skip_inactive).into_iter().map(|x| ((x.track, x.slot), x)).collect();
        let mut order = render_rows(s);
        let mut desc = Desc {
            low_latency: self.low_latency_limit.is_some() || !self.bypass.is_empty(),
            bypass: self.bypass.clone(),
            main: Some(s.main_format()),
            layers: std::mem::take(&mut order.layers),
            ..Desc::default()
        };
        let raw_keys = std::mem::take(&mut order.keys);
        let RenderOrder { rows, phase1, aux_end, .. } = &order;
        let (phase1, aux_end) = (*phase1, *aux_end);
        let table = |ti: usize| rows.iter().position(|&r| r == ti).and_then(|r| u16::try_from(r).ok());
        for (to, slot, from, pre) in raw_keys {
            let (Some(t), Some(keyed)) = (s.tracks.get(to), table(to)) else { continue };
            let from = match from {
                transit_model::RouteNode::Track(i) => table(i).map(KeyEnd::Strip),
                transit_model::RouteNode::Bus(b) => s.busses.get(b).map(|x| KeyEnd::Bus(x.id)),
                transit_model::RouteNode::Main => None,
            };
            let (Some(from), Ok(slot)) = (from, u16::try_from(slot)) else { continue };
            // An inactive track is never rendered, so its keys (and keys from it) are not honored.
            if usize::from(keyed) >= aux_end || matches!(from, KeyEnd::Strip(i) if usize::from(i) >= aux_end) {
                continue;
            }
            let ch = u16::try_from(strip_channels(t, main_ch)).unwrap_or(u16::MAX);
            desc.keys.push(KeySpec { keyed, id: t.id, slot, from, pre, ch });
        }
        for (r, &ti) in rows.iter().enumerate() {
            let Some(t) = s.tracks.get(ti) else { continue };
            let ch = strip_channels(t, main_ch);
            let layout = layout_code(strip_format(t, ch));
            let region = if r < phase1 {
                0
            } else if r < aux_end {
                1
            } else {
                2
            };
            let clips = clip_entries(t.id, &specs);
            let index = u16::try_from(ti).unwrap_or(u16::MAX);
            let (cap, _) = self.strip_cap(t, ch, need, true, mode);
            desc.strips.push((
                t.id,
                index,
                region,
                ch as u16,
                layout,
                t.mixer.inserts.len(),
                cap,
                clips.iter().map(|(c, e, k)| (*c, e.is_some(), k.is_some())).collect(),
            ));
            for (key, kind, ins) in slot_keys(t, &clips) {
                let Some(spec) = specs.get(&key) else { continue };
                let params = params_len(t, kind, key.1, ins);
                desc.slots.push((
                    key,
                    kind,
                    spec.id.clone(),
                    spec.ch,
                    layout,
                    if needs_storage(params) { params } else { 0 },
                    spec.uid,
                    spec.sampler_core,
                ));
            }
        }
        for b in &s.busses {
            desc.busses.push((b.id, b.format));
        }
        desc.sinks = plan_sinks(s, &self.io, self.target.out_channels).sinks;
        desc.sink_routes = rows.iter().filter_map(|&ti| s.tracks.get(ti)).map(|t| sink::sink_routes(t, &desc.sinks)).collect();
        desc.destinations = rows
            .iter()
            .filter_map(|&ti| s.tracks.get(ti))
            .map(|t| (t.mixer.output.clone(), t.mixer.sends.iter().map(|x| x.as_ref().map(|x| x.target.clone())).collect()))
            .collect();
        desc.inputs = self.io.paths_of(IoDirection::Input).cloned().collect();
        desc.input_routes = rows.iter().filter_map(|&ti| s.tracks.get(ti)).map(|t| crate::strip::input_route(t, &self.io)).collect();
        for t in rows.iter().filter_map(|&ti| s.tracks.get(ti)).filter(|t| t.kind != TrackKind::Vca) {
            for spec in crate::hardware::specs_of(t, &self.io, &desc.sinks, self.target.in_channels, self.target.sample_rate) {
                desc.hardware.push((t.id, spec));
            }
            if let Some(spec) = crate::external::spec_of(t, &self.io, self.target.in_channels, self.target.sample_rate, &self.no_port) {
                desc.external.push((t.id, spec));
            }
        }
        desc.tail = crate::graph::tail::describe(s, rows, phase1, aux_end, &desc.keys, &desc.sink_routes, &desc.hardware);
        // Each MIDI effect chain's requested figures, read once for this plan: its planning and its
        // provisioning use this snapshot (ADR 0057, decision 7). Only a track with an instrument to
        // instance runs a chain. A hosted stage's figure is its instance's (ADR 0064, 10.1): known
        // here for a stage whose running instance this plan can move (its last observed report),
        // so the Session-only shortcut sees a changed figure; a fresh stage's is read when `build`
        // makes it (a fresh cell changes `slots`, so it never takes the shortcut).
        let rate = f64::from(self.target.sample_rate);
        for t in rows.iter().filter_map(|&ti| s.tracks.get(ti)).filter(|t| specs.contains_key(&(t.id, INSTRUMENT_SLOT))) {
            let figures = crate::midi_fx::latency::requested(s, t, rate, &|i, uid| self.movable_stage_latency(t, i, uid, mode));
            if !figures.is_empty() {
                desc.midi.push((t.id, figures));
            }
        }
        // `build` gives each strip these taps and this set, so the two cannot disagree; a session
        // with no audio route has none to read.
        for &ti in rows.iter().filter(|_| s.has_audio_routes()) {
            let Some(t) = s.tracks.get(ti) else { continue };
            let taps: Vec<(u32, BusId)> = s.output_taps(ti).into_iter().map(|(key, bus)| (key.index, bus)).collect();
            let set = transit_dsp::OutputSet::from_indices(s.routed_outputs(ti));
            if !taps.is_empty() || set != transit_dsp::OutputSet::NONE {
                desc.outputs.push((t.id, taps, set));
            }
        }
        Description { desc, order, specs }
    }

    /// The last observed latency of the running instance of the hosted MIDI effect stage at
    /// position `i` of `t`'s chain with `uid`, when the active plan holds one this compile can
    /// move (the same plug-in and uid, made, an update); 0 otherwise. Looser than `plan_slot`'s
    /// test, so every stage it moves was read here; one it then makes fresh is read again in
    /// `build`.
    fn movable_stage_latency(&self, t: &Track, i: usize, uid: u64, mode: CompileMode) -> usize {
        let Some(id) = t.midi_effects.get(i).map(|w| w.plugin.as_str()) else { return 0 };
        if mode != CompileMode::Update || uid == 0 {
            return 0;
        }
        self.active
            .slots
            .iter()
            .find(|((track, _), o)| {
                *track == t.id && o.kind == CellKind::MidiFx && o.spec.uid == uid && o.spec.id == id && o.generation != SlotGen::VACANT
            })
            .map_or(0, |(_, o)| o.raw_latency.load(std::sync::atomic::Ordering::Acquire))
    }

    /// Decides, for one slot, between moving the active one, leaving it absent, and a fresh one.
    fn plan_slot(
        &mut self,
        p: &mut PlannedSlot,
        session: &Session,
        layout: u16,
        mode: CompileMode,
        make: &mut dyn FnMut(&InstanceSpec, SlotGen) -> Option<NewInstance>,
    ) -> Result<(), CompileError> {
        let long = if needs_storage(p.params) { p.params } else { 0 };
        // The instance of an insert follows it to another slot of its track (a reorder).
        let old_key = match self.active.slots.get(&p.key) {
            Some(o) if o.spec.uid == p.spec.uid => p.key,
            // So does a hosted MIDI effect stage's (ADR 0064, 8.2: its uid is the slot's).
            _ if matches!(p.kind, CellKind::Insert | CellKind::MidiFx) && p.spec.uid != 0 => {
                self.active.slots.iter().find(|(k, o)| k.0 == p.key.0 && o.kind == p.kind && o.spec.uid == p.spec.uid).map_or(p.key, |(k, _)| *k)
            }
            _ => p.key,
        };
        if let Some(old) = self.active.slots.get(&old_key)
            && mode == CompileMode::Update
            && old.kind == p.kind
            && old.spec.id == p.spec.id
            && old.spec.uid == p.spec.uid
            && old.spec.ch == p.spec.ch
            && old.spec.sampler_core == p.spec.sampler_core
            && old.layout == layout
        {
            if old.generation == SlotGen::VACANT {
                // Left vacant unless a retry asks the factory again (`retry_vacant`).
                if !self.retry.contains(&p.key) {
                    p.plan = SlotPlan::Absent;
                    return Ok(());
                }
            } else {
                let applied = (long > 0 && long != old.heap).then_some(long);
                p.plan = SlotPlan::Move { old: old_key, from: old.cell, generation: old.generation, applied };
                return Ok(());
            }
        }
        let slot =
            self.pool.iter().position(|x| mode == CompileMode::Update && x.key == p.key && x.spec == p.spec).map(|i| self.pool.swap_remove(i).slot);
        let slot = match slot {
            Some(s) => Some(s),
            None => {
                let generation = self.fresh_gen()?;
                make(&p.spec, generation).map(|n| {
                    let mut s = PluginSlot::new(n.plugin, p.spec.id.clone(), p.spec.ch, p.key.1);
                    s.generation = generation;
                    if matches!(p.kind, CellKind::Insert | CellKind::Instrument) {
                        let tap = Arc::new(ScopeTap::new());
                        let uid = if p.kind == CellKind::Instrument { INSTRUMENT_UID } else { p.spec.uid };
                        self.scopes.register(p.key.0, uid, &tap);
                        if s.plugin.wants_sample_tap() {
                            let samples = Arc::new(SampleTap::new());
                            self.scopes.register_samples(p.key.0, uid, &samples);
                            s.sample_tap = Some(samples);
                        }
                        s.tap = Some(tap);
                    }
                    s
                })
            }
        };
        let Some(slot) = slot else {
            p.plan = SlotPlan::Absent;
            return Ok(());
        };
        // The instance is in the planned list before any of its own code runs: an unwind from here
        // on finds it there and reports it.
        p.plan = SlotPlan::Fresh(Box::new(slot));
        let SlotPlan::Fresh(slot) = &mut p.plan else { return Ok(()) };
        crate::instance::initialize_params(&mut *slot.plugin, session, &p.spec);
        if let (Some(seed), Some(ins)) =
            (p.spec.sampler_core, session.track(p.key.0).and_then(|t| t.instrument.as_ref()).filter(|_| p.kind == CellKind::Instrument))
        {
            self.samplers.attach(&mut *slot.plugin, seed, slot.generation, p.spec.uid, ins, session);
        }
        slot.layout = layout;
        if slot.applied.heap.len() != long {
            slot.applied = Applied::prepared(if long > 0 { vec![f32::NAN; long] } else { Vec::new() });
        }
        // An instrument takes realtime events (F10): its queue and note table, sized here.
        if p.kind == CellKind::Instrument && slot.events.is_none() {
            slot.events = Some(crate::events::InstrumentEvents::new());
        }
        // A hosted MIDI effect stage: its scratch audio and ledger (ADR 0064 HM2), sized here.
        if p.kind == CellKind::MidiFx && slot.midi_stage.is_none() {
            slot.midi_stage = Some(crate::midi_fx::HostedStore::new(p.spec.uid, self.target.block()));
        }
        // Fresh instances have no audio owner yet. Apply their saved values before reading
        // latency, including built-in lookahead settings that are not in opaque state.
        if self.low_latency_limit.is_some()
            && let Some(t) = session.track(p.key.0)
        {
            let ins = if p.kind == CellKind::Instrument {
                t.instrument.as_ref()
            } else if p.kind == CellKind::Insert {
                t.mixer.inserts.get(p.key.1).and_then(Option::as_ref)
            } else {
                None
            };
            if let Some(ins) = ins {
                for (key, value) in &ins.params {
                    slot.plugin.set_param(key, *value);
                }
            }
        }
        p.latency = slot.plugin.latency();
        slot.raw_latency.store(p.latency, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    /// Plans every slot of every strip into `out` (fresh instances made here).
    fn plan_slots(
        &mut self,
        s: &Session,
        rows: &[usize],
        specs: &HashMap<(TrackId, usize), InstanceSpec>,
        make: &mut dyn FnMut(&InstanceSpec, SlotGen) -> Option<NewInstance>,
        out: &mut Vec<PlannedStrip>,
        mode: CompileMode,
    ) -> Result<(), CompileError> {
        let main_ch = main_channels(s);
        for &ti in rows {
            let Some(t) = s.tracks.get(ti) else { continue };
            let ch = strip_channels(t, main_ch);
            let layout = layout_code(strip_format(t, ch));
            let clips = clip_entries(t.id, specs);
            out.push((ti, layout, Vec::new(), Vec::new()));
            for (key, kind, ins) in slot_keys(t, &clips) {
                let Some(spec) = specs.get(&key) else { continue };
                let index = match kind {
                    CellKind::Insert => key.1,
                    CellKind::ClipEq | CellKind::ClipComp => {
                        clip_fx_of_slot(key.1).and_then(|(c, _)| clips.iter().position(|(x, _, _)| *x == c)).unwrap_or(0)
                    }
                    CellKind::MidiFx => midi_fx_of_slot(key.1).unwrap_or(0),
                    _ => 0,
                };
                let p = PlannedSlot {
                    key,
                    kind,
                    index: u16::try_from(index).unwrap_or(u16::MAX),
                    spec: spec.clone(),
                    params: params_len(t, kind, key.1, ins),
                    plan: SlotPlan::Absent,
                    latency: 0,
                };
                // Planned in place, so whatever it makes is in `out` the moment it exists.
                let Some((_, _, planned, _)) = out.last_mut() else { continue };
                planned.push(p);
                if let Some(p) = planned.last_mut() {
                    self.plan_slot(p, s, layout, mode, make)?;
                }
            }
            if let Some((_, _, _, c)) = out.last_mut() {
                *c = clips;
            }
        }
        Ok(())
    }

    /// Takes back a returned, refused or never-serviced envelope (control thread) and drops what
    /// it holds here. A returned plan becomes the confirmed active one; after a refusal the
    /// active one stays, and the refused plan's fresh instances wait in the pool for the next
    /// compile (anything that compile does not reuse is dropped at its end). A torn envelope (its
    /// commit unwound) is dropped whole. Every instance dropped here is reported by
    /// [`PlanCompiler::take_released`].
    pub fn reclaim(&mut self, mut env: PlanEnvelope) {
        let generation = env.plan.id.generation;
        let torn = env.torn();
        match self.pending.take() {
            Some(p) if p.generation == generation && !torn => match env.state {
                EnvelopeState::Returned { .. } => {
                    match p.shadow {
                        Some(sh) => self.active = Shadow { generation, ..sh },
                        None => self.active.generation = generation,
                    }
                    // Links of instances the confirmed plan no longer holds are dropped here.
                    let live: Vec<(u64, SlotGen)> = self
                        .active
                        .slots
                        .values()
                        .filter(|sl| sl.spec.sampler_core.is_some() && sl.kind == CellKind::Instrument)
                        .map(|sl| (sl.spec.uid, sl.generation))
                        .collect();
                    self.samplers.retain(&live);
                    // A hint is done once a confirmed strip holds it (lines never shrink under it).
                    let (active, limit) = (&self.active, self.limits.delay_samples);
                    self.hints.retain(|t, h| active.strips.iter().any(|s| s.track == *t && s.cap < capacity_for(*h, limit)));
                    if active.desc.as_ref().is_some_and(|d| d.click >= capacity_for(self.click_hint, limit)) {
                        self.click_hint = 0;
                    }
                }
                EnvelopeState::Rejected { .. } | EnvelopeState::Pending => {
                    if let (false, Some(sh), Some(tables)) = (self.closing, p.shadow, env.plan.tables.as_mut()) {
                        self.harvest(tables, &sh);
                    }
                }
            },
            Some(p) if p.generation == generation => {
                // Torn: the commit unwound part way. The faulted engine owns what the old and the
                // new plan held, less what came back here (all of it is destroyed below).
                let back = env.plan.tables.as_ref().map(PlanTables::bindings).unwrap_or_default();
                let mut live = self.active.bindings();
                live.extend(p.shadow.as_ref().map(Shadow::bindings).unwrap_or_default());
                live.retain(|b| !back.contains(b));
                live.sort_unstable();
                live.dedup();
                self.faulted = Some(live);
            }
            other => self.pending = other,
        }
        // What is still in the envelope dies here: displaced, refused beyond the pool, or torn.
        if let Some(t) = &env.plan.tables {
            self.released.extend(t.bindings());
        }
        drop(env);
    }

    /// Moves the fresh instances of a refused plan's tables into the pool, up to its bound;
    /// the rest stay in the tables (dropped and reported with them).
    fn harvest(&mut self, tables: &mut PlanTables, sh: &Shadow) {
        let bound = self.pool_bound();
        for st in &mut tables.strips {
            let id = st.id;
            let mut cells: Vec<(usize, &mut Option<PluginSlot>)> = st.plugins.iter_mut().enumerate().collect();
            cells.push((INSTRUMENT_SLOT, &mut st.instrument));
            for (clip, fx) in &mut st.clip_fx.0 {
                if let Some(k) = clip_fx_slot(*clip, false) {
                    cells.push((k, &mut fx.eq));
                }
                if let Some(k) = clip_fx_slot(*clip, true) {
                    cells.push((k, &mut fx.comp));
                }
            }
            for (i, fx) in st.midi_fx.iter_mut().enumerate() {
                if let Some(k) = midi_fx_slot(i) {
                    cells.push((k, fx));
                }
            }
            for (k, cell) in cells {
                let key = (id, k);
                if self.pool.len() >= bound {
                    return;
                }
                let Some(shs) = sh.slots.get(&key) else { continue };
                if let Some(slot) = cell.take() {
                    self.pool.push(Pooled { key, spec: shs.spec.clone(), slot });
                }
            }
        }
    }

    /// Test hook: where the instance and strip generation counter stands.
    #[cfg(test)]
    pub(crate) fn set_slot_generation_for_tests(&mut self, n: u64) {
        self.slot_gen = n;
    }

    /// The control side's service tick for core-mode Sampler instances (ADR 0041): collects the
    /// patch generations their audio side retired (dropped here, never on the audio thread) and
    /// sends a publication or control values that waited for room. The plan bridge calls it from
    /// its poll; every compile does too.
    pub fn service_samplers(&mut self) {
        self.samplers.service();
    }

    /// Every instance this compiler destroyed since the last call (dropped on this thread): its
    /// track, slot and generation. A slot can show up here while another instance of a newer
    /// generation lives there; playback releases the handles of exactly these generations.
    pub fn take_released(&mut self) -> Vec<SlotBinding> {
        std::mem::take(&mut self.released)
    }

    /// Each track of the plan in `env` and its strip index (sorted by track): playback sizes its
    /// meters from it.
    #[must_use]
    pub fn track_ids<'a>(&self, env: &'a PlanEnvelope) -> &'a [(TrackId, u16)] {
        &env.plan.tracks
    }
}

/// Delay-line capacity for a delay of `need` samples: a power of two, at least
/// [`MIN_DELAY_CAPACITY`], at most `limit`.
fn capacity_for(need: usize, limit: u32) -> usize {
    let pow = need.checked_next_power_of_two().unwrap_or(usize::MAX);
    pow.max(MIN_DELAY_CAPACITY).min(limit as usize)
}

/// Plug-in id of the native Sampler: the only plug-in whose sample changes in adoption.
pub(crate) const SAMPLER: &str = "sampler";

/// A track's clips with effects, sorted: (clip, EQ spec, compressor spec).
fn clip_entries(t: TrackId, specs: &HashMap<(TrackId, usize), InstanceSpec>) -> Vec<(u64, Option<InstanceSpec>, Option<InstanceSpec>)> {
    let mut m: BTreeMap<u64, (Option<InstanceSpec>, Option<InstanceSpec>)> = BTreeMap::new();
    for ((tr, slot), spec) in specs {
        if *tr != t {
            continue;
        }
        if let Some((clip, comp)) = clip_fx_of_slot(*slot) {
            let e = m.entry(clip).or_default();
            if comp {
                e.1 = Some(spec.clone());
            } else {
                e.0 = Some(spec.clone());
            }
        }
    }
    m.into_iter().map(|(c, (e, k))| (c, e, k)).collect()
}

/// The applied-cache length of slot `key` ([`crate::automation::applied_len`]): its stored
/// parameters and the lanes of parameters it does not store; a hosted MIDI effect stage's from its
/// MIDI effect slot and that slot's lanes (ADR 0064, 8.3).
fn params_len(t: &Track, kind: CellKind, key: usize, ins: Option<&transit_model::Insert>) -> usize {
    match kind {
        CellKind::MidiFx => midi_fx_of_slot(key)
            .and_then(|i| Some((AutoParam::midi_effect_slot(i)?, t.midi_effects.get(i)?)))
            .map_or(0, |(lane, fx)| crate::automation::applied_len(t, lane, &fx.params)),
        _ => ins.map_or(0, |i| crate::automation::applied_len(t, crate::automation::lane_slot(key), &i.params)),
    }
}

/// A strip's slot keys in cell order: inserts, the instrument, then each clip's EQ and compressor.
fn slot_keys<'a>(
    t: &'a Track,
    clips: &[(u64, Option<InstanceSpec>, Option<InstanceSpec>)],
) -> Vec<((TrackId, usize), CellKind, Option<&'a transit_model::Insert>)> {
    let mut out = Vec::new();
    for (i, ins) in t.mixer.inserts.iter().enumerate() {
        if let Some(ins) = ins {
            out.push(((t.id, i), CellKind::Insert, Some(ins)));
        }
    }
    if let Some(ins) = &t.instrument {
        out.push(((t.id, INSTRUMENT_SLOT), CellKind::Instrument, Some(ins)));
    }
    // The hosted MIDI effect stages of an instrument track's own chain (ADR 0064, 8.2).
    if crate::midi_fx::hosts_stages(t) {
        for (i, _) in t.midi_effects.iter().enumerate().filter(|(_, fx)| is_third_party(&fx.plugin)) {
            if let Some(k) = midi_fx_slot(i) {
                out.push(((t.id, k), CellKind::MidiFx, None));
            }
        }
    }
    for (clip, eq, comp) in clips {
        if eq.is_some()
            && let Some(k) = clip_fx_slot(*clip, false)
        {
            out.push(((t.id, k), CellKind::ClipEq, None));
        }
        if comp.is_some()
            && let Some(k) = clip_fx_slot(*clip, true)
        {
            out.push(((t.id, k), CellKind::ClipComp, None));
        }
    }
    out
}

/// Session audio shared with a sample-playing instrument.
pub(crate) struct PoolSample(pub(crate) Arc<SourceAudio>);

impl SampleSource for PoolSample {
    fn sample_rate(&self) -> f32 {
        self.0.buffer.sample_rate as f32
    }
    fn num_channels(&self) -> usize {
        self.0.buffer.num_channels()
    }
    fn channel(&self, ch: usize) -> Option<&[f32]> {
        self.0.channel(ch)
    }
}

/// Publishes to the running core-mode Sampler instances of `slots` what changed in `s`'s patches,
/// after the service tick.
fn sync_samplers(links: &mut crate::sampler_link::Links, s: &Session, slots: &HashMap<(TrackId, usize), ShadowSlot>) {
    links.service();
    for ((t, k), sl) in slots {
        if *k != INSTRUMENT_SLOT || sl.spec.sampler_core.is_none() || sl.generation == SlotGen::VACANT {
            continue;
        }
        if let Some(ins) = s.track(*t).and_then(|tr| tr.instrument.as_ref()) {
            links.sync(sl.spec.uid, sl.generation, ins, s);
        }
    }
}

#[cfg(test)]
mod tail_tests;

#[cfg(test)]
mod outputs_tests;
