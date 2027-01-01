//! Loading and unloading plug-in binaries: the module entry and exit, the module thread, and the factory.

use super::*;

// ---- loaded binaries -----------------------------------------------------------------------

/// One class as reported by the factory.
#[derive(Debug, Clone)]
pub(crate) struct RawClass {
    pub cid: [u8; 16],
    pub category: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub sdk_version: String,
    pub sub_categories: String,
}

/// A loaded VST3 binary and its plugin factory. Loaded binaries are cached for the life of the
/// process (see [`Bundle::load`]): plugin code must never be unmapped while an instance may run,
/// and VST3 modules are not required to support being re-entered after their exit function, which
/// therefore runs once, at process exit (see [`exit_modules`]).
pub(crate) struct Bundle {
    factory: ComPtr<sb::IPluginFactory>,
    /// The module exit matching the entry that ran at load (`bundleExit`, `ExitDll`, `ModuleExit`).
    exit: Option<ModuleExit>,
    /// The thread that ran the module entry, and so must run the exit.
    entered_on: EntryThread,
    /// Set when plugin objects were leaked on purpose (see [`EditorLink::kill`]): the module exit
    /// must not run while any of its objects are alive.
    leaked: AtomicBool,
    /// The binary that was opened, and its identity then (see [`identity`]).
    exe: PathBuf,
    identity: Option<Identity>,
    // Never closed: code stays mapped for the process lifetime, even after the module exit.
    _lib: ManuallyDrop<libloading::Library>,
}

/// Size, modification time and, on Unix, the device and inode of a binary: a file rewritten in
/// place or renamed over the one loaded before changes at least one of them.
type Identity = (u64, std::time::SystemTime, u64, u64);

fn identity(exe: &Path) -> Option<Identity> {
    let m = std::fs::metadata(exe).ok()?;
    #[cfg(unix)]
    let (dev, ino) = {
        use std::os::unix::fs::MetadataExt as _;
        (m.dev(), m.ino())
    };
    // Windows refuses to write a loaded DLL in place; size and time cover a rename-over.
    #[cfg(not(unix))]
    let (dev, ino) = (0, 0);
    Some((m.len(), m.modified().ok()?, dev, ino))
}

/// Loaded binaries, oldest first (module exits run newest first, the reverse of loading).
fn loaded() -> &'static Mutex<Vec<(PathBuf, Arc<Bundle>)>> {
    static L: OnceLock<Mutex<Vec<(PathBuf, Arc<Bundle>)>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(Vec::new()))
}

/// Binaries whose module entry runs now, outside the [`loaded`] lock (K38): a module entry that
/// hangs holds back only later loads of the same binary, not every VST3 load.
fn opening() -> &'static (Mutex<Vec<PathBuf>>, Condvar) {
    static O: OnceLock<(Mutex<Vec<PathBuf>>, Condvar)> = OnceLock::new();
    O.get_or_init(|| (Mutex::new(Vec::new()), Condvar::new()))
}

/// This thread's claim on opening one binary ([`opening`]); dropping it lets other loaders of
/// that binary find it in the cache (or open it themselves if this load failed).
struct Opening<'a>(&'a Path);

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        let (list, done) = opening();
        list.lock().unwrap_or_else(PoisonError::into_inner).retain(|p| p != self.0);
        done.notify_all();
    }
}

/// Set once the module exits have run: loading another module after that is refused.
static MODULES_EXITED: AtomicBool = AtomicBool::new(false);

/// Modules taken out of the cache for an exit on the module thread that did not finish in time
/// (see [`exit_modules`]): their exit may never have run.
static EXITS_UNFINISHED: AtomicUsize = AtomicUsize::new(0);

/// How often [`exit_modules`] found the cache lock held by another thread (#235). Read by tests.
static EXIT_CONTENDED: AtomicUsize = AtomicUsize::new(0);

/// Runs `f` while this thread holds the loaded-module cache lock, as another plug-in main
/// thread's [`exit_modules`] or a load holds it. Only for host tests.
#[cfg(feature = "test-hooks")]
pub(crate) fn while_cache_held<R>(f: impl FnOnce() -> R) -> R {
    let _cache = loaded().lock().unwrap_or_else(PoisonError::into_inner);
    f()
}

/// How often a module exit call found the cache lock held (see [`EXIT_CONTENDED`]).
#[cfg(feature = "test-hooks")]
pub(crate) fn exits_contended() -> usize {
    EXIT_CONTENDED.load(Ordering::Acquire)
}

/// Where a module's entry ran. Its exit must run on the same thread: Qt-based modules tie their
/// application object to it (Native Instruments' Massive X crashes in `bundleExit` on another
/// thread). Modules wanted on a plug-in main thread (the thread named `main`, or one that called
/// [`adopt_main_thread`], the host thread of ADR 0018) are entered there; any other thread's
/// requests go to the module thread, because the asking thread may be gone by the time the
/// process exits.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryThread {
    /// A plug-in main thread, by its OS id ([`os_thread`]).
    Here(usize),
    Modules,
}

thread_local! {
    /// This thread called [`adopt_main_thread`]. `const`-initialized and without a destructor.
    static ADOPTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Makes the calling thread a plug-in main thread for module entry and exit (see [`EntryThread`]).
pub(crate) fn adopt_main_thread() {
    ADOPTED.with(|a| a.set(true));
}

/// Whether this is a plug-in main thread. Not for exit handlers, where `std::thread::current`
/// panics (its thread-local data is gone by then): compare [`os_thread`] with a bundle's
/// [`EntryThread::Here`] there.
fn on_main_thread() -> bool {
    ADOPTED.with(std::cell::Cell::get) || std::thread::current().name() == Some("main")
}

/// The OS id of the calling thread, which (unlike `std::thread::current`) exit handlers can use.
fn os_thread() -> usize {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn pthread_self() -> usize;
        }
        // SAFETY: `pthread_self` takes no arguments and cannot fail; `pthread_t` is an integer or
        // a pointer of pointer size on the Unix systems SoundCraft builds for.
        unsafe { pthread_self() }
    }
    #[cfg(windows)]
    {
        // SAFETY: `GetCurrentThreadId` takes no arguments and cannot fail.
        unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() as usize }
    }
}

type Job = Box<dyn FnOnce() + Send>;

/// The module thread (started on first use): it runs jobs until the process exits.
fn module_thread() -> Option<&'static mpsc::Sender<Job>> {
    static TX: OnceLock<Option<mpsc::Sender<Job>>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        let spawned = std::thread::Builder::new().name("vst3-modules".into()).spawn(move || {
            while let Ok(job) = rx.recv() {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
            }
        });
        spawned.ok().map(|_| tx)
    })
    .as_ref()
}

/// Runs `f` on the module thread and waits for its result (at most `timeout`, when given).
fn on_module_thread<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static, timeout: Option<Duration>) -> Option<R> {
    let (rtx, rrx) = mpsc::sync_channel(1);
    module_thread()?
        .send(Box::new(move || {
            let _ = rtx.send(f());
        }))
        .ok()?;
    match timeout {
        Some(t) => rrx.recv_timeout(t).ok(),
        None => rrx.recv().ok(),
    }
}

type GetFactory = unsafe extern "system" fn() -> *mut sb::IPluginFactory;
/// `bundleExit` (macOS), `ExitDll` (Windows) or `ModuleExit` (Linux/BSD). `extern "system"` is the
/// C ABI everywhere except 32-bit Windows, where it is the `PLUGIN_API` (stdcall) `ExitDll` uses.
type ModuleExit = unsafe extern "system" fn() -> bool;

#[cfg(target_os = "macos")]
mod cf {
    use std::ffi::c_void;
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        pub fn CFURLCreateFromFileSystemRepresentation(alloc: *const c_void, buf: *const u8, len: isize, is_dir: u8) -> *const c_void;
        pub fn CFBundleCreate(alloc: *const c_void, url: *const c_void) -> *mut c_void;
        pub fn CFRelease(cf: *const c_void);
    }
}

/// Opens the shared library and runs the platform module entry (`bundleEntry` with a
/// `CFBundleRef` on macOS, `InitDll` on Windows, `ModuleEntry` with the `dlopen` handle on Linux).
/// Also returns the matching module exit, when the entry ran and the module exports one.
fn open_library(bundle: &Path, exe: &Path) -> Result<(libloading::Library, Option<ModuleExit>), String> {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use libloading::os::unix::{Library as UnixLib, RTLD_LOCAL, RTLD_NOW};
        // SAFETY: loading a shared library runs its static initialisers. That is inherent to
        // hosting plugins; we only load files found in VST3 plugin folders or named explicitly.
        let lib = unsafe { UnixLib::open(Some(exe), RTLD_NOW | RTLD_LOCAL) }.map_err(|e| e.to_string())?;
        type ModuleEntry = unsafe extern "C" fn(*mut c_void) -> bool;
        // SAFETY: `ModuleEntry` is the VST3-mandated Linux entry with this signature.
        let entry = unsafe { lib.get::<ModuleEntry>(b"ModuleEntry\0") }.ok().map(|s| *s);
        let raw = lib.into_raw();
        // SAFETY: `raw` is the handle we just took out of `lib`; it is rewrapped right away.
        let lib = unsafe { UnixLib::from_raw(raw) };
        let mut exit = None;
        if let Some(f) = entry {
            // SAFETY: called once, with the module's own `dlopen` handle, as the spec requires.
            if !unsafe { f(raw) } {
                return Err("ModuleEntry failed".into());
            }
            // SAFETY: `ModuleExit` is the VST3-mandated Linux exit with this signature; the
            // pointer stays valid because loaded modules are never unmapped.
            exit = unsafe { lib.get::<ModuleExit>(b"ModuleExit\0") }.ok().map(|s| *s);
        }
        let _ = bundle;
        Ok((lib.into(), exit))
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    {
        // SAFETY: loading a shared library runs its static initialisers. That is inherent to
        // hosting plugins; we only load files found in VST3 plugin folders or named explicitly.
        let lib = unsafe { libloading::Library::new(exe) }.map_err(|e| e.to_string())?;
        let mut exit: Option<ModuleExit> = None;
        #[cfg(windows)]
        {
            let _ = bundle;
            type InitDll = unsafe extern "system" fn() -> bool;
            // SAFETY: `InitDll` is the VST3-mandated Windows entry with this signature.
            if let Ok(f) = unsafe { lib.get::<InitDll>(b"InitDll\0") } {
                // SAFETY: called once after loading, as the spec requires.
                if !unsafe { f() } {
                    return Err("InitDll failed".into());
                }
                // SAFETY: `ExitDll` is the VST3-mandated Windows exit with this signature; the
                // pointer stays valid because loaded modules are never unmapped.
                exit = unsafe { lib.get::<ModuleExit>(b"ExitDll\0") }.ok().map(|s| *s);
            }
        }
        #[cfg(target_os = "macos")]
        {
            type BundleEntry = unsafe extern "C" fn(*mut c_void) -> bool;
            // SAFETY: `bundleEntry`/`BundleEntry` is the VST3-mandated macOS entry with this signature.
            let entry = unsafe { lib.get::<BundleEntry>(b"bundleEntry\0") }
                .or_else(|_| {
                    // SAFETY: as above (older SDKs export the capitalised name).
                    unsafe { lib.get::<BundleEntry>(b"BundleEntry\0") }
                })
                .ok()
                .map(|s| *s);
            if let Some(f) = entry
                && bundle.is_dir()
            {
                use std::os::unix::ffi::OsStrExt;
                let bytes = bundle.as_os_str().as_bytes();
                let len = isize::try_from(bytes.len()).map_err(|_| "path too long".to_string())?;
                // SAFETY: `bytes` is a valid buffer of `len` bytes for the duration of the call;
                // a null allocator means the default one.
                let url = unsafe { cf::CFURLCreateFromFileSystemRepresentation(std::ptr::null(), bytes.as_ptr(), len, 1) };
                if url.is_null() {
                    return Err("cannot make a CFURL for the bundle".into());
                }
                // SAFETY: `url` is a valid CFURL created above.
                let cfbundle = unsafe { cf::CFBundleCreate(std::ptr::null(), url) };
                // SAFETY: we own `url` (Create rule) and no longer need it.
                unsafe { cf::CFRelease(url) };
                if cfbundle.is_null() {
                    return Err("not a loadable bundle".into());
                }
                // SAFETY: called once with a valid CFBundleRef. The bundle ref is intentionally
                // kept (never released): the module may hold on to it for its whole life, and
                // loaded modules are never unloaded.
                if !unsafe { f(cfbundle) } {
                    return Err("bundleEntry failed".into());
                }
                // SAFETY: `bundleExit`/`BundleExit` is the VST3-mandated macOS exit with this
                // signature; the pointer stays valid because loaded modules are never unmapped.
                exit = unsafe { lib.get::<ModuleExit>(b"bundleExit\0") }
                    .or_else(|_| {
                        // SAFETY: as above (older SDKs export the capitalised name).
                        unsafe { lib.get::<ModuleExit>(b"BundleExit\0") }
                    })
                    .ok()
                    .map(|s| *s);
            }
        }
        Ok((lib, exit))
    }
}

/// Runs the module exits at process exit, newest module first, each on the thread that ran its
/// entry. VST3 modules expect their exit before their static destructors run, and some crash in
/// those destructors without it (seen with Steinberg's HALion Sonic, after a plain scan). A module
/// with a live instance or leaked objects keeps running and is not exited, and so is one entered
/// on another plug-in main thread than the calling one (that thread's own call exits it). The
/// first call refuses later loads.
///
/// Host threads shut down in parallel (`Host::shutdown`), so two calls can meet at the cache lock
/// (#235). A call that finds it held waits for it, up to [`EXIT_LOCK_WAIT`], instead of skipping
/// the modules it entered: every holder keeps the lock only to look up, add or take out cache
/// entries, never across plug-in code (module entries and exits run outside it, K38), so the wait
/// is short unless the holder died with it.
pub(crate) fn exit_modules() {
    exit_modules_within(EXIT_LOCK_WAIT);
}

/// How long a module exit call waits for the cache lock (#235): the stuck-call bound of the
/// module-thread exits below.
const EXIT_LOCK_WAIT: Duration = Duration::from_secs(5);

/// [`exit_modules`], waiting at most `wait` for the cache lock. The exit handler does not wait:
/// by then the process exit may have ended a thread that held the lock.
fn exit_modules_within(wait: Duration) {
    // Later loads are refused. A later call (another main thread, or the exit handler) still
    // exits what is left that it may: each bundle is exited at most once, it leaves the cache.
    MODULES_EXITED.store(true, Ordering::Release);
    let deadline = std::time::Instant::now() + wait;
    let mut cache = loop {
        match loaded().try_lock() {
            Ok(g) => break g,
            Err(TryLockError::Poisoned(p)) => break p.into_inner(),
            // Another thread holds it (its own exit, or a load): wait for it, bounded. Past the
            // bound every module is left as it is and counts as not exited.
            Err(TryLockError::WouldBlock) => {
                EXIT_CONTENDED.fetch_add(1, Ordering::AcqRel);
                if std::time::Instant::now() >= deadline {
                    return;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    };
    let me = EntryThread::Here(os_thread());
    let (mut kept, mut here, mut there) = (Vec::new(), Vec::new(), Vec::new());
    while let Some((path, b)) = cache.pop() {
        if b.leaked.load(Ordering::Acquire) || (b.entered_on != EntryThread::Modules && b.entered_on != me) {
            kept.push((path, b));
            continue;
        }
        match Arc::try_unwrap(b) {
            Ok(bundle) if bundle.entered_on == me => here.push(bundle),
            Ok(bundle) => there.push(bundle),
            Err(b) => kept.push((path, b)),
        }
    }
    kept.reverse();
    *cache = kept;
    drop(cache);
    here.into_iter().for_each(Bundle::exit);
    if !there.is_empty() {
        // Bounded: a module thread stuck inside a plugin must not hang the process exit.
        let count = there.len();
        if on_module_thread(move || there.into_iter().for_each(Bundle::exit), Some(Duration::from_secs(5))).is_none() {
            EXITS_UNFINISHED.fetch_add(count, Ordering::AcqRel);
        }
    }
}

/// Modules loaded and not exited: those still in the cache (a live instance, leaked objects, or
/// entered on a plug-in main thread that has not called [`exit_modules`]), those whose module entry
/// is still running (a load on a wedged host thread, outside the cache lock, K38), plus those whose
/// exit on the module thread did not finish in time. A lock that is busy counts as one. After
/// every plug-in main thread has shut down, anything above zero is a module whose static
/// destructors would run at process exit without its module exit (issue #104).
pub(crate) fn modules_not_exited() -> usize {
    let cached = match loaded().try_lock() {
        Ok(g) => g.len(),
        Err(TryLockError::Poisoned(p)) => p.into_inner().len(),
        Err(TryLockError::WouldBlock) => 1,
    };
    let entering = match opening().0.try_lock() {
        Ok(g) => g.len(),
        Err(TryLockError::Poisoned(p)) => p.into_inner().len(),
        Err(TryLockError::WouldBlock) => 1,
    };
    cached + entering + EXITS_UNFINISHED.load(Ordering::Acquire)
}

/// Registers [`exit_modules`] to run at process exit. Exit handlers run in reverse order of
/// registration, C++ static destructors included, so registering again after each module load
/// puts the exits ahead of the destructors of every module loaded so far.
fn register_exit_hook() {
    unsafe extern "C" {
        fn atexit(f: extern "C" fn()) -> c_int;
    }
    extern "C" fn hook() {
        // Nothing may unwind out of an exit handler.
        let _ = std::panic::catch_unwind(|| exit_modules_within(Duration::ZERO));
    }
    // SAFETY: `atexit` is the C library function with this signature; `hook` is a plain function
    // of this binary, so it lives as long as the process.
    if unsafe { atexit(hook) } != 0 {
        log::warn!("vst3: cannot register the module exit handler");
    }
}

impl Bundle {
    /// Loads (once per path, then cached for the life of the process) a `.vst3`.
    ///
    /// The module entry and `GetPluginFactory` run without the cache lock (K38): a module entry
    /// that never returns blocks later loads of the same binary only, which wait for it; other
    /// binaries load meanwhile. The bundle is cached under the lock once it is open.
    ///
    /// A binary that changed on disk since it loaded is refused, never served from the cache:
    /// written over in place, the cached code is no longer what the file holds; renamed over, the
    /// library loader hands back the old code for the same path while it stays loaded.
    pub fn load(path: &Path) -> Result<Arc<Bundle>, Vst3Error> {
        let err = |m: &str| Vst3Error::Load(path.display().to_string(), m.to_string());
        let cached = || loaded().lock().unwrap_or_else(PoisonError::into_inner).iter().find(|(p, _)| p == path).map(|(_, b)| b.clone());
        // Claim the binary (`Ok`), or wait for the thread that is opening it and take its result
        // from the cache (`Err`).
        let claim = {
            let (list, done) = opening();
            let mut list = list.lock().unwrap_or_else(PoisonError::into_inner);
            loop {
                if let Some(b) = cached() {
                    break Err(b);
                }
                if MODULES_EXITED.load(Ordering::Acquire) {
                    return Err(err("plugin hosting has shut down"));
                }
                if !list.iter().any(|p| p == path) {
                    list.push(path.to_path_buf());
                    break Ok(Opening(path));
                }
                list = done.wait(list).unwrap_or_else(PoisonError::into_inner);
            }
        };
        let claim = match claim {
            Ok(claim) => claim,
            // Every cached result, also one another thread opened while this one waited, is
            // checked here, outside every lock: a stalled file system must not hold up other loads.
            Err(b) if b.identity == identity(&b.exe) => return Ok(b),
            Err(_) => return Err(err("changed on disk or was removed since transit loaded it; restart transit to load it again")),
        };
        let b = if on_main_thread() {
            Bundle::open(path, EntryThread::Here(os_thread()))?
        } else {
            let p = path.to_path_buf();
            on_module_thread(move || Bundle::open(&p, EntryThread::Modules), None).ok_or_else(|| err("the module thread is not running"))??
        };
        let b = Arc::new(b);
        loaded().lock().unwrap_or_else(PoisonError::into_inner).push((path.to_path_buf(), b.clone()));
        // After every new module, so that the exits run before its static destructors.
        register_exit_hook();
        drop(claim);
        // Entered while the module exits ran: it stays cached, so a later exit call on its entry
        // thread (the host thread's shutdown job, or the exit handler for a module-thread entry)
        // still balances its entry; on a host thread that is wedged at shutdown it is leaked,
        // never exited on another thread. Hosting is over either way.
        if MODULES_EXITED.load(Ordering::Acquire) {
            return Err(err("plugin hosting has shut down"));
        }
        Ok(b)
    }

    fn open(path: &Path, entered_on: EntryThread) -> Result<Bundle, Vst3Error> {
        let err = |m: String| Vst3Error::Load(path.display().to_string(), m);
        let exe = scan::bundle_binary(path).ok_or_else(|| err("no loadable binary".into()))?;
        // Read before the library loads: a file that changes meanwhile then reads as changed.
        let identity = identity(&exe);
        let (lib, exit) = open_library(path, &exe).map_err(err)?;
        // The module entry ran: balance it before giving up on the module.
        let fail = |m: String| {
            if let Some(f) = exit {
                // SAFETY: balanced with the entry that ran in `open_library`; no plugin object exists.
                unsafe { f() };
            }
            err(m)
        };
        // SAFETY: `GetPluginFactory` is the VST3-mandated export with this signature.
        let get = match unsafe { lib.get::<GetFactory>(b"GetPluginFactory\0") } {
            Ok(sym) => *sym,
            Err(e) => return Err(fail(format!("not a VST3 plugin: {e}"))),
        };
        // SAFETY: the module is loaded and its entry function (if any) has run.
        let raw = unsafe { get() };
        // SAFETY: a non-null result is a factory pointer with one reference owned by the caller
        // (VST3 contract), which the `ComPtr` takes over.
        let factory = unsafe { ComPtr::from_raw(raw) }.ok_or_else(|| fail("GetPluginFactory returned null".into()))?;
        Ok(Bundle { factory, exit, entered_on, leaked: AtomicBool::new(false), exe, identity, _lib: ManuallyDrop::new(lib) })
    }

    /// Releases the factory, then runs the module exit, as the VST3 SDK's own host does.
    fn exit(self) {
        let Bundle { factory, exit, .. } = self;
        drop(factory);
        if let Some(f) = exit {
            // SAFETY: balanced with the entry that ran when the module was loaded; called once
            // (`self` is consumed), after every instance is gone (each holds an `Arc` to the
            // bundle) and the factory released. The code stays mapped (`_lib` is never closed).
            unsafe { f() };
        }
    }

    /// Plugin objects of this module were leaked on purpose: never run its module exit.
    pub fn mark_leaked(&self) {
        self.leaked.store(true, Ordering::Release);
    }

    /// The vendor from the factory info (fallback for classes without one).
    fn factory_vendor(&self) -> String {
        // SAFETY: `PFactoryInfo` is plain data (char arrays and an int); all-zero is valid.
        let mut info: sb::PFactoryInfo = unsafe { std::mem::zeroed() };
        // SAFETY: valid factory; `info` is a writable struct of the right type.
        if ok(unsafe { self.factory.getFactoryInfo(&mut info) }) { read_c8(&info.vendor) } else { String::new() }
    }

    /// Every class this binary exports.
    pub fn classes(&self) -> Vec<RawClass> {
        // SAFETY: valid factory.
        let n = unsafe { self.factory.countClasses() }.clamp(0, MAX_CLASSES);
        let f2 = self.factory.cast::<sb::IPluginFactory2>();
        let vendor = self.factory_vendor();
        let mut out = Vec::new();
        for i in 0..n {
            if let Some(f2) = &f2 {
                // SAFETY: plain data; all-zero is valid.
                let mut c: sb::PClassInfo2 = unsafe { std::mem::zeroed() };
                // SAFETY: index below the count; `c` is writable.
                if ok(unsafe { f2.getClassInfo2(i, &mut c) }) {
                    let v = read_c8(&c.vendor);
                    out.push(RawClass {
                        cid: tuid_bytes(&c.cid),
                        category: read_c8(&c.category),
                        name: read_c8(&c.name),
                        vendor: if v.is_empty() { vendor.clone() } else { v },
                        version: read_c8(&c.version),
                        sdk_version: read_c8(&c.sdkVersion),
                        sub_categories: read_c8(&c.subCategories),
                    });
                    continue;
                }
            }
            // SAFETY: plain data; all-zero is valid.
            let mut c: sb::PClassInfo = unsafe { std::mem::zeroed() };
            // SAFETY: index below the count; `c` is writable.
            if ok(unsafe { self.factory.getClassInfo(i, &mut c) }) {
                out.push(RawClass {
                    cid: tuid_bytes(&c.cid),
                    category: read_c8(&c.category),
                    name: read_c8(&c.name),
                    vendor: vendor.clone(),
                    version: String::new(),
                    sdk_version: String::new(),
                    sub_categories: String::new(),
                });
            }
        }
        out
    }

    /// Creates an object of class `cid` and queries interface `I` on it.
    pub(super) fn create<I: Interface>(&self, cid: &[u8; 16]) -> Option<ComPtr<I>> {
        let mut obj: *mut c_void = std::ptr::null_mut();
        let iid = I::IID;
        // SAFETY: valid factory; `cid` and `iid` point to 16 readable bytes each (VST3 passes TUIDs
        // as `FIDString`); `obj` is writable.
        let r = unsafe { self.factory.createInstance(cid.as_ptr().cast::<c_char>(), iid.as_ptr().cast::<c_char>(), &mut obj) };
        if !ok(r) {
            return None;
        }
        // SAFETY: on success `obj` holds an `I` pointer with one reference owned by us.
        unsafe { ComPtr::from_raw(obj.cast::<I>()) }
    }

    /// Creates, initialises and wires up one plugin instance.
    pub fn instantiate(self: &Arc<Self>, cid: &[u8; 16]) -> Result<Instance, Vst3Error> {
        let name = hex(cid);
        let err = |m: &str| Vst3Error::Instantiate(name.clone(), m.to_string());
        let host = ComWrapper::new(HostContext::default());
        let host_unknown = host.as_com_ref::<sv::IHostApplication>().ok_or_else(|| err("host context"))?.upcast::<FUnknown>().as_ptr();
        let component = self.create::<sv::IComponent>(cid).ok_or_else(|| err("factory cannot create the component"))?;
        // SAFETY: fresh component; the host context outlives it (owned by the returned Instance).
        if !ok(unsafe { component.initialize(host_unknown) }) {
            return Err(err("component initialize failed"));
        }
        let mut inst = Instance {
            processor: None,
            controller: None,
            single: false,
            connections: None,
            component_initialized: true,
            controller_initialized: false,
            active: false,
            processing: false,
            max_frames: 0,
            in_params: ComWrapper::new(ParamChanges::new(PARAM_QUEUE_CAP, PARAM_POINTS)),
            out_params: ComWrapper::new(ParamChanges::new(PARAM_QUEUE_CAP, 0)),
            in_events: ComWrapper::new(EventList::new(NATIVE_EVENTS)),
            out_events: ComWrapper::new(EventList::new(EVENT_CAP)),
            // SAFETY: `ProcessContext` is plain data (numbers and small structs); all-zero is valid.
            context: unsafe { std::mem::zeroed() },
            event_in: false,
            collect_notes: false,
            notes_out: false,
            editor: Arc::new(EditorLink::default()),
            component,
            host,
            bundle: self.clone(),
        };
        let processor = inst.component.cast::<sv::IAudioProcessor>().ok_or_else(|| err("no IAudioProcessor"))?;
        inst.processor = Some(processor);
        // Edit controller: the component itself (single-component plugin) or a separate class.
        if let Some(c) = inst.component.cast::<sv::IEditController>() {
            inst.controller = Some(c);
            inst.single = true;
        } else {
            let mut ccid: sb::TUID = [0; 16];
            // SAFETY: valid component; `ccid` is a writable 16-byte TUID.
            if ok(unsafe { inst.component.getControllerClassId(&mut ccid) })
                && let Some(c) = self.create::<sv::IEditController>(&tuid_bytes(&ccid))
            {
                // SAFETY: fresh controller; the host context outlives it.
                if ok(unsafe { c.initialize(host_unknown) }) {
                    inst.controller = Some(c);
                    inst.controller_initialized = true;
                } else {
                    log::warn!("vst3 {name}: controller initialize failed; parameters unavailable");
                }
            }
        }
        if let Some(c) = &inst.controller {
            if !inst.single
                && let (Some(a), Some(b)) = (inst.component.cast::<sv::IConnectionPoint>(), c.cast::<sv::IConnectionPoint>())
            {
                // SAFETY: both connection points are valid for as long as `inst` lives; they are
                // disconnected in `Drop` before either side terminates.
                unsafe {
                    a.connect(b.as_ptr());
                    b.connect(a.as_ptr());
                }
                inst.connections = Some((a, b));
            }
            inst.sync_controller_state();
            if let Some(h) = inst.host.as_com_ref::<sv::IComponentHandler>() {
                // SAFETY: valid controller; the handler (host context) outlives it.
                unsafe { c.setComponentHandler(h.as_ptr()) };
            }
        }
        inst.editor = Arc::new(EditorLink {
            main: std::thread::current().id(),
            inner: Mutex::new(EditorInner { component: Some(inst.component.clone()), controller: inst.controller.clone(), ..EditorInner::default() }),
            header: transit_rt::editor_window::HeaderCell::new(),
            trace_id: inst.host.trace_id,
        });
        inst.editor.detect_editor();
        Ok(inst)
    }
}

/// A `TUID` (sixteen C `char`, signed or unsigned by the target) as raw bytes.
pub(super) fn tuid_bytes(t: &sb::TUID) -> [u8; 16] {
    let mut out = [0u8; 16];
    for (o, b) in out.iter_mut().zip(t.iter()) {
        *o = *b as u8;
    }
    out
}

/// Upper-case hex of a class id (the form used in `vst3:<hex>` ids).
pub(crate) fn hex(cid: &[u8; 16]) -> String {
    cid.iter().map(|b| format!("{b:02X}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `.vst3` binary rewritten after it loaded (an installer, or a new build copied over it)
    /// is refused, not served from the cache, also once nothing holds the bundle loaded before;
    /// that bundle stays cached (its module exit still runs at process exit). Issue #380, the VST3 twin
    /// of #348.
    #[test]
    fn a_binary_rewritten_after_load_is_not_served_from_the_cache() {
        use std::time::{Duration, SystemTime, UNIX_EPOCH};
        crate::set_scan_extra_dirs_only(true);
        let fixture = crate::scan_paths(&[super::super::fixture::unregistered_fixture_dir().to_path_buf()]);
        let shared = scan::bundle_binary(&fixture[0].path).unwrap();
        let bytes = std::fs::read(&shared).unwrap();
        // A private copy of the bundle: the rewrite below must not touch a file other tests map.
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        // Beside the fixture's own install, where binaries may run (a temp folder can be noexec).
        let root = super::super::fixture::unregistered_fixture_dir().parent().unwrap();
        let dir = root.join(format!("vst3-rewrite-{}-{nanos}", std::process::id()));
        let path = dir.join("Fixture.vst3");
        let file = path.join(shared.strip_prefix(&fixture[0].path).unwrap());
        // `create_dir` refuses a folder that exists instead of reusing it (E51).
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        // Modification times the test sets (E60).
        let stamp = |at: SystemTime| std::fs::File::options().write(true).open(&file).unwrap().set_modified(at).unwrap();
        let t0 = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        std::fs::write(&file, &bytes).unwrap();
        stamp(t0);
        let first = Bundle::load(&path).unwrap();
        assert!(!first.classes().is_empty());
        assert!(Arc::ptr_eq(&first, &Bundle::load(&path).unwrap()), "an unchanged binary is served from the cache");
        // On Unix the same bytes are written over the loaded file in place, without truncating:
        // a truncation drops the loaded copy's relocated pages. Windows refuses to write a loaded
        // DLL, so there it is renamed aside and copied anew.
        if cfg!(unix) {
            use std::io::Write as _;
            std::fs::File::options().write(true).open(&file).unwrap().write_all(&bytes).unwrap();
        } else {
            std::fs::rename(&file, file.with_extension("old")).unwrap();
            std::fs::write(&file, &bytes).unwrap();
        }
        stamp(t0 + Duration::from_secs(1));
        let changed = |b: Result<Arc<Bundle>, Vst3Error>| matches!(b, Err(Vst3Error::Load(_, m)) if m.contains("changed on disk"));
        assert!(changed(Bundle::load(&path)), "served while the bundle is held, as an instance holds it");
        let old = Arc::downgrade(&first);
        drop(first);
        assert!(changed(Bundle::load(&path)), "served once nothing holds the bundle");
        assert!(old.upgrade().is_some(), "the bundle loaded before left the cache");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
