//! The built-in instruments' event queue under ADR 0059 (installment R1-b): the [`Ledger`] owns
//! every note-on and sustain press until its release is applied or a proven reset (Decision 1);
//! the ordinary allowance and the 48 reserved safety-controller slots of the hosted adapters'
//! queue; and the instrument's own events, kept in time order with arrival order at one offset.
//!
//! A built-in is in-process: every event it takes is applied at its frame in the call that reaches
//! it, and a call cannot fail, so an event's ledger bookkeeping is done when the instrument applies
//! it ([`Queue::deliver`]). The ledger is the ownership authority: a voice stolen or ended on its
//! own frees nothing, and an entry is freed only when its release is applied, or at the
//! instrument's power-on reset ([`Queue::clear`], a proven reset, Decision 3d).
//!
//! What the instrument hears is what it heard before R1-b wherever the record does not say
//! otherwise:
//! - Events the instrument does not read (the converter returns `None`: CC 66, 67 and 69 among
//!   them) are accepted and dropped, owning nothing, as before.
//! - A safety controller (CC 120, 121, 123) is the instrument's own release of what it implies
//!   (a release of those notes or presses already queued for a later frame moves, payload and
//!   identity kept, to the controller's frame ahead of it):
//!   the implied releases are bookkeeping items that free their entries where the controller is
//!   applied, so the controller acts exactly as before. Only where the controller itself cannot be
//!   forwarded (a repeat of one kind and channel before a call, at a full ordinary allowance), or
//!   where an implied release's start is still queued after the controller, is the release queued
//!   as the instrument's own release event.
//! - The All MIDI Notes Off action ([`Queue::panic`]) cancels the starts still queued with their
//!   releases (Decision 4) and every queued sustain value change (each depended on a press it
//!   cancels or releases), settles at its boundary every release already queued for what it
//!   releases (leaving every other queued event at its frame), owes the release of every entry the instrument holds open, and queues
//!   the instrument's own release of everything once (its All Notes Off, as before), which
//!   delivers those releases.
//! - An omni instrument (every channel plays it, [`Channels::Omni`]) keeps one channel in its
//!   ledger, so a note-off on any channel pairs with a note-on of its key on any channel, and a
//!   safety controller on any channel implies every entry, as the instrument itself acts.
//! - An instrument that keeps its notes' channels but whose sustain pedal and safety controllers
//!   act on every voice ([`Channels::Notes`], the Sampler's core) keeps its notes' channels and one
//!   channel for its pedal, and CC 120 and 123 on any channel imply every channel's notes.
//!
//! Fixed-size and allocation-free after [`Queue::new`]: real-time safe.

use super::delivery::{ORDINARY, Refusals, SAFETY_SLOTS};
use super::ledger::{ENTRIES, Entry, Ledger, Owner, Release, Settle, Start, Verdict};
use crate::event::{CC_ALL_NOTES_OFF, CC_ALL_SOUND_OFF, CC_RESET_CONTROLLERS, Message, NoteId, PluginEvent, is_pedal};

/// Queue capacity: every owned start and its release (two per entry), the ordinary allowance, the
/// safety slots, and the All MIDI Notes Off action's own release (ADR 0059, Decision 1: storage for
/// everything admitted).
pub const QUEUE: usize = 2 * ENTRIES + ORDINARY + SAFETY_SLOTS + 1;

/// What a queued event is to the ledger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tag {
    /// The start of entry `.0`.
    Start(u16),
    /// The release of entry `.0`, applied as the instrument's own release event.
    Release(u16),
    /// The release of entry `.0` that a safety controller applied at the same frame realizes: no
    /// event of its own, it frees the entry.
    Implied(u16),
    /// A safety controller forwarded from reserved slot `.0`.
    Slot(u8),
    /// An event that owns nothing, counted against the ordinary allowance.
    Ordinary,
    /// A sustain value change that owns nothing (its class is the pedal's admitted state), counted
    /// against the ordinary allowance; its meaning depends on the press before it.
    Value,
    /// The All MIDI Notes Off action's own release (outside the allowance): it delivers every
    /// release the action owed.
    Panic,
}

/// One queued event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Item<K> {
    /// Frame in the next call.
    pub offset: usize,
    /// What the instrument applies (`None` for an [`Tag::Implied`] item).
    pub kind: Option<K>,
    pub tag: Tag,
}

const fn slot_of(channel: u8, cc: u8) -> Option<usize> {
    let k = match cc {
        CC_ALL_SOUND_OFF => 0,
        CC_RESET_CONTROLLERS => 1,
        CC_ALL_NOTES_OFF => 2,
        _ => return None,
    };
    Some((channel as usize & 0x0F) * 3 + k)
}

/// A built-in's reading of raw MIDI 1.0 bytes ([`crate::Plugin::midi`]) as the event its queue
/// admits, on the status byte's channel with no voice id: poly pressure, a control change, channel
/// pressure and pitch bend; with `notes`, note-on (velocity 0 a release) and note-off too.
#[must_use]
pub fn midi_event(msg: [u8; 3], notes: bool) -> Option<PluginEvent> {
    let [status, d1, d2] = msg;
    let (key, value) = (d1 & 0x7F, d2 & 0x7F);
    let message = match status & 0xF0 {
        0x80 if notes => Message::NoteOff { key, velocity: value, id: NoteId::NONE },
        0x90 if notes => Message::NoteOn { key, velocity: value, id: NoteId::NONE },
        0xA0 => Message::PolyPressure { key, value, id: NoteId::NONE },
        0xB0 => Message::Control { cc: key, value },
        0xD0 => Message::ChannelPressure { value: key },
        0xE0 => Message::PitchBend { value: u16::from(value) << 7 | u16::from(key) },
        _ => return None,
    };
    Some(PluginEvent { channel: status & 0x0F, note_id: PluginEvent::NO_ID, message })
}

/// The event [`crate::Plugin::note_on`] and [`crate::Plugin::note_off`] stand for: channel 0, no
/// voice id (`velocity` is the note-off velocity for an off).
#[must_use]
pub fn note_event(on: bool, key: u8, velocity: u8) -> PluginEvent {
    let (key, velocity) = (key.min(127), velocity.min(127));
    let message = if on { Message::NoteOn { key, velocity, id: NoteId::NONE } } else { Message::NoteOff { key, velocity, id: NoteId::NONE } };
    PluginEvent { channel: 0, note_id: PluginEvent::NO_ID, message }
}

/// Tests: what a built-in's test feeds it, in the instruments' own terms.
#[cfg(test)]
#[derive(Clone, Copy, Debug)]
pub enum TestKind {
    On(u8, u8),
    Off(u8, u8),
    Cc(u8, u8),
    /// -1..1.
    Bend(f32),
    /// 0..1, as the 14-bit mod wheel.
    Wheel(f32),
    Pressure(u8),
    PolyPressure(u8, u8),
}

/// Tests: the event (channel 0, no voice id) a [`TestKind`] stands for.
#[cfg(test)]
#[must_use]
pub fn test_event(kind: TestKind) -> PluginEvent {
    let message = match kind {
        TestKind::On(key, velocity) => Message::NoteOn { key, velocity, id: NoteId::NONE },
        TestKind::Off(key, velocity) => Message::NoteOff { key, velocity, id: NoteId::NONE },
        TestKind::Cc(cc, value) => Message::Control { cc, value },
        TestKind::Bend(b) => Message::PitchBend { value: (b * 8192.0 + 8192.0).round().clamp(0.0, 16383.0) as u16 },
        TestKind::Wheel(w) => Message::Control14 { msb: 1, value: (w * 16383.0).round().clamp(0.0, 16383.0) as u16 },
        TestKind::Pressure(value) => Message::ChannelPressure { value },
        TestKind::PolyPressure(key, value) => Message::PolyPressure { key, value, id: NoteId::NONE },
    };
    PluginEvent { channel: 0, note_id: PluginEvent::NO_ID, message }
}

/// How a built-in's ledger reads MIDI channels: as the instrument itself acts on them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channels {
    /// Every channel plays the instrument as one (the four omni instruments).
    Omni,
    /// Notes keep their channel; the sustain pedal and the safety controllers act on every voice
    /// whatever their channel (the Sampler).
    Notes,
}

/// A built-in's event as the delivery log writes it (feature `testing`): integers and named
/// variants only, no float formatting. Each instrument states its mapping where it implements it.
pub trait Logged {
    /// The event's line in the log.
    #[cfg(feature = "testing")]
    fn logged(&self) -> String;
}

/// The queue of one built-in instrument instance.
#[derive(Debug, Clone)]
pub struct Queue<K> {
    ledger: Ledger,
    /// Sorted by offset, then arrival.
    items: Vec<Item<K>>,
    ordinary: usize,
    slots: [bool; SAFETY_SLOTS],
    /// Which channels the ledger keeps apart.
    channels: Channels,
    pub refusals: Refusals,
    /// Test seam (feature `testing`): the delivery log while a test observes it (`None`
    /// otherwise, so nothing is logged or allocated), the frames of the calls before the current
    /// one, and the current frame of delivery within it.
    #[cfg(feature = "testing")]
    obs: Option<Vec<String>>,
    #[cfg(feature = "testing")]
    clock: u64,
    #[cfg(feature = "testing")]
    now: u64,
    /// Test seam (feature `testing`): what the Sampler's core applied in the current call, with
    /// the frames it applied them at, to be logged in place of the queue's offsets.
    #[cfg(feature = "testing")]
    applied: Option<Vec<(u32, K)>>,
}

impl<K: Copy + Logged> Queue<K> {
    /// An empty queue, its storage allocated here (control thread).
    #[must_use]
    pub fn new(channels: Channels) -> Self {
        Self {
            ledger: Ledger::new(),
            items: Vec::with_capacity(QUEUE),
            ordinary: 0,
            slots: [false; SAFETY_SLOTS],
            channels,
            refusals: Refusals::default(),
            #[cfg(feature = "testing")]
            obs: None,
            #[cfg(feature = "testing")]
            clock: 0,
            #[cfg(feature = "testing")]
            now: 0,
            #[cfg(feature = "testing")]
            applied: None,
        }
    }

    /// The ledger (read only).
    #[must_use]
    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    /// Everything queued, in delivery order.
    #[must_use]
    pub fn items(&self) -> &[Item<K>] {
        &self.items
    }

    /// Events queued.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Events queued for the instrument to apply (the queue less its bookkeeping items).
    #[must_use]
    pub fn pending(&self) -> usize {
        self.items.iter().filter(|it| it.kind.is_some()).count()
    }

    /// Nothing queued.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The queue's allocated capacity, in items (storage accounting).
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.items.capacity()
    }

    /// Ordinary events queued.
    #[must_use]
    pub fn ordinary(&self) -> usize {
        self.ordinary
    }

    /// Item `i` (in delivery order).
    #[must_use]
    pub fn get(&self, i: usize) -> Option<Item<K>> {
        self.items.get(i).copied()
    }

    /// Queues an item after every item at or before its offset (time order, then arrival). The
    /// capacity holds everything admission permits, so this never refuses an admitted item.
    fn insert(items: &mut Vec<Item<K>>, offset: usize, kind: Option<K>, tag: Tag) {
        if items.len() >= items.capacity() {
            return;
        }
        let pos = items.iter().rposition(|q| q.offset <= offset).map_or(0, |i| i + 1);
        items.insert(pos, Item { offset, kind, tag });
    }

    /// The offset of entry `i`'s queued start, if it is still queued.
    fn start_offset(items: &[Item<K>], i: u16) -> Option<usize> {
        items.iter().find(|q| q.tag == Tag::Start(i)).map(|q| q.offset)
    }

    /// Admits `ev` at `offset`. `kind(ev, native)` is the instrument's reading of an event (with
    /// the native id of the entry it starts or releases, [`PluginEvent::NO_ID`] otherwise); `None`
    /// is an event the instrument does not read, accepted and dropped. `true` means stored: a start
    /// with an entry for its release, a release in its entry (never refused), a release of nothing
    /// (accepted as nothing), a safety controller's implied releases (its own forwarding may be
    /// refused, counted), an ordinary event within the allowance. `false` at once for a start at a
    /// full ledger or an ordinary event at a full allowance (counted).
    pub fn admit(&mut self, offset: usize, ev: &PluginEvent, kind: impl Fn(&PluginEvent, i32) -> Option<K>) -> bool {
        let Some(read) = kind(ev, PluginEvent::NO_ID) else { return true };
        // The channel the instrument acts on: one for everything (omni), or one for its pedal
        // and safety controllers.
        let fold = match self.channels {
            Channels::Omni => true,
            Channels::Notes => matches!(ev.message, Message::Control { .. }),
        };
        let ev = if fold { PluginEvent { channel: 0, ..*ev } } else { *ev };
        match self.ledger.admit(&ev) {
            Verdict::Start(i) => {
                let native = self.ledger.get(i).map_or(PluginEvent::NO_ID, |e| e.native);
                Self::insert(&mut self.items, offset, kind(&ev, native), Tag::Start(i));
                true
            }
            Verdict::Release(i) => {
                let native = self.ledger.get(i).map_or(PluginEvent::NO_ID, |e| e.native);
                // Never ahead of its own start, whatever offsets the host gave them.
                let at = Self::start_offset(&self.items, i).map_or(offset, |s| s.max(offset));
                Self::insert(&mut self.items, at, kind(&ev, native), Tag::Release(i));
                true
            }
            Verdict::Nothing => true,
            Verdict::Safety => {
                self.safety(offset, &ev, read, &kind);
                true
            }
            Verdict::Ordinary => {
                if self.ordinary < ORDINARY {
                    self.ordinary += 1;
                    let tag = if matches!(ev.message, Message::Control { cc, .. } if is_pedal(cc)) { Tag::Value } else { Tag::Ordinary };
                    Self::insert(&mut self.items, offset, Some(read), tag);
                    true
                } else {
                    self.refusals.ordinary = self.refusals.ordinary.saturating_add(1);
                    false
                }
            }
            Verdict::Refused => {
                self.refusals.starts = self.refusals.starts.saturating_add(1);
                false
            }
        }
    }

    /// A safety controller: its implied releases go into their entries at its offset, then the
    /// controller itself from its reserved slot (or the ordinary allowance for a repeat).
    fn safety(&mut self, offset: usize, ev: &PluginEvent, read: K, kind: &impl Fn(&PluginEvent, i32) -> Option<K>) {
        let Message::Control { cc, .. } = ev.message else { return };
        let ch = ev.channel & 0x0F;
        let slot = slot_of(ch, cc).filter(|&s| self.slots.get(s).is_some_and(|used| !*used));
        let forwarded = slot.is_some() || self.ordinary < ORDINARY;
        // The channels whose entries the controller releases: its own, or every channel's notes
        // where the instrument's All Notes Off and All Sound Off act on every voice.
        let every = self.channels == Channels::Notes && matches!(cc, CC_ALL_SOUND_OFF | CC_ALL_NOTES_OFF);
        let notes = matches!(cc, CC_ALL_SOUND_OFF | CC_ALL_NOTES_OFF);
        // Entries of the controller's scope whose release is already queued for a later frame (and
        // whose start is not): the controller ends their note or press first and supersedes that
        // release, which, left queued, would keep the entry owned (holding the key against a later
        // note's own note-off) and act later on whatever the key or pedal does by then.
        let mut stale = [0u64; ENTRIES.div_ceil(64)];
        for (i, e) in self.ledger.iter() {
            let scope =
                (every || e.channel == ch) && (if notes { matches!(e.owner, Owner::Note { .. }) } else { matches!(e.owner, Owner::Pedal { .. }) });
            let later = |q: &Item<K>| q.offset > offset;
            if scope
                && e.release == Release::Queued
                && !self.items.iter().any(|q| q.tag == Tag::Start(i) && later(q))
                && self.items.iter().any(|q| matches!(q.tag, Tag::Release(j) | Tag::Implied(j) if j == i) && later(q))
                && let Some(word) = stale.get_mut(usize::from(i) / 64)
            {
                *word |= 1 << (i % 64);
            }
        }
        let items = &mut self.items;
        let channels = if every { 0..16 } else { ch..ch + 1 };
        for ch in channels {
            self.ledger.imply(ch, cc, |i, e| {
                let start = Self::start_offset(items, i);
                match start {
                    // The controller applied at its frame releases this entry: bookkeeping only.
                    Some(s) if forwarded && s <= offset => Self::insert(items, offset, None, Tag::Implied(i)),
                    None if forwarded => Self::insert(items, offset, None, Tag::Implied(i)),
                    // Its start comes after the controller, or the controller is not forwarded: the
                    // instrument's own release event, never ahead of its start.
                    _ => {
                        let at = start.map_or(offset, |s| s.max(offset));
                        let release = e.release_event();
                        match kind(&release, e.native) {
                            Some(k) => Self::insert(items, at, Some(k), Tag::Release(i)),
                            None => Self::insert(items, at, None, Tag::Implied(i)),
                        }
                    }
                }
            });
        }
        // The superseded releases, oldest first, moved to the controller's frame ahead of it: the
        // same release the host sent, its payload and identity kept (ADR 0059, Decision 1), nothing
        // left at its former frame, never ahead of its start (the stale condition above).
        loop {
            let next = self
                .ledger
                .iter()
                .filter(|(i, _)| stale.get(usize::from(*i) / 64).is_some_and(|w| w & (1 << (i % 64)) != 0))
                .min_by_key(|(_, e)| e.seq)
                .map(|(i, e)| (i, *e));
            let Some((i, _)) = next else { break };
            if let Some(word) = stale.get_mut(usize::from(i) / 64) {
                *word &= !(1 << (i % 64));
            }
            if let Some(pos) = self.items.iter().position(|q| matches!(q.tag, Tag::Release(j) | Tag::Implied(j) if j == i) && q.offset > offset) {
                let it = self.items.remove(pos);
                Self::insert(&mut self.items, offset, it.kind, it.tag);
            }
        }
        // CC 121 ends the pedal state: its queued values after the controller (down-class and
        // up-class, after its queued release too) go with it; a press queued after the controller
        // keeps its own values (those after its start).
        if cc == CC_RESET_CONTROLLERS {
            let ledger = &self.ledger;
            let later_press = self.items.iter().position(|q| {
                q.offset > offset
                    && matches!(q.tag, Tag::Start(j) if ledger.get(j).is_some_and(|e| matches!(e.owner, Owner::Pedal { .. }) && (every || e.channel == ch)))
            });
            let end = later_press.unwrap_or(self.items.len());
            let (ordinary, mut k) = (&mut self.ordinary, 0usize);
            self.items.retain(|q| {
                let cancel = k < end && q.tag == Tag::Value && q.offset > offset;
                k += 1;
                if cancel {
                    *ordinary = ordinary.saturating_sub(1);
                }
                !cancel
            });
        }
        match slot {
            Some(s) => {
                if let Some(used) = self.slots.get_mut(s) {
                    *used = true;
                }
                Self::insert(&mut self.items, offset, Some(read), Tag::Slot(s as u8));
            }
            None if forwarded => {
                self.ordinary += 1;
                Self::insert(&mut self.items, offset, Some(read), Tag::Ordinary);
            }
            None => self.refusals.forwarding = self.refusals.forwarding.saturating_add(1),
        }
    }

    /// Items due at frame `n` of the current call (offset at or before it), counted from the front.
    #[must_use]
    pub fn due(&mut self, n: usize) -> usize {
        #[cfg(feature = "testing")]
        {
            self.now = n as u64;
        }
        self.items.iter().take_while(|it| it.offset <= n).count()
    }

    /// The instrument applies `it` (call it before acting on the item's kind): a start is handed,
    /// a release frees its entry (in-process delivery cannot fail), a slot or an ordinary event
    /// gives its room back.
    pub fn deliver(&mut self, it: &Item<K>) {
        #[cfg(feature = "testing")]
        self.log_delivery(it);
        self.settle_item(it);
    }

    /// An item's ledger bookkeeping (see [`Queue::deliver`]).
    fn settle_item(&mut self, it: &Item<K>) {
        match it.tag {
            Tag::Start(i) => self.ledger.start_handed(i),
            Tag::Release(i) | Tag::Implied(i) => self.ledger.free_entry(i),
            Tag::Slot(s) => {
                if let Some(used) = self.slots.get_mut(usize::from(s)) {
                    *used = false;
                }
            }
            Tag::Ordinary | Tag::Value => self.ordinary = self.ordinary.saturating_sub(1),
            // The instrument's release of everything: every release the action owed is delivered.
            Tag::Panic => self.ledger.settle(),
        }
    }

    /// Drops the first `n` items (applied).
    pub fn drain(&mut self, n: usize) {
        let n = n.min(self.items.len());
        self.items.drain(..n);
    }

    /// After a call of `frames`: what was not reached waits for the next call, its offsets moved
    /// back by `frames` (order kept).
    pub fn advance(&mut self, frames: usize) {
        for it in &mut self.items {
            it.offset = it.offset.saturating_sub(frames);
        }
        #[cfg(feature = "testing")]
        {
            self.clock += frames as u64;
        }
    }

    /// The Sampler's core was handed every queued event in one call of `frames` (an event offset
    /// past the call acts after its last frame): their bookkeeping, then nothing is queued.
    pub fn hand_all(&mut self, frames: usize) {
        #[cfg(feature = "testing")]
        self.log_handed(frames);
        for i in 0..self.items.len() {
            if let Some(it) = self.items.get(i).copied() {
                self.settle_item(&it);
            }
        }
        self.items.clear();
        #[cfg(feature = "testing")]
        {
            self.clock += frames as u64;
        }
        let _ = frames;
    }

    /// Notes of `key` on `channel` (any channel for an omni instrument) whose start the instrument
    /// applied and whose release it has not: the keys it still holds by ownership.
    #[must_use]
    pub fn held(&self, channel: u8, key: u8) -> bool {
        let ch = if self.channels == Channels::Omni { 0 } else { channel & 0x0F };
        self.ledger.iter().any(|(_, e)| e.start == Start::Handed && e.channel == ch && matches!(e.owner, Owner::Note { key: k, .. } if k == key))
    }

    /// The All MIDI Notes Off action (ADR 0059, Decision 4): every start still queued is cancelled
    /// with its release; every entry the instrument holds open owes its release. `all_off` (the
    /// instrument's own release of everything, queued at offset 0 once) realizes those releases:
    /// the entries are marked as handed to it, and applying it frees them. An entry whose release
    /// `all_off` does not realize (`own` gives the instrument's release event for it) gets that
    /// release at offset 0 instead, oldest first. Nothing is reset.
    pub fn panic(&mut self, all_off: K, own: impl Fn(&Entry) -> Option<K>) {
        // Every entry whose start the instrument applied is released by the action now, whether
        // its release was still open or already queued for a later frame.
        let mut owed = [0u64; ENTRIES.div_ceil(64)];
        for (i, e) in self.ledger.iter() {
            if e.start == Start::Handed
                && e.release != Release::Handed
                && let Some(word) = owed.get_mut(usize::from(i) / 64)
            {
                *word |= 1 << (i % 64);
            }
        }
        let is_owed = |owed: &[u64], i: u16| owed.get(usize::from(i) / 64).is_some_and(|w| w & (1 << (i % 64)) != 0);
        let items = &mut self.items;
        self.ledger.release_all(false, |i, what, _: &Entry| {
            if what == Settle::Cancel {
                items.retain(|it| !matches!(it.tag, Tag::Start(j) | Tag::Release(j) | Tag::Implied(j) if j == i));
            }
        });
        // Every queued pedal value change depended on a press the action cancels or releases: it is
        // cancelled with it, so no queued event presses the pedal without a reservation.
        let ordinary = &mut self.ordinary;
        self.items.retain(|it| {
            let value = it.tag == Tag::Value;
            if value {
                *ordinary = ordinary.saturating_sub(1);
            }
            !value
        });
        // A release already queued for an entry the action releases is settled by the action, at its
        // boundary: it is dropped, so it cannot end a note or lift a press admitted after the
        // action. Every other queued event (controllers, bend, pressure, safety controllers) keeps
        // its frame and its order.
        self.items.retain(|it| !matches!(it.tag, Tag::Release(j) | Tag::Implied(j) if is_owed(&owed, j)));
        // Releases `all_off` does not realize: the instrument's own event, oldest first.
        loop {
            let next =
                self.ledger.iter().filter(|(i, e)| is_owed(&owed, *i) && own(e).is_some()).min_by_key(|(_, e)| e.seq).map(|(i, e)| (i, own(e)));
            let Some((i, kind)) = next else { break };
            if let Some(word) = owed.get_mut(usize::from(i) / 64) {
                *word &= !(1 << (i % 64));
            }
            Self::insert(&mut self.items, 0, kind, Tag::Release(i));
        }
        for (w, word) in owed.iter().enumerate() {
            for b in 0..64 {
                if word & (1 << b) != 0 {
                    self.ledger.release_handed((w * 64 + b) as u16);
                }
            }
        }
        if !self.items.iter().any(|it| it.tag == Tag::Panic) {
            Self::insert(&mut self.items, 0, Some(all_off), Tag::Panic);
        }
    }

    /// A proven reset (the instrument's power-on reset, Decision 3d): nothing queued, nothing owed.
    pub fn clear(&mut self) {
        self.items.clear();
        self.ledger.clear();
        self.ordinary = 0;
        self.slots = [false; SAFETY_SLOTS];
    }
}

// ---- The delivery log (feature `testing`): what the instrument was handed, exactly ----

#[cfg(feature = "testing")]
impl<K: Copy + Logged> Queue<K> {
    /// Test seam: starts (or, `false`, stops) logging every item the instrument is handed and the
    /// instrument's state lines, frames counted from here. Allocates; never while not observing.
    pub fn observe(&mut self, on: bool) {
        self.obs = on.then(Vec::new);
        self.clock = 0;
        self.now = 0;
    }

    /// Test seam: whether a test observes this queue.
    #[must_use]
    pub fn observing(&self) -> bool {
        self.obs.is_some()
    }

    /// Test seam: the log so far (it keeps observing, emptied).
    pub fn take_log(&mut self) -> Vec<String> {
        self.obs.as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// Test seam: the instrument's semantic state after a call (`line`), at the frame the call
    /// ended.
    pub fn observe_state(&mut self, line: &str) {
        let (clock, owned) = (self.clock, self.ledger.outstanding());
        if let Some(log) = self.obs.as_mut() {
            log.push(format!("f={clock} state {line} owned={owned}"));
        }
    }

    /// Test seam: what the Sampler's core applied in the call about to be handed, in order, with
    /// the frames it applied them at.
    pub fn core_applied(&mut self, applied: Vec<(u32, K)>) {
        if self.obs.is_some() {
            self.applied = Some(applied);
        }
    }

    /// The Sampler's call, logged from what its core applied: the queue's events in order, each
    /// paired with the core's next application (its frame and the event the core actually applied);
    /// bookkeeping items (`None`) at their offset, marked; anything the core applied beyond the
    /// queue's events after them. A delay, a drop or a swap in the core shows in the lines.
    fn log_handed(&mut self, frames: usize) {
        let Some(applied) = self.applied.take() else {
            for i in 0..self.items.len() {
                if let Some(it) = self.items.get(i).copied() {
                    self.now = it.offset.min(frames) as u64;
                    self.log_delivery(&it);
                }
            }
            return;
        };
        let mut next = applied.into_iter();
        for i in 0..self.items.len() {
            let Some(it) = self.items.get(i).copied() else { continue };
            let tag = self.tag_name(it.tag);
            let clock = self.clock;
            let line = match it.kind {
                Some(_) => match next.next() {
                    Some((frame, kind)) => format!("f={} o={} {tag} {}", clock + u64::from(frame), it.offset, kind.logged()),
                    None => format!("f=- o={} {tag} not-applied", it.offset),
                },
                None => format!("f={} o={} {tag} bookkeeping", clock + it.offset.min(frames) as u64, it.offset),
            };
            if let Some(log) = self.obs.as_mut() {
                log.push(line);
            }
        }
        for (frame, kind) in next {
            let line = format!("f={} core-only {}", self.clock + u64::from(frame), kind.logged());
            if let Some(log) = self.obs.as_mut() {
                log.push(line);
            }
        }
    }

    /// A tag's name in the log: entries by sequence, safety slots by controller and channel.
    fn tag_name(&self, tag: Tag) -> String {
        let seq = |i: u16| self.ledger.get(i).map_or(u64::MAX, |e| e.seq);
        match tag {
            Tag::Start(i) => format!("start#{}", seq(i)),
            Tag::Release(i) => format!("release#{}", seq(i)),
            Tag::Implied(i) => format!("implied#{}", seq(i)),
            Tag::Slot(s) => {
                let name = ["all-sound-off", "reset-controllers", "all-notes-off"].get(usize::from(s % 3)).copied().unwrap_or("slot");
                format!("{name}-slot-ch{}", s / 3)
            }
            Tag::Ordinary => "ordinary".to_string(),
            Tag::Value => "value".to_string(),
            Tag::Panic => "panic".to_string(),
        }
    }

    /// Test seam: carries `from`'s observation over (an instrument replaced whole by a restore).
    pub fn adopt_observer(&mut self, from: &mut Queue<K>) {
        self.obs = from.obs.take();
        self.clock = from.clock;
        self.applied = from.applied.take();
    }

    /// One delivered item: the frame it took effect at, its offset in the call, what it is to the
    /// ledger (entries named by sequence) and what the instrument applies.
    fn log_delivery(&mut self, it: &Item<K>) {
        if self.obs.is_none() {
            return;
        }
        let tag = self.tag_name(it.tag);
        let what = it.kind.as_ref().map_or_else(|| "bookkeeping".to_string(), Logged::logged);
        let line = format!("f={} o={} {tag} {what}", self.clock + self.now, it.offset);
        if let Some(log) = self.obs.as_mut() {
            log.push(line);
        }
    }
}

// ---- The state record (feature `testing`; ADR 0029, amendment for #742) ----
//
// A build-local test record (the transplant harness and fingerprints of one build), not session
// state: nothing saves or reads it across builds, it carries no schema version, and a record from
// another layout is refused by the typed reader, never migrated.

#[cfg(feature = "testing")]
impl<K: Copy + Logged> Queue<K> {
    /// Test seam (feature `testing`, #742): the complete state: the ledger (index-free), every
    /// queued item (offset, tag with its entry named by sequence, and its kind through `kind`), the
    /// ordinary count, the slots and the refusals.
    pub fn record_state(&self, w: &mut transit_state_record::Writer<'_>, kind: impl Fn(&K, &mut transit_state_record::Writer<'_>)) {
        // The delivery log is a test observation, not state.
        let Queue { ledger, items, ordinary, slots, channels, refusals, obs: _, clock: _, now: _, applied: _ } = self;
        ledger.record_state(w);
        w.usize(items.len());
        for it in items {
            w.usize(it.offset);
            tag_record(it.tag, ledger, w);
            w.present(it.kind.as_ref(), |w, k| kind(k, w));
        }
        w.usize(*ordinary);
        slots.iter().for_each(|&s| w.bool(s));
        w.bool(*channels == Channels::Omni);
        w.u64(refusals.starts);
        w.u64(refusals.ordinary);
        w.u64(refusals.forwarding);
    }

    /// Test seam (feature `testing`, #742): sets what [`Queue::record_state`] wrote.
    pub fn restore_state(
        &mut self,
        r: &mut transit_state_record::Reader<'_>,
        kind: impl Fn(&mut transit_state_record::Reader<'_>) -> Option<K>,
    ) -> Option<()> {
        // The delivery log is a test observation, not state.
        let Queue { ledger, items, ordinary, slots, channels, refusals, obs: _, clock: _, now: _, applied: _ } = self;
        ledger.restore_state(r)?;
        let n = r.usize().filter(|&n| n <= items.capacity())?;
        items.clear();
        for _ in 0..n {
            let offset = r.usize()?;
            let tag = tag_restore(r, ledger)?;
            let kind = r.present(|r| kind(r))?;
            items.push(Item { offset, kind, tag });
        }
        *ordinary = r.usize().filter(|&o| o <= ORDINARY)?;
        for s in slots.iter_mut() {
            *s = r.bool()?;
        }
        (r.bool()? == (*channels == Channels::Omni)).then_some(())?;
        refusals.starts = r.u64()?;
        refusals.ordinary = r.u64()?;
        refusals.forwarding = r.u64()?;
        Some(())
    }
}

#[cfg(feature = "testing")]
fn tag_record(tag: Tag, ledger: &Ledger, w: &mut transit_state_record::Writer<'_>) {
    let seq = |i: u16| ledger.get(i).map_or(u64::MAX, |e| e.seq);
    match tag {
        Tag::Start(i) => {
            w.u8(0);
            w.u64(seq(i));
        }
        Tag::Release(i) => {
            w.u8(1);
            w.u64(seq(i));
        }
        Tag::Implied(i) => {
            w.u8(2);
            w.u64(seq(i));
        }
        Tag::Slot(s) => {
            w.u8(3);
            w.u8(s);
        }
        Tag::Ordinary => w.u8(4),
        Tag::Panic => w.u8(5),
        Tag::Value => w.u8(6),
    }
}

#[cfg(feature = "testing")]
fn tag_restore(r: &mut transit_state_record::Reader<'_>, ledger: &Ledger) -> Option<Tag> {
    let slot = |r: &mut transit_state_record::Reader<'_>| r.u64().and_then(|s| ledger.slot_of_seq(s));
    Some(match r.u8()? {
        0 => Tag::Start(slot(r)?),
        1 => Tag::Release(slot(r)?),
        2 => Tag::Implied(slot(r)?),
        3 => Tag::Slot(r.u8()?),
        4 => Tag::Ordinary,
        6 => Tag::Value,
        5 => Tag::Panic,
        _ => return None,
    })
}
