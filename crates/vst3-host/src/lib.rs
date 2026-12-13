//! SoundCraft's VST3 plugin host.
//!
//! Scans the standard VST3 folders (plus `VST3_PATH`), loads `.vst3` bundles in-process and
//! exposes each "Audio Module Class" as a [`transit_dsp::Plugin`], so the mix engine treats
//! third-party plugins exactly like the built-in ones. Plugin ids are `vst3:<class id hex>` (32
//! upper-case hex digits of the component's class id); parameter ids are VST3 `ParamID`s as
//! decimal strings, with titles, units and plain ranges from the edit controller in
//! [`PluginInfo::params`]. Values are plain (display) values; the host converts to and from the
//! VST3 normalized 0..1 values. Stepped parameters become toggles or choices.
//!
//! Like `transit-clap-host`, this is an isolated `unsafe` crate (craftrules never-crash):
//! `unsafe` is denied crate-wide and allowed only in the private `ffi` module. The public API is
//! safe, returns `Result`/`Option` and never panics. Limits of in-process hosting: a plugin that
//! itself crashes (segfault) takes the process down with it; we cannot sandbox native code.
//!
//! `PluginInfo` must be `&'static`: the registry leaks exactly one `PluginInfo` (with its param
//! table) per plugin *type* the first time that type is instantiated, and caches it. The leak is
//! bounded by the number of distinct installed plugins actually used. Loaded binaries likewise
//! stay mapped for the life of the process (module exit functions are never called).
//!
//! Plugin state: [`Plugin::save_state`] stores the component state and the controller state in
//! one blob (`SCV3` + length-prefixed parts); [`Plugin::load_state`] restores both (a bare
//! component state is accepted too) and re-reads the parameter values.
//!
//! Plugin editors (`IPlugView`): on macOS the view is attached to the content `NSView` of a host
//! `NSWindow` (titled and closable, floating above the app, resized on `IPlugFrame::resizeView`);
//! on Windows it is attached to a host `HWND` on the plug-in host thread (closing it hides it
//! until the link tears it down); on Linux (issue #147) to an X11 window on that thread
//! (`kPlatformTypeX11EmbedWindowID`; Wayland sessions through `XWayland`), and the plug frame
//! answers the view's `Steinberg::Linux::IRunLoop` with the host thread's run loop (timers and
//! descriptor handlers, `transit_rt::run_loop`).
//! [`Plugin::open_editor`] opens it directly; [`Plugin::editor`] returns a handle usable on the
//! main thread while the instance processes on the audio thread (VST3's own threading model:
//! the controller and its views live on the UI thread). Parameter edits made in the editor
//! (`IComponentHandler::performEdit`) are reported by the handle's `idle` so the host can write
//! them into the session.
//!
//! The host supplies `IMessage` and `IAttributeList` for processor ↔ controller messaging.
//! A plug-in with an auxiliary audio input (a sidechain) has that bus activated at creation and
//! gets the mix's key on it (planar, mapped onto the bus channels), or silence with the silence
//! flags set when no key is routed. 64-bit processing is not hosted yet.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod preset;
pub mod scan;

#[allow(unsafe_code)]
mod ffi;
use transit_host_common::gate;
mod params;
mod plugin;
mod registry;
use transit_host_common::scan_cache;
mod trace;

pub use plugin::Vst3Plugin;
pub use scan_cache::{Deadline, ScanSummary};
pub use transit_host_common::probe::{Capability, ProbeOutcome, ProbeProblem};

use std::path::{Path, PathBuf};
use transit_dsp::{Category, Plugin, PluginInfo};

/// Prefix of every hosted-VST3 plugin id.
pub const ID_PREFIX: &str = "vst3:";

/// The factory class category of audio processors (the only classes SoundCraft lists).
pub const AUDIO_MODULE_CLASS: &str = "Audio Module Class";

/// The 16-byte class id inside a `vst3:<32 hex digits>` SoundCraft id (`None` for other ids).
pub fn parse_id(id: &str) -> Option<[u8; 16]> {
    let hex = id.strip_prefix(ID_PREFIX)?;
    if hex.len() != 32 || !hex.is_ascii() {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, o) in out.iter_mut().enumerate() {
        let pair = hex.get(i * 2..i * 2 + 2)?;
        *o = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(out)
}

/// One plugin found by a scan.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Vst3Descriptor {
    /// SoundCraft id: `vst3:<class_id>`.
    pub id: String,
    /// The component's class id as 32 upper-case hex digits.
    pub class_id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    /// The VST3 SDK version the plugin was built with (when reported).
    pub sdk_version: String,
    /// The `|`-separated sub-categories, split (`["Fx", "Reverb"]`).
    pub sub_categories: Vec<String>,
    pub category: Category,
    pub is_instrument: bool,
    /// The `.vst3` bundle or file it lives in.
    pub path: PathBuf,
    /// What the scan's probe of this class found (ADR 0064, decision 2.4): `note_output`,
    /// `note_input` and `audio_outputs` once a probe answered; the reason and build when it failed.
    /// The probe never changes the fields above.
    #[serde(flatten)]
    pub probe: ProbeOutcome,
}

impl transit_host_common::probe::Probed for Vst3Descriptor {
    fn outcome(&self) -> &ProbeOutcome {
        &self.probe
    }
    fn outcome_mut(&mut self) -> &mut ProbeOutcome {
        &mut self.probe
    }
}

/// Why a VST3 operation failed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Vst3Error {
    #[error("cannot load VST3 plugin {0}: {1}")]
    Load(String, String),
    #[error("no VST3 plugin `{0}`")]
    NotFound(String),
    #[error("cannot create VST3 plugin `{0}`: {1}")]
    Instantiate(String, String),
    #[error("VST3 processing: {0}")]
    Process(String),
    /// The host refused to activate the plug-in: its audio layout is past the host's limits, or
    /// its buffers could not be allocated (#298).
    #[error("refused before activation: {0}")]
    Refused(String),
    #[error("VST3 plugins are not supported on this platform")]
    Unsupported,
}

mod api {
    pub(crate) use super::ffi::adopt_main_thread;
    pub(crate) use super::ffi::exit_modules as shutdown;
    pub(crate) use super::ffi::modules_not_exited;
    pub(crate) use super::plugin::service_requests;
    pub use super::registry::*;

    /// `forward`: normalized to plain; otherwise plain to normalized.
    pub(crate) fn param_curve(plugin_id: &str, param_id: &str, x: f32, forward: bool) -> Option<f32> {
        let x = f64::from(x);
        let v = super::plugin::with_curve(plugin_id, param_id, |c, i| if forward { c.to_plain(i, x) } else { c.to_normalized(i, x) })?;
        (v.is_finite()).then_some(v as f32)
    }
}

/// What one [`crate::service_requests`] call did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Serviced {
    /// Instances deactivated and reactivated (`kLatencyChanged`, `kIoChanged`, a changed set of
    /// routed outputs).
    pub restarted: usize,
    /// Of those, the ones re-prepared because the outputs the session routes changed (ADR 0068
    /// decision 4.2: "outputs updated").
    pub outputs_updated: usize,
    /// Reactivations waiting because the instance was busy on the audio thread.
    pub restarts_waiting: usize,
    /// `IMidiMapping` tables re-read and published (`kMidiCCAssignmentChanged`).
    pub midi_maps: usize,
    /// Parameter value re-reads finished (`kParamValuesChanged`).
    pub value_rescans: usize,
    /// Requests this host cannot honor (`kReloadComponent`), logged.
    pub unsupported: usize,
    /// Reactivations the plug-in refused (logged; not retried until it asks again).
    pub failed: usize,
    /// Instances with a request still in progress after this call: call again soon.
    pub pending: usize,
    /// Instances skipped because this is not the thread that created them.
    pub other_thread: usize,
    /// Instances left for the next call because a host call into plug-in code was on this
    /// thread's stack (issue #205, [`transit_dsp::host_call`]).
    pub deferred: usize,
    /// Instances skipped because an offline render processes them: only its offline service
    /// answers their requests (ADR 0018, amendment section E.3).
    pub offline: usize,
}

/// Every plugin in the standard VST3 folders, `VST3_PATH` and folders added with
/// [`add_search_dir`]. Scanned on first call (loads each binary and reads its factory, but
/// creates no plugin instances), then cached in memory; with a [`set_cache_file`], only files that
/// are new or changed since an earlier run are loaded. Waits for a scan that is running.
/// Includes at most four rounds of folders added during the scan; any remaining additions stay
/// registered for the next explicit rescan. This bounds publication under continuous additions.
pub fn scan() -> Vec<Vst3Descriptor> {
    api::scan()
}

/// Forgets the cached scan (and remembered failures) and scans again, loading every file (the
/// cache file is rewritten, not read).
pub fn rescan() -> Vec<Vst3Descriptor> {
    api::rescan()
}

/// Remembers scans in `file` across runs (a JSON file of what each plugin file held, keyed by
/// its size and modification time), so that later scans load only new and changed files. `None`
/// (the default) keeps scans in memory only. Set it before the first scan.
pub fn set_cache_file(file: Option<PathBuf>) {
    api::set_cache_file(file)
}

/// Starts [`scan`] on a background thread, unless the plugins are scanned or a scan thread runs
/// already; [`cached`] has the result when it ends. Loading plugin files can take seconds (some
/// load models or check licences), which a UI thread must not wait for.
pub fn scan_in_background() {
    api::scan_in_background()
}

/// Starts a fresh scan on a background thread (unless one runs): with `clear_cache`, every file
/// is loaded again, as [`rescan`] does; without, only new and changed ones. [`cached`] is `None`
/// until it ends.
pub fn rescan_in_background(clear_cache: bool) {
    api::rescan_in_background(clear_cache)
}

/// Whether a scan started by [`scan_in_background`] or [`rescan_in_background`] is listing files.
/// It ends when the listing is published; the probing that follows ([`probing`]) is not counted.
pub fn scanning() -> bool {
    api::scanning()
}

/// Whether the scan thread is probing the published listing, or a probe pass is wanted (ADR 0064,
/// decision 2.4): background work, one probe child at a time, that nothing waits for. Shown nowhere
/// yet.
pub fn probing() -> bool {
    api::probing()
}

/// Runs `hook(id)` after each probe child answered or failed, before its outcome is published.
/// Only for scan tests.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn set_probe_answered_hook(hook: Option<std::sync::Arc<dyn Fn(&str) + Send + Sync>>) {
    registry::set_probe_answered_hook(hook)
}

/// Makes the containment of every scan child whose first argument is `flag` fail (`None`
/// stops it). Only for scan tests.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn set_contain_fails(flag: Option<&str>) {
    transit_host_common::child::hooks::set_contain_fails(flag)
}

/// Makes every scan child whose first argument is `flag`, started from now on, find that its
/// parent watch cannot start (`None` stops it). Only for scan tests.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn set_watch_fails(flag: Option<&str>) {
    transit_host_common::child::hooks::set_watch_fails(flag)
}

/// `Some(n)`: the audio buffer reservation after the next `n` made on this thread fails, as out
/// of memory would (`None` clears it). Only for activation tests (#298).
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn fail_buffer_reservation_after(n: Option<usize>) {
    transit_host_common::audio_buffers::hooks::fail_reservation_after(n)
}

/// Whether the scan lock is free right now (a probe pass never holds it). Only for scan tests.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn scan_lock_is_free() -> bool {
    registry::scan_lock_is_free()
}

/// The folders scans look in: the standard ones for this system (with `VST3_PATH`), then the
/// ones added with [`set_extra_dirs`] or [`add_search_dir`].
pub fn search_dirs() -> (Vec<PathBuf>, Vec<PathBuf>) {
    api::search_dirs()
}

/// Replaces the folders scanned besides the standard ones. Takes effect at the next scan.
pub fn set_extra_dirs(dirs: Vec<PathBuf>) {
    api::set_extra_dirs(dirs)
}

/// The plugin files the last scan could not load, with the reason. They are not loaded again
/// until they change or the cache is cleared ([`rescan`]).
pub fn problems() -> Vec<(PathBuf, String)> {
    api::problems()
}

/// The last scan's counts: plug-in files found, loaded and not loaded, with the first failure
/// (remembered failures included). `None` until a scan publishes.
/// [`ScanSummary::none_loaded_message`] says what to show when files were found and none loaded.
pub fn scan_summary() -> Option<ScanSummary> {
    api::scan_summary()
}

/// The argument that makes the scan program set with [`set_scanner`] load one file:
/// `<program> --scan-vst3 <file>`; the program then prints [`scan_reply`] and exits.
pub const SCAN_FLAG: &str = "--scan-vst3";

/// Makes scans load each plugin file in a child process, `program` --scan-vst3 `<file>`, rather than in
/// this one. A plugin's start-up then never runs here: on Windows a library initialising holds the
/// loader lock, which stalls every thread here that loads a library or starts one (a window stays
/// black while it lasts), and a plugin that crashes while loading takes only the child down. The
/// scan's plugins are then loaded here only when first used. `None` (the default) loads in-process.
/// The program must answer through this crate's [`scan_reply`] and [`probe_reply`] (as the app's
/// `scan_child` does), which wait for the scan's "go" after containment before loading anything:
/// one that ignored it would load before it was contained. The app sets only its own executable.
pub fn set_scanner(program: Option<PathBuf>) {
    api::set_scanner(program)
}

/// The answer of a scan child process (see [`set_scanner`]) for one VST3 file: a line with its
/// plugins or the reason it failed, to print to standard output.
pub fn scan_reply(file: &Path) -> String {
    api::scan_reply(file)
}

/// The arguments that make the scan program probe one class (ADR 0064, decision 2.4):
/// `<program> --probe-vst3 <file> <class id>` (the 32 hex digits); the program then prints
/// [`probe_reply`] and exits. After a scan has listed every file and published the list, each
/// listed class that has no probe outcome yet (or whose probe failed in another app build) is
/// probed in a child of its own, one at a time on the scan thread after [`scanning`] has ended,
/// and each outcome is published as it arrives. Nothing waits for it, and it never holds the lock
/// a scan takes.
pub const PROBE_FLAG: &str = "--probe-vst3";

/// The answer of a probe child process for one class of one VST3 file: a line with what the
/// class's component declares (event buses in both directions, audio output buses) or why it could
/// not be read. The component is created, initialized and terminated; nothing else runs.
pub fn probe_reply(file: &Path, class_id: &str) -> String {
    api::probe_reply(file, class_id)
}

/// The classes of the last scan whose probe failed, with the reason and the build that tried it,
/// for the diagnostics report. Such a class keeps its listing and its category-based placement.
pub fn probe_problems() -> Vec<ProbeProblem> {
    api::probe_problems()
}

/// Replaces the probe children's timeout (one per probe, made when it starts) with `make(class
/// id)`. Only for scan tests, which decide the moment themselves. `None` restores the timeout.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn set_probe_deadline(make: Option<std::sync::Arc<dyn Fn(&str) -> Box<dyn Deadline> + Send + Sync>>) {
    registry::set_probe_deadline(make)
}

/// Runs `hook(class id)` before each probe child starts. Only for scan tests.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn set_probe_hook(hook: Option<std::sync::Arc<dyn Fn(&str) + Send + Sync>>) {
    registry::set_probe_hook(hook)
}

/// The plugin file a scan is loading now: its index among the files found, their number and its
/// path. `None` when no scan runs or it only reuses the cache file.
pub fn progress() -> Option<(usize, usize, PathBuf)> {
    api::progress()
}

/// Makes the running scan load no more files. It ends after the file it is loading (a plugin's
/// own start-up cannot be interrupted); the plugins found so far are listed, and the files
/// skipped are left out of the cache file, so the next scan loads them.
pub fn skip_scan() {
    api::skip_scan()
}

/// Adds a folder to the search path and merges its plugins into the cache. Returns how many
/// plugins the folder holds.
pub fn add_search_dir(dir: &Path) -> usize {
    api::add_search_dir(dir)
}

/// Runs `hook` after each scan round loads its files, before publication. Only for registry tests.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn set_scan_hook(hook: Option<std::sync::Arc<dyn Fn() + Send + Sync>>) {
    registry::set_after_load_hook(hook)
}

/// Blocks until the background scan thread has ended and no rescan waits. Only for registry tests.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn wait_for_scans() {
    registry::wait_for_scans()
}

/// Runs `f` while this thread holds every live instance (#78): a `process` in `f` skips its block
/// as it does while the main thread services the instance. Only for host tests.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn while_instances_held<R>(f: impl FnOnce() -> R) -> R {
    plugin::while_held(f)
}

/// Runs `f` in each of this thread's passes over the live instances ([`service_requests`], the
/// curve lookup of [`param_to_plain`]) while the pass is open; `None` stops it. Only for host
/// tests.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn on_live_pass(f: Option<Box<dyn FnMut()>>) {
    plugin::on_pass(f)
}

/// The plug-in id and the thread of every instance destroyed so far. Only for host tests.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
#[must_use]
pub fn destroyed_on() -> Vec<(&'static str, std::thread::ThreadId)> {
    plugin::destroyed_on()
}

/// Runs `f` while this thread holds the loaded-module cache lock, as a second plug-in main
/// thread running its own [`shutdown`] does (#235). Only for host tests.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn while_module_cache_held<R>(f: impl FnOnce() -> R) -> R {
    ffi::while_cache_held(f)
}

/// How often a [`shutdown`] call found the loaded-module cache lock held by another thread.
/// Only for host tests.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
#[must_use]
pub fn module_exits_contended() -> usize {
    ffi::exits_contended()
}

/// How many host call trace records were made so far (#651). Only for host tests.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
#[must_use]
pub fn trace_records_made() -> u64 {
    trace::made()
}

/// Restricts scans to the extra folders (the tests' fixture folders). On by default wherever the
/// test hooks are built (#365: a test that named an id no test folder holds had the machine's
/// installed plug-ins loaded into its process): a test that means to scan the machine's plug-in
/// folders (the installed-plug-in smoke test, a registry test) opts in with `false`.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn set_scan_extra_dirs_only(only: bool) {
    registry::set_scan_extra_dirs_only(only)
}

/// Whether scans keep to the extra folders ([`set_scan_extra_dirs_only`]).
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
#[must_use]
pub fn scan_extra_dirs_only() -> bool {
    registry::scan_extra_dirs_only()
}

/// Scans the given folders without touching the cache.
pub fn scan_paths(dirs: &[PathBuf]) -> Vec<Vst3Descriptor> {
    api::scan_paths(dirs)
}

/// The plugins of the last scan, without scanning: `None` until something has scanned.
pub fn cached() -> Option<Vec<Vst3Descriptor>> {
    api::cached()
}

/// Shuts plugin hosting down: runs the module exit of every loaded binary that has no live
/// instance left and was entered on the calling thread or the module thread; later loads fail.
/// Call it on each plug-in main thread (the main thread, and the plug-in host thread, see
/// [`adopt_main_thread`]) once the plugin instances are gone, before the process exits. Without it the exits
/// run from an exit handler, by which time some plugins have already torn down state they need
/// (HALion Sonic crashes in its module exit after it has been used).
pub fn shutdown() {
    api::shutdown()
}

/// How many loaded plug-in binaries have not had their module exit: a live instance or leaked
/// objects kept one running, it was entered on a plug-in main thread that has not called
/// [`shutdown`], or its exit on the module thread did not finish in time. Read it after
/// [`shutdown`] has run on every plug-in main thread: above zero, ending the process normally
/// would run those binaries' static destructors without their module exit, which can hang or
/// crash (issue #104), so the app ends it without exit handlers instead.
#[must_use]
pub fn modules_not_exited() -> usize {
    api::modules_not_exited()
}

/// Makes the calling thread a plug-in main thread, like the thread named `main`: the modules it
/// loads run their entry on it, and their exit when it calls [`shutdown`]. The plug-in host
/// thread (ADR 0018) calls it before it loads anything, so that the module entry, the instances
/// and their editors share one thread.
pub fn adopt_main_thread() {
    api::adopt_main_thread()
}

/// The audio module classes in one `.vst3` bundle or file.
pub fn load_bundle(path: &Path) -> Result<Vec<Vst3Descriptor>, Vst3Error> {
    api::load_bundle(path)
}

/// Creates a plugin by `vst3:<class id>`, prepared for 48 kHz stereo with 1024-frame blocks (like
/// `transit_dsp::create`), with the reason when it fails.
pub fn instantiate(id: &str) -> Result<Box<dyn Plugin>, Vst3Error> {
    api::instantiate(id)
}

/// Like [`instantiate`], but returns the concrete [`Vst3Plugin`] (for its extra methods, such
/// as [`Vst3Plugin::editor_size`]).
pub fn instantiate_plugin(id: &str) -> Result<Vst3Plugin, Vst3Error> {
    registry::instantiate_plugin(id)
}

static OFFLINE_SCOPES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Keeps offline mode on while it lives (see [`offline_scope`]).
#[must_use = "offline mode ends when the scope is dropped"]
pub struct OfflineScope(());

impl Drop for OfflineScope {
    fn drop(&mut self) {
        OFFLINE_SCOPES.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Starts offline mode: every plugin created while any [`OfflineScope`] lives samples all its
/// parameter curves at creation (on the creating thread; not real-time, 257 controller calls per
/// plain-mapped parameter), because an offline render never runs the editor handle's `idle` that
/// samples them lazily. Hold it across the whole render, since the render builds its instances as it
/// starts. The mode is process-wide: a plugin made for live playback meanwhile is merely sampled
/// early.
pub fn offline_scope() -> OfflineScope {
    OFFLINE_SCOPES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    OfflineScope(())
}

pub(crate) fn offline_active() -> bool {
    OFFLINE_SCOPES.load(std::sync::atomic::Ordering::SeqCst) > 0
}

/// Creates a plugin by `vst3:<class id>`; `None` if unknown or it fails to load.
pub fn create(id: &str) -> Option<Box<dyn Plugin>> {
    parse_id(id)?;
    match api::instantiate(id) {
        Ok(p) => Some(p),
        Err(e) => {
            log::warn!("{e}");
            None
        }
    }
}

/// Services what live VST3 plug-ins asked through `IComponentHandler::restartComponent` (audit
/// F08, ADR 0012 G7): `kMidiCCAssignmentChanged` re-reads the `IMidiMapping` table, which the
/// audio side uses from the next controller on; `kLatencyChanged` and `kIoChanged` deactivate and
/// reactivate the component and report the new latency; `kParamValuesChanged` re-reads the values
/// and reports the changed ones like editor edits; `kParamTitlesChanged` re-samples the curves;
/// `kReloadComponent` is logged as unsupported. Call it on the main thread every UI frame (the
/// thread that created the instances; calls on other threads leave their requests alone). Never
/// blocks on the audio thread: a busy instance is serviced by a later call. Editor handles'
/// `idle` services their own instance as well.
pub fn service_requests() -> Serviced {
    let out = api::service_requests();
    // The host call trace (#651) is written here, on the plug-in main thread.
    trace::drain();
    out
}

/// The description of a `vst3:<class id>` plugin. The first call for a type instantiates it once
/// to read its parameters; the result is cached (and leaked, see the crate docs).
pub fn plugin_info(id: &str) -> Option<&'static PluginInfo> {
    api::plugin_info(id)
}

/// The binary plug-in `id` lives in, as the scan or the remembered scans list it, without
/// scanning or loading anything. The plug-in host keys a module's thread on it.
pub fn binary_of(id: &str) -> Option<std::path::PathBuf> {
    api::binary_of(id)
}

/// The other plug-ins the scan or the remembered scans list in the binary plug-in `id` lives in,
/// without scanning or loading anything. The plug-in host keys a module's thread on them too.
#[must_use]
pub fn listed_with(id: &str) -> Vec<String> {
    api::listed_with(id)
}

/// Like [`plugin_info`], but only from the cache: it never instantiates the plug-in, so it never
/// blocks. `None` until some instance of the type has been created.
pub fn cached_info(id: &str) -> Option<&'static PluginInfo> {
    api::cached_info(id)
}

/// The plain value a hosted parameter has at normalized position `normalized` (0..1) on the
/// plug-in's own curve, read from the curve sampled for a live instance of `plugin_id`. `None`
/// when no instance is alive, the parameter is not plain-mapped (stepped or linear) or its curve
/// is not sampled yet: the caller then falls back to its own range mapping. Never calls into the
/// plug-in (the sampled tables are atomics), so it is safe on the UI thread.
pub fn param_to_plain(plugin_id: &str, param_id: &str, normalized: f32) -> Option<f32> {
    api::param_curve(plugin_id, param_id, normalized, true)
}

/// The inverse of [`param_to_plain`]: the normalized position (0..1) of `plain`. Same `None` cases.
pub fn param_to_normalized(plugin_id: &str, param_id: &str, plain: f32) -> Option<f32> {
    api::param_curve(plugin_id, param_id, plain, false)
}

/// Test hook (ADR 0059): native events translation could not place, summed over every instance
/// of this process. An invariant: every translation buffer is sized for all admission permits, so
/// it stays zero; integration tests assert it.
#[cfg(feature = "test-hooks")]
pub static UNTRANSLATED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_parse() {
        let id = "vst3:0123456789ABCDEFfedcba9876543210";
        assert_eq!(parse_id(id), Some([0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0xFE, 0xDC, 0xBA, 0x98, 0x76, 0x54, 0x32, 0x10]));
        assert_eq!(parse_id("vst3:"), None);
        assert_eq!(parse_id("vst3:0123"), None);
        assert_eq!(parse_id("vst3:0123456789ABCDEF0123456789ABCDEG"), None);
        assert_eq!(parse_id("vst3:ééééééééééééééééé"), None);
        assert_eq!(parse_id("VST3:0123456789ABCDEF0123456789ABCDEF"), None);
        assert_eq!(parse_id("clap:x"), None);
        assert_eq!(parse_id("eq_7band"), None);
    }

    #[test]
    fn non_vst3_ids_are_rejected_without_scanning() {
        assert!(create("eq_7band").is_none());
        assert!(create("clap:com.x").is_none());
        assert!(plugin_info("reverb").is_none());
    }

    #[test]
    fn garbage_files_are_errors_not_crashes() {
        set_scan_extra_dirs_only(true);
        let d = transit_test_support::TestDir::new("vst3-garbage");
        let _ = std::fs::remove_dir_all(&d);
        let arch = if cfg!(target_os = "macos") {
            "MacOS"
        } else if cfg!(windows) {
            "x86_64-win"
        } else {
            "x86_64-linux"
        };
        let exe = if cfg!(target_os = "macos") {
            "Bundle"
        } else if cfg!(windows) {
            "Bundle.vst3"
        } else {
            "Bundle.so"
        };
        std::fs::create_dir_all(d.join(format!("Bundle.vst3/Contents/{arch}"))).unwrap();
        std::fs::write(d.join("garbage.vst3"), b"\x7fELF this is not a plugin \x00\x01\x02").unwrap();
        std::fs::write(d.join("empty.vst3"), b"").unwrap();
        std::fs::write(d.join(format!("Bundle.vst3/Contents/{arch}/{exe}")), [0xcf, 0xfa, 0xed, 0xfe, 1, 2, 3]).unwrap();
        std::fs::create_dir_all(d.join("NoBinary.vst3/Contents")).unwrap();
        for f in ["garbage.vst3", "empty.vst3", "Bundle.vst3", "NoBinary.vst3", "missing.vst3"] {
            assert!(load_bundle(&d.join(f)).is_err(), "{f}");
        }
        assert!(scan_paths(&[d.to_path_buf()]).is_empty());
        let missing = "vst3:00000000000000000000000000000000";
        assert!(create(missing).is_none());
        assert!(plugin_info(missing).is_none());
        assert!(instantiate(missing).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    // Unix only: the test points a ".vst3" at a system library through a symlink.
    #[cfg(unix)]
    #[test]
    fn a_real_library_without_the_vst3_export_is_rejected() {
        // A system library loads fine but has no `GetPluginFactory`.
        // (macOS system libraries live only in the dyld shared cache, not as files.)
        let lib = if cfg!(target_os = "macos") {
            None
        } else {
            ["/lib/x86_64-linux-gnu/libz.so.1", "/usr/lib/libz.so.1", "/lib64/libz.so.1"].iter().map(PathBuf::from).find(|p| p.exists())
        };
        let Some(lib) = lib else { return };
        let d = transit_test_support::TestDir::new("vst3-nolib");
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        // Point a single-file ".vst3" at it via a symlink (no copying of binaries).
        std::os::unix::fs::symlink(&lib, d.join("z.vst3")).unwrap();
        let e = load_bundle(&d.join("z.vst3")).unwrap_err();
        assert!(e.to_string().contains("not a VST3 plugin"), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }
}
