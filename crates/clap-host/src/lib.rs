//! SoundCraft's CLAP plugin host.
//!
//! Scans the standard CLAP folders (plus `CLAP_PATH`), loads `.clap` binaries in-process and
//! exposes each plugin as a [`transit_dsp::Plugin`], so the mix engine treats third-party
//! plugins exactly like the built-in ones. Plugin ids are `clap:<CLAP plugin id>`; parameter ids
//! are the CLAP param ids as decimal strings, with their human names in [`PluginInfo::params`].
//!
//! This host isolates its SDK interface code in `ffi`: `unsafe` is
//! denied crate-wide and allowed only in the private `ffi` module. The public API is safe, returns
//! `Result`/`Option` and never panics. Limits of in-process hosting: a plugin that itself crashes
//! (segfault) takes the process down with it; we cannot sandbox native code.
//!
//! `PluginInfo` must be `&'static`: the registry leaks exactly one `PluginInfo` (with its param
//! table) per plugin *type* the first time that type is instantiated, and caches it. The leak is
//! bounded by the number of distinct installed plugins actually used. Loaded binaries likewise
//! stay mapped for the life of the process.
//!
//! Plugin state (`clap.state`) round-trips through [`Plugin::save_state`] /
//! [`Plugin::load_state`] as an opaque blob. Plugin editors (`clap.gui`, [`Plugin::open_editor`],
//! or [`Plugin::editor`] for a handle usable on the main thread while the instance processes on
//! the audio thread) open embedded in a host window of transit's on Windows and on Linux (X11,
//! issue #147; Wayland sessions through `XWayland`), resized on `request_resize` and closed by its
//! title bar, and as the plugin's own floating window elsewhere or when embedding fails. On Linux
//! the host also offers `clap.timer-support` and `clap.posix-fd-support`, run by the plug-in host
//! thread's run loop (`transit_rt::run_loop`).
//! Parameter changes made in the plugin's GUI arrive as output events while the plugin processes
//! and are reported by the editor's `idle`.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod preset;
pub mod scan;

#[allow(unsafe_code)]
mod ffi;
use transit_host_common::gate;
mod plugin;
mod registry;
use transit_host_common::scan_cache;
mod trace;

pub use plugin::ClapPlugin;
pub use scan_cache::{Deadline, ScanSummary};
pub use transit_host_common::probe::{Capability, ProbeOutcome, ProbeProblem};

use std::path::{Path, PathBuf};
use transit_dsp::{Category, Plugin, PluginInfo};

/// Prefix of every hosted-CLAP plugin id.
pub const ID_PREFIX: &str = "clap:";

/// The CLAP plugin id inside a `clap:<id>` SoundCraft id (`None` for other ids or an empty id).
pub fn parse_id(id: &str) -> Option<&str> {
    id.strip_prefix(ID_PREFIX).filter(|s| !s.is_empty() && !s.contains('\0'))
}

/// One plugin found by a scan.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClapDescriptor {
    /// SoundCraft id: `clap:<plugin_id>`.
    pub id: String,
    /// The CLAP plugin id (reverse-DNS, e.g. `com.vendor.reverb`).
    pub plugin_id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub description: String,
    pub features: Vec<String>,
    pub category: Category,
    pub is_instrument: bool,
    /// The `.clap` file or bundle it lives in.
    pub path: PathBuf,
    /// What the scan's probe of this plug-in found (ADR 0064, decision 2.4): `note_output` (with
    /// the first readable output port's index), `note_input` and `audio_outputs` once a probe
    /// answered; the reason and build when it failed. The probe never changes the fields above.
    #[serde(flatten)]
    pub probe: ProbeOutcome,
}

impl transit_host_common::probe::Probed for ClapDescriptor {
    fn outcome(&self) -> &ProbeOutcome {
        &self.probe
    }
    fn outcome_mut(&mut self) -> &mut ProbeOutcome {
        &mut self.probe
    }
}

/// Why a CLAP operation failed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ClapError {
    #[error("cannot load CLAP plugin {0}: {1}")]
    Load(String, String),
    #[error("no CLAP plugin `{0}`")]
    NotFound(String),
    #[error("cannot create CLAP plugin `{0}`: {1}")]
    Instantiate(String, String),
    #[error("CLAP processing: {0}")]
    Process(String),
    #[error("CLAP plugins are not supported on this platform")]
    Unsupported,
}

mod api {
    pub(crate) use super::plugin::service_requests;
    pub use super::registry::*;
}

/// What one [`crate::service_requests`] call did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Serviced {
    /// Instances deactivated and reactivated for `request_restart`.
    pub restarted: usize,
    /// Restarts waiting for the audio thread to stop processing (done by a later call).
    pub restarts_waiting: usize,
    /// `on_main_thread` callbacks run for plug-ins without an editor.
    pub callbacks: usize,
    /// `params.rescan` requests handled.
    pub rescans: usize,
    /// Restarts the main thread completed itself because no audio callback parked the instance
    /// within `PARK_DEADLINE` (included in `restarted`).
    pub restarted_without_audio: usize,
    /// Restarts whose reactivation the plug-in refused (logged; the slot is silent).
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

/// Every plugin in the standard CLAP folders, `CLAP_PATH` and folders added with
/// [`add_search_dir`]. Scanned on first call (loads each binary's entry, but creates no plugin
/// instances), then cached in memory; with a [`set_cache_file`], only files that are new or
/// changed since an earlier run are loaded. Waits for a scan that is running.
/// Includes at most four rounds of folders added during the scan; any remaining additions stay
/// registered for the next explicit rescan. This bounds publication under continuous additions.
pub fn scan() -> Vec<ClapDescriptor> {
    api::scan()
}

/// Forgets the cached scan (and remembered failures) and scans again, loading every file (the
/// cache file is rewritten, not read).
pub fn rescan() -> Vec<ClapDescriptor> {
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

/// The folders scans look in: the standard ones for this system (with `CLAP_PATH`), then the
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
/// `<program> --scan-clap <file>`; the program then prints [`scan_reply`] and exits.
pub const SCAN_FLAG: &str = "--scan-clap";

/// Makes scans load each plugin file in a child process, `program` --scan-clap `<file>`, rather than in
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

/// The answer of a scan child process (see [`set_scanner`]) for one CLAP file: a line with its
/// plugins or the reason it failed, to print to standard output.
pub fn scan_reply(file: &Path) -> String {
    api::scan_reply(file)
}

/// The arguments that make the scan program probe one plug-in (ADR 0064, decision 2.4):
/// `<program> --probe-clap <file> <plugin id>`; the program then prints [`probe_reply`] and
/// exits. After a scan has listed every file and published the list, each listed plug-in that has
/// no probe outcome yet (or whose probe failed in another app build) is probed in a child of its
/// own, one at a time on the scan thread after [`scanning`] has ended, and each outcome is published
/// as it arrives. Nothing waits for it, and it never holds the lock a scan takes.
pub const PROBE_FLAG: &str = "--probe-clap";

/// The answer of a probe child process for one plug-in of one CLAP file: a line with its note
/// ports in both directions (the first readable output port's index) and its audio output port
/// count, or why they could not be read. The plug-in is created, initialized and destroyed;
/// nothing else runs.
pub fn probe_reply(file: &Path, plugin_id: &str) -> String {
    api::probe_reply(file, plugin_id)
}

/// The plug-ins of the last scan whose probe failed, with the reason and the build that tried it,
/// for the diagnostics report. Such a plug-in keeps its listing and its category-based placement.
pub fn probe_problems() -> Vec<ProbeProblem> {
    api::probe_problems()
}

/// Replaces the probe children's timeout (one per probe, made when it starts) with `make(plugin
/// id)`. Only for scan tests, which decide the moment themselves. `None` restores the timeout.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn set_probe_deadline(make: Option<std::sync::Arc<dyn Fn(&str) -> Box<dyn Deadline> + Send + Sync>>) {
    registry::set_probe_deadline(make)
}

/// Runs `hook(plugin id)` before each probe child starts. Only for scan tests.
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

/// Runs `f` in each of this thread's [`service_requests`] passes over the live instances while the
/// pass is open; `None` stops it. Only for host tests.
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

/// The parameter values live instances' plug-ins reported through their output events and the
/// host queued for the session's edit path (ADR 0064 HM1), without taking them. Only for host
/// tests.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn queued_edits() -> Vec<(u32, f64)> {
    plugin::queued_edits()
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
pub fn scan_paths(dirs: &[PathBuf]) -> Vec<ClapDescriptor> {
    api::scan_paths(dirs)
}

/// The plugins of the last scan, without scanning: `None` until something has scanned.
pub fn cached() -> Option<Vec<ClapDescriptor>> {
    api::cached()
}

/// The plugins in one `.clap` file or bundle.
pub fn load_bundle(path: &Path) -> Result<Vec<ClapDescriptor>, ClapError> {
    api::load_bundle(path)
}

/// Creates a plugin by `clap:<id>`, prepared for 48 kHz stereo with 1024-frame blocks (like
/// `transit_dsp::create`), with the reason when it fails.
pub fn instantiate(id: &str) -> Result<Box<dyn Plugin>, ClapError> {
    api::instantiate(id)
}

/// Creates a plugin by `clap:<id>`; `None` if unknown or it fails to load.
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

/// Services what live CLAP plug-ins asked of the host (audit F08, ADR 0012 G7): `request_restart`
/// (deactivate and reactivate, then the new latency is reported), `request_callback` for plug-ins
/// without an editor, and `params.rescan`. Call it on the main thread every UI frame (the thread
/// that created the instances; calls on other threads leave their requests alone). Restarting an
/// instance that is processing takes two calls: the first asks the audio thread to stop
/// processing it (one block), a later one restarts it. Never blocks on the audio thread.
/// `request_process` and `params.request_flush` need no call: the audio side wakes the plug-in.
/// Editor handles' `idle` services their own instance as well.
pub fn service_requests() -> Serviced {
    let out = api::service_requests();
    // The host call trace (#651) is written here, on the plug-in main thread.
    trace::drain();
    out
}

/// The description of a `clap:<id>` plugin. The first call for a type instantiates it once to
/// read its parameters; the result is cached (and leaked, see the crate docs).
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

/// Lists plug-in `id` as living in the binary `path`, as a remembered scan would, without loading
/// anything ([`binary_of`] then names it). Only for host tests.
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub fn remember_listing(id: &str, path: &Path) {
    registry::remember_listing(id, path)
}

/// Like [`plugin_info`], but only from the cache: it never instantiates the plug-in, so it never
/// blocks. `None` until some instance of the type has been created.
pub fn cached_info(id: &str) -> Option<&'static PluginInfo> {
    api::cached_info(id)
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
        assert_eq!(parse_id("clap:com.u-he.diva"), Some("com.u-he.diva"));
        assert_eq!(parse_id("clap:"), None);
        assert_eq!(parse_id("eq_7band"), None);
        assert_eq!(parse_id("CLAP:x"), None);
        assert_eq!(parse_id("clap:a\0b"), None);
    }

    #[test]
    fn non_clap_ids_are_rejected_without_scanning() {
        assert!(create("eq_7band").is_none());
        assert!(plugin_info("reverb").is_none());
    }

    #[test]
    fn garbage_files_are_errors_not_crashes() {
        set_scan_extra_dirs_only(true);
        let d = transit_test_support::TestDir::new("clap-garbage");
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("Bundle.clap/Contents/MacOS")).unwrap();
        std::fs::write(d.join("garbage.clap"), b"\x7fELF this is not a plugin \x00\x01\x02").unwrap();
        std::fs::write(d.join("empty.clap"), b"").unwrap();
        std::fs::write(d.join("Bundle.clap/Contents/MacOS/Bundle"), [0xcf, 0xfa, 0xed, 0xfe, 1, 2, 3]).unwrap();
        for f in ["garbage.clap", "empty.clap", "Bundle.clap", "missing.clap"] {
            assert!(load_bundle(&d.join(f)).is_err(), "{f}");
        }
        assert!(scan_paths(&[d.to_path_buf()]).is_empty());
        assert!(create("clap:does.not.exist").is_none());
        assert!(plugin_info("clap:does.not.exist").is_none());
        assert!(instantiate("clap:does.not.exist").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
