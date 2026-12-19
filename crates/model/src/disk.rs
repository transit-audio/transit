//! Disk-backed audio sources (ADR 0035, issue #187).
//!
//! A source is either decoded into memory ([`crate::SourceAudio::buffer`]) or disk-backed: a
//! [`DiskSource`] that reads its file on demand. Live playback never reads the file on the audio
//! thread. A streaming thread ([`DiskSource::pump`], run by [`register`]'s thread) reads each
//! playing clip's content into one of the source's fixed ring slots ahead of the playhead; the
//! audio thread only drains a ring ([`DiskSource::stream`]), allocation-free and lock-free. A ring
//! that does not hold the block plays silence for that clip and counts a disk underrun
//! ([`underruns`]); the callback never waits. Offline renders (bounce, export, consolidate) read
//! the same file synchronously through [`DiskSource::with_sync`], so they produce what an
//! in-memory source of the same file produces, sample for sample.
//!
//! A file that cannot be opened or read (a drive unplugged, a file moved) reads as silence, and
//! the source says why ([`DiskSource::fault`]) until a later open succeeds: the next prime for
//! playback, [`DiskSource::check`] before an offline render (issue #523).
//!
//! A ring is keyed by clip time (samples from the clip's start), and holds the source channels'
//! samples already mapped through the clip's loop and stretch ([`ClipReader::read`], the
//! function the in-memory read uses too: a stretched clip goes through the band-limited reader on
//! the streamer thread, ADR 0056 decision 8.6). Clip time only moves forward while the transport
//! plays, so a ring never needs to wrap content; a locate or a transport loop is a new stream.

mod peaks;
mod read;
mod retarget;
mod stream;

use crate::{Clip, ClipLoop, Session};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use transit_audio_io::{AudioInfo, BlockReader};
use transit_time::{Range, Samples};

pub use peaks::{DiskPeaks, PEAKS_BUCKET, PeaksOrigin, load_or_build_peaks, sidecar_path};
pub use read::{ClipReader, ClipSource, Frames, MAX_RATE, Memory, SyncSource, prepare_reader};
pub use stream::{PUMP_INTERVAL, register};

/// Ring slots per source: streams of its clips that can be held at once (the playing one and the
/// transport loop's start for each clip under the playhead).
pub const SLOTS: usize = 8;
/// Cue and refill requests the audio thread can leave between two streamer passes.
pub const REQUESTS: usize = 16;
/// Seconds of audio a ring holds ahead of the playhead.
pub const WINDOW_SECS: u32 = 2;
/// The smallest ring, frames (a very low sample rate still gets several device periods).
const MIN_WINDOW: usize = 1 << 14;
/// Frames the synchronous reader and the streamer read from the file at a time (more when one
/// read's taps span more, which they never do at the reader's rates: at most 1,025 frames).
const CACHE_FRAMES: usize = 1 << 16;

/// A take longer than this many minutes is placed disk-backed (the default of the setting).
pub const DEFAULT_STREAM_MINUTES: f64 = 10.0;
/// The session setting (`EditState::values`) with the minutes over which a take is disk-backed.
pub const STREAM_MINUTES_KEY: &str = "disk.stream_minutes";
/// Environment variable overriding [`STREAM_MINUTES_KEY`] for the process (minutes, > 0).
pub const STREAM_MINUTES_ENV: &str = "TRANSIT_DISK_STREAM_MINUTES";

/// Clip renders that found their ring short and played silence, every source in the process
/// ("Disk underruns" in the diagnostics).
static UNDERRUNS: AtomicU64 = AtomicU64::new(0);

/// Disk underruns since the process started: clip blocks the audio thread played as silence
/// because the streamer had not read them yet.
pub fn underruns() -> u64 {
    UNDERRUNS.load(Ordering::Relaxed)
}

/// The length over which a take at `rate` is placed disk-backed: [`STREAM_MINUTES_ENV`] when set
/// to a positive number, else the session's [`STREAM_MINUTES_KEY`], else [`DEFAULT_STREAM_MINUTES`].
pub fn stream_threshold_frames(s: &Session, rate: u32) -> u64 {
    let env = std::env::var(STREAM_MINUTES_ENV).ok().and_then(|v| v.trim().parse::<f64>().ok()).filter(|m| m.is_finite() && *m > 0.0);
    let minutes = env.unwrap_or_else(|| s.edit.value(STREAM_MINUTES_KEY, DEFAULT_STREAM_MINUTES));
    let minutes = if minutes.is_finite() && minutes > 0.0 { minutes } else { DEFAULT_STREAM_MINUTES };
    (minutes * 60.0 * f64::from(rate)).min(u64::MAX as f64) as u64
}

/// A file a disk-backed source reads, frames at a time. [`BlockFile`] is the real one; tests
/// supply their own.
pub trait DiskFile: Send {
    /// Read up to `frames` frames from frame `at` into `out`, one vector per channel, cleared and
    /// refilled. Returns the frames read: fewer at the end of the file, 0 past it.
    fn read_at(&mut self, at: u64, frames: usize, out: &mut Vec<Vec<f32>>) -> std::io::Result<usize>;
}

/// Opens a new reader of a source's file: the streamer, the synchronous reader and the peaks
/// builder each hold their own.
pub type Opener = Arc<dyn Fn() -> Result<Box<dyn DiskFile>, String> + Send + Sync>;

/// A native PCM file (WAV, BWF, RF64, AIFF) read through [`BlockReader`]. Compressed formats are
/// not streamed (ADR 0035: they stay in memory in slice 1).
pub struct BlockFile {
    reader: BlockReader,
    pos: u64,
    tmp: Vec<Vec<f32>>,
}

impl BlockFile {
    /// Open the file at `path`, `len` bytes long (its real length, or what its header is sized
    /// against), as native PCM. Anything [`BlockReader`] cannot seek in is refused.
    pub fn open(path: &Path, len: u64) -> Result<(BlockFile, AudioInfo), String> {
        let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let ext = path.extension().and_then(|x| x.to_str()).map(str::to_ascii_lowercase);
        let mut reader = BlockReader::open(Box::new(file), len, ext.as_deref()).map_err(|e| format!("{}: {e}", path.display()))?;
        if !reader.seek(0).map_err(|e| format!("{}: {e}", path.display()))? {
            return Err(format!("{}: only PCM WAV and AIFF files are streamed from disk", path.display()));
        }
        let info = reader.info().clone();
        Ok((BlockFile { reader, pos: 0, tmp: Vec::new() }, info))
    }
}

impl DiskFile for BlockFile {
    fn read_at(&mut self, at: u64, frames: usize, out: &mut Vec<Vec<f32>>) -> std::io::Result<usize> {
        if at != self.pos {
            self.reader.seek(at).map_err(std::io::Error::other)?;
            self.pos = at;
        }
        let channels = usize::from(self.reader.info().channels);
        out.resize_with(channels, Vec::new);
        out.iter_mut().for_each(Vec::clear);
        let mut got = 0;
        while got < frames {
            let n = self.reader.read(&mut self.tmp, frames - got).map_err(std::io::Error::other)?;
            if n == 0 {
                break;
            }
            for (o, t) in out.iter_mut().zip(&self.tmp) {
                o.extend_from_slice(t);
            }
            got += n;
        }
        self.pos += got as u64;
        Ok(got)
    }
}

/// How a clip's time maps to its source: what a stream needs of the clip, `Copy` so the audio
/// thread can hand it to the streamer without allocating.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StreamMap {
    pub clip: u64,
    pub offset: Samples,
    /// The clip time at which `offset` is read (ADR 0056 decision 5.1); 0 at a stretch of 1, where
    /// [`StreamMap::of`] stores the clip's normal form.
    pub anchor: Samples,
    pub looping: Option<ClipLoop>,
    /// The clip's stretch, 1.0 when it is not a finite positive number (as the mix reads it).
    pub stretch: f64,
    pub length: Samples,
}

impl StreamMap {
    /// What a ring was filled with besides the clip id (FNV-1a over offset, anchor, loop, stretch
    /// and length): a ring cued under another mapping of the same clip (a slip, a trim, a loop or
    /// stretch change) is a miss, never a read of the old content.
    pub fn fingerprint(&self) -> u64 {
        let (ls, le, lf) = self.looping.map_or((0, 0, 0u8), |l| (l.start, l.end, 1));
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let words = [self.offset as u64, self.anchor as u64, ls as u64, le as u64, u64::from(lf), self.stretch.to_bits(), self.length as u64];
        for w in words {
            for b in w.to_le_bytes() {
                h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
            }
        }
        h
    }

    /// The map of an audio clip, in its canonical form (a stretch of 1 reads from `x(0)` with anchor
    /// 0, ADR 0056 decision 5.3); `None` for a MIDI clip.
    pub fn of(clip: &Clip) -> Option<StreamMap> {
        let (offset, anchor) = clip.canonical_mapping()?;
        let stretch = crate::clip_map::playable_stretch(clip.stretch);
        Some(StreamMap { clip: clip.id.0, offset, anchor, looping: clip.looping, stretch, length: clip.length })
    }
}

/// A slot's states. Only the streamer moves a slot; the audio thread reads `LIVE` ones.
const FREE: u8 = 0;
const CUEING: u8 = 1;
const LIVE: u8 = 2;

/// One ring: a stream of one clip's content from clip time `base`.
///
/// The streamer writes clip times `head..` and publishes `head` (Release); it never writes more
/// than a ring ahead of `read`, so it only overwrites what the reader has passed. The reader takes
/// `busy` around a read; the streamer re-cues a slot only when it is not busy (both SeqCst, so one
/// of them sees the other).
struct Slot {
    state: AtomicU8,
    busy: AtomicBool,
    clip: AtomicU64,
    /// [`StreamMap::fingerprint`] of the mapping the ring was cued with.
    map: AtomicU64,
    base: AtomicI64,
    head: AtomicI64,
    read: AtomicI64,
    /// Reads so far, so the streamer can tell a stream still being played from an idle one.
    reads: AtomicU64,
    /// `channels × window` samples (f32 bits), channel-major; made the first time the slot is used.
    ring: OnceLock<Box<[AtomicU32]>>,
}

impl Slot {
    fn new() -> Slot {
        Slot {
            state: AtomicU8::new(FREE),
            busy: AtomicBool::new(false),
            clip: AtomicU64::new(0),
            map: AtomicU64::new(0),
            base: AtomicI64::new(0),
            head: AtomicI64::new(0),
            read: AtomicI64::new(0),
            reads: AtomicU64::new(0),
            ring: OnceLock::new(),
        }
    }

    /// Whether this slot streams `map`'s clip as `map` maps it, and holds, or will hold, clip time `k`.
    fn covers(&self, map: &StreamMap, k: Samples, window: usize) -> bool {
        self.state.load(Ordering::Acquire) == LIVE && self.is(map) && {
            let (base, read) = (self.base.load(Ordering::Acquire), self.read.load(Ordering::Acquire));
            k >= base && k >= read && k < read.saturating_add(window as i64)
        }
    }
}

impl Slot {
    /// The slot's clip and mapping are `map`'s.
    fn is(&self, map: &StreamMap) -> bool {
        self.clip.load(Ordering::Acquire) == map.clip && self.map.load(Ordering::Acquire) == map.fingerprint()
    }
}

/// A cue or refill request the audio thread leaves for the streamer.
struct Request {
    state: AtomicU8,
    clip: AtomicU64,
    k: AtomicI64,
    offset: AtomicI64,
    anchor: AtomicI64,
    loop_start: AtomicI64,
    loop_end: AtomicI64,
    looped: AtomicBool,
    stretch: AtomicU64,
    length: AtomicI64,
}

const EMPTY: u8 = 0;
const WRITING: u8 = 1;
const READY: u8 = 2;

impl Request {
    fn new() -> Request {
        Request {
            state: AtomicU8::new(EMPTY),
            clip: AtomicU64::new(0),
            k: AtomicI64::new(0),
            offset: AtomicI64::new(0),
            anchor: AtomicI64::new(0),
            loop_start: AtomicI64::new(0),
            loop_end: AtomicI64::new(0),
            looped: AtomicBool::new(false),
            stretch: AtomicU64::new(0),
            length: AtomicI64::new(0),
        }
    }

    /// Fill and publish an empty request; `false` when it was taken meanwhile.
    fn post(&self, map: &StreamMap, k: Samples) -> bool {
        if self.state.compare_exchange(EMPTY, WRITING, Ordering::Acquire, Ordering::Relaxed).is_err() {
            return false;
        }
        self.clip.store(map.clip, Ordering::Relaxed);
        self.k.store(k, Ordering::Relaxed);
        self.offset.store(map.offset, Ordering::Relaxed);
        self.anchor.store(map.anchor, Ordering::Relaxed);
        self.loop_start.store(map.looping.map_or(0, |l| l.start), Ordering::Relaxed);
        self.loop_end.store(map.looping.map_or(0, |l| l.end), Ordering::Relaxed);
        self.looped.store(map.looping.is_some(), Ordering::Relaxed);
        self.stretch.store(map.stretch.to_bits(), Ordering::Relaxed);
        self.length.store(map.length, Ordering::Relaxed);
        self.state.store(READY, Ordering::Release);
        true
    }

    /// Take a published request, leaving the entry empty.
    fn take(&self) -> Option<(StreamMap, Samples)> {
        if self.state.load(Ordering::Acquire) != READY {
            return None;
        }
        let looping = self
            .looped
            .load(Ordering::Relaxed)
            .then(|| ClipLoop { start: self.loop_start.load(Ordering::Relaxed), end: self.loop_end.load(Ordering::Relaxed) });
        let map = StreamMap {
            clip: self.clip.load(Ordering::Relaxed),
            offset: self.offset.load(Ordering::Relaxed),
            anchor: self.anchor.load(Ordering::Relaxed),
            looping,
            stretch: f64::from_bits(self.stretch.load(Ordering::Relaxed)),
            length: self.length.load(Ordering::Relaxed),
        };
        let k = self.k.load(Ordering::Relaxed);
        self.state.store(EMPTY, Ordering::Release);
        Some((map, k))
    }

    /// The same request is waiting: the clip, the clip time and the whole mapping (the stretch and
    /// the loop too, ADR 0056 decision 8.6), so a request under another mapping is not taken for it.
    fn is(&self, map: &StreamMap, k: Samples) -> bool {
        self.state.load(Ordering::Acquire) == READY
            && self.clip.load(Ordering::Relaxed) == map.clip
            && self.k.load(Ordering::Relaxed) == k
            && self.offset.load(Ordering::Relaxed) == map.offset
            && self.anchor.load(Ordering::Relaxed) == map.anchor
            && self.length.load(Ordering::Relaxed) == map.length
            && self.stretch.load(Ordering::Relaxed) == map.stretch.to_bits()
            && self.looped.load(Ordering::Relaxed) == map.looping.is_some()
            && map.looping.is_none_or(|l| self.loop_start.load(Ordering::Relaxed) == l.start && self.loop_end.load(Ordering::Relaxed) == l.end)
    }
}

/// A source file's frames, read a window at a time: the streamer's and the synchronous reader's.
pub(crate) struct Cache {
    file: Box<dyn DiskFile>,
    frames: u64,
    /// The source's channels (what a read gives every frame).
    channels: usize,
    /// Frames one read of the file loads.
    window: usize,
    start: u64,
    len: usize,
    data: Vec<Vec<f32>>,
    failed: bool,
    /// The read error not yet reported to the source ([`Cache::take_error`]).
    error: Option<String>,
}

impl Cache {
    fn new(file: Box<dyn DiskFile>, frames: u64, channels: usize, window: usize) -> Cache {
        Cache { file, frames, channels, window: window.max(1), start: 0, len: 0, data: Vec::new(), failed: false, error: None }
    }

    /// Read `frames` frames from frame `at` into the window; a read error leaves the file silent
    /// until a new reader is opened, and is kept for [`Cache::take_error`].
    fn load(&mut self, at: u64, frames: usize) {
        match self.file.read_at(at, frames, &mut self.data) {
            Ok(n) => (self.start, self.len) = (at, n),
            Err(e) => {
                self.failed = true;
                self.len = 0;
                self.error = Some(format!("reading failed: {e}"));
            }
        }
    }

    /// The read error this reader met, once: its owner records it on the source (issue #523).
    pub(crate) fn take_error(&mut self) -> Option<String> {
        self.error.take()
    }

    /// Channel `ch`'s sample at frame `x`; `None` past the file (as an in-memory source reads).
    /// After a read error the file reads as silence until a new reader is opened; the error is
    /// kept for [`Cache::take_error`].
    pub(crate) fn get(&mut self, ch: usize, x: usize) -> Option<f32> {
        let x = x as u64;
        if x >= self.frames || self.failed {
            return None;
        }
        if x < self.start || x >= self.start + self.len as u64 {
            // A little behind as well, for a caller stepping back a few frames.
            self.load(x.saturating_sub(4), self.window);
            if self.failed {
                return None;
            }
        }
        let i = usize::try_from(x.checked_sub(self.start)?).ok()?;
        self.data.get(ch)?.get(i).copied()
    }
}

/// A disk-backed source: its file, the rings the streamer fills and the audio thread drains, and
/// the waveform peaks once they are built. See the module documentation.
pub struct DiskSource {
    /// The file read and how to open it: one file for the source's life, unless a save moves the
    /// session onto a copy of it ([`DiskSource::retarget`], #629).
    target: Mutex<Target>,
    channels: usize,
    frames: u64,
    rate: u32,
    window: usize,
    /// Frames one read of the file loads ([`CACHE_FRAMES`]; tests use other sizes).
    cache_frames: usize,
    slots: Box<[Slot]>,
    requests: Box<[Request]>,
    pump: Mutex<stream::Pump>,
    sync: Mutex<Option<Cache>>,
    peaks: OnceLock<DiskPeaks>,
    underruns: AtomicU64,
    /// Why the file last failed to open or read, for the streamer ([`STREAMER`]) and the
    /// synchronous reader ([`SYNC`]) apart: each reader's next good open clears only its own.
    faults: Mutex<[Option<String>; 2]>,
    /// Failed opens and reads of the synchronous reader so far, so an offline render can tell
    /// whether it met one ([`DiskSource::sync_failures`]).
    sync_failures: AtomicU64,
    /// Whether the background peaks build may still write beside the file (#663); a new gate for
    /// each file the source reads.
    peaks_gate: Mutex<Arc<peaks::PeaksGate>>,
    /// Served by the streaming thread ([`register`]), which builds the peaks in the background.
    registered: AtomicBool,
}

/// The file a disk-backed source reads, and the opener of its readers.
struct Target {
    path: PathBuf,
    opener: Opener,
}

impl Drop for DiskSource {
    fn drop(&mut self) {
        self.stop_peaks();
    }
}

/// The readers a fault is recorded for.
const STREAMER: usize = 0;
const SYNC: usize = 1;

impl std::fmt::Debug for DiskSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiskSource")
            .field("path", &self.path())
            .field("channels", &self.channels)
            .field("frames", &self.frames)
            .field("rate", &self.rate)
            .field("window", &self.window)
            .finish_non_exhaustive()
    }
}

impl DiskSource {
    /// A source of `frames` frames of `channels` channels at `rate`, read through `opener`. Not
    /// streamed until [`register`]ed (tests drive [`DiskSource::pump`] themselves).
    pub fn new(path: PathBuf, channels: usize, frames: u64, rate: u32, opener: Opener) -> Arc<DiskSource> {
        let window = (rate as usize).saturating_mul(WINDOW_SECS as usize).max(MIN_WINDOW);
        Self::with_window(path, channels, frames, rate, window, opener)
    }

    /// [`DiskSource::new`] with rings of `window` frames (tests use short ones).
    pub fn with_window(path: PathBuf, channels: usize, frames: u64, rate: u32, window: usize, opener: Opener) -> Arc<DiskSource> {
        Self::with_windows(path, channels, frames, rate, window, CACHE_FRAMES, opener)
    }

    /// [`DiskSource::with_window`] whose readers load `cache_frames` frames of the file at a time
    /// (tests read the same clip with several sizes and compare).
    pub(crate) fn with_windows(
        path: PathBuf,
        channels: usize,
        frames: u64,
        rate: u32,
        window: usize,
        cache_frames: usize,
        opener: Opener,
    ) -> Arc<DiskSource> {
        Arc::new(DiskSource {
            target: Mutex::new(Target { path, opener }),
            channels: channels.max(1),
            frames,
            rate,
            window: window.max(1),
            cache_frames: cache_frames.max(1),
            slots: (0..SLOTS).map(|_| Slot::new()).collect(),
            requests: (0..REQUESTS).map(|_| Request::new()).collect(),
            pump: Mutex::new(stream::Pump::default()),
            sync: Mutex::new(None),
            peaks: OnceLock::new(),
            underruns: AtomicU64::new(0),
            faults: Mutex::new([None, None]),
            sync_failures: AtomicU64::new(0),
            peaks_gate: Mutex::default(),
            registered: AtomicBool::new(false),
        })
    }

    /// The native PCM file at `path`, `len` bytes long, through [`BlockFile`].
    pub fn open(path: &Path, len: u64) -> Result<Arc<DiskSource>, String> {
        let (opener, info) = block_opener(path, len)?;
        Ok(Self::new(path.to_path_buf(), usize::from(info.channels), info.frames, info.sample_rate, opener))
    }

    /// The file this source reads now.
    pub fn path(&self) -> PathBuf {
        self.target.lock().unwrap_or_else(PoisonError::into_inner).path.clone()
    }
    pub fn channels(&self) -> usize {
        self.channels
    }
    pub fn frames(&self) -> u64 {
        self.frames
    }
    pub fn rate(&self) -> u32 {
        self.rate
    }
    /// Frames a ring holds ahead of the playhead.
    pub fn window(&self) -> usize {
        self.window
    }
    /// The opener of a reader of the file this source reads now.
    pub fn opener(&self) -> Opener {
        Arc::clone(&self.target.lock().unwrap_or_else(PoisonError::into_inner).opener)
    }
    /// This source's disk underruns (see [`underruns`] for the process).
    pub fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }
    /// The waveform overview, once the background build or the sidecar has delivered it.
    pub fn peaks(&self) -> Option<&DiskPeaks> {
        self.peaks.get()
    }
    pub fn set_peaks(&self, peaks: DiskPeaks) {
        let _ = self.peaks.set(peaks);
    }

    /// The source's owner let it go (its [`crate::SourceAudio`] was dropped, or the source
    /// itself): the background peaks build stops at its next read of the file, and once this
    /// returns it writes nothing more beside the file, so a closed session's folder can be moved
    /// or deleted (#663). Waits only for a sidecar write already under way (one file of eight
    /// bytes per channel per [`PEAKS_BUCKET`] frames, synced; about 11 MB a channel for 8 h at
    /// 48 kHz), never for the build. Not for the audio thread, which never drops a source.
    pub fn stop_peaks(&self) {
        self.peaks_gate.lock().unwrap_or_else(PoisonError::into_inner).close();
    }

    /// Audio thread: the ring holding clip time `k0..k0 + n` of `map`'s clip as `map` maps it, or
    /// `None` when no ring holds all of it yet (or only under an older mapping of the clip).
    /// Allocation-free and lock-free; never touches the file.
    pub fn stream(&self, map: &StreamMap, k0: Samples, n: usize) -> Option<StreamView<'_>> {
        let k1 = k0.saturating_add(n as i64);
        let fp = map.fingerprint();
        for slot in self.slots.iter() {
            if slot.state.load(Ordering::Acquire) != LIVE || !slot.is(map) {
                continue;
            }
            slot.busy.store(true, Ordering::SeqCst);
            let ok = slot.state.load(Ordering::SeqCst) == LIVE
                && slot.clip.load(Ordering::SeqCst) == map.clip
                && slot.map.load(Ordering::SeqCst) == fp
                && {
                    let (base, read, head) =
                        (slot.base.load(Ordering::Acquire), slot.read.load(Ordering::Acquire), slot.head.load(Ordering::Acquire));
                    k0 >= base && k0 >= read && k1 <= head
                };
            match (ok, slot.ring.get()) {
                (true, Some(ring)) => return Some(StreamView { slot, ring, window: self.window, end: k1 }),
                _ => slot.busy.store(false, Ordering::Release),
            }
        }
        None
    }

    /// Audio thread: a clip block found no ring ([`DiskSource::stream`] gave `None`). Counts a
    /// disk underrun and asks the streamer for clip time `k` on.
    pub fn underrun(&self, map: &StreamMap, k: Samples) {
        self.underruns.fetch_add(1, Ordering::Relaxed);
        UNDERRUNS.fetch_add(1, Ordering::Relaxed);
        self.cue(map, k);
    }

    /// Ask the streamer to have clip time `k` of `map`'s clip ready, unless a ring holds or is
    /// filling toward it, or the same request is waiting. Lock-free; a full request table drops
    /// it (the next block asks again).
    pub fn cue(&self, map: &StreamMap, k: Samples) {
        let k = k.clamp(0, map.length.max(0));
        if self.slots.iter().any(|s| s.covers(map, k, self.window)) || self.requests.iter().any(|r| r.is(map, k)) {
            return;
        }
        let _ = self.requests.iter().any(|r| r.post(map, k));
    }

    /// Whether a ring holds clip time `k..k + frames` of `clip`, clipped to the clip's `length` and
    /// to what the ring can hold ahead of its reader.
    pub fn ready(&self, map: &StreamMap, k: Samples, frames: usize) -> bool {
        self.slots.iter().any(|s| {
            let held = s.read.load(Ordering::Acquire).saturating_add(self.window as i64);
            s.covers(map, k, self.window) && s.head.load(Ordering::Acquire) >= k.saturating_add(frames as i64).min(map.length).min(held)
        })
    }

    /// Control side: have `map`'s clip ready from clip time `k`, a ring's worth (the transport
    /// waits for this before it plays, as it waits for a plan). Reads on the calling thread, and
    /// tries a file that failed before again.
    pub fn prime(&self, map: &StreamMap, k: Samples) -> bool {
        self.retry();
        self.cue(map, k);
        self.pump();
        self.ready(map, k.clamp(0, map.length.max(0)), self.window)
    }

    /// Off the audio thread: `f` with this file's frames read synchronously (bounce, export,
    /// consolidate). `get(ch, frame)` is `None` past the file, and everywhere when the file fails
    /// to open or read: the failure is recorded ([`DiskSource::fault`],
    /// [`DiskSource::sync_failures`]). A failed open is tried again on the next call; a reader that
    /// failed a read reads nothing more until [`DiskSource::check`] opens a new one.
    pub fn with_sync<R>(&self, f: impl FnOnce(&mut dyn FnMut(usize, usize) -> Option<f32>) -> R) -> R {
        self.with_sync_cache(|cache| match cache {
            Some(cache) => f(&mut |ch, x| cache.get(ch, x)),
            None => f(&mut |_, _| None),
        })
    }

    /// [`DiskSource::with_sync`] as a [`ClipSource`], for [`ClipReader::read`]: what an offline
    /// render of a clip reads, the same samples the streamer puts in a ring.
    pub fn with_sync_source<R>(&self, f: impl FnOnce(&mut SyncSource<'_>) -> R) -> R {
        let channels = self.channels;
        self.with_sync_cache(|cache| f(&mut SyncSource { cache, channels }))
    }

    /// `f` with the synchronous reader (`None` when the file cannot be opened), recording a read
    /// error it met.
    fn with_sync_cache<R>(&self, f: impl FnOnce(Option<&mut Cache>) -> R) -> R {
        let mut guard = self.sync.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.is_none() {
            let _ = self.open_sync(&mut guard);
        }
        let out = f(guard.as_mut());
        if let Some(why) = guard.as_mut().and_then(Cache::take_error) {
            self.record(SYNC, why);
        }
        out
    }

    /// Off the audio thread, before an offline render: open the synchronous reader anew (a reader
    /// that failed reads nothing more), so a file that is back renders again. `Err` with why the
    /// file cannot be opened, also recorded as the source's fault.
    pub fn check(&self) -> Result<(), String> {
        let mut guard = self.sync.lock().unwrap_or_else(PoisonError::into_inner);
        self.open_sync(&mut guard)
    }

    /// Open the synchronous reader into `slot` (replacing what it held), recording the outcome.
    fn open_sync(&self, slot: &mut Option<Cache>) -> Result<(), String> {
        match (self.opener())() {
            Ok(file) => {
                *slot = Some(Cache::new(file, self.frames, self.channels, self.cache_frames));
                self.clear(SYNC);
                Ok(())
            }
            Err(e) => {
                *slot = None;
                Err(self.record(SYNC, format!("could not be opened: {e}")))
            }
        }
    }

    /// Why this source's file could not be opened or read the last time a reader tried, or
    /// `None` when every reader's last open succeeded (issue #523). The path is not repeated.
    pub fn fault(&self) -> Option<String> {
        let faults = self.faults.lock().unwrap_or_else(PoisonError::into_inner);
        faults.iter().flatten().next().cloned()
    }

    /// Failed opens and reads of the synchronous reader since the source was made: an offline
    /// render that sees this move met a part of the file it could not read.
    pub fn sync_failures(&self) -> u64 {
        self.sync_failures.load(Ordering::Acquire)
    }

    /// Record `why` (the path not repeated) as `reader`'s fault and return it; logged when it is
    /// new for the reader, so a file still missing on every block logs once.
    fn record(&self, reader: usize, why: String) -> String {
        let path = self.path();
        let why = why.replacen(&format!("{}: ", path.display()), "", 1);
        if reader == SYNC {
            self.sync_failures.fetch_add(1, Ordering::AcqRel);
        }
        let mut faults = self.faults.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(f) = faults.get_mut(reader)
            && f.as_deref() != Some(why.as_str())
        {
            log::warn!("{}: the streamed source {why}; it plays as silence", path.display());
            *f = Some(why.clone());
        }
        why
    }

    /// `reader` opened the file: its fault is cleared.
    fn clear(&self, reader: usize) {
        let mut faults = self.faults.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(f) = faults.get_mut(reader) {
            *f = None;
        }
    }
}

/// The opener of [`BlockFile`] readers of the native PCM file at `path` (`len` bytes long), and
/// what its header says.
fn block_opener(path: &Path, len: u64) -> Result<(Opener, AudioInfo), String> {
    let (_, info) = BlockFile::open(path, len)?;
    let owned = path.to_path_buf();
    let opener: Opener = Arc::new(move || BlockFile::open(&owned, len).map(|(f, _)| Box::new(f) as Box<dyn DiskFile>));
    Ok((opener, info))
}

/// A ring's view of clip time `..end` for one audio-thread read; dropping it marks the clip read
/// up to `end` and releases the slot.
pub struct StreamView<'a> {
    slot: &'a Slot,
    ring: &'a [AtomicU32],
    window: usize,
    end: Samples,
}

impl StreamView<'_> {
    /// Source channel `ch`'s mapped sample at clip time `k` (within the range asked for).
    #[inline]
    pub fn get(&self, ch: usize, k: Samples) -> f32 {
        let i = ch * self.window + (k.max(0) as usize) % self.window;
        self.ring.get(i).map_or(0.0, |x| f32::from_bits(x.load(Ordering::Relaxed)))
    }
}

impl Drop for StreamView<'_> {
    fn drop(&mut self) {
        self.slot.read.store(self.end, Ordering::Release);
        self.slot.reads.fetch_add(1, Ordering::Relaxed);
        self.slot.busy.store(false, Ordering::Release);
    }
}

/// Control side, before the transport plays or locates to `pos`: prime every disk-backed clip
/// the playhead reaches within a ring's length of `pos`, and of the cycle's start when Cycle is
/// on. Returns how many clips are not ready (0 when all are, or there are none).
pub fn prime_session(s: &Session, pos: Samples) -> usize {
    if !s.pool.has_disk() {
        return 0;
    }
    let mut late = 0;
    let cycle = s.edit.cycle_range();
    let starts = [Some(pos), (s.edit.loop_playback && !cycle.is_empty()).then_some(cycle.start)];
    for t in s.tracks.iter().filter(|t| !t.inactive) {
        for clip in t.clips().iter().filter(|c| !c.muted) {
            let Some(d) = clip.source().and_then(|id| s.pool.get(id)).and_then(|a| a.disk.as_deref()) else { continue };
            let Some(map) = StreamMap::of(clip) else { continue };
            for at in starts.into_iter().flatten() {
                let ahead = Range::new(at, at.saturating_add(d.window() as i64));
                if clip.range().overlaps(&ahead) && !d.prime(&map, at.saturating_sub(clip.start).max(0)) {
                    late += 1;
                }
            }
        }
    }
    late
}

/// Control side, while transit follows an external clock and is stopped (clock follow slice 3): a
/// master Start or Continue landing at `pos` enters each disk-backed clip under it at the content
/// it would have played since its start at the followed tempo (ADR 0043 item 4.3), so prime it
/// there: at `bpm` (the tracked tempo), less `margin` samples for a tempo that moves before the
/// start and for the Continue's snap to the master's beat; a ring holds [`WINDOW_SECS`] from
/// there, so an entry up to that much later is still ready. Clips starting within a ring's length
/// after `pos` are primed from their top, as [`prime_session`] does. Returns how many clips are not
/// ready (0 when all are, or there are none).
pub fn prime_followed(s: &Session, pos: Samples, bpm: f64, margin: Samples) -> usize {
    if !s.pool.has_disk() || !(bpm.is_finite() && bpm > 0.0) {
        return 0;
    }
    let sr = s.sample_rate;
    // Session samples of content per session tick at the followed tempo.
    let per_tick = sr.as_f64() * 60.0 / (bpm * transit_time::TICKS_PER_QUARTER as f64);
    let ticks = |x: Samples| s.tempo.samples_to_ticks_f(x, sr);
    let mut late = 0;
    for t in s.tracks.iter().filter(|t| !t.inactive) {
        for clip in t.clips().iter().filter(|c| !c.muted) {
            let Some(d) = clip.source().and_then(|id| s.pool.get(id)).and_then(|a| a.disk.as_deref()) else { continue };
            let Some(map) = StreamMap::of(clip) else { continue };
            let ahead = Range::new(pos, pos.saturating_add(d.window() as i64));
            if !clip.range().overlaps(&ahead) {
                continue;
            }
            let entry = if clip.start < pos { ((ticks(pos) - ticks(clip.start)) * per_tick).floor() as Samples } else { 0 };
            if !d.prime(&map, entry.saturating_sub(margin).max(0)) {
                late += 1;
            }
        }
    }
    late
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod read_tests;
