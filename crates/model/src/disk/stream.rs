//! The streamer: reads disk-backed sources' files into their rings ahead of the playhead (ADR 0035).
//!
//! [`DiskSource::pump`] is one pass over one source: it takes the audio thread's requests, cues a
//! ring for each, and tops every live ring up to a window ahead of where its reader is. It runs on
//! the streaming thread [`register`] starts, on a control thread priming the transport
//! ([`DiskSource::prime`]), and in tests, which call it between blocks (block-driven, no clock).

use super::{CUEING, Cache, DiskSource, FREE, LIVE, STREAMER, StreamMap};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Duration;

/// How long the streaming thread sleeps between passes. A ring holds [`super::WINDOW_SECS`]
/// seconds, so a pass this often keeps it far ahead of any device period.
pub const PUMP_INTERVAL: Duration = Duration::from_millis(5);

/// Frames a pass writes into one ring before it publishes them.
const CHUNK: usize = 1 << 14;

/// What only the streamer knows about each slot.
#[derive(Default)]
pub(crate) struct Pump {
    /// The clip map of each slot's stream (by slot index).
    maps: Vec<Option<StreamMap>>,
    /// The slot's read count when last seen, and the pass it last changed in.
    seen: Vec<(u64, u64)>,
    pass: u64,
    /// One reader of the file per slot (by slot index), so rings at distant positions of one file
    /// each keep their own window and do not reload it on every pass (issue #957).
    caches: Vec<Option<Cache>>,
    /// A reader the first pass opened before any slot needed one, so a file that cannot be opened
    /// is recorded at once; the first slot that needs a reader takes it.
    spare: Option<Cache>,
    /// One frame of every channel, for [`fill`] (sized once, on the first pass).
    frame: Vec<f32>,
    /// The file could not be opened, or a read failed: the fault is recorded on the source, which
    /// plays silence until the next [`DiskSource::prime`] tries the file again (issue #523).
    broken: bool,
}

impl DiskSource {
    /// One streamer pass over this source (see the module documentation). Returns the frames it
    /// wrote. Never runs on the audio thread: it locks, reads the file and may allocate a ring.
    pub fn pump(&self) -> usize {
        let mut guard = self.pump.lock().unwrap_or_else(PoisonError::into_inner);
        let p = &mut *guard;
        p.pass += 1;
        p.maps.resize(self.slots.len(), None);
        p.caches.resize_with(self.slots.len(), || None);
        p.frame.resize(self.channels, 0.0);
        p.seen.resize(self.slots.len(), (0, 0));
        for (i, slot) in self.slots.iter().enumerate() {
            let reads = slot.reads.load(Ordering::Relaxed);
            if reads != p.seen[i].0 {
                p.seen[i] = (reads, p.pass);
            }
        }
        for r in self.requests.iter() {
            if let Some((map, k)) = r.take() {
                self.cue_slot(p, &map, k);
            }
        }
        // As before the per-slot readers, a pass with no reader open opens the file, so a file that
        // cannot be opened is recorded at once; the slots that need a reader take this one first.
        if !p.broken && p.spare.is_none() && p.caches.iter().all(Option::is_none) {
            let spare = self.open_reader(p);
            p.spare = spare;
        }
        let mut written = 0;
        for (i, slot) in self.slots.iter().enumerate() {
            let (Some(map), Some(ring)) = (p.maps[i], slot.ring.get()) else { continue };
            if slot.state.load(Ordering::Acquire) != LIVE {
                continue;
            }
            let target = slot.read.load(Ordering::Acquire).saturating_add(self.window as i64).min(map.length);
            let mut head = slot.head.load(Ordering::Relaxed);
            if head >= target {
                continue;
            }
            if p.caches[i].is_none() {
                if p.broken {
                    continue;
                }
                let reader = match p.spare.take() {
                    Some(reader) => Some(reader),
                    None => self.open_reader(p),
                };
                let Some(reader) = reader else { continue };
                p.caches[i] = Some(reader);
            }
            let Some(cache) = p.caches[i].as_mut() else { continue };
            while head < target {
                let n = usize::try_from(target - head).unwrap_or(0).min(CHUNK);
                fill(ring, self.window, &mut p.frame, &map, head, n, cache);
                head += n as i64;
                slot.head.store(head, Ordering::Release);
                written += n;
            }
            if let Some(why) = cache.take_error() {
                self.record(STREAMER, why);
                p.broken = true;
            }
        }
        written
    }

    /// Control side, before the transport plays: a file that failed to open or read is tried
    /// again by the next pass, so a drive plugged back in plays without reopening the session.
    pub(crate) fn retry(&self) {
        let mut p = self.pump.lock().unwrap_or_else(PoisonError::into_inner);
        if p.broken {
            self.drop_reader(&mut p);
        }
    }

    /// Drop the streamer's reader, so the next pass opens the file anew. After a failure the rings
    /// filled since hold silence in place of the file: they are freed too.
    pub(super) fn drop_reader(&self, p: &mut Pump) {
        p.caches.iter_mut().for_each(|c| *c = None);
        p.spare = None;
        if std::mem::take(&mut p.broken) {
            self.free_rings(p);
        }
    }

    /// Open a new reader of the file. A failed open is recorded on the source and marks the
    /// source broken; `None` then.
    fn open_reader(&self, p: &mut Pump) -> Option<Cache> {
        match (self.opener())() {
            Ok(file) => {
                self.clear(STREAMER);
                Some(Cache::new(file, self.frames, self.channels, self.cache_frames))
            }
            Err(e) => {
                self.record(STREAMER, format!("could not be opened: {e}"));
                p.broken = true;
                None
            }
        }
    }

    /// Free every ring (not one the reader is in, as in `cue_slot`) so it is cued and read again.
    fn free_rings(&self, p: &mut Pump) {
        for (i, slot) in self.slots.iter().enumerate() {
            let was = slot.state.load(Ordering::Acquire);
            if was == FREE {
                continue;
            }
            slot.state.store(CUEING, Ordering::SeqCst);
            if slot.busy.load(Ordering::SeqCst) {
                slot.state.store(was, Ordering::SeqCst);
                continue;
            }
            if let Some(m) = p.maps.get_mut(i) {
                *m = None;
            }
            slot.state.store(FREE, Ordering::Release);
        }
    }

    /// Give `map`'s clip a stream from clip time `k`: nothing when a ring already holds or is
    /// filling toward it; else a free slot, else the one idle longest (never one the reader is in).
    fn cue_slot(&self, p: &mut Pump, map: &StreamMap, k: i64) {
        if self.slots.iter().any(|s| s.covers(map, k, self.window)) {
            return;
        }
        let mut order: Vec<usize> = (0..self.slots.len()).collect();
        // Free slots first, then the longest idle; a slot read in this pass is never taken.
        order.sort_by_key(|&i| (self.slots[i].state.load(Ordering::Acquire) != FREE, p.seen[i].1));
        for i in order {
            let slot = &self.slots[i];
            let was = slot.state.load(Ordering::Acquire);
            if was != FREE && p.seen[i].1 >= p.pass {
                continue;
            }
            slot.state.store(CUEING, Ordering::SeqCst);
            if slot.busy.load(Ordering::SeqCst) {
                slot.state.store(was, Ordering::SeqCst);
                continue;
            }
            let window = self.window;
            let channels = self.channels;
            slot.ring.get_or_init(|| (0..window.saturating_mul(channels)).map(|_| AtomicU32::new(0)).collect());
            slot.clip.store(map.clip, Ordering::Relaxed);
            slot.map.store(map.fingerprint(), Ordering::Relaxed);
            slot.base.store(k, Ordering::Relaxed);
            slot.head.store(k, Ordering::Relaxed);
            slot.read.store(k, Ordering::Relaxed);
            p.maps[i] = Some(*map);
            p.seen[i] = (slot.reads.load(Ordering::Relaxed), p.pass);
            slot.state.store(LIVE, Ordering::Release);
            return;
        }
    }
}

/// Write clip times `from..from + n` of `map` into `ring`, every channel, through
/// [`ClipReader::read`]: a stretched clip's reader output, its taps made resident in `cache` first
/// (ADR 0056 decision 8.6), so the ring holds what an in-memory read of the clip gives, bit for bit.
fn fill(ring: &[AtomicU32], window: usize, frame: &mut [f32], map: &StreamMap, from: i64, n: usize, cache: &mut Cache) {
    let reader = map.reader();
    for k in from..from + n as i64 {
        let at = (k.max(0) as usize) % window;
        reader.read(k, cache, 0, frame);
        for (ch, v) in frame.iter().enumerate() {
            if let Some(cell) = ring.get(ch * window + at) {
                cell.store(v.to_bits(), Ordering::Relaxed);
            }
        }
    }
}

/// The sources the streaming thread serves.
static REGISTRY: Mutex<Vec<Weak<DiskSource>>> = Mutex::new(Vec::new());
static THREAD: OnceLock<()> = OnceLock::new();
/// The name of the thread that builds one source's waveform peaks.
pub(crate) const PEAKS_THREAD: &str = "transit-disk-peaks";

/// Serve `source` from the streaming thread (started on first use) and build its waveform peaks
/// in the background, from its sidecar when that is current ([`super::load_or_build_peaks`]),
/// until the source's owner lets it go ([`DiskSource::stop_peaks`]).
pub fn register(source: &Arc<DiskSource>) {
    REGISTRY.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::downgrade(source));
    source.registered.store(true, Ordering::Release);
    THREAD.get_or_init(|| {
        let spawned = std::thread::Builder::new().name("transit-disk-stream".into()).spawn(|| {
            loop {
                let live: Vec<Arc<DiskSource>> = {
                    let mut r = REGISTRY.lock().unwrap_or_else(PoisonError::into_inner);
                    r.retain(|w| w.strong_count() > 0);
                    r.iter().filter_map(Weak::upgrade).collect()
                };
                for s in &live {
                    s.pump();
                }
                drop(live);
                std::thread::sleep(PUMP_INTERVAL);
            }
        });
        if let Err(e) = spawned {
            log::error!("the disk streaming thread could not start: {e}; disk-backed sources play as silence");
        }
    });
    if source.peaks().is_none() {
        spawn_peaks(source);
    }
}

/// Build `source`'s waveform peaks on a thread of their own, from the file it reads now.
pub(super) fn spawn_peaks(source: &Arc<DiskSource>) {
    let weak = Arc::downgrade(source);
    let (path, opener, channels, frames) = (source.path(), source.opener(), source.channels, source.frames);
    // The build holds the gate, never the source: the streaming thread may hold the source a pass
    // longer than its owner, and the owner's going closes the gate (#663).
    let gate = Arc::clone(&source.peaks_gate.lock().unwrap_or_else(PoisonError::into_inner));
    let spawned = std::thread::Builder::new().name(PEAKS_THREAD.into()).spawn(move || {
        // Held while the build may have the file open, so a retarget knows when it let go (#629).
        let reading = gate.reading();
        let built = super::peaks::load_or_build_peaks_until(&path, &opener, channels, frames, &gate);
        drop(reading);
        match built {
            Ok(Some((peaks, _))) => {
                if let Some(s) = weak.upgrade() {
                    s.set_peaks(peaks);
                }
            }
            Ok(None) => {}
            Err(_) if gate.is_closed() => {}
            Err(e) => log::warn!("{}: waveform peaks could not be built: {e}", path.display()),
        }
    });
    if let Err(e) = spawned {
        log::warn!("the waveform peaks thread could not start: {e}");
    }
}
