//! Where playback was at each output frame lately while it follows a clock (#940): for each block the
//! callback rendered, the musical position of its first output frame and the rate it was played at, and
//! each place where playback stopped. What was played to a frame some thousand frames back is read here
//! where it was played, whatever the tempo did since and whatever stop lies between.
//!
//! An entry is written after the follow step, from what the step left: a step that slows or holds a
//! block has already done so, so the rate here is the one used, never the one proposed. A frame no
//! block has been rendered for has no position yet; the last rate is never carried on past it.
//!
//! Allocated on Main. A block writes one entry and a lookup is a binary search, so the audio thread
//! neither allocates nor does unbounded work.
#![cfg_attr(not(test), expect(dead_code, reason = "nothing writes the history yet"))]

/// The entries kept: 2.7 seconds of 32-frame blocks at 48 kHz, longer with larger blocks.
pub(super) const KEPT: usize = 4096;

/// No part: played before the pass, after it, or with none.
const NO_PART: u16 = u16::MAX;
/// The entry is no block: playback stood still from it to the next one.
const STANDING: u16 = u16::MAX - 1;

/// A block about to be rendered, in output frames.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Block {
    /// The output frame presenting its first render frame, or the first one after it.
    pub(super) first: u64,
    /// The output frames it is presented over (0: a block shorter than one of them).
    pub(super) frames: u32,
    /// The musical position at `first`, in Clock ticks from the session's top.
    pub(super) q: f64,
    /// Clock ticks per output frame, as played: 0 while the step holds playback.
    pub(super) v: f64,
}

/// One entry: a block, or a place where playback stopped.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Entry {
    first: u64,
    q: f64,
    v: f64,
    frames: u32,
    part: u16,
}
const _: () = assert!(std::mem::size_of::<Entry>() == 32);

impl Entry {
    fn stopped(&self) -> bool {
        self.part == STANDING
    }

    fn end(&self) -> u64 {
        self.first.saturating_add(u64::from(self.frames))
    }

    fn at(&self, frame: u64) -> f64 {
        self.q + self.v * frame.saturating_sub(self.first) as f64
    }
}

/// What an output frame presented.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Heard {
    /// Playback, at this musical position (Clock ticks from the top): in a part of the pass, or outside it.
    Played { part: Option<u16>, q: f64 },
    /// Playback stood still.
    Stopped,
    /// The block holding this frame is not rendered yet: ask again when it is.
    NotYet,
    /// Older than what is kept, or before playback was followed at all.
    Gone,
}

/// The newest [`KEPT`] entries, a ring.
pub(super) struct History {
    ring: Box<[Entry]>,
    len: usize,
    /// The slot the next entry goes to.
    next: usize,
    /// The part the next block belongs to.
    part: u16,
}

impl History {
    /// On Main.
    pub(super) fn new() -> Self {
        Self { ring: vec![Entry::default(); KEPT].into_boxed_slice(), len: 0, next: 0, part: NO_PART }
    }

    /// The ring's slot of the `n`th entry kept, the oldest first.
    fn slot(&self, n: usize) -> usize {
        (self.next + KEPT - self.len + n) % KEPT
    }

    fn get(&self, n: usize) -> Option<&Entry> {
        if n < self.len { self.ring.get(self.slot(n)) } else { None }
    }

    fn get_mut(&mut self, n: usize) -> Option<&mut Entry> {
        if n >= self.len {
            return None;
        }
        let slot = self.slot(n);
        self.ring.get_mut(slot)
    }

    fn push(&mut self, entry: Entry) {
        if let Some(slot) = self.ring.get_mut(self.next) {
            *slot = entry;
        }
        self.next = (self.next + 1) % KEPT;
        self.len = (self.len + 1).min(KEPT);
    }

    /// Drops the newest entry.
    fn pop(&mut self) {
        if self.len > 0 {
            self.next = (self.next + KEPT - 1) % KEPT;
            self.len -= 1;
        }
    }

    /// The block about to be rendered. It begins where the one before it ends; when the output's rate
    /// changed between them, the one before ends where this one begins.
    pub(super) fn block(&mut self, block: Block) {
        let Block { first, frames, q, v } = block;
        if let Some(last) = self.len.checked_sub(1).and_then(|n| self.get_mut(n))
            && !last.stopped()
            && last.end() != first
            && first > last.first
        {
            last.frames = u32::try_from(first - last.first).unwrap_or(u32::MAX);
        }
        self.push(Entry { first, q, v, frames, part: self.part });
    }

    /// Playback stopped: `frame` is the first output frame that presents nothing of it. What was rendered
    /// for it and after it is never presented. Bounded by the blocks the converter renders ahead.
    pub(super) fn stop(&mut self, frame: u64) {
        while self.len > 0 && self.get(self.len - 1).is_some_and(|e| e.first >= frame && !e.stopped()) {
            self.pop();
        }
        let standing = match self.len.checked_sub(1).and_then(|n| self.get_mut(n)) {
            Some(last) if last.stopped() => true,
            Some(last) => {
                last.frames = last.frames.min(u32::try_from(frame.saturating_sub(last.first)).unwrap_or(u32::MAX));
                false
            }
            None => false,
        };
        if !standing {
            self.push(Entry { first: frame, q: 0.0, v: 0.0, frames: 0, part: STANDING });
        }
    }

    /// From `frame` on, playback belongs to `part` (none: to no part). `frame` lies in a block already
    /// rendered, at the end of the last one, or before the first one of a start the converter leads in to.
    /// Bounded by the blocks the converter renders ahead.
    pub(super) fn part_from(&mut self, frame: u64, part: Option<u16>) {
        self.part = part.unwrap_or(NO_PART);
        // The blocks from `frame` on.
        let mut n = self.len;
        while n > 0 && self.get(n - 1).is_some_and(|e| e.first >= frame && !e.stopped()) {
            n -= 1;
            let part = self.part;
            if let Some(entry) = self.get_mut(n) {
                entry.part = part;
            }
        }
        let holds = n.checked_sub(1).and_then(|n| self.get(n)).copied();
        if let Some(entry) = holds
            && !entry.stopped()
        {
            if frame < entry.end() {
                self.divide(n - 1, frame);
            }
            return;
        }
        // The converter leads in: the part begins before the frame that presents its first block. Its
        // position there is read back from that block, and so are the frames between.
        if part.is_some()
            && let Some(block) = self.get_mut(n)
            && block.first > frame
        {
            let ahead = block.first - frame;
            block.q -= block.v * ahead as f64;
            block.frames = block.frames.saturating_add(u32::try_from(ahead).unwrap_or(u32::MAX));
            block.first = frame;
        }
    }

    /// Cuts the `n`th entry in two at `frame`; the second one is of the current part.
    fn divide(&mut self, n: usize, frame: u64) {
        let Some(whole) = self.get(n).copied() else { return };
        // The entries after it move up by one: those rendered ahead.
        let evicts = self.len == KEPT;
        let last = self.get(self.len - 1).copied().unwrap_or(whole);
        self.push(last);
        let n = if evicts { n.checked_sub(1) } else { Some(n) };
        let second = n.map_or(0, |n| n + 1);
        let mut to = self.len - 1;
        while to > second {
            if let (Some(entry), Some(slot)) = (self.get(to - 1).copied(), self.get_mut(to)) {
                *slot = entry;
            }
            to -= 1;
        }
        let before = u32::try_from(frame - whole.first).unwrap_or(u32::MAX);
        if let Some(first) = n.and_then(|n| self.get_mut(n)) {
            first.frames = before;
        }
        let part = self.part;
        if let Some(second) = self.get_mut(second) {
            *second = Entry { first: frame, q: whole.at(frame), v: whole.v, frames: whole.frames - before, part };
        }
    }

    /// The newest entry that begins at or before `frame`: at most twelve halvings, one per bit of
    /// [`KEPT`].
    fn holding(&self, frame: u64) -> Option<usize> {
        if self.get(0)?.first > frame {
            return None;
        }
        let (mut low, mut high) = (0, self.len);
        while high - low > 1 {
            let mid = usize::midpoint(low, high);
            if self.get(mid)?.first <= frame { low = mid } else { high = mid }
        }
        Some(low)
    }

    /// What `frame` presented.
    pub(super) fn at(&self, frame: u64) -> Heard {
        let Some((n, entry)) = self.holding(frame).and_then(|n| Some((n, self.get(n)?))) else {
            return if self.len == 0 { Heard::NotYet } else { Heard::Gone };
        };
        if entry.stopped() {
            Heard::Stopped
        } else if frame < entry.end() {
            Heard::Played { part: (entry.part != NO_PART).then_some(entry.part), q: entry.at(frame) }
        } else if n + 1 == self.len {
            Heard::NotYet
        } else {
            Heard::Stopped
        }
    }

    /// The musical position at `frame` as an edge, and the rate there: `frame` may be the first one after the
    /// last block rendered, where a stop applied before the next block lies.
    pub(super) fn edge(&self, frame: u64) -> Option<(f64, f64)> {
        let entry = self.get(self.holding(frame)?)?;
        (!entry.stopped() && frame <= entry.end()).then(|| (entry.at(frame), entry.v))
    }
}

#[cfg(test)]
#[path = "pass_history_tests.rs"]
mod tests;
