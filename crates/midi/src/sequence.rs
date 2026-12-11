use serde::{Deserialize, Serialize};

/// A MIDI note. Times are in model ticks ([`crate::PPQ`] per quarter note).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Note {
    /// MIDI pitch 0..=127 (60 = middle C, shown as "C3").
    pub pitch: u8,
    /// Note-on velocity 1..=127.
    pub velocity: u8,
    /// Note-off (release) velocity 0..=127; 64 when the source had none.
    pub release_velocity: u8,
    /// MIDI channel 0..=15.
    pub channel: u8,
    /// Start in ticks.
    pub start: i64,
    /// Length in ticks; always > 0.
    pub length: i64,
}

impl Note {
    /// Tick at which the note ends (`start + length`, saturating).
    pub fn end(&self) -> i64 {
        self.start.saturating_add(self.length)
    }
}

/// Kind of a continuous / channel controller event.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum CtrlKind {
    /// Control change with the controller number 0..=127. Value 0..=127.
    Cc(u8),
    /// Pitch bend. Value is centred: -8192..=8191 (0 = no bend).
    PitchBend,
    /// Channel (mono) aftertouch. Value 0..=127.
    ChannelPressure,
    /// Polyphonic aftertouch for the given pitch. Value 0..=127.
    PolyPressure(u8),
    /// Program change. Value is the program number 0..=127.
    Program,
}

impl CtrlKind {
    /// Every kind's name, as commands take it ([`CtrlKind::name`]).
    pub const NAMES: [&'static str; 5] = ["cc", "pitch_bend", "channel_pressure", "poly_pressure", "program"];

    /// The values an event of this kind carries: -8192..=8191 for pitch bend (0 is no bend), 0..=127
    /// for every other kind.
    pub fn values(self) -> std::ops::RangeInclusive<i32> {
        match self {
            CtrlKind::PitchBend => -8192..=8191,
            _ => 0..=127,
        }
    }

    /// The kind's name without its number: `cc`, `pitch_bend`, `channel_pressure`, `poly_pressure`
    /// or `program`. Every control change shares `cc`, every poly aftertouch key `poly_pressure`.
    pub fn name(self) -> &'static str {
        match self {
            CtrlKind::Cc(_) => "cc",
            CtrlKind::PitchBend => "pitch_bend",
            CtrlKind::ChannelPressure => "channel_pressure",
            CtrlKind::PolyPressure(_) => "poly_pressure",
            CtrlKind::Program => "program",
        }
    }
}

/// A controller / channel event at a tick.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CtrlEvent {
    pub tick: i64,
    pub channel: u8,
    pub kind: CtrlKind,
    pub value: i32,
}

/// A sequence's notes (#676). Anyone can read them (`Deref` to `[Note]`), add, remove or reorder
/// them, but a stored note can change only inside [`crate::ops::edit_notes`], which moves each
/// note's polyphonic aftertouch with it: there is no `DerefMut` and no mutable iterator. A new
/// editor therefore cannot change a pitch or a start without the aftertouch following; the
/// compiler holds the rule. Serializes as the plain list it wraps.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Notes(pub(crate) Vec<Note>);

impl Notes {
    pub fn new() -> Self {
        Self(Vec::new())
    }
    pub fn with_capacity(n: usize) -> Self {
        Self(Vec::with_capacity(n))
    }
    pub fn push(&mut self, note: Note) {
        self.0.push(note);
    }
    pub fn extend_from_slice(&mut self, notes: &[Note]) {
        self.0.extend_from_slice(notes);
    }
    pub fn insert(&mut self, index: usize, note: Note) {
        self.0.insert(index, note);
    }
    /// Keeps the notes `keep` accepts (it sees each note read-only).
    pub fn retain(&mut self, keep: impl FnMut(&Note) -> bool) {
        self.0.retain(keep);
    }
    pub fn remove(&mut self, index: usize) -> Note {
        self.0.remove(index)
    }
    pub fn pop(&mut self) -> Option<Note> {
        self.0.pop()
    }
    pub fn truncate(&mut self, len: usize) {
        self.0.truncate(len);
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
    /// Reorders the notes (no note changes).
    pub fn sort_by_key<K: Ord>(&mut self, key: impl FnMut(&Note) -> K) {
        self.0.sort_by_key(key);
    }
    /// Takes the notes out as a plain list (a copy to work on is a new list, not the stored one).
    pub fn into_vec(self) -> Vec<Note> {
        self.0
    }
}

impl std::ops::Deref for Notes {
    type Target = [Note];
    fn deref(&self) -> &[Note] {
        &self.0
    }
}

impl From<Vec<Note>> for Notes {
    fn from(notes: Vec<Note>) -> Self {
        Self(notes)
    }
}

impl From<Notes> for Vec<Note> {
    fn from(notes: Notes) -> Self {
        notes.0
    }
}

impl FromIterator<Note> for Notes {
    fn from_iter<I: IntoIterator<Item = Note>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

impl IntoIterator for Notes {
    type Item = Note;
    type IntoIter = std::vec::IntoIter<Note>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a> IntoIterator for &'a Notes {
    type Item = &'a Note;
    type IntoIter = std::slice::Iter<'a, Note>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl Extend<Note> for Notes {
    fn extend<I: IntoIterator<Item = Note>>(&mut self, iter: I) {
        self.0.extend(iter);
    }
}

impl PartialEq<Vec<Note>> for Notes {
    fn eq(&self, other: &Vec<Note>) -> bool {
        self.0 == *other
    }
}

impl PartialEq<[Note]> for Notes {
    fn eq(&self, other: &[Note]) -> bool {
        self.0 == other
    }
}

impl PartialEq<Notes> for Vec<Note> {
    fn eq(&self, other: &Notes) -> bool {
        *self == other.0
    }
}

impl<const N: usize> PartialEq<[Note; N]> for Notes {
    fn eq(&self, other: &[Note; N]) -> bool {
        self.0 == other
    }
}

/// The MIDI content of a region or track.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sequence {
    /// Notes, sorted by `(start, pitch)` after [`Sequence::sort`]. Read-only but through
    /// [`crate::ops::edit_notes`] ([`Notes`]).
    pub notes: Notes,
    /// Controller events, sorted by tick after [`Sequence::sort`].
    pub ctrls: Vec<CtrlEvent>,
}

fn kind_key(k: CtrlKind) -> (u8, u8) {
    match k {
        CtrlKind::Cc(n) => (0, n),
        CtrlKind::PitchBend => (1, 0),
        CtrlKind::ChannelPressure => (2, 0),
        CtrlKind::PolyPressure(p) => (3, p),
        CtrlKind::Program => (4, 0),
    }
}

impl Sequence {
    /// Sorts notes by `(start, pitch, channel, length, velocity)` and controller events by tick
    /// (stable, so same-tick events keep their order).
    pub fn sort(&mut self) {
        self.notes.0.sort_by_key(|a| (a.start, a.pitch, a.channel, a.length, a.velocity));
        self.ctrls.sort_by_key(|c| c.tick);
    }

    /// Moves the whole sequence in time: `note` maps each note's `(start, length)` and `tick` each
    /// controller event's tick. Pitches, velocities and channels are untouched, and controller data
    /// is retimed by `tick` alone (not again through its note), so a split, a trim, an import or a
    /// take can shift or bound everything at once. Does not sort.
    pub fn retime(&mut self, mut note: impl FnMut(i64, i64) -> (i64, i64), tick: impl FnMut(i64) -> i64) {
        let mut tick = tick;
        for n in self.notes.0.iter_mut() {
            (n.start, n.length) = note(n.start, n.length);
        }
        for c in &mut self.ctrls {
            c.tick = tick(c.tick);
        }
    }

    /// The last tick covered by any note end or controller event (0 when empty).
    pub fn end_tick(&self) -> i64 {
        let n = self.notes.iter().map(Note::end).max();
        let c = self.ctrls.iter().map(|c| c.tick).max();
        match (n, c) {
            (Some(a), Some(b)) => a.max(b),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => 0,
        }
    }

    /// Notes whose start lies in the half-open range `[start, end)`.
    pub fn notes_in(&self, start: i64, end: i64) -> impl Iterator<Item = &Note> + '_ {
        self.notes.iter().filter(move |n| n.start >= start && n.start < end)
    }

    /// Removes duplicate notes (same channel, pitch and start; the longest one is kept) and
    /// duplicate controller events (same tick, channel and kind; the last one is kept, matching
    /// what a synth would end up with). Returns how many events were removed. The sequence is
    /// left sorted.
    pub fn remove_duplicates(&mut self) -> usize {
        let before = self.notes.len() + self.ctrls.len();
        // Longest first within each (start, pitch, channel) group, then keep the first.
        self.notes.0.sort_by(|a, b| (a.start, a.pitch, a.channel, b.length).cmp(&(b.start, b.pitch, b.channel, a.length)));
        self.notes.0.dedup_by(|later, kept| later.start == kept.start && later.pitch == kept.pitch && later.channel == kept.channel);

        self.ctrls.sort_by_key(|c| c.tick);
        let mut kept: Vec<CtrlEvent> = Vec::with_capacity(self.ctrls.len());
        for c in self.ctrls.drain(..) {
            // Within a tick, replace an earlier event of the same channel+kind.
            // Only events at the same tick (the tail of `kept`) can match.
            let slot =
                kept.iter_mut().rev().take_while(|k| k.tick == c.tick).find(|k| k.channel == c.channel && kind_key(k.kind) == kind_key(c.kind));
            match slot {
                Some(slot) => *slot = c,
                None => kept.push(c),
            }
        }
        self.ctrls = kept;
        self.sort();
        before - (self.notes.len() + self.ctrls.len())
    }
}
