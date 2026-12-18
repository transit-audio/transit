//! Boundary ownership of a track's MIDI clip events across a tempo re-anchor (ADR 0066 section 3).
//!
//! Clip scheduling is stateless: each block sends the events the plan in force places in it. A
//! re-anchor moves the render position (rule 1.1), so an event the old plan placed just before the
//! boundary can land after it under the new plan (it would be sent twice) and one the old plan
//! placed after it can land before the new block (never sent: a note held); with a MIDI Track
//! Offset whole spans change side. While a track holds cursors, a clip's events are owned by its
//! cursor instead: every event at or below the cursor in clip order ([`ClipKey`]) was sent, and
//! every other one is sent once: at its offset when the plan in force places it in the block, at the
//! block's first frame when it places it before the block (owed), in the original order, within
//! ADR 0057's event bound ([`EventWindow`]), the track's later events waiting behind a backlog. A
//! note owed whole (its on and off both owed) is sent too: on, then off, at the block's first frame
//! (ADR 0066 section 3, item 18 as changed 2026-12-11), so a one-shot the re-anchor jumped over
//! still sounds.
//!
//! Cursors are set inside the adoption that re-anchors ([`MixEngine::re_anchor`]), only on a
//! track where some clip's events change side; carried across later adoptions by clip identity (a
//! clip edited or removed meanwhile retires its cursor: its backlog is discarded, its held pedals
//! are released and the #556 edit release ends its notes); dropped once nothing is owed, nothing
//! sent lies ahead of the render position and a window has passed since the last owed event (so
//! the events after a backlog are counted in the window too); cleared by a jump, a Stop or a
//! recording latch.
//!
//! Storage: one [`MidiOwnership`] per consumer of a track's clip events: the instrument path's
//! (with its MIDI effect chain, and a rack member's view of its rack's clips) in the track's strip,
//! the external output's in the active plan. Each holds one cursor slot per clip of the track's
//! active playlist and of its rack, made with every plan (structural or not) from the plan's own
//! session, so the audio thread never allocates. Real-time: no allocation, no lock; the work per
//! block is bounded by the clips' events in the spans walked.

use super::*;
use crate::continuation::{ClipFinder, layers_of, next_clip, revalidate_layers};
use crate::midi::{
    ClipEvent, Destination, RANK_LAST, Rtp, Seed, grid_start, midi_loop_frame, midi_offset, note_spans, pedal_slot_cc, pedal_state_before,
    played_note, visit_clip,
};
use crate::midi_entry::MidiEntry;
use transit_model::ClipId;

/// Events a window of [`WINDOW`] frames may carry at most (ADR 0057).
const WINDOW_EVENTS: usize = crate::midi_fx::MIDI_FX_BLOCK;
/// Non-release events among them at most (ADR 0057).
const WINDOW_NON_RELEASE: usize = crate::midi_fx::MIDI_FX_NON_RELEASE;
/// The frames of ADR 0057's window.
const WINDOW: u64 = 512;
/// The window's buckets: each counts the events of 32 frames, and the window is read over the
/// buckets that touch its 512 frames (at most 31 frames more, so the bound is never exceeded).
const BUCKET: u64 = 32;
const BUCKETS: usize = (WINDOW / BUCKET) as usize + 1;

/// An event's key in its clip's order: its tick from the clip's start under the plan in force, then
/// its [`Seed`]. A clip's positions rise with its ticks under every tempo map, so the order is the
/// same under every plan, and what a clip has sent is always a prefix of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ClipKey {
    pub(crate) tick: i64,
    pub(crate) seed: Seed,
}

impl ClipKey {
    /// After every event at `tick`.
    const fn through(tick: i64) -> Self {
        Self { tick, seed: Seed::MAX }
    }
}

/// One clip's cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cursor {
    id: ClipId,
    /// Every event at or below this key is sent; `None`: none is.
    sent: Option<ClipKey>,
    /// The clip is continued by an entry, or was (section 7): the ordinary walk neither sends nor
    /// owes its events until the next clearing change. Carried with the cursor by clip identity.
    quiet: bool,
}

impl Cursor {
    fn advance(&mut self, key: ClipKey) {
        if self.sent.is_none_or(|s| key > s) {
            self.sent = Some(key);
        }
    }

    fn sent(&self, key: ClipKey) -> bool {
        self.sent.is_some_and(|s| key <= s)
    }
}

/// ADR 0057's event bound as the owed delivery reads it: the events this consumer sent in the last
/// 512 frames, counted in 32-frame buckets (a bucket stores its index plus one; 0 is empty).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct EventWindow {
    buckets: [(u64, u16, u16); BUCKETS],
}

impl EventWindow {
    fn note(&mut self, frame: u64, release: bool) {
        let b = frame / BUCKET;
        let Some(slot) = self.buckets.get_mut((b % BUCKETS as u64) as usize) else { return };
        if slot.0 != b + 1 {
            *slot = (b + 1, 0, 0);
        }
        slot.1 = slot.1.saturating_add(1);
        if !release {
            slot.2 = slot.2.saturating_add(1);
        }
    }

    /// What the window holding `frame` (frames `frame - 511 ..= frame`) has room for: events in
    /// all, and non-release events.
    fn room(&self, frame: u64) -> (usize, usize) {
        let (lo, hi) = (frame.saturating_sub(WINDOW - 1) / BUCKET + 1, frame / BUCKET + 1);
        let (all, non) =
            self.buckets.iter().filter(|b| b.0 >= lo && b.0 <= hi).fold((0usize, 0usize), |(a, n), b| (a + usize::from(b.1), n + usize::from(b.2)));
        (WINDOW_EVENTS.saturating_sub(all), WINDOW_NON_RELEASE.saturating_sub(non))
    }
}

/// Releases in ADR 0057's sense: note-offs, pedal-ups and the channel-mode resets.
fn is_release(event: &ClipEvent) -> bool {
    match *event {
        ClipEvent::Off(..) => true,
        ClipEvent::On(..) => false,
        ClipEvent::Control([status, cc, value], _) => {
            status & 0xF0 == 0xB0 && (matches!(cc, 120 | 121 | 123) || (matches!(cc, CC_SUSTAIN | CC_SOSTENUTO | CC_SOFT | CC_HOLD2) && value < 64))
        }
    }
}

/// One consumer's ownership of a track's clip events (see the module docs).
#[derive(Debug, Default)]
pub struct MidiOwnership {
    /// One per clip of the track's active playlist, then one per clip of its rack, in the plan's
    /// playlist order. Made with the plan; never grows on the audio thread.
    slots: Vec<Option<Cursor>>,
    /// Slots of the track's own clips (the rest are its rack's).
    own: usize,
    /// This consumer plays the rack's clips too (a rack member's instrument path, ADR 0034; the
    /// external output plays the track's own clips only).
    rack: bool,
    /// Cursors are in force.
    holding: bool,
    window: EventWindow,
    /// The render frame of the last owed event sent: the cursors stay in force until a whole window
    /// has passed after it, so the events that follow a backlog stay within the window's bound.
    last_owed: Option<u64>,
    /// Pedal slots a retired clip held down: the track's own, then its rack's. Released at the
    /// first frame of the next block.
    retired: [u64; 2],
    /// The external output's copy of a samples-timebase track's time offset (ADR 0066 section 2):
    /// grown by each re-anchor, added where the output reads the track's clip events, so they stay
    /// with the track's sound. Always 0 in a strip's (the strip reads its own continuation).
    time_offset: Samples,
    /// A recording latch cleared a time offset that was not 0, so the track's clip events jump: the
    /// external output releases what it holds of the track and chases it, as at a jump.
    jumped: bool,
    /// A recording latch cleared cursors in force (and no offset): the external output ends only
    /// what it holds of the track that the track no longer sounds.
    latched: bool,
    /// The pedal slots (destination channels, the track's own clips) that what the cursors a
    /// recording latch cleared had sent holds down: each goes up at the next block unless the
    /// track's clips hold it down where they play on ([`owned_events`]).
    latch_pedals: u64,
    /// The continued time-locked MIDI clips (ADR 0066 sections 3 and 7; at most
    /// [`ENTRIES`](crate::continuation::ENTRIES)): each placed by its own fractional base
    /// ([`crate::midi_entry`]), its clip's cursor quiet for the ordinary walk.
    entries: [Option<MidiEntry>; crate::continuation::ENTRIES],
}

/// How the owned walk reads one clip slot.
#[derive(Clone, Copy)]
enum Route {
    /// The shared whole-tick walk.
    Ordinary,
    /// The clip's entry.
    Entry(MidiEntry),
    /// Suppressed: an entry ended, the clip stays silent until the next clearing change.
    Quiet,
}

/// An event as the owned walk sees it.
#[derive(Clone, Copy)]
struct Item {
    /// The sample the plan in force places it at (after the track's MIDI Track Offset).
    at: Samples,
    key: ClipKey,
    slot: usize,
    rack: bool,
    event: ClipEvent,
}

/// The last tick from `clip`'s start whose events `s` places (after the track offset `o`) before
/// `at`: every event at or below it lies before `at`, every later one at or after it.
fn last_tick_before(s: &Session, clip: &Clip, o: Samples, at: Samples) -> i64 {
    let sr = s.sample_rate;
    let base = s.tempo.samples_to_ticks(clip.start, sr);
    let c = at.saturating_sub(o);
    let t = s.tempo.samples_to_ticks(c, sr);
    let t = if s.tempo.tick_to_samples(t, sr) < c { t } else { t.saturating_sub(1) };
    t.saturating_sub(base)
}

/// The first tick `s` places at or after sample `at` (absolute ticks).
fn first_tick_at_or_after(s: &Session, at: Samples) -> i64 {
    let sr = s.sample_rate;
    let t = s.tempo.samples_to_ticks(at, sr);
    if s.tempo.tick_to_samples(t, sr) < at {
        t.saturating_add(1)
    } else if s.tempo.tick_to_samples(t.saturating_sub(1), sr) >= at {
        t.saturating_sub(1)
    } else {
        t
    }
}

/// A track's own playlist and its rack's, the rack looked up once per walk over the slots (a
/// lookup per slot would cost a scan of the session's tracks each).
#[derive(Clone, Copy)]
struct Lists<'a> {
    own: &'a Track,
    rack: Option<&'a Track>,
}

impl<'a> Lists<'a> {
    fn of(s: &'a Session, t: &'a Track) -> Self {
        Self { own: t, rack: s.rack_of(t).map(|(r, _)| r) }
    }

    /// The track and clip of `slot` (the track's own clips, then its rack's), and whether it is
    /// the rack's.
    fn slot(&self, own: usize, slot: usize) -> Option<(&'a Track, &'a Clip, bool)> {
        if slot < own {
            return self.own.clips().get(slot).map(|c| (self.own, c, false));
        }
        let rack = self.rack?;
        rack.clips().get(slot - own).map(|c| (rack, c, true))
    }
}

/// The tracks a consumer of `t` walks: its own, then its rack's (flagged) when it plays them.
fn tracks<'a>(s: &'a Session, t: &'a Track, rack: bool) -> [(Option<&'a Track>, bool); 2] {
    [(Some(t), false), (s.rack_of(t).map(|(r, _)| r).filter(|_| rack), true)]
}

/// Visits every event of `t` (and of its rack, when the consumer plays it) that `s` places in
/// `lo..hi`, as [`Item`]s in visit order: the track's own clips, then its rack's; each clip once, in
/// playlist order, each read by its route (an entry's fractional base, or the shared walk).
/// `route` is read before each clip, so `f` may change the state between clips.
fn visit_items<S>(
    s: &Session,
    t: &Track,
    (own, with_rack): (usize, bool),
    (lo, hi): (Samples, Samples),
    st: &mut S,
    route: &impl Fn(&S, usize) -> Route,
    f: &mut impl FnMut(&mut S, Item),
) {
    let sr = s.sample_rate;
    for (track, rack) in tracks(s, t, with_rack) {
        let Some(track) = track else { continue };
        let o = midi_offset(s, track);
        let first = if rack { own } else { 0 };
        // The rack's clips reach the member's instrument: an internal destination.
        let dest = if rack { Destination::INTERNAL } else { Destination::of(track) };
        for (i, clip) in track.clips().iter().enumerate() {
            let slot = first + i;
            let route = route(st, slot);
            if matches!(route, Route::Quiet) {
                continue;
            }
            // A note edge's other edge (`_pair_at`, `_pair_tick`) is not needed: every owed event is
            // sent, a note owed whole too.
            let mut push = |at: Samples, tick: i64, _pair_at: Samples, _pair_tick: i64, seed: Seed, event: ClipEvent| {
                let item = Item { at: at.saturating_add(o), key: ClipKey { tick, seed }, slot, rack, event };
                f(st, item);
            };
            let (from, to) = (lo.saturating_sub(o), hi.saturating_sub(o));
            match route {
                // A continued time-locked clip, placed by its entry's fractional base.
                Route::Entry(e) => crate::midi_entry::visit(s, track, clip, &e, dest, from, to, &mut push),
                _ => {
                    let base = s.tempo.samples_to_ticks(clip.start, sr);
                    // An event's key tick is the first tick placed at or after its sample: a
                    // tick's own events take that tick, and an event placed by a sample (a
                    // grid-end or seam cut, a clip-end release) the tick after every event placed
                    // before it, so a clip's keys rise in delivery order and what it sent stays a
                    // prefix (known limit (g): a cut keyed at its nearest tick could sort below a
                    // controller placed before it, and be skipped, were its sample not snapped).
                    let tick = |at: Samples| first_tick_at_or_after(s, at).saturating_sub(base);
                    visit_clip(s, track, clip, dest, from, to, &mut |at, pair_at, seed, event| {
                        push(at, tick(at), pair_at, tick(pair_at), seed, event)
                    });
                }
            }
        }
    }
}

/// Visits, in delivery order, the events `keep` keeps among those of `t` (and of its rack) that `s`
/// places in `from..until`: by placed sample, then the same-time rank of ADR 0071 C1 (the event's
/// [`Seed`] rank), then visit order (the track's own before its rack's, the playlist order, the
/// clip's order within the rank): the order of [`crate::midi::sorted_clip_events`]. Each clip's
/// events therefore go in clip order ([`ClipKey`]), so what a clip has sent stays a prefix of it.
/// `each` returns false to stop the walk, which then returns false. Allocation-free: a fixed
/// scratch, a span that overflows it split in halves, a single sample that still overflows
/// streamed rank by rank (one visit per rank, each rank in visit order).
#[allow(clippy::too_many_arguments)]
fn walk<S>(
    s: &Session,
    t: &Track,
    n: (usize, bool),
    from: Samples,
    until: Samples,
    st: &mut S,
    route: impl Fn(&S, usize) -> Route,
    keep: impl Fn(&S, &Item) -> bool,
    mut each: impl FnMut(&mut S, Item) -> bool,
) -> bool {
    const SCRATCH: usize = 256;
    let empty = Item { at: 0, key: ClipKey::through(0), slot: 0, rack: false, event: ClipEvent::Off(0, 0, 0) };
    let mut scratch = [(0usize, empty); SCRATCH];
    let (mut lo, mut hi) = (from, until);
    while lo < until {
        let (mut used, mut overflow) = (0usize, false);
        visit_items(s, t, n, (lo, hi), st, &route, &mut |st, item| {
            if !keep(st, &item) {
                return;
            }
            if let Some(entry) = scratch.get_mut(used) {
                *entry = (used, item);
                used += 1;
            } else {
                overflow = true;
            }
        });
        if overflow && hi - lo > 1 {
            hi = lo + (hi - lo) / 2;
            continue;
        }
        if overflow {
            // One sample holds more kept events than the scratch: stream it rank by rank, each
            // rank in visit order, which is the delivery order within a rank. `keep` is asked
            // again, so an event sent in this sample is not sent twice.
            let mut stopped = false;
            for rank in 0..=RANK_LAST {
                visit_items(s, t, n, (lo, hi), st, &route, &mut |st, item| {
                    if stopped || item.key.seed.rank() != rank || !keep(st, &item) {
                        return;
                    }
                    stopped = !each(st, item);
                });
                if stopped {
                    return false;
                }
            }
        } else if let Some(items) = scratch.get_mut(..used) {
            items.sort_unstable_by_key(|&(order, item)| (item.at, item.key.seed.rank(), order));
            for &(_, item) in items.iter() {
                if !each(st, item) {
                    return false;
                }
            }
        }
        lo = hi;
        hi = until;
    }
    true
}

impl MidiOwnership {
    /// The empty ownership of `t` in `s` (control thread, with the plan): a slot per clip of its
    /// active playlist and, for a consumer that plays them (`rack`), of its rack.
    pub(crate) fn prepare(s: &Session, t: &Track, rack: bool) -> Self {
        let own = t.clips().len();
        let racked = if rack { s.rack_of(t).map_or(0, |(r, _)| r.clips().len()) } else { 0 };
        Self { slots: vec![None; own + racked], own, rack, ..Self::default() }
    }

    /// Cursors are in force.
    #[must_use]
    pub fn holding(&self) -> bool {
        self.holding
    }

    /// A jump, a Stop or a recording latch: every cursor and every pending retired release goes
    /// (a jump and a Stop release the clips' notes and pedals themselves).
    pub fn clear(&mut self) {
        self.slots.iter_mut().for_each(|c| *c = None);
        self.holding = false;
        self.last_owed = None;
        self.retired = [0; 2];
        self.time_offset = 0;
        self.jumped = false;
        self.latched = false;
        self.latch_pedals = 0;
        self.entries = [None; crate::continuation::ENTRIES];
    }

    /// The entry continuing the clip of `slot`, if any.
    fn entry(&self, slot: usize) -> Option<&MidiEntry> {
        self.entries.iter().flatten().find(|e| e.slot == slot)
    }

    /// How the walk reads the clip of `slot`.
    fn route(&self, slot: usize) -> Route {
        match self.entry(slot) {
            Some(e) => Route::Entry(*e),
            None if matches!(self.slots.get(slot), Some(Some(c)) if c.quiet) => Route::Quiet,
            None => Route::Ordinary,
        }
    }

    /// A continued or suppressed clip keeps the cursors in force until the next clearing change:
    /// the plain path (today's walk) would sound a suppressed clip again.
    fn keeps(&self) -> bool {
        self.entries.iter().any(Option::is_some) || self.slots.iter().flatten().any(|c| c.quiet)
    }

    /// The clips this consumer continues (ADR 0066 section 7), for tests.
    #[cfg(test)]
    pub(crate) fn entry_ids(&self) -> [Option<ClipId>; crate::continuation::ENTRIES] {
        self.entries.map(|e| e.map(|e| e.id))
    }

    /// A recording latch on the external output of `t` in `s` (ADR 0066 sections 5 and 7):
    /// [`Self::clear`], and a time offset that was not 0 is reported once as a jump
    /// ([`Self::take_jumped`]); cursors in force (offs they owed would go unsent) are reported once
    /// as a latch ([`Self::take_latched`]), and the pedals what they sent holds down are kept, to
    /// go up at the next block unless the track holds them there (an entry's pedal-up lay ahead in
    /// it and the plain walk will not send it).
    fn clear_latch(&mut self, s: &Session, t: &Track) {
        let jumped = self.time_offset != 0 || self.jumped;
        let latched = self.holding || self.latched;
        let pedals = if self.holding { self.pedals_down(s, t) } else { 0 } | self.latch_pedals;
        self.clear();
        (self.jumped, self.latched) = (jumped, latched && !jumped);
        self.latch_pedals = pedals;
    }

    /// The pedal slots of `t`'s destination that what the cursors mark sent holds down, per clip of
    /// the track's own (the external output plays no rack): through its cursor, an entry's as the
    /// entry placed it. A suppressed clip whose entry ended released its own at that end.
    fn pedals_down(&self, s: &Session, t: &Track) -> u64 {
        let (dest, rtp) = (Destination::of(t), Rtp::of(s, t));
        let mut bits = 0;
        for (slot, cursor) in self.slots.iter().enumerate().take(self.own) {
            let Some(Cursor { sent: Some(k), quiet, .. }) = cursor else { continue };
            let Some(clip) = t.clips().get(slot) else { continue };
            bits |= match self.entry(slot) {
                Some(e) => crate::midi_entry::pedals_through(s, t, clip, e, *k, dest),
                None if *quiet => 0,
                None => held_through(s, clip, rtp, Some(*k), dest),
            };
        }
        bits
    }

    /// Whether a recording latch cleared the track's cursors since the last call (the external
    /// output then ends what it holds of the track that the track no longer sounds).
    pub fn take_latched(&mut self) -> bool {
        std::mem::take(&mut self.latched)
    }

    /// Whether a recording latch made the track's clip events jump since the last call (the
    /// external output then releases what it holds of the track and chases it).
    pub fn take_jumped(&mut self) -> bool {
        std::mem::take(&mut self.jumped)
    }

    /// Tests of the chase (ADR 0071 C2): an ownership holding cursors, at a time offset.
    #[cfg(test)]
    pub(crate) fn for_chase_tests(holding: bool, time_offset: Samples) -> Self {
        Self { holding, time_offset, ..Self::default() }
    }

    /// Where the external output reads the track's clip events for a block at render position
    /// `pos` (ADR 0066 section 2).
    #[must_use]
    pub fn material(&self, pos: Samples) -> Samples {
        pos.saturating_add(self.time_offset)
    }

    /// Notes an event this consumer sent at render frame `frame` (every clip event it sends, owned
    /// or not, so the owed delivery counts the window's other events).
    fn note(&mut self, frame: u64, event: &ClipEvent) {
        self.window.note(frame, is_release(event));
    }

    /// Inside the adoption that re-anchors (ADR 0066 section 3): the old plan `old` played up to
    /// (not including) `was`; the adopted plan `new` plays on from `at`. When some clip of `t` (or of
    /// its rack) has events that change side, every clip without a cursor gets one at its last event
    /// the old plan placed before `was` (a clip the old plan did not hold: at its last event before
    /// `at` under the new one); a clip with a cursor keeps it unchanged, except that a time-locked
    /// clip's that is not continued moves up to its last event before `at` under `new`. A
    /// time-locked clip sounding at `was` gets an entry (at most two), and an entry already there
    /// keeps its read point under the new map ([`crate::midi_entry`]). A track on the samples
    /// timebase reads its material at a position that does not jump: nothing changes side there.
    pub(crate) fn re_anchor(&mut self, old: &Session, new: &Session, t: &Track, was: Samples, at: Samples) {
        if !t.ticks_timebase {
            return;
        }
        let own = self.own;
        {
            let lists = Lists::of(new, t);
            for e in self.entries.iter_mut().flatten() {
                if let Some((track, _, _)) = lists.slot(own, e.slot) {
                    e.rebase(old, new, midi_offset(new, track), was, at);
                }
            }
        }
        // An edit after the playhead moves nothing (rule 1.5): nothing new is continued.
        let made = was != at && self.make_entries(old, new, t, was, at);
        // The old plan's own and rack tracks, looked up once.
        let old_own = old.track(t.id);
        let old_rack = old_own.and_then(|ot| old.rack_of(ot)).map(|(r, _)| r);
        // Each slot's clip is found in the old plan through a finder per playlist (own, rack), so
        // the walk over the slots is linear in the clips while the playlists keep their order.
        let mut finders = [ClipFinder::default(); 2];
        let lists = Lists::of(new, t);
        // A time-locked clip keeps its sample, so its events do not keep their ticks (revision 6):
        // nothing of it before the new playhead is sent late, so its cursor sits at `at` under the
        // new plan and it never makes a track take cursors.
        let mut place = |slot: usize| -> Option<(ClipId, Option<i64>, i64)> {
            let (track, clip, rack) = lists.slot(own, slot)?;
            let ot = if rack { old_rack } else { old_own };
            let then = ot.filter(|_| !clip.time_locked).and_then(|ot| {
                let i = if rack { slot - own } else { slot };
                let (_, oc) = finders.get_mut(usize::from(rack))?.find(ot.clips(), i, clip.id)?;
                Some(last_tick_before(old, oc, midi_offset(old, ot), was))
            });
            Some((clip.id, then, last_tick_before(new, clip, midi_offset(new, track), at)))
        };
        let changes = (0..self.slots.len()).filter_map(&mut place).any(|(_, then, now)| then.is_some_and(|then| then != now));
        if !changes && !self.holding && !made {
            return;
        }
        for slot in 0..self.slots.len() {
            if let Some(Some(cursor)) = self.slots.get_mut(slot) {
                // A time-locked clip that is not continued (it did not sound at the boundary, or
                // every entry slot was taken) has its cursor follow the newest playhead: under this
                // plan its start tick moved again, and nothing of it the new playhead has passed is
                // sent late (revision 6). Never moved back, so nothing is sent twice; a note whose off
                // it passes is released by the #556 edit release (the off is no longer owed).
                if let Some((track, clip, _)) = lists.slot(own, slot).filter(|(_, c, _)| c.time_locked && !cursor.quiet) {
                    cursor.advance(ClipKey::through(last_tick_before(new, clip, midi_offset(new, track), at)));
                }
                continue;
            }
            let Some((id, then, now)) = place(slot) else { continue };
            let cursor = Cursor { id, sent: Some(ClipKey::through(then.unwrap_or(now))), quiet: false };
            if let Some(c) = self.slots.get_mut(slot) {
                *c = Some(cursor);
            }
        }
        self.refresh(new, t, at);
        self.holding = true;
    }

    /// Inside a re-anchor (`old` played to `was`, `new` plays on from `at`): each time-locked MIDI
    /// clip of `t` (and of its rack, for a consumer that plays it) sounding at `was` under `old` that
    /// has no entry and is not suppressed gets one while a slot is free (the first
    /// [`ENTRIES`](crate::continuation::ENTRIES) in playlist order; one beyond them is counted), and its cursor is set quiet: a cursor it had is kept (what it sent stays sent); a clip
    /// without one gets one at its last event the old plan placed before `was` (section 3: those
    /// were sent). Whether an entry was made.
    fn make_entries(&mut self, old: &Session, new: &Session, t: &Track, was: Samples, at: Samples) -> bool {
        let Some(ot) = old.track(t.id) else { return false };
        let (own, lists, olists) = (self.own, Lists::of(new, t), Lists::of(old, ot));
        let mut finders = [ClipFinder::default(); 2];
        let mut made = false;
        // Each new entry's old-plan MIDI Track Offset and playlist (own or rack), for its layers.
        let mut fresh: [Option<(Samples, bool)>; crate::continuation::ENTRIES] = [None; crate::continuation::ENTRIES];
        for slot in 0..self.slots.len() {
            let Some((track, clip, rack)) = lists.slot(own, slot) else { continue };
            if !clip.time_locked || self.entry(slot).is_some() || matches!(self.slots.get(slot), Some(Some(c)) if c.quiet) {
                continue;
            }
            let Some(otrack) = (if rack { olists.rack } else { Some(olists.own) }) else { continue };
            let i = if rack { slot - own } else { slot };
            let Some((_, oc)) = finders.get_mut(usize::from(rack)).and_then(|f| f.find(otrack.clips(), i, clip.id)) else { continue };
            let o_old = midi_offset(old, otrack);
            let Some(entry) = MidiEntry::make(old, oc, o_old, was, new, midi_offset(new, track), at, slot) else { continue };
            let Some(free) = self.entries.iter().position(Option::is_none) else {
                crate::continuation::count_overflow(1);
                continue;
            };
            if let (Some(e), Some(m)) = (self.entries.get_mut(free), fresh.get_mut(free)) {
                *e = Some(entry);
                *m = Some((o_old, rack));
            }
            match self.slots.get_mut(slot) {
                Some(Some(c)) => c.quiet = true,
                Some(none) => {
                    let sent = Some(ClipKey::through(last_tick_before(old, oc, o_old, was)));
                    *none = Some(Cursor { id: clip.id, sent, quiet: true });
                }
                None => continue,
            }
            made = true;
        }
        // A clip of the playlist sounding with a new entry at the boundary is a layer, not its next
        // clip. The clips continued are `held` by the next-clip rule already, so the few layer slots
        // go to the others (ordinary clips, and time-locked ones beyond the entry capacity).
        let held = self.entries.map(|e| e.map(|e| e.id));
        for (e, f) in self.entries.iter_mut().zip(fresh) {
            let (Some(e), Some((o_old, rack))) = (e.as_mut(), f) else { continue };
            let Some(otrack) = (if rack { olists.rack } else { Some(olists.own) }) else { continue };
            let c = was.saturating_sub(o_old);
            e.layers = layers_of(old, otrack.clips(), e.id, |x| x.start <= c && c < x.end() && !held.contains(&Some(x.id)));
        }
        made
    }

    /// Each entry against the plan in force `s` (its track `t`) from render position `at`: where the
    /// next clip of its playlist begins (the rule the audio entries share, [`next_clip`]).
    fn refresh(&mut self, s: &Session, t: &Track, at: Samples) {
        let (own, lists) = (self.own, Lists::of(s, t));
        let held = self.entries.map(|e| e.map(|e| e.id));
        for e in self.entries.iter_mut().flatten() {
            if let Some((track, _, _)) = lists.slot(own, e.slot) {
                e.until = next_clip(track.clips(), &held, &e.layers, at.saturating_sub(midi_offset(s, track)));
            }
        }
    }

    /// The ownership the adopted plan's `shell` takes over from `self` (adoption, audio thread):
    /// the window, the pending retired releases, and each cursor whose clip the new plan still holds
    /// with the same musical content (by identity); the cursor of a clip that is gone or whose
    /// content differs is retired: its backlog discarded, the pedals it held down released at the
    /// next block. A change of the track's real-time properties or MIDI Track Offset retires every
    /// cursor, and so does a change of the track's timebase (its state is cleared there, section
    /// 7). An entry goes on with its clip's cursor (at the clip's slot in `new`), its next-clip limit
    /// taken against `new` from render position `at`; a retired clip's entry ends there. Bounded by
    /// the clips holding cursors and their events.
    pub(crate) fn carry_into(&self, shell: &mut MidiOwnership, old: &Session, new: &Session, id: TrackId, at: Samples) {
        shell.window = self.window;
        shell.last_owed = self.last_owed;
        shell.retired = self.retired;
        shell.latched = self.latched;
        shell.holding = false;
        // The external output's time offset goes on, unless the track left or changed its timebase
        // (cleared there, ADR 0066 section 7: a jump of the track's events when it was not 0).
        let same = matches!((old.track(id), new.track(id)), (Some(o), Some(n)) if o.ticks_timebase == n.ticks_timebase);
        (shell.time_offset, shell.jumped) = if same { (self.time_offset, self.jumped) } else { (0, self.jumped || self.time_offset != 0) };
        if !self.holding {
            return;
        }
        let (Some(ot), Some(nt)) = (old.track(id), new.track(id)) else { return };
        let (olists, nlists) = (Lists::of(old, ot), Lists::of(new, nt));
        // One finder per playlist (own, rack): linear in the clips while the playlists keep their
        // order (see [`ClipFinder`]).
        let mut finders = [ClipFinder::default(); 2];
        for (slot, cursor) in self.slots.iter().enumerate() {
            let Some(cursor) = cursor else { continue };
            let Some((otrack, oclip, rack)) = olists.slot(self.own, slot) else { continue };
            let ntrack = if rack { nlists.rack } else { Some(nlists.own) };
            let from = if rack { slot - self.own } else { slot };
            let found = ntrack.and_then(|ntrack| {
                let (i, _) = finders.get_mut(usize::from(rack))?.find(ntrack.clips(), from, cursor.id)?;
                Some((ntrack, i))
            });
            let kept =
                found.filter(|&(ntrack, i)| same && ntrack.clips().get(i).is_some_and(|nclip| same_music(old, otrack, oclip, new, ntrack, nclip)));
            match kept {
                Some((ntrack, i)) => {
                    let to = if rack { shell.own + i } else { i };
                    if let Some(c) = shell.slots.get_mut(to) {
                        *c = Some(*cursor);
                        shell.holding = true;
                    }
                    if let (Some(e), Some(free)) = (self.entry(slot), shell.entries.iter().position(Option::is_none))
                        && let Some(e2) = shell.entries.get_mut(free)
                    {
                        let mut e = e.at_slot(to);
                        // A layer an edit moved off the playhead is a layer no longer (section 7).
                        revalidate_layers(new, ntrack.clips(), &mut e.layers, at.saturating_sub(midi_offset(new, ntrack)));
                        *e2 = Some(e);
                    }
                }
                None => {
                    // Retired (section 3, revision 8): the pedals it held down go up at the next block.
                    // Per destination channel (ADR 0071): the rack's clips reach an internal one.
                    let dest = if rack { Destination::INTERNAL } else { Destination::of(otrack) };
                    if let Some(bits) = shell.retired.get_mut(usize::from(rack)) {
                        *bits |= held_through(old, oclip, Rtp::of(old, otrack), cursor.sent, dest);
                    }
                }
            }
        }
        shell.refresh(new, nt, at);
    }

    /// While cursors are in force, a clip a later plan added (or a retired one) is owned from the
    /// block start, as after any ordinary edit: its cursor sits at its last event before `pos`.
    fn fill(&mut self, s: &Session, t: &Track, pos: Samples) {
        let lists = Lists::of(s, t);
        for slot in 0..self.slots.len() {
            if self.slots.get(slot).is_some_and(Option::is_some) {
                continue;
            }
            let Some((track, clip, _)) = lists.slot(self.own, slot) else { continue };
            let sent = Some(ClipKey::through(last_tick_before(s, clip, midi_offset(s, track), pos)));
            if let Some(c) = self.slots.get_mut(slot) {
                *c = Some(Cursor { id: clip.id, sent, quiet: false });
            }
        }
    }

    /// The earliest sample at which an unsent event of a clip holding a cursor can lie.
    fn owed_from(&self, s: &Session, t: &Track) -> Samples {
        let sr = s.sample_rate;
        let mut from = Samples::MAX;
        let lists = Lists::of(s, t);
        for (slot, cursor) in self.slots.iter().enumerate() {
            let Some(cursor) = cursor else { continue };
            let Some((track, clip, _)) = lists.slot(self.own, slot) else { continue };
            let o = midi_offset(s, track);
            let at = match (self.entry(slot), cursor.sent) {
                // A continued clip: placed by its entry.
                (Some(e), Some(k)) => e.at(s, k.tick as f64).saturating_sub(1),
                (Some(e), None) => e.at(s, e.first_tick() as f64),
                // A suppressed clip owes nothing.
                (None, _) if cursor.quiet => continue,
                (None, None) => clip.start.min(grid_start(s, clip)),
                (None, Some(k)) => {
                    let base = s.tempo.samples_to_ticks(clip.start, sr);
                    s.tempo.tick_to_samples(base.saturating_add(k.tick), sr).saturating_sub(1)
                }
            };
            from = from.min(at.saturating_add(o));
        }
        from
    }

    /// Every event a cursor marks sent lies before `pos` under `s`.
    fn sent_behind(&self, s: &Session, t: &Track, pos: Samples) -> bool {
        let sr = s.sample_rate;
        let lists = Lists::of(s, t);
        self.slots.iter().enumerate().all(|(slot, cursor)| {
            let Some(Cursor { sent: Some(k), quiet, .. }) = cursor else { return true };
            let Some((track, clip, _)) = lists.slot(self.own, slot) else { return true };
            let next = match self.entry(slot) {
                Some(e) => e.at(s, k.tick.saturating_add(1) as f64),
                None if *quiet => return true,
                None => s.tempo.tick_to_samples(s.tempo.samples_to_ticks(clip.start, sr).saturating_add(k.tick).saturating_add(1), sr),
            };
            next.saturating_add(midi_offset(s, track)) <= pos
        })
    }

    /// After a block whose events up to `end` all went: a clip's cursor moves up to its last tick
    /// wholly before `end` (keeping the owed walk of later blocks short); never back.
    /// An entry whose end lies before `end` has sent everything it sends (its clip stays
    /// suppressed) and goes.
    fn settle(&mut self, s: &Session, t: &Track, end: Samples) {
        let (own, lists) = (self.own, Lists::of(s, t));
        let entries = self.entries;
        for (slot, cursor) in self.slots.iter_mut().enumerate() {
            let Some(cursor) = cursor else { continue };
            let Some((track, clip, _)) = lists.slot(own, slot) else { continue };
            let o = midi_offset(s, track);
            let last = match entries.iter().flatten().find(|e| e.slot == slot) {
                Some(e) => e.last_tick_before(s, end.saturating_sub(o)),
                None if cursor.quiet => continue,
                None => last_tick_before(s, clip, o, end),
            };
            cursor.advance(ClipKey::through(last.saturating_sub(1)));
        }
        for e in self.entries.iter_mut() {
            let ended = e.is_some_and(|e| lists.slot(own, e.slot).is_none_or(|(track, _, _)| e.stop(s).saturating_add(midi_offset(s, track)) < end));
            if ended {
                *e = None;
            }
        }
    }
}

/// The pedal slots of `dest` (destination channels, ADR 0071) that `clip` holds down through the
/// cursor key `sent` under `s`: its pedal events up to the last tick the cursor marks sent, before
/// its grid end (looped cycles counted).
fn held_through(s: &Session, clip: &Clip, rtp: Rtp, sent: Option<ClipKey>, dest: Destination) -> u64 {
    let until = sent.map_or(i64::MIN, |k| {
        let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
        s.tempo.tick_to_samples(base.saturating_add(k.tick).saturating_add(1), s.sample_rate)
    });
    let held = pedal_state_before(s, clip, rtp, until.min(crate::midi::grid_end(s, clip)), dest);
    (0..).zip(held.iter()).filter(|(_, h)| matches!(h, Some((_, true, _)))).fold(0, |bits, (p, _)| bits | (1u64 << p))
}

/// The pedal slots of `t`'s destination that its clips hold down at `pos` as `s` places them: each
/// unmuted clip sounding there, through its pedal events before `pos`.
fn pedals_at(s: &Session, t: &Track, pos: Samples) -> u64 {
    let (dest, rtp, c) = (Destination::of(t), Rtp::of(s, t), pos.saturating_sub(midi_offset(s, t)));
    t.clips().iter().filter(|x| !x.muted && grid_start(s, x) <= c && c < x.end()).fold(0, |bits, clip| {
        let held = pedal_state_before(s, clip, rtp, c.min(crate::midi::grid_end(s, clip)), dest);
        (0..).zip(held.iter()).filter(|(_, h)| matches!(h, Some((_, true, _)))).fold(bits, |b, (p, _)| b | (1u64 << p))
    })
}

/// Whether two plans' clips hold the same music for ownership (ADR 0066 section 3, revisions 8
/// and 9): compared in musical coordinates, never in the sample fields a tempo edit's retime
/// rewrites: the events, the mute, the start tick (the start sample for a time-locked clip), the
/// end and the loop in ticks (in samples for a time-locked clip, which a retime leaves in place),
/// and the track's real-time properties and MIDI Track Offset.
fn same_music(old: &Session, ot: &Track, oc: &Clip, new: &Session, nt: &Track, nc: &Clip) -> bool {
    let tick = |s: &Session, c: &Clip, at: Samples| if c.time_locked { at } else { s.tempo.samples_to_ticks(at, s.sample_rate) };
    let start = |s: &Session, c: &Clip| tick(s, c, c.start);
    let looped = |s: &Session, c: &Clip| c.looping.filter(|l| l.is_valid()).map(|l| (tick(s, c, c.start + l.start), tick(s, c, c.start + l.end)));
    fn music(c: &Clip) -> Option<&transit_midi::Sequence> {
        match &c.content {
            ClipContent::Midi { sequence } => Some(sequence),
            ClipContent::Audio { .. } => None,
        }
    }
    oc.muted == nc.muted
        && oc.time_locked == nc.time_locked
        && start(old, oc) == start(new, nc)
        && tick(old, oc, oc.end()) == tick(new, nc, nc.end())
        && looped(old, oc) == looped(new, nc)
        && Rtp::of(old, ot) == Rtp::of(new, nt)
        && midi_offset(old, ot) == midi_offset(new, nt)
        && match (music(oc), music(nc)) {
            (Some(a), Some(b)) => std::ptr::eq(a, b) || a == b,
            (None, None) => true,
            _ => false,
        }
}

/// The clip events of `t` (and of its rack, flagged) in `pos..pos + frames`, in delivery order, as
/// the instrument path and the external output send them (ADR 0066 section 3). Without cursors,
/// exactly today's events ([`crate::midi::sorted_clip_events`] with the rack's merged). With
/// cursors: first the pending releases of a retired clip's pedals, then the owed events at offset
/// 0 as the event window allows, then (when nothing owed waits) the block's unsent events at their
/// offsets as the window allows at each one's frame (the first it has no room for, and everything
/// after it, owed at the next block). `frame` is the render frame of offset 0. No allocation, no lock: the audio thread.
pub(crate) fn owned_events(
    s: &Session,
    t: &Track,
    own: &mut MidiOwnership,
    pos: Samples,
    frames: usize,
    frame: u64,
    deliver: &mut impl FnMut(usize, bool, ClipEvent),
) {
    for rack in [false, true] {
        let bits = own.retired.get(usize::from(rack)).copied().unwrap_or(0);
        for p in (0..64).filter(|p| bits & (1u64 << p) != 0) {
            // A destination-channel slot: sent on that channel, which resolves to itself.
            let event = ClipEvent::Control([0xB0, pedal_slot_cc(p), 0], (p / 4) as u8);
            deliver(0, rack, event);
            own.note(frame, &event);
        }
    }
    own.retired = [0; 2];
    if own.latch_pedals != 0 {
        // After a recording latch: the pedals the cleared cursors held down go up, but for those the
        // track's clips hold down where it plays on.
        let up = own.latch_pedals & !pedals_at(s, t, pos);
        own.latch_pedals = 0;
        for p in (0..64).filter(|p| up & (1u64 << p) != 0) {
            let event = ClipEvent::Control([0xB0, pedal_slot_cc(p), 0], (p / 4) as u8);
            deliver(0, false, event);
            own.note(frame, &event);
        }
    }
    let end = pos.saturating_add(frames as i64);
    let n = (own.own, own.rack);
    if own.holding {
        own.fill(s, t, pos);
        let from = own.owed_from(s, t);
        // Owed events, from the block's first frame, in order, within the window's room.
        let (mut found, mut drained) = (false, true);
        if from < pos {
            let (all, non) = own.window.room(frame);
            let mut room = (all, non, &mut found);
            let keep = |o: &MidiOwnership, item: &Item| matches!(o.slots.get(item.slot), Some(Some(c)) if !c.sent(item.key)) && item.at < pos;
            let mut state = (&mut *own, &mut room);
            drained = walk(
                s,
                t,
                n,
                from,
                pos,
                &mut state,
                |(o, _), slot| o.route(slot),
                |(o, _), item| keep(o, item),
                |(o, room), item| {
                    *room.2 = true;
                    // Every owed event goes, a note owed whole too: its on, then (after whatever
                    // the original order puts between them) its off, at this first frame.
                    let release = is_release(&item.event);
                    if room.0 == 0 || (!release && room.1 == 0) {
                        return false;
                    }
                    room.0 -= 1;
                    if !release {
                        room.1 -= 1;
                    }
                    deliver(0, item.rack, item.event);
                    o.note(frame, &item.event);
                    o.last_owed = Some(frame);
                    if let Some(Some(c)) = o.slots.get_mut(item.slot) {
                        c.advance(item.key);
                    }
                    true
                },
            );
        }
        if !drained {
            // The rest of the backlog waits, and the track's later events behind it.
            return;
        }
        let window_passed = own.last_owed.is_none_or(|f| frame >= f.saturating_add(WINDOW));
        if !found && window_passed && own.sent_behind(s, t, pos) && !own.keeps() {
            own.clear();
        }
    }
    if own.holding {
        let keep = |o: &MidiOwnership, item: &Item| match o.slots.get(item.slot) {
            Some(Some(c)) => !c.sent(item.key),
            _ => true,
        };
        // The block's own events count in the window too (section 3: "the block's other events
        // counted"): one the window has no room for at its frame stops the walk, and it and the
        // track's later events become owed at the next block, in order.
        let all_went = walk(
            s,
            t,
            n,
            pos,
            end,
            own,
            |o, slot| o.route(slot),
            keep,
            |o, item| {
                let at = usize::try_from(item.at - pos).unwrap_or(0);
                let f = frame.saturating_add(at as u64);
                let (all, non) = o.window.room(f);
                if all == 0 || (non == 0 && !is_release(&item.event)) {
                    return false;
                }
                deliver(at, item.rack, item.event);
                o.note(f, &item.event);
                if let Some(Some(c)) = o.slots.get_mut(item.slot) {
                    c.advance(item.key);
                }
                true
            },
        );
        if all_went {
            own.settle(s, t, end);
        }
        return;
    }
    let mut plain = |at: usize, rack: bool, event: ClipEvent| {
        deliver(at, rack, event);
        own.note(frame.saturating_add(at as u64), &event);
    };
    if n.1 {
        crate::midi::sorted_track_events(s, t, pos, frames, plain);
    } else {
        crate::midi::sorted_clip_events(s, t, pos, frames, |at, event| plain(at, false, event));
    }
}

/// The notes a clip holding a cursor still owes an off for (its on sent, its off not), as (from the
/// rack, pitch, recorded channel): the #556 edit release keeps them sounding, since their offs
/// will come.
pub(crate) fn owed_offs(s: &Session, t: &Track, own: &MidiOwnership, mut visit: impl FnMut(bool, u8, u8)) {
    if !own.holding {
        return;
    }
    let (sr, lists) = (s.sample_rate, Lists::of(s, t));
    for (slot, cursor) in own.slots.iter().enumerate() {
        let Some(Cursor { sent: Some(sent), quiet, .. }) = cursor else { continue };
        let Some((track, clip, rack)) = lists.slot(own.own, slot) else { continue };
        match own.entry(slot) {
            Some(e) => {
                crate::midi_entry::owed_offs(s, track, clip, e, *sent, |pitch, channel| visit(rack, pitch, channel));
                continue;
            }
            // A suppressed clip whose entry ended sounds nothing.
            None if *quiet => continue,
            None => {}
        }
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        if clip.muted {
            continue;
        }
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        let tick = |at: Samples| first_tick_at_or_after(s, at).saturating_sub(base);
        let at = s.tempo.tick_to_samples(base.saturating_add(sent.tick), sr);
        let (rtp, looping, last, hides) = (Rtp::of(s, track), midi_loop_frame(s, clip), crate::midi::grid_end(s, clip), left_edge_hides(clip));
        for (i, n0) in (0u32..).zip(&sequence.notes) {
            let Some((n, on, off)) = played_note(s, last, base, rtp, n0, hides) else { continue };
            note_spans(s, last, looping, on, off, at.saturating_sub(1), at.saturating_add(2), |on, off| {
                let on_key = ClipKey { tick: tick(on), seed: Seed::note_on(i) };
                let off_key = ClipKey { tick: tick(off), seed: Seed::note_off(i, on == off) };
                if on_key <= *sent && off_key > *sent {
                    visit(rack, n.pitch, n.channel);
                }
            });
        }
    }
}

impl MixEngine {
    /// Audio thread, inside the adoption that re-anchors the transport (ADR 0066 rule 1.1 and
    /// section 3), after [`MixEngine::adopt_plan`]: the old plan's `old` session played up to `was`,
    /// and the next block starts at `at` under the adopted plan. The boundary is a continuation,
    /// not a seek, so nothing the clips sound is released there (a note sounding across it ends on
    /// its beat), and every ticks-timebase MIDI track whose clip events change side takes cursors,
    /// for its instrument and for its external output.
    pub fn re_anchor_midi(&mut self, old: &Session, was: Samples, at: Samples) {
        self.last_end = at;
        let Some(plan) = self.plan.as_deref_mut() else { return };
        let new = &*plan.session;
        for st in plan.tables.strips.iter_mut() {
            if let Some(t) = new.track(st.id) {
                st.own.re_anchor(old, new, t, was, at);
            }
        }
        for (id, own) in plan.external.iter_mut() {
            if let Some(t) = new.track(*id) {
                own.re_anchor(old, new, t, was, at);
                // A samples-timebase track's external output keeps its sound's time (section 2).
                if !t.ticks_timebase {
                    own.time_offset = own.time_offset.saturating_add(was.saturating_sub(at));
                }
            }
        }
    }

    /// A recording latch (ADR 0066 sections 5 and 7): every ownership cursor, time offset, clip
    /// entry and suppression goes, the strips' (a strip a render worker holds clears its own when it
    /// is back) and the external outputs'. A track that sat offset jumps here: its clip notes are
    /// released and chased as at a seek. A track that held cursors (an owed drain: offs its cursors
    /// still owed would never go) releases only the notes it no longer sounds and chases its
    /// controllers ([`crate::continuation::clear_latched`]).
    pub fn clear_continuation(&mut self) {
        if let Some(plan) = self.plan.as_deref_mut() {
            plan.tables.strips.iter_mut().for_each(crate::continuation::clear_latched);
            let s = &*plan.session;
            for (id, o) in plan.external.iter_mut() {
                match s.track(*id) {
                    Some(t) => o.clear_latch(s, t),
                    None => o.clear(),
                }
            }
        }
        if let Some(pool) = self.pool.as_mut() {
            pool.mark_away(crate::strip_pool::PENDING_CONTINUATION);
        }
    }

    /// The active plan's Session and each external MIDI track's ownership of its clip events (ADR
    /// 0066 section 3), for the external output path on the audio thread.
    pub fn external_midi(&mut self) -> (&Session, ExternalOwnership<'_>) {
        match self.plan.as_deref_mut() {
            Some(p) => (&p.session, ExternalOwnership(&mut p.external)),
            None => (crate::active::no_session(), ExternalOwnership(&mut [])),
        }
    }
}

/// Each external MIDI track's [`MidiOwnership`] in the active plan, sorted by track.
pub struct ExternalOwnership<'a>(&'a mut [(TrackId, MidiOwnership)]);

impl ExternalOwnership<'static> {
    /// No ownership: every track's clip events as today.
    #[must_use]
    pub fn none() -> Self {
        ExternalOwnership(&mut [])
    }
}

#[cfg(test)]
impl<'a> ExternalOwnership<'a> {
    /// Tests: these tracks' ownerships, sorted by track.
    pub(crate) fn for_chase_tests(of: &'a mut [(TrackId, MidiOwnership)]) -> Self {
        ExternalOwnership(of)
    }
}

impl ExternalOwnership<'_> {
    /// The ownership of `track`'s clip events on its external output.
    pub fn of(&mut self, track: TrackId) -> Option<&mut MidiOwnership> {
        let i = self.0.binary_search_by_key(&track, |(id, _)| *id).ok()?;
        self.0.get_mut(i).map(|(_, o)| o)
    }

    /// A jump or a Stop on the external output: every cursor goes.
    pub fn clear(&mut self) {
        self.0.iter_mut().for_each(|(_, o)| o.clear());
    }
}

/// Each MIDI track's ownership shells of a prepared plan, sorted by track: the instrument path's,
/// swapped into the track's strip at adoption, and the external output's, kept in the active plan.
#[derive(Default)]
pub(crate) struct Ownerships {
    pub(crate) strips: Box<[(TrackId, MidiOwnership)]>,
    pub(crate) external: Box<[(TrackId, MidiOwnership)]>,
}

impl Ownerships {
    /// The empty ownerships of every MIDI track of `s` (control thread, with every plan).
    pub(crate) fn prepare(s: &Session) -> Self {
        let table = |rack: bool| {
            let mut v: Vec<(TrackId, MidiOwnership)> =
                s.tracks.iter().filter(|t| t.kind.is_midi()).map(|t| (t.id, MidiOwnership::prepare(s, t, rack))).collect();
            v.sort_unstable_by_key(|(id, _)| *id);
            v.into_boxed_slice()
        };
        Self { strips: table(true), external: table(false) }
    }

    /// Adoption: the adopted plan's shells take over the active ownerships (`strips` and
    /// `external` of the plan in force), which come back in their place for the control side.
    /// `at` is where the next block continues (the entries' next-clip limits are taken from there).
    pub(crate) fn adopt(&mut self, strips: &mut [Strip], external: &mut Box<[(TrackId, MidiOwnership)]>, old: &Session, new: &Session, at: Samples) {
        for st in strips.iter_mut() {
            match self.strips.binary_search_by_key(&st.id, |(id, _)| *id) {
                Ok(i) => {
                    if let Some((_, shell)) = self.strips.get_mut(i) {
                        st.own.carry_into(shell, old, new, st.id, at);
                        std::mem::swap(&mut st.own, shell);
                    }
                }
                Err(_) => st.own.clear(),
            }
        }
        for (id, shell) in self.external.iter_mut() {
            if let Ok(i) = external.binary_search_by_key(id, |(id, _)| *id)
                && let Some((_, was)) = external.get(i)
            {
                was.carry_into(shell, old, new, *id, at);
            }
        }
        std::mem::swap(external, &mut self.external);
    }
}

#[cfg(test)]
#[path = "midi_own_tests.rs"]
mod tests;
