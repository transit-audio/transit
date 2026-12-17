//! `ClapPlugin`: a loaded CLAP instance behind the safe `transit_dsp::Plugin` trait.
//!
//! # Requests a plug-in makes of the host (audit F08, ADR 0012 G7)
//!
//! CLAP lets a plug-in ask the host for work from any thread (`clap_host` in `host.h`). Each
//! request is serviced on the thread CLAP requires:
//!
//! - `request_process` ("the host will then activate and start processing the plugin", useful to
//!   wake it from sleep) and `clap_host_params.request_flush` ("the host will then schedule a call
//!   to either `process` or `flush`"): the audio side answers. [`ClapPlugin::process_status`]
//!   reports `Continue` while such a request is pending, so the mixer runs the next block even
//!   with silent input, no editor and a plug-in that said `CLAP_PROCESS_SLEEP`; that block clears
//!   the request. No `flush` call is needed: a plug-in in the engine is active, so a block is the
//!   answer CLAP allows.
//! - `request_restart` ("deactivate and then reactivate the plugin"): `deactivate` and `activate`
//!   are main-thread calls and `stop_processing` an audio-thread call, while the instance is owned
//!   by the audio thread. [`Shared::service`] (main thread) asks the audio side to park the
//!   instance; the next block calls `stop_processing` on the audio thread and stops calling the
//!   plug-in; the service then deactivates, re-reads the audio ports, activates at the same rate
//!   and block size, reads the latency (where `clap_host_latency.changed` is legal: during
//!   `activate`) and releases it. The instance and its state stay as they are; the new latency
//!   reaches delay compensation through [`Plugin::latency`], which the mixer reads every block.
//!   An instance that is not in the processing state (it never processed since its activation) is
//!   restarted at once, under the same lock. If no block parks it within `PARK_DEADLINE` (the
//!   device stopped, the insert is bypassed), the main thread does it all itself while holding
//!   the instance: CLAP `thread-check.h`, "The host may mark any OS thread, including the
//!   main-thread as the audio-thread", provided "only one OS thread is the audio-thread at a time
//!   in a plugin instance", which holding the instance guarantees.
//! - `request_callback`: `on_main_thread`, by the editor's `idle` or, for plug-ins without an
//!   editor, by [`Shared::service`].
//! - `clap_host_params.rescan` (main thread): `CLAP_PARAM_RESCAN_VALUES` re-reads every value on
//!   the main thread and reports those that differ from the host's own view (the last value it
//!   set or was told) as editor edits (the path a GUI edit takes into the session). The parameter list and its info are fixed per plug-in type (`PluginInfo` is
//!   `'static`), so `INFO`, `TEXT` and `ALL` changes are logged as unsupported.
//!
//! While the plug-in is not called for a block it is in the engine for (parked, or the main thread
//! holds it), its slot outputs silence with short fades and keeps its latency ([`Gate`]).
//!
//! Main-thread servicing happens in [`crate::service_requests`] (every instance) and in each
//! editor handle's `idle`, only on the thread that created the instance (CLAP creates plug-ins
//! on the main thread); other threads leave the requests alone.

mod delivery;
mod echoes;
mod editor;
mod live;
mod note_out;
mod offline;
pub(crate) use live::service_requests;
#[cfg(feature = "test-hooks")]
pub(crate) use live::{destroyed_on, on_pass, while_held};
#[cfg(feature = "test-hooks")]
pub(crate) use note_out::queued_edits;
mod parameter_queue;
use echoes::{Echoes, Reported};

use crate::ffi::{EVENT_CAP, Event, GuiLink, HostState, Instance, NATIVE_EVENTS, NotePort, PortBuffers};
use crate::gate::{Gate, MAX_CHANNELS};
use crate::trace::{self, Call, Thread};
use clap_sys::ext::note_ports::{CLAP_NOTE_DIALECT_CLAP, CLAP_NOTE_DIALECT_MIDI};
use clap_sys::ext::params::{CLAP_PARAM_RESCAN_ALL, CLAP_PARAM_RESCAN_INFO, CLAP_PARAM_RESCAN_TEXT, CLAP_PARAM_RESCAN_VALUES};
use clap_sys::process::{CLAP_PROCESS_CONTINUE, CLAP_PROCESS_CONTINUE_IF_NOT_QUIET, CLAP_PROCESS_SLEEP, CLAP_PROCESS_TAIL, clap_process_status};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, TryLockError, Weak};
use std::thread::ThreadId;
use std::time::{Duration, Instant};
use transit_dsp::event::{Message, NoteId, PluginEvent};
use transit_dsp::{Plugin, PluginEditor, PluginInfo, ProcessStatus, Transport};

/// Largest block we activate a plugin for.
const MAX_BLOCK: usize = 1 << 16;
/// How long a restart waits for the audio side to park the instance before the main thread
/// stops processing itself (no audio callbacks are coming).
const PARK_DEADLINE: Duration = Duration::from_millis(250);

/// [`Shared::life`]: the audio side may process.
const RUNNING: u8 = 0;
/// The main thread waits to restart the instance: the next block stops processing and parks.
const PARK: u8 = 1;
/// The audio side stopped processing and does not touch the instance until it is `RUNNING`.
const PARKED: u8 = 2;
/// Parameter values one service call re-reads for `params.rescan`: it holds the instance (the
/// audio side skips a block it would start meanwhile), so the hold stays short.
const RESCAN_CHUNK: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq)]
enum NoteMode {
    None,
    Clap,
    Midi,
}

use crate::Serviced;

/// What the activation decides: the plugin's audio port buffers, sized on the main thread.
struct Core {
    inst: Instance,
    inputs: PortBuffers,
    outputs: PortBuffers,
    in_main: Option<usize>,
    out_main: Option<usize>,
    /// The sidechain input port (a non-main audio input), when the plug-in declares one.
    key_port: Option<usize>,
    /// The output ports other than the main one, in port order (ADR 0068 decision 1.1): read with
    /// the layout, on the main thread, so `Plugin::outputs` answers the layout the plug-in plays.
    extra_outputs: Vec<transit_dsp::OutputDesc>,
    /// The key port holds key samples (not zeros) from the last block.
    key_live: bool,
    /// The block size and rate it is activated for (0 before the first `prepare`).
    max_block: usize,
    sample_rate: f64,
}

impl Core {
    /// Reads the audio ports, sizes their buffers and activates (inactive instance, main thread).
    /// Returns the latency read after a successful activation, `None` when it failed.
    /// A layout the host cannot give in full, or buffers it cannot allocate, are refused before
    /// `activate` (#298): logged with the plug-in's name, the instance stays inactive and its slot
    /// silent, as for a plug-in that refuses to activate.
    fn activate(&mut self, info: &PluginInfo) -> Option<usize> {
        let id = info.id;
        self.inst.deactivate();
        // The old buffers go first: never both sets at once.
        self.inputs = PortBuffers::empty();
        self.outputs = PortBuffers::empty();
        self.in_main = None;
        self.out_main = None;
        self.key_port = None;
        self.key_live = false;
        self.extra_outputs = Vec::new();
        if let Err(why) = self.size_buffers() {
            log::warn!("{}: {why}; the plug-in was not activated", info.name);
            return None;
        }
        match self.inst.activate(self.sample_rate, 1, u32::try_from(self.max_block).unwrap_or(u32::MAX)) {
            Ok(()) => {
                // `clap_host_latency.changed` is only legal during `activate`: reading the latency
                // now covers it.
                self.inst.state().latency_changed.store(false, Ordering::Relaxed);
                let latency = self.inst.latency() as usize;
                log::info!("{}", transit_dsp::prepared_line(id, self.max_block, self.sample_rate, latency));
                Some(latency)
            }
            Err(e) => {
                log::warn!("{id}: {e}");
                None
            }
        }
    }

    /// Reads and validates both directions' ports, then allocates a buffer for every declared
    /// port and channel (#298). Nothing is kept unless all of it succeeds; every list sized by the
    /// plug-in's declared ports is reserved fallibly.
    fn size_buffers(&mut self) -> Result<(), String> {
        use transit_host_common::audio_buffers::{allocation_failure, channel_budget, try_map};
        let ins = self.inst.audio_ports(true)?;
        let outs = self.inst.audio_ports(false)?;
        let list = |dir: &str, n: usize| format!("could not allocate the channel list of its {n} audio {dir} ports");
        let in_channels = try_map(&ins, |p| p.channels).map_err(|_| list("input", ins.len()))?;
        let out_channels = try_map(&outs, |p| p.channels).map_err(|_| list("output", outs.len()))?;
        let in_total = channel_budget("input", &in_channels)?;
        let out_total = channel_budget("output", &out_channels)?;
        let inputs = PortBuffers::try_new(&in_channels, self.max_block).map_err(|_| allocation_failure("input", in_total, self.max_block))?;
        let outputs = PortBuffers::try_new(&out_channels, self.max_block).map_err(|_| allocation_failure("output", out_total, self.max_block))?;
        self.in_main = pick_main(&ins);
        self.out_main = pick_main(&outs);
        self.key_port = pick_key(&ins, self.in_main);
        self.extra_outputs = extra_outputs(&outs, self.out_main);
        self.inputs = inputs;
        self.outputs = outputs;
        Ok(())
    }
}

/// The part of an instance both its owner (the audio thread, once in the engine) and the main
/// thread reach. The audio side only ever `try_lock`s `core` and the main thread only `try_lock`s
/// it while the instance may be processing, so neither waits for the other.
pub(crate) struct Shared {
    core: Mutex<Core>,
    /// `RUNNING`, `PARK` or `PARKED`: the restart handshake. Only the main thread moves it
    /// `RUNNING` → `PARK` and `PARKED` → `RUNNING`; only the audio side moves it `PARK` → `PARKED`.
    life: AtomicU8,
    /// The latency read after the last activation (the mixer reads it every block).
    latency: AtomicUsize,
    /// The plug-in has a sidechain input port (read at each activation).
    key_input: AtomicBool,
    /// The last activation (at a preparation or a restart) was refused ([`Plugin::refused_activation`]).
    refused: Arc<AtomicBool>,
    /// The extra outputs the last successful activation found ([`Plugin::outputs`], and the host
    /// side that shows them through [`Plugin::declared_outputs`]). A refused activation leaves it as
    /// it was, as the VST3 host does: the plug-in's layout did not go away, the instance only failed
    /// to start, and a failed instrument's receivers stay connected and silent (ADR 0068 decision
    /// 3). The next successful activation publishes what it found.
    declared: Arc<transit_dsp::DeclaredOutputs>,
    /// The thread that created the instance: its main thread.
    main: ThreadId,
    /// An offline render processes it (ADR 0018, amendment section E.3): the live servicing
    /// ([`Shared::service`], from the ticks, the live-instance walks and editor idles) leaves it
    /// alone, and only its offline service ([`offline`]) answers its requests. Set once, on the
    /// main thread, never cleared.
    offline: AtomicBool,
    host: Arc<HostState>,
    link: Arc<GuiLink>,
    info: &'static PluginInfo,
    /// CLAP id of each `info.params` entry (same order).
    ids: Vec<u32>,
    /// A `params.rescan` in progress (main thread only).
    rescan: Mutex<Rescan>,
    /// The host's view of each parameter (plain value, `f64` bits; same order as `ids`): what it
    /// last set or was told. A rescan reports the values that differ from it.
    view: Box<[AtomicU64]>,
    /// When the main thread asked the audio side to park (main thread only).
    park_since: Mutex<Option<Instant>>,
    /// Host values not yet processed (review N3): `set_param` numbers each change (`host_gen`,
    /// stored per parameter in `set_at`); a block that hands the plug-in every queued change
    /// records the number it started from (`processed_gen`). A parameter with `set_at` above it
    /// still has the host's value on its way, which a rescan must not report the old value over.
    host_gen: AtomicU64,
    processed_gen: AtomicU64,
    set_at: Box<[AtomicU64]>,
    /// Live state loads (#78), bumped while holding `core`: the audio side drops the values it
    /// queued before one (see [`drop_before_load`]).
    loads: AtomicU64,
    /// The lifecycle and what each activation read (ADR 0064, decisions 3, 4.1 and 6): see
    /// `note_out.rs`.
    life_out: note_out::LifeOut,
    /// What the plug-in reported for each parameter, and the value the session got for it (#651;
    /// written on the main thread, read by the audio side's [`Echoes`]).
    reported: Reported,
    /// Calls handed more frames than the plug-in was prepared for, each split to its maximum (never
    /// expected: the host renders no longer block); reported by the main thread's service.
    oversize: transit_host_common::oversize::Oversize,
}

/// A `params.rescan` of the values being serviced: the next parameter to re-read.
#[derive(Default)]
struct Rescan {
    next: usize,
    active: bool,
}

fn try_lock<T>(m: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match m.try_lock() {
        Ok(g) => Some(g),
        Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// For callers that own the plugin (`&mut ClapPlugin`): nobody else can be holding it then.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    /// Main-thread service of this instance's requests (see the module docs).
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
        // Issue #205: never inside a host call into plug-in code on this thread (a state load
        // that pumps the message loop): `restart`, `callback` and `params_rescan` stay set for
        // the next call.
        if transit_dsp::host_call::active() {
            transit_dsp::host_call::defer();
            out.deferred += 1;
            return;
        }
        if !self.link.available() && self.host.callback.load(Ordering::Relaxed) {
            // No editor handle runs `idle` for this plug-in: run it here for `on_main_thread`.
            // (Its edit queue has no reader without an editor; this drains it too.)
            let _ = self.link.idle_headless();
            out.callbacks += 1;
        }
        if self.rescan() {
            out.rescans += 1;
        }
        if let Some(oversize) = self.oversize.due() {
            log::warn!("{}: {oversize} process calls carried more frames than the plug-in was activated for; each was split", self.info.id);
        }
        if self.host.restart.load(Ordering::Acquire) {
            match self.restart_when_parked() {
                Restart::Done => out.restarted += 1,
                Restart::DoneWithoutAudio => {
                    out.restarted += 1;
                    out.restarted_without_audio += 1;
                }
                Restart::Waiting => out.restarts_waiting += 1,
                Restart::Failed => out.failed += 1,
            }
        }
        let rescanning = lock(&self.rescan).active;
        if self.host.restart.load(Ordering::Relaxed) || self.host.params_rescan.load(Ordering::Relaxed) || rescanning {
            out.pending += 1;
        }
    }

    /// The plug-in reported `value` for parameter `i` (an output parameter event, or a value a
    /// rescan found changed), handed to the session as `session` (#651). Main thread only: the
    /// table has one writer.
    fn note_report(&self, i: usize, session: f32, value: f64) {
        if std::thread::current().id() == self.main {
            self.reported.record(i, session, value);
        }
    }

    /// `params.rescan` (CLAP: a main-thread call). True when a rescan finished in this call. The
    /// values are re-read `RESCAN_CHUNK` at a time, while the instance is free; a busy instance is
    /// retried by the next call.
    fn rescan(&self) -> bool {
        let mut st = lock(&self.rescan);
        if !st.active {
            if !self.host.params_rescan.swap(false, Ordering::Acquire) {
                return false;
            }
            let flags = self.host.params_rescan_flags.swap(0, Ordering::Relaxed);
            if flags & (CLAP_PARAM_RESCAN_INFO | CLAP_PARAM_RESCAN_TEXT | CLAP_PARAM_RESCAN_ALL) != 0 {
                log::info!("{}: the plugin changed its parameter list or info; unsupported, the list read at load stays", self.info.id);
            }
            if flags & (CLAP_PARAM_RESCAN_VALUES | CLAP_PARAM_RESCAN_ALL) == 0 {
                return true;
            }
            *st = Rescan { next: 0, active: true };
        }
        let Some(core) = try_lock(&self.core) else { return false };
        let ids = self.ids.get(st.next..).unwrap_or(&[]);
        let n = ids.len().min(RESCAN_CHUNK);
        let read: Vec<(usize, u32, f64)> =
            ids.iter().take(n).enumerate().filter_map(|(k, &id)| core.inst.param_value(id).map(|v| (st.next + k, id, v))).collect();
        drop(core);
        // Only what differs from the host's view is news to it, and a value the host set that has
        // not reached the plug-in yet stands (review N3).
        let processed = self.processed_gen.load(Ordering::Acquire);
        let mut values = Vec::new();
        for (i, id, v) in read {
            if self.set_at.get(i).is_some_and(|g| g.load(Ordering::Acquire) > processed) {
                continue;
            }
            if let Some(view) = self.view.get(i)
                && differs(f64::from_bits(view.load(Ordering::Relaxed)), v)
            {
                view.store(v.to_bits(), Ordering::Relaxed);
                values.push((id, v));
            }
        }
        // The values go where GUI edits go (the editor handle reports them to the session).
        let mut edits = lock(&self.host.edits);
        for (id, v) in values {
            if let Some(e) = edits.iter_mut().find(|(i, _)| *i == id) {
                e.1 = v;
            } else if edits.len() < edits.capacity() {
                edits.push((id, v));
            }
        }
        st.next += n;
        if st.next < self.ids.len() {
            return false;
        }
        *st = Rescan::default();
        true
    }

    /// `request_restart`: done now, or waiting for the audio side to park the instance.
    fn restart_when_parked(&self) -> Restart {
        match self.life.load(Ordering::Acquire) {
            PARKED => {
                // The audio side stopped processing and no longer touches the instance.
                let Some(mut core) = try_lock(&self.core) else { return Restart::Waiting };
                let ok = self.restart(&mut core);
                drop(core);
                *lock(&self.park_since) = None;
                self.life.store(RUNNING, Ordering::Release);
                if ok { Restart::Done } else { Restart::Failed }
            }
            PARK => {
                let late = lock(&self.park_since).is_none_or(|t| t.elapsed() >= PARK_DEADLINE);
                if !late {
                    return Restart::Waiting;
                }
                // No block came to park it (no callbacks: device stopped, insert bypassed). Holding
                // the instance, this thread is its only audio thread (see the module docs).
                let Some(mut core) = try_lock(&self.core) else { return Restart::Waiting };
                core.inst.stop_processing();
                let ok = self.restart(&mut core);
                drop(core);
                *lock(&self.park_since) = None;
                self.life.store(RUNNING, Ordering::Release);
                log::info!("{}: restarted without an audio callback (none parked it within {PARK_DEADLINE:?})", self.info.id);
                if ok { Restart::DoneWithoutAudio } else { Restart::Failed }
            }
            _ => {
                if let Some(mut core) = try_lock(&self.core)
                    && !core.inst.is_processing()
                {
                    // Not in the processing state: nothing to stop on the audio thread. The lock
                    // keeps the audio side out while it restarts.
                    return if self.restart(&mut core) { Restart::Done } else { Restart::Failed };
                }
                // (The lock, if taken, is released here.)
                *lock(&self.park_since) = Some(Instant::now());
                self.life.store(PARK, Ordering::Release);
                Restart::Waiting
            }
        }
    }

    /// Deactivates and reactivates at the same rate and block size (main thread, not processing).
    /// False when the plug-in refused the activation: it stays inactive, its slot silent (review
    /// N2) with no latency, until the plug-in asks for another restart or is prepared again.
    fn restart(&self, core: &mut Core) -> bool {
        // Cleared first: a request made while it reactivates asks again.
        self.host.restart.store(false, Ordering::Relaxed);
        core.inst.deactivate();
        let activated = core.activate(self.info);
        // A refused activation keeps the outputs the last one found (see `declared`).
        if activated.is_some() {
            self.declared.set(core.extra_outputs.clone());
        }
        self.publish_activation(core, activated.is_some());
        self.refused.store(activated.is_none(), Ordering::Release);
        self.key_input.store(core.key_port.is_some(), Ordering::Relaxed);
        let Some(latency) = activated else {
            self.latency.store(0, Ordering::Release);
            log::warn!("{}: the plug-in refused to activate again after a restart; its slot is silent", self.info.id);
            return false;
        };
        self.latency.store(latency, Ordering::Release);
        // The host starts processing again (CLAP: start_processing on the audio thread before
        // the next process); one block lets it, after which it may sleep again.
        self.host.process.store(true, Ordering::Release);
        true
    }
}

/// What a restart request came to in one service call.
enum Restart {
    Done,
    DoneWithoutAudio,
    Waiting,
    /// The reactivation failed.
    Failed,
}

/// A parameter value the host does not know yet (beyond rounding).
fn differs(host: f64, plugin: f64) -> bool {
    let d = (host - plugin).abs();
    d.is_nan() || d > 1e-9 * host.abs().max(plugin.abs()).max(1.0)
}

/// A hosted CLAP plugin. Parameter ids are the CLAP param ids as decimal strings ("0", "17", …);
/// their human names are in `info().params`.
pub struct ClapPlugin {
    shared: Arc<Shared>,
    /// The request flags (also in `shared`), for lock-free reads on the audio thread.
    host: Arc<HostState>,
    info: &'static PluginInfo,
    /// Built at creation; automation lookup never scans or allocates.
    param_index: HashMap<&'static str, usize>,
    /// CLAP id of each `info.params` entry (same order).
    ids: Vec<u32>,
    values: Vec<f32>,
    /// Pending parameter events, sorted by time: one reserved time-zero value per parameter plus
    /// `EVENT_CAP` timed points. A call's note and MIDI events join them only for that call.
    queue: Vec<Event>,
    /// Every admitted note and MIDI event under ADR 0059: the ownership ledger, the ordinary
    /// allowance and the safety slots, kept through skipped calls.
    delivery: transit_dsp::plugins::instrument_queue::delivery::Delivery,
    /// Native events translation could not place (an invariant: always zero).
    untranslated: u64,
    notes: NoteMode,
    /// The note port takes raw MIDI (controllers, pitch bend, program changes).
    midi_in: bool,
    channels: usize,
    steady: i64,
    transport: Option<Transport>,
    /// Every audio input of the next block is silent (CLAP `constant_mask`).
    silent: bool,
    /// What the plugin returned from its last `process` call (`Continue` before the first).
    status: ProcessStatus,
    /// The tail (`clap.tail`) read after the last `process` call, as [`tail_samples_from`] maps it.
    tail: usize,
    /// A `reset` waiting for the next block the plug-in is called for (audio side).
    reset_pending: bool,
    /// A `reset` that ran before a call that never processed (its start was refused): the next
    /// call that processes reports it as run before it (ADR 0064, decision 6).
    reset_done: bool,
    /// Silence with fades for blocks the plug-in is not called for.
    gate: Gate,
    /// The same fades for each taken output (ADR 0068), by output port index (index 0, the main
    /// port, unused); sized for the ports declared at `prepare`. A port declared only after a
    /// restart has no gate until the next `prepare`: its skipped blocks are plain silence.
    tap_gates: Vec<Gate>,
    /// Timed parameter points refused by a full queue (the value went onto the parameter's
    /// latest queued point, so the last point wins, but at that point's earlier time).
    params_dropped: u64,
    /// Slices the plug-in itself failed (`CLAP_PROCESS_ERROR`), each put out as silence (#284).
    process_errors: u64,
    /// The [`Shared::loads`] count the queued values were set under.
    loads_seen: u64,
    /// Which host-set values are the session's echo of a value the plug-in reported (#651).
    echoes: Echoes,
    /// The last block's note output and call report (ADR 0064, decision 3).
    note_out: transit_dsp::hosted_out::HostedOutBuffer,
    /// The block size `prepare` asked for (the native calls a skipped block was due).
    block: usize,
}

impl ClapPlugin {
    pub(crate) fn new(mut inst: Instance, info: &'static PluginInfo) -> ClapPlugin {
        trace::mark_main();
        if trace::on() {
            log::debug!(target: trace::TARGET, "clap inst={} created: {} ({})", inst.state().trace_id, info.name, info.id);
        }
        let ids: Vec<u32> = info.params.iter().map(|p| p.id.parse::<u32>().unwrap_or(u32::MAX)).collect();
        inst.reserve_parameter_events(ids.len());
        #[cfg(test)]
        let raw_capacity = inst.raw_capacity();
        let values = info.params.iter().zip(&ids).map(|(p, id)| inst.param_value(*id).map_or(p.default, |v| p.clamp(v as f32))).collect();
        let host = inst.host_state();
        let link = inst.link();
        // A layout refused at activation has no key input either.
        let key_input = inst.audio_ports(true).is_ok_and(|ins| pick_key(&ins, pick_main(&ins)).is_some());
        let view: Box<[AtomicU64]> =
            info.params.iter().zip(&ids).map(|(p, id)| AtomicU64::new(inst.param_value(*id).unwrap_or(f64::from(p.default)).to_bits())).collect();
        let shared = Arc::new(Shared {
            core: Mutex::new(Core {
                inst,
                inputs: PortBuffers::empty(),
                outputs: PortBuffers::empty(),
                in_main: None,
                out_main: None,
                key_port: None,
                extra_outputs: Vec::new(),
                key_live: false,
                max_block: 0,
                sample_rate: 48_000.0,
            }),
            life: AtomicU8::new(RUNNING),
            latency: AtomicUsize::new(0),
            key_input: AtomicBool::new(key_input),
            refused: Arc::new(AtomicBool::new(false)),
            declared: Arc::default(),
            main: std::thread::current().id(),
            offline: AtomicBool::new(false),
            host: Arc::clone(&host),
            link,
            info,
            ids: ids.clone(),
            rescan: Mutex::new(Rescan::default()),
            view,
            park_since: Mutex::new(None),
            host_gen: AtomicU64::new(0),
            processed_gen: AtomicU64::new(0),
            set_at: ids.iter().map(|_| AtomicU64::new(0)).collect(),
            loads: AtomicU64::new(0),
            life_out: note_out::LifeOut::default(),
            reported: Reported::new(ids.len()),
            oversize: transit_host_common::oversize::Oversize::default(),
        });
        live::register(&shared);
        // #651: the plug-in's own values, held like echoes (see `Echoes::hold`).
        let mut echoes = Echoes::new(info.params.len());
        for (i, (p, id)) in info.params.iter().zip(&ids).enumerate() {
            if let Some(x) = lock(&shared.core).inst.param_value(*id) {
                echoes.hold(i, p.clamp(x as f32), x);
            }
        }
        let plugin = ClapPlugin {
            shared,
            host,
            info,
            param_index: info.params.iter().enumerate().rev().map(|(i, p)| (p.id, i)).collect(),
            ids,
            values,
            queue: Vec::with_capacity(EVENT_CAP + NATIVE_EVENTS + info.params.len()),
            delivery: transit_dsp::plugins::instrument_queue::delivery::Delivery::with_expansion(false, delivery::expansion),
            untranslated: 0,
            notes: NoteMode::None,
            midi_in: false,
            channels: 2,
            steady: 0,
            transport: None,
            silent: false,
            status: ProcessStatus::Continue,
            tail: 0,
            reset_pending: false,
            reset_done: false,
            gate: Gate::new(),
            tap_gates: Vec::new(),
            params_dropped: 0,
            process_errors: 0,
            loads_seen: 0,
            echoes,
            note_out: transit_dsp::hosted_out::HostedOutBuffer::empty(),
            block: 0,
        };
        #[cfg(test)]
        CONSTRUCTED.set([
            plugin.queue.capacity(),
            plugin.delivery.capacity(),
            raw_capacity,
            plugin.info.params.len(),
            plugin.delivery.value_storage(),
        ]);
        plugin
    }

    /// Timed parameter points that missed their offset so far (see `params_dropped`).
    pub fn param_points_dropped(&self) -> u64 {
        self.params_dropped
    }

    /// Re-reads every parameter value from the plugin (after a state load).
    fn refresh_values(&mut self) {
        self.echoes.forget(&self.shared.reported);
        let core = lock(&self.shared.core);
        for (i, (((v, p), id), view)) in self.values.iter_mut().zip(self.info.params).zip(&self.ids).zip(self.shared.view.iter()).enumerate() {
            if let Some(x) = core.inst.param_value(*id) {
                *v = p.clamp(x as f32);
                view.store(f64::from(*v).to_bits(), Ordering::Relaxed);
                // #651: the plug-in's own value, held like an echo (see `Echoes::hold`).
                self.echoes.hold(i, *v, x);
            }
        }
        drop(core);
        // Pending changes from before the load would undo it; none is on its way any more.
        self.queue.retain(|e| !matches!(e, Event::Param { .. }));
        self.shared.processed_gen.store(self.shared.host_gen.load(Ordering::Acquire), Ordering::Release);
    }

    /// Queues a parameter event: false when the timed-point budget is full. Never allocates on the
    /// audio thread.
    fn push(&mut self, e: Event) -> bool {
        parameter_queue::push(&mut self.queue, e)
    }

    /// Queues a parameter value at `time`, replacing one queued for the same parameter and time.
    fn param_at(&mut self, time: u32, cid: u32, value: f64) -> bool {
        if let Some(Event::Param { value: v, .. }) =
            self.queue.iter_mut().find(|e| matches!(e, Event::Param { id, time: t, .. } if *id == cid && *t == time))
        {
            *v = value;
            true
        } else {
            self.push(Event::Param { time, id: cid, value })
        }
    }

    /// #651: when the host's `value` for parameter `id` is the session's echo of a value the
    /// plug-in reported, the plug-in already has it: nothing goes back (an `f32` echo of its `f64`
    /// differs by rounding, and the plug-in calls its preset modified), except over a value of the
    /// host's still queued at `time` for that parameter, which takes the plug-in's exact value.
    /// The host's view takes it too. `None` for any other value (which uses up the reports).
    fn echo(&mut self, time: u32, id: &str, value: f32) -> Option<bool> {
        let i = self.param_index.get(id).copied()?;
        let (pi, &cid) = (self.info.params.get(i)?, self.ids.get(i)?);
        let v = pi.clamp(value);
        if self.echoes.note(&self.shared.reported, i, v) {
            // The session sent the echo the host holds again (a parameter map that grew re-sends
            // every stored value): the plug-in has the value, nothing changes.
            trace::record(self.host.trace_id, Call::EchoRepeat, cid, 0.0, u64::from(v.to_bits()));
            return Some(true);
        }
        let x = self.echoes.plugin_value(i, v)?;
        if let Some(slot) = self.values.get_mut(i) {
            *slot = v;
        }
        let queued = self.queue.iter().any(|e| matches!(e, Event::Param { id: q, time: t, .. } if *q == cid && *t == time));
        trace::record(self.host.trace_id, Call::Echo, cid, x, u64::from(v.to_bits()) | u64::from(queued) << 32);
        if let Some(view) = self.shared.view.get(i) {
            view.store(x.to_bits(), Ordering::Relaxed);
        }
        for e in self.queue.iter_mut() {
            if let Event::Param { id: q, time: t, value: queued } = e
                && *q == cid
                && *t == time
            {
                *queued = x;
            }
        }
        Some(true)
    }

    /// The host-set value of parameter `id`, clamped and noted: (CLAP id, value).
    fn host_value(&mut self, id: &str, value: f32) -> Option<(u32, f64)> {
        let i = self.param_index.get(id).copied()?;
        let (Some(pi), Some(&cid)) = (self.info.params.get(i), self.ids.get(i)) else { return None };
        let v = pi.clamp(value);
        if let Some(slot) = self.values.get_mut(i) {
            *slot = v;
        }
        if let Some(view) = self.shared.view.get(i) {
            view.store(f64::from(v).to_bits(), Ordering::Relaxed);
        }
        if let Some(at) = self.shared.set_at.get(i) {
            at.store(self.shared.host_gen.fetch_add(1, Ordering::AcqRel) + 1, Ordering::Release);
        }
        trace::record(self.host.trace_id, Call::HostValue, cid, f64::from(v), u64::from(v.to_bits()));
        Some((cid, f64::from(v)))
    }
}

/// A block the plug-in was not called for (#117): queued parameter values collapse to time 0, one
/// per parameter (the latest wins; queue order is time order), so the next processed block never
/// replays them at this block's offsets and a plug-in that is never called holds at most one per
/// parameter. Keeps the queue time-sorted. No allocation (`remove` then `insert` within the
/// capacity); quadratic in the queue length, only on a skipped block.
fn collapse_params(queue: &mut Vec<Event>) {
    let mut k = 0;
    while k < queue.len() {
        let Some(&Event::Param { time, id, value }) = queue.get(k) else {
            k += 1;
            continue;
        };
        if time == 0 {
            k += 1;
            continue;
        }
        queue.remove(k);
        let head = queue.iter().take_while(|e| e.time() == 0).count();
        let same = queue.iter_mut().take(head).find(|e| matches!(e, Event::Param { id: i, .. } if *i == id));
        if let Some(Event::Param { value: v, .. }) = same {
            *v = value;
        } else {
            queue.insert(head, Event::Param { time: 0, id, value });
            k += 1;
        }
    }
}

/// Audio side (#78), before it queues a value and once it holds the instance for a block: if the
/// main thread loaded a state since the last call, drops every parameter value queued before it,
/// which would otherwise overwrite the state just loaded. A value queued while the load runs counts
/// as before it. No allocation.
fn drop_before_load(queue: &mut Vec<Event>, loads: &AtomicU64, seen: &mut u64, echoes: &mut Echoes, reported: &Reported) {
    let n = loads.load(Ordering::Acquire);
    if n != std::mem::replace(seen, n) {
        queue.retain(|e| !matches!(e, Event::Param { .. }));
        // What the plug-in reported before the load is history too (#651).
        echoes.forget(reported);
    }
}

/// The sidechain port: the first non-main audio input with channels (the main input is not one).
fn pick_key(ports: &[crate::ffi::PortInfo], main: Option<usize>) -> Option<usize> {
    ports.iter().enumerate().position(|(i, p)| !p.main && p.channels > 0 && Some(i) != main)
}

/// The output ports a track can take (ADR 0068 decision 1.1): every declared port other than the
/// main one, with its index, stable id, name and width. A port of no channels is listed too (its
/// tap stays silent); a CLAP plug-in over the 64-port limit never gets here (#298).
fn extra_outputs(ports: &[crate::ffi::PortInfo], main: Option<usize>) -> Vec<transit_dsp::OutputDesc> {
    ports
        .iter()
        .enumerate()
        .filter(|(i, _)| Some(*i) != main)
        .map(|(i, p)| transit_dsp::OutputDesc {
            index: u32::try_from(i).unwrap_or(u32::MAX),
            id: Some(p.id),
            name: p.name.clone(),
            channels: u16::try_from(p.channels).unwrap_or(u16::MAX),
        })
        .collect()
}

fn pick_main(ports: &[crate::ffi::PortInfo]) -> Option<usize> {
    ports.iter().position(|p| p.main && p.channels > 0).or_else(|| ports.iter().position(|p| p.channels > 0))
}

/// `clap.tail` values from here up mean an infinite tail.
const INFINITE_TAIL: u32 = i32::MAX as u32;

/// The tail as a finite sample count: `None` without the `clap.tail` extension or when it is
/// infinite.
fn finite_tail(tail: Option<u32>) -> Option<u32> {
    tail.filter(|&t| t < INFINITE_TAIL)
}

/// The trait's tail from `clap.tail`: 0 without the extension; an infinite tail becomes
/// `u32::MAX`, as the VST3 host reports `kInfiniteTail` (the offline render caps it; the mixer
/// never suspends such a plugin, see [`status_from_clap`]).
fn tail_samples_from(tail: Option<u32>) -> usize {
    match tail {
        None => 0,
        Some(t) if t >= INFINITE_TAIL => u32::MAX as usize,
        Some(t) => usize::try_from(t).unwrap_or(usize::MAX),
    }
}

/// Maps a `clap_process_status` and the plugin's `clap.tail` (`None` without the extension) to
/// the trait's status. An error or an unknown value keeps the plugin processing. `TAIL` becomes
/// [`ProcessStatus::Tail`] only with a known finite tail (the mixer counts it down); without one
/// the plugin keeps processing, and a plugin with an infinite tail always does, whatever it
/// returned.
fn status_from_clap(s: clap_process_status, tail: Option<u32>) -> ProcessStatus {
    if tail.is_some_and(|t| t >= INFINITE_TAIL) {
        return ProcessStatus::Continue;
    }
    match s {
        CLAP_PROCESS_CONTINUE_IF_NOT_QUIET => ProcessStatus::ContinueIfNotQuiet,
        CLAP_PROCESS_TAIL if finite_tail(tail).is_some() => ProcessStatus::Tail,
        CLAP_PROCESS_TAIL => ProcessStatus::Continue,
        CLAP_PROCESS_SLEEP => ProcessStatus::Sleep,
        CLAP_PROCESS_CONTINUE => ProcessStatus::Continue,
        _ => ProcessStatus::Continue,
    }
}

fn note_mode(p: Option<NotePort>) -> NoteMode {
    match p {
        Some(p) if p.supported & CLAP_NOTE_DIALECT_CLAP != 0 => NoteMode::Clap,
        Some(p) if p.supported & CLAP_NOTE_DIALECT_MIDI != 0 => NoteMode::Midi,
        _ => NoteMode::None,
    }
}

impl ClapPlugin {
    /// `process`, with the sidechain key when there is one, writing the taken outputs `taps` in the
    /// same call (ADR 0068 decision 2.3): every path that skips the block silences them too.
    fn process_keyed(&mut self, io: &mut [Vec<f32>], key: Option<&[Vec<f32>]>, taps: &mut [transit_dsp::OutputTap], frames: usize) {
        let _t = trace::scope(Thread::Audio);
        let ch = self.channels.min(io.len());
        let frames = io.iter().take(ch).map(Vec::len).fold(frames, usize::min);
        self.note_out.begin_block();
        if frames == 0 || ch == 0 {
            collapse_params(&mut self.queue);
            self.delivery.carry();
            transit_dsp::silence_taps(taps, frames);
            return;
        }
        // A second handle (no allocation), so the core's guard does not hold `self` borrowed.
        let shared = Arc::clone(&self.shared);
        let shared: &Shared = &shared;
        match shared.life.load(Ordering::Acquire) {
            RUNNING => {}
            PARK => {
                // The main thread waits to restart it: leave the processing state here, on the
                // audio thread (CLAP `stop_processing`), then keep out until it is done.
                if let Some(mut core) = try_lock(&shared.core) {
                    core.inst.stop_processing();
                    drop(core);
                    shared.life.store(PARKED, Ordering::Release);
                }
                collapse_params(&mut self.queue);
                self.delivery.carry();
                self.skip_calls(frames);
                self.gate.skip(io, ch, frames);
                self.skip_taps(taps, frames);
                return;
            }
            _ => {
                collapse_params(&mut self.queue);
                self.delivery.carry();
                self.skip_calls(frames);
                self.gate.skip(io, ch, frames);
                self.skip_taps(taps, frames);
                return;
            }
        }
        // Held by the main thread only while it restarts or rescans an instance: skip the block.
        let Some(mut guard) = try_lock(&shared.core) else {
            collapse_params(&mut self.queue);
            self.delivery.carry();
            self.skip_calls(frames);
            self.gate.skip(io, ch, frames);
            self.skip_taps(taps, frames);
            return;
        };
        drop_before_load(&mut self.queue, &shared.loads, &mut self.loads_seen, &mut self.echoes, &shared.reported);
        let core = &mut *guard;
        if core.max_block == 0 {
            collapse_params(&mut self.queue);
            self.delivery.carry();
            self.skip_calls(frames);
            transit_dsp::silence_taps(taps, frames);
            return; // never prepared
        }
        if !core.inst.is_active() {
            // Its activation failed: silent, not the input at unity (review N2).
            collapse_params(&mut self.queue);
            self.delivery.carry();
            self.skip_calls(frames);
            drop(guard);
            self.gate.skip(io, ch, frames);
            self.skip_taps(taps, frames);
            return;
        }
        // Every change queued so far goes out in this block (parameter events are at time 0).
        let queued_up_to = shared.host_gen.load(Ordering::Acquire);
        // The input dialect of this activation, read with its generation (ADR 0064, 4.1).
        self.take_dialect();
        let mut reset_before = std::mem::take(&mut self.reset_pending);
        if reset_before {
            core.inst.reset();
        }
        reset_before |= std::mem::take(&mut self.reset_done);
        // This block answers a pending `request_process` or `params.request_flush` (one made
        // during it asks again).
        self.host.process.store(false, Ordering::Relaxed);
        core.inputs.set_constant(self.silent);
        let last = u32::try_from(frames - 1).unwrap_or(u32::MAX);
        for e in &mut self.queue {
            if e.time() > last {
                e.set_time(last);
            }
        }
        self.delivery.prepare(u32::try_from(frames).unwrap_or(u32::MAX));
        if frames > core.max_block {
            // The safeguard: split below; counted here, logged by the main thread's service.
            shared.oversize.count();
        }
        let mut start = 0usize;
        while start < frames {
            let n = (frames - start).min(core.max_block);
            let end = u32::try_from(start + n).unwrap_or(u32::MAX);
            // Feed the main input port (mono sources fill every port channel).
            if let Some(p) = core.in_main {
                for c in 0..core.inputs.channels(p) {
                    let src = io.get(c.min(ch - 1)).and_then(|s| s.get(start..start + n));
                    if let (Some(src), Some(dst)) = (src, core.inputs.channel_mut(p, c).and_then(|d| d.get_mut(..n))) {
                        dst.copy_from_slice(src);
                    }
                }
            }
            if let Some(kp) = core.key_port {
                match key {
                    Some(key) => {
                        if let Some(dst) = core.inputs.port_mut(kp) {
                            transit_dsp::map_key_channels(key, dst, start, n);
                        }
                        core.inputs.set_port_constant(kp, false);
                        core.key_live = true;
                    }
                    None => {
                        if core.key_live {
                            if let Some(dst) = core.inputs.port_mut(kp) {
                                dst.iter_mut().for_each(|c| c.fill(0.0));
                            }
                            core.key_live = false;
                        }
                        core.inputs.set_port_constant(kp, true);
                    }
                }
            }
            // This call's note and MIDI events join its parameter events, after those at their time.
            let batch = self.delivery.batch(end).len();
            for i in 0..batch {
                self.translate(i);
            }
            let k = self.queue.iter().position(|e| e.time() >= end).unwrap_or(self.queue.len());
            let offset = u32::try_from(start).unwrap_or(u32::MAX);
            let events = self.queue.get(..k).unwrap_or(&[]);
            let read = shared.life_out.read_port();
            let notes = if shared.life_out.collecting() { Some(&mut self.note_out) } else { None };
            // Each native call is handed the transport at its own first frame (#820).
            let transport = self.transport.map(|t| t.advanced(start, core.sample_rate));
            let r = core.inst.process(n, self.steady, &mut core.inputs, &mut core.outputs, events, offset, transport.as_ref(), notes, read);
            if r == Err(crate::ffi::ProcessError::BeforeCall) {
                self.skip_calls(frames - start);
                // A reset that ran before this call is reported by the first call that processes.
                self.reset_done = reset_before;
                // A refused start or missing process entry never consumed these values, nor the
                // call's events: they stay queued for the next call (ADR 0059, 3a).
                self.queue.retain(|e| matches!(e, Event::Param { .. }));
                collapse_params(&mut self.queue);
                self.delivery.carry();
                drop(guard);
                self.gate.skip(io, ch, frames);
                self.skip_taps(taps, frames);
                return;
            }
            self.queue.drain(..k);
            let generation = shared.life_out.generation();
            self.note_out.record_call(transit_dsp::hosted_out::CallRecord { generation, reset_before, error: r.is_err() });
            reset_before = false;
            self.delivery.finish(r.is_ok());
            let tail = core.inst.tail();
            self.tail = tail_samples_from(tail);
            self.status = r.as_ref().map_or(ProcessStatus::Continue, |&s| status_from_clap(s, tail));
            self.steady = self.steady.saturating_add(i64::try_from(n).unwrap_or(0));
            // A slice the plug-in itself failed is silence for as long as the error lasts, never
            // the caller's dry input (#284): on a wet-only insert or a bus that would be a burst
            // of unprocessed signal. Counted for the mixer to report; never log from this callback.
            if r.is_err() {
                // The calls after it are not made: counted skipped.
                self.skip_calls(frames - start - n);
                // ADR 0059, Decision 2: every start the call handed owes its release (`finish`)
                // and the rest of the block is silent too; the mix contains an instrument until
                // Stop.
                for dst in io.iter_mut().take(ch).chain(taps.iter_mut().flat_map(|t| t.buf.iter_mut())) {
                    if let Some(dst) = dst.get_mut(start..frames) {
                        dst.fill(0.0);
                    }
                }
                self.process_errors = self.process_errors.saturating_add(1);
                break;
            }
            if let (Ok(_), Some(p)) = (r, core.out_main) {
                let oc = core.outputs.channels(p);
                for (c, dst) in io.iter_mut().take(ch).enumerate() {
                    let Some(dst) = dst.get_mut(start..start + n) else { continue };
                    if ch == 1 && oc >= 2 {
                        if let (Some(l), Some(r)) = (core.outputs.channel(p, 0), core.outputs.channel(p, 1)) {
                            for ((d, a), b) in dst.iter_mut().zip(l).zip(r) {
                                *d = 0.5 * (a + b);
                            }
                        }
                    } else if let Some(src) = core.outputs.channel(p, c.min(oc.saturating_sub(1))).and_then(|s| s.get(..n)) {
                        dst.copy_from_slice(src);
                    }
                }
            }
            // The taken outputs, from the same call (ADR 0068 decision 2.3): channel for channel; a
            // tap wider than its port (a width the plug-in changed since the plan) gets silence past
            // the port's channels.
            if r.is_ok() {
                for tap in taps.iter_mut() {
                    let port = tap.index as usize;
                    // The main port is never a taken output (a hand-edited index naming it is silent).
                    let oc = if Some(port) == core.out_main { 0 } else { core.outputs.channels(port) };
                    for (c, dst) in tap.buf.iter_mut().enumerate() {
                        let Some(dst) = dst.get_mut(start..start + n) else { continue };
                        match core.outputs.channel(port, c).and_then(|s| s.get(..n)).filter(|_| c < oc) {
                            Some(src) => dst.copy_from_slice(src),
                            None => dst.fill(0.0),
                        }
                    }
                }
            }
            start += n;
        }
        shared.processed_gen.store(queued_up_to, Ordering::Release);
        drop(guard);
        // An error ended the block early: the call's untranslated parameter events stay queued.
        self.queue.retain(|e| matches!(e, Event::Param { .. }));
        self.delivery.carry();
        self.gate.processed(io, ch, frames);
        for tap in taps.iter_mut() {
            if let Some(g) = self.tap_gates.get_mut(tap.index as usize) {
                let ch = tap.buf.len();
                g.processed(&mut tap.buf, ch, frames);
            }
        }
    }

    /// A block the plug-in is not called for, on the taken outputs: each fades out from its last
    /// sample as the main output does ([`Gate`], same length and curve); one without a gate is silent.
    fn skip_taps(&mut self, taps: &mut [transit_dsp::OutputTap], frames: usize) {
        for tap in taps.iter_mut() {
            match self.tap_gates.get_mut(tap.index as usize) {
                Some(g) => {
                    let ch = tap.buf.len();
                    g.skip(&mut tap.buf, ch, frames);
                }
                None => transit_dsp::silence_taps(std::slice::from_mut(tap), frames),
            }
        }
    }
}

impl Plugin for ClapPlugin {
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
        core.inst.deactivate();
        core.inst.service_callback();
        core.sample_rate = sr;
        core.max_block = mb;
        self.gate.set_rate(sr);
        // A (re)activation starts from a clean state anyway.
        self.reset_pending = false;
        self.reset_done = false;
        self.block = mb;
        self.status = ProcessStatus::Continue;
        // A full (re)activation answers any restart request, including one left half done.
        self.host.restart.store(false, Ordering::Relaxed);
        let activated = core.activate(self.info);
        // One gate per extra output port (`activate` already sized the port buffers here).
        let ports = core.extra_outputs.iter().map(|o| o.index as usize + 1).max().unwrap_or(0);
        self.tap_gates.resize_with(ports, Gate::new);
        self.tap_gates.iter_mut().for_each(|g| g.set_rate(sr));
        // A refused activation keeps the outputs the last one found (see `declared`).
        if activated.is_some() {
            shared.declared.set(core.extra_outputs.clone());
        }
        shared.publish_activation(&core, activated.is_some());
        shared.refused.store(activated.is_none(), Ordering::Release);
        self.take_dialect();
        let latency = activated.unwrap_or(0);
        shared.key_input.store(core.key_port.is_some(), Ordering::Relaxed);
        drop(core);
        shared.latency.store(latency, Ordering::Release);
        shared.life.store(RUNNING, Ordering::Release);
    }

    fn reset(&mut self) {
        // CLAP `reset` (audio thread, active plugin) goes out right before the next block the
        // plug-in is called for, under the same lock as that block, so a main thread holding the
        // instance meanwhile can never make it miss one (review R6).
        self.reset_pending = true;
        // ADR 0059, 3d: everything queued that owns nothing is dropped; owned releases stay and
        // are delivered, with their native ids, at the first call after the format's reset has
        // run; their entries are freed when that call succeeds.
        self.delivery.reset();
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let _t = trace::scope(Thread::Audio);
        drop_before_load(&mut self.queue, &self.shared.loads, &mut self.loads_seen, &mut self.echoes, &self.shared.reported);
        if let Some(done) = self.echo(0, id, value) {
            return done;
        }
        let Some((cid, v)) = self.host_value(id, value) else { return false };
        // Coalesce with a pending change of the same parameter at the block start.
        self.param_at(0, cid, v)
    }

    /// One `Event::Param` per offset: points of one parameter coalesce only at an equal time.
    /// With the queue full, the value replaces the parameter's latest queued point (the last
    /// point wins, applied at that point's time: earlier than asked) and the miss is counted.
    fn set_param_at(&mut self, offset: u32, id: &str, value: f32) -> bool {
        let _t = trace::scope(Thread::Audio);
        drop_before_load(&mut self.queue, &self.shared.loads, &mut self.loads_seen, &mut self.echoes, &self.shared.reported);
        if let Some(done) = self.echo(offset, id, value) {
            return done;
        }
        let Some((cid, v)) = self.host_value(id, value) else { return false };
        if self.param_at(offset, cid, v) {
            return true;
        }
        self.params_dropped = self.params_dropped.saturating_add(1);
        match self.queue.iter_mut().rev().find(|e| matches!(e, Event::Param { id, .. } if *id == cid)) {
            Some(Event::Param { value: last, .. }) => {
                *last = v;
                true
            }
            _ => false,
        }
    }

    fn sample_accurate_params(&self) -> bool {
        true
    }

    /// A processed block takes every queued event (times are clamped into it), so a parameter
    /// event still queued is one a skipped block kept (collapsed to time 0, #117).
    fn params_pending(&self) -> bool {
        self.queue.iter().any(|e| matches!(e, Event::Param { .. }))
    }

    fn param(&self, id: &str) -> Option<f32> {
        let i = self.param_index.get(id).copied()?;
        self.values.get(i).copied()
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.process_keyed(io, None, &mut [], frames);
    }

    fn outputs(&self) -> Vec<transit_dsp::OutputDesc> {
        self.shared.declared.get()
    }

    fn declared_outputs(&self) -> Option<Arc<transit_dsp::DeclaredOutputs>> {
        Some(Arc::clone(&self.shared.declared))
    }

    fn process_outputs(&mut self, io: &mut [Vec<f32>], taps: &mut [transit_dsp::OutputTap], frames: usize) {
        self.process_keyed(io, None, taps, frames);
    }

    fn process_errors(&self) -> u64 {
        self.process_errors
    }

    fn note_output(&self) -> Option<transit_dsp::hosted_out::NoteOutputInfo> {
        self.shared.life_out.note_output()
    }

    /// Off by default: never enabled, the output events are answered as before HM1 and no event
    /// buffer is allocated. On, from the next activation. Turned off after it was on: from the
    /// next activation, the buffer kept. Control thread, before `prepare`.
    fn collect_note_output(&mut self, on: bool) {
        if on {
            self.note_out.reserve();
        }
        self.shared.life_out.ask_collection(on);
    }

    fn take_note_output(&mut self, out: &mut dyn FnMut(transit_dsp::hosted_out::HostedOut) -> bool) -> transit_dsp::hosted_out::CallReport {
        self.note_out.take(out)
    }

    fn lifecycle(&self) -> transit_dsp::hosted_out::Lifecycle {
        self.shared.life_out.lifecycle()
    }

    fn process_with_key(&mut self, io: &mut [Vec<f32>], key: &[Vec<f32>], frames: usize) {
        self.process_keyed(io, Some(key), &mut [], frames);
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

    /// What the plugin said after its last block, except that a pending request keeps it
    /// processed: `request_process` / `params.request_flush` (CLAP: the host schedules a
    /// `process`), and a restart waiting for this side to stop processing.
    fn process_status(&self) -> ProcessStatus {
        if self.host.process.load(Ordering::Relaxed) || self.shared.life.load(Ordering::Relaxed) == PARK {
            ProcessStatus::Continue
        } else {
            self.status
        }
    }

    fn tail_samples(&self) -> usize {
        self.tail
    }

    fn set_input_silent(&mut self, silent: bool) {
        self.silent = silent;
    }

    fn set_transport(&mut self, transport: &Transport) {
        self.transport = Some(*transport);
    }

    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        let message = Message::NoteOn { key: note, velocity, id: NoteId::NONE };
        self.event(u32::try_from(offset).unwrap_or(u32::MAX), &PluginEvent { channel: 0, note_id: PluginEvent::NO_ID, message });
    }

    fn note_off(&mut self, offset: usize, note: u8) {
        let message = Message::NoteOff { key: note, velocity: 0, id: NoteId::NONE };
        self.event(u32::try_from(offset).unwrap_or(u32::MAX), &PluginEvent { channel: 0, note_id: PluginEvent::NO_ID, message });
    }

    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        if let Some(ev) = delivery::from_midi1(msg) {
            self.event(u32::try_from(offset).unwrap_or(u32::MAX), &ev);
        }
    }

    /// Admission under ADR 0059 (`Delivery`): a note-on or a pedal press takes a ledger entry or is
    /// refused at once; an owned release is never refused; a safety controller is accepted as the
    /// releases it implies. CLAP-dialect ports later get note events with the entry's native id
    /// and poly pressure as a pressure note expression; MIDI-dialect ports get the bytes with the
    /// channel nibble. Controllers, bend, channel pressure and programs need a port that takes MIDI;
    /// what the port cannot take is accepted as nothing.
    fn event(&mut self, offset: u32, ev: &PluginEvent) -> bool {
        self.take_dialect();
        let skip = match ev.message {
            Message::NoteOn { key, .. } | Message::NoteOff { key, .. } | Message::PolyPressure { key, .. } => {
                key > 127 || self.notes == NoteMode::None || (self.notes == NoteMode::Midi && !self.midi_in)
            }
            _ => !self.midi_in,
        };
        skip || self.delivery.admit(offset, ev)
    }

    /// The All MIDI Notes Off action: a note-off for every owned voice and a release for every
    /// owned pedal; starts still queued are cancelled with their releases (ADR 0059, Decision 4).
    fn all_notes_off(&mut self) {
        self.delivery.all_notes_off();
    }

    fn load_state(&mut self, data: &[u8]) -> bool {
        let _t = trace::scope(Thread::Audio);
        let core = lock(&self.shared.core);
        let ok = core.inst.load_state(data);
        // A state load reached the processor: a new lifecycle generation (ADR 0064, decision 6).
        self.shared.life_out.next_generation(core.inst.is_active());
        drop(core);
        if ok {
            self.refresh_values();
        }
        ok
    }

    fn open_editor(&mut self) -> Result<(), String> {
        let link = lock(&self.shared.core).inst.link();
        link.open(self.info.name)
    }

    fn close_editor(&mut self) {
        let link = lock(&self.shared.core).inst.gui();
        if let Some(link) = link {
            link.close();
        }
    }

    fn editor(&mut self) -> Option<Box<dyn PluginEditor>> {
        let link = lock(&self.shared.core).inst.gui()?;
        Some(Box::new(ClapEditor { link, info: self.info, ids: self.ids.clone(), shared: Arc::downgrade(&self.shared) }))
    }

    fn state_reader(&mut self) -> Option<Box<dyn transit_dsp::PluginStateReader>> {
        let link = lock(&self.shared.core).inst.state_link()?;
        Some(Box::new(ClapState { link, shared: Arc::downgrade(&self.shared) }))
    }

    fn offline_service(&mut self) -> Option<Box<dyn transit_dsp::OfflineService>> {
        offline::adopt(&self.shared)
    }

    fn main_thread_requests_pending(&self) -> bool {
        offline::pending(&self.host)
    }
}

/// The state handle (`Plugin::state_reader`): reads for saves and, on the instance's main thread,
/// loads into the live instance (a user preset, issue #68).
struct ClapState {
    link: Arc<GuiLink>,
    shared: Weak<Shared>,
}

/// A CLAP plugin's floating editor, driven from the main thread (see [`GuiLink`]).
struct ClapEditor {
    link: Arc<GuiLink>,
    info: &'static PluginInfo,
    ids: Vec<u32>,
    /// The instance's requests, serviced on each `idle` (the host calls it every UI frame).
    shared: Weak<Shared>,
}

#[cfg(test)]
std::thread_local! {
    /// Test seam (ADR 0059 storage accounting): what the last `ClapPlugin::new` on this thread
    /// allocated: the event queue's and the delivery list's capacities, the native list's
    /// capacity, the parameter count, and the bytes of the delivery's pedal-value validation.
    pub(crate) static CONSTRUCTED: std::cell::Cell<[usize; 5]> = const { std::cell::Cell::new([0; 5]) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap_sys::process::CLAP_PROCESS_ERROR;

    #[test]
    fn clap_process_status_maps_to_the_trait_status() {
        use ProcessStatus::*;
        let inf = Some(INFINITE_TAIL);
        let rows: &[(clap_process_status, Option<u32>, ProcessStatus)] = &[
            (CLAP_PROCESS_CONTINUE, None, Continue),
            (CLAP_PROCESS_CONTINUE_IF_NOT_QUIET, None, ContinueIfNotQuiet),
            (CLAP_PROCESS_CONTINUE_IF_NOT_QUIET, Some(4800), ContinueIfNotQuiet),
            (CLAP_PROCESS_SLEEP, None, Sleep),
            (CLAP_PROCESS_SLEEP, Some(0), Sleep),
            (CLAP_PROCESS_ERROR, None, Continue),
            (99, None, Continue),
            (-1, Some(10), Continue),
            // TAIL is followed only with a finite tail the mixer can count down.
            (CLAP_PROCESS_TAIL, Some(48_000), Tail),
            (CLAP_PROCESS_TAIL, Some(0), Tail),
            (CLAP_PROCESS_TAIL, Some(INFINITE_TAIL - 1), Tail),
            (CLAP_PROCESS_TAIL, None, Continue),
            (CLAP_PROCESS_TAIL, inf, Continue),
            (CLAP_PROCESS_TAIL, Some(u32::MAX), Continue),
            // An infinite tail keeps the plugin processing whatever it returned.
            (CLAP_PROCESS_SLEEP, inf, Continue),
            (CLAP_PROCESS_CONTINUE_IF_NOT_QUIET, Some(u32::MAX), Continue),
        ];
        for &(s, tail, want) in rows {
            assert_eq!(status_from_clap(s, tail), want, "status {s}, tail {tail:?}");
        }
        assert_eq!(finite_tail(Some(512)), Some(512));
        assert_eq!(finite_tail(inf), None);
        assert_eq!(finite_tail(None), None);
        assert_eq!(tail_samples_from(Some(48_000)), 48_000);
        assert_eq!(tail_samples_from(Some(0)), 0);
        assert_eq!(tail_samples_from(inf), u32::MAX as usize);
        assert_eq!(tail_samples_from(Some(u32::MAX)), u32::MAX as usize);
        assert_eq!(tail_samples_from(None), 0);
    }
}
