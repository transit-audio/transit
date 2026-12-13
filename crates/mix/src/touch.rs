//! Touch mode (#188): a held control's lane is not read, and on release the parameter returns to
//! its lane over the session's Touch return ramp (default [`TOUCH_RETURN_S`]).
//!
//! Logic and Ableton agree: in Touch, while the user holds a control the lane for that parameter is
//! not read (the held value wins), and on release the parameter goes back to the lane, Logic over
//! its Ramp Time (`docs/contributing/knowledge/automation-modes.md`). The UI says which controls are
//! held through the session's runtime `Mixer::touched` (it reaches the audio thread with the
//! session it already publishes for every control move); the mix decides the rest here.
//!
//! A strip keeps a fixed table of the parameters it holds or returns ([`TouchRamps`]), updated once
//! per block on the audio thread before anything reads automation ([`TouchRamps::begin`]). A
//! release seen at a block's start ramps from that block's first sample: linear from the held
//! value (the control's static value, which the hold left there) to the lane's value, weight 0 at
//! the first sample and the lane's own value after the configured number of rendered samples.
//! A return counts the samples its strip rendered ([`TouchRamps::rendered`], called where the strip
//! renders), so a block whose preparation skipped the strip loses none of them, and every render
//! applies them before it reads a return ([`TouchRamps::settle`]), so a render after a skipped
//! preparation reads where its rendered samples left the return (ADR 0058, decision 8 and the
//! inventory of decision 16). The blend is in `f64` ([`blend`]); the fader stage applies it
//! per sample, other readers at their block offsets.
//! Allocation-free and lock-free: plain `Copy` slots, string compares and a hash of the parameter.

use transit_model::{AutoParam, AutomationLane, AutomationMode, Track};
use transit_time::Samples;

/// Default Touch return time in seconds (Logic calls it Ramp Time).
pub const TOUCH_RETURN_S: f64 = transit_model::Session::default_touch_return_ms() as f64 / 1000.0;

/// The return ramp's length in rendered samples at `rate` Hz.
pub(crate) fn return_samples(rate: u32) -> u32 {
    (TOUCH_RETURN_S * f64::from(rate)).round() as u32
}

/// Read the immutable active plan's session setting; no shared mutable preference.
pub(crate) fn configured_return_samples(rate: u32, ms: u16) -> u32 {
    if ms == transit_model::Session::default_touch_return_ms() {
        return_samples(rate)
    } else {
        (f64::from(ms.min(transit_model::Session::MAX_TOUCH_RETURN_MS)) / 1000.0 * f64::from(rate)).round() as u32
    }
}

/// Most parameters of one track held or returning at once. Past it a parameter is still not read
/// while held (that reads `Mixer::touched` directly), but returns without a ramp.
const TOUCH_SLOTS: usize = 8;

#[derive(Debug, Clone, Copy, Default)]
struct Slot {
    /// [`param_key`] of the parameter; 0 is a free slot.
    key: u64,
    held: bool,
    /// Ramp samples left at the current block's first sample (0 while held).
    left: u32,
    /// Capture the duration on release; later settings changes affect new releases.
    len: u32,
    /// The value a returning Volume blends from at the block's first sample (the snapshot's static
    /// volume, as the fader stage's return reads it, dB); kept through the block where the hold
    /// resumes, so a re-grab's origin is the blend the stage applied ([`Self::regrabbed`]). 0 for
    /// other parameters.
    from: f64,
}

/// One strip's held and returning parameters (see the module docs).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct TouchRamps {
    slots: [Slot; TOUCH_SLOTS],
    /// Samples the strip rendered since `begin` last ran (what the next one advances by).
    rendered: u32,
}

impl TouchRamps {
    /// Audio thread, once at the start of each block, before anything reads `t`'s automation:
    /// advances running ramps by the samples the strip rendered since the last call, starts one (of
    /// `len` samples) for each parameter released since, and notes the parameters held now. A
    /// parameter held again while it returns is held at once.
    pub(crate) fn begin(&mut self, t: &Track, len: u32) {
        self.settle();
        let touch = t.mixer.automation_mode == AutomationMode::Touch;
        let holds = |key: u64| touch && t.mixer.touched.iter().any(|p| param_key(p) == key);
        // What a return blends from this block (the fader stage's return of the Volume reads the
        // snapshot's static volume, `fader::volume_term_held`).
        let volume = param_key(&AutoParam::Volume);
        let from = |key: u64| if key == volume { f64::from(t.mixer.volume_db) } else { 0.0 };
        for s in self.slots.iter_mut().filter(|s| s.key != 0) {
            if s.held && !holds(s.key) {
                *s = Slot { key: s.key, held: false, left: len, len, from: from(s.key) };
            } else if !s.held && !holds(s.key) {
                // Still returning: from this block's snapshot. Held again now: the previous
                // block's value stays, the one the stage applied (this snapshot already carries
                // the new gesture's first frame).
                s.from = from(s.key);
            }
            if !s.held && s.left == 0 {
                *s = Slot::default();
            }
        }
        if !touch {
            return;
        }
        for p in &t.mixer.touched {
            let key = param_key(p);
            if let Some(s) = self.slots.iter_mut().find(|s| s.key == key) {
                // Held again while it returns: for this block the slot keeps where its return
                // stood ([`Self::regrabbed`], the grab rule's origin); held since, nothing.
                let (left, len, from) = if s.held { (0, 0, 0.0) } else { (s.left, s.len, s.from) };
                *s = Slot { key, held: true, left, len, from };
            } else if let Some(s) = self.slots.iter_mut().find(|s| s.key == 0) {
                *s = Slot { key, held: true, left: 0, len: 0, from: 0.0 };
            }
        }
    }

    /// Audio thread, before anything reads the returns: advances the running returns by the samples
    /// the strip rendered since the last call, freeing the slots of returns that are over. Called by
    /// [`Self::begin`] and at the start of every render of the strip ([`crate::strip::process_strip`],
    /// the master's render), so a render reads the position its rendered samples put the return
    /// at, whether or not the block's preparation reached the strip (one a worker held through the
    /// preparation and the pool brings home and renders in the same block, ADR 0058 decision 8).
    /// A second call before the next render does nothing.
    pub(crate) fn settle(&mut self) {
        let last = std::mem::take(&mut self.rendered);
        if last == 0 {
            return;
        }
        for s in self.slots.iter_mut().filter(|s| s.key != 0 && !s.held) {
            s.left = s.left.saturating_sub(last);
            if s.left == 0 {
                *s = Slot::default();
            }
        }
    }

    /// Audio thread, where the strip renders, after every reader of the render: it rendered
    /// `frames` samples (applied by the next [`Self::settle`]; the readers after the render, the
    /// sends and the pan, still see the block's own position).
    pub(crate) fn rendered(&mut self, frames: usize) {
        self.rendered = self.rendered.saturating_add(u32::try_from(frames).unwrap_or(u32::MAX));
    }

    /// `key` held again in this block while it was returning: where its return stood at the block's
    /// first sample, `(left, len)` as [`Self::returning`] gave it before the hold (the Volume in
    /// force there is the return's blend: a relative grab's origin, ADR 0058 P.11), with the value
    /// the return blended from (dB). `None` when it was not returning, or was already held at the
    /// previous block.
    pub(crate) fn regrabbed(&self, key: u64) -> Option<((u32, u32), f64)> {
        let s = self.slots.iter().find(|s| s.key == key && s.held)?;
        (s.left > 0 && s.len > 0).then_some(((s.left, s.len), s.from))
    }

    /// The return of `key` at the block's first sample: `(left, len)`, the samples it has left and
    /// its length, or `None` when it is not returning (the lane applies as it is).
    pub(crate) fn returning(&self, key: u64) -> Option<(u32, u32)> {
        let s = self.slots.iter().find(|s| s.key == key && !s.held)?;
        (s.left > 0 && s.len > 0).then_some((s.left, s.len))
    }

    /// The lane's weight `offset` frames into the block for a device parameter returning to it (0 at
    /// the release's first sample, rising linearly), or `None` when it is not returning: the lane
    /// applies as it is. Device lanes keep today's `f32` blend (ADR 0058, decision 2).
    fn weight(&self, key: u64, offset: usize) -> Option<f32> {
        let s = self.slots.iter().find(|s| s.key == key && !s.held)?;
        let left = s.left.saturating_sub(u32::try_from(offset).unwrap_or(u32::MAX));
        (left > 0 && s.len > 0).then(|| (1.0 - f64::from(left) / f64::from(s.len)) as f32)
    }

    /// Ramp samples left at `offset` frames into the block for `key` (0: not returning).
    fn left(&self, key: u64, offset: usize) -> u32 {
        self.slots.iter().find(|s| s.key == key && !s.held).map_or(0, |s| s.left.saturating_sub(u32::try_from(offset).unwrap_or(u32::MAX)))
    }
}

/// Whether `t` holds the parameter `is` picks, in Touch: its lane is not read.
pub(crate) fn held(t: &Track, is: impl Fn(&AutoParam) -> bool) -> bool {
    t.mixer.automation_mode == AutomationMode::Touch && t.mixer.touched.iter().any(is)
}

/// A returning term `offset` samples into the block (ADR 0058, decision 8): `base + (lane - base) *
/// w` in `f64`, `w = 1 - left/len` with `left` the return's samples left at that sample; the lane's
/// own value, selected, once none are left. `ret` is [`TouchRamps::returning`] at the block's first
/// sample. The gain path calls it per sample (the fader stage, a send's level, a pan row's
/// coefficients).
#[inline]
pub(crate) fn blend(base: f64, lane: f64, ret: Option<(u32, u32)>, offset: usize) -> f64 {
    let Some((left, len)) = ret else { return lane };
    let left = left.saturating_sub(u32::try_from(offset).unwrap_or(u32::MAX));
    if left == 0 {
        return lane;
    }
    base + (lane - base) * (1.0 - f64::from(left) / f64::from(len))
}

/// What an insert or instrument parameter (`slot`, `name`) applies, without building an
/// [`AutoParam`] (that allocates): the static `base` while held, today's device-lane value otherwise,
/// eased in from `base` while it returns. Also returns the ramp samples left at `offset` (0 when not
/// returning) and whether it is held, so the caller holds back the lane's breakpoints until the
/// ramp is over.
pub(crate) fn plugin_value(t: &Track, ramps: &TouchRamps, slot: u8, name: &str, lane: &AutomationLane, base: f32, at: Samples) -> (f32, u32, bool) {
    if held(t, |p| matches!(p, AutoParam::Plugin { slot: s, param } if *s == slot && param == name)) {
        return (base, 0, true);
    }
    // A device lane: today's evaluator (ADR 0058, decision 2).
    let v = lane.device_value_at(at, base);
    let key = plugin_key(slot, name);
    match ramps.weight(key, 0) {
        Some(w) => (base + (v - base) * w, ramps.left(key, 0), false),
        None => (v, 0, false),
    }
}

/// A stable, allocation-free key for a parameter (FNV-1a over its kind, index and name); never 0.
pub(crate) fn param_key(p: &AutoParam) -> u64 {
    match p {
        AutoParam::Volume => key_of(1, 0, ""),
        AutoParam::Pan(i) => key_of(2, *i, ""),
        AutoParam::Mute => key_of(3, 0, ""),
        AutoParam::SendLevel(i) => key_of(4, *i, ""),
        AutoParam::SendPan(i) => key_of(5, *i, ""),
        AutoParam::SendMute(i) => key_of(6, *i, ""),
        AutoParam::Plugin { slot, param } => plugin_key(*slot, param),
    }
}

impl TouchRamps {
    /// Test seam (feature `testing`, #742's omission controls): a ramp mid-flight in the first
    /// slot (or one sample further into it, when it already holds one).
    #[cfg(feature = "testing")]
    pub(crate) fn nudge_ramp(&mut self) {
        let s = &mut self.slots[0];
        *s = if s.key == 0 {
            Slot { key: 0x5eed, held: false, left: 300, len: 600, from: 0.0 }
        } else {
            Slot { left: s.left.saturating_sub(1), ..*s }
        };
    }

    /// Test seam (feature `testing`, #742 section 14): every slot (its key, held flag, ramp left
    /// and length; a free slot is all zero) as the next [`Self::settle`] leaves it. Every reader of
    /// a return inside a render reads after that render's settle, and the readers after a render
    /// (sends, pan) follow that render's own settle (a strip that misses a block is not routed in it),
    /// so two tables with the same settled slots give
    /// the same audio from here on: the settled form is the state. The raw count differs where a
    /// strip that missed a block (skipped, never rendered) was held by a worker through its
    /// preparation: the serial render's preparation settled the earlier render's samples, the
    /// pool's did not reach the strip, and its next settle applies them, before anything reads.
    #[cfg(feature = "testing")]
    pub(crate) fn record(&self, w: &mut transit_state_record::Writer<'_>) {
        let mut settled = *self;
        settled.settle();
        for Slot { key, held, left, len, from } in settled.slots {
            w.u64(key);
            w.bool(held);
            w.u32(left);
            w.u32(len);
            w.f64(from);
        }
    }
}

fn plugin_key(slot: u8, name: &str) -> u64 {
    key_of(7, slot, name)
}

fn key_of(kind: u8, index: u8, name: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in [kind, index].into_iter().chain(name.bytes()) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h.max(1)
}
