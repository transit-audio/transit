//! `Vst3Plugin`: a loaded VST3 instance behind the safe `transit_dsp::Plugin` trait.
//!
//! # `restartComponent` (audit F08, ADR 0012 G7)
//!
//! The edit controller calls `IComponentHandler::restartComponent` on the UI thread; the host
//! records the flags ([`HostContext`]) and services them on the instance's main thread in
//! [`Shared::service`], called by [`crate::service_requests`] (every instance) and by each editor
//! handle's `idle`. Nothing below runs on the audio thread:
//!
//! - `kMidiCCAssignmentChanged` ("the host has to rebuild the MIDI-CC => parameter mapping"):
//!   `getMidiControllerAssignment` again, and the table is published to the audio side as one
//!   unit ([`MidiMap`], a sequence lock). The audio side checks the table's generation before it
//!   routes each controller, so the first controller after the publication uses the new table.
//!   A learn during a state load (`Plugin::load_state`, which owns the instance on this thread)
//!   is re-read before `load_state` returns.
//! - `kLatencyChanged` ("the host has to deactivate and activate the plug-in, then afterwards
//!   ... ask for the current latency") and `kIoChanged` ("deactivate ..., ask for its wanted new
//!   bus configurations ... and reactivate"): `setProcessing(false)`, `setActive(false)`, bus
//!   negotiation, `setupProcessing`, `setActive(true)` and `getLatencySamples`, all on the main
//!   thread (VST3 allows `setProcessing` on either thread), while holding the instance so the audio
//!   side skips its blocks meanwhile; the values the host set are sent again, as after
//!   `prepare`. The latency reaches delay compensation through [`Plugin::latency`].
//! - `kParamValuesChanged` ("the host invalidates all caches of parameter values and asks the
//!   edit controller for the current values"): `getParamNormalized` for every parameter, 64 per
//!   call; the values that differ from the host's own view (the last value it set or was told)
//!   are reported like editor edits (the path a GUI edit takes into the session). A state load re-reads the values itself and
//!   reports nothing (that is the host's own change).
//! - `kParamTitlesChanged`: the conversion curves are invalidated (the editor handle re-samples
//!   them). Titles, ranges and step counts in `PluginInfo` stay as read at load (`'static`).
//! - `kReloadComponent` ("the host has to unload completely the component ... and reload it"):
//!   not supported here (the instance would have to be created again by its owner); logged as a
//!   warning and counted in [`Serviced::unsupported`]. Other flags need nothing from this host.
//!
//! A block the audio side cannot run because the main thread holds the instance is silence with
//! short fades, and the slot keeps its latency ([`Gate`]). A reactivation the plug-in refuses is
//! logged and counted once ([`Serviced::failed`]), not retried until it asks again.
//!
//! The audio side only `try_lock`s the instance and the main thread only `try_lock`s it while it
//! may be processing, so neither ever waits for the other; a busy instance is serviced by a later
//! call. Servicing happens only on the thread that created the instance.

use crate::ffi::{
    BusBuffers, Configured, EVENT_CAP, EditorLink, HostContext, Instance, MIDI_CHANNELS, NATIVE_EVENTS, NoteEvent, PARAM_POINTS, PARAM_QUEUE_CAP,
    PITCH_BEND, ParamPoint,
};
use crate::gate::{Gate, MAX_CHANNELS};
use crate::params::{Echoes, Loads, Mapping, ParamCurves, PendingParams, Reported, differs, drop_before_load, resend_indices};
use crate::trace::{self, Call, Thread};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering, fence};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, TryLockError, Weak};
use std::thread::ThreadId;
use std::time::Duration;
use transit_dsp::event::{Message, PluginEvent};
use transit_dsp::plugins::instrument_queue::delivery::Delivery;
use transit_dsp::{Plugin, PluginEditor, PluginInfo, ProcessStatus, Transport};
use vst3::ComWrapper;

mod delivery;
mod editor;
mod live;
mod note_out;
mod offline;
mod outputs;
mod state;
#[cfg(feature = "test-hooks")]
pub(crate) use live::{destroyed_on, on_pass, while_held};
pub(crate) use live::{service_requests, with_curve};

/// Largest block we set a plugin up for.
const MAX_BLOCK: usize = 1 << 16;
/// An `unsynced` slot with no value waiting (a NaN pattern, which `set_param` never stores).
const SYNCED: u64 = u64::MAX;
/// Most curves one editor `idle` samples, and the time after which it stops (it always samples
/// one when any is due).
const CURVE_BUDGET_TABLES: usize = 64;
const CURVE_BUDGET_TIME: Duration = Duration::from_millis(2);
/// Entries of the MIDI controller table per channel: CCs 0–127, aftertouch and pitch bend.
const MAP_LEN: usize = PITCH_BEND + 1;
/// Entries of the whole table: 16 channels.
const MAP_ENTRIES: usize = MIDI_CHANNELS * MAP_LEN;
/// Timed parameter points (`set_param_at`) one block holds; more fall back to the block start.
const TIMED_CAP: usize = EVENT_CAP;
/// VST3's `kNoParamId`: no parameter.
const NO_PARAM: u32 = u32::MAX;
/// Host values one service call hands to the controller.
const SYNC_CHUNK: usize = 64;
/// Parameter values one service call re-reads for `kParamValuesChanged`: it holds the instance
/// (the audio side skips a block it would start meanwhile), so the hold stays short.
const VALUES_CHUNK: usize = 64;

/// The status a VST3 plugin implies through its tail: an infinite tail (`kInfiniteTail`) must
/// keep processing; a finite one (including none) may stop that many samples after the input
/// goes silent.
fn status_from_tail(tail: u32) -> ProcessStatus {
    if tail == u32::MAX { ProcessStatus::Continue } else { ProcessStatus::Tail }
}

use crate::Serviced;
use crate::Vst3Error;

/// The MIDI controller → parameter table of all 16 channels (channel-major, see
/// `Instance::midi_mapping`), written on the main thread and read on the audio thread as one
/// unit: a sequence lock over atomics (odd sequence: a write is in progress).
struct MidiMap {
    seq: AtomicU64,
    ids: Box<[AtomicU32]>,
}

impl MidiMap {
    fn new() -> MidiMap {
        MidiMap { seq: AtomicU64::new(0), ids: (0..MAP_ENTRIES).map(|_| AtomicU32::new(NO_PARAM)).collect() }
    }

    /// Publishes a table (main thread only: one writer). Missing entries are unmapped.
    fn publish(&self, map: &[Option<u32>]) {
        let s = self.seq.load(Ordering::Relaxed);
        self.seq.store(s.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        for (i, slot) in self.ids.iter().enumerate() {
            slot.store(map.get(i).copied().flatten().unwrap_or(NO_PARAM), Ordering::Relaxed);
        }
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    fn generation(&self) -> u64 {
        self.seq.load(Ordering::Acquire)
    }

    /// Copies the table into `out` (no allocation). The generation read, or `None` when a write
    /// was in progress (`out` is then partly overwritten: the caller keeps its other copy).
    fn read(&self, out: &mut [Option<u32>]) -> Option<u64> {
        self.read_with(out, || {})
    }

    /// `read`, running `between` after the entries are copied and before the sequence is checked
    /// again (tests put a publication there).
    fn read_with(&self, out: &mut [Option<u32>], between: impl FnOnce()) -> Option<u64> {
        let s1 = self.seq.load(Ordering::Acquire);
        if s1 & 1 == 1 {
            return None;
        }
        for (o, slot) in out.iter_mut().zip(self.ids.iter()) {
            let v = slot.load(Ordering::Relaxed);
            *o = (v != NO_PARAM).then_some(v);
        }
        between();
        fence(Ordering::Acquire);
        (self.seq.load(Ordering::Relaxed) == s1).then_some(s1)
    }
}

/// What the activation decides: the bus buffers, sized on the main thread.
struct Core {
    inst: Instance,
    inputs: BusBuffers,
    outputs: BusBuffers,
    has_input: bool,
    has_output: bool,
    /// The activated sidechain input bus (index into `inputs`), when the plug-in has one.
    key_bus: Option<usize>,
    /// The key bus holds key samples (not zeros) from the last block.
    key_live: bool,
    /// The extra output buses the current configuration activated (ADR 0068, `outputs.rs`).
    active_outputs: u64,
    /// The block size it is set up for, and 0 while it is not (failed or never prepared).
    max_block: usize,
    /// What `prepare` asked for, to set it up again the same way.
    block: usize,
    sample_rate: f64,
    mono: bool,
}

/// A `kParamValuesChanged` re-read in progress (main thread only): the next parameter.
struct Values {
    next: usize,
    active: bool,
}

/// The part of an instance both its owner (the audio thread, once in the engine) and the main
/// thread reach (see the module docs).
pub(crate) struct Shared {
    core: Mutex<Core>,
    latency: AtomicUsize,
    tail: AtomicUsize,
    event_input: AtomicBool,
    /// The plug-in takes a sidechain key (declared at creation, confirmed by each activation).
    key_input: AtomicBool,
    /// The last activation was refused ([`Plugin::refused_activation`]).
    refused: Arc<AtomicBool>,
    /// Bumped by every (re)activation: the audio side then sends the values the host set again.
    activation: AtomicU64,
    /// The outputs the session routes from this instance (ADR 0068 decision 4.1; bit per output bus,
    /// `outputs.rs`), written by the audio side, read by every activation; `outputs_changed`: it
    /// changed since the last activation, so the main thread re-prepares.
    routed: AtomicU64,
    outputs_changed: AtomicBool,
    /// The extra outputs the last activation found (main thread writes; `Plugin::outputs` and the
    /// host side that shows them, through `Plugin::declared_outputs`, read).
    outputs: Arc<transit_dsp::DeclaredOutputs>,
    /// Live state loads (#78): the audio side drops what it queued before one.
    loads: Loads,
    /// The lifecycle (ADR 0064, decision 6): bumped while holding `core` at every activation
    /// attempt and every state load applied to the processor; `alive`: the last activation
    /// succeeded; `event_outputs`: the event output buses it declared.
    generation: AtomicU64,
    alive: AtomicBool,
    event_outputs: AtomicU32,
    map: MidiMap,
    /// The thread that created the instance: its main (UI) thread.
    main: ThreadId,
    /// An offline render processes it (ADR 0018, amendment section E.3): the live servicing
    /// ([`Shared::service`], from the ticks, the live-instance walks and editor idles) leaves it
    /// alone, and only its offline service ([`offline`]) answers its requests. Set once, on the
    /// main thread, never cleared.
    offline: AtomicBool,
    host: ComWrapper<HostContext>,
    curves: Arc<ParamCurves>,
    info: &'static PluginInfo,
    ids: Vec<u32>,
    values: Mutex<Values>,
    /// The host's view of each parameter (normalized, `f64` bits; same order as `ids`): what it
    /// last sent or was told. A values re-read reports what differs from it.
    view: Box<[AtomicU64]>,
    /// Parameters whose host value the controller has not been given yet (review N1): set by
    /// `set_param` (any thread, often the audio thread), cleared on the main thread when the
    /// service hands the value over with `setParamNormalized`, as VST3 has hosts inform the
    /// controller. A values re-read runs only once none is left, and never reports over one.
    /// Shared with the state reader, which hands values over too.
    to_controller: Arc<[AtomicBool]>,
    /// The editor/state link, for `setParamNormalized` on the main thread (under its own lock,
    /// never the instance's, so the audio side is not held up).
    link: Arc<EditorLink>,
    /// What the plug-in reported for each parameter, and the plain value the session got for it
    /// (#651; written on the main thread, read by the audio side's [`Echoes`]).
    reported: Reported,
    /// Calls handed more frames than the plug-in was prepared for, each split to its maximum (never
    /// expected: the host renders no longer block); reported by the main thread's service.
    oversize: transit_host_common::oversize::Oversize,
}

fn try_lock<T>(m: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match m.try_lock() {
        Ok(g) => Some(g),
        Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// For callers that own the plugin (`&mut Vst3Plugin`) or main-thread-only state: nobody else
/// can be holding it then.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    /// (Re)activates on the main thread at the size `prepare` asked for, then publishes what the
    /// audio side reads: latency, tail, event input, the MIDI table and a new activation. False
    /// when the plug-in refused (logged; it stays inactive until asked again).
    fn activate(&self, core: &mut Core) -> bool {
        // Cleared first: a request made while it reactivates asks again, and a refused one is
        // not retried by every later service call (review R5).
        self.host.latency_changed.store(false, Ordering::Relaxed);
        self.host.io_changed.store(false, Ordering::Relaxed);
        self.host.midi_cc_changed.store(false, Ordering::Relaxed);
        self.outputs_changed.store(false, Ordering::Relaxed);
        core.max_block = 0;
        core.active_outputs = 0;
        // The old buffers go first: never both sets at once (#298).
        core.inputs = BusBuffers::empty();
        core.outputs = BusBuffers::empty();
        core.has_input = false;
        core.has_output = false;
        core.key_bus = None;
        match core.inst.configure(core.sample_rate, core.block, core.mono, self.routed.load(Ordering::Acquire)) {
            Ok(Configured { layout, inputs, outputs }) => {
                if let Some(w) = layout.bus_limit_warning(self.info.name) {
                    log::warn!("{w}");
                }
                log::info!("{}", layout.outputs_line(self.info.name));
                for w in layout.refusal_warnings(self.info.name) {
                    log::warn!("{w}");
                }
                if layout.default_active & !1 != 0 {
                    log::debug!(
                        "{}: output buses flagged active by default {:#x}; transit activates the routed ones only",
                        self.info.name,
                        layout.default_active
                    );
                }
                core.active_outputs = layout.active_outputs;
                self.outputs.set(outputs::descriptions(&layout));
                core.inputs = inputs;
                core.outputs = outputs;
                core.has_input = layout.inputs.first().is_some_and(|&c| c > 0);
                core.has_output = layout.outputs.first().is_some_and(|&c| c > 0);
                core.key_bus = layout.key_bus;
                core.key_live = false;
                self.key_input.store(layout.key_bus.is_some(), Ordering::Relaxed);
                core.max_block = core.block;
                self.event_input.store(layout.event_input, Ordering::Relaxed);
                // VST3: getLatencySamples returns the new latency after setActive(true).
                let latency = core.inst.latency() as usize;
                self.latency.store(latency, Ordering::Release);
                log::info!("{}", transit_dsp::prepared_line(self.info.id, core.block, core.sample_rate, latency));
                self.tail.store(core.inst.tail() as usize, Ordering::Relaxed);
                self.map.publish(&core.inst.midi_mapping());
                self.activation.fetch_add(1, Ordering::Release);
                self.event_outputs.store(layout.event_outputs, Ordering::Relaxed);
                self.next_generation(true);
                self.refused.store(false, Ordering::Release);
                true
            }
            Err(e) => {
                match e {
                    // #298: a layout past the host's limits, or buffers it could not allocate.
                    Vst3Error::Refused(why) => log::warn!("{}: {why}; the plug-in was not activated", self.info.name),
                    e => log::warn!("{}: {e}", self.info.id),
                }
                self.latency.store(0, Ordering::Release);
                self.activation.fetch_add(1, Ordering::Release);
                self.next_generation(false);
                self.refused.store(true, Ordering::Release);
                false
            }
        }
    }

    /// Main-thread service of this instance's `restartComponent` flags (see the module docs).
    pub(crate) fn service(&self, out: &mut Serviced) {
        if std::thread::current().id() != self.main {
            out.other_thread += 1;
            return;
        }
        // ADR 0018 E.3: an offline instance is serviced only by its render's offline service.
        if self.offline.load(Ordering::Acquire) {
            out.offline += 1;
            return;
        }
        let _t = trace::scope(Thread::Service);
        // Issue #205: never inside a host call into plug-in code on this thread (a preset load
        // that pumps the message loop): the requests stay recorded for the next call.
        if transit_dsp::host_call::active() {
            transit_dsp::host_call::defer();
            out.deferred += 1;
            return;
        }
        let h = &self.host;
        h.restart_requested.store(false, Ordering::Relaxed);
        if h.titles_changed.swap(false, Ordering::Relaxed) {
            self.curves.invalidate();
        }
        if h.reload_requested.swap(false, Ordering::Relaxed) {
            log::warn!(
                "{}: the plug-in asked to be reloaded (kReloadComponent); not supported, remove and re-add it (or reopen the session)",
                self.info.id
            );
            out.unsupported += 1;
        }
        let other = h.other_flags.swap(0, Ordering::Relaxed);
        if other != 0 {
            log::debug!("{}: restartComponent flags {other:#x} need nothing from this host", self.info.id);
        }
        if h.midi_cc_changed.load(Ordering::Acquire)
            && let Some(core) = try_lock(&self.core)
        {
            h.midi_cc_changed.store(false, Ordering::Relaxed);
            let map = core.inst.midi_mapping();
            drop(core);
            self.map.publish(&map);
            out.midi_maps += 1;
        }
        // The controller learns the host's values first, so a re-read cannot mistake what it has
        // not seen yet for a change of the plug-in's (review N1).
        let synced = self.sync_controller();
        if synced && self.rescan_values() {
            out.value_rescans += 1;
        }
        // ADR 0068 decision 4.2: a changed routed set takes the path of a `kIoChanged`. An instance
        // never prepared has nothing to re-prepare: its first `prepare` takes the set.
        let routing = self.outputs_changed.load(Ordering::Acquire);
        if h.latency_changed.load(Ordering::Acquire) || h.io_changed.load(Ordering::Acquire) || routing {
            match try_lock(&self.core).map(|mut core| if core.block == 0 { None } else { Some(self.activate(&mut core)) }) {
                Some(Some(true)) => {
                    out.restarted += 1;
                    if routing {
                        out.outputs_updated += 1;
                        log::info!("{}: outputs updated", self.info.name);
                    }
                }
                Some(Some(false)) => out.failed += 1,
                Some(None) => {}
                None => out.restarts_waiting += 1,
            }
        }
        if let Some(oversize) = self.oversize.due() {
            log::warn!("{}: {oversize} process calls carried more frames than the plug-in was set up for; each was split", self.info.id);
        }
        let rescanning = lock(&self.values).active || !synced;
        if h.midi_cc_changed.load(Ordering::Relaxed)
            || h.values_changed.load(Ordering::Relaxed)
            || h.latency_changed.load(Ordering::Relaxed)
            || h.io_changed.load(Ordering::Relaxed)
            || self.outputs_changed.load(Ordering::Relaxed)
            || rescanning
        {
            out.pending += 1;
        }
    }

    /// `kParamValuesChanged`. True when a re-read finished in this call; a busy instance is
    /// retried by the next call.
    fn rescan_values(&self) -> bool {
        let mut st = lock(&self.values);
        if !st.active {
            if !self.host.values_changed.swap(false, Ordering::Acquire) {
                return false;
            }
            st.active = true;
            st.next = 0;
        }
        let Some(core) = try_lock(&self.core) else { return false };
        let start = st.next.min(self.ids.len());
        let end = (start + VALUES_CHUNK).min(self.ids.len());
        let read: Vec<(usize, f64)> = (start..end).filter_map(|i| core.inst.normalized_value(*self.ids.get(i)?).map(|v| (i, v))).collect();
        drop(core);
        // Only what differs from the host's view is news to it (review R3).
        let mut changed = Vec::new();
        for (i, v) in read {
            if self.to_controller.get(i).is_some_and(|f| f.load(Ordering::Acquire)) {
                continue; // the host's newer value is on its way to the controller: it stands
            }
            if let (Some(view), Some(&id)) = (self.view.get(i), self.ids.get(i))
                && differs(f64::from_bits(view.load(Ordering::Relaxed)), v)
            {
                view.store(v.to_bits(), Ordering::Relaxed);
                changed.push((id, v));
            }
        }
        if !changed.is_empty() {
            // The values go where GUI edits go (the editor handle reports them to the session).
            let mut edits = lock(&self.host.edits);
            for (id, v) in changed {
                if let Some(e) = edits.iter_mut().find(|(i, _)| *i == id) {
                    e.1 = v;
                } else if edits.len() < edits.capacity() {
                    edits.push((id, v));
                }
            }
        }
        st.next = end;
        if end < self.ids.len() {
            return false;
        }
        st.active = false;
        true
    }

    /// Hands up to `SYNC_CHUNK` host values the controller has not seen to it
    /// (`setParamNormalized`, main thread). True when none is left.
    fn sync_controller(&self) -> bool {
        let mut sent = 0;
        for (i, flag) in self.to_controller.iter().enumerate() {
            if !flag.load(Ordering::Acquire) {
                continue;
            }
            if sent == SYNC_CHUNK {
                return false;
            }
            flag.store(false, Ordering::Relaxed);
            if let (Some(&id), Some(view)) = (self.ids.get(i), self.view.get(i)) {
                self.link.sync_param(id, f64::from_bits(view.load(Ordering::Acquire)));
                sent += 1;
            }
        }
        true
    }

    /// The plug-in reported normalized `n` for parameter `i` (an edit in its editor, or a value a
    /// re-read found changed), handed to the session as `plain` (#651). Main thread only: the
    /// table has one writer.
    pub(crate) fn note_report(&self, i: usize, plain: f32, n: f64) {
        if std::thread::current().id() == self.main {
            self.reported.record(i, plain, n);
        }
    }

    /// The controller's values become the host's view (after a load the host made itself).
    fn remember_values(&self, inst: &Instance) {
        let mut st = lock(&self.values);
        for (view, &id) in self.view.iter().zip(&self.ids) {
            if let Some(v) = inst.normalized_value(id) {
                view.store(v.to_bits(), Ordering::Relaxed);
            }
        }
        st.active = false;
    }
}

/// A hosted VST3 plugin. Parameter ids are VST3 `ParamID`s as decimal strings ("0", "17", …);
/// values are plain (display) values with their names and ranges in `info().params`.
pub struct Vst3Plugin {
    shared: Arc<Shared>,
    info: &'static PluginInfo,
    /// Built at creation; automation lookup never scans or allocates.
    param_index: HashMap<&'static str, usize>,
    /// VST3 id of each `info.params` entry (same order).
    ids: Vec<u32>,
    maps: Vec<Mapping>,
    values: Vec<f32>,
    /// Which values the host set since creation or the last state load (same order as `ids`):
    /// only these are re-sent on activation; values read from the plugin never are. `unsynced`
    /// cannot tell, since the state reader clears it once the controller has a value.
    host_set: Vec<bool>,
    /// The controller's curves of the `Mapping::Plain` parameters, shared with the editor handle,
    /// which re-samples them on the UI thread when the plugin asks for a restart.
    curves: Arc<ParamCurves>,
    /// The curves' generation the queued values were converted with.
    curves_seen: u64,
    /// Normalized values waiting for the next block (latest per parameter; never drops).
    pending: PendingParams,
    /// Which host-set values are the session's echo of a value the plug-in reported (#651).
    echoes: Echoes,
    /// One block's share of `pending`, handed to the processor (capacity `PARAM_QUEUE_CAP`).
    batch: Vec<(u32, f64)>,
    /// Host-set plain values the controller has not seen yet (same order as `ids`; the bits
    /// of an `f64`, or [`SYNCED`]). `set_param` may run on the audio thread, so it never calls the
    /// controller; the state reader, which already does, hands them over first.
    unsynced: Arc<[AtomicU64]>,
    /// Every admitted event under ADR 0059: the ownership ledger, the ordinary allowance and the
    /// safety slots, kept through skipped calls and separated onto frames by 3b's rule.
    delivery: Delivery,
    /// One `process` call's note events, translated from `delivery` (capacity [`NATIVE_EVENTS`]).
    notes: Vec<NoteEvent>,
    /// The parameter each MIDI controller drives on each channel (a copy of [`Shared::map`], see
    /// `Instance::midi_mapping`), and a second table to copy into.
    midi_map: Box<[Option<u32>]>,
    map_scratch: Box<[Option<u32>]>,
    /// The [`MidiMap`] generation `midi_map` holds.
    map_seen: u64,
    /// The [`Shared::activation`] whose values were last re-sent.
    activation_seen: u64,
    /// Parameter points at an offset ([`Plugin::set_param_at`]) for the next block (class 0).
    timed: Vec<ParamPoint>,
    /// One `process` call's points, merged (capacity [`PARAM_POINTS`]).
    points: Vec<ParamPoint>,
    /// The order points were set in this block (ties at one offset keep it).
    seq: u32,
    /// Parameter points that missed their offset: a block's slab ran out or the timed points were
    /// full. Either way the parameter's last value is kept, but at the offset of its latest kept
    /// point (or the block start), so it applies earlier than asked.
    points_dropped: u64,
    /// Calls the plug-in's `process` reported as failed (ADR 0059, Decision 2), and failed stage
    /// resets (ADR 0064, decision 6).
    process_errors: u64,
    /// The last block's note output and call report (ADR 0064, decision 3).
    note_out: transit_dsp::hosted_out::HostedOutBuffer,
    /// The stage reset's `setProcessing` cycle waits for the next actual call (decision 6).
    cycle_pending: bool,
    /// The block size `prepare` asked for (the native calls a skipped block was due).
    block: usize,
    /// Native events translation could not place (an invariant: always zero).
    untranslated: u64,
    channels: usize,
    /// Every audio input of the next block is silent (VST3 silence flags).
    silent: bool,
    /// Silence with fades for blocks the plug-in is not called for.
    gate: Gate,
    /// The same fades for each taken output (ADR 0068), by output bus index (0, the main bus,
    /// unused); sized for the buses of the last `prepare` (`outputs.rs`).
    tap_gates: Vec<Gate>,
    position: i64,
    transport: Option<Transport>,
}

impl Vst3Plugin {
    pub(crate) fn new(inst: Instance, info: &'static PluginInfo) -> Vst3Plugin {
        trace::mark_main();
        if trace::on() {
            log::debug!(target: trace::TARGET, "vst3 inst={} created: {} ({})", inst.host_ref().trace_id, info.name, info.id);
        }
        let ids: Vec<u32> = info.params.iter().map(|p| p.id.parse::<u32>().unwrap_or(u32::MAX)).collect();
        // Any stepped parameter (stepCount > 0) converts exactly, however many steps it has; the
        // registry's MAX_CHOICES only decides whether the UI gets a choice list.
        let steps: std::collections::HashMap<u32, i32> =
            inst.params().into_iter().filter(|r| r.step_count > 0).map(|r| (r.id, r.step_count)).collect();
        let maps: Vec<Mapping> = info
            .params
            .iter()
            .zip(&ids)
            .map(|(p, &id)| {
                if let Some(&n) = steps.get(&id) {
                    return Mapping::Stepped(f64::from(n));
                }
                match (inst.to_plain(id, 0.0), inst.to_plain(id, 1.0)) {
                    (Some(lo), Some(hi))
                        if (lo as f32 - p.min).abs() <= 1e-6 * p.min.abs().max(1.0) && (hi as f32 - p.max).abs() <= 1e-6 * p.max.abs().max(1.0) =>
                    {
                        Mapping::Plain
                    }
                    _ => Mapping::Linear,
                }
            })
            .collect();
        // Creation runs on the UI (control) thread. No curve is sampled here (a plug-in may have
        // thousands of parameters): the editor handle's idle samples them lazily and on demand.
        let plain: Vec<bool> = maps.iter().map(|m| *m == Mapping::Plain).collect();
        let curves = Arc::new(ParamCurves::new(&ids, &plain));
        let view: Box<[AtomicU64]> = ids.iter().map(|&id| AtomicU64::new(inst.normalized_value(id).unwrap_or(f64::NAN).to_bits())).collect();
        let host = inst.host_ref();
        let link = inst.state_link();
        let key_input = inst.declares_key_input();
        let shared = Arc::new(Shared {
            core: Mutex::new(Core {
                inst,
                inputs: BusBuffers::empty(),
                outputs: BusBuffers::empty(),
                has_input: false,
                has_output: false,
                key_bus: None,
                key_live: false,
                active_outputs: 0,
                max_block: 0,
                block: 0,
                sample_rate: 48_000.0,
                mono: false,
            }),
            latency: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            event_input: AtomicBool::new(false),
            key_input: AtomicBool::new(key_input),
            refused: Arc::new(AtomicBool::new(false)),
            activation: AtomicU64::new(0),
            routed: AtomicU64::new(0),
            outputs_changed: AtomicBool::new(false),
            outputs: Arc::default(),
            loads: Loads::default(),
            generation: AtomicU64::new(0),
            alive: AtomicBool::new(false),
            event_outputs: AtomicU32::new(0),
            map: MidiMap::new(),
            main: std::thread::current().id(),
            offline: AtomicBool::new(false),
            host,
            curves: Arc::clone(&curves),
            info,
            ids: ids.clone(),
            values: Mutex::new(Values { next: 0, active: false }),
            view,
            to_controller: ids.iter().map(|_| AtomicBool::new(false)).collect::<Vec<_>>().into(),
            link,
            oversize: transit_host_common::oversize::Oversize::default(),
            reported: Reported::new(ids.len()),
        });
        live::register(&shared);
        let mut p = Vst3Plugin {
            info,
            param_index: info.params.iter().enumerate().rev().map(|(i, p)| (p.id, i)).collect(),
            values: Vec::with_capacity(ids.len()),
            host_set: vec![false; ids.len()],
            curves_seen: curves.generation(),
            curves,
            pending: PendingParams::new(ids.len()),
            echoes: Echoes::new(ids.len()),
            batch: Vec::with_capacity(PARAM_QUEUE_CAP),
            unsynced: ids.iter().map(|_| AtomicU64::new(SYNCED)).collect(),
            delivery: Delivery::new(true),
            notes: Vec::with_capacity(NATIVE_EVENTS),
            midi_map: vec![None; MAP_ENTRIES].into_boxed_slice(),
            map_scratch: vec![None; MAP_ENTRIES].into_boxed_slice(),
            map_seen: u64::MAX,
            activation_seen: 0,
            timed: Vec::with_capacity(TIMED_CAP),
            points: Vec::with_capacity(PARAM_POINTS),
            seq: 0,
            points_dropped: 0,
            process_errors: 0,
            note_out: transit_dsp::hosted_out::HostedOutBuffer::empty(),
            cycle_pending: false,
            block: 0,
            untranslated: 0,
            channels: 2,
            silent: false,
            gate: Gate::new(),
            tap_gates: Vec::new(),
            position: 0,
            transport: None,
            ids,
            maps,
            shared,
        };
        #[cfg(test)]
        CONSTRUCTED.set([
            p.delivery.capacity(),
            p.notes.capacity(),
            p.timed.capacity(),
            p.points.capacity(),
            p.batch.capacity(),
            p.delivery.value_storage(),
        ]);
        let shared = Arc::clone(&p.shared);
        let core = lock(&shared.core);
        let mut values = Vec::with_capacity(p.ids.len());
        for i in 0..p.ids.len() {
            let (Some(pi), Some(&id)) = (p.info.params.get(i), p.ids.get(i)) else {
                values.push(0.0);
                continue;
            };
            let n = core.inst.normalized_value(id);
            match n.and_then(|n| p.plain_via_controller(&core.inst, i, n)) {
                Some(v) => {
                    let v = pi.clamp(v);
                    // #651: the plug-in's own value, held like an echo (see `Echoes::hold`).
                    p.echoes.hold(i, v, n.unwrap_or_default());
                    values.push(v);
                }
                None => values.push(pi.default),
            }
        }
        drop(core);
        p.values = values;
        p
    }

    /// Normalized → plain through the controller (UI thread only: creation and state loads; the
    /// audio thread never converts this way, it only needs plain → normalized),
    /// so a value read from the plug-in is exact before its curve is sampled.
    fn plain_via_controller(&self, inst: &Instance, i: usize, n: f64) -> Option<f32> {
        let pi = self.info.params.get(i)?;
        let v = match self.maps.get(i)? {
            Mapping::Stepped(steps) => (n * steps).round(),
            Mapping::Plain => inst.to_plain(*self.ids.get(i)?, n).unwrap_or(f64::from(pi.min) + n * f64::from(pi.max - pi.min)),
            Mapping::Linear => f64::from(pi.min) + n * f64::from(pi.max - pi.min),
        };
        v.is_finite().then_some(v as f32)
    }

    /// How many plain-mapped parameters have their curve sampled so far (see [`ParamCurves`]).
    pub fn curves_sampled(&self) -> usize {
        self.curves.curves_sampled()
    }

    /// How many plain-mapped parameters there are to sample.
    pub fn curves_total(&self) -> usize {
        self.curves.curves_total()
    }

    /// Samples every unsampled or invalidated curve now, on the calling thread (no budget).
    ///
    /// For renders that never run an editor handle's `idle` (bounces, freezes, CLI renders): without
    /// it plain-mapped parameters convert linearly until `idle` gets to them. Calls the edit
    /// controller (257 times per plain-mapped parameter), so it must run on the thread that may
    /// use the controller (the UI/main thread, or the thread creating the instance), never on a
    /// thread that is rendering this instance. Not real-time. Hosts that render offline get it for
    /// free on every instance created inside an [`crate::offline_scope`].
    pub fn sample_all_curves_now(&self) {
        let core = lock(&self.shared.core);
        self.curves.step(usize::MAX, Duration::MAX, |id, n| core.inst.to_plain(id, n));
    }

    /// Plain → normalized without calling the controller (safe on the audio thread).
    fn normalized_from_plain(&self, i: usize, v: f32) -> Option<f64> {
        let pi = self.info.params.get(i)?;
        let span = f64::from(pi.max - pi.min);
        let linear = if span > 0.0 { (f64::from(v) - f64::from(pi.min)) / span } else { 0.0 };
        let n = match self.maps.get(i)? {
            Mapping::Stepped(steps) if *steps > 0.0 => f64::from(v) / steps,
            Mapping::Stepped(_) => 0.0,
            Mapping::Plain => self.curves.to_normalized(i, f64::from(v)).unwrap_or(linear),
            Mapping::Linear => linear,
        };
        n.is_finite().then(|| n.clamp(0.0, 1.0))
    }

    fn converter(&self, link: Arc<crate::ffi::EditorLink>) -> Converter {
        Converter { link, info: self.info, param_index: self.param_index.clone(), ids: self.ids.clone(), maps: self.maps.clone() }
    }

    /// Converts the host-set plain value of parameter `i` and queues it for the next block (and
    /// for the controller before the next state save).
    fn queue(&mut self, i: usize) {
        if let Some(n) = self.host_value(i) {
            self.pending.set(i, n);
        }
    }

    /// The host-set plain value of parameter `i`, normalized, noted for the controller (and the
    /// next state save).
    fn host_value(&mut self, i: usize) -> Option<f64> {
        let &v = self.values.get(i)?;
        // #651: the session's echo of a value the plug-in reported goes back as exactly the value
        // it reported (a re-normalized one differs by rounding, and the plug-in calls its preset
        // modified), and is nothing new for the controller, which reported it: the host's view
        // takes it, and nothing waits for the controller or the next state save.
        if let Some(n) = self.echoes.normalized(i, v) {
            trace::record(self.shared.host.trace_id, Call::Echo, self.ids.get(i).copied().unwrap_or(0), n, u64::from(v.to_bits()));
            if let Some(view) = self.shared.view.get(i) {
                view.store(n.to_bits(), Ordering::Release);
            }
            if let Some(f) = self.shared.to_controller.get(i) {
                f.store(false, Ordering::Release);
            }
            if let Some(u) = self.unsynced.get(i) {
                u.store(SYNCED, Ordering::Relaxed);
            }
            return Some(n);
        }
        let n = self.normalized_from_plain(i, v)?;
        trace::record(self.shared.host.trace_id, Call::HostValue, self.ids.get(i).copied().unwrap_or(0), n, u64::from(v.to_bits()));
        // A value re-sent unchanged (after a reactivation or a curve re-sample) is nothing new
        // for the controller.
        if let Some(view) = self.shared.view.get(i)
            && view.swap(n.to_bits(), Ordering::AcqRel) != n.to_bits()
            && let Some(f) = self.shared.to_controller.get(i)
        {
            f.store(true, Ordering::Release);
        }
        if let Some(u) = self.unsynced.get(i) {
            u.store(f64::from(v).to_bits(), Ordering::Relaxed);
        }
        Some(n)
    }

    /// #651: the session sent the echo the host already holds again (a parameter map that grew
    /// re-sends every stored value). The processor has the plug-in's value, or has it queued, and
    /// the controller reported it: nothing is sent.
    fn echo_repeat(&self, i: usize, v: f32) {
        trace::record(self.shared.host.trace_id, Call::EchoRepeat, self.ids.get(i).copied().unwrap_or(0), 0.0, u64::from(v.to_bits()));
    }

    /// Queues every value the host set again (after a (re)activation or a curve re-sample).
    fn resend_host_set(&mut self) {
        for i in 0..self.ids.len() {
            if self.host_set.get(i).copied().unwrap_or(false) {
                self.resend(i);
            }
        }
    }

    /// Queues the value the host set for parameter `i` again, unless the plug-in reported a newer
    /// one the session has not echoed yet (#651): a restart the plug-in asks for with a preset it
    /// loads is serviced before the echo can arrive, and the host's stale copy would take the
    /// preset back. The echo brings the plug-in's value.
    fn resend(&mut self, i: usize) {
        let id = self.ids.get(i).copied().unwrap_or(0);
        if self.echoes.stale(&self.shared.reported, i) {
            trace::record(self.shared.host.trace_id, Call::ResendSkipped, id, 0.0, 1);
            return;
        }
        trace::record(self.shared.host.trace_id, Call::Resend, id, 0.0, 0);
        self.queue(i);
    }

    /// The editor's size in pixels without opening it (creates and releases a view). For
    /// diagnostics and tests; real plugins expect this on the main thread.
    pub fn editor_size(&self) -> Result<(u32, u32), String> {
        let link = lock(&self.shared.core).inst.editor();
        link.ok_or_else(|| "this plugin has no edit controller".to_string())?.probe()
    }

    /// Re-reads every parameter value from the controller (after a state load) and drops
    /// changes still queued from before it.
    fn refresh_values(&mut self, inst: &Instance) {
        self.echoes.forget(&self.shared.reported);
        for i in 0..self.ids.len() {
            let (Some(pi), Some(&id)) = (self.info.params.get(i), self.ids.get(i)) else { continue };
            let Some(n) = inst.normalized_value(id) else { continue };
            if let Some(v) = self.plain_via_controller(inst, i, n)
                && let Some(slot) = self.values.get_mut(i)
            {
                *slot = pi.clamp(v);
                // #651: the plug-in's own value, held like an echo (see `Echoes::hold`).
                self.echoes.hold(i, *slot, n);
            }
        }
        self.pending.clear();
        self.timed.clear();
        for u in self.unsynced.iter() {
            u.store(SYNCED, Ordering::Relaxed);
        }
        self.host_set.fill(false);
    }

    /// Takes a newer MIDI table from the main thread, if one is published (no allocation).
    fn refresh_midi_map(&mut self) {
        if self.shared.map.generation() != self.map_seen
            && let Some(generation) = self.shared.map.read(&mut self.map_scratch)
        {
            std::mem::swap(&mut self.midi_map, &mut self.map_scratch);
            self.map_seen = generation;
        }
    }

    /// Parameter points that missed their offset so far (see `points_dropped`).
    pub fn param_points_dropped(&self) -> u64 {
        self.points_dropped
    }
}

impl Vst3Plugin {
    /// `process`, with the sidechain key when there is one, writing the taken outputs `taps` in the
    /// same call (ADR 0068 decision 2.3, `outputs.rs`): every path that skips the block silences or
    /// fades them as it does the main output.
    fn process_keyed(&mut self, io: &mut [Vec<f32>], key: Option<&[Vec<f32>]>, taps: &mut [transit_dsp::OutputTap], frames: usize) {
        let _t = trace::scope(Thread::Audio);
        // The main thread reactivated it (`kLatencyChanged`, `kIoChanged`): send the values the
        // host set again, as after `prepare`.
        let activation = self.shared.activation.load(Ordering::Acquire);
        if activation != self.activation_seen {
            self.activation_seen = activation;
            self.resend_host_set();
        }
        // The UI thread re-sampled the curves: the host's plain values may now map elsewhere.
        let generation = self.curves.generation();
        if generation != self.curves_seen {
            self.curves_seen = generation;
            self.resend_host_set();
        }
        let ch = self.channels.min(io.len());
        let frames = io.iter().take(ch).map(Vec::len).fold(frames, usize::min);
        self.note_out.begin_block();
        if frames == 0 || ch == 0 {
            self.pending.fold_timed(&self.ids, &mut self.timed);
            // A skipped call keeps its events at offset 0 in arrival order (ADR 0059, 3a).
            self.delivery.carry();
            transit_dsp::silence_taps(taps, frames);
            return;
        }
        // A second handle (no allocation), so the core's guard does not hold `self` borrowed.
        let shared = Arc::clone(&self.shared);
        // Held by the main thread only while it services the instance: a silent block.
        let Some(mut guard) = try_lock(&shared.core) else {
            self.pending.fold_timed(&self.ids, &mut self.timed);
            self.delivery.carry();
            self.note_out.skipped(transit_dsp::hosted_out::calls_due(frames, self.block));
            self.gate.skip(io, ch, frames);
            self.skip_taps(taps, frames);
            return;
        };
        drop_before_load(&mut self.pending, &shared.loads, &mut self.timed, &mut self.host_set, &mut self.echoes, &shared.reported);
        let core = &mut *guard;
        if !core.inst.is_active() || core.max_block == 0 {
            self.pending.fold_timed(&self.ids, &mut self.timed);
            self.delivery.carry();
            self.note_out.skipped(transit_dsp::hosted_out::calls_due(frames, self.block));
            if core.block > 0 {
                // Prepared, but its (re)activation failed: silent, not the buffer as it was
                // (review N2).
                drop(guard);
                self.gate.skip(io, ch, frames);
                self.skip_taps(taps, frames);
            } else {
                transit_dsp::silence_taps(taps, frames);
            }
            return;
        }
        core.inputs.set_silent(self.silent);
        if frames > core.max_block {
            // The safeguard: split below; counted here, logged by the main thread's service.
            shared.oversize.count();
        }
        let last = u32::try_from(frames - 1).unwrap_or(u32::MAX);
        self.delivery.prepare(u32::try_from(frames).unwrap_or(u32::MAX));
        for c in &mut self.timed {
            c.time = c.time.min(last);
        }
        let mut start = 0usize;
        while start < frames {
            let n = (frames - start).min(core.max_block);
            let end = u32::try_from(start + n).unwrap_or(u32::MAX);
            // Feed the main input bus (mono sources fill every bus channel).
            if core.has_input {
                for c in 0..core.inputs.channels(0) {
                    let src = io.get(c.min(ch - 1)).and_then(|s| s.get(start..start + n));
                    if let (Some(src), Some(dst)) = (src, core.inputs.channel_mut(0, c).and_then(|d| d.get_mut(..n))) {
                        dst.copy_from_slice(src);
                    }
                }
            }
            if let Some(kb) = core.key_bus {
                match key {
                    Some(key) => {
                        if let Some(dst) = core.inputs.bus_mut(kb) {
                            transit_dsp::map_key_channels(key, dst, start, n);
                        }
                        core.inputs.set_bus_silent(kb, false);
                        core.key_live = true;
                    }
                    None => {
                        if core.key_live {
                            if let Some(dst) = core.inputs.bus_mut(kb) {
                                dst.iter_mut().for_each(|c| c.fill(0.0));
                            }
                            core.key_live = false;
                        }
                        core.inputs.set_bus_silent(kb, true);
                    }
                }
            }
            let offset = u32::try_from(start).unwrap_or(u32::MAX);
            let k = self.delivery.batch(end).len();
            // This call's points: the host values at its start (leaving queues for the timed and
            // controller points; the rest waits), then the timed points and the controllers in it.
            let in_call = |p: &&ParamPoint| p.time >= offset && p.time < end;
            let controllers = self.delivery.items().iter().take(k).filter(|it| !it.is_note()).count();
            let timed = self.timed.iter().filter(in_call).count() + controllers;
            self.batch.clear();
            self.pending.take_into(&self.ids, &mut self.batch, PARAM_QUEUE_CAP.saturating_sub(timed));
            self.points.clear();
            for (seq, &(id, value)) in (0u32..).zip(&self.batch) {
                self.points.push(ParamPoint { time: offset, id, class: 0, seq, value, release: false });
            }
            self.batch.clear();
            let room = self.points.capacity();
            for p in self.timed.iter().filter(in_call) {
                if self.points.len() < room {
                    self.points.push(*p);
                }
            }
            self.notes.clear();
            for i in 0..k {
                if let Some(it) = self.delivery.items().get(i).copied() {
                    self.translate(&it);
                }
            }
            let reset = self.stage_reset(core);
            // Each native call is handed the transport at its own first frame (#820).
            let transport = self.transport.map(|t| t.advanced(start, core.sample_rate));
            let r =
                core.inst.process(n, &mut core.inputs, &mut core.outputs, &mut self.points, &self.notes, offset, self.position, transport.as_ref());
            self.points.clear();
            self.notes.clear();
            let r = self.note_call(core, r, reset, offset, n);
            self.delivery.finish(r.is_ok());
            self.position = self.position.saturating_add(i64::try_from(n).unwrap_or(0));
            if let Ok(dropped) = r {
                self.points_dropped = self.points_dropped.saturating_add(u64::from(dropped));
            }
            match r {
                Ok(_) if core.has_output => {
                    let oc = core.outputs.channels(0);
                    for (c, dst) in io.iter_mut().take(ch).enumerate() {
                        let Some(dst) = dst.get_mut(start..start + n) else { continue };
                        if ch == 1 && oc >= 2 {
                            if let (Some(l), Some(r)) = (core.outputs.channel(0, 0), core.outputs.channel(0, 1)) {
                                for ((d, a), b) in dst.iter_mut().zip(l).zip(r) {
                                    *d = 0.5 * (a + b);
                                }
                            }
                        } else if let Some(src) = core.outputs.channel(0, c.min(oc.saturating_sub(1))).and_then(|s| s.get(..n)) {
                            dst.copy_from_slice(src);
                        }
                    }
                }
                Ok(_) => {}
                Err(_) => {
                    Self::silence_taps_from(taps, start, frames);
                    // A processing error (ADR 0059, Decision 2): counted, this call and the rest
                    // of the block silent, every start it handed owed its release (`finish`); the
                    // mix contains the instrument until Stop.
                    self.process_errors = self.process_errors.saturating_add(1);
                    // The calls after it are not made: counted skipped.
                    self.note_out.skipped(transit_dsp::hosted_out::calls_due(frames - start - n, core.max_block));
                    for dst in io.iter_mut().take(ch) {
                        if let Some(dst) = dst.get_mut(start..frames) {
                            dst.fill(0.0);
                        }
                    }
                    break;
                }
            }
            if r.is_ok() {
                Self::write_taps(core, taps, start, n);
            }
            start += n;
        }
        drop(guard);
        self.delivery.carry();
        self.timed.clear();
        self.seq = 0;
        self.gate.processed(io, ch, frames);
        self.taps_processed(taps, frames);
    }
}

impl Plugin for Vst3Plugin {
    fn info(&self) -> &'static PluginInfo {
        self.info
    }

    fn prepare(&mut self, sample_rate: f32, max_block: usize, channels: usize) {
        let sr = if sample_rate.is_finite() && sample_rate > 0.0 { f64::from(sample_rate) } else { 48_000.0 };
        let mb = max_block.clamp(1, MAX_BLOCK);
        self.channels = channels.clamp(1, MAX_CHANNELS);
        let _t = trace::scope(Thread::Audio);
        let shared = Arc::clone(&self.shared);
        let mut core = lock(&shared.core);
        core.sample_rate = sr;
        core.block = mb;
        self.gate.set_rate(sr);
        core.mono = self.channels == 1;
        self.block = mb;
        shared.activate(&mut core);
        let buses = core.outputs.buses();
        drop(core);
        self.size_tap_gates(buses, sr);
        self.activation_seen = shared.activation.load(Ordering::Acquire);
        // Re-send the values the host set, so a re-activated plugin matches the session. Values only
        // read from the plugin are left alone: some plugins report 0 for everything until they load
        // their own preset (Rhapsody), and sending those readings back set its volume and pan to
        // the minimum, silencing it.
        self.pending.clear();
        for i in resend_indices(&self.host_set, self.ids.len()).collect::<Vec<_>>() {
            self.resend(i);
        }
    }

    /// Stop: everything queued that owns nothing is dropped; every owned release stays and is
    /// delivered at the next actual call, since this reset calls nothing in the processor and so
    /// proves no voice ended (ADR 0059, 3d).
    fn reset(&mut self) {
        self.delivery.reset();
        self.timed.clear();
    }

    /// Runs on the audio thread (automation): converts through the sampled curves, never the
    /// controller, and queues without allocating.
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let _t = trace::scope(Thread::Audio);
        drop_before_load(&mut self.pending, &self.shared.loads, &mut self.timed, &mut self.host_set, &mut self.echoes, &self.shared.reported);
        let Some(i) = self.param_index.get(id).copied() else { return false };
        let Some(pi) = self.info.params.get(i) else { return false };
        let v = pi.clamp(value);
        if let Some(slot) = self.values.get_mut(i) {
            *slot = v;
        }
        if self.echoes.note(&self.shared.reported, i, v) {
            self.echo_repeat(i, v);
            return true;
        }
        if let Some(h) = self.host_set.get_mut(i) {
            *h = true;
        }
        self.queue(i);
        true
    }

    /// Like `set_param`, but the point reaches the plug-in at `offset` within the next block, in
    /// a queue of its own with every other point of that parameter.
    fn set_param_at(&mut self, offset: u32, id: &str, value: f32) -> bool {
        let _t = trace::scope(Thread::Audio);
        drop_before_load(&mut self.pending, &self.shared.loads, &mut self.timed, &mut self.host_set, &mut self.echoes, &self.shared.reported);
        let Some(i) = self.param_index.get(id).copied() else { return false };
        let (Some(pi), Some(&pid)) = (self.info.params.get(i), self.ids.get(i)) else { return false };
        let v = pi.clamp(value);
        if let Some(slot) = self.values.get_mut(i) {
            *slot = v;
        }
        if self.echoes.note(&self.shared.reported, i, v) {
            self.echo_repeat(i, v);
            return true;
        }
        if let Some(h) = self.host_set.get_mut(i) {
            *h = true;
        }
        let Some(n) = self.host_value(i) else { return true };
        if self.timed.len() < self.timed.capacity() {
            self.seq = self.seq.wrapping_add(1);
            self.timed.push(ParamPoint { time: offset, id: pid, class: 0, seq: self.seq, value: n, release: false });
        } else if let Some(last) = self.timed.iter_mut().filter(|p| p.id == pid).max_by_key(|p| (p.time, p.seq)) {
            // Out of timed points this block: the parameter's latest point takes the value (the
            // last point wins, applied at that point's offset: earlier than asked).
            last.value = n;
            self.points_dropped = self.points_dropped.saturating_add(1);
        } else {
            // None of its own to take it: the value still arrives, at the block start.
            self.pending.set(i, n);
            self.points_dropped = self.points_dropped.saturating_add(1);
        }
        true
    }

    fn sample_accurate_params(&self) -> bool {
        true
    }

    /// A skipped block folds its timed points into `pending` (#117) and a block takes at most
    /// `PARAM_QUEUE_CAP` values, so after `process` `pending` holds everything not delivered.
    fn params_pending(&self) -> bool {
        !self.pending.is_empty() || !self.timed.is_empty()
    }

    fn param(&self, id: &str) -> Option<f32> {
        let i = self.param_index.get(id).copied()?;
        self.values.get(i).copied()
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.process_keyed(io, None, &mut [], frames);
    }

    fn process_with_key(&mut self, io: &mut [Vec<f32>], key: &[Vec<f32>], frames: usize) {
        self.process_keyed(io, Some(key), &mut [], frames);
    }

    fn outputs(&self) -> Vec<transit_dsp::OutputDesc> {
        self.shared.outputs.get()
    }

    fn declared_outputs(&self) -> Option<Arc<transit_dsp::DeclaredOutputs>> {
        Some(Arc::clone(&self.shared.outputs))
    }

    fn route_outputs(&mut self, outputs: transit_dsp::OutputSet) {
        self.shared.route(outputs);
    }

    fn process_outputs(&mut self, io: &mut [Vec<f32>], taps: &mut [transit_dsp::OutputTap], frames: usize) {
        self.process_keyed(io, None, taps, frames);
    }

    fn has_key_input(&self) -> bool {
        self.shared.key_input.load(Ordering::Relaxed)
    }

    fn refused_activation(&self) -> bool {
        self.shared.refused.load(Ordering::Acquire)
    }

    fn activation_refusal(&self) -> Option<Arc<AtomicBool>> {
        Some(Arc::clone(&self.shared.refused))
    }

    fn latency(&self) -> usize {
        self.shared.latency.load(Ordering::Acquire)
    }

    fn prepared_max_block(&self) -> Option<usize> {
        (self.block > 0).then_some(self.block)
    }

    fn set_transport(&mut self, transport: &Transport) {
        self.transport = Some(*transport);
    }

    fn tail_samples(&self) -> usize {
        self.shared.tail.load(Ordering::Relaxed)
    }

    fn process_status(&self) -> ProcessStatus {
        status_from_tail(u32::try_from(self.tail_samples()).unwrap_or(u32::MAX))
    }

    fn set_input_silent(&mut self, silent: bool) {
        self.silent = silent;
    }

    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        let message = Message::NoteOn { key: note, velocity, id: transit_dsp::event::NoteId::NONE };
        self.event(u32::try_from(offset).unwrap_or(u32::MAX), &PluginEvent { channel: 0, note_id: PluginEvent::NO_ID, message });
    }

    fn note_off(&mut self, offset: usize, note: u8) {
        let message = Message::NoteOff { key: note, velocity: 0, id: transit_dsp::event::NoteId::NONE };
        self.event(u32::try_from(offset).unwrap_or(u32::MAX), &PluginEvent { channel: 0, note_id: PluginEvent::NO_ID, message });
    }

    /// Any MIDI 1.0 channel message, on the channel in its status byte.
    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        let [status, d1, d2] = msg;
        let (d1, d2) = (d1 & 0x7F, d2 & 0x7F);
        let none = transit_dsp::event::NoteId::NONE;
        let message = match status & 0xF0 {
            0xA0 => Message::PolyPressure { key: d1, value: d2, id: none },
            0xB0 => Message::Control { cc: d1, value: d2 },
            0xD0 => Message::ChannelPressure { value: d1 },
            0xE0 => Message::PitchBend { value: u16::from(d2) << 7 | u16::from(d1) },
            _ => return,
        };
        self.event(u32::try_from(offset).unwrap_or(u32::MAX), &PluginEvent { channel: status & 0x0F, note_id: PluginEvent::NO_ID, message });
    }

    /// Admission under ADR 0059 (`Delivery`): a note-on or a pedal press takes a ledger entry or is
    /// refused at once; an owned release is never refused; a safety controller is accepted as the
    /// releases it implies. Notes and poly pressure later go to the event bus with the entry's
    /// native id (`noteId`); controllers, channel pressure and pitch bend become points on the
    /// parameters the plug-in maps them to on that channel (`IMidiMapping`).
    fn event(&mut self, offset: u32, ev: &PluginEvent) -> bool {
        let notes_in = self.shared.event_input.load(Ordering::Relaxed);
        let skip = match ev.message {
            Message::NoteOn { key, .. } | Message::NoteOff { key, .. } | Message::PolyPressure { key, .. } => key > 127 || !notes_in,
            Message::Control { cc, .. } => cc > 127,
            Message::Control14 { msb, .. } => msb >= 32,
            Message::ChannelPressure { .. } | Message::PitchBend { .. } => false,
            Message::Program { .. } => true,
        };
        skip || self.delivery.admit(offset, ev)
    }

    /// The All MIDI Notes Off action: a note-off for every owned voice and a release for every
    /// owned pedal; starts still queued are cancelled with their releases (ADR 0059, Decision 4).
    fn all_notes_off(&mut self) {
        self.delivery.all_notes_off();
    }

    fn process_errors(&self) -> u64 {
        self.process_errors
    }

    fn note_output(&self) -> Option<transit_dsp::hosted_out::NoteOutputInfo> {
        self.shared.note_output()
    }

    /// Off by default: never enabled, the output list behaves as before HM1, no event output bus
    /// is activated and no event buffer is allocated. On, from the next activation. Turned off
    /// after it was on: from the next activation, the buffer kept, and event output bus 0 not
    /// explicitly deactivated. Control thread, before `prepare`.
    fn collect_note_output(&mut self, on: bool) {
        if on {
            self.note_out.reserve();
        }
        lock(&self.shared.core).inst.collect_notes(on);
    }

    fn take_note_output(&mut self, out: &mut dyn FnMut(transit_dsp::hosted_out::HostedOut) -> bool) -> transit_dsp::hosted_out::CallReport {
        self.note_out.take(out)
    }

    fn lifecycle(&self) -> transit_dsp::hosted_out::Lifecycle {
        self.shared.lifecycle()
    }

    /// The stage reset (ADR 0064, decision 6): today's `reset` of the queues, then the
    /// `setProcessing` cycle at the next actual call, before its `process`: `false` then `true`,
    /// the `false` left out when the processor is not in the processing state.
    fn restart_processing(&mut self) {
        self.reset();
        self.cycle_pending = true;
    }

    fn load_state(&mut self, data: &[u8]) -> bool {
        let _t = trace::scope(Thread::Audio);
        let shared = Arc::clone(&self.shared);
        let core = lock(&shared.core);
        let ok = core.inst.load_state(data);
        // A state load reached the processor: a new lifecycle generation (ADR 0064, decision 6).
        shared.next_generation(shared.alive.load(Ordering::Relaxed));
        if ok {
            self.refresh_values(&core.inst);
        }
        // This thread owns the instance: a plug-in that remapped its controllers while loading
        // (`kMidiCCAssignmentChanged`) gets its table re-read before the next controller, and the
        // values just loaded are the known ones (the host's own change, not edits to report).
        if shared.host.midi_cc_changed.swap(false, Ordering::Acquire) {
            shared.map.publish(&core.inst.midi_mapping());
        }
        shared.host.values_changed.store(false, Ordering::Relaxed);
        shared.remember_values(&core.inst);
        ok
    }

    fn open_editor(&mut self) -> Result<(), String> {
        let link = lock(&self.shared.core).inst.state_link();
        link.open(self.info.name)
    }

    fn close_editor(&mut self) {
        let link = lock(&self.shared.core).inst.editor();
        if let Some(e) = link {
            e.close();
        }
    }

    fn editor(&mut self) -> Option<Box<dyn PluginEditor>> {
        let (link, host) = {
            let core = lock(&self.shared.core);
            (core.inst.editor()?, core.inst.host_ref())
        };
        Some(Box::new(Vst3Editor { conv: self.converter(link), host, curves: Arc::clone(&self.curves), shared: Arc::downgrade(&self.shared) }))
    }

    fn state_reader(&mut self) -> Option<Box<dyn transit_dsp::PluginStateReader>> {
        let link = lock(&self.shared.core).inst.state_link();
        let conv = self.converter(link);
        Some(Box::new(Vst3State { conv, unsynced: Arc::clone(&self.unsynced), shared: Arc::downgrade(&self.shared) }))
    }

    fn offline_service(&mut self) -> Option<Box<dyn transit_dsp::OfflineService>> {
        offline::adopt(&self.shared)
    }

    fn main_thread_requests_pending(&self) -> bool {
        offline::pending(&self.shared)
    }
}

/// The state handle (`Plugin::state_reader`): reads for saves and, on the instance's main thread,
/// loads into the live instance (a user preset, issue #68).
struct Vst3State {
    conv: Converter,
    unsynced: Arc<[AtomicU64]>,
    shared: Weak<Shared>,
}

/// Plain ↔ normalized through the edit controller: UI thread only (the editor handle and the
/// state reader).
#[derive(Clone)]
struct Converter {
    param_index: HashMap<&'static str, usize>,
    link: Arc<EditorLink>,
    info: &'static PluginInfo,
    ids: Vec<u32>,
    maps: Vec<Mapping>,
}

impl Converter {
    fn plain(&self, i: usize, n: f64) -> Option<f32> {
        let pi = self.info.params.get(i)?;
        let id = *self.ids.get(i)?;
        let v = match self.maps.get(i)? {
            Mapping::Stepped(steps) => (n * steps).round(),
            Mapping::Plain => self.link.to_plain(id, n)?,
            Mapping::Linear => f64::from(pi.min) + n * f64::from(pi.max - pi.min),
        };
        v.is_finite().then(|| pi.clamp(v as f32))
    }

    fn normalized(&self, i: usize, v: f32) -> Option<f64> {
        let pi = self.info.params.get(i)?;
        let id = *self.ids.get(i)?;
        let span = f64::from(pi.max - pi.min);
        let linear = if span > 0.0 { (f64::from(v) - f64::from(pi.min)) / span } else { 0.0 };
        let n = match self.maps.get(i)? {
            Mapping::Stepped(steps) if *steps > 0.0 => f64::from(v) / steps,
            Mapping::Stepped(_) => 0.0,
            Mapping::Plain => self.link.to_normalized(id, f64::from(v)).unwrap_or(linear),
            Mapping::Linear => linear,
        };
        n.is_finite().then(|| n.clamp(0.0, 1.0))
    }
}

/// A VST3 plugin's editor (`IPlugView` in a host window), driven from the main thread.
struct Vst3Editor {
    conv: Converter,
    host: ComWrapper<HostContext>,
    /// The instance's sampled curves, sampled lazily here (UI thread) and re-sampled on a title
    /// restart.
    curves: Arc<ParamCurves>,
    /// The instance's `restartComponent` requests, serviced on each `idle`.
    shared: Weak<Shared>,
}

#[cfg(test)]
std::thread_local! {
    /// Test seam (ADR 0059 storage accounting): the capacities the last `Vst3Plugin::new` on this
    /// thread allocated: delivery items, translated notes, timed points, merged points, host-value
    /// batch, and the bytes of the delivery's pedal-value validation.
    pub(crate) static CONSTRUCTED: std::cell::Cell<[usize; 6]> = const { std::cell::Cell::new([0; 6]) };
}

#[cfg(test)]
#[path = "plugin_tests.rs"]
mod tests;
