//! Sidechain keys (ADR 0015 slice c): the buffers an insert detects on in place of its own input.
//!
//! The plan compiler lays out one [`KeyEntry`] per keyed insert, with a buffer as wide as the
//! keyed strip. The render fills an entry from its source (a strip's tap or a bus) just before
//! the keyed strip's layer runs, when everything that source depends on has rendered, and the
//! keyed strip reads it through a shared reference: layers are disjoint, so the borrow is safe.
//! Nothing here allocates once the bank is built.
//!
//! Delay compensation (ADR 0015 section 4): at a keyed insert the key and the strip's own signal
//! must come from the same source sample time. [`KeyBank::align`] finds the difference of their
//! arrival latencies each block; a key that arrives late delays the keyed strip's input before
//! the insert ([`KeyIn`], part of the strip's latency), a key that arrives early is delayed in its
//! [`KeyEntry`]. Both are [`KeyLine`]s sized when the plan is built.
//!
//! Render workers (issue #174, ADR 0029 amendment): a keyed strip a worker renders reads its keys
//! from its job, not from the plan's bank. The callback fills the strip's entries in the bank
//! when its sources are ready, then lends their storage (buffers, delay line, scratch) to the
//! job's bank ([`KeyBank::lend`]) and takes it back when the strip comes home
//! ([`KeyBank::take_back`]): swaps of vectors, nothing allocated, and the entry's history goes
//! with it. A [`KeyIn`] has its own scratch, so its line runs wherever the strip renders.

use super::*;
use crate::heard::{HeardSum, StripHeard};

/// Where a key is taken from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyEnd {
    /// A strip, by table index: its signal after the fader, or before it for a pre-fader key.
    Strip(u16),
    /// A bus.
    Bus(BusId),
}

/// One keyed insert of a plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct KeySpec {
    /// The keyed strip's table index and track.
    pub keyed: u16,
    pub id: TrackId,
    pub slot: u16,
    pub from: KeyEnd,
    pub pre: bool,
    /// Channels of the keyed strip: the key is mapped onto them.
    pub ch: u16,
}

/// A fixed delay applied in place to a block, over a delay line sized by the plan: the same
/// history and crossfade rules as a strip's edges, so a change of delay never reads silence the
/// line never held.
pub(crate) struct KeyLine {
    line: DelayLine,
    tap: EdgeTap,
    /// What the tap executed in the line's last run (`None`: it did not step, the line idle;
    /// #614 observation, read by nothing that decides).
    seen: Option<crate::delay_line::Read>,
}

impl KeyLine {
    /// A line for `ch` channels holding delays up to `cap` samples, in blocks up to `block`.
    pub(crate) fn new(ch: usize, cap: usize, block: usize) -> Self {
        KeyLine { line: DelayLine::with_capacity(ch, cap, block), tap: EdgeTap::default(), seen: None }
    }

    /// What the tap executed in the line's last run (#614 observation): `None` when it did not step.
    pub(crate) fn executed(&self) -> Option<crate::delay_line::Read> {
        self.seen
    }

    /// The longest delay the line holds.
    pub(crate) fn cap(&self) -> usize {
        self.line.len
    }

    /// Delays the first `frames` of `buf` by `want` samples in place (`scratch` has a channel per
    /// channel of `buf`, with room for a block). With no delay and none still ringing, the block is
    /// left alone and the line goes idle. The line and its tap observe themselves in sub-block
    /// `sub` into `heard` (ADR 0072 definition 4 (a), (b)), which gains the delay the tap holds.
    pub(crate) fn apply(&mut self, want: usize, buf: &mut [Vec<f32>], scratch: &mut [Vec<f32>], frames: usize, sub: u64, heard: &mut StripHeard) {
        if want == 0 && self.tap.holds() == 0 {
            self.line.idle();
            self.seen = None;
            return;
        }
        heard.changed |= self.line.write(buf, frames, sub);
        heard.gap |= self.line.gap;
        let read = self.tap.step(want, false, &self.line, frames, sub, &mut heard.changed);
        self.seen = Some(read);
        let (from, to, done) = (read.from, read.to, read.done);
        heard.key_lines = heard.key_lines.saturating_add(self.tap.holds());
        if from == 0 && to == 0 {
            return;
        }
        self.line.read_x(from, to, done, scratch, frames);
        for (d, s) in buf.iter_mut().zip(scratch.iter()) {
            if let (Some(d), Some(s)) = (d.get_mut(..frames), s.get(..frames)) {
                d.copy_from_slice(s);
            }
        }
    }

    /// The line was not run this block: its history has a gap.
    pub(crate) fn idle(&mut self) {
        self.line.idle();
        self.seen = None;
    }

    /// Takes over `old`'s history (a plan that keeps the strip). The new line's first step is
    /// observed as a change (ADR 0072: no identity is carried across plans).
    pub(crate) fn take_history(&mut self, old: &KeyLine) {
        self.line.take_history(&old.line);
        self.tap = EdgeTap { sub: 0, ..old.tap };
    }

    /// Test seam (issue #210, #742): the line's history, its write position and its read.
    #[cfg(feature = "testing")]
    pub(crate) fn record(&self, w: &mut transit_state_record::Writer<'_>) {
        // `seen` is the write observation (#614): it changes no audio.
        let KeyLine { line, tap, seen: _ } = self;
        crate::fingerprint::line_record(line, w);
        crate::fingerprint::edge_record(tap, w);
    }

    /// Test seam (feature `testing`, #742 section 14's poison controls): `fill` over the line's
    /// contents while it is idle (not live); what `fill` changed (0 for a live line).
    #[cfg(feature = "testing")]
    pub(crate) fn poison_idle(&mut self, fill: impl Fn(&mut [Vec<f32>], usize) -> usize) -> usize {
        if self.line.live { 0 } else { fill(&mut self.line.bufs, 0) }
    }

    /// Test seam (feature `testing`, #742): the line is live and `left` finds no pattern in it
    /// (it came alive and its first write cleared the ring).
    #[cfg(feature = "testing")]
    pub(crate) fn poison_idle_reached(&self, left: impl Fn(&[Vec<f32>], usize) -> usize) -> bool {
        self.line.live && left(&self.line.bufs, 0) == 0
    }

    /// Test seam (issue #210): the line's flags and positions, readable.
    #[cfg(feature = "testing")]
    pub(crate) fn summary(&self) -> String {
        format!("{} {:?}", crate::fingerprint::line_summary(&self.line), self.tap)
    }

    /// Test view: whether the line holds history (it was written and not idled since), its write
    /// position (it moves with every block written) and how much history it holds (a reset
    /// starts it again from one block).
    #[cfg(test)]
    pub(crate) fn history(&self) -> (bool, usize, usize) {
        (self.line.live, self.line.idx, self.line.written)
    }
}

/// The delay of a keyed strip's own signal before one keyed insert (the key arrives late).
pub(crate) struct KeyIn {
    pub(crate) slot: u16,
    /// This block's delay, set by [`KeyBank::align`].
    pub(crate) want: usize,
    pub(crate) line: KeyLine,
    /// The insert ran this block.
    pub(crate) ran: bool,
    /// Scratch for the line's delayed read (channels x block): the strip's own, so the line runs
    /// the same on the callback and on a render worker.
    pub(crate) scratch: Vec<Vec<f32>>,
}

impl KeyIn {
    /// Test seam (issue #210, #742): the keyed slot, this block's delay, whether the insert ran,
    /// and the line. `scratch` is unobservable: `KeyLine::apply` writes it (`read_x`, which
    /// clears and refills every channel) before the copy back reads it; the mix-state gate's
    /// poison control witnesses it.
    #[cfg(feature = "testing")]
    pub(crate) fn record(&self, w: &mut transit_state_record::Writer<'_>) {
        let KeyIn { slot, want, line, ran, scratch: _ } = self;
        w.u16(*slot);
        w.usize(*want);
        w.bool(*ran);
        line.record(w);
    }

    pub(crate) fn new(slot: u16, ch: usize, cap: usize, block: usize) -> Self {
        KeyIn { slot, want: 0, line: KeyLine::new(ch, cap, block), ran: false, scratch: (0..ch).map(|_| Vec::with_capacity(block)).collect() }
    }
}

struct KeyEntry {
    spec: KeySpec,
    /// The entry's storage is lent to a render worker's job ([`KeyBank::lend`]).
    lent: bool,
    buf: Vec<Vec<f32>>,
    /// Delays the key when it arrives before the keyed strip's signal, by `want` this block.
    line: KeyLine,
    scratch: Vec<Vec<f32>>,
    want: usize,
    /// Frames of a key filled for a render worker's strip whose early-key delay has not run yet
    /// (0: none). The delay runs when the strip renders ([`KeyBank::apply_pending`]), so a strip
    /// taken back unrendered leaves its line neither written nor idled (#174, found by #210).
    pending: usize,
    /// What the entry's line observed (ADR 0072 definition 4), gathered after each sub-block. It
    /// goes with the line when the entry is lent.
    heard: StripHeard,
}

/// The key buffers of a plan.
#[derive(Default)]
pub(crate) struct KeyBank {
    entries: Vec<KeyEntry>,
    /// The sub-block the bank's lines run in (ADR 0072 definition 4), set by the engine before
    /// each sub-block and copied to a bank lent to.
    pub(crate) sub: u64,
}

pub(crate) struct KeyAlignment {
    pub at: usize,
    pub arrive: usize,
    pub pos: Samples,
    pub pdc: bool,
    pub duplex: bool,
    /// The block's live input was aligned with the #709 term in force.
    pub aligned: bool,
}

impl KeyBank {
    /// A bank of no entries.
    pub(crate) const EMPTY: KeyBank = KeyBank { entries: Vec::new(), sub: 0 };

    /// The entries for `specs`, each with a silent buffer of `block` frames and a delay line
    /// holding up to `cap_of(keyed strip)` samples.
    pub(crate) fn new(specs: &[KeySpec], block: usize, cap_of: impl Fn(u16) -> usize) -> Self {
        let entries = specs
            .iter()
            .map(|&spec| {
                let ch = usize::from(spec.ch).max(1);
                KeyEntry {
                    spec,
                    lent: false,
                    buf: vec![vec![0.0; block]; ch],
                    line: KeyLine::new(ch, cap_of(spec.keyed), block),
                    scratch: (0..ch).map(|_| Vec::with_capacity(block)).collect(),
                    want: 0,
                    pending: 0,
                    heard: StripHeard::default(),
                }
            })
            .collect();
        KeyBank { entries, sub: 0 }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// An empty bank with room for `n` entries lent to it ([`KeyBank::lend`]), allocated now so a
    /// lend never allocates.
    pub(crate) fn with_room(n: usize) -> Self {
        KeyBank { entries: Vec::with_capacity(n), sub: 0 }
    }

    /// Lends the storage of every entry keyed at table index `keyed` to `to` (a render worker's
    /// job), in bank order: `to` then serves those keys ([`KeyBank::get`]), this bank keeps their
    /// specs and this block's delays. False, with nothing lent, when `to` has no room for them or
    /// still holds entries. Allocation-free.
    pub(crate) fn lend(&mut self, keyed: usize, to: &mut KeyBank) -> bool {
        let n = self.entries.iter().filter(|e| usize::from(e.spec.keyed) == keyed).count();
        if !to.entries.is_empty() || to.entries.capacity() < n {
            return false;
        }
        to.sub = self.sub;
        for e in self.entries.iter_mut().filter(|e| usize::from(e.spec.keyed) == keyed && !e.lent) {
            let mut v = KeyEntry {
                spec: e.spec,
                lent: false,
                buf: Vec::new(),
                line: KeyLine { line: DelayLine::placeholder(), tap: EdgeTap::default(), seen: None },
                scratch: Vec::new(),
                want: e.want,
                pending: 0,
                heard: StripHeard::default(),
            };
            std::mem::swap(&mut e.buf, &mut v.buf);
            std::mem::swap(&mut e.line, &mut v.line);
            std::mem::swap(&mut e.scratch, &mut v.scratch);
            std::mem::swap(&mut e.pending, &mut v.pending);
            std::mem::swap(&mut e.heard, &mut v.heard);
            e.lent = true;
            to.entries.push(v);
        }
        true
    }

    /// Takes back what [`KeyBank::lend`] lent to `from` for table index `keyed`, and empties
    /// `from`. Nothing happens when nothing was lent. Allocation-free (the emptied entries hold
    /// no storage).
    pub(crate) fn take_back(&mut self, keyed: usize, from: &mut KeyBank) {
        let mut lent = from.entries.iter_mut();
        for e in self.entries.iter_mut().filter(|e| usize::from(e.spec.keyed) == keyed && e.lent) {
            let Some(v) = lent.next() else { break };
            std::mem::swap(&mut e.buf, &mut v.buf);
            std::mem::swap(&mut e.line, &mut v.line);
            std::mem::swap(&mut e.scratch, &mut v.scratch);
            std::mem::swap(&mut e.pending, &mut v.pending);
            std::mem::swap(&mut e.heard, &mut v.heard);
            e.lent = false;
        }
        from.entries.clear();
    }

    /// The strip sources of the entries keyed at table index `keyed`.
    pub(crate) fn sources_of(&self, keyed: usize) -> impl Iterator<Item = usize> + '_ {
        self.entries.iter().filter(move |e| usize::from(e.spec.keyed) == keyed).filter_map(|e| match e.spec.from {
            KeyEnd::Strip(j) => Some(usize::from(j)),
            KeyEnd::Bus(_) => None,
        })
    }

    /// Test view of the entries keyed at `keyed`: whether each line holds history and its write
    /// position, in bank order (a skipped block neither writes nor idles them).
    #[cfg(test)]
    pub(crate) fn lines_of(&self, keyed: usize) -> Vec<(bool, usize, usize)> {
        self.entries.iter().filter(|e| usize::from(e.spec.keyed) == keyed).map(|e| e.line.history()).collect()
    }

    /// Test seam (issue #210, #742 section 14): the entries keyed at `keyed`, in bank order:
    /// each one's spec (configuration), whether it is lent, its delay, its line, its pending
    /// early-key frames and, while those are pending, the key's first `pending` frames (the
    /// delay runs over them when the strip renders, `apply_pending`). The rest of `buf` and all
    /// of `scratch` are unobservable: the next fill writes `buf` before the strip reads it, and
    /// `KeyLine::apply` writes `scratch` before it reads it (the gate's poison controls).
    #[cfg(feature = "testing")]
    pub(crate) fn record_of(&self, keyed: usize, w: &mut transit_state_record::Writer<'_>) {
        for e in self.entries.iter().filter(|e| usize::from(e.spec.keyed) == keyed) {
            // `heard` is the heard position's observation (ADR 0072): it changes no audio.
            let KeyEntry { spec, lent, buf, line, scratch: _, want, pending, heard: _ } = e;
            let KeySpec { keyed, id, slot, from, pre, ch } = spec;
            w.u16(*keyed);
            w.u64(id.0);
            w.u16(*slot);
            match from {
                KeyEnd::Strip(j) => {
                    w.u8(0);
                    w.u16(*j);
                }
                KeyEnd::Bus(b) => {
                    w.u8(1);
                    w.u64(b.0);
                }
            }
            w.bool(*pre);
            w.u16(*ch);
            w.bool(*lent);
            w.usize(*want);
            line.record(w);
            w.usize(*pending);
            if *pending > 0 {
                w.usize(buf.len());
                for c in buf {
                    w.f32s(c.get(..*pending).unwrap_or(c));
                }
            }
        }
    }

    /// Test seam (feature `testing`, #742's omission controls): the first entry keyed at `keyed`
    /// gets one early-key frame pending (its key's first frame then enters the record).
    #[cfg(feature = "testing")]
    pub(crate) fn nudge_pending(&mut self, keyed: usize) -> bool {
        let Some(e) = self.entries.iter_mut().find(|e| usize::from(e.spec.keyed) == keyed && !e.lent) else { return false };
        e.pending = if e.pending == 0 { 1 } else { 0 };
        true
    }

    /// Test seam (feature `testing`, #742 section 14's poison controls): `fill` over the entries
    /// keyed at `keyed` that are home: `buf` past the pending early-key frames (`buf`), else
    /// `scratch`. Returns what `fill` changed.
    #[cfg(feature = "testing")]
    pub(crate) fn poison_of(&mut self, keyed: usize, buf: bool, fill: impl Fn(&mut [Vec<f32>], usize) -> usize) -> usize {
        let mine = self.entries.iter_mut().filter(|e| usize::from(e.spec.keyed) == keyed && !e.lent);
        mine.map(|e| if buf { fill(&mut e.buf, e.pending) } else { fill(&mut e.scratch, 0) }).sum()
    }

    /// Test seam (feature `testing`, #742 section 14's poison controls): `fill` over the idle lines
    /// of the entries keyed at `keyed` that are home ([`KeyLine::poison_idle`]).
    #[cfg(feature = "testing")]
    pub(crate) fn poison_idle_lines_of(&mut self, keyed: usize, fill: impl Fn(&mut [Vec<f32>], usize) -> usize) -> usize {
        let mine = self.entries.iter_mut().filter(|e| usize::from(e.spec.keyed) == keyed && !e.lent);
        mine.map(|e| e.line.poison_idle(&fill)).sum()
    }

    /// Test seam (feature `testing`, #742): every entry keyed at `keyed` that is home has a live
    /// line with no pattern left ([`KeyLine::poison_idle_reached`]); false when there is none.
    #[cfg(feature = "testing")]
    pub(crate) fn poison_idle_lines_reached(&self, keyed: usize, left: impl Fn(&[Vec<f32>], usize) -> usize) -> bool {
        let mut mine = self.entries.iter().filter(|e| usize::from(e.spec.keyed) == keyed && !e.lent).peekable();
        mine.peek().is_some() && mine.all(|e| e.line.poison_idle_reached(&left))
    }

    /// Test seam (feature `testing`, #742): what [`KeyBank::poison_of`]'s pattern left, by `left`.
    #[cfg(feature = "testing")]
    pub(crate) fn poison_left_of(&self, keyed: usize, buf: bool, left: impl Fn(&[Vec<f32>], usize) -> usize) -> usize {
        let mine = self.entries.iter().filter(|e| usize::from(e.spec.keyed) == keyed && !e.lent);
        mine.map(|e| if buf { left(&e.buf, e.pending) } else { left(&e.scratch, 0) }).sum()
    }

    /// Test seam (issue #210 review): an entry keyed at `keyed` holds a key whose early-key delay
    /// has not run (filled for a render that has not happened).
    #[cfg(feature = "testing")]
    pub(crate) fn any_pending(&self, keyed: usize) -> bool {
        self.entries.iter().any(|e| usize::from(e.spec.keyed) == keyed && !e.lent && e.pending > 0)
    }

    /// Test seam (issue #210): the entries keyed at `keyed`, readable.
    #[cfg(feature = "testing")]
    pub(crate) fn summary_of(&self, keyed: usize) -> Vec<String> {
        let mine = self.entries.iter().filter(|e| usize::from(e.spec.keyed) == keyed && !e.lent);
        mine.map(|e| format!("key entry (slot {}): want {}, {}", e.spec.slot, e.want, e.line.summary())).collect()
    }

    /// Delay compensation for the keys of the strip at table index `at` (`t`'s): sets the delay
    /// of each key and of the strip's input before each keyed insert, and the strip's latency
    /// with them. `arrive` is the latency the strip's input arrives with; `source` gives the
    /// latency a key arrives with (its source's output). With `pdc` off nothing is delayed.
    /// `duplex`: the device has live input, so the strip's hardware inserts run and add their round trip.
    /// Returns the longest delay a line could not hold (0: none).
    ///
    /// `s` is the plan's session: a rack's macro lanes give the same parameter values here as in
    /// the strip's processing, so a parameter is not set twice a block.
    pub(crate) fn align(&mut self, s: &Session, t: &Track, st: &mut Strip, alignment: KeyAlignment, source: &dyn Fn(&KeySpec) -> usize) -> usize {
        let KeyAlignment { at, arrive, pos, pdc, duplex, aligned } = alignment;
        for k in st.key_in.iter_mut() {
            k.want = 0;
        }
        for e in self.entries.iter_mut().filter(|e| usize::from(e.spec.keyed) == at) {
            e.want = 0;
        }
        // A frozen track reports the latency of the chain its render replaces (`frozen_latency`): the
        // forward pass reads `st.latency`, so dropping it here made a frozen key source arrive early.
        // The MIDI effect chain's provisioned latency delays the strip's signal like the
        // instrument's own (ADR 0057, decision 7), so the keyed insert meets its key with it.
        // Each term observes the figure counted here (ADR 0072 definition 4 (c)).
        st.heard.terms = 0;
        let mut own = crate::head_latency(t, st, duplex, aligned).saturating_add(crate::strip::midi_latency(st));
        let mut short = 0usize;
        for (i, ins) in t.mixer.inserts.iter().enumerate() {
            // A hardware insert has no plug-in: its round trip is the latency before the next slot.
            if let Some(l) = crate::hardware::slot_latency(ins, &mut st.hw, i, duplex, aligned, &mut st.heard) {
                own = own.saturating_add(l);
                continue;
            }
            let (Some(ins), Some(Some(slot))) = (ins, st.plugins.get_mut(i)) else { continue };
            if !ins.active || (ins.bypass || st.mode_bypass.get(i).copied().unwrap_or(false)) || slot.failed {
                slot.counted.see(0, &mut st.heard);
                continue;
            }
            // Block-start values only: processing sends the breakpoints inside the block.
            apply_params(Some(s), slot, ins, t, &st.touch, i, pos, 0);
            if pdc
                && ins.key.is_some()
                && let Some(e) = self.entries.iter_mut().find(|e| e.spec.id == t.id && usize::from(e.spec.slot) == i)
                && let Some(k) = st.key_in.iter_mut().find(|k| usize::from(k.slot) == i)
            {
                let key_at = source(&e.spec).min(MAX_LATENCY);
                let here = arrive.saturating_add(own);
                if key_at > here {
                    // The key is late: the signal waits for it.
                    let d = key_at - here;
                    if d > k.line.cap() {
                        short = short.max(d);
                        // A clamped read (ADR 0072 definition 4 (a)).
                        st.heard.changed = true;
                    }
                    k.want = d.min(k.line.cap());
                    own = own.saturating_add(k.want);
                } else {
                    // The key is early: it waits for the signal.
                    let d = here - key_at;
                    if d > e.line.cap() {
                        short = short.max(d);
                        e.heard.changed = true;
                    }
                    e.want = d.min(e.line.cap());
                }
            }
            own = own.saturating_add(slot.counted.see(slot.plugin.latency(), &mut st.heard));
        }
        st.latency = own.min(MAX_LATENCY);
        short
    }

    /// The key of track `id`'s insert in `slot`, as last filled.
    pub(crate) fn get(&self, id: TrackId, slot: usize) -> Option<&[Vec<f32>]> {
        self.entries.iter().find(|e| e.spec.id == id && usize::from(e.spec.slot) == slot).map(|e| e.buf.as_slice())
    }

    /// Fills the keys of the strips with table index in `keyed` from `strip` (the strips rendered
    /// so far, by table index) and `busses`, over `frames` samples. A source that has not rendered
    /// (`strip` gives none) fills silence. An entry lent to a render worker's job is left alone.
    pub(crate) fn fill<'a>(&mut self, keyed: std::ops::Range<usize>, strip: impl Fn(usize) -> Option<&'a Strip>, busses: &BusTable, frames: usize) {
        let sub = self.sub;
        for e in self.entries.iter_mut().filter(|e| keyed.contains(&usize::from(e.spec.keyed)) && !e.lent) {
            let src: Option<&[Vec<f32>]> = match e.spec.from {
                KeyEnd::Strip(i) => strip(usize::from(i)).map(|st| if e.spec.pre { st.pre.as_slice() } else { st.buf.as_slice() }),
                KeyEnd::Bus(b) => busses.bus(b).map(|b| b.buf.as_slice()),
            };
            transit_dsp::map_key_channels(src.unwrap_or(&[]), &mut e.buf, 0, frames);
            e.heard.key_lines = 0;
            e.line.apply(e.want, &mut e.buf, &mut e.scratch, frames, sub, &mut e.heard);
            e.pending = 0;
        }
    }

    /// [`KeyBank::fill`] for a strip a render worker may render: the keys are copied from their
    /// sources now (the callback's only chance to read them), but the early-key delay is left
    /// pending until the strip actually renders ([`KeyBank::apply_pending`], in the job's bank on
    /// a worker or inline, in this bank on the callback). A strip taken back unrendered keeps its
    /// line exactly as it was. The next fill replaces a pending key that never ran.
    pub(crate) fn fill_deferred<'a>(
        &mut self,
        keyed: std::ops::Range<usize>,
        strip: impl Fn(usize) -> Option<&'a Strip>,
        busses: &BusTable,
        frames: usize,
    ) {
        for e in self.entries.iter_mut().filter(|e| keyed.contains(&usize::from(e.spec.keyed)) && !e.lent) {
            let src: Option<&[Vec<f32>]> = match e.spec.from {
                KeyEnd::Strip(i) => strip(usize::from(i)).map(|st| if e.spec.pre { st.pre.as_slice() } else { st.buf.as_slice() }),
                KeyEnd::Bus(b) => busses.bus(b).map(|b| b.buf.as_slice()),
            };
            transit_dsp::map_key_channels(src.unwrap_or(&[]), &mut e.buf, 0, frames);
            e.pending = frames;
        }
    }

    /// Forgets the pending early-key frames of every entry that is home, after the strip graph's
    /// drive: by then every strip that rendered this block took its pending frames (on the
    /// callback, `apply_pending` in `render_here`; on a worker, the job's own `apply_pending`
    /// before the render, whose bank comes home with `take_back`), so what is left was filled for
    /// a render that never happened (taken back `Unstarted`, faulted, or a protocol fault: a send
    /// that failed, a lend that could not be made, a job that never rendered). Every later read of
    /// `pending` or of `buf` (an `apply_pending`, a lend, a keyed insert's `get`) follows a new
    /// fill of the strip's keys in the block that renders it, which overwrites both, so this
    /// changes no output; it keeps the state canonical (a strip that missed the block holds what
    /// one never sent holds; #742 section 14). Lent entries are a worker's and are left alone. A
    /// plain store per entry: allocation-free, lock-free.
    pub(crate) fn forget_home_pending(&mut self) {
        for e in self.entries.iter_mut().filter(|e| !e.lent) {
            e.pending = 0;
        }
    }

    /// Runs the early-key delay of every entry still pending (keyed at `keyed`, or all for
    /// `None`), once, as the strip renders. Nothing for an entry that is not pending.
    /// Allocation-free.
    pub(crate) fn apply_pending(&mut self, keyed: Option<usize>) {
        let sub = self.sub;
        for e in self.entries.iter_mut().filter(|e| e.pending > 0 && !e.lent && keyed.is_none_or(|k| usize::from(e.spec.keyed) == k)) {
            let frames = std::mem::take(&mut e.pending);
            e.heard.key_lines = 0;
            e.line.apply(e.want, &mut e.buf, &mut e.scratch, frames, sub, &mut e.heard);
        }
    }

    /// Audio thread, after each sub-block: the entries' observations (ADR 0072 definition 4), one OR
    /// and one addition per entry. The entries live outside the strips, so they are gathered here,
    /// beside the strips' gather in `observe_raw`.
    pub(crate) fn gather_heard(&mut self, sum: &mut HeardSum) {
        for e in &mut self.entries {
            sum.add(e.heard.take());
        }
    }
}
