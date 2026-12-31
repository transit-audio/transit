//! Per-insert scope taps: a preallocated ring of the peak of each frame an insert (or an
//! instrument) produced, and the gain reduction it reported, for the panel of a built-in plug-in.
//!
//! The plan compiler makes one [`ScopeTap`] with each fresh insert or instrument instance (it moves
//! with the instance across plans) and registers it in the [`ScopeHub`] under the track and the
//! insert's uid. The render writes to a tap only while its `enabled` flag is set, which the UI flips
//! without a recompile; nothing here allocates or locks on the audio thread. The UI reads through the
//! hub, which holds weak references, so a retired instance's tap goes away with it.
//!
//! The ring is written with relaxed stores and published with a release store of the write index.
//! A reader may see a block half written; it is a display, so that is accepted.

use crate::sample_tap::SampleTap;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use transit_dsp::{BandMeters, LiveMod, MOD_SLOTS, PAD_SLOTS, VOICE_SLOTS, VoiceShape};
use transit_model::TrackId;

/// The hub key of an instrument (an instrument's instance has no insert uid).
pub const INSTRUMENT_UID: u64 = u64::MAX;

/// Frames the ring holds (a power of two).
pub const SCOPE_FRAMES: usize = 2048;
const MASK: usize = SCOPE_FRAMES - 1;

/// The ring of one insert, its enable flag and its gain reduction.
pub struct ScopeTap {
    enabled: AtomicBool,
    /// Peak of the channels per frame, as `f32` bits.
    buf: Box<[AtomicU32]>,
    /// Frames written in all (wrapping).
    write: AtomicUsize,
    /// The plug-in's gain reduction in dB as of the last block, as `f32` bits.
    gr: AtomicU32,
    /// The level the plug-in's detector measured in dB as of the last block
    /// (`Plugin::detector_level_db`), as `f32` bits; [`NO_LEVEL`] for none since the tap was
    /// switched on.
    detector: AtomicU32,
    /// An instrument's voices as of the last block (`Plugin::voice_activity`).
    voices: AtomicU32,
    /// The newest voice's key as of the last block (`Plugin::newest_voice`), [`NO_VOICE`] for none.
    newest_note: AtomicU32,
    /// Its Harmonics, Timbre and Morph, as `f32` bits.
    newest_shape: [AtomicU32; 3],
    /// A pad instrument's pads as of the last block (`Plugin::pad_activity`, a
    /// [`transit_dsp::PadWord`] each).
    pads: Box<[AtomicU32]>,
    /// A sample instrument's sounding voices as of the last block (`Plugin::voice_positions`, a
    /// [`transit_dsp::VoicePos`] each, 0 for an empty slot), and how many the render last wrote.
    positions: Box<[AtomicU64]>,
    positions_len: AtomicUsize,
    /// An instrument's live modulation (`Plugin::live_modulation`, #653): the destinations its
    /// matrix routes to (0: no voice sounds or no row is active), published after the sums.
    live_dests: AtomicU32,
    /// The newest voice's sum per destination, and the lowest and highest since the panel last
    /// read them ([`ScopeTap::take_live`]), as `f32` bits.
    live_now: [AtomicU32; MOD_SLOTS],
    live_lo: [AtomicU32; MOD_SLOTS],
    live_hi: [AtomicU32; MOD_SLOTS],
    /// Reads the panel has taken (it alone writes this), and the count the render's span started
    /// at (the render alone writes that): when they differ the render starts a new span, so the
    /// span is what the voice swept since the panel's last frame.
    live_reads: AtomicU32,
    live_span_at: AtomicU32,
    /// A band dynamics device's meter values (`Plugin::band_meters`, ADR 0053 decision 6.2): the
    /// largest of each value since the panel last read it ([`ScopeTap::take_band_meters`]), as
    /// `f32` bits written with `fetch_max` ([`BAND_CELLS`] cells: each band's boost, reduction,
    /// input peak and output peak, then the input and the output peaks, left and right).
    bands: [AtomicU32; BAND_CELLS],
}

/// The cells of one tap's band meters: three bands of four values, and two channels in and out.
pub const BAND_CELLS: usize = 16;

/// What a panel reads of an instrument's live modulation ([`ScopeTap::take_live`]): the
/// destinations routed and, per destination, the newest voice's sum now and the lowest and highest
/// since the panel's previous read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiveReading {
    pub dests: u32,
    pub now: [f32; MOD_SLOTS],
    pub lo: [f32; MOD_SLOTS],
    pub hi: [f32; MOD_SLOTS],
}

impl LiveReading {
    /// Destination `d`'s sum now and its swept span (`lo`, `hi`); `None` when no row routes to it.
    #[must_use]
    pub fn get(&self, d: usize) -> Option<(f32, f32, f32)> {
        if d >= MOD_SLOTS || self.dests >> d & 1 == 0 {
            return None;
        }
        Some((*self.now.get(d)?, *self.lo.get(d)?, *self.hi.get(d)?))
    }
}

/// The newest-voice note a tap holds while no key holds a voice.
pub const NO_VOICE: u32 = u32::MAX;

/// The detector level a tap holds while none has been published (a NaN's bits).
const NO_LEVEL: u32 = 0x7FC0_0000;

impl Default for ScopeTap {
    fn default() -> Self {
        Self::new()
    }
}

impl ScopeTap {
    /// A tap, off, with an empty ring.
    #[must_use]
    pub fn new() -> Self {
        ScopeTap {
            enabled: AtomicBool::new(false),
            buf: (0..SCOPE_FRAMES).map(|_| AtomicU32::new(0)).collect(),
            write: AtomicUsize::new(0),
            gr: AtomicU32::new(0),
            detector: AtomicU32::new(NO_LEVEL),
            voices: AtomicU32::new(0),
            newest_note: AtomicU32::new(NO_VOICE),
            newest_shape: [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)],
            pads: (0..PAD_SLOTS).map(|_| AtomicU32::new(0)).collect(),
            positions: (0..VOICE_SLOTS).map(|_| AtomicU64::new(0)).collect(),
            positions_len: AtomicUsize::new(0),
            live_dests: AtomicU32::new(0),
            live_now: core::array::from_fn(|_| AtomicU32::new(0)),
            live_lo: core::array::from_fn(|_| AtomicU32::new(0)),
            live_hi: core::array::from_fn(|_| AtomicU32::new(0)),
            live_reads: AtomicU32::new(0),
            live_span_at: AtomicU32::new(0),
            bands: core::array::from_fn(|_| AtomicU32::new(0)),
        }
    }

    /// Bytes one tap holds (counted in the plan's prepared bytes).
    pub(crate) const BYTES: usize =
        (SCOPE_FRAMES + PAD_SLOTS) * size_of::<AtomicU32>() + VOICE_SLOTS * size_of::<AtomicU64>() + size_of::<ScopeTap>();

    /// Whether the render writes to this tap.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Switches the render's writes on or off. Switching on clears the detector level, the voice
    /// positions, the live modulation and the band meters, so a panel that opens shows only what
    /// the render publishes from then on (they are cleared while the render still writes nothing,
    /// before the flag goes on).
    pub fn set_enabled(&self, on: bool) {
        if on && !self.enabled() {
            for a in &self.bands {
                a.store(0, Ordering::Relaxed);
            }
            for a in self.positions.iter() {
                a.store(0, Ordering::Relaxed);
            }
            self.positions_len.store(0, Ordering::Relaxed);
            self.live_dests.store(0, Ordering::Relaxed);
        }
        let was = self.enabled.swap(on, Ordering::Relaxed);
        if on && !was {
            self.detector.store(NO_LEVEL, Ordering::Relaxed);
        }
    }

    /// Audio thread: keeps the largest of each band meter value since the last read, while the tap
    /// is enabled (ADR 0053 decision 6.2). Each value goes in as the bits of itself when it is
    /// above 0 and of +0.0 otherwise, so NaN, negative values and -0.0 (whose bits would rank above
    /// every positive value) become +0.0; for finite non-negative `f32` the bit order is the value
    /// order, so `fetch_max` on the bits keeps the largest value. Lock-free, allocation-free.
    pub fn push_band_meters(&self, m: &BandMeters) {
        if !self.enabled() {
            return;
        }
        for (cell, v) in self.bands.iter().zip(band_values(m)) {
            let v = if v > 0.0 { v } else { 0.0 };
            cell.fetch_max(v.to_bits(), Ordering::Relaxed);
        }
    }

    /// The largest band meter values since the last read, clearing them (`swap(0)`): the panel's
    /// one read per frame (ADR 0053 decision 6.2: one reader per tap).
    pub fn take_band_meters(&self) -> BandMeters {
        let mut v = [0.0f32; BAND_CELLS];
        for (x, cell) in v.iter_mut().zip(&self.bands) {
            *x = f32::from_bits(cell.swap(0, Ordering::Relaxed));
        }
        let mut m = BandMeters::default();
        for (b, band) in m.bands.iter_mut().enumerate() {
            band.copy_from_slice(&v[4 * b..4 * b + 4]);
        }
        m.io = [[v[12], v[13]], [v[14], v[15]]];
        m
    }

    /// The gain reduction in dB the render last stored (positive: reducing).
    #[must_use]
    pub fn gain_reduction_db(&self) -> f32 {
        f32::from_bits(self.gr.load(Ordering::Relaxed))
    }

    /// The level in dB the plug-in's detector last measured (`Plugin::detector_level_db`); `None`
    /// when none has been published since the tap was switched on, or the plug-in has no detector.
    #[must_use]
    pub fn detector_level_db(&self) -> Option<f32> {
        let db = f32::from_bits(self.detector.load(Ordering::Relaxed));
        (!db.is_nan()).then_some(db)
    }

    /// Audio thread: stores the level the plug-in's detector measured (`None`: it has none). Does
    /// nothing while disabled.
    pub fn push_detector(&self, level_db: Option<f32>) {
        if self.enabled() {
            self.detector.store(level_db.filter(|d| !d.is_nan()).map_or(NO_LEVEL, f32::to_bits), Ordering::Relaxed);
        }
    }

    /// An instrument's voices as the render last stored them (`Plugin::voice_activity`: bit `i`
    /// sounding, bit `16 + i` held).
    #[must_use]
    pub fn voice_activity(&self) -> u32 {
        self.voices.load(Ordering::Relaxed)
    }

    /// Audio thread: stores an instrument's voice activity. Does nothing while disabled.
    pub fn push_voices(&self, activity: u32) {
        if self.enabled() {
            self.voices.store(activity, Ordering::Relaxed);
        }
    }

    /// An instrument's newest voice as the render last stored it (`Plugin::newest_voice`); `None`
    /// when no key held a voice. The note is published after the values, so a reader that sees a
    /// note sees values at least as new as the block before it (a display: a torn block is fine).
    #[must_use]
    pub fn newest_voice(&self) -> Option<VoiceShape> {
        let note = self.newest_note.load(Ordering::Acquire);
        let note = u8::try_from(note).ok()?;
        let [h, t, m] = [0, 1, 2].map(|i| self.newest_shape.get(i).map_or(0.0, |a| f32::from_bits(a.load(Ordering::Relaxed))));
        Some(VoiceShape { note, harmonics: h, timbre: t, morph: m })
    }

    /// Audio thread: stores an instrument's newest voice. Does nothing while disabled.
    pub fn push_newest(&self, voice: Option<VoiceShape>) {
        if !self.enabled() {
            return;
        }
        match voice {
            Some(v) => {
                for (a, x) in self.newest_shape.iter().zip([v.harmonics, v.timbre, v.morph]) {
                    a.store(x.to_bits(), Ordering::Relaxed);
                }
                self.newest_note.store(u32::from(v.note), Ordering::Release);
            }
            None => self.newest_note.store(NO_VOICE, Ordering::Release),
        }
    }

    /// Audio thread: stores an instrument's live modulation (`Plugin::live_modulation`, #653;
    /// `None`: no voice sounds or no row is active). The current sums replace the last; the span
    /// widens to take this block's, or starts afresh from it when the panel has read since the span
    /// began. The destinations are published last, so a reader that sees them sees sums at least
    /// as new as the block before (a display: a torn block is accepted). Three relaxed stores per
    /// destination, no allocation. Does nothing while disabled.
    pub fn push_live(&self, live: Option<&LiveMod>) {
        if !self.enabled() {
            return;
        }
        let Some(m) = live.filter(|m| m.dests != 0) else {
            self.live_dests.store(0, Ordering::Release);
            return;
        };
        // One writer of the span: the render thread.
        let reads = self.live_reads.load(Ordering::Acquire);
        let fresh = self.live_dests.load(Ordering::Relaxed) != m.dests || self.live_span_at.load(Ordering::Relaxed) != reads;
        let bits = |a: &AtomicU32| f32::from_bits(a.load(Ordering::Relaxed));
        for d in 0..MOD_SLOTS {
            let (Some(now), Some(lo), Some(hi)) = (self.live_now.get(d), self.live_lo.get(d), self.live_hi.get(d)) else { continue };
            let (x, l, h) = (m.now.get(d).copied().unwrap_or(0.0), m.lo.get(d).copied().unwrap_or(0.0), m.hi.get(d).copied().unwrap_or(0.0));
            let (l, h) = if fresh { (l, h) } else { (bits(lo).min(l), bits(hi).max(h)) };
            now.store(x.to_bits(), Ordering::Relaxed);
            lo.store(l.to_bits(), Ordering::Relaxed);
            hi.store(h.to_bits(), Ordering::Relaxed);
        }
        self.live_span_at.store(reads, Ordering::Relaxed);
        self.live_dests.store(m.dests, Ordering::Release);
    }

    /// UI thread, once per frame: the live modulation the render last stored, with the span swept
    /// since the previous call, which this call ends (the next block starts a new span); `None`
    /// when no voice sounds or no row is active.
    pub fn take_live(&self) -> Option<LiveReading> {
        let dests = self.live_dests.load(Ordering::Acquire);
        let read = |a: &[AtomicU32; MOD_SLOTS]| -> [f32; MOD_SLOTS] {
            core::array::from_fn(|d| a.get(d).map_or(0.0, |x| f32::from_bits(x.load(Ordering::Relaxed))))
        };
        let reading = (dests != 0).then(|| LiveReading { dests, now: read(&self.live_now), lo: read(&self.live_lo), hi: read(&self.live_hi) });
        self.live_reads.fetch_add(1, Ordering::Release);
        reading
    }

    /// A pad instrument's pads as the render last stored them (`Plugin::pad_activity`: a
    /// [`transit_dsp::PadWord`] per pad; all zero before the first block or for an instrument
    /// without pads).
    #[must_use]
    pub fn pad_activity(&self) -> [u32; PAD_SLOTS] {
        core::array::from_fn(|i| self.pads.get(i).map_or(0, |a| a.load(Ordering::Relaxed)))
    }

    /// Audio thread: stores a pad instrument's pads. Does nothing while disabled.
    pub fn push_pads(&self, words: &[u32; PAD_SLOTS]) {
        if !self.enabled() {
            return;
        }
        for (a, w) in self.pads.iter().zip(words) {
            a.store(*w, Ordering::Relaxed);
        }
    }

    /// A sample instrument's sounding voices as the render last stored them
    /// (`Plugin::voice_positions`): a [`transit_dsp::VoicePos`] word per slot, 0 for an empty one.
    /// Each slot is one atomic, so a word is never torn; a reader may see slots of two blocks (a
    /// display: accepted).
    #[must_use]
    pub fn voice_positions(&self) -> [u64; VOICE_SLOTS] {
        core::array::from_fn(|i| self.positions.get(i).map_or(0, |a| a.load(Ordering::Relaxed)))
    }

    /// Audio thread: stores a sample instrument's sounding voices (at most [`VOICE_SLOTS`]; more
    /// are left out) and empties the slots the last block filled that this one does not: one
    /// relaxed store per voice plus one per voice that ended. Does nothing while disabled.
    pub fn push_positions(&self, words: &[u64]) {
        if !self.enabled() {
            return;
        }
        let n = words.len().min(VOICE_SLOTS);
        for (a, w) in self.positions.iter().zip(words) {
            a.store(*w, Ordering::Relaxed);
        }
        // One writer: the render thread.
        let last = self.positions_len.load(Ordering::Relaxed).min(VOICE_SLOTS);
        for a in self.positions.iter().take(last).skip(n) {
            a.store(0, Ordering::Relaxed);
        }
        self.positions_len.store(n, Ordering::Relaxed);
    }

    /// Audio thread: stores the peak of each of the first `frames` frames of `buf`, `gr_db` and
    /// the detector's level `detector_db`. Does nothing while disabled.
    pub(crate) fn push(&self, buf: &[Vec<f32>], frames: usize, gr_db: f32, detector_db: Option<f32>) {
        if !self.enabled() {
            return;
        }
        // One writer: the render thread.
        let w = self.write.load(Ordering::Relaxed);
        // A block longer than the ring leaves only its last frames.
        let first = frames.saturating_sub(SCOPE_FRAMES);
        for i in first..frames {
            let mut peak = 0.0f32;
            for c in buf {
                if let Some(x) = c.get(i) {
                    peak = peak.max(x.abs());
                }
            }
            if let Some(cell) = self.buf.get(w.wrapping_add(i) & MASK) {
                cell.store(peak.to_bits(), Ordering::Relaxed);
            }
        }
        self.gr.store(gr_db.to_bits(), Ordering::Relaxed);
        self.push_detector(detector_db);
        self.write.store(w.wrapping_add(frames), Ordering::Release);
    }

    /// Frames written in all (wrapping): unchanged between two looks means the render wrote nothing
    /// in between (bypassed, stopped or switched off), and `now.wrapping_sub(before)` is how many it
    /// wrote, also across the wrap.
    #[must_use]
    pub fn written(&self) -> usize {
        self.write.load(Ordering::Acquire)
    }

    /// Copies the last `out.len()` frames (at most the ring holds; older ones read 0.0) in time
    /// order, the newest last. Returns how many frames the ring has ever received, saturated at
    /// `out.len()`.
    pub fn read(&self, out: &mut [f32]) -> usize {
        let end = self.write.load(Ordering::Acquire);
        let n = out.len().min(SCOPE_FRAMES);
        let skip = out.len() - n;
        let start = end.wrapping_sub(n);
        for (i, o) in out.iter_mut().enumerate() {
            *o = match i.checked_sub(skip) {
                Some(k) => self.buf.get(start.wrapping_add(k) & MASK).map_or(0.0, |c| f32::from_bits(c.load(Ordering::Relaxed))),
                None => 0.0,
            };
        }
        end.min(out.len())
    }
}

/// The taps of a compiler's instances, by track and insert uid. Control and UI threads only.
#[derive(Default)]
pub struct ScopeHub {
    taps: Mutex<HashMap<(TrackId, u64), Weak<ScopeTap>>>,
    /// The sample taps of inserts whose plug-in analyzes its input (the Tuner, #266).
    samples: Mutex<HashMap<(TrackId, u64), Weak<SampleTap>>>,
}

impl std::fmt::Debug for ScopeHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScopeHub").finish_non_exhaustive()
    }
}

/// A [`BandMeters`] as the tap's sixteen cells in order.
fn band_values(m: &BandMeters) -> [f32; BAND_CELLS] {
    let [l, mid, h] = m.bands;
    let [[il, ir], [ol, or]] = m.io;
    [l[0], l[1], l[2], l[3], mid[0], mid[1], mid[2], mid[3], h[0], h[1], h[2], h[3], il, ir, ol, or]
}

impl ScopeHub {
    /// Records `tap` for the insert `uid` of `track`; taps of retired instances are dropped.
    pub fn register(&self, track: TrackId, uid: u64, tap: &Arc<ScopeTap>) {
        if uid == 0 {
            return;
        }
        if let Ok(mut m) = self.taps.lock() {
            m.retain(|_, w| w.strong_count() > 0);
            m.insert((track, uid), Arc::downgrade(tap));
        }
    }

    /// The tap of insert `uid` of `track`, if an instance of it is alive.
    #[must_use]
    pub fn get(&self, track: TrackId, uid: u64) -> Option<Arc<ScopeTap>> {
        self.taps.lock().ok()?.get(&(track, uid))?.upgrade()
    }

    /// Switches the tap of an insert on or off, and its sample tap if it has one; false when it has
    /// no scope tap.
    pub fn set_enabled(&self, track: TrackId, uid: u64, on: bool) -> bool {
        if let Some(s) = self.get_samples(track, uid) {
            s.set_enabled(on);
        }
        self.get(track, uid).map(|t| t.set_enabled(on)).is_some()
    }

    /// Records the sample tap `tap` for the insert `uid` of `track`; taps of retired instances are dropped.
    pub fn register_samples(&self, track: TrackId, uid: u64, tap: &Arc<SampleTap>) {
        if uid == 0 {
            return;
        }
        if let Ok(mut m) = self.samples.lock() {
            m.retain(|_, w| w.strong_count() > 0);
            m.insert((track, uid), Arc::downgrade(tap));
        }
    }

    /// The sample tap of insert `uid` of `track`, if an instance with one is alive.
    #[must_use]
    pub fn get_samples(&self, track: TrackId, uid: u64) -> Option<Arc<SampleTap>> {
        self.samples.lock().ok()?.get(&(track, uid))?.upgrade()
    }

    /// Frames the render has written to an insert's sample tap in all (see [`SampleTap::written`]);
    /// `None` with no tap.
    #[must_use]
    pub fn samples_written(&self, track: TrackId, uid: u64) -> Option<usize> {
        self.get_samples(track, uid).map(|t| t.written())
    }

    /// Copies the newest settled `out.len()` input frames of an insert's sample tap (see
    /// [`SampleTap::read`]); 0 with no tap.
    pub fn samples(&self, track: TrackId, uid: u64, out: &mut [f32]) -> usize {
        self.get_samples(track, uid).map_or(0, |t| t.read(out))
    }

    /// Frames the render has written to an insert's tap in all (see [`ScopeTap::written`]); `None`
    /// with no tap.
    #[must_use]
    pub fn frames_written(&self, track: TrackId, uid: u64) -> Option<usize> {
        self.get(track, uid).map(|t| t.written())
    }

    /// Copies the last `out.len()` frames of an insert's tap (see [`ScopeTap::read`]); 0 with no tap.
    pub fn frames(&self, track: TrackId, uid: u64, out: &mut [f32]) -> usize {
        self.get(track, uid).map_or(0, |t| t.read(out))
    }

    /// The insert's last reported gain reduction in dB.
    #[must_use]
    pub fn gain_reduction_db(&self, track: TrackId, uid: u64) -> f32 {
        self.get(track, uid).map_or(0.0, |t| t.gain_reduction_db())
    }

    /// The insert's last published detector level in dB (see [`ScopeTap::detector_level_db`]);
    /// `None` with no tap or none published.
    #[must_use]
    pub fn detector_level_db(&self, track: TrackId, uid: u64) -> Option<f32> {
        self.get(track, uid)?.detector_level_db()
    }

    /// An instrument's last reported voice activity (see [`ScopeTap::voice_activity`]); 0 with no tap.
    #[must_use]
    pub fn voice_activity(&self, track: TrackId, uid: u64) -> u32 {
        self.get(track, uid).map_or(0, |t| t.voice_activity())
    }

    /// A pad instrument's pads as last reported (see [`ScopeTap::pad_activity`]); `None` with no tap.
    #[must_use]
    pub fn pad_activity(&self, track: TrackId, uid: u64) -> Option<[u32; PAD_SLOTS]> {
        self.get(track, uid).map(|t| t.pad_activity())
    }

    /// A sample instrument's sounding voices as last reported (see [`ScopeTap::voice_positions`]);
    /// `None` with no tap.
    #[must_use]
    pub fn voice_positions(&self, track: TrackId, uid: u64) -> Option<[u64; VOICE_SLOTS]> {
        self.get(track, uid).map(|t| t.voice_positions())
    }

    /// An instrument's newest voice as last reported (see [`ScopeTap::newest_voice`]); `None` with
    /// no tap or no voice.
    #[must_use]
    pub fn newest_voice(&self, track: TrackId, uid: u64) -> Option<VoiceShape> {
        self.get(track, uid)?.newest_voice()
    }

    /// A band dynamics device's largest meter values since the last read, clearing them (see
    /// [`ScopeTap::take_band_meters`]); `None` with no tap. Once per frame per insert.
    pub fn band_meters(&self, track: TrackId, uid: u64) -> Option<BandMeters> {
        self.get(track, uid).map(|t| t.take_band_meters())
    }

    /// An instrument's live modulation, ending the span it swept (see [`ScopeTap::take_live`]);
    /// `None` with no tap, no voice or no route. Once per frame per instrument.
    pub fn take_live(&self, track: TrackId, uid: u64) -> Option<LiveReading> {
        self.get(track, uid)?.take_live()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(v: f32, n: usize) -> Vec<Vec<f32>> {
        vec![vec![v; n], vec![-2.0 * v; n]]
    }

    #[test]
    fn disabled_tap_writes_nothing_and_enabled_tap_keeps_the_peak_of_the_channels() {
        let t = ScopeTap::new();
        t.push(&block(0.25, 64), 64, 3.0, None);
        let mut out = [1.0f32; 8];
        assert_eq!(t.read(&mut out), 0);
        assert!(out.iter().all(|x| *x == 0.0));
        t.set_enabled(true);
        t.push(&block(0.25, 64), 64, 3.0, None);
        assert_eq!(t.read(&mut out), 8);
        assert!(out.iter().all(|x| (*x - 0.5).abs() < 1e-6));
        assert!((t.gain_reduction_db() - 3.0).abs() < 1e-6);
    }

    #[test]
    fn the_frames_written_are_counted_while_enabled_and_their_difference_holds_across_the_wrap() {
        let t = Arc::new(ScopeTap::new());
        let hub = ScopeHub::default();
        hub.register(TrackId(4), 7, &t);
        t.push(&block(0.25, 64), 64, 0.0, None);
        assert_eq!(hub.frames_written(TrackId(4), 7), Some(0), "a disabled tap counts nothing");
        assert_eq!(hub.frames_written(TrackId(5), 7), None, "another track has no tap");
        t.set_enabled(true);
        t.push(&block(0.25, 64), 64, 0.0, None);
        assert_eq!(hub.frames_written(TrackId(4), 7), Some(64));
        t.set_enabled(false);
        t.set_enabled(true);
        assert_eq!(t.written(), 64, "switching the tap leaves the count");
        // 20 frames before the count wraps: 64 more end at 44, 64 on.
        t.write.store(usize::MAX - 19, Ordering::Relaxed);
        let before = t.written();
        t.push(&block(0.5, 64), 64, 0.0, None);
        assert_eq!((t.written(), t.written().wrapping_sub(before)), (44, 64));
        let mut out = [0.0f32; 65];
        t.read(&mut out);
        assert!(out[0] < 0.9 && out[1..].iter().all(|x| (*x - 1.0).abs() < 1e-6), "the newest 64 are those written across the wrap");
    }

    #[test]
    fn voice_activity_is_stored_only_while_enabled() {
        let t = ScopeTap::new();
        t.push_voices(0b101);
        assert_eq!(t.voice_activity(), 0);
        t.set_enabled(true);
        t.push_voices(0b101 | 1 << 16);
        assert_eq!(t.voice_activity(), 0b101 | 1 << 16);
    }

    #[test]
    fn pad_activity_is_stored_only_while_enabled_and_read_back_through_the_hub() {
        let t = Arc::new(ScopeTap::new());
        let mut words = [0u32; PAD_SLOTS];
        words[5] = transit_dsp::PadWord(0).hit(90).0;
        t.push_pads(&words);
        assert_eq!(t.pad_activity(), [0; PAD_SLOTS], "negative control: a disabled tap stores nothing");
        t.set_enabled(true);
        t.push_pads(&words);
        assert_eq!(t.pad_activity(), words);
        let hub = ScopeHub::default();
        hub.register(TrackId(4), INSTRUMENT_UID, &t);
        assert_eq!(hub.pad_activity(TrackId(4), INSTRUMENT_UID), Some(words));
        assert_eq!(hub.pad_activity(TrackId(5), INSTRUMENT_UID), None, "another track has no tap");
    }

    #[test]
    fn voice_positions_are_stored_while_enabled_ended_voices_empty_and_switching_on_clears() {
        use transit_dsp::VoicePos;
        let t = Arc::new(ScopeTap::new());
        let (a, b) = (VoicePos::new(2, 100.0).0, VoicePos::new(5, 7.5).0);
        t.push_positions(&[a, b]);
        assert_eq!(t.voice_positions(), [0; VOICE_SLOTS], "negative control: a disabled tap stores nothing");
        t.set_enabled(true);
        t.push_positions(&[a, b]);
        let hub = ScopeHub::default();
        hub.register(TrackId(4), INSTRUMENT_UID, &t);
        let got = hub.voice_positions(TrackId(4), INSTRUMENT_UID).unwrap();
        assert_eq!((got[0], got[1], got[2]), (a, b, 0));
        // One voice ended: its slot empties.
        t.push_positions(&[b]);
        let got = t.voice_positions();
        assert_eq!((got[0], got[1]), (b, 0));
        // More words than slots: the first VOICE_SLOTS are kept.
        let many: Vec<u64> = (0..VOICE_SLOTS as u16 + 3).map(|z| VoicePos::new(z, 1.0).0).collect();
        t.push_positions(&many);
        assert!(t.voice_positions().iter().all(|w| *w != 0));
        // Off and on again: what the render stored before is gone.
        t.set_enabled(false);
        t.set_enabled(true);
        assert_eq!(t.voice_positions(), [0; VOICE_SLOTS], "a panel that opens starts with no playheads");
        t.push_positions(&[a]);
        t.set_enabled(true);
        assert_eq!(t.voice_positions()[0], a, "switching on while on keeps them");
        assert_eq!(hub.voice_positions(TrackId(5), INSTRUMENT_UID), None, "another track has no tap");
    }

    #[test]
    fn the_hub_reads_back_the_newest_voice_the_tap_received() {
        let hub = ScopeHub::default();
        let t = Arc::new(ScopeTap::new());
        hub.register(TrackId(2), INSTRUMENT_UID, &t);
        let v = VoiceShape { note: 64, harmonics: 0.25, timbre: 0.5, morph: 0.75 };
        // Negative control: a disabled tap stores nothing.
        t.push_newest(Some(v));
        assert_eq!(hub.newest_voice(TrackId(2), INSTRUMENT_UID), None);
        t.set_enabled(true);
        t.push_newest(Some(v));
        assert_eq!(hub.newest_voice(TrackId(2), INSTRUMENT_UID), Some(v));
        assert_eq!(hub.newest_voice(TrackId(3), INSTRUMENT_UID), None, "another track has no tap");
        t.push_newest(None);
        assert_eq!(hub.newest_voice(TrackId(2), INSTRUMENT_UID), None, "no key holds a voice");
    }

    fn live(dests: u32, d: usize, now: f32, lo: f32, hi: f32) -> LiveMod {
        let mut m = LiveMod { dests, ..LiveMod::default() };
        (m.now[d], m.lo[d], m.hi[d]) = (now, lo, hi);
        m
    }

    #[test]
    fn live_modulation_is_stored_only_while_enabled_and_read_back_through_the_hub() {
        let hub = ScopeHub::default();
        let t = Arc::new(ScopeTap::new());
        hub.register(TrackId(3), INSTRUMENT_UID, &t);
        let m = live(1 << 3, 3, 0.25, 0.1, 0.4);
        t.push_live(Some(&m));
        assert_eq!(hub.take_live(TrackId(3), INSTRUMENT_UID), None, "negative control: a disabled tap stores nothing");
        t.set_enabled(true);
        t.push_live(Some(&m));
        let r = hub.take_live(TrackId(3), INSTRUMENT_UID).expect("a reading");
        assert_eq!((r.dests, r.get(3)), (1 << 3, Some((0.25, 0.1, 0.4))));
        assert_eq!(r.get(4), None, "an unrouted destination reads none");
        assert_eq!(hub.take_live(TrackId(4), INSTRUMENT_UID), None, "another track has no tap");
        // No voice: nothing to show.
        t.push_live(None);
        assert_eq!(t.take_live(), None);
        // Routes but no destination bit is the same as none.
        t.push_live(Some(&LiveMod::default()));
        assert_eq!(t.take_live(), None);
    }

    #[test]
    fn the_span_widens_until_the_panel_reads_and_then_starts_afresh() {
        let t = ScopeTap::new();
        t.set_enabled(true);
        t.push_live(Some(&live(1, 0, 0.0, -0.1, 0.0)));
        t.push_live(Some(&live(1, 0, 0.5, 0.3, 0.5)));
        let r = t.take_live().unwrap();
        assert_eq!(r.get(0), Some((0.5, -0.1, 0.5)), "two blocks between frames: the span covers both");
        t.push_live(Some(&live(1, 0, 0.2, 0.2, 0.3)));
        assert_eq!(t.take_live().unwrap().get(0), Some((0.2, 0.2, 0.3)), "after a read the span is the new block's alone");
        // Negative control: without the read in between, the earlier block's span would still count.
        t.push_live(Some(&live(1, 0, 0.6, 0.6, 0.6)));
        t.push_live(Some(&live(1, 0, 0.7, 0.7, 0.7)));
        assert_eq!(t.take_live().unwrap().get(0), Some((0.7, 0.6, 0.7)));
        // Other routes: a new span.
        t.push_live(Some(&live(1, 0, 0.0, 0.0, 0.0)));
        t.push_live(Some(&live(1 | 1 << 2, 0, 0.9, 0.9, 0.9)));
        assert_eq!(t.take_live().unwrap().get(0), Some((0.9, 0.9, 0.9)), "the routes changed: the span starts again");
    }

    #[test]
    fn switching_the_tap_on_clears_the_live_modulation() {
        let t = ScopeTap::new();
        t.set_enabled(true);
        t.push_live(Some(&live(1, 0, 0.5, 0.5, 0.5)));
        t.set_enabled(false);
        t.set_enabled(true);
        assert_eq!(t.take_live(), None, "a panel that opens shows only what the render publishes from then on");
        t.push_live(Some(&live(1, 0, 0.5, 0.5, 0.5)));
        t.set_enabled(true);
        assert!(t.take_live().is_some(), "switching on while on keeps it");
    }

    #[test]
    fn ring_wraps_and_a_long_block_leaves_its_last_frames() {
        let t = ScopeTap::new();
        t.set_enabled(true);
        let ramp: Vec<f32> = (0..5000).map(|i| i as f32).collect();
        t.push(&[ramp], 5000, 0.0, None);
        let mut out = [0.0f32; 4];
        t.read(&mut out);
        assert_eq!(out, [4996.0, 4997.0, 4998.0, 4999.0]);
        let mut big = vec![0.0f32; SCOPE_FRAMES + 10];
        t.read(&mut big);
        assert_eq!(big[10 + SCOPE_FRAMES - 1], 4999.0);
        assert_eq!(big[0], 0.0);
    }

    #[test]
    fn enabling_an_insert_switches_its_sample_tap_and_the_hub_forgets_a_dropped_one() {
        let hub = ScopeHub::default();
        let scope = Arc::new(ScopeTap::new());
        let samples = Arc::new(SampleTap::new());
        hub.register(TrackId(1), 7, &scope);
        hub.register_samples(TrackId(1), 7, &samples);
        assert!(hub.set_enabled(TrackId(1), 7, true));
        assert!(samples.enabled() && scope.enabled());
        assert!(hub.set_enabled(TrackId(1), 7, false));
        assert!(!samples.enabled());
        drop(samples);
        assert!(hub.get_samples(TrackId(1), 7).is_none());
        let mut out = [1.0f32; 4];
        assert_eq!(hub.samples(TrackId(1), 7, &mut out), 0);
    }

    #[test]
    fn the_hub_reads_back_the_detector_level_and_switching_on_clears_it() {
        let hub = ScopeHub::default();
        let t = Arc::new(ScopeTap::new());
        hub.register(TrackId(4), 9, &t);
        assert_eq!(hub.detector_level_db(TrackId(4), 9), None, "nothing published yet");
        // Negative control: a disabled tap stores nothing.
        t.push(&block(0.25, 16), 16, 0.0, Some(-12.0));
        assert_eq!(hub.detector_level_db(TrackId(4), 9), None);
        assert!(hub.set_enabled(TrackId(4), 9, true));
        t.push(&block(0.25, 16), 16, 0.0, Some(-12.0));
        assert_eq!(hub.detector_level_db(TrackId(4), 9), Some(-12.0));
        // Switching on again while on keeps it; off and on again clears it.
        assert!(hub.set_enabled(TrackId(4), 9, true));
        assert_eq!(hub.detector_level_db(TrackId(4), 9), Some(-12.0));
        assert!(hub.set_enabled(TrackId(4), 9, false));
        assert!(hub.set_enabled(TrackId(4), 9, true));
        assert_eq!(hub.detector_level_db(TrackId(4), 9), None, "a panel that opens starts with no level");
        t.push(&block(0.25, 16), 16, 0.0, None);
        assert_eq!(hub.detector_level_db(TrackId(4), 9), None, "a plug-in with no detector publishes none");
    }

    #[test]
    fn hub_forgets_a_dropped_tap() {
        let hub = ScopeHub::default();
        let t = Arc::new(ScopeTap::new());
        hub.register(TrackId(1), 7, &t);
        assert!(hub.set_enabled(TrackId(1), 7, true));
        assert!(t.enabled());
        drop(t);
        assert!(hub.get(TrackId(1), 7).is_none());
        assert!(!hub.set_enabled(TrackId(1), 7, true));
    }

    /// A meter record whose every value is `v`.
    fn meters(v: f32) -> BandMeters {
        BandMeters { bands: [[v; 4]; 3], io: [[v; 2]; 2] }
    }

    #[test]
    fn band_meters_keep_the_largest_value_since_the_last_read_and_a_read_clears_them() {
        let hub = ScopeHub::default();
        let t = Arc::new(ScopeTap::new());
        hub.register(TrackId(2), 5, &t);
        // Negative control: a disabled tap keeps nothing.
        t.push_band_meters(&meters(3.0));
        assert!(hub.set_enabled(TrackId(2), 5, true));
        assert_eq!(hub.band_meters(TrackId(2), 5), Some(meters(0.0)), "written only while enabled");
        // Three blocks between two reads: the largest of each cell, whichever block it came in.
        let mut a = meters(1.0);
        a.bands[1][2] = 9.0;
        let mut b = meters(4.0);
        b.io[1][0] = 0.5;
        let mut c = meters(2.0);
        c.bands[2][0] = 30.0;
        for m in [a, b, c] {
            t.push_band_meters(&m);
        }
        let mut want = meters(4.0);
        want.bands[1][2] = 9.0;
        want.bands[2][0] = 30.0;
        // Out L was 1.0, 0.5 and 2.0 in the three blocks: the largest is 2.0.
        want.io[1][0] = 2.0;
        assert_eq!(hub.band_meters(TrackId(2), 5), Some(want));
        assert_eq!(hub.band_meters(TrackId(2), 5), Some(meters(0.0)), "the read cleared every cell");
        // NaN, negative values and -0.0 go in as +0.0 (the bits of -0.0 would rank above any value).
        for v in [f32::NAN, -5.0, -0.0] {
            t.push_band_meters(&meters(v));
            t.push_band_meters(&meters(0.25));
            assert_eq!(hub.band_meters(TrackId(2), 5), Some(meters(0.25)), "{v}");
            t.push_band_meters(&meters(v));
            let got = hub.band_meters(TrackId(2), 5).unwrap();
            assert!(got.bands.iter().flatten().chain(got.io.iter().flatten()).all(|x| x.to_bits() == 0), "{v} reads +0.0");
        }
        // Switching on clears what an earlier opening left.
        t.push_band_meters(&meters(7.0));
        assert!(hub.set_enabled(TrackId(2), 5, false));
        assert!(hub.set_enabled(TrackId(2), 5, true));
        assert_eq!(hub.band_meters(TrackId(2), 5), Some(meters(0.0)), "a panel that opens starts empty");
        assert_eq!(hub.band_meters(TrackId(3), 5), None, "no tap, no meters");
    }
}
