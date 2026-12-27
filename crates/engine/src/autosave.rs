//! Crash-recovery copies of open sessions, one folder each, written in the background, and the
//! recovery of the ones left behind with unsaved work.

use crate::io::{Recording, open_session_reason, open_session_retained, sanitize_name};
use crate::{Engine, EngineError, Result};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime};
use transit_audio_io::{BitDepth, EncodeOptions, FileFormat};
use transit_model::{Session, SourceAudio, SourceId};

pub use crate::kept_pass::open_retained;

const SESSION: &str = "session.transit";
pub(crate) const ORIGIN: &str = "origin";
const LOCK: &str = "lock";
/// The plan of a recording still running when the folder was written.
const RECORDING: &str = "recording.json";
/// While changes keep coming, the newest is written at most this often.
const INTERVAL: Duration = Duration::from_secs(1);
const STOPPED: &str = "the autosave thread stopped";

/// Writes autosaves on a thread of its own, so the UI never waits on the disk.
pub struct Autosaver {
    jobs: Option<Sender<Job>>,
    thread: Option<std::thread::JoinHandle<()>>,
    failure: Arc<Mutex<Option<String>>>,
    /// Writes handed over so far.
    queued: AtomicU64,
    /// The newest write that reached the disk.
    landed: Arc<AtomicU64>,
}

/// A write handed to the autosaver, to ask [`Autosaver::landed`] about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket(u64);

enum Job {
    Write(Arc<Session>, Option<String>, Option<Box<Recording>>, u64),
    /// Done with the session's folder: keep it for the next launch, or delete it.
    Close(bool),
    Flush(Sender<std::result::Result<(), String>>),
    #[cfg(any(test, feature = "test-hooks"))]
    Gate(TestGate),
}

/// Test seam (feature `test-hooks`): how the writer thread treats the writes handed to it, so a
/// test decides which snapshots reach the disk before a simulated crash.
#[cfg(any(test, feature = "test-hooks"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestGate {
    /// Writes go to disk as usual.
    Open,
    /// A writer lagging behind: writes wait, and the newest replaces an older one as usual. A
    /// flush answers with an error and writes nothing; the writer stopping (the app dropped, the
    /// test's crash) loses what waits.
    Held,
    /// Every write fails as a disk error would: the write is dropped and the failure reported.
    Failing,
}

impl Autosaver {
    /// A writer for autosave folders under `root`.
    pub fn new(root: PathBuf) -> Autosaver {
        let (tx, rx) = channel();
        let failure = Arc::new(Mutex::new(None));
        let landed = Arc::new(AtomicU64::new(0));
        let writer = Writer {
            root,
            failure: Arc::clone(&failure),
            landed: Arc::clone(&landed),
            folder: None,
            pending: None,
            last: None,
            written: Ok(()),
            #[cfg(any(test, feature = "test-hooks"))]
            gate: TestGate::Open,
        };
        let thread = std::thread::Builder::new().name("transit-autosave".into()).spawn(move || writer.run(&rx));
        if let Err(e) = &thread {
            report(&failure, format!("{STOPPED}: {e}"));
        }
        Autosaver { jobs: Some(tx), thread: thread.ok(), failure, queued: AtomicU64::new(0), landed }
    }

    /// Autosave `session`, opened from the session file `origin`, soon, with the plan of the
    /// recording running in it. The ticket says when it is on disk (see [`Autosaver::landed`]).
    pub fn write(&self, session: Arc<Session>, origin: Option<String>, recording: Option<Recording>) -> Ticket {
        let n = self.queued.fetch_add(1, Ordering::Relaxed) + 1;
        self.send(Job::Write(session, origin, recording.map(Box::new), n));
        Ticket(n)
    }

    /// Has the write of `ticket`, or a newer one, reached the disk? Writes handed over while an
    /// older one waits replace it, so a newer write landing covers the older ticket too.
    pub fn landed(&self, ticket: Ticket) -> bool {
        self.landed.load(Ordering::Acquire) >= ticket.0
    }

    /// Done with the open session's folder: keep it for the next launch, or delete it.
    pub fn close(&self, keep: bool) {
        self.send(Job::Close(keep));
    }

    /// Wait until everything handed over so far is done. A failure returned here isn't reported
    /// again by `failure`.
    pub fn flush(&self) -> Result<()> {
        self.begin_flush().wait()
    }

    /// [`Autosaver::flush`] started and then polled (issue #789: the staged quit keeps painting
    /// while the writer finishes): it answers once everything handed over before it is done.
    pub fn begin_flush(&self) -> FlushWait {
        let (tx, rx) = channel();
        self.send(Job::Flush(tx));
        FlushWait { reply: rx, failure: Arc::clone(&self.failure) }
    }

    /// Test seam (feature `test-hooks`): treat the writes still waiting and those handed over
    /// after this as `gate` says.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn set_test_gate(&self, gate: TestGate) {
        self.send(Job::Gate(gate));
    }

    /// The newest failure since the last call.
    pub fn failure(&self) -> Option<String> {
        self.failure.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    fn send(&self, job: Job) {
        if self.jobs.as_ref().is_none_or(|tx| tx.send(job).is_err()) {
            report(&self.failure, STOPPED.into());
        }
    }
}

/// A flush handed to the writer ([`Autosaver::begin_flush`]). A failure it returns is not reported
/// again by [`Autosaver::failure`].
pub struct FlushWait {
    reply: Receiver<std::result::Result<(), String>>,
    failure: Arc<Mutex<Option<String>>>,
}

impl FlushWait {
    /// Non-blocking: the flush's answer once the writer gave it.
    pub fn poll(&self) -> Option<Result<()>> {
        match self.reply.try_recv() {
            Ok(done) => Some(self.settle(done)),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(self.settle(Err(STOPPED.into()))),
        }
    }

    /// Blocks until the writer answers.
    pub fn wait(self) -> Result<()> {
        let done = self.reply.recv().unwrap_or_else(|_| Err(STOPPED.into()));
        self.settle(done)
    }

    fn settle(&self, done: std::result::Result<(), String>) -> Result<()> {
        if done.is_err() {
            self.failure.lock().unwrap_or_else(PoisonError::into_inner).take();
        }
        done.map_err(EngineError::Io)
    }
}

impl Drop for Autosaver {
    /// What was handed over is written, and an open folder stays for the next launch.
    fn drop(&mut self) {
        drop(self.jobs.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The writer thread.
struct Writer {
    root: PathBuf,
    failure: Arc<Mutex<Option<String>>>,
    landed: Arc<AtomicU64>,
    /// The open session's folder.
    folder: Option<Autosave>,
    /// The newest session not written yet.
    pending: Option<(Arc<Session>, Option<String>, Option<Recording>, u64)>,
    last: Option<Instant>,
    /// How the newest write into the open folder went, for `Flush`.
    written: std::result::Result<(), String>,
    #[cfg(any(test, feature = "test-hooks"))]
    gate: TestGate,
}

impl Writer {
    fn run(mut self, jobs: &Receiver<Job>) {
        loop {
            let wait = match (&self.pending, self.last) {
                (None, _) => Duration::MAX,
                (Some(_), last) => last.map_or(Duration::ZERO, |t| INTERVAL.saturating_sub(t.elapsed())),
            };
            #[cfg(any(test, feature = "test-hooks"))]
            let wait = if self.gate == TestGate::Held { Duration::MAX } else { wait };
            match jobs.recv_timeout(wait) {
                #[cfg(any(test, feature = "test-hooks"))]
                Ok(Job::Gate(gate)) => self.gate = gate,
                Ok(Job::Write(session, origin, recording, n)) => self.pending = Some((session, origin, recording.map(|r| *r), n)),
                Ok(Job::Flush(reply)) => {
                    self.write_pending();
                    let _ = reply.send(self.written.clone());
                }
                Ok(Job::Close(keep)) => {
                    if keep {
                        self.write_pending();
                    }
                    self.pending = None;
                    self.written = Ok(());
                    if let Some(a) = self.folder.take()
                        && !keep
                    {
                        a.discard();
                    }
                }
                Err(RecvTimeoutError::Timeout) => self.write_pending(),
                Err(RecvTimeoutError::Disconnected) => {
                    self.write_pending();
                    return;
                }
            }
        }
    }

    fn write_pending(&mut self) {
        #[cfg(any(test, feature = "test-hooks"))]
        if self.gate == TestGate::Held {
            if self.pending.is_some() {
                self.written = Err("autosave writes are held (test seam)".into());
            }
            return;
        }
        let Some((session, origin, recording, ticket)) = self.pending.take() else { return };
        self.last = Some(Instant::now());
        let written = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<()> {
            #[cfg(any(test, feature = "test-hooks"))]
            if self.gate == TestGate::Failing {
                return Err(EngineError::Io("the autosave write failed (test seam)".into()));
            }
            if self.folder.is_none() {
                self.folder = Some(Autosave::create(&self.root, &session.name)?);
            }
            self.folder.as_mut().map_or(Ok(()), |a| a.write(&session, origin.as_deref(), recording.as_ref()))
        }));
        self.written = match written {
            Ok(written) => written.map_err(|e| e.to_string()),
            Err(_) => Err("internal error (see the log)".into()),
        };
        match &self.written {
            Ok(()) => self.landed.store(ticket, Ordering::Release),
            Err(e) => report(&self.failure, e.clone()),
        }
    }
}

fn report(failure: &Mutex<Option<String>>, e: String) {
    log::warn!("autosave failed: {e}");
    *failure.lock().unwrap_or_else(PoisonError::into_inner) = Some(e);
}

/// An open session's autosave folder, locked while the session is open so a later launch can tell
/// it from one a crash left behind.
struct Autosave {
    dir: PathBuf,
    lock: Option<std::fs::File>,
    copies: BTreeMap<SourceId, (Weak<SourceAudio>, String)>,
    /// Files of unsaved sources whose audio is not loaded, copied into this folder byte for byte:
    /// by source, the file copied and the copy's name.
    adopted: BTreeMap<SourceId, (PathBuf, String)>,
    next: u64,
    /// A recording's plan is in the folder.
    recording: bool,
}

impl Autosave {
    /// A new folder under `root` for the session called `name`.
    fn create(root: &Path, name: &str) -> Result<Autosave> {
        let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
        let base = format!("{} {stamp}-{}", sanitize_name(name), std::process::id());
        std::fs::create_dir_all(root).map_err(|err| io_error(root, err))?;
        // A folder is this session's alone: another created in the same millisecond (a session
        // closed and reopened at once, or two in one process) gets a number, never the same folder.
        let mut n = 1;
        let dir = loop {
            let dir = root.join(if n == 1 { base.clone() } else { format!("{base}-{n}") });
            match std::fs::create_dir(&dir) {
                Ok(()) => break dir,
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
                Err(err) => return Err(io_error(&dir, err)),
            }
        };
        let lock = std::fs::File::create(dir.join(LOCK)).map_err(|err| io_error(&dir, err))?;
        lock.try_lock().map_err(|err| EngineError::Io(format!("{}: {err}", dir.display())))?;
        Ok(Autosave { dir, lock: Some(lock), copies: BTreeMap::new(), adopted: BTreeMap::new(), next: 1, recording: false })
    }

    /// Write `session`, opened from the session file `origin`, and the plan of the `recording`
    /// running in it. Audio saved with it is referenced where it is; audio that exists only in
    /// memory is copied, once per recording or render.
    ///
    /// An unsaved source whose audio is not loaded is a recovered copy recovery could not load
    /// (damaged, or not readable then). Its file lies in the crash folder it was recovered from,
    /// which a Discard, or the release after a recovery, removes; so its bytes are copied into this
    /// folder, nothing decoded, once per source, and the autosave names that copy. A copy that fails fails the
    /// write before anything is published: the folder keeps the autosave it had (which never
    /// depends on another folder), and the failure is reported as any autosave failure is.
    fn write(&mut self, session: &Session, origin: Option<&str>, recording: Option<&Recording>) -> Result<()> {
        let base = origin.and_then(|p| Path::new(p).parent()).and_then(|p| std::path::absolute(p).ok());
        let audio_dir = self.dir.join("Audio Files");
        let mut s = session.clone();
        let mut copies = BTreeMap::new();
        let mut adopted = BTreeMap::new();
        for src in &mut s.sources {
            let file = if Path::new(&src.path).is_absolute() { Some(PathBuf::from(&src.path)) } else { base.as_ref().map(|b| b.join(&src.path)) };
            let audio = s.pool.get(src.id);
            // The copy made by an earlier write, kept while the source names the same file, even
            // once that file is gone (its crash folder released after a recovery).
            let earlier = self
                .adopted
                .get(&src.id)
                .filter(|(from, name)| file.as_ref() == Some(from) && audio_dir.join(name).is_file())
                .map(|(_, name)| name.clone());
            if let Some(f) =
                file.as_ref().filter(|f| audio.is_none() && src.unsaved && (earlier.is_some() || f.is_file()) && !f.starts_with(&self.dir))
            {
                let name = match earlier {
                    Some(name) => {
                        self.adopted.remove(&src.id);
                        name
                    }
                    None => {
                        let extension = f.extension().and_then(|x| x.to_str()).filter(|x| !x.is_empty()).unwrap_or("wav");
                        let name = format!("{} {}.{extension}", sanitize_name(&src.name), self.next);
                        self.next += 1;
                        copy_bytes(f, &audio_dir, &name)?;
                        name
                    }
                };
                src.path = audio_dir.join(&name).to_string_lossy().into_owned();
                adopted.insert(src.id, (f.clone(), name));
                continue;
            }
            if let Some(f) = &file
                && (audio.is_none() || !src.unsaved && f.is_file())
            {
                src.path = f.to_string_lossy().into_owned();
                continue;
            }
            let Some(audio) = audio else { continue };
            // A disk-backed source is its file (ADR 0035): the recovery session references it as
            // it is, even while the file is missing, never an empty copy.
            if audio.is_disk() {
                if let Some(f) = &file {
                    src.path = f.to_string_lossy().into_owned();
                }
                log::warn!("autosave: the file of the disk-backed source {} is missing; the recovery copy keeps its path", src.path);
                continue;
            }
            let name = match self.copies.remove(&src.id) {
                Some((copy, name)) if copy.upgrade().is_some_and(|a| Arc::ptr_eq(&a, audio)) => name,
                _ => {
                    let name = format!("{} {}.wav", sanitize_name(&src.name), self.next);
                    self.next += 1;
                    let opts = EncodeOptions {
                        format: FileFormat::Wav,
                        bit_depth: BitDepth::Float32,
                        dither: false,
                        bwf: None,
                        bitrate_kbps: None,
                        title: None,
                    };
                    let bytes = transit_audio_io::encode(&audio.buffer, &opts).map_err(|err| EngineError::Io(err.to_string()))?;
                    std::fs::create_dir_all(&audio_dir)
                        .and_then(|()| write_synced(&audio_dir.join(&name), &bytes))
                        .map_err(|err| io_error(&audio_dir, err))?;
                    name
                }
            };
            src.path = audio_dir.join(&name).to_string_lossy().into_owned();
            src.unsaved = true;
            copies.insert(src.id, (Arc::downgrade(audio), name));
        }
        crate::io::frozen_recording::save(&mut s, &self.dir)?;
        // Recovery resolves ordinary media against the original session; autosave's frozen
        // files therefore carry absolute paths into this recovery folder.
        for saved in s.tracks.iter_mut().flat_map(|t| t.mixer.inserts.iter_mut().flatten()).filter_map(|i| i.frozen_recording.as_mut()) {
            for path in [&mut saved.path, &mut saved.continuation] {
                if !path.is_empty() && Path::new(path).is_relative() {
                    *path = self.dir.join(&*path).to_string_lossy().into_owned();
                }
            }
        }
        let text = s.to_json().map_err(|err| EngineError::Io(err.to_string()))?;
        write_atomically(&self.dir.join(ORIGIN), origin.unwrap_or_default().as_bytes())?;
        write_atomically(&self.dir.join(SESSION), text.as_bytes())?;
        for (_, name) in std::mem::replace(&mut self.copies, copies).into_values() {
            let _ = std::fs::remove_file(audio_dir.join(name));
        }
        for (_, name) in std::mem::replace(&mut self.adopted, adopted).into_values() {
            let _ = std::fs::remove_file(audio_dir.join(name));
        }
        if let Some(r) = recording {
            let plan = serde_json::to_string(r).map_err(|err| EngineError::Io(err.to_string()))?;
            write_atomically(&self.dir.join(RECORDING), plan.as_bytes())?;
        } else if self.recording {
            let _ = std::fs::remove_file(self.dir.join(RECORDING));
        }
        self.recording = recording.is_some();
        Ok(())
    }

    /// Delete the folder: the session closed with nothing left to recover.
    fn discard(mut self) {
        if let Some(lock) = self.lock.take() {
            release(lock);
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Drop for Autosave {
    /// The folder is let go (kept for the next launch): unlocked now, so a scan finds it at once.
    fn drop(&mut self) {
        if let Some(lock) = self.lock.take() {
            release(lock);
        }
    }
}

/// Unlock a folder's lock file and close it. Closing alone is not enough: a child process spawned
/// meanwhile holds a copy of the descriptor until its exec closes it, and on Linux and macOS
/// (`flock`) the lock belongs to the open file the copies share, so it would outlive our close.
fn release(lock: std::fs::File) {
    let _ = lock.unlock();
}

/// Unsaved work left behind in an autosave folder.
#[derive(Debug, Clone, PartialEq)]
pub struct Leftover {
    pub dir: PathBuf,
    /// The session's name.
    pub name: String,
    /// The session file it was autosaved from, if it had one.
    pub origin: Option<String>,
    pub saved: SystemTime,
    /// A recording was still running in it.
    pub recording: bool,
    /// The MIDI take journal that recording's plan names, if it names one: the file may be
    /// missing or unusable, which recovery reports as unavailable MIDI (#25).
    pub midi_journal: Option<PathBuf>,
    /// Stop had already placed that recording's MIDI clips in the autosaved session.
    pub midi_placed: bool,
    /// The identity of that recording's pass, when its plan carries one (ADR 0039 amendment
    /// 2026-12-08, O.4.5).
    pub pass_id: Option<transit_model::PassId>,
}

/// Leftover autosaves under `root`, newest first: folders no open session holds, written after the
/// session file they came from (or in the same timestamp tick: Linux file times are only as fine as the
/// kernel tick, and a change autosaved right after a save must not be taken for older) or holding a recording. Empty and outdated ones are deleted.
pub fn leftovers(root: &Path) -> Vec<Leftover> {
    let mut out = Vec::new();
    for dir in std::fs::read_dir(root).into_iter().flatten().flatten().map(|d| d.path()) {
        // A kept folder, complete or interrupted, is never offered, recovered or cleaned up here.
        if crate::kept_pass::is_new_format(&dir) {
            continue;
        }
        let Ok(lock) = std::fs::OpenOptions::new().write(true).open(dir.join(LOCK)) else { continue };
        if lock.try_lock().is_err() {
            continue;
        }
        let origin = std::fs::read_to_string(dir.join(ORIGIN)).ok().filter(|o| !o.is_empty());
        let origin_saved = origin.as_ref().and_then(|o| std::fs::metadata(o).and_then(|m| m.modified()).ok());
        let session_file = session_in(&dir);
        let saved = std::fs::metadata(&session_file).and_then(|m| m.modified());
        let recording = dir.join(RECORDING).is_file();
        release(lock);
        match saved {
            Ok(saved) if recording || origin_saved.is_none_or(|o| saved >= o) => {
                let text = std::fs::read_to_string(&session_file).unwrap_or_default();
                let named = serde_json::from_str::<serde_json::Value>(&text).ok().and_then(|v| v.get("name")?.as_str().map(str::to_string));
                let name = named.unwrap_or_else(|| dir.file_name().unwrap_or_default().to_string_lossy().into_owned());
                let plan = recording.then(|| plan_of(&dir)).flatten();
                let midi_placed = plan.as_ref().is_some_and(|p| p.midi_placed);
                let pass_id = plan.as_ref().and_then(|p| p.pass_id);
                let midi_journal = plan.and_then(|p| p.midi_journal);
                out.push(Leftover { dir, name, origin, saved, recording, midi_journal, midi_placed, pass_id });
            }
            _ => {
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
    }
    out.sort_by_key(|l| std::cmp::Reverse(l.saved));
    out
}

/// The session file of an autosave folder.
fn session_in(dir: &Path) -> PathBuf {
    dir.join(SESSION)
}

/// What recovering a leftover autosave did ([`recover`]).
#[derive(Debug)]
pub struct Recovery {
    /// The media that couldn't be loaded.
    pub missing: Vec<String>,
    /// The interrupted pass's MIDI, rebuilt from its journal: the clips made and the notes left out
    /// for playing before the count-in; no clips when its plan names no journal, no MIDI events survived,
    /// or the autosave already holds the clips (the journal is then deleted). A journal the plan
    /// names that recovery cannot use (missing, not in a folder transit records into, unopenable,
    /// unreadable) is never deleted or changed: the pass is kept but not placed, with the reason
    /// in `refused` (#25).
    pub midi: Result<crate::midi_journal::Recovered>,
    /// Why the interrupted pass was kept but not placed (ADR 0039 amendment, A.4): its take files
    /// that recovery could read are listed as unplaced takes; takes rejected during repair are
    /// reported in `missing`. Its journal and this leftover stay as they are. For a journal recovery
    /// cannot use, this is the status line's short form; the warning it logs and the unplaced takes'
    /// reason carry the guidance on what to do (#25).
    pub refused: Option<String>,
}

/// Open `left` as an unsaved version of the session it came from, so Save writes it back there,
/// with the takes of a recording that never finished placed as Stop would have: its audio take
/// files and the MIDI its journal holds, prepared and numbered as one pass from the recovered
/// session before either is placed (ADR 0039 amendment, B.5), so the MIDI never takes its numbers
/// from the audio just recovered, and a refusal places neither. A take file the autosave already
/// holds as a recording kept but not placed takes part again, on the source it has.
/// If the journal is unavailable, the kept pass lists the takes recovery could read as unplaced;
/// takes rejected during repair are reported in [`Recovery::missing`], not as unplaced entries.
///
/// This is the single autosave recovery coordinator: it places the audio and the MIDI of the pass
/// together, so nothing places either of them a second time.
///
/// The pass is refused and listed under its plan's identity (ADR 0039 amendment 2026-12-08, O.4):
/// a take the autosave lists for that identity is found by its index in the plan, whatever path its
/// source has now; for a listing of that identity that is not consistent with the plan, recovery
/// does no work for the pass: it repairs no take file, reads none to make or resolve a source,
/// places nothing and relists nothing. The snapshot's own sources load as on every recovery (that
/// is the document's open, not work for the pass). A plan an older build wrote, without an
/// identity, is given one before anything is tagged: its folder's `recovered-pass`, else a new one
/// written there (synced) first; when neither can be had, the pass is refused untagged and found
/// by path, as before.
pub fn recover(e: &mut Engine, left: &Leftover) -> Result<Recovery> {
    if crate::kept_pass::is_new_format(&left.dir) {
        return Err(EngineError::Io(format!("{}: a kept recording's folder is not recovered as an autosave", left.dir.display())));
    }
    let (mut s, mut missing) = open_left(&left.dir, left.origin.as_deref(), true)?;
    let mut plan = plan_of(&left.dir);
    // A refused start's kept files are listed, never placed: they are not the plan's takes, and a
    // take whose start was refused is skipped below (option (b)).
    if let Some(p) = &plan {
        let folders = take_folders(left);
        // The kept files grow until Stop with their headers rewritten every second, as a take's.
        let repaired = |path: &Path, t: &crate::io::Take| {
            repair_take(path, &folders, t.channels, p.rate).unwrap_or_else(|err| {
                log::warn!("recovery could not repair the kept file {}: {err}", path.display());
                0
            })
        };
        let refused: Vec<_> = p.takes.iter().filter(|t| crate::io::start_refused(&t.path)).collect();
        for t in &refused {
            repaired(&transit_model::refused_start_file(&t.path), t);
        }
        crate::io::list_left_refused(&mut s, p);
        for t in &p.takes {
            let before = transit_model::earlier_audio_file(&t.path);
            if before.is_file() {
                repaired(&before, t);
            }
        }
        crate::io::list_left_earlier(&mut s, p);
        for t in refused {
            if t.path.is_file() && repaired(&t.path, t) > 0 {
                crate::io::list_left_beside(&mut s, t);
            }
        }
    }
    if let Some(p) = plan.as_mut().filter(|p| p.pass_id.is_none()) {
        p.pass_id = established_identity(e, &left.dir);
    }
    // Interrupted take files and MIDI journals nothing accounts for, found whether the plan is readable or not,
    // before anything of the pass is placed or listed (ADR 0073 amendment 2026-12-13, 4.6).
    let journal = pass_journal(left);
    let accounted = crate::orphan_takes::accounted(&s, left.origin.as_deref(), plan.as_ref(), journal.as_deref(), left.dir.parent(), &left.dir);
    let orphans = crate::orphan_takes::discover(&known_take_folders(left), &accounted);
    let pass_id = plan.as_ref().and_then(|p| p.pass_id);
    // Checked before any work for the pass (O.4.3, amended 2026-12-08 (2)).
    if let Some(why) = plan.as_ref().and_then(|p| Some(crate::io::inconsistent_listing(&s, p, p.pass_id?)).flatten()) {
        // No take file is repaired or read for the pass, nothing is placed; the entries stay listed.
        home_relative(&mut s, left.origin.as_deref());
        install(e, s, left.origin.clone());
        let refused = crate::io::unreadable_kept(e, &why, crate::io::MidiOutcome::Refused).refused;
        // Nothing is tagged for a pass whose listing is not consistent: found files are listed for discovery only.
        crate::orphan_takes::keep(e, orphans, None);
        return Ok(Recovery { missing, midi: Ok(crate::midi_journal::Recovered { refused: refused.clone(), ..no_midi() }), refused });
    }
    let unfinished = plan.map(|plan| {
        let takes = unfinished_takes(left, &s, &plan, &mut missing);
        (plan, takes)
    });
    home_relative(&mut s, left.origin.as_deref());
    install(e, s, left.origin.clone());
    let (plan, takes) = unfinished.unwrap_or_else(|| (Recording::new(0), Vec::new()));
    let pass = match journal_pass(left) {
        // A punch that expected MIDI and left no journal (the press to the first host frame after
        // the latch, open row (iv)): whether it latched, or anything was played, cannot be told,
        // so it is said once, claiming neither; a mixed pass is refused whole (ADR 0073 part 7.8).
        Midi::None if midi_unrecovered(left, &plan) => {
            if plan.takes.is_empty() {
                e.warn(PUNCH_MIDI_NOT_RECOVERED.to_string());
                None
            } else {
                let why = PUNCH_MIDI_REFUSED.to_string();
                let kept = crate::io::keep_pass(e, &plan, takes, why.clone(), None);
                crate::orphan_takes::keep(e, orphans, pass_id);
                let midi = Ok(crate::midi_journal::Recovered { refused: kept.refused, ..no_midi() });
                return Ok(Recovery { missing, midi, refused: Some(why) });
            }
        }
        Midi::None => None,
        Midi::Pass(pass) => Some(*pass),
        Midi::Conflict { why, journal } => {
            // Contradicting evidence: the pass is kept whole and unplaced, the journal listed and
            // never touched; retrying cannot help, so the sentence says only what and where.
            let kept = crate::io::keep_pass(e, &plan, takes, why.clone(), Some(&journal));
            crate::orphan_takes::keep(e, orphans, pass_id);
            let midi = Ok(crate::midi_journal::Recovered { refused: kept.refused, ..no_midi() });
            return Ok(Recovery { missing, midi, refused: Some(why) });
        }
        Midi::Unavailable { why, listed } => {
            // The MIDI the pass recorded can't be had: its audio is never placed without it (#25).
            // The status line gets the short form; the warning and the unplaced takes say what to do.
            let status = format!("{why}. Its take files remain in Audio Files");
            let guidance = format!(
                "{why}. Take files remain in Audio Files. Restore journal access and retry recovery to place the pass, \
                 or import the audio by hand. Readable takes are listed as unplaced; unreadable takes are reported as missing"
            );
            let kept = crate::io::keep_pass(e, &plan, takes, guidance, listed.as_deref());
            crate::orphan_takes::keep(e, orphans, pass_id);
            let midi = Ok(crate::midi_journal::Recovered { refused: kept.refused, ..no_midi() });
            return Ok(Recovery { missing, midi, refused: Some(status) });
        }
    };
    let before = e.session_arc();
    let said = e.message_pushes();
    let noticed = e.notices().mark();
    // A pass started from stop that expected MIDI, no journal found by its identity, and a journal
    // whose header cannot be read in its folders (the coordinator's R1, 2026-12-16): its audio is
    // placed (it stands alone on the timeline; a punch is refused whole above, part 7.8), and the
    // MIDI loss is said next to the journal's own line.
    let midi_unread = pass.is_none() && midi_unread(left, &plan) && orphans.journals.iter().any(|j| !j.readable);
    // Placed as Stop places it: material under the take stays as the previous take (#25).
    let midi = pass.as_ref().map(crate::midi_journal::JournalPass::midi);
    let placed = match crate::take_parts::read::of_pass(takes.iter().map(|(_, path)| path.as_path()), pass.as_ref().and_then(|p| p.parts.clone())) {
        Some(parts) => crate::io::place_parts(e, &plan, takes, midi, &parts, true),
        None => crate::io::place_recovered_pass(e, &plan, takes, midi),
    };
    crate::orphan_takes::keep(e, orphans, pass_id);
    if midi_unread {
        // Once for the pass, placed or refused (a refusal never swallows a loss already known,
        // review delta2 D: retrying the kept pass cannot recover this MIDI); a notice on each armed
        // MIDI track the plan names. A plan naming none (an older build's) leaves the tracks
        // unknown: said without a name, never guessed.
        e.warn(MIDI_NOT_RECOVERED.to_string());
        let said: Vec<_> =
            plan.midi_tracks.iter().map(|&t| crate::recording_notice::Said::new(t, crate::recording_notice::Reason::MidiUnrecovered)).collect();
        e.say_recording_outcomes(pass_id, &said);
    }
    // A journal cut off by the crash: said (O.5.2), placed or refused (R2: a refusal adds to the
    // report and never replaces it, review delta4 section 5C).
    if let Some(n) = pass.as_ref().and_then(|p| p.cut_off) {
        e.warn(crate::midi_journal::cut_off_note(n));
    }
    // A take whose placement was latched but whose shift was not written recovers with 0 and is
    // said (ADR 0073 rule 3.12); a plan or journal written before the shifts existed says nothing.
    // An External Instrument's return (reference SENT on this line, the amendment of 2026-12-16)
    // says it in the amendment's terms, a notice on its track, for a take that placed a clip.
    let midi_missing = pass.as_ref().is_some_and(crate::midi_journal::JournalPass::any_missing_shift);
    let sent = |t: &crate::io::Take| t.placement.and_then(|p| p.reference) == Some(crate::take_placement::Reference::Sent);
    if placed.refused.is_none() && (plan.takes.iter().any(|t| t.shift().missing && !sent(t)) || midi_missing) {
        e.warn(crate::take_placement::MISSING_SHIFT_NOTE.to_string());
        // And as a notice on each such track: an audio take that placed a clip, a MIDI track with
        // events (the S5 inventory's L3).
        let mut unshifted: Vec<transit_model::TrackId> = plan
            .takes
            .iter()
            .filter(|t| t.shift().missing && !sent(t))
            .filter(|t| placed.audio.iter().any(|c| e.session().find_clip(*c).is_some_and(|(track, _)| track == t.track)))
            .map(|t| t.track)
            .collect();
        for t in pass.as_ref().map(crate::midi_journal::JournalPass::missing_shift_tracks).unwrap_or_default() {
            if !unshifted.contains(&t) {
                unshifted.push(t);
            }
        }
        let said: Vec<_> =
            unshifted.into_iter().map(|t| crate::recording_notice::Said::new(t, crate::recording_notice::Reason::ShiftNotApplied)).collect();
        e.say_recording_outcomes(pass_id, &said);
    }
    let (returns, notes): (Vec<crate::recording_notice::Said>, Vec<&str>) = plan
        .takes
        .iter()
        .filter(|t| t.shift().missing && sent(t))
        .filter(|t| placed.audio.iter().any(|c| e.session().find_clip(*c).is_some_and(|(track, _)| track == t.track)))
        .map(|t| {
            let note = crate::take_placement::return_recovered_note(e.session(), t.track);
            let reason = crate::recording_notice::Reason::LatencyNotApplied(note.to_string());
            (crate::recording_notice::Said::new(t.track, reason).of_file(&t.path), note)
        })
        .unzip();
    if placed.refused.is_none() && !returns.is_empty() {
        for note in [crate::take_placement::RETURN_RECOVERED_NOTE, crate::take_placement::HARDWARE_RETURN_RECOVERED_NOTE] {
            if notes.contains(&note) {
                e.warn(note.to_string());
            }
        }
        e.say_recording_outcomes(pass_id, &returns);
    }
    // A take placed by a figure that leaves its timing estimated (its shift written, above 0)
    // says so as the live pass said it, naming the track and the figure's source (section 3 of
    // the amendment of 2026-12-16; the source travels with the plan's take, section 7).
    if placed.refused.is_none() {
        let estimated: Vec<String> = plan
            .takes
            .iter()
            .filter(|t| !t.shift().missing && t.shift().samples > 0)
            .filter(|t| placed.audio.iter().any(|c| e.session().find_clip(*c).is_some_and(|(track, _)| track == t.track)))
            .filter_map(|t| {
                let source = t.estimated.as_deref()?;
                let track = e.session().track(t.track).map_or("", |k| k.name.as_str());
                Some(crate::take_placement::estimated_note(track, source))
            })
            .collect();
        for note in estimated {
            e.warn(note);
        }
    }
    // A take whose plan says its press lead was dropped (`press_dropped`, read backward-compatibly:
    // it keeps the reason for an actual lost lead, ADR 0073 amendment 2026-12-13, part 6) and whose
    // file verifies no origin starts at its latch, and which placed a clip (a take that placed nothing,
    // such as a 0-byte file, is not said of): part 5's "No press lead survived", once for the
    // pass, as reconciliation says it of a file whose descriptor records a lost press (never a
    // second time beside it). A take whose file verifies its origin is not counted: its descriptor
    // says what it holds, whatever the plan says (4.3).
    // Each such take is its own notice on its track (the recording-notice rulings of 2026-12-15),
    // never a second one for a track reconciliation already said lost; the log says it once.
    let dropped: Vec<(transit_model::TrackId, std::path::PathBuf)> = plan
        .takes
        .iter()
        .filter(|t| t.press_dropped && !matches!(crate::take_origin::origin_of(&t.path), transit_audio_io::take_origin::Origin::Verified(_)))
        // Only of a take that placed a clip: a sentence about a recording that placed nothing is wrong (R1, 2026-12-16).
        .filter(|t| placed.audio.iter().any(|c| e.session().find_clip(*c).is_some_and(|(track, _)| track == t.track)))
        .map(|t| (t.track, t.path.clone()))
        .collect();
    let lost = crate::take_placement::PRESS_LEAD_LOST_NOTE;
    if placed.refused.is_none() && !dropped.is_empty() {
        if !e.messages_since(said).iter().any(|m| m == lost) {
            e.warn(lost.to_string());
        }
        let said_lost = |track: transit_model::TrackId, ev: &crate::notice::Event| {
            ev.class.id == crate::recording_notice::LOST.id && matches!(&ev.subject, crate::notice::Subject::Track { id, .. } if *id == track)
        };
        let new: Vec<crate::recording_notice::Said> = dropped
            .into_iter()
            .filter(|(t, _)| !e.notices().since(noticed).any(|ev| said_lost(*t, ev)))
            .map(|(track, path)| crate::recording_notice::Said::new(track, crate::recording_notice::Reason::Lost).of_file(&path))
            .collect();
        e.say_recording_outcomes(pass_id, &new);
    }
    let midi = Ok(match (pass, placed.midi) {
        (None, _) => no_midi(),
        (Some(pass), crate::io::MidiOutcome::Placed(ids)) => crate::midi_journal::recovered(e, &before, &pass, ids),
        (Some(pass), crate::io::MidiOutcome::Empty) => crate::midi_journal::recovered(e, &before, &pass, Vec::new()),
        (Some(pass), crate::io::MidiOutcome::Refused) => {
            crate::midi_journal::Recovered { refused: placed.refused.clone(), cut_off: pass.cut_off, ..no_midi() }
        }
    });
    Ok(Recovery { missing, midi, refused: placed.refused })
}

/// The snapshot in the autosave folder `dir`, autosaved from the session file `origin`, opened as
/// recovery opens it (its paths resolved against `origin`), with the takes an older build left
/// unplaced placed on open when `place_unplaced`. The session belongs to the folder of the file it
/// came from, not to the autosave folder it was read from, which goes once it is recovered: a save
/// resolves relative paths against this (#572). Returns it and the media that could not be loaded.
pub(crate) fn open_left(dir: &Path, origin: Option<&str>, place_unplaced: bool) -> Result<(Session, Vec<String>)> {
    let mut r = Engine::default();
    let session = session_in(dir);
    let links = origin.map_or(session.as_path(), Path::new);
    let path = session.to_string_lossy();
    let missing = if place_unplaced { open_session_reason(&mut r, &path, links)? } else { open_session_retained(&mut r, &path, links)? };
    let mut s = r.session().clone();
    // What the open said of the session, for `install` to say in the engine it ends up in.
    s.load_notes.extend(crate::load_notice::text(r.notices().events()));
    s.folder = origin.and_then(|o| Path::new(o).parent()).map(Path::to_path_buf);
    Ok((s, missing))
}

/// The saved sources of a recovered `s` relative to the folder of its session file `origin` again.
pub(crate) fn home_relative(s: &mut Session, origin: Option<&str>) {
    if let Some(home) = origin.and_then(|o| Path::new(o).parent()) {
        for src in s.sources.iter_mut().filter(|src| !src.unsaved) {
            if let Ok(rel) = Path::new(&src.path).strip_prefix(home) {
                src.path = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
            }
        }
    }
}

/// Make the recovered `s` the open document of `e`, unsaved, to be saved to `origin`; what its load
/// corrected is said as a notice (its log line was written when it was opened).
pub(crate) fn install(e: &mut Engine, mut s: Session, origin: Option<String>) {
    e.notice_load(&std::mem::take(&mut s.load_notes));
    e.replace_session(Session::default());
    *e.session_mut() = s;
    e.path = origin;
}

/// The session file an autosave folder was autosaved from, if it had one.
pub(crate) fn origin_of(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(ORIGIN)).ok().filter(|o| !o.is_empty())
}

/// What recovery says, once, of a punch whose plan expected MIDI when no journal of it is found
/// (the openrow ruling a, approved by the maintainer 2026-12-15): it claims neither that recording
/// started nor that notes were lost. A warning in plain text (design language, "Warnings and
/// errors").
pub const PUNCH_MIDI_NOT_RECOVERED: &str = "No MIDI was recovered from this Record press. If you played anything, it may have been lost.";

/// What recovery says, once, of a pass started from stop that expected MIDI when no journal names
/// it and a MIDI journal whose header cannot be read lies in its folder (the coordinator's R1,
/// 2026-12-16): its audio is placed, and its MIDI loss is said, claiming neither that anything was
/// played nor which journal was its. Also each armed MIDI track's notice when the plan names them.
pub const MIDI_NOT_RECOVERED: &str = "No MIDI was recovered from this recording. If you played anything, it may have been lost.";

/// Why a mixed punch with no journal found is kept but not placed (ADR 0073 part 7.8: its audio
/// is never placed without its MIDI), in the refused-pass sentence ([`crate::takes::pass::refused_note`]).
pub const PUNCH_MIDI_REFUSED: &str = "no MIDI was recovered from its Record press. If you played anything, it may have been lost";

/// Is the pass of `left` (its plan `plan`) a punch whose prepared plan expects MIDI, names no
/// journal and was not placed by Stop? Then no journal was found for it ([`journal_pass`] said
/// none). A pass started from stop, whose count-in alone shows nothing started, is not one (ADR
/// 0039 O.5.3).
fn midi_unrecovered(left: &Leftover, plan: &Recording) -> bool {
    plan.punch_in && plan.midi_expected && plan.midi_journal.is_none() && left.midi_journal.is_none() && !left.midi_placed
}

/// Is the pass of `left` (its plan `plan`) one started from stop whose prepared plan expects MIDI,
/// names no journal and was not placed by Stop? Then, with no journal found for it and an
/// unreadable one in its folders, its MIDI was not recovered ([`MIDI_NOT_RECOVERED`]).
fn midi_unread(left: &Leftover, plan: &Recording) -> bool {
    !plan.punch_in && plan.midi_expected && plan.midi_journal.is_none() && left.midi_journal.is_none() && !left.midi_placed
}

/// The reasons a recording found at recovery and listed for discovery only is listed with
/// (ADR 0073 amendment 2026-12-13, 4.6; the judge's ruling A).
pub use crate::orphan_takes::{JOURNAL as DISCOVERED_JOURNAL, UNACCOUNTED as DISCOVERED_TAKE, UNREADABLE_JOURNAL as DISCOVERED_UNREADABLE_JOURNAL};

/// Is `m`, said by the engine during a recovery, one the recovery report carries to the musician
/// (the host's status assembly forwards only these and its own)? The reasons a take file's origin
/// gives ([`crate::take_placement::PRESS_ORIGIN_NOTES`]) reach it through the lap notes, as at Stop.
pub fn reported_at_recovery(m: &str) -> bool {
    m == PUNCH_MIDI_NOT_RECOVERED
        || m == MIDI_NOT_RECOVERED
        || crate::take_placement::is_recovered_lead_note(m)
        || m.starts_with(crate::take_origin::UNPLACED_LEAD)
        || (m.starts_with(crate::orphan_takes::FOUND_JOURNAL_LEAD) && m.ends_with(crate::orphan_takes::FOUND_JOURNAL_END))
        || (m.starts_with(crate::orphan_takes::PARTIAL_LEAD) && m.ends_with(crate::orphan_takes::PARTIAL_END))
}

fn no_midi() -> crate::midi_journal::Recovered {
    crate::midi_journal::Recovered { clips: Vec::new(), before_count_in: 0, refused: None, cut_off: None }
}

/// The identity of the pass whose plan, written by an older build, has none (O.4.2): the crash
/// folder `dir`'s `recovered-pass` when it has one, else a new identity written there as its
/// `recovered-pass`, synced, before anything is tagged with it, so a later recovery of the folder
/// reuses it. `None` when neither can be had (the marker damaged, no identity, or the write
/// failed): the pass then keeps the path behavior, untagged.
fn established_identity(e: &mut Engine, dir: &Path) -> Option<transit_model::PassId> {
    use crate::kept_pass::{Readout, recovered_pass, write_recovered_pass};
    match recovered_pass(dir) {
        Readout::Found(id) => Some(id),
        Readout::Damaged => {
            log::warn!("recovery: {}: its recovered-pass cannot be read; the pass is found by path", dir.display());
            None
        }
        Readout::Missing => {
            let established = e.new_pass_id().and_then(|id| write_recovered_pass(dir, id).map(|()| id));
            established.map_err(|err| log::warn!("recovery: no identity for the pass in {}: {err}; it is found by path", dir.display())).ok()
        }
    }
}

/// The takes of the recording `plan` (the plan `left` holds) to place, repaired, minus those
/// already placed in `s`. A take `s` already lists as a recording kept but not placed is not
/// repaired: it stays in the pass (Stop finished it) and is placed or refused with the rest
/// ([`crate::io::place_pass`] reuses its source, or reads its file again when it was listed
/// without one, and lists it again when it still cannot be read). It is found by the plan's pass
/// identity and its index in the plan for an entry tagged with that identity, with a source or
/// without, whatever path the source has now (O.4.3), and by its file's path for an untagged entry
/// with a loaded source (an older build's). A take the plan names that isn't a take file transit
/// recorded, in a folder it records into, is left untouched and added to `skipped`.
fn unfinished_takes(left: &Leftover, s: &Session, plan: &Recording, skipped: &mut Vec<String>) -> Vec<(transit_model::TrackId, PathBuf)> {
    let sources = |untagged_only: bool| -> Vec<SourceId> {
        s.unplaced_takes.iter().filter(|u| !untagged_only || u.pass().is_none()).filter_map(transit_model::UnplacedTake::source).collect()
    };
    let (kept, untagged) = (sources(false), sources(true));
    let loaded = |of: &dyn Fn(SourceId) -> bool| -> Vec<PathBuf> {
        s.sources.iter().filter(|src| s.pool.get(src.id).is_some() && of(src.id)).filter_map(|src| std::fs::canonicalize(&src.path).ok()).collect()
    };
    let (placed, unplaced) = (loaded(&|id| !kept.contains(&id)), loaded(&|id| untagged.contains(&id)));
    // Listed for the pass, with its source or without one (it could not be read at Stop): either
    // way the take takes part again, so a refusal lists it again and never drops it.
    let member_listed =
        |i: usize| plan.pass_id.is_some_and(|p| s.unplaced_takes.iter().any(|u| u.pass() == Some(p) && u.member().is_some_and(|(m, _)| m == i)));
    let folders = take_folders(left);
    let mut takes = Vec::new();
    for (i, t) in plan.takes.iter().enumerate() {
        // Its start was refused: the take holds no frame, and its captured audio is the kept file,
        // listed and never placed.
        if crate::io::start_refused(&t.path) {
            continue;
        }
        if member_listed(i) {
            takes.push((t.track, t.path.clone()));
            continue;
        }
        let file = std::fs::canonicalize(&t.path).ok();
        if file.as_ref().is_some_and(|p| unplaced.contains(p)) {
            takes.push((t.track, t.path.clone()));
            continue;
        }
        // A converted-rate autosave can change the source path, so this can miss an already placed take.
        if file.is_some_and(|p| placed.contains(&p)) {
            continue;
        }
        match repair_take(&t.path, &folders, t.channels, plan.rate) {
            Ok(frames) if frames > 0 => takes.push((t.track, t.path.clone())),
            Ok(_) => {}
            Err(err) => {
                log::warn!("recovery skipped the take {}: {err}", t.path.display());
                skipped.push(format!("{}: {err}", t.path.display()));
            }
        }
    }
    takes
}

/// The folders a recording in `left`'s session writes its takes into, resolved (links followed),
/// for checking that a file is inside one: see [`known_take_folders`].
fn take_folders(left: &Leftover) -> Vec<PathBuf> {
    known_take_folders(left).into_iter().filter_map(|d| std::fs::canonicalize(d).ok()).collect()
}

/// The folders a recording in `left`'s session writes its takes into: the `Audio Files` next to
/// the session file, or, never saved, the one in its folder under the autosave root; those that
/// exist, each once (two names of one folder are one folder), in the form the session knows them
/// by. A file found in one is said in that form, the form the plan's own takes are said in, never
/// in a resolved form the person did not choose (a short name expanded, a link or a mapped drive
/// followed).
fn known_take_folders(left: &Leftover) -> Vec<PathBuf> {
    let saved = left.origin.as_deref().and_then(|o| Path::new(o).parent()).map(|d| d.join("Audio Files"));
    let unsaved = left.dir.parent().map(|root| root.join(sanitize_name(&left.name)).join("Audio Files"));
    let mut resolved = Vec::new();
    let mut out = Vec::new();
    for d in saved.into_iter().chain(unsaved) {
        if let Ok(r) = std::fs::canonicalize(&d)
            && !resolved.contains(&r)
        {
            resolved.push(r);
            out.push(d);
        }
    }
    out
}

/// Make a take file's header cover all the audio in it; returns its frames. The recorder
/// rewrites the header only every second, so a crash leaves up to a second uncovered. Only a
/// regular file in one of `folders` that starts with the header the recorder writes is touched.
fn repair_take(path: &Path, folders: &[PathBuf], channels: usize, rate: u32) -> std::io::Result<u64> {
    let refuse = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, why.to_string());
    if !std::fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(refuse("not a regular file"));
    }
    let folder = path.parent().and_then(|d| std::fs::canonicalize(d).ok());
    if !folder.is_some_and(|d| folders.contains(&d)) {
        return Err(refuse("not in a folder transit records into"));
    }
    let mut f = std::fs::OpenOptions::new().read(true).write(true).open(path)?;
    let plain = transit_audio_io::wav_float_header(channels, rate, 0).map_err(std::io::Error::other)?;
    let mut head = Vec::with_capacity(plain.len() + transit_audio_io::take_origin::CHUNK_LEN);
    std::io::Read::read_to_end(&mut std::io::Read::take(&mut f, (plain.len() + transit_audio_io::take_origin::CHUNK_LEN) as u64), &mut head)?;
    // The layout the recorder wrote (ADR 0073 amendment 2026-12-13, part 3): plain, or carrying
    // the take-origin chunk before `data`, its descriptor rewritten as read, never added.
    let Some(payload) = take_layout(&head, &plain, channels, rate) else {
        return Err(refuse("not a take transit recorded"));
    };
    let header = |frames| {
        match &payload {
            None => transit_audio_io::wav_float_header(channels, rate, frames),
            Some(p) => transit_audio_io::take_origin::wav_float_header(channels, rate, frames, p),
        }
        .map_err(std::io::Error::other)
    };
    let start = header(0)?.len() as u64;
    let audio = f.metadata()?.len().saturating_sub(start);
    let frames = audio / (channels.max(1) as u64 * 4);
    std::io::Seek::rewind(&mut f)?;
    f.write_all(&header(frames)?)?;
    f.sync_all()?;
    Ok(frames)
}

/// Which of the recorder's two header layouts `head` (a take file's first bytes) has, given the
/// plain one, `plain`: `Some(None)` plain, `Some(Some(descriptor))` with a `tlpl` chunk of version
/// 1's length just before `data` (its bytes as read, whatever they say), `None` neither.
fn take_layout(head: &[u8], plain: &[u8], channels: usize, rate: u32) -> Option<Option<[u8; transit_audio_io::take_origin::PAYLOAD_LEN]>> {
    use transit_audio_io::take_origin::{CHUNK_LEN, ID, PAYLOAD_LEN};
    if head.get(..plain.len()).is_some_and(|h| is_take_header(h, plain)) {
        return Some(None);
    }
    let at = plain.len().checked_sub(8)?;
    let chunk = head.get(at..at + CHUNK_LEN)?;
    if chunk[..4] != ID || chunk[4..8] != (PAYLOAD_LEN as u32).to_le_bytes() {
        return None;
    }
    let mut payload = [0u8; PAYLOAD_LEN];
    payload.copy_from_slice(&chunk[8..]);
    let expected = transit_audio_io::take_origin::wav_float_header(channels, rate, 0, &payload).ok()?;
    head.get(..expected.len()).is_some_and(|h| is_take_header(h, &expected)).then_some(Some(payload))
}

/// `head` is a take header like `expected` (the recorder's header for no frames yet): RIFF or
/// RF64 WAVE, the same format chunk at the same place, and the data chunk right after it all.
/// Only the sizes and frame counts may differ.
fn is_take_header(head: &[u8], expected: &[u8]) -> bool {
    let magic = matches!(head.get(..4), Some(b"RIFF" | b"RF64")) && head.get(8..12) == Some(b"WAVE");
    let fmt = expected.windows(4).position(|w| w == b"fmt ");
    let fmt_len = fmt.and_then(|at| expected.get(at + 4..at + 8)).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes);
    let same_fmt = match (fmt, fmt_len) {
        (Some(at), Some(n)) => {
            let end = at.saturating_add(8).saturating_add(n as usize);
            expected.get(at..end).is_some_and(|chunk| head.get(at..end) == Some(chunk))
        }
        _ => false,
    };
    let data = expected.len().checked_sub(8).and_then(|at| head.get(at..at + 4)) == Some(b"data");
    magic && same_fmt && data
}

/// The recording plan in `dir`.
pub(crate) fn plan_of(dir: &Path) -> Option<Recording> {
    serde_json::from_str(&std::fs::read_to_string(dir.join(RECORDING)).ok()?).ok()
}

/// `path`, which `left`'s plan names as its MIDI journal, is one transit wrote: a regular file
/// with the journal extension in a folder it records into (as [`repair_take`] checks a take), or
/// the copy a retained pass owns in `left`'s own folder ([`retain`]).
/// The plan is only a file in a folder, so nothing it names is trusted further than that.
fn trusted_journal(left: &Leftover, path: &Path) -> std::io::Result<()> {
    let refuse = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{}: {why}", path.display()));
    if path.extension().and_then(|e| e.to_str()) != Some(crate::midi_journal::EXTENSION) {
        return Err(refuse("not a MIDI journal file name"));
    }
    if !std::fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(refuse("not a regular file"));
    }
    let folder = path.parent().and_then(|d| std::fs::canonicalize(d).ok());
    let owned = std::fs::canonicalize(&left.dir).ok();
    if !folder.is_some_and(|d| owned.as_ref() == Some(&d) || take_folders(left).contains(&d)) {
        return Err(refuse("not in a folder transit records into"));
    }
    Ok(())
}

/// Is `left`'s MIDI journal still there and one [`recover`] may use? After a failed
/// recovery this says the failure may pass (a locked file) and the leftover is worth keeping. The
/// journal is the one its plan names, or the one found by its pass's identity (part 7.8).
pub fn midi_journal_usable(left: &Leftover) -> bool {
    pass_journal(left).is_some_and(|j| trusted_journal(left, &j).is_ok())
}

/// The journal of `left`'s pass: the one its plan names, else, for a plan that expects MIDI and
/// names none, the one journal found by its pass's identity ([`expected_journal`]; part 7.8).
fn pass_journal(left: &Leftover) -> Option<PathBuf> {
    left.midi_journal.clone().or_else(|| match expected_journal(left) {
        Expected::Found(path) => Some(path),
        Expected::None | Expected::Several(_) => None,
    })
}

/// What recovery has of an interrupted pass's MIDI ([`journal_pass`]).
enum Midi {
    /// No MIDI to place: the plan names no journal, or the autosave
    /// already holds the pass's clips.
    None,
    /// The journal, read back for placing (a journal holding no event places nothing).
    Pass(Box<crate::midi_journal::JournalPass>),
    /// The plan names a journal recovery cannot use, said in `why`; `listed` is the journal when
    /// it is one transit wrote, to list with the pass. The journal is left exactly as it is.
    Unavailable { why: String, listed: Option<PathBuf> },
    /// The journal's header names another pass or another latch than the plan (both sides carry
    /// the identity): said in `why`, the journal listed with the pass and left exactly as it is.
    Conflict { why: String, journal: PathBuf },
}

/// Which identity a journal's header contradicts its plan on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Conflict {
    Pass,
    Latch,
}

/// Does the header of the journal read back as `journal` (its `pass_id` and `latch_id`) contradict
/// `plan`'s? Only when both sides carry an identity: one a journal or plan written before it
/// existed lacks is no evidence either way.
fn conflict(plan: Option<&Recording>, journal: &Recording) -> Option<Conflict> {
    let plan = plan?;
    fn differ<T: PartialEq>(a: Option<T>, b: Option<T>) -> bool {
        matches!((a, b), (Some(a), Some(b)) if a != b)
    }
    if differ(plan.pass_id, journal.pass_id) {
        Some(Conflict::Pass)
    } else if differ(plan.latch_id, journal.latch_id) {
        Some(Conflict::Latch)
    } else {
        None
    }
}

/// The journal at `path` contradicts `left`'s plan ([`conflict`]); a journal whose header cannot
/// be read shows nothing either way.
fn conflicting(left: &Leftover, path: &Path) -> bool {
    let header = crate::midi_journal::read(path).ok().map(|j| j.header);
    header.is_some_and(|h| {
        conflict(plan_of(&left.dir).as_ref(), &Recording { pass_id: h.pass_id, latch_id: h.latch_id, ..Recording::new(0) }).is_some()
    })
}

/// The MIDI of the pass `left`'s plan names (#25). A journal the plan names is expected MIDI:
/// missing, not one transit wrote in a folder it records into, unopenable or unreadable, it is
/// unavailable, never deleted, changed, or (when not trusted) read. A journal cut off by the crash
/// reads back its complete records. With the clips already in the autosave, the journal transit
/// wrote is deleted: they are placed.
fn journal_pass(left: &Leftover) -> Midi {
    let found;
    let journal = match left.midi_journal.as_deref() {
        Some(journal) => journal,
        None if left.midi_placed => return Midi::None,
        // A pass that expected MIDI and whose plan names no journal yet (its header was written
        // after the plan on disk): the journal naming the pass, never "no MIDI" (part 7.8).
        None => match expected_journal(left) {
            Expected::Found(path) => {
                found = path;
                &found
            }
            Expected::None => return Midi::None,
            Expected::Several(n) => {
                return Midi::Unavailable { why: format!("{n} MIDI journals name its pass, so which one it recorded cannot be told"), listed: None };
            }
        },
    };
    let trusted = trusted_journal(left, journal);
    if left.midi_placed {
        match trusted {
            // Contradicting evidence is never retired automatically (the judge's ruling B).
            Ok(()) if conflicting(left, journal) => log::warn!("autosave: left a MIDI journal naming another recording alone"),
            Ok(()) => {
                let _ = std::fs::remove_file(journal);
            }
            Err(err) => log::warn!("autosave: left the MIDI journal alone: {err}"),
        }
        return Midi::None;
    }
    let shown = journal.display();
    let unavailable = |why: String, listed: bool| Midi::Unavailable { why, listed: listed.then(|| journal.to_path_buf()) };
    match trusted {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return unavailable(format!("its MIDI journal is missing ({shown})"), false),
        Err(err) => return unavailable(format!("its MIDI journal was not used ({err})"), false),
        Ok(()) => {}
    }
    if let Err(err) = std::fs::File::open(journal) {
        return unavailable(format!("its MIDI journal could not be opened ({shown}: {err})"), true);
    }
    // The audio takes of the same pass: its laps are cut through the same end as theirs.
    let plan = plan_of(&left.dir);
    let takes = plan.as_ref().map(|p| p.takes.clone()).unwrap_or_default();
    match crate::midi_journal::read_pass(journal, takes) {
        // A header naming another pass or another latch than the plan's (ADR 0073 part 7.8, the
        // judge's ruling B): the pass is refused whole, saying which and where the journal is.
        Ok(pass) => match conflict(plan.as_ref(), &pass.plan) {
            Some(c) => {
                let what = match c {
                    Conflict::Pass => "recording",
                    Conflict::Latch => "transport latch",
                };
                // Said in the form the plan names it or it was found in (`known_take_folders`).
                let at = crate::file_access::plain(journal.to_path_buf());
                let why = format!("its MIDI journal identifies a different {what}. The journal was kept at {}", at.display());
                Midi::Conflict { why, journal: journal.to_path_buf() }
            }
            None => Midi::Pass(Box::new(pass)),
        },
        Err(err) => unavailable(format!("its MIDI journal could not be read ({err})"), true),
    }
}

/// What [`expected_journal`] found.
enum Expected {
    /// The plan does not expect MIDI (or names no pass), or no journal names the pass: no journal
    /// was written (the pass had not latched its MIDI).
    None,
    Found(PathBuf),
    /// More than one journal names the pass.
    Several(usize),
}

/// The MIDI journal of `left`'s pass when its plan expects MIDI but names no journal: the one
/// journal in the folders transit records into whose header names the pass's identity (ADR 0073
/// amendment 2026-12-13, part 7.8). At most [`crate::orphan_takes::MOST_ENTRIES`] entries of each
/// folder are read.
fn expected_journal(left: &Leftover) -> Expected {
    let Some(pass) = plan_of(&left.dir).filter(|p| p.midi_expected).and_then(|p| p.pass_id) else { return Expected::None };
    let mut found: Vec<PathBuf> = Vec::new();
    for folder in known_take_folders(left) {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for path in entries.flatten().take(crate::orphan_takes::MOST_ENTRIES).map(|e| e.path()) {
            if trusted_journal(left, &path).is_err() || found.contains(&path) {
                continue;
            }
            if crate::midi_journal::read(&path).is_ok_and(|j| j.header.pass_id == Some(pass)) {
                found.push(path);
            }
        }
    }
    match found.len() {
        0 => Expected::None,
        1 => Expected::Found(found.remove(0)),
        n => Expected::Several(n),
    }
}

/// Keep a refused pass recoverable on its own (ADR 0039 amendment, A.4): a new folder under `root`
/// in the autosave format, holding `session` (opened from the session file `origin`) as the
/// refusal left it and the pass's `plan`, which names its take files and its MIDI journal unplaced.
/// No open session holds the folder, so every later launch offers it (a recording plan keeps it
/// from ever being taken for outdated) until it is recovered or discarded, whatever the session's
/// own autosave does meanwhile: another recording, a save, a close. Returns the folder.
///
/// The folder owns its MIDI: the plan's journal, complete and closed by its caller, is copied into
/// the folder and synced before the plan is written, and the plan names that copy, so discarding
/// another offer that names the original (the session's own autosave, left by a crash before it
/// dropped the pass's plan) never takes this pass's MIDI, and discarding this folder deletes only
/// its copy. If anything fails, no plan is published, the folder is removed and the original
/// journal is left as it is.
pub fn retain(root: &Path, session: &Session, origin: Option<&str>, plan: &Recording) -> Result<PathBuf> {
    retain_with(root, session, origin, plan, |_| Ok(()), |_, _| Ok(()))
}

/// [`retain`] with two hooks into its folder: `before` runs once the folder is created, before
/// anything of the pass is in it; `after` once the journal copy, the snapshot and the plan (`owned`,
/// naming the copy) are written. Either failing fails the retention as any write failure does: the
/// folder is removed and nothing else is touched.
pub(crate) fn retain_with(
    root: &Path,
    session: &Session,
    origin: Option<&str>,
    plan: &Recording,
    before: impl FnOnce(&Path) -> Result<()>,
    after: impl FnOnce(&Path, &Recording) -> Result<()>,
) -> Result<PathBuf> {
    let mut a = Autosave::create(root, &session.name)?;
    let dir = a.dir.clone();
    let written = before(&dir)
        .and_then(|()| own_journal(&dir, plan))
        .and_then(|owned| a.write(session, origin, Some(&owned)).and_then(|()| after(&dir, &owned)));
    match written {
        Ok(()) => Ok(a.dir.clone()),
        Err(err) => {
            a.discard();
            Err(err)
        }
    }
}

/// `plan` with its MIDI journal copied, whole and synced, into the retained folder `dir`, under
/// its own file name; the plan names the copy.
fn own_journal(dir: &Path, plan: &Recording) -> Result<Recording> {
    let Some(journal) = plan.midi_journal.as_deref() else { return Ok(plan.clone()) };
    let name = journal.file_name().ok_or_else(|| EngineError::Io(format!("{}: not a MIDI journal file name", journal.display())))?;
    let copy = dir.join(name);
    let bytes = std::fs::read(journal).map_err(|err| io_error(journal, err))?;
    write_synced(&copy, &bytes).map_err(|err| io_error(&copy, err))?;
    Ok(Recording { midi_journal: Some(copy), ..plan.clone() })
}

/// Delete a leftover autosave, and the MIDI journal it names if it is one transit wrote that no
/// other folder under the autosave root names in its plan (ADR 0039 amendment 2026-12-08, O.1.8):
/// a journal outside the leftover's own folder is kept when another plan names it, at any depth
/// under the root, or when that cannot be told (a folder or a plan in it cannot be read, a path a
/// plan names cannot be resolved, or the root is larger or deeper than the search goes).
pub fn discard(left: &Leftover) {
    // A journal found by the pass's identity is retired as a named one is (part 7.8).
    if let Some(journal) = &pass_journal(left) {
        match trusted_journal(left, journal).and_then(|()| unshared_journal(left, journal)) {
            // Contradicting evidence is never retired (the judge's ruling B).
            Ok(()) if conflicting(left, journal) => log::warn!("autosave: left a MIDI journal naming another recording alone"),
            Ok(()) => {
                let _ = std::fs::remove_file(journal);
            }
            Err(err) => log::warn!("autosave: left the MIDI journal alone: {err}"),
        }
    }
    let _ = std::fs::remove_dir_all(&left.dir);
}

/// How many folders below the autosave root [`unshared_journal`] searches through, and how many
/// folders it reads at most: a root beyond either keeps the journal.
const SEARCH_DEPTH: usize = 16;
pub(crate) const SEARCH_FOLDERS: usize = 10_000;

/// `journal` (named by `left`'s plan) lies in `left`'s own folder, or no other folder under the
/// autosave root names it in its plan. The root is searched through its whole tree, folder by
/// folder in name order, without following links; `left`'s own folder, removed with it, is left
/// out. Every way the check can stop short counts as naming it, so the journal is kept: a folder
/// that cannot be listed, a plan that cannot be read, a path a plan names that cannot be resolved
/// (a path that does not exist is not this journal), a link to a folder, or a tree larger or
/// deeper than the search goes.
fn unshared_journal(left: &Leftover, journal: &Path) -> std::io::Result<()> {
    let shared = |why: String| std::io::Error::other(format!("{}: {why}", journal.display()));
    let own = std::fs::canonicalize(&left.dir)?;
    let wanted = std::fs::canonicalize(journal)?;
    if wanted.parent() == Some(own.as_path()) {
        return Ok(());
    }
    let root = left.dir.parent().ok_or_else(|| shared("the autosave root is unknown".into()))?;
    let names = |j: &Path| {
        j == journal
            || match std::fs::canonicalize(j) {
                Ok(other) => other == wanted,
                Err(err) => err.kind() != std::io::ErrorKind::NotFound,
            }
    };
    let mut pending = vec![(root.to_path_buf(), 0)];
    let mut read = 0;
    while let Some((dir, depth)) = pending.pop() {
        read += 1;
        if read > SEARCH_FOLDERS {
            return Err(shared(format!("the autosave root holds more than {SEARCH_FOLDERS} folders to search")));
        }
        if depth > 0 {
            match std::fs::symlink_metadata(dir.join(RECORDING)) {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
                Ok(_) => {
                    let plan = plan_of(&dir).ok_or_else(|| shared(format!("the plan in {} cannot be read", dir.display())))?;
                    if plan.midi_journal.as_deref().is_some_and(names) {
                        return Err(shared(format!("another plan names it, or may ({})", dir.display())));
                    }
                }
            }
        }
        let mut folders = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_symlink() {
                match std::fs::metadata(&path) {
                    Ok(m) if m.is_dir() => return Err(shared(format!("{} is a link to a folder", path.display()))),
                    Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
                    _ => {}
                }
            } else if kind.is_dir() && path != left.dir && std::fs::canonicalize(&path)? != own {
                folders.push(path);
            }
        }
        if !folders.is_empty() && depth >= SEARCH_DEPTH {
            return Err(shared(format!("folders lie deeper than {SEARCH_DEPTH} under the autosave root")));
        }
        folders.sort();
        pending.extend(folders.into_iter().rev().map(|f| (f, depth + 1)));
    }
    Ok(())
}

/// Copy the file `from` into the folder `dir` as `name`, byte for byte and synced, through a
/// temporary name beside it, so the copy is there whole or not at all. Nothing is decoded.
fn copy_bytes(from: &Path, dir: &Path, name: &str) -> Result<()> {
    let tmp = dir.join(format!("{name}.copying"));
    let copied = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let mut src = std::fs::File::open(from)?;
        let len = src.metadata()?.len();
        let mut dst = std::fs::File::create(&tmp)?;
        let n = std::io::copy(&mut src, &mut dst)?;
        dst.sync_all()?;
        drop(dst);
        if n != len {
            return Err(std::io::Error::other(format!("{n} of {len} bytes were copied")));
        }
        std::fs::rename(&tmp, dir.join(name))
    })();
    copied.map_err(|err| {
        let _ = std::fs::remove_file(&tmp);
        EngineError::Io(format!("{} could not be copied into {}: {err}", from.display(), dir.display()))
    })
}

pub(crate) fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut f = std::fs::File::create(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

pub(crate) fn write_atomically(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    write_synced(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, path)).map_err(|err| {
        let _ = std::fs::remove_file(&tmp);
        io_error(path, err)
    })
}

fn io_error(path: &Path, err: std::io::Error) -> EngineError {
    EngineError::Io(format!("{}: {err}", path.display()))
}

#[cfg(test)]
#[path = "tests_autosave.rs"]
mod tests;

#[cfg(test)]
#[path = "tests_autosave_journal.rs"]
mod tests_journal;

#[cfg(test)]
#[path = "tests_orphan_takes.rs"]
mod tests_orphan_takes;
#[cfg(test)]
#[path = "tests_placement_recovery.rs"]
mod tests_placement_recovery;
#[cfg(test)]
#[path = "tests_press_journal.rs"]
mod tests_press_journal;
#[cfg(test)]
#[path = "tests_press_lead_crash.rs"]
mod tests_press_lead_crash;
#[cfg(test)]
#[path = "tests_punch_midi_notice.rs"]
mod tests_punch_midi_notice;
#[cfg(test)]
#[path = "tests_take_repair.rs"]
mod tests_take_repair;

#[cfg(test)]
#[path = "tests_autosave_unloaded.rs"]
mod tests_unloaded;
