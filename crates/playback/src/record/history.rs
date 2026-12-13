//! One shared input history per open input device (ADR 0073 rule 3.13, step S5, its
//! infrastructure half).
//!
//! The capture callback writes every block of an open input into a preallocated ring of the last
//! [`HISTORY_SECONDS`] of every channel, whether or not anything is armed, with one bounded copy and
//! no allocation or lock. The history belongs to the input, not to a take: arming, a take's start
//! gate and finishing a take neither create, clear nor end it, so it runs on across passes and
//! punches. It is bound to the input's open: a reopen (and with it a change of rate or channel
//! count) builds a new history with a new [`InputHistory::generation`], and a read that names an
//! older generation is refused, so no frame of one open is ever read as another's.
//!
//! **Nothing reads it for placement yet.** A take writer still starts at the latch from the capture
//! FIFO as before; the press lead that reads from here is the second half of step S5.
//!
//! **Reads are safe against the callback overwriting** (a seqlock over atomics, no `unsafe`): the
//! writer stores the exclusive end of the block it is about to write (`claim`), then a release
//! fence, then the samples, then publishes the block as committed (`committed`, release). A reader
//! loads `committed` (acquire), copies the frames it wants, then an acquire fence, and reloads
//! `claim` and the run's `origin`. Any slot it copied that the writer had already overwritten was
//! written after that writer's release fence, so the reader's fence makes the newer `claim` visible:
//! a frame `f` is overwritten exactly when `f < claim - capacity`, and only frames at or after that
//! bound (and the run's origin as the reader finds it after its fence) are returned. A frame is
//! therefore returned whole and as written, or not at all; a reader learns from [`Span::from`] how
//! much of what it asked for was no longer retained. A read that began before a new run's first
//! block may still return frames of the run before it: they are the frames their indices name.
//!
//! **Size.** Four seconds of every channel, but never more samples than [`MAX_SAMPLES`] (the
//! capture FIFO's own limit): a very wide or fast input keeps less than four seconds. The storage is
//! reserved fallibly: when the allocation is refused, the input opens with no history (said in the
//! log) and records as it always has. (Where the system overcommits memory, a reservation can succeed
//! and the pages fail later, when they are first written at open: then it is the system's out-of-memory
//! handling, not this refusal; the cap keeps the size at most 128 MiB.)
//!
//! **The committed-frame read** ([`InputHistory::committed`]) names the first frame not yet
//! committed (the exclusive end) of the current run, with that run's first frame, as one consistent
//! pair; it is published after the block's samples, so every frame of the pair's range is readable
//! (until overwritten). It generalizes `start::Shared::input_next`, which only paired
//! inputs publish, which names the next frame and which is published before the samples are copied;
//! that one is left as it is, since the latch's fallback reads it (step S5's second half moves the
//! press fallback onto this read).

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering, fence};

/// Seconds of input the history keeps (rule 3.13: the recorder's `RING_SECONDS`).
pub const HISTORY_SECONDS: usize = 4;

/// No frame written yet (`origin`).
const NONE: u64 = u64::MAX;

/// The most samples a history holds, all channels together: the capture FIFO's limit.
pub const MAX_SAMPLES: usize = 1 << 25;

/// The frames the history of an input at `rate` with `channels` channels holds: four seconds, or
/// fewer when that would pass [`MAX_SAMPLES`] (2.73 s at 64 channels and 192 kHz).
pub fn frames_for(rate: u32, channels: usize) -> usize {
    if channels == 0 {
        return 0;
    }
    (rate as usize).saturating_mul(HISTORY_SECONDS).min(MAX_SAMPLES / channels)
}

/// Every history gets the next number: no two opens in a process share a generation.
static GENERATIONS: AtomicU64 = AtomicU64::new(1);

/// The last [`HISTORY_SECONDS`] of an open input, every channel, interleaved.
pub struct InputHistory {
    generation: u64,
    rate: u32,
    channels: usize,
    /// Frames the ring holds.
    capacity: u64,
    slots: Box<[AtomicU32]>,
    /// The exclusive end of the block being written, stored before its samples.
    claim: AtomicU64,
    /// The first frame of the current unbroken run; frames before it are not history.
    origin: AtomicU64,
    /// The exclusive end of the frames written, published after their samples.
    committed: AtomicU64,
    /// Set by a reset request or a stall: no block after it is history.
    cut: AtomicBool,
    /// Samples copied so far (the bound on the callback's added work).
    copied: AtomicU64,
}

/// The committed-frame read, one consistent pair: the current run of `generation` starts at frame
/// `from` and its frames are committed up to `end`, exclusive, with `from < end`: so `end - 1` is a
/// committed frame of this run and of this open.
///
/// `from` is where the run began, not where what is retained begins: in a run longer than the
/// ring its first frames were overwritten long ago. The first frame still retained is the
/// [`Span::from`] of a [`InputHistory::read`], never `from`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Committed {
    pub generation: u64,
    pub from: u64,
    pub end: u64,
}

/// The frames a read returned, `from` inclusive and `to` exclusive. `from` later than the frame
/// asked for means the frames between were no longer retained (overwritten, or before the run).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub from: u64,
    pub to: u64,
}

/// A read that named another open's history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stale {
    pub asked: u64,
    pub current: u64,
}

impl InputHistory {
    /// The history of an input that runs at `rate` with `channels` channels ([`frames_for`]),
    /// allocated here, on the thread that opens the input, never on the audio thread. When the
    /// allocation of its storage is refused, a history that holds nothing, said in the log: the input
    /// still opens.
    pub fn new(rate: u32, channels: usize) -> InputHistory {
        InputHistory::with_frames(rate, channels, frames_for(rate, channels))
    }

    /// A history of `frames` frames (tests use short ones to overwrite often), or one that holds
    /// nothing when their allocation is refused (said in the log).
    pub fn with_frames(rate: u32, channels: usize, frames: usize) -> InputHistory {
        InputHistory::try_with_frames(rate, channels, frames).unwrap_or_else(|why| {
            log::warn!("input history: none for this input ({why}); takes start at the latch as before");
            InputHistory::build(rate, channels, 0, Box::default())
        })
    }

    /// A history of `frames` frames, `Err` when the allocation of its storage is refused (no abort).
    pub fn try_with_frames(rate: u32, channels: usize, frames: usize) -> Result<InputHistory, String> {
        let frames = if channels == 0 { 0 } else { frames };
        let samples = frames.checked_mul(channels).ok_or("its size overflows")?;
        let mut slots = Vec::new();
        slots.try_reserve_exact(samples).map_err(|e| format!("{samples} samples could not be allocated: {e}"))?;
        slots.extend((0..samples).map(|_| AtomicU32::new(0)));
        Ok(InputHistory::build(rate, channels, frames, slots.into_boxed_slice()))
    }

    fn build(rate: u32, channels: usize, frames: usize, slots: Box<[AtomicU32]>) -> InputHistory {
        InputHistory {
            generation: GENERATIONS.fetch_add(1, Ordering::Relaxed),
            rate,
            channels,
            capacity: frames as u64,
            slots,
            claim: AtomicU64::new(0),
            origin: AtomicU64::new(NONE),
            committed: AtomicU64::new(0),
            cut: AtomicBool::new(false),
            copied: AtomicU64::new(0),
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Frames it holds.
    pub fn capacity(&self) -> u64 {
        self.capacity
    }

    /// Bytes of sample storage it holds.
    pub fn storage_bytes(&self) -> usize {
        std::mem::size_of_val(&*self.slots)
    }

    /// Samples the callback has copied in, all told.
    pub fn copied_samples(&self) -> u64 {
        self.copied.load(Ordering::Relaxed)
    }

    /// Audio thread: keep `data` (interleaved, [`Self::channels`] wide, whole frames) as input
    /// frames from `first` on. One copy of at most the ring's frames, no allocation, no lock. A
    /// block that does not follow the last one starts a new run; frames before the newest one
    /// already held are skipped (input frames only move forward). Returns the samples copied.
    pub fn write(&self, first: u64, data: &[f32]) -> usize {
        let Some((start, end)) = self.begin(first, data.len()) else { return 0 };
        let copied = self.copy(first, data, start, end);
        self.commit(end, copied);
        copied
    }

    /// Claim the block's frames: which of them to copy (`start..end`), the run's origin and the
    /// claim stored, then the release fence that orders them before any sample of the block.
    fn begin(&self, first: u64, samples: usize) -> Option<(u64, u64)> {
        let ch = self.channels;
        if ch == 0 || self.capacity == 0 || self.cut.load(Ordering::Acquire) {
            return None;
        }
        let end = first.checked_add((samples / ch) as u64)?;
        let held = self.committed.load(Ordering::Relaxed);
        let running = self.origin.load(Ordering::Relaxed) != NONE;
        if running && end <= held {
            return None;
        }
        // Frames at or past `held` only, and no more than the ring holds.
        let start = if running { first.max(held) } else { first }.max(end.saturating_sub(self.capacity));
        if !running || first > held {
            self.origin.store(start, Ordering::Relaxed);
        }
        self.claim.store(end, Ordering::Relaxed);
        fence(Ordering::Release);
        Some((start, end))
    }

    /// Copy frames `start..end` of `data` (whose first frame is `first`) into their slots: at most
    /// two runs of slots, before and after the ring's wrap.
    fn copy(&self, first: u64, data: &[f32], start: u64, end: u64) -> usize {
        let ch = self.channels;
        let at = ((start % self.capacity) as usize) * ch;
        let from = ((start - first) as usize) * ch;
        let samples = data.get(from..).unwrap_or(&[]);
        let samples = samples.get(..((end - start) as usize) * ch).unwrap_or(samples);
        let (tail, head) = self.slots.split_at(at.min(self.slots.len()));
        let mut copied = 0;
        for (slot, x) in head.iter().chain(tail).zip(samples) {
            slot.store(x.to_bits(), Ordering::Relaxed);
            copied += 1;
        }
        copied
    }

    /// Publish the block: every frame before `end` is committed, after its samples.
    fn commit(&self, end: u64, copied: usize) {
        self.copied.fetch_add(copied as u64, Ordering::Relaxed);
        self.committed.store(end, Ordering::Release);
    }

    /// Error callback: a reset request or a stall ends the history at once, as it ends the take
    /// (the driver may call back at another rate until the input is reopened, with a new history).
    pub fn cut(&self) {
        self.cut.store(true, Ordering::Release);
    }

    /// The committed-frame read: the current run's first frame and its committed end, as one pair.
    /// None when no frame of the current run is committed: before the first block, after a block of
    /// no frames, while a new run's first block is still being written (the end would be the run
    /// before's), and after a cut (the input is being reopened; its frames are no longer current).
    ///
    /// One read protocol: `committed` first (acquire), then `cut` and `origin`. A new run's origin is
    /// always past every committed end, so an origin newer than the end shows as `end <= from`.
    pub fn committed(&self) -> Option<Committed> {
        let end = self.committed.load(Ordering::Acquire);
        if self.cut.load(Ordering::Acquire) {
            return None;
        }
        let from = self.origin.load(Ordering::Acquire);
        (from != NONE && from < end).then_some(Committed { generation: self.generation, from, end })
    }

    /// Copy the retained frames from `from` up to the committed end into `out` (cleared first;
    /// any thread but the audio thread). Returns the frames copied; `Err` when `generation` is
    /// not this history's.
    ///
    /// These are the input's real samples, as delivered: non-finite values included, and including
    /// frames the capture FIFO refused when it was full (the take holds silence there). A take that
    /// splices history and live capture must take each frame from one source, and pass history
    /// frames through the take's `finite` filter and loss counting as live ones are.
    pub fn read(&self, generation: u64, from: u64, out: &mut Vec<f32>) -> Result<Span, Stale> {
        if generation != self.generation {
            return Err(Stale { asked: generation, current: self.generation });
        }
        out.clear();
        let end = self.committed.load(Ordering::Acquire);
        let lo = from.max(end.saturating_sub(self.capacity));
        if lo >= end || self.channels == 0 {
            return Ok(Span { from: end.max(from), to: end.max(from) });
        }
        let ch = self.channels;
        let at = ((lo % self.capacity) as usize) * ch;
        let (tail, head) = self.slots.split_at(at.min(self.slots.len()));
        out.extend(head.iter().chain(tail).take(((end - lo) as usize) * ch).map(|s| f32::from_bits(s.load(Ordering::Relaxed))));
        // The one ordering mutation a weak-memory test run may build (`--cfg
        // transit_history_mutation="reader_fence"`, never in a product build): without this fence the
        // claim may be read before the slots, so an overwritten frame can be returned. The stress tests
        // must FAIL under it on an arm64 runner; on x86 they pass either way (loads stay in order).
        #[cfg(not(transit_history_mutation = "reader_fence"))]
        fence(Ordering::Acquire);
        let claim = self.claim.load(Ordering::Relaxed);
        let origin = self.origin.load(Ordering::Relaxed);
        let valid = lo.max(claim.saturating_sub(self.capacity)).max(origin);
        if valid >= end {
            out.clear();
            return Ok(Span { from: end, to: end });
        }
        out.drain(..((valid - lo) as usize) * ch);
        Ok(Span { from: valid, to: end })
    }
}

/// The exact handoff from history to live input: frames are taken in order from `next`, each
/// exactly once, whichever source (a history read, then the live blocks) delivers them, and a
/// block that overlaps what was taken gives only its new frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handoff {
    next: u64,
    channels: usize,
}

/// Frames that no source delivered: `from` inclusive, `to` exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gap {
    pub from: u64,
    pub to: u64,
}

impl Handoff {
    pub fn new(from: u64, channels: usize) -> Handoff {
        Handoff { next: from, channels: channels.max(1) }
    }

    /// The first frame not taken yet.
    pub fn next(&self) -> u64 {
        self.next
    }

    /// Of `data` (interleaved, whole frames, input frames from `first`), the frames not taken yet,
    /// in order; `Err` (nothing taken) when it starts after the next frame.
    pub fn take<'a>(&mut self, first: u64, data: &'a [f32]) -> Result<&'a [f32], Gap> {
        if first > self.next {
            return Err(Gap { from: self.next, to: first });
        }
        let frames = (data.len() / self.channels) as u64;
        let end = first.saturating_add(frames);
        if end <= self.next {
            return Ok(&[]);
        }
        let skip = ((self.next - first) as usize) * self.channels;
        self.next = end;
        Ok(data.get(skip..(frames as usize) * self.channels).unwrap_or(&[]))
    }
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
