//! The process-wide CLAP registry: scan cache, leaked `PluginInfo`s, instantiation.

use crate::ffi::{Bundle, Instance, RawParam};
use crate::plugin::ClapPlugin;
use crate::scan as paths;
use crate::scan_cache;
use crate::{Capability, ClapDescriptor, ClapError, ProbeOutcome, ProbeProblem, parse_id};
use clap_sys::ext::note_ports::{CLAP_NOTE_DIALECT_CLAP, CLAP_NOTE_DIALECT_MIDI, CLAP_NOTE_DIALECT_MIDI_MPE};
use clap_sys::ext::params::{CLAP_PARAM_IS_ENUM, CLAP_PARAM_IS_HIDDEN, CLAP_PARAM_IS_READONLY, CLAP_PARAM_IS_STEPPED};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use transit_dsp::{ParamInfo, Plugin, PluginInfo, Taper, Unit};
use transit_host_common::probe;

/// Most labels read for an enum parameter.
const MAX_CHOICES: f64 = 128.0;

#[derive(Default)]
struct Registry {
    scanned: Option<Vec<ClapDescriptor>>,
    /// While a scan runs: the plugins of the cache file or of the scan before, so that a plugin
    /// can be created without waiting for the scan.
    remembered: Vec<ClapDescriptor>,
    extra_dirs: Vec<PathBuf>,
    /// Folders whose add_search_dir completed while a scan had not published yet.
    refresh_dirs: HashSet<PathBuf>,
    /// Where scans are remembered across runs (see [`scan_cache`]); `None` keeps them in memory only.
    cache_file: Option<PathBuf>,
    /// The program that loads files for scans in a child process (see [`set_scanner`]).
    scanner: Option<PathBuf>,
    /// The files the last scan could not load, with the reason.
    problems: Vec<(PathBuf, String)>,
    /// The last published scan's counts (see [`scan_summary`]).
    summary: Option<scan_cache::ScanSummary>,
    /// One leaked `PluginInfo` per plugin type that was actually instantiated (bounded by the
    /// number of distinct installed plugins).
    infos: HashMap<String, &'static PluginInfo>,
    /// The file entries of the last published listing, with the probe outcomes so far.
    files: Vec<scan_cache::Entry<ClapDescriptor>>,
    /// Bumped at every publication of a listing: a probe pass started on an older listing stops
    /// and never writes into a newer one.
    generation: u64,
    /// Ids that failed to instantiate (not retried every UI frame).
    failed: HashMap<String, ClapError>,
}

fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Registry::default()))
}

fn lock() -> MutexGuard<'static, Registry> {
    registry().lock().unwrap_or_else(PoisonError::into_inner)
}

/// Held for a whole scan, so that scans run one at a time. The registry itself is not locked
/// while plugin files load, so that the UI can ask for [`cached`] and plugin infos meanwhile.
fn scan_lock() -> MutexGuard<'static, ()> {
    SCAN_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

static SCAN_LOCK: Mutex<()> = Mutex::new(());

#[cfg(feature = "test-hooks")]
fn scan_lock_try() -> bool {
    match SCAN_LOCK.try_lock() {
        Ok(_) => true,
        Err(std::sync::TryLockError::Poisoned(_)) => true,
        Err(std::sync::TryLockError::WouldBlock) => false,
    }
}

/// The background scan thread: whether one runs, and whether an explicit full rescan was asked for
/// while it ran. Both change under one lock, so a request is either seen by the thread before it
/// ends or starts a new thread; it is never lost between the two.
struct Background {
    running: bool,
    /// At most one: a full rescan waits for the running scan, repeated requests do not stack.
    pending: bool,
    /// A probe pass is wanted (a listing was published since the last pass started).
    probe: bool,
    /// The thread is probing (ADR 0064, decision 2.4): background work after the listing, which
    /// [`scanning`] does not count.
    probing: bool,
}

static BACKGROUND: Mutex<Background> = Mutex::new(Background { running: false, pending: false, probe: false, probing: false });

/// Held while the cache file is written, so that a probe pass and a listing never interleave
/// their writes.
fn cache_write_lock() -> MutexGuard<'static, ()> {
    static W: Mutex<()> = Mutex::new(());
    W.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Wakes [`wait_for_scans`] when the scan thread ends.
static BACKGROUND_IDLE: std::sync::Condvar = std::sync::Condvar::new();

fn background() -> MutexGuard<'static, Background> {
    BACKGROUND.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Set by [`skip_scan`]: the running scan loads no more files.
static SKIP: AtomicBool = AtomicBool::new(false);

/// The file a scan is loading: its index, the number of files, its path.
fn loading() -> MutexGuard<'static, Option<(usize, usize, PathBuf)>> {
    static L: Mutex<Option<(usize, usize, PathBuf)>> = Mutex::new(None);
    L.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Descriptors of every plugin in one `.clap` file or bundle.
pub fn load_bundle(path: &Path) -> Result<Vec<ClapDescriptor>, ClapError> {
    let b = Bundle::load(path)?;
    Ok(b.descriptors()
        .into_iter()
        .map(|d| ClapDescriptor {
            id: format!("{}{}", crate::ID_PREFIX, d.id),
            category: paths::category_from_features(&d.features),
            is_instrument: paths::is_instrument(&d.features),
            plugin_id: d.id,
            name: d.name,
            vendor: d.vendor,
            version: d.version,
            description: d.description,
            features: d.features,
            path: path.to_path_buf(),
            probe: ProbeOutcome::default(),
        })
        .collect())
}

/// A note port transit can read or feed: one whose dialects include CLAP, MIDI or MIDI MPE (a
/// port that speaks MIDI 2 alone does not count; ADR 0064, decision 2.1).
fn readable(dialects: u32) -> bool {
    dialects & (CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI | CLAP_NOTE_DIALECT_MIDI_MPE) != 0
}

/// Probes one plug-in of a `.clap` (ADR 0064, decision 2.4): created and initialized, its note
/// ports in both directions with their dialects and its audio output port count; destroyed again.
/// The first readable output is the lowest-indexed readable output note port.
pub fn probe_class(path: &Path, plugin_id: &str) -> Result<Capability, ClapError> {
    let inst = Bundle::load(path)?.instantiate(plugin_id)?;
    // A port whose information cannot be read, or a port list this host does not read whole, is
    // no answer: never a "no" that would be kept as one.
    let fail = |m: String| ClapError::Instantiate(plugin_id.to_string(), m);
    let outputs = inst.note_port_dialects(false).map_err(fail)?;
    let inputs = inst.note_port_dialects(true).map_err(fail)?;
    let audio_outputs = inst.audio_port_count(false).map_err(fail)?;
    drop(inst);
    let first_note_output = outputs.into_iter().position(readable).and_then(|i| u32::try_from(i).ok());
    let note_input = inputs.into_iter().any(readable);
    Ok(Capability { note_output: first_note_output.is_some(), note_input, audio_outputs, first_note_output })
}

pub fn probe_reply(file: &Path, plugin_id: &str) -> String {
    scan_cache::enter_child();
    probe::reply(probe_class(file, plugin_id))
}

/// The argument that makes the scan program probe one plug-in: `<program> --probe-clap <file> <id>`.
const PROBE_FLAG: &str = crate::PROBE_FLAG;

pub fn probe_problems() -> Vec<ProbeProblem> {
    probe::problems(lock().scanned.iter().flatten(), |d| (d.path.clone(), d.id.clone(), d.name.clone()))
}

/// Writes a probe outcome into the published list and its file entry as it arrives, unless a newer
/// listing was published meanwhile (its classes are probed by the pass that follows it).
fn publish_probe(generation: u64, path: &Path, d: &ClapDescriptor) {
    let mut r = lock();
    if r.generation != generation {
        return;
    }
    if let Some(found) = r.scanned.iter_mut().flatten().find(|x| x.id == d.id && x.path == path) {
        found.probe = d.probe.clone();
    }
    if let Some(found) = r.files.iter_mut().filter(|f| f.path == path).flat_map(|f| f.plugins.iter_mut()).find(|x| x.id == d.id) {
        found.probe = d.probe.clone();
    }
}

/// Phase two of a scan (ADR 0064, decision 2.4): background work on the scan thread after the
/// listing is published, never holding the scan lock. Each listed plug-in that needs it is probed in
/// a child process of its own, one child at a time, and each outcome is published as it arrives.
/// The pass stops, killing its running child, at a skip, when a full rescan is waiting or when a
/// newer listing was published (the pass that follows it probes that listing). Without a scan
/// program nothing is probed: a plug-in is never created in this process to read its ports.
fn probe_pass() {
    let (generation, mut files, scanner, cache_file) = {
        let r = lock();
        (r.generation, r.files.clone(), r.scanner.clone(), r.cache_file.clone())
    };
    let Some(program) = scanner else { return };
    let stop = || SKIP.load(Ordering::Acquire) || background().pending || lock().generation != generation;
    let host = scan_cache::this_host();
    probe::probe_files(
        &mut files,
        &host,
        |path, d| {
            if stop() {
                return None;
            }
            #[cfg(feature = "test-hooks")]
            run_probe_hook(&d.plugin_id);
            let mut deadline = probe_deadline(&d.plugin_id);
            let answer = scan_cache::probe_in_child(&program, PROBE_FLAG, path, &d.plugin_id, stop, &mut *deadline);
            #[cfg(feature = "test-hooks")]
            if answer.is_some() {
                run_probe_answered_hook(&d.plugin_id);
            }
            answer
        },
        |path, d| {
            publish_probe(generation, path, d);
            persist(generation, cache_file.as_deref());
        },
    );
}

/// Writes the published files, with every probe outcome so far, to the cache file: after each
/// outcome, so that quitting during a long pass keeps what it found (a class not probed yet, or
/// stopped, is written with no outcome and probed again by the next scan). Nothing is written once
/// a newer listing was published (its scan writes the cache).
fn persist(generation: u64, cache_file: Option<&Path>) {
    let Some(f) = cache_file else { return };
    // Taken before the registry lock, as the listing's write takes it after publishing: a write of
    // an older listing cannot land after the newer listing's own.
    let _one_writer = cache_write_lock();
    let files = {
        let r = lock();
        (r.generation == generation).then(|| r.files.clone())
    };
    if let Some(files) = files {
        scan_cache::write(f, &files);
    }
}

/// Asks the scan thread for a probe pass over the listing just published, starting the thread
/// when none runs. Nothing waits for it.
fn request_probe() {
    let mut b = background();
    b.probe = true;
    if b.running {
        return;
    }
    b.running = true;
    b.probing = true;
    drop(b);
    spawn_scan_thread(None);
}

/// A probe child's deadline: [`scan_cache::CHILD_TIMEOUT`] from its start.
fn probe_deadline(_plugin_id: &str) -> Box<dyn scan_cache::Deadline> {
    #[cfg(feature = "test-hooks")]
    if let Some(make) = PROBE_DEADLINE.lock().unwrap_or_else(PoisonError::into_inner).clone() {
        return make(_plugin_id);
    }
    Box::new(scan_cache::Timeout::child())
}

/// Test hook: the probe children's deadline.
#[cfg(feature = "test-hooks")]
static PROBE_DEADLINE: Mutex<Option<std::sync::Arc<dyn Fn(&str) -> Box<dyn scan_cache::Deadline> + Send + Sync>>> = Mutex::new(None);

#[cfg(feature = "test-hooks")]
pub fn set_probe_deadline(make: Option<std::sync::Arc<dyn Fn(&str) -> Box<dyn scan_cache::Deadline> + Send + Sync>>) {
    *PROBE_DEADLINE.lock().unwrap_or_else(PoisonError::into_inner) = make;
}

/// Test hook: runs before each probe child starts.
#[cfg(feature = "test-hooks")]
static PROBE_HOOK: Mutex<Option<std::sync::Arc<dyn Fn(&str) + Send + Sync>>> = Mutex::new(None);

#[cfg(feature = "test-hooks")]
pub fn set_probe_hook(hook: Option<std::sync::Arc<dyn Fn(&str) + Send + Sync>>) {
    *PROBE_HOOK.lock().unwrap_or_else(PoisonError::into_inner) = hook;
}

/// Test hook: runs after a probe child answered (or failed), before its outcome is published.
#[cfg(feature = "test-hooks")]
static PROBE_ANSWERED_HOOK: Mutex<Option<std::sync::Arc<dyn Fn(&str) + Send + Sync>>> = Mutex::new(None);

#[cfg(feature = "test-hooks")]
pub fn set_probe_answered_hook(hook: Option<std::sync::Arc<dyn Fn(&str) + Send + Sync>>) {
    *PROBE_ANSWERED_HOOK.lock().unwrap_or_else(PoisonError::into_inner) = hook;
}

#[cfg(feature = "test-hooks")]
fn run_probe_answered_hook(id: &str) {
    let hook = PROBE_ANSWERED_HOOK.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(h) = hook {
        h(id);
    }
}

#[cfg(feature = "test-hooks")]
fn run_probe_hook(plugin_id: &str) {
    let hook = PROBE_HOOK.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(h) = hook {
        h(plugin_id);
    }
}

/// Scans `dirs` (uncached). Unloadable files are logged and skipped; the first plugin with a
/// given id wins.
pub fn scan_paths(dirs: &[PathBuf]) -> Vec<ClapDescriptor> {
    merge(scan_cache::scan(
        paths::find_bundles(dirs),
        &[],
        paths::bundle_executable,
        |p| Some(load_bundle(p).map_err(|e| e.to_string())),
        |_, _, _| true,
        &scan_cache::this_host(),
    ))
}

/// The plugins of every file, the first plugin with a given id winning, sorted by name.
fn merge(files: Vec<scan_cache::Entry<ClapDescriptor>>) -> Vec<ClapDescriptor> {
    let mut out: Vec<ClapDescriptor> = Vec::new();
    for d in files.into_iter().flat_map(|f| f.plugins) {
        if !out.iter().any(|o| o.id == d.id) {
            out.push(d);
        }
    }
    out.sort_by_key(|d| d.name.to_lowercase());
    out
}

/// Scans the search folders and keeps the result. With `reuse`, files the cache file knows are
/// not loaded again unless they changed; either way the cache file is rewritten.
/// The INFO line a finished scan writes: `plug-in scan finished: format=CLAP plug-ins=42 files=40
/// problems=1 in 3200 ms`.
pub(crate) fn scan_line(format: &str, plugins: usize, files: usize, problems: usize, took: std::time::Duration) -> String {
    format!("plug-in scan finished: format={format} plug-ins={plugins} files={files} problems={problems} in {} ms", took.as_millis())
}

fn scan_now(reuse: bool) -> Vec<ClapDescriptor> {
    let started = std::time::Instant::now();
    let (dirs, mut taken, cache_file, scanner) = {
        let mut r = lock();
        let mut dirs = paths::default_search_paths();
        #[cfg(feature = "test-hooks")]
        if EXTRA_DIRS_ONLY.load(Ordering::Acquire) {
            dirs.clear();
        }
        dirs.extend(r.extra_dirs.iter().cloned());
        // Anything added before this snapshot is covered by the initial scan.
        r.refresh_dirs.clear();
        (dirs, r.extra_dirs.clone(), r.cache_file.clone(), r.scanner.clone())
    };
    let load = |p: &Path| match &scanner {
        // Skip kills a child that is loading; a file loading here has to finish.
        Some(program) => scan_cache::load_in_child(program, SCAN_FLAG, p, || SKIP.load(Ordering::Acquire)),
        None => Some(load_bundle(p).map_err(|e| e.to_string())),
    };
    let known = match &cache_file {
        Some(f) if reuse => scan_cache::read(f),
        _ => Vec::new(),
    };
    if !known.is_empty() {
        lock().remembered = merge(known.clone());
    }
    SKIP.store(false, Ordering::Release);
    let host = scan_cache::this_host();
    let ahead = |i: usize, n: usize, p: &Path| {
        *loading() = Some((i, n, p.to_path_buf()));
        !SKIP.load(Ordering::Acquire)
    };
    let mut files = scan_cache::scan(paths::find_bundles(&dirs), &known, paths::bundle_executable, load, ahead, &host);
    let mut rounds = 0;
    // Every round uses the same loader, cancellation, progress and file-level cache entries.
    // Publish after at most four late rounds even if additions continue. Remaining folders stay
    // registered and are covered by the next explicit rescan (scan() returns this publication).
    loop {
        *loading() = None;
        #[cfg(feature = "test-hooks")]
        run_after_load_hook();
        let mut r = lock();
        let mut late: Vec<PathBuf> = r.extra_dirs.iter().filter(|d| !taken.contains(d) || r.refresh_dirs.contains(*d)).cloned().collect();
        if late.is_empty() || rounds == MAX_LATE_SCAN_ROUNDS {
            let problems: Vec<(PathBuf, String)> = files.iter().filter_map(|f| Some((f.path.clone(), f.error.clone()?))).collect();
            let list = merge(files.clone());
            log::info!("{}", scan_line("CLAP", list.len(), files.len(), problems.len(), started.elapsed()));
            let summary = scan_cache::ScanSummary::of(&files);
            // Remembered failures count too: a cached refusal is reported at every scan (#659).
            if let Some(message) = summary.none_loaded_message("CLAP") {
                log::warn!("{message}");
            }
            r.scanned = Some(list.clone());
            r.problems = problems;
            r.summary = Some(summary);
            r.files = files.clone();
            r.generation += 1;
            // The check and publication share the registry lock: a later add merges into scanned.
            drop(r);
            if let Some(f) = &cache_file {
                let _one_writer = cache_write_lock();
                scan_cache::write(f, &files);
            }
            // The listing is out and the scan is over; each plug-in is probed in the background
            // (ADR 0064, decision 2.4), and nothing waits for it.
            if scanner.is_some() {
                request_probe();
            }
            return list;
        }
        for dir in &late {
            r.refresh_dirs.remove(dir);
        }
        drop(r);
        late.sort();
        late.dedup();
        // Reuse this scan's entries first, then the previous cache, including failed files.
        let mut late_known = files.clone();
        late_known.extend(known.iter().cloned());
        let bundles = paths::find_bundles(&late);
        let added = scan_cache::scan(bundles.clone(), &late_known, paths::bundle_executable, load, ahead, &host);
        // Replace file entries, including failures and skipped files, rather than just merging
        // descriptors: otherwise an updated file can leave stale plugins or duplicate cache rows.
        files.retain(|f| !bundles.contains(&f.path) || added.iter().any(|e| e.path == f.path));
        for entry in added {
            if let Some(previous) = files.iter_mut().find(|f| f.path == entry.path) {
                *previous = entry;
            } else {
                files.push(entry);
            }
        }
        taken.extend(late);
        rounds += 1;
    }
}

/// A stream of folder additions must not keep the scan lock forever.
const MAX_LATE_SCAN_ROUNDS: usize = 4;

/// On by default in a test build (#365): a test never scans the machine's plug-in folders unless
/// it opts in.
#[cfg(feature = "test-hooks")]
static EXTRA_DIRS_ONLY: AtomicBool = AtomicBool::new(true);

#[cfg(feature = "test-hooks")]
pub fn set_scan_extra_dirs_only(only: bool) {
    EXTRA_DIRS_ONLY.store(only, Ordering::Release);
}

#[cfg(feature = "test-hooks")]
pub fn scan_extra_dirs_only() -> bool {
    EXTRA_DIRS_ONLY.load(Ordering::Acquire)
}

/// Test hook: runs after each scan round loads its files and before publication.
#[cfg(feature = "test-hooks")]
static AFTER_LOAD: Mutex<Option<std::sync::Arc<dyn Fn() + Send + Sync>>> = Mutex::new(None);

#[cfg(feature = "test-hooks")]
pub fn set_after_load_hook(hook: Option<std::sync::Arc<dyn Fn() + Send + Sync>>) {
    *AFTER_LOAD.lock().unwrap_or_else(PoisonError::into_inner) = hook;
}

#[cfg(feature = "test-hooks")]
fn run_after_load_hook() {
    let hook = AFTER_LOAD.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(h) = hook {
        h();
    }
}

pub fn scan() -> Vec<ClapDescriptor> {
    let _one_at_a_time = scan_lock();
    cached().unwrap_or_else(|| scan_now(true))
}

pub fn cached() -> Option<Vec<ClapDescriptor>> {
    lock().scanned.clone()
}

pub fn rescan() -> Vec<ClapDescriptor> {
    rescan_with(false)
}

/// Forgets the scan and the failed instances and scans again, reusing the cache file with `reuse`.
fn rescan_with(reuse: bool) -> Vec<ClapDescriptor> {
    let _one_at_a_time = scan_lock();
    {
        let mut r = lock();
        if let Some(before) = r.scanned.take() {
            r.remembered = before;
        }
        r.failed.clear();
    }
    scan_now(reuse)
}

pub fn set_cache_file(file: Option<PathBuf>) {
    lock().cache_file = file;
}

pub fn scan_in_background() {
    if cached().is_none() {
        in_background(
            || {
                scan();
            },
            false,
        );
    }
}

/// Starts a rescan on the scan thread. With `clear_cache` (an explicit "rescan everything": every
/// file is loaded again and the cache is rewritten) a request that arrives while a scan runs is
/// kept and runs once after it, however that scan ends; a second request meanwhile adds nothing.
/// Without it (the scan at launch, which reuses the cache) a request during a scan is dropped:
/// the running scan is that scan.
pub fn rescan_in_background(clear_cache: bool) {
    if clear_cache {
        in_background(|| drop(rescan_with(false)), true);
    } else {
        in_background(|| drop(rescan_with(true)), false);
    }
}

/// Runs `job` on a scan thread, unless one is running already; then a `full` request is queued
/// (and stops a probe pass that runs).
fn in_background(job: fn(), full: bool) {
    {
        let mut b = background();
        if b.running {
            b.pending |= full;
            return;
        }
        b.running = true;
        b.probing = false;
    }
    spawn_scan_thread(Some(job));
}

fn spawn_scan_thread(first: Option<fn()>) {
    if let Err(e) = std::thread::Builder::new().name("clap-scan".into()).spawn(move || scan_thread(first)) {
        log::warn!("clap: no scan thread: {e}");
        let mut b = background();
        b.running = false;
        b.pending = false;
        b.probe = false;
        b.probing = false;
        BACKGROUND_IDLE.notify_all();
    }
}

/// The scan thread: `job` (a listing), then any full rescan that waits, then probe passes while
/// one is wanted. A full rescan requested during a probe pass stops the pass and runs next.
fn scan_thread(mut job: Option<fn()>) {
    loop {
        // A job that panics must not lose the rescan that waits behind it.
        if let Some(j) = job.take()
            && std::panic::catch_unwind(j).is_err()
        {
            log::warn!("clap: a scan failed");
        }
        {
            let mut b = background();
            if b.pending {
                b.pending = false;
                b.probing = false;
                job = Some(|| drop(rescan_with(false)));
                continue;
            }
            if !b.probe {
                b.running = false;
                b.probing = false;
                BACKGROUND_IDLE.notify_all();
                return;
            }
            b.probe = false;
            b.probing = true;
        }
        if std::panic::catch_unwind(probe_pass).is_err() {
            log::warn!("clap: a probe pass failed");
        }
    }
}

/// Test hook: blocks until no scan thread runs and no rescan waits (a rescan that waits keeps the
/// thread running). No clock: the thread wakes this when it ends.
#[cfg(feature = "test-hooks")]
pub fn wait_for_scans() {
    let mut b = background();
    while b.running {
        b = BACKGROUND_IDLE.wait(b).unwrap_or_else(PoisonError::into_inner);
    }
}

pub fn search_dirs() -> (Vec<PathBuf>, Vec<PathBuf>) {
    (paths::default_search_paths(), lock().extra_dirs.clone())
}

pub fn set_extra_dirs(dirs: Vec<PathBuf>) {
    lock().extra_dirs = dirs;
}

/// The argument that makes the scan program load one file: `<program> --scan-clap <file>`.
pub const SCAN_FLAG: &str = "--scan-clap";

pub fn set_scanner(program: Option<PathBuf>) {
    lock().scanner = program;
}

pub fn scan_reply(file: &Path) -> String {
    scan_cache::enter_child();
    scan_cache::reply(load_bundle(file))
}

pub fn progress() -> Option<(usize, usize, PathBuf)> {
    loading().clone()
}

pub fn skip_scan() {
    SKIP.store(true, Ordering::Release);
}

pub fn problems() -> Vec<(PathBuf, String)> {
    lock().problems.clone()
}

pub fn scan_summary() -> Option<scan_cache::ScanSummary> {
    lock().summary.clone()
}

pub fn scanning() -> bool {
    let b = background();
    b.running && !b.probing
}

pub fn probing() -> bool {
    let b = background();
    b.running && (b.probing || b.probe)
}

/// Test hook: whether the scan lock is free right now (a probe pass never holds it).
#[cfg(feature = "test-hooks")]
pub fn scan_lock_is_free() -> bool {
    scan_lock_try()
}

pub fn add_search_dir(dir: &Path) -> usize {
    {
        let mut r = lock();
        if !r.extra_dirs.iter().any(|d| d == dir) {
            r.extra_dirs.push(dir.to_path_buf());
        }
    }
    let found = scan_paths(&[dir.to_path_buf()]);
    let n = found.len();
    let mut r = lock();
    if r.scanned.is_none() {
        r.refresh_dirs.insert(dir.to_path_buf());
    }
    // Not scanned yet: the scan covers this folder again, even if it was in its snapshot.
    if let Some(list) = r.scanned.as_mut() {
        for d in found {
            if !list.iter().any(|o| o.id == d.id) {
                list.push(d);
            }
        }
    }
    n
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn param_info(inst: &Instance, p: &RawParam) -> ParamInfo {
    let stepped = p.flags & CLAP_PARAM_IS_STEPPED != 0;
    let is_enum = p.flags & CLAP_PARAM_IS_ENUM != 0;
    let (mut unit, mut choices): (Unit, &'static [&'static str]) = (Unit::None, &[]);
    if stepped && p.min == 0.0 && p.max == 1.0 && !is_enum {
        unit = Unit::Toggle;
    } else if stepped && p.min == 0.0 && p.max >= 1.0 && p.max <= MAX_CHOICES {
        let labels: Vec<&'static str> =
            (0..=p.max as u32).map(|i| leak(inst.value_text(p.id, f64::from(i)).unwrap_or_else(|| i.to_string()))).collect();
        unit = Unit::Choice;
        choices = Box::leak(labels.into_boxed_slice());
    }
    let name = match (p.module.is_empty(), p.name.is_empty()) {
        (_, true) => format!("Param {}", p.id),
        (true, false) => p.name.clone(),
        (false, false) => format!("{}/{}", p.module, p.name),
    };
    ParamInfo {
        id: leak(p.id.to_string()),
        name: leak(name),
        min: p.min as f32,
        max: p.max as f32,
        default: p.default as f32,
        unit,
        taper: Taper::Linear,
        choices,
        group: leak(p.module.clone()),
        note_labels: None,
    }
}

/// Builds and leaks the `PluginInfo` for one plugin type. Called once per id (cached), outside the registry lock.
pub(crate) fn build_info(d: &ClapDescriptor, inst: &Instance) -> &'static PluginInfo {
    let params: Vec<ParamInfo> =
        inst.params().iter().filter(|p| p.flags & (CLAP_PARAM_IS_HIDDEN | CLAP_PARAM_IS_READONLY) == 0).map(|p| param_info(inst, p)).collect();
    let short: String = d.name.chars().take(8).collect();
    Box::leak(Box::new(PluginInfo {
        id: leak(d.id.clone()),
        name: leak(d.name.clone()),
        short_name: leak(short),
        category: d.category,
        params: Box::leak(params.into_boxed_slice()),
        is_instrument: d.is_instrument,
        audiosuite: false,
        pages: &[],
    }))
}

/// Finds the descriptor, loads its binary and creates an instance plus its (cached) info.
fn instantiate_raw(id: &str) -> Result<(Instance, &'static PluginInfo), ClapError> {
    let plugin_id = parse_id(id).ok_or_else(|| ClapError::NotFound(id.to_string()))?;
    if let Some(error) = lock().failed.get(id) {
        return Err(error.clone());
    }
    let known = {
        let r = lock();
        r.scanned.iter().flatten().chain(&r.remembered).find(|d| d.id == id).cloned()
    };
    let desc = match known {
        Some(d) => d,
        None => scan().into_iter().find(|d| d.id == id).ok_or_else(|| ClapError::NotFound(id.to_string()))?,
    };
    let made = Bundle::load(&desc.path).and_then(|b| b.instantiate(plugin_id));
    let inst = match made {
        Ok(inst) => inst,
        Err(e) => {
            lock().failed.insert(id.to_string(), e.clone());
            return Err(e);
        }
    };
    // The parameter table is read outside the registry lock (issue #56): a large table, or a
    // controller that hangs inside it, must not stall `cached_info` on the UI thread. Two first
    // instances that race both build it; the first insert wins (the other is leaked, once).
    let cached = lock().infos.get(id).copied();
    let info = match cached {
        Some(i) => i,
        None => {
            let built = build_info(&desc, &inst);
            *lock().infos.entry(id.to_string()).or_insert(built)
        }
    };
    Ok((inst, info))
}

pub fn instantiate(id: &str) -> Result<Box<dyn Plugin>, ClapError> {
    let (inst, info) = instantiate_raw(id)?;
    let mut p = ClapPlugin::new(inst, info);
    p.prepare(48_000.0, 1024, 2);
    Ok(Box::new(p))
}

/// The binary plug-in `id` lives in, as the scan or the remembered scans list it, without
/// scanning or loading anything (safe on any thread). `None` for an id no scan has listed.
pub fn binary_of(id: &str) -> Option<PathBuf> {
    let r = lock();
    r.scanned.iter().flatten().chain(&r.remembered).find(|d| d.id == id).map(|d| d.path.clone())
}

/// The other plug-ins the scan or the remembered scans list in the binary plug-in `id` lives in
/// (empty for an id no scan has listed), without scanning or loading anything.
pub fn listed_with(id: &str) -> Vec<String> {
    let r = lock();
    let listed = || r.scanned.iter().flatten().chain(&r.remembered);
    let Some(path) = listed().find(|d| d.id == id).map(|d| &d.path) else { return Vec::new() };
    let mut out: Vec<String> = listed().filter(|d| d.path == *path && d.id != id).map(|d| d.id.clone()).collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Test hook: lists plug-in `id` as living in `path`, as a remembered scan would, without loading
/// anything.
#[cfg(feature = "test-hooks")]
pub fn remember_listing(id: &str, path: &Path) {
    lock().remembered.push(ClapDescriptor {
        id: id.to_owned(),
        plugin_id: parse_id(id).unwrap_or(id).to_owned(),
        name: id.to_owned(),
        vendor: String::new(),
        version: String::new(),
        description: String::new(),
        features: Vec::new(),
        category: paths::category_from_features::<&str>(&[]),
        is_instrument: false,
        path: path.to_path_buf(),
        probe: ProbeOutcome::default(),
    });
}

/// The description of `id` if it is already cached, without instantiating anything (never loads
/// a plug-in binary, so it is safe on the UI thread). `None` for a type not loaded yet.
pub fn cached_info(id: &str) -> Option<&'static PluginInfo> {
    lock().infos.get(id).copied()
}

pub fn plugin_info(id: &str) -> Option<&'static PluginInfo> {
    parse_id(id)?;
    {
        let r = lock();
        if let Some(i) = r.infos.get(id) {
            return Some(*i);
        }
        if r.failed.contains_key(id) {
            return None;
        }
    }
    // Instantiate once to learn the parameters (CLAP exposes them only on an instance).
    instantiate_raw(id).ok().map(|(_, info)| info)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_scan_summary_line_has_counts_and_duration() {
        let took = std::time::Duration::from_millis(3200);
        assert_eq!(scan_line("CLAP", 42, 40, 1, took), "plug-in scan finished: format=CLAP plug-ins=42 files=40 problems=1 in 3200 ms");
    }

    use super::*;

    #[test]
    fn repeated_instantiation_retains_the_original_failure() {
        let id = "clap:issue12.cached-failure";
        let error = ClapError::Instantiate(id.into(), "fixture initialization was refused".into());
        lock().failed.insert(id.into(), error.clone());
        let again = instantiate_raw(id).err();
        lock().failed.remove(id);
        assert_eq!(again, Some(error));
    }
}
