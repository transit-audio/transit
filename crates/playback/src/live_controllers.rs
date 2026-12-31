//! The live controller state (ADR 0069 section 4.3, S1).
//!
//! For each live MIDI input stream (one input port as the ingress worker attached it), the audio
//! thread keeps the last value the stream sent for every controller kind on every channel: each
//! controller number except the parameter-number controllers (CC 6, 38, 96 to 101) and the
//! channel mode messages (CC 120 to 127), pitch bend, channel pressure and program: 115 kinds on
//! 16 channels, 1,840 entries. For a pedal that is the live input's own value, not the mix's
//! combined maximum over holders.
//!
//! Every live event the audio thread receives from a stream updates it, whether or not a pass
//! records. When a recording pass's capture starts (its latch, or its count-in's start), the audio
//! thread copies every written entry into the capture once ([`crate::midi_capture`]), keyed by
//! stream, a record of its own and never a timed event. The control side gives each of the pass's
//! tracks the entries of the streams its routes take, on the channels they admit
//! ([`attribute`]): two live inputs on one track are one live holder, ordered by sending order.
//!
//! **Invariant (maintainer, 2026-12-11): the live controller state that a punch-in on an armed
//! track needs is always present, for any number of tracks. No capacity limit evicts or drops it.**
//! It holds by construction, not by size:
//!
//! - The state is keyed by the input stream, never by track: every track a stream reaches (armed,
//!   monitored, or armed later) reads the one row of that stream, so no count of tracks enters.
//!   A track armed after the pedal went down reads the value its stream already holds.
//! - One row per stream slot: the ingress worker attaches at most [`STREAMS`] inputs at once and
//!   gives each a slot no other attached input holds (`ingress::pump`), and the row is indexed by
//!   that slot. No stream ever takes another's row; nothing is searched for or evicted.
//! - A slot passes to another input only after its input was detached (closed, unplugged). The row
//!   is reset at the new input's first message (its identity differs), and [`attribute`] reads a
//!   row only under the identity a track's route names, so a stale row is never read.
//! - The snapshot queue holds [`STREAMS`] x [`ENTRIES`] entries, every entry the table can hold,
//!   and is written once per pass: no entry of the snapshot is ever dropped. It copies only the
//!   rows of the streams the pass's tracks take (named when the pass is prepared) and only their
//!   written entries, so its cost follows what is in use.
//! - An audio device reopen carries the table with the inputs it carries (#760): the old Player
//!   hands its table over when it is dropped, the rows of inputs that did not survive are dropped,
//!   and the replacement's audio thread takes it before any message of the new runtime.
//!
//! What it leaves out, by rule: a value sent while no track received the stream. Transit opens an
//! input only while some track takes it (armed or input-monitored) or the MIDI Monitor, MIDI Learn
//! or a transport button needs it, and only a track's route carries the stream's messages to the
//! audio thread. Such a value never reached the instrument either, so leaving it out keeps the
//! take as it was heard.
//!
//! The table is allocated once, before the audio thread owns it; updating it and reading it out
//! are bounded and allocation free.

use transit_mix::Message;
use transit_model::TrackId;

/// Controller kinds per channel: 112 controller numbers, pitch bend, channel pressure, program.
pub const KINDS: usize = 115;
/// MIDI channels.
pub const CHANNELS: usize = 16;
/// Entries per stream.
pub const ENTRIES: usize = KINDS * CHANNELS;
/// Streams followed at once: the ingress worker attaches at most this many inputs, each in a slot
/// of its own below it.
pub const STREAMS: usize = crate::player::sources::PORTS;

const BEND: usize = 112;
const PRESSURE: usize = 113;
const PROGRAM: usize = 114;

/// The kind slot of controller `cc`, `None` for one the snapshot leaves out: CC 6, 38 and 96 to
/// 101 (a data-entry value without its parameter selected first) and 120 to 127 (commands).
#[must_use]
pub const fn cc_slot(cc: u8) -> Option<usize> {
    let n = cc as usize;
    match cc {
        6 | 38 | 96..=101 | 120..=u8::MAX => None,
        0..=5 => Some(n),
        7..=37 => Some(n - 1),
        39..=95 => Some(n - 2),
        102..=119 => Some(n - 8),
    }
}

/// The message a kind slot holds `value` for.
fn message(slot: usize, value: u16) -> Option<Message> {
    let byte = u8::try_from(value.min(127)).unwrap_or(127);
    Some(match slot {
        BEND => Message::PitchBend { value: value.min(16_383) },
        PRESSURE => Message::ChannelPressure { value: byte },
        PROGRAM => Message::Program { program: byte },
        s => Message::Control { cc: slot_cc(s)?, value: byte },
    })
}

/// The controller number of kind slot `slot` (the inverse of [`cc_slot`]).
fn slot_cc(slot: usize) -> Option<u8> {
    let cc = match slot {
        0..=5 => slot,
        6..=36 => slot + 1,
        37..=93 => slot + 2,
        94..=111 => slot + 8,
        _ => return None,
    };
    u8::try_from(cc).ok()
}

/// Is `message` one the live controller snapshot keeps (its value then goes into a pass as an entry
/// when the capture starts)?
pub(crate) fn held(message: &Message) -> bool {
    slot_of(message).is_some()
}

/// The kind slot and value of a live message the snapshot keeps, `None` for any other.
fn slot_of(message: &Message) -> Option<(usize, u16)> {
    match *message {
        Message::Control { cc, value } => cc_slot(cc).map(|s| (s, u16::from(value))),
        Message::PitchBend { value } => Some((BEND, value)),
        Message::ChannelPressure { value } => Some((PRESSURE, u16::from(value))),
        Message::Program { program } => Some((PROGRAM, u16::from(program))),
        Message::NoteOn { .. } | Message::NoteOff { .. } | Message::PolyPressure { .. } | Message::Control14 { .. } => None,
    }
}

/// A live input stream as a packet carries it: the ingress worker's slot for the input (below
/// [`STREAMS`]) and the input's identity, which no later input reuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stream {
    pub slot: u16,
    pub id: u64,
}

impl Stream {
    /// Not a live input stream (the interface's own audition, a test): never followed.
    pub const NONE: Stream = Stream { slot: u16::MAX, id: 0 };
}

/// One written entry as the audio thread copies it: the last value `stream` sent on `channel` for
/// one kind, and the order it was sent in among all the table's writes (larger is later).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamEntry {
    pub stream: u64,
    pub channel: u8,
    pub message: Message,
    pub order: u64,
}

/// One entry of a pass's snapshot, given to one of its tracks ([`attribute`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotEntry {
    pub track: TrackId,
    pub channel: u8,
    pub message: Message,
    pub order: u64,
}

/// One route a track takes live input through: the track, the stream's identity, and the
/// channels the route admits (bit per channel).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route {
    pub track: TrackId,
    pub stream: u64,
    pub channels: u16,
}

/// The snapshot entries of `routes`' tracks: each entry of a stream a route takes, on a channel it
/// admits, given to that route's track (a track takes a stream through one route); in sending
/// order. Control side.
pub fn attribute(entries: &[StreamEntry], routes: &[Route]) -> Vec<SnapshotEntry> {
    let mut out: Vec<SnapshotEntry> = Vec::new();
    for e in entries {
        for r in routes.iter().filter(|r| r.stream == e.stream && r.channels & (1 << (e.channel & 15)) != 0) {
            out.push(SnapshotEntry { track: r.track, channel: e.channel, message: e.message, order: e.order });
        }
    }
    out.sort_by_key(|e| e.order);
    out
}

/// One entry: the value, the order it was written in (0: never written) and the host arrival time
/// of the write ([`LiveControllers::observe_at`]; 0 when not known).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Entry {
    value: u16,
    order: u64,
    arrival: u64,
}

/// One write to the table of a kind the snapshot keeps (G8 as amended 2026-12-16): the slot, the
/// stream that held the row, the entry before the write and the entry it wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Write {
    row: u16,
    k: u16,
    id: u64,
    prior: Entry,
    now: Entry,
}

impl Write {
    /// Its place among all the table's writes: larger is later.
    pub(crate) fn order(&self) -> u64 {
        self.now.order
    }
}

/// One slot's entry as it stood at a press.
#[derive(Debug, Clone, Copy)]
struct Override {
    row: u16,
    k: u16,
    id: u64,
    at: Entry,
    /// The slot's history before the press is gone (its prior entry was itself written at or after
    /// the press): the snapshot keeps the live entry, as before the amendment.
    exhausted: bool,
}

/// The snapshot's entries as they stood at a press (G8 as amended 2026-12-16; N7(b)): the press's
/// replay fills them in its one forward pass over the ring, from the prior entries the ring keeps
/// beside each controller write; the snapshot copied at the same capture start reads them instead
/// of the live entries; the live table is never touched. A sparse set: at most [`Self::CAPACITY`]
/// slots (one per ring entry), a dense slot index checked against the list, so nothing is cleared
/// per press. Allocated once, before the audio thread owns it; every operation is bounded and
/// allocation free.
pub(crate) struct AtPress {
    index: Box<[[u16; ENTRIES]]>,
    list: Box<[Override]>,
    len: usize,
    /// The press the overrides were made for (`None`: no overrides).
    ticket: Option<crate::record::start::Ticket>,
}

impl AtPress {
    pub(crate) const CAPACITY: usize = 1024;

    /// Main.
    pub(crate) fn new() -> Self {
        let blank = Override { row: 0, k: 0, id: 0, at: Entry::default(), exhausted: false };
        AtPress { index: vec![[0; ENTRIES]; STREAMS].into_boxed_slice(), list: vec![blank; Self::CAPACITY].into_boxed_slice(), len: 0, ticket: None }
    }

    /// A press's replay begins: no override yet.
    pub(crate) fn begin(&mut self, ticket: crate::record::start::Ticket) {
        self.len = 0;
        self.ticket = Some(ticket);
    }

    /// After the capture start that may have read them: the overrides are spent.
    pub(crate) fn retire(&mut self) {
        self.len = 0;
        self.ticket = None;
    }

    fn find(&self, row: u16, k: u16) -> Option<usize> {
        let i = usize::from(*self.index.get(usize::from(row))?.get(usize::from(k))?);
        self.list[..self.len].get(i).filter(|o| o.row == row && o.k == k).map(|_| i)
    }

    /// The replay's next ring entry for slot `w`, in service order; `post` when it arrived at or
    /// after the press at `press`. The first such write after the press fixes the slot's state at the
    /// press as its prior entry, unless that prior entry was itself written at or after the press
    /// (its history is exhausted: false is returned and the slot keeps the live entry). A write
    /// before the press serviced after one of its slot's writes after it (arrival stamps out of
    /// order) is part of the state at the press. True when the slot follows the press exactly: its
    /// eligible changes are then replayed as timed events.
    pub(crate) fn see(&mut self, w: &Write, post: bool, press: u64) -> bool {
        match self.find(w.row, w.k) {
            Some(i) if self.list[i].id == w.id => {
                let o = &mut self.list[i];
                if !post && !o.exhausted {
                    o.at = w.now;
                }
                !o.exhausted
            }
            found if post => {
                let exhausted = w.prior.order != 0 && w.prior.arrival >= press;
                let o = Override { row: w.row, k: w.k, id: w.id, at: w.prior, exhausted };
                let i = match found {
                    Some(i) => i,
                    None if self.len < self.list.len() => {
                        self.len += 1;
                        self.len - 1
                    }
                    // One override per ring entry: never full.
                    None => return false,
                };
                self.list[i] = o;
                if let Some(slot) = self.index.get_mut(usize::from(w.row)).and_then(|r| r.get_mut(usize::from(w.k))) {
                    *slot = u16::try_from(i).unwrap_or(0);
                }
                !exhausted
            }
            _ => true,
        }
    }

    /// The entry slot `k` of `row`, held by stream `id`, had at the press, when the press changed it.
    fn at(&self, row: usize, id: u64, k: usize) -> Option<Entry> {
        self.ticket?;
        let (row, k) = (u16::try_from(row).ok()?, u16::try_from(k).ok()?);
        self.find(row, k).map(|i| self.list[i]).filter(|o| o.id == id && !o.exhausted).map(|o| o.at)
    }
}

/// The table: one row of [`ENTRIES`] per stream slot.
pub struct LiveControllers {
    /// The identity of the stream each row holds (`None`: never written).
    ids: [Option<u64>; STREAMS],
    entries: Box<[[Entry; ENTRIES]]>,
    /// Each row's written entries, in the order first written, and how many.
    written: Box<[[u16; ENTRIES]]>,
    counts: [usize; STREAMS],
    next: u64,
}

impl Default for LiveControllers {
    fn default() -> Self {
        LiveControllers {
            ids: [None; STREAMS],
            entries: vec![[Entry::default(); ENTRIES]; STREAMS].into_boxed_slice(),
            written: vec![[0; ENTRIES]; STREAMS].into_boxed_slice(),
            counts: [0; STREAMS],
            next: 0,
        }
    }
}

impl LiveControllers {
    /// A live `message` on `channel` arrived from `stream`: remember it if it is a kind the
    /// snapshot keeps. False only for a stream outside the worker's slots ([`Stream::NONE`]), which
    /// is no live input. Bounded and allocation free.
    pub fn observe(&mut self, stream: Stream, channel: u8, message: &Message) -> bool {
        if usize::from(stream.slot) >= STREAMS {
            return false;
        }
        self.observe_at(stream, channel, message, 0);
        true
    }

    /// [`LiveControllers::observe`] for a message that arrived at host time `arrival`: the write it
    /// made, with the slot's entry before it (G8 as amended 2026-12-16), `None` when it wrote
    /// nothing. Bounded and allocation free.
    pub(crate) fn observe_at(&mut self, stream: Stream, channel: u8, message: &Message, arrival: u64) -> Option<Write> {
        let row = usize::from(stream.slot);
        if row >= STREAMS {
            return None;
        }
        let (slot, value) = slot_of(message)?;
        if self.ids[row] != Some(stream.id) {
            // Another input in this slot: the one before it was detached, its state gone with it.
            let count = self.counts[row];
            let (written, entries) = (&self.written[row], &mut self.entries[row]);
            for &k in &written[..count] {
                entries[usize::from(k)] = Entry::default();
            }
            self.counts[row] = 0;
            self.ids[row] = Some(stream.id);
        }
        self.next = self.next.saturating_add(1);
        let k = usize::from(channel & 15) * KINDS + slot;
        let prior = self.entries[row][k];
        if prior.order == 0 {
            let n = self.counts[row];
            self.written[row][n] = u16::try_from(k).unwrap_or(0);
            self.counts[row] = n + 1;
        }
        let now = Entry { value, order: self.next, arrival };
        self.entries[row][k] = now;
        Some(Write { row: stream.slot, k: u16::try_from(k).unwrap_or(0), id: stream.id, prior, now })
    }

    /// Every written entry of the rows of `streams` (the reader sorts by `order`): at most
    /// `streams.len()` x [`ENTRIES`]. Bounded and allocation free.
    pub fn snapshot(&self, streams: &[u64], out: impl FnMut(StreamEntry)) {
        self.snapshot_at(streams, None, out);
    }

    /// [`LiveControllers::snapshot`], each slot a press changed read as it stood at the press
    /// (`at_press`; a slot unwritten then is left out) and in its original write order. Bounded and
    /// allocation free.
    pub(crate) fn snapshot_at(&self, streams: &[u64], at_press: Option<&AtPress>, mut out: impl FnMut(StreamEntry)) {
        for (row, id) in self.ids.iter().enumerate() {
            let Some(stream) = *id else { continue };
            if !streams.contains(&stream) {
                continue;
            }
            for &k in &self.written[row][..self.counts[row]] {
                let k = usize::from(k);
                let e = at_press.and_then(|p| p.at(row, stream, k)).unwrap_or(self.entries[row][k]);
                if e.order == 0 {
                    continue;
                }
                let channel = u8::try_from(k / KINDS).unwrap_or(0);
                if let Some(message) = message(k % KINDS, e.value) {
                    out(StreamEntry { stream, channel, message, order: e.order });
                }
            }
        }
    }

    /// Drop every row whose input is not among `streams` (the inputs an audio device reopen
    /// carried). Control side, before the table is handed to the replacement.
    pub fn retain_streams(&mut self, streams: &[u64]) {
        for row in 0..STREAMS {
            if self.ids[row].is_some_and(|id| !streams.contains(&id)) {
                let count = self.counts[row];
                for &k in &self.written[row][..count] {
                    self.entries[row][usize::from(k)] = Entry::default();
                }
                self.counts[row] = 0;
                self.ids[row] = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use transit_rt::testing::measure;

    fn cc(cc: u8, value: u8) -> Message {
        Message::Control { cc, value }
    }

    /// Every row's entries.
    fn entries(t: &LiveControllers) -> Vec<StreamEntry> {
        let all: Vec<u64> = t.ids.iter().flatten().copied().collect();
        let mut v = Vec::new();
        t.snapshot(&all, |e| v.push(e));
        v.sort_by_key(|e| e.order);
        v
    }

    const KEYS: Stream = Stream { slot: 3, id: 41 };

    fn route(track: u64, stream: Stream) -> Route {
        Route { track: TrackId(track), stream: stream.id, channels: u16::MAX }
    }

    fn pedal_of(got: &[SnapshotEntry], track: u64) -> Option<Message> {
        got.iter().rfind(|e| e.track == TrackId(track) && matches!(e.message, Message::Control { cc: 64, .. })).map(|e| e.message)
    }

    #[test]
    fn the_kinds_are_115_a_channel_and_leave_out_parameter_numbers_and_channel_mode() {
        let kept: Vec<u8> = (0..=127).filter(|&c| cc_slot(c).is_some()).collect();
        assert_eq!(kept.len(), 112);
        let slots: Vec<usize> = kept.iter().map(|&c| cc_slot(c).unwrap()).collect();
        assert_eq!(slots, (0..112).collect::<Vec<_>>(), "dense and in controller order");
        assert!(kept.iter().all(|&c| slot_cc(cc_slot(c).unwrap()) == Some(c)), "slot_cc inverts cc_slot");
        for c in [6, 38, 96, 101, 120, 127] {
            assert_eq!(cc_slot(c), None, "CC {c}");
        }
        assert_eq!(ENTRIES, 1_840);
    }

    #[test]
    fn the_last_value_per_kind_and_channel_with_its_order_and_no_allocation() {
        let mut t = LiveControllers::default();
        let ((), heap) = measure(|| {
            t.observe(KEYS, 0, &cc(64, 127));
            t.observe(KEYS, 0, &cc(1, 20));
            t.observe(KEYS, 1, &cc(64, 100));
            t.observe(KEYS, 0, &cc(64, 90));
            t.observe(KEYS, 0, &Message::PitchBend { value: 9_000 });
            t.observe(KEYS, 0, &cc(6, 5));
            t.observe(KEYS, 0, &cc(123, 0));
        });
        assert!(heap.is_zero(), "{heap:?}");
        let got: Vec<(u64, u8, Message, u64)> = entries(&t).iter().map(|e| (e.stream, e.channel, e.message, e.order)).collect();
        assert_eq!(
            got,
            vec![(41, 0, cc(1, 20), 2), (41, 1, cc(64, 100), 3), (41, 0, cc(64, 90), 4), (41, 0, Message::PitchBend { value: 9_000 }, 5)],
            "the half pedal as sent; CC 6 and 123 are not kept"
        );
    }

    /// The maintainer's invariant (2026-12-11): one keyboard (one stream) reaching 1, 9, 64 or 200
    /// MIDI tracks, one of them armed: every message arrives once per route that carries it, and
    /// the armed track's pedal and wheel are present whatever the count. The state is the
    /// stream's, never a track's, so no count of tracks can evict it. Base (the table keyed by
    /// track, 8 at once): from 9 tracks on, only the last message survived. Control: the row keyed
    /// by the packet's target track (a table of 8 tracks) instead of the stream's slot.
    #[test]
    fn one_stream_on_1_9_64_and_200_tracks_keeps_the_armed_tracks_state() {
        for tracks in [1u64, 9, 64, 200] {
            let mut t = LiveControllers::default();
            // Each message reaches every receiving track: the audio thread sees one packet per
            // route (the worker attaches at most 64 routes; the table does not count them).
            for message in [cc(64, 127), cc(1, 70), cc(7, 100)] {
                for _ in 0..tracks {
                    assert!(t.observe(KEYS, 0, &message));
                }
            }
            let armed = tracks - 1;
            let got = attribute(&entries(&t), &[route(armed, KEYS)]);
            assert_eq!(pedal_of(&got, armed), Some(cc(64, 127)), "{tracks} tracks");
            assert!(got.iter().any(|e| e.message == cc(1, 70)), "{tracks} tracks: the wheel");
        }
    }

    /// Several armed tracks on one stream each get its whole state; a track on another stream gets
    /// only that stream's. Control: `attribute` giving each entry to the first route only.
    #[test]
    fn several_armed_tracks_each_get_their_streams_state() {
        let mut t = LiveControllers::default();
        let other = Stream { slot: 9, id: 77 };
        t.observe(KEYS, 0, &cc(64, 127));
        t.observe(other, 0, &cc(64, 0));
        t.observe(other, 0, &cc(1, 33));
        let got = attribute(&entries(&t), &[route(1, KEYS), route(2, KEYS), route(3, KEYS), route(4, other)]);
        for armed in [1, 2, 3] {
            assert_eq!(pedal_of(&got, armed), Some(cc(64, 127)), "track {armed}");
        }
        assert_eq!(pedal_of(&got, 4), Some(cc(64, 0)));
        assert!(!got.iter().any(|e| e.track.0 < 4 && e.message == cc(1, 33)), "{got:?}");
    }

    /// The pedal went down while the stream reached another track (input-monitored); the track is
    /// armed afterwards and sends nothing before Record: its route names the stream, and the
    /// state is already there. Control: entries given only to tracks the stream's messages
    /// targeted.
    #[test]
    fn a_track_armed_after_the_pedal_went_down_gets_the_pedal() {
        let mut t = LiveControllers::default();
        t.observe(KEYS, 0, &cc(64, 127));
        // Armed later: no message reached it; only its route says which stream it takes.
        let got = attribute(&entries(&t), &[route(12, KEYS)]);
        assert_eq!(pedal_of(&got, 12), Some(cc(64, 127)));
    }

    /// A route admitting channel 3 only takes the stream's channel 3 state.
    #[test]
    fn a_route_takes_only_the_channels_it_admits() {
        let mut t = LiveControllers::default();
        t.observe(KEYS, 0, &cc(64, 127));
        t.observe(KEYS, 2, &cc(64, 90));
        let got = attribute(&entries(&t), &[Route { track: TrackId(5), stream: KEYS.id, channels: 1 << 2 }]);
        assert_eq!(got.iter().map(|e| (e.channel, e.message)).collect::<Vec<_>>(), vec![(2, cc(64, 90))]);
    }

    /// No eviction path exists: every stream slot of the worker has a row of its own, so all
    /// [`STREAMS`] streams with every entry written stay whole. A slot reused by a newly attached
    /// input (an unplug and reconnect: a new identity) resets that row only, and the old identity's
    /// state is never read again. Control: the reset skipped (the new input reads the unplugged
    /// one's pedal).
    #[test]
    fn every_stream_keeps_a_row_of_its_own_and_a_reused_slot_starts_clean() {
        let mut t = LiveControllers::default();
        let ((), heap) = measure(|| {
            for slot in 0..STREAMS {
                let stream = Stream { slot: u16::try_from(slot).unwrap(), id: 1_000 + slot as u64 };
                for channel in 0..16u8 {
                    for c in (0..=127u8).filter(|c| cc_slot(*c).is_some()) {
                        t.observe(stream, channel, &cc(c, 1));
                    }
                    t.observe(stream, channel, &Message::PitchBend { value: 1 });
                    t.observe(stream, channel, &Message::ChannelPressure { value: 1 });
                    t.observe(stream, channel, &Message::Program { program: 1 });
                }
            }
        });
        assert!(heap.is_zero(), "{heap:?}");
        assert_eq!(entries(&t).len(), STREAMS * ENTRIES, "every entry of every stream kept");
        // The input in slot 3 is unplugged and a new one attached in its slot.
        let plugged = Stream { slot: 3, id: 5_000 };
        t.observe(plugged, 0, &cc(1, 9));
        let all = entries(&t);
        assert_eq!(all.iter().filter(|e| e.stream == 5_000).count(), 1, "the new input starts clean");
        assert!(!all.iter().any(|e| e.stream == 1_003), "the unplugged input's state is gone");
        assert_eq!(all.len(), (STREAMS - 1) * ENTRIES + 1, "no other row touched");
        assert!(!t.observe(Stream::NONE, 0, &cc(64, 127)), "no live input: not followed");
    }
}
