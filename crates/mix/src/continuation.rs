//! The audio continuation across a tempo re-anchor (ADR 0066 sections 2 and 7).
//!
//! A re-anchor moves the render position from R to R' (rule 1.1), so material that runs in time
//! would jump by the playhead's move. Two things keep it unbroken until the next clearing change:
//!
//! - **A track on the samples timebase** keeps a time offset: each re-anchor adds R - R', and the
//!   strip reads its material (its clips with their fades and envelopes, its disk cues, its
//!   automation, a samples-timebase MIDI track's clip events) at the render position plus the
//!   offset. Plug-ins still get the song's transport at the render position ([`transport_at`]).
//! - **A track on the ticks timebase** continues each unfollowing audio clip sounding at R (every
//!   audio clip, until clips can follow tempo, ADR 0063; a time-locked one included) with an
//!   [`Entry`]: the clip's stream map, length and fades as the plan the entry was made under held
//!   them, its read point continuous through every later re-anchor and advancing one sample per
//!   rendered sample, its static gain and envelope read from the plan in force at the same source
//!   position. An entry ends at its copied length, at the first sample where the plan in force
//!   places another clip of the track's active playlist (the clips with entries aside), or when its
//!   clip leaves the active playlist. From an entry's creation its clip is suppressed for the
//!   ordinary renderer (neither rendered nor cued) until the next clearing change.
//!
//! Every offset, entry and suppression is cleared by a Start, Locate, Wrap, Stop, End or count-in
//! park (the mix's seek branch, a strip's pending seek, the render reset) and by a recording latch
//! ([`MixEngine::clear_continuation`]); never by a Tempo, Rate, Loop, Basis or Span change. A
//! track whose timebase changes in an adopted plan is cleared at that adoption.
//!
//! Storage: the offset and the [`ENTRIES`] entry slots are scalars in the track's [`Strip`] (moved with it
//! across plans); the suppression flags are a per-plan shell, one flag per clip of the track's
//! active playlist, made with every plan on the control thread ([`Continuations::prepare`]) and
//! swapped into the strip at adoption, flags carried by clip identity ([`Continuations::adopt`]);
//! the displaced shells return in the envelope. Written only at adoption or by the strip's own
//! render. Real-time: no allocation, no lock; the work per adoption is bounded by the tracks' clips,
//! per block by [`ENTRIES`] entries and a binary search per overlapping clip.

use super::*;
use crate::clips::ClipRead;
use transit_model::disk::StreamMap;
use transit_model::{ClipId, Fade};

/// Finds a clip of one plan's playlist in another plan's by identity without a scan per clip (ADR
/// 0066 section 7: the work per adoption bounded by the track's clips). Two plans' playlists keep
/// their order (a tempo edit's retime moves clips but keeps the playlist sorted and free of
/// overlap), so clip `i` of one is first looked for at `i` moved by the shift the last find saw;
/// only a miss scans, and a hit after a scan sets the new shift. Callers that walk a playlist in
/// order therefore make O(n) comparisons for a playlist of n clips when the order is unchanged, and
/// O(n) more for each place where the shift changes (a clip inserted or removed) or a clip the
/// other plan lacks.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ClipFinder {
    shift: isize,
}

impl ClipFinder {
    /// Clip `id` in `clips`, where clip `i` of the other playlist sat: its index there and the clip.
    pub(crate) fn find<'a>(&mut self, clips: &'a [Clip], i: usize, id: ClipId) -> Option<(usize, &'a Clip)> {
        if let Some(j) = i.checked_add_signed(self.shift)
            && let Some(c) = clips.get(j)
        {
            find_step();
            if c.id == id {
                return Some((j, c));
            }
        }
        let found = clips.iter().enumerate().find(|(_, c)| {
            find_step();
            c.id == id
        });
        if let Some((j, _)) = found {
            self.shift = j as isize - i as isize;
        }
        found
    }
}

#[cfg(test)]
thread_local! {
    /// The clip comparisons [`ClipFinder::find`] made on this thread (the step count the adoption
    /// bound tests read).
    pub(crate) static FIND_STEPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The clip comparisons [`ClipFinder::find`] makes on this thread while `f` runs.
#[cfg(test)]
pub(crate) fn find_steps(f: impl FnOnce()) -> u64 {
    let before = FIND_STEPS.with(std::cell::Cell::get);
    f();
    FIND_STEPS.with(std::cell::Cell::get) - before
}

#[inline]
fn find_step() {
    #[cfg(test)]
    FIND_STEPS.with(|s| s.set(s.get() + 1));
}

/// One continued clip (section 7).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Entry {
    pub(crate) id: ClipId,
    /// Its clip's index in the active playlist of the plan in force (set at creation and at every
    /// adoption's refresh), so the per-block render finds the clip in one comparison.
    pub(crate) index: usize,
    /// Where its clip time 0 lies on the timeline under the plan in force: each re-anchor moves it
    /// with the render position, so the read point is continuous.
    pub(crate) start: Samples,
    /// The clip's mapping of clip time to its source, and its length, as the creating plan held it.
    pub(crate) map: StreamMap,
    pub(crate) fade_in: Fade,
    pub(crate) fade_out: Fade,
    /// The first sample at or after the last adoption's position at which the plan in force places
    /// another clip of the track's active playlist: the entry stops there.
    pub(crate) until: Samples,
    /// How much later the entry's clip time is than the plan in force's clip at the same source
    /// position (where that clip's gain envelope is read).
    pub(crate) shift: Samples,
    /// The clips the creating plan's playlist sounded at the boundary with it: layers, never its
    /// next clip ([`next_clip`]).
    pub(crate) layers: Layers,
}

impl Entry {
    /// Where the entry stops: its copied length, or the next clip.
    fn end(&self) -> Samples {
        self.start.saturating_add(self.map.length).min(self.until)
    }
}

/// One flag per clip of a ticks-timebase track's active playlist: the clips the ordinary renderer
/// neither renders nor cues (section 7).
#[derive(Debug, Default)]
pub(crate) struct Suppression {
    /// The playlist's clip ids, sorted.
    ids: Box<[ClipId]>,
    on: Box<[bool]>,
    any: bool,
}

impl Suppression {
    /// The empty suppression of `t` (control thread, with the plan): a flag per clip on a
    /// ticks-timebase track, none on a samples-timebase one (its clips are never continued).
    fn prepare(t: &Track) -> Self {
        if !t.ticks_timebase {
            return Self::default();
        }
        let mut ids: Vec<ClipId> = t.clips().iter().map(|c| c.id).collect();
        ids.sort_unstable();
        ids.dedup();
        let on = vec![false; ids.len()].into_boxed_slice();
        Self { ids: ids.into_boxed_slice(), on, any: false }
    }

    pub(crate) fn is_on(&self, id: ClipId) -> bool {
        self.any && self.ids.binary_search(&id).ok().and_then(|i| self.on.get(i)).copied().unwrap_or(false)
    }

    fn set(&mut self, id: ClipId) {
        if let Ok(i) = self.ids.binary_search(&id)
            && let Some(f) = self.on.get_mut(i)
        {
            *f = true;
            self.any = true;
        }
    }

    fn clear(&mut self) {
        if self.any {
            self.on.iter_mut().for_each(|f| *f = false);
            self.any = false;
        }
    }

    /// The flags of the clips `shell` (the adopted plan's) still holds.
    fn carry_into(&self, shell: &mut Suppression) {
        shell.clear();
        if !self.any {
            return;
        }
        for (id, _) in self.ids.iter().zip(self.on.iter()).filter(|(_, on)| **on) {
            shell.set(*id);
        }
    }
}

/// The most clips one track continues at once (ADR 0066 section 7): its audio entries, and the
/// time-locked MIDI clips one consumer continues ([`crate::midi_own`]). Two sound inside a
/// crossfade; a stack of layered takes or doubled parts on one track adds a few more (an entry keeps
/// up to [`LAYERS`] of them apart from its next-clip rule); eight covers a crossfade into a
/// four-layer stack with room to spare, at a few kilobytes per strip, allocated with the strip, and
/// a loop over eight slots per block. A clip sounding at a re-anchor beyond them is not continued:
/// it plays on as the adopted plan places it (it jumps within its own content), and it is counted
/// ([`continuation_overflow_total`]), never silent.
pub(crate) const ENTRIES: usize = 8;

/// Clips that sounded at a re-anchor but found no free entry slot ([`ENTRIES`]), since the process
/// started: the reported count of continuations not made.
static CONTINUATION_OVERFLOW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Counts `n` clips not continued for lack of a slot (audio thread: one relaxed atomic add).
pub(crate) fn count_overflow(n: u64) {
    if n > 0 {
        CONTINUATION_OVERFLOW.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Clips (audio and time-locked MIDI) that sounded at a tempo re-anchor beyond the [`ENTRIES`] a
/// track continues, and so played on at their retimed place, since the process started.
#[must_use]
pub fn continuation_overflow_total() -> u64 {
    CONTINUATION_OVERFLOW.load(std::sync::atomic::Ordering::Relaxed)
}

/// A strip's continuation state (see the module docs).
#[derive(Debug, Default)]
pub(crate) struct Continuation {
    /// A samples-timebase track's time offset: added to the render position where the strip reads
    /// its material. 0 on a ticks-timebase track.
    pub(crate) offset: Samples,
    /// A ticks-timebase track's continued clips (two sound inside a crossfade; at most [`ENTRIES`]).
    pub(crate) entries: [Option<Entry>; ENTRIES],
    pub(crate) suppressed: Suppression,
    /// The strip's own history of its source positions (ADR 0058 #614, P.4 and P.7). Kept by
    /// [`Continuation::clear`] (the jump it makes is a piece the next block pushes); cleared at Stop
    /// and panic.
    pub(crate) src: crate::read_pos::Source,
}

impl Continuation {
    /// Where the strip reads its material for a block at render position `pos`.
    #[inline]
    pub(crate) fn material(&self, pos: Samples) -> Samples {
        pos.saturating_add(self.offset)
    }

    /// A clearing change: every offset, entry and suppression goes (the flags' storage stays).
    pub(crate) fn clear(&mut self) {
        self.offset = 0;
        self.entries = [None; ENTRIES];
        self.suppressed.clear();
    }

    /// Inside the adoption that re-anchors (ADR 0066 section 7), after [`Continuations::adopt`]:
    /// `old` played up to `was`, and the adopted plan plays `t` on from `at`. A samples-
    /// timebase track's offset grows by `was - at`; on a ticks-timebase track every entry keeps its
    /// read point, and each unfollowing audio clip sounding at `was` under `old` that has none (and
    /// is not suppressed) gets one while a slot is free, copied from `old`'s clip, and is suppressed;
    /// one beyond the free slots is counted ([`count_overflow`]) and plays on as the new plan places it.
    pub(crate) fn re_anchor(&mut self, old: &Session, t: &Track, was: Samples, at: Samples) {
        if !t.ticks_timebase {
            self.offset = self.offset.saturating_add(was.saturating_sub(at));
            return;
        }
        // An edit after the playhead moves nothing (rule 1.5): today's behavior, so no clip is
        // continued or suppressed, and a later edit of a sounding clip is heard at once.
        if was == at {
            return;
        }
        // The strip's lanes move to the new map: its history is cleared (ADR 0058 #614, P.7); its reads
        // then run on in beats, and the interface moves the lane's run (P.8).
        self.src.re_anchored();
        let delta = at.saturating_sub(was);
        for e in self.entries.iter_mut().flatten() {
            e.start = e.start.saturating_add(delta);
        }
        if let Some(ot) = old.track(t.id) {
            let mut finder = ClipFinder::default();
            let mut made = [false; ENTRIES];
            for (i, c) in ot.clips().iter().enumerate() {
                let sounding = !c.muted && c.is_audio() && c.start <= was && was < c.end();
                if !sounding || self.suppressed.is_on(c.id) || self.entries.iter().flatten().any(|e| e.id == c.id) {
                    continue;
                }
                // A clip the adopted plan no longer holds is not continued (its entry would end now).
                let Some((index, _)) = finder.find(t.clips(), i, c.id) else { continue };
                let Some(map) = StreamMap::of(c) else { continue };
                let Some(free) = self.entries.iter().position(Option::is_none) else {
                    count_overflow(1);
                    continue;
                };
                let start = at.saturating_sub(was.saturating_sub(c.start));
                if let (Some(slot), Some(m)) = (self.entries.get_mut(free), made.get_mut(free)) {
                    *slot = Some(Entry {
                        id: c.id,
                        index,
                        start,
                        map,
                        fade_in: c.fade_in,
                        fade_out: c.fade_out,
                        until: Samples::MAX,
                        shift: 0,
                        layers: [None; LAYERS],
                    });
                    *m = true;
                }
                self.suppressed.set(c.id);
            }
            // The layers of each new entry: the clips sounding with it at the boundary that are not
            // continued themselves (those are `held` by the next-clip rule already), so the few
            // [`LAYERS`] slots go to the clips beyond the entry capacity.
            let held = self.entries.map(|e| e.map(|e| e.id));
            for (slot, _) in self.entries.iter_mut().zip(made).filter(|(_, m)| *m) {
                if let Some(e) = slot {
                    e.layers = layers_of(old, ot.clips(), e.id, |x| x.start <= was && was < x.end() && !held.contains(&Some(x.id)));
                }
            }
        }
        self.refresh(t, at);
    }

    /// Each entry against the plan in force (its track `t`) from position `at`: an entry whose clip left the
    /// track's active playlist ends; the others take the first sample at or after `at` at which `s`
    /// places another clip (the clips with entries and muted clips aside) and their envelope shift.
    fn refresh(&mut self, t: &Track, at: Samples) {
        let held = self.entries.map(|e| e.map(|e| e.id));
        for slot in self.entries.iter_mut() {
            let Some(e) = slot.as_mut() else { continue };
            let Some((index, clip)) = ClipFinder::default().find(t.clips(), e.index, e.id) else {
                *slot = None;
                continue;
            };
            e.index = index;
            e.shift = env_shift(&e.map, clip);
            e.until = next_clip(t.clips(), &held, &e.layers, at);
        }
    }

    /// Renders the entries into `strip`'s buffer for the block at `pos` (ticks timebase, so the
    /// render position) and drops those that have ended.
    pub(crate) fn render_entries(s: &Session, t: &Track, strip: &mut Strip, pos: Samples, frames: usize, gains: &crate::compile::GainIndexes) {
        for i in 0..strip.cont.entries.len() {
            let Some(e) = strip.cont.entries.get(i).copied().flatten() else { continue };
            if pos >= e.end() {
                if let Some(slot) = strip.cont.entries.get_mut(i) {
                    *slot = None;
                }
                continue;
            }
            // The index is the plan in force's (every adoption refreshes it), so this is one
            // comparison per entry and block; the scan behind it is a guard.
            let Some((_, clip)) = ClipFinder::default().find(t.clips(), e.index, e.id) else { continue };
            if clip.muted {
                continue;
            }
            let read = ClipRead { clip, start: e.start, map: e.map, fade_in: e.fade_in, fade_out: e.fade_out, env_shift: Some(e.shift) };
            let n = usize::try_from(e.until.saturating_sub(pos)).unwrap_or(frames).min(frames);
            crate::clips::render_read_fx(s, strip, &read, pos, n, crate::clips::envelope_index(gains, t, clip));
        }
    }
}

/// Where a continued clip stops for the next clip (section 7): the first sample at or after `at` at
/// which `clips` (a track's active playlist under the plan in force) places a clip that is not muted,
/// not one of the continued ones (`held`, a crossfade's partner) and not one of the entry's layers
/// (`layers`: clips the creating plan sounded at the boundary with it, which play on with it and
/// never end it); `Samples::MAX` when none does. A clip that begins after the boundary ends an entry;
/// one the new plan places under the playhead that was not sounding at the boundary (a time-locked
/// clip a slowdown moved the playhead past the start of) ends it at once. Shared by the audio
/// entries and the time-locked MIDI clip entries ([`crate::midi_entry`]).
pub(crate) fn next_clip(clips: &[Clip], held: &[Option<ClipId>], layers: &Layers, at: Samples) -> Samples {
    clips
        .iter()
        .filter(|c| !c.muted && !held.contains(&Some(c.id)) && !layers.iter().flatten().any(|l| l.0 == c.id) && c.end() > at)
        .map(|c| c.start.max(at))
        .min()
        .unwrap_or(Samples::MAX)
}

/// The most layers an entry keeps apart from the next-clip rule; a clip beyond them that sounded
/// at the boundary is taken as a next clip (the entry ends at once, as before layers were kept).
pub(crate) const LAYERS: usize = 4;

/// The clips layered with a continued clip ([`next_clip`]): each one's id and its placement when it
/// was taken as a layer ([`placement`]).
pub(crate) type Layers = [Option<(ClipId, Samples)>; LAYERS];

/// Where `s` places `c` in the clip's own coordinate: its start tick, or its start sample for a
/// time-locked clip (which a retime leaves in place). A retime keeps it; an edit that moves the
/// clip changes it.
fn placement(s: &Session, c: &Clip) -> Samples {
    if c.time_locked { c.start } else { s.tempo.samples_to_ticks(c.start, s.sample_rate) }
}

/// The layers of the continued clip `skip`: the first [`LAYERS`] other clips of `clips` (the
/// creating plan `s`'s playlist) that are not muted and that `sounding` holds (sounding at the
/// boundary). One pass over the playlist, at adoption.
pub(crate) fn layers_of(s: &Session, clips: &[Clip], skip: ClipId, sounding: impl Fn(&Clip) -> bool) -> Layers {
    let mut out = [None; LAYERS];
    for (slot, c) in out.iter_mut().zip(clips.iter().filter(|c| c.id != skip && !c.muted && sounding(c))) {
        *slot = Some((c.id, placement(s, c)));
    }
    out
}

/// At an adoption after the entry's creation (`s` the adopted plan, `clips` the track's active
/// playlist, `at` the clip-time position the next block continues from): a layer an edit moved
/// stays a layer only while it still sounds at `at`; one moved off the playhead (or gone) is a
/// layer no longer, so a later start of it is the entry's next clip. A layer the edit left in place
/// stays one (a retime does not move it). Bounded: one scan of the playlist per layer.
pub(crate) fn revalidate_layers(s: &Session, clips: &[Clip], layers: &mut Layers, at: Samples) {
    for layer in layers.iter_mut() {
        let Some((id, was)) = *layer else { continue };
        *layer = clips.iter().find(|c| c.id == id).and_then(|c| {
            let now = placement(s, c);
            (now == was || (c.start <= at && at < c.end())).then_some((id, now))
        });
    }
}

/// How much later clip time `map` reads a source position than `clip` does (ADR 0056 decision 5:
/// source frame `offset` at clip time `anchor`, the clip time around it at the rate). Exact at
/// equal rates; a slip at another rate rounds to the sample.
fn env_shift(map: &StreamMap, clip: &Clip) -> Samples {
    let Some(now) = StreamMap::of(clip) else { return 0 };
    let q = map.rate();
    let slip = now.offset.saturating_sub(map.offset) as f64 / if q > 0.0 { q } else { 1.0 };
    map.anchor.saturating_sub(now.anchor).saturating_add(if slip.is_finite() { slip.round() as Samples } else { 0 })
}

/// Each track's suppression shell of a prepared plan, sorted by track (control thread, with every
/// plan); adoption swaps them into the strips.
#[derive(Default)]
pub(crate) struct Continuations {
    pub(crate) strips: Box<[(TrackId, Suppression)]>,
}

impl Continuations {
    pub(crate) fn prepare(s: &Session) -> Self {
        let mut v: Vec<(TrackId, Suppression)> = s.tracks.iter().map(|t| (t.id, Suppression::prepare(t))).collect();
        v.sort_unstable_by_key(|(id, _)| *id);
        Self { strips: v.into_boxed_slice() }
    }

    /// Adoption (audio thread, every strip settled): a strip whose track left the plan or changed
    /// its timebase is cleared; each strip takes its shell, the flags of the clips it still holds
    /// carried; the entries are refreshed against `new` from `at`, the position the next block
    /// continues from. The displaced shells come back in `self`.
    pub(crate) fn adopt(&mut self, strips: &mut [Strip], old: &Session, new: &Session, at: Samples) {
        for st in strips.iter_mut() {
            let nt = new.track(st.id);
            let same = matches!((old.track(st.id), nt), (Some(o), Some(n)) if o.ticks_timebase == n.ticks_timebase);
            if !same {
                clear_jumping(st);
            }
            match self.strips.binary_search_by_key(&st.id, |(id, _)| *id) {
                Ok(i) => {
                    if let Some((_, shell)) = self.strips.get_mut(i) {
                        st.cont.suppressed.carry_into(shell);
                        std::mem::swap(&mut st.cont.suppressed, shell);
                    }
                }
                Err(_) => st.cont.suppressed.clear(),
            }
            if let Some(nt) = nt
                && st.cont.entries.iter().any(Option::is_some)
            {
                for e in st.cont.entries.iter_mut().flatten() {
                    revalidate_layers(new, nt.clips(), &mut e.layers, at);
                }
                st.cont.refresh(nt, at);
            }
        }
    }
}

impl MixEngine {
    /// Audio thread, inside the adoption that re-anchors the transport (ADR 0066 rule 1.1 and
    /// sections 2, 3 and 7), after [`MixEngine::adopt_plan`]: the old plan's `old` session played up
    /// to `was`, and the next block starts at `at` under the adopted plan. The boundary is a
    /// continuation, not a seek: nothing the clips sound is released there; every ticks-timebase
    /// MIDI track whose clip events change side takes cursors; a samples-timebase track's offset
    /// grows by `was - at` (its external MIDI output's copy too); each unfollowing audio clip
    /// sounding at `was` on a ticks-timebase track is continued.
    pub fn re_anchor(&mut self, old: &Session, was: Samples, at: Samples) {
        self.re_anchor_midi(old, was, at);
        let Some(plan) = self.plan.as_deref_mut() else { return };
        let new = &*plan.session;
        for st in plan.tables.strips.iter_mut() {
            if let Some(t) = new.track(st.id) {
                st.cont.re_anchor(old, t, was, at);
            }
        }
    }

    /// The time offset `track`'s strip reads its material at (ADR 0066 section 2), for tests.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn continuation_offset(&self, track: TrackId) -> Option<Samples> {
        self.plan.as_deref()?.tables.strips.iter().find(|st| st.id == track).map(|st| st.cont.offset)
    }

    /// The clips `track`'s strip continues (ADR 0066 section 7), for tests.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn continued_clips(&self, track: TrackId) -> [Option<ClipId>; ENTRIES] {
        let st = self.plan.as_deref().and_then(|p| p.tables.strips.iter().find(|st| st.id == track));
        st.map_or([None; ENTRIES], |st| st.cont.entries.map(|e| e.map(|e| e.id)))
    }
}

/// A recording latch on a strip (ADR 0066 sections 5 and 7): its ownership and continuation go. A
/// samples-timebase track that sat offset jumps ([`clear_jumping`]). A track whose cursors were in
/// force may owe offs they would have sent, which the walk without them will not send (their notes'
/// offs placed before the next block): at the next block exactly the clip notes the track no longer
/// sounds across that block's start are released (the #556 edit release, against the cleared
/// ownership) and its controllers chased (a controller backlog is not lost); a note it still
/// sounds, on that track or any other, keeps sounding, so a punch-in cuts no held pad.
pub(crate) fn clear_latched(st: &mut Strip) {
    let held = st.own.holding();
    st.own.clear();
    if held && st.cont.offset == 0 {
        st.edited = true;
        st.chase = true;
    }
    clear_jumping(st);
}

/// A clearing change on a strip that held an offset: what a samples-timebase MIDI track's clips
/// sound was placed by the offset, so its clip notes are released and its controllers chased, as
/// at a seek. Then everything goes.
pub(crate) fn clear_jumping(st: &mut Strip) {
    if st.cont.offset != 0 {
        if let Some(i) = &mut st.instrument {
            match i.events.as_deref_mut() {
                Some(e) => e.release_clips(&mut *i.plugin),
                None => i.plugin.all_notes_off(),
            }
        }
        st.chase = true;
    }
    st.cont.clear();
}

#[cfg(test)]
#[path = "continuation_tests.rs"]
mod tests;
