//! Clip events of tracks with an external MIDI destination (#61), pushed into the MIDI output
//! thread's ring as each block is rendered. Audio thread: no allocation, no lock, no call into
//! `transit-midi-io`; a full ring drops (and counts) the event, with a reserve for releases.
//!
//! Each event is stamped with the host time H at which its sample is presented: the block's
//! first render frame mapped through the converter phase to an output-device frame, and that
//! frame through the device clock map (or, while the map is unavailable, the host time at
//! callback entry plus the frames between). See `docs/contributing/knowledge/midi-output.md`.
use crate::player::midi_out::{Kind, LATE_NS, MAX_DESTINATIONS, OutEvent, PEDALS, Producer, YIELDS, pedal};
use transit_mix::PlanGeneration;
use transit_mix::WithheldWhy;
use transit_model::{MidiOutput, Session, Track};
use transit_time::Samples;

#[path = "external_hearing.rs"]
mod hearing;
use hearing::Hearing;

#[path = "external_banks.rs"]
mod banks;
use banks::Banks;

#[cfg(test)]
std::thread_local! {
    /// Test seam (#226): on the calling thread (the test's device callback), the callback-entry
    /// host time is frame-derived, `base + output_frame / device rate`, instead of the real clock,
    /// so external MIDI stamps follow the frames rendered, not how fast the test thread runs.
    pub(in crate::player) static FRAME_CLOCK_BASE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    /// Test seam (clock follow, rig run 8): the device's TRUE host nanoseconds per output frame
    /// for [`FRAME_CLOCK_BASE`] and [`FRAME_PRESENTATION`] (a device running fast or slow against
    /// host time); `None`: exactly its nominal rate.
    pub(in crate::player) static FRAME_NS: std::cell::Cell<Option<f64>> = const { std::cell::Cell::new(None) };
}

#[cfg(any(test, feature = "test-hooks"))]
std::thread_local! {
    /// Test seam (caller integration tests): on the calling thread (a device-free Player's block,
    /// `Player::present_device_free_by_frame`), the device clock map is the exact frame-derived line
    /// `base + output_frame / device rate` and the callback's host time is its own first frame's,
    /// so applied records are presented on a time the test decides, never on a real instant.
    pub(in crate::player) static FRAME_PRESENTATION: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
std::thread_local! {
    /// Test seam (#709): on the calling thread (the test's device callback), the presentation
    /// stamp `at_ns` of every External Instrument Measure note-on, in order, exactly as it is
    /// pushed onto the MIDI output thread's ring (`External::measure`).
    pub(in crate::player) static MEASURE_NOTE_STAMPS: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The callback-entry host time of `output_frame` at `device_rate` under [`FRAME_CLOCK_BASE`],
/// when a test set it on this thread.
#[cfg(test)]
pub(in crate::player) fn frame_clock_now(output_frame: u64, device_rate: u32) -> Option<u64> {
    let base = FRAME_CLOCK_BASE.get()?;
    if let Some(per) = FRAME_NS.get() {
        return Some(base.saturating_add((output_frame as f64 * per) as u64));
    }
    let ns = u128::from(output_frame) * 1_000_000_000 / u128::from(device_rate.max(1));
    Some(base.saturating_add(u64::try_from(ns).unwrap_or(u64::MAX)))
}

pub(in crate::player) struct External {
    out: Producer,
    was_playing: bool,
    /// Where the previous block ended; another start is a locate or a loop wrap.
    next: Option<Samples>,
    /// Host time at callback entry and the output frame the callback started filling.
    anchor: Option<(u64, u64)>,
    /// The clip notes this path sent and has not ended, per track (#556). Clip scheduling is
    /// stateless, so an edit that takes a sounding note's off away (the note deleted, re-pitched
    /// or shortened, its clip moved or muted, the tempo changed) leaves only this to say which
    /// note needs one. At most [`MAX_DESTINATIONS`] entries, allocated up front; never grows.
    held: Vec<Held>,
    /// The onsets of those notes, at most [`SENT`], allocated up front; never grows.
    sent: Vec<Sent>,
    /// The plan the previous block played: another one means an edit was adopted.
    plan: Option<PlanGeneration>,
    /// Each plan played is announced to the output, whose destinations change with it (#888), and the
    /// one announced last while playing.
    announces: bool,
    announced: Option<PlanGeneration>,
    /// Samples played since this path was made: the clock of the clip events' ownership window
    /// (ADR 0066 section 3).
    played: u64,
    /// The controller chase of every port (ADR 0071 C2): pushed at a jump's block start, after the
    /// jump's release and before the block's own events, and continued at the next blocks' starts
    /// within its per-block allowance.
    chase: transit_mix::ExternalChase,
    /// The tracks whose clip events a recording latch made jump this block (at most
    /// [`MAX_DESTINATIONS`], allocated up front).
    jumped: Vec<u64>,
    /// A re-anchor since the last block: a chase still continuing restarts at the next block.
    re_anchored: bool,
    /// The loop end of a wrap the transport just made: the next block's jump is that wrap when the
    /// block before ended there, else a locate past the loop end.
    wrap_next: Option<Samples>,
    /// Clock follow: the session samples the next block covers while following plays
    /// (its musical span), else `None` (its frames). Set by the callback before each block.
    follow_span: Option<i64>,
    /// Which hardware tracks are silent, and which just became heard (#888).
    hearing: Hearing,
    /// The channels the output holds bank selects and programs back on, behind a group to come.
    banks: Banks,
}

/// The tracks this path plays, with their index in the session.
fn hardware(session: &Session) -> impl Iterator<Item = (u32, &Track)> {
    (0u32..).zip(&session.tracks).filter(|(_, t)| t.kind.is_midi() && !t.inactive && !t.midi_output.is_internal())
}

/// Parts a block is played in at most ([`External::block_owned`]). What a block costs with them: the
/// chase's messages and reading are one allowance for the whole block, however many parts; the walk of
/// each hardware track's clips and the hearing pass run once a part, so at most eight times what an
/// uncut block does. A block is cut only where a track's silence changes inside it. The limit is one for
/// all tracks, not one each: a part is one walk of every track and of the chase they share, so a limit of
/// its own for each track would cost a walk of all of them per edge.
const PARTS: usize = 8;

/// The session samples `from..to` of a block, from its first: played as a block of their own.
#[derive(Clone, Copy)]
struct Part {
    from: usize,
    to: usize,
    /// The frames the part covers (the block's own when it is one part).
    frames: usize,
    /// The block's position starts playback or is a jump, and this is its first part.
    chase: bool,
    /// The block's first part.
    first: bool,
    /// An edit was adopted with this part.
    edited: bool,
    /// The output knows the plan played.
    told: bool,
}

/// One track's clip notes on its external destination: the note-ons sent and not yet ended, per
/// status-byte channel and key (an off ends one, as the output thread counts them).
struct Held {
    track: u64,
    /// The destination they went to ([`destination_key`]): a track whose port or channel changed
    /// was released by the output thread, so its notes are forgotten here.
    destination: u64,
    open: [[u8; 128]; 16],
    /// Notes under way in the clips that were not sent (their onset was silenced, withheld, or before
    /// the track had this output): their ends are nobody's (#888).
    unsent: [[u8; 128]; 16],
    /// For each of [`PEDALS`] the output channels the track sent it a value above 0 on and has not taken it
    /// back to 0: what it may still lift in a silence, by every value below 64 on the way there.
    pedals: [u16; PEDALS.len()],
    /// Of those, the ones last sent 64 or more: what the output's release at a jump or Stop lifts.
    pressed: [u16; PEDALS.len()],
    /// For each of them and each channel, when the 0 that took back a value from 1 to 63 is due at the
    /// output, the track's offset included; 0: none, or at once. Until then the output may discard it.
    up_at: [[u64; 16]; PEDALS.len()],
}

/// The place in [`PEDALS`] and the channel, as a bit, of the pedal `message` moves. A clip's events and
/// a chase's come with the output's channel already.
fn pedal_of(message: &[u8]) -> Option<(usize, u16)> {
    Some((pedal(message)?, 1 << (message.first()? & 0x0F)))
}

/// The message of `event` went to the output for `track`, from its clips or from a chase. Every value above 0 is the
/// track's to take back, not only a press (64 or more): a half-pedaling instrument is up at 0 alone.
fn note_pedal(held: &mut Vec<Held>, track: &Track, event: &OutEvent) {
    let message = event.message();
    let Some((place, channel)) = pedal_of(message) else { return };
    let up = message.get(2) == Some(&0);
    let slot = if up { held.iter().position(|h| h.track == track.id.0) } else { held_slot(held, track) };
    let Some(h) = slot.and_then(|i| held.get_mut(i)) else { return };
    let was = |table: &[u16; PEDALS.len()]| table.get(place).is_some_and(|on| on & channel != 0);
    // A pressed pedal needs no 0 of the clip's: the output lifts it with what it discards.
    let rested = was(&h.pedals) && !was(&h.pressed);
    if (!up || rested)
        && let Some(at) = h.up_at.get_mut(place).and_then(|c| c.get_mut(channel.trailing_zeros() as usize))
    {
        *at = if up { due(track, event.at_ns) } else { 0 };
    }
    for (table, on) in [(&mut h.pedals, !up), (&mut h.pressed, !transit_midi_io::is_release(message))] {
        if let Some(channels) = table.get_mut(place) {
            *channels = if on { *channels | channel } else { *channels & !channel };
        }
    }
}

/// When the output sends what `track` is stamped `at_ns` with ([`Destination`]'s offset); 0: at once.
///
/// [`Destination`]: crate::player::midi_out::Destination
fn due(track: &Track, at_ns: u64) -> u64 {
    if at_ns == 0 { 0 } else { at_ns.saturating_add_signed((f64::from(track.midi_out_offset_ms()) * 1e6) as i64) }
}

/// Whether `track` sent the pedal `message` moves a value above 0 and has not taken it back to 0.
fn holds_pedal(held: &[Held], track: &Track, message: &[u8]) -> bool {
    let Some((place, channel)) = pedal_of(message) else { return false };
    let on = held.iter().find(|h| h.track == track.id.0).and_then(|h| h.pedals.get(place));
    on.is_some_and(|on| on & channel != 0)
}

impl Held {
    /// The output discarded what was due from `from` on: a 0 among it lifted nothing, so the pedal
    /// rests where it did and is still the track's.
    fn discarded(&mut self, from: u64) {
        for (on, up_at) in self.pedals.iter_mut().zip(&mut self.up_at) {
            for (channel, at) in up_at.iter_mut().enumerate().filter(|(_, at)| **at != 0 && **at >= from) {
                *on |= 1 << channel;
                *at = 0;
            }
        }
    }

    /// The output released what playback holds: the notes ended and the pedals that were pressed went
    /// up. One that rests between 1 and 63 was not lifted, so it is still the track's to take back.
    /// Whether there is one, or a 0 that may still wait.
    fn released(&mut self) -> bool {
        (self.open, self.unsent) = ([[0; 128]; 16], [[0; 128]; 16]);
        for (on, pressed) in self.pedals.iter_mut().zip(&mut self.pressed) {
            *on &= !std::mem::take(pressed);
        }
        self.pedals.iter().any(|on| *on != 0) || self.up_at.iter().flatten().any(|at| *at != 0)
    }

    /// The output stopped at the host time `now`: as [`Self::released`], and it sent sustain up wherever
    /// playback was. Before that it discarded all that still waited. What it had sent by then is not
    /// known here, so a 0 due less than [`LATE_NS`] ago counts as discarded. If it did go out, the next
    /// silence sends the clip's values from 1 to 63 and its next 0 once more than needed: a pedal that was
    /// up goes part way down again, until that 0, and stays there if playback never reaches it.
    fn stopped(&mut self, now: Option<u64>) -> bool {
        if let Some(now) = now {
            self.discarded(now.saturating_sub(LATE_NS));
        }
        self.up_at = [[0; 16]; PEDALS.len()];
        for (_, on) in PEDALS.iter().zip(&mut self.pedals).filter(|(number, _)| **number == 64) {
            *on = 0;
        }
        self.released()
    }

    /// A note of `key` on `channel` begins and is not sent.
    fn miss(&mut self, channel: usize, key: usize) {
        if let Some(n) = self.unsent.get_mut(channel).and_then(|c| c.get_mut(key)) {
            *n = n.saturating_add(1);
        }
    }

    fn count(&self, channel: usize, key: usize) -> (u8, u8) {
        let of = |table: &[[u8; 128]; 16]| table.get(channel).and_then(|c| c.get(key)).copied().unwrap_or(0);
        (of(&self.open), of(&self.unsent))
    }
}

/// A note this path sent and has not ended: which one of its pitch it is, by the sample it began at.
#[derive(Clone, Copy)]
struct Sent {
    track: u64,
    channel: usize,
    key: usize,
    began: Samples,
}

impl Sent {
    fn is(&self, track: u64, channel: usize, key: usize) -> bool {
        (self.track, self.channel, self.key) == (track, channel, key)
    }
}

/// Notes sounding at once whose onset is kept; of more, an end goes to the oldest of its pitch.
const SENT: usize = 4_096;

/// `track`, which holds `h`, is heard from `position` on: every note under way there that it does not
/// hold began unheard and stays silent, so its end is nobody's.
fn note_unsent(held: &mut Vec<Held>, session: &Session, track: &Track, owned: &transit_mix::MidiOwnership, position: Samples) {
    let mut slot = held.iter().position(|h| h.track == track.id.0);
    if let Some(h) = slot.and_then(|i| held.get_mut(i)) {
        h.unsent = [[0; 128]; 16];
    }
    transit_mix::external_notes_across_owned(session, track, owned, position, |channel, key| {
        slot = slot.or_else(|| held_slot(held, track));
        if let Some(h) = slot.and_then(|i| held.get_mut(i)) {
            h.miss(usize::from(channel & 0x0F), usize::from(key & 0x7F));
        }
    });
    if let Some(h) = slot.and_then(|i| held.get_mut(i)) {
        for (unsent, open) in h.unsent.iter_mut().flatten().zip(h.open.iter().flatten()) {
            *unsent = unsent.saturating_sub(*open);
        }
    }
}

/// Whether the note-off at the sample `at` on `channel` and `key` ends a note `track` sent, of which it
/// holds `open`, and that note's place in `sent`. With one of the pitch that was not sent under way too,
/// the off is a sent note's when one that began where the clip's ending note began is held; else it is
/// the other's, unless the clips sound too few after it for those held (an edit moved them): a note
/// never stays on.
fn ends(sent: &[Sent], session: &Session, track: &Track, (channel, key): (usize, usize), at: Samples, open: u8, unsent: u8) -> (bool, Option<usize>) {
    let first = sent.iter().position(|n| n.is(track.id.0, channel, key));
    if unsent == 0 && open <= 1 {
        return (true, first);
    }
    let (mut found, mut after) = (None, 0u8);
    transit_mix::external_notes_at(session, track, at, |on, off, c, k| {
        if (usize::from(c & 0x0F), usize::from(k)) != (channel, key) {
            return;
        }
        if off == at {
            found = found.or_else(|| sent.iter().position(|n| n.is(track.id.0, channel, key) && n.began == on));
        } else if on < at {
            after = after.saturating_add(1);
        }
    });
    (found.is_some() || unsent == 0 || after < open, found.or(first))
}

/// A fingerprint of a track's external port and channel; `None` for an internal destination.
/// Hashes in place: no allocation.
fn destination_key(output: &MidiOutput) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let MidiOutput::External { port, channel, .. } = output else { return None };
    let mut h = std::hash::DefaultHasher::new();
    (port.backend.as_str(), port.name.as_str(), port.ordinal, port.id.as_str()).hash(&mut h);
    match channel {
        transit_model::MidiOutChannel::AsRecorded => 0xFFu8.hash(&mut h),
        transit_model::MidiOutChannel::Channel(c) => c.hash(&mut h),
    }
    Some(h.finish())
}

/// The entry of `track` in `held`, made when there is room.
fn held_slot(held: &mut Vec<Held>, track: &Track) -> Option<usize> {
    if let Some(i) = held.iter().position(|h| h.track == track.id.0) {
        return Some(i);
    }
    let destination = destination_key(&track.midi_output)?;
    (held.len() < held.capacity()).then(|| {
        held.push(Held {
            track: track.id.0,
            destination,
            open: [[0; 128]; 16],
            unsent: [[0; 128]; 16],
            pedals: [0; PEDALS.len()],
            pressed: [0; PEDALS.len()],
            up_at: [[0; 16]; PEDALS.len()],
        });
        held.len() - 1
    })
}

/// The track of `h`, if it still plays where what it holds went.
fn still_there<'a>(session: &'a Session, h: &Held) -> Option<&'a Track> {
    let track = session.tracks.iter().find(|t| t.id.0 == h.track)?;
    (track.kind.is_midi() && !track.inactive && destination_key(&track.midi_output) == Some(h.destination)).then_some(track)
}

/// The block about to render, as the scheduler needs it.
#[derive(Clone, Copy, Debug)]
pub(in crate::player) struct Block {
    pub playing: bool,
    pub position: Samples,
    pub frames: usize,
    /// Host time P(R) of the block's first sample at the output, if known, before the mix's
    /// delay compensation.
    pub host_ns: Option<u64>,
    /// The mix's delay compensation A as time: what a bare MIDI-out track adds to P(R).
    pub delay_ns: u64,
    /// Nanoseconds per session sample at the current speed.
    pub ns_per_frame: f64,
    /// The plan the block renders with: its session is the one passed with the block.
    pub plan: PlanGeneration,
}

impl Block {
    /// The host time a track's notes for the block's first sample are stamped with: P(R) + A / r
    /// for a bare MIDI-out track (#61), so the synth stays with the delayed mix; P(R) for a track
    /// that holds an External Instrument, whose return the plan compensates (ADR 0020 decision 2).
    pub(in crate::player) fn host_for(&self, external_instrument: bool) -> Option<u64> {
        if external_instrument { self.host_ns } else { self.host_ns.map(|h| h.saturating_add(self.delay_ns)) }
    }

    /// The stamp of the block's frame `offset` when its first is presented at `host_ns`; 0: unknown.
    fn stamp(&self, host_ns: Option<u64>, offset: usize) -> u64 {
        host_ns.map_or(0, |host| {
            let delta = offset as f64 * self.ns_per_frame;
            if delta.is_finite() { host.saturating_add(delta as u64) } else { host }
        })
    }
}

impl External {
    pub(in crate::player) fn new(out: Producer) -> Self {
        Self {
            out,
            was_playing: false,
            next: None,
            anchor: None,
            held: Vec::with_capacity(MAX_DESTINATIONS),
            sent: Vec::with_capacity(SENT),
            plan: None,
            announces: false,
            announced: None,
            played: 0,
            chase: transit_mix::ExternalChase::new(),
            jumped: Vec::with_capacity(MAX_DESTINATIONS),
            re_anchored: false,
            wrap_next: None,
            follow_span: None,
            hearing: Hearing::new(),
            banks: Banks::new(),
        }
    }

    /// The output takes each plan's destinations from the book control writes them in.
    pub(in crate::player) fn announce_plans(&mut self) {
        self.announces = true;
    }

    /// Clock follow: the session samples the next block covers (`None`: its frames).
    pub(in crate::player) fn set_follow_span(&mut self, span: Option<i64>) {
        self.follow_span = span;
    }

    /// At callback entry: the host time now and the output frame about to be filled.
    pub(in crate::player) fn callback(&mut self, host_now: Option<u64>, output_frame: u64) {
        self.anchor = host_now.map(|now| (now, output_frame));
    }

    /// The fallback presentation estimate of `output_frame` when the clock map is unavailable:
    /// callback entry time plus the frames between. It ignores the device's output latency, so
    /// it is early by that latency (the destination offset can compensate).
    pub(in crate::player) fn fallback_host(&self, output_frame: u64, ns_per_output_frame: f64) -> Option<u64> {
        let (now, first) = self.anchor?;
        let ahead = output_frame.checked_sub(first)? as f64 * ns_per_output_frame;
        ahead.is_finite().then(|| now.saturating_add(ahead as u64))
    }

    /// An External Instrument Measure (ADR 0020 decision 3): the probe records the return of the
    /// block just rendered and hands over the messages due at its first frame, which go out
    /// stamped P(R) like the track's own notes (an External Instrument's are not delayed by A).
    pub(in crate::player) fn measure(
        &mut self,
        probe: &crate::external_probe::ExtProbe,
        block: &Block,
        input: &[Vec<f32>],
        frames: usize,
        backlog: Option<usize>,
        aligned: bool,
    ) {
        probe.note_alignment(aligned);
        probe.note_backlog(backlog, frames);
        let at_ns = block.host_for(true).unwrap_or(0);
        let out = &mut self.out;
        probe.block(input, frames, |e| {
            #[cfg(test)]
            if e.bytes[0] & 0xF0 == 0x90 {
                MEASURE_NOTE_STAMPS.with_borrow_mut(|stamps| stamps.push(at_ns));
            }
            out.push(OutEvent { kind: Kind::Message, track: e.track, at_ns, bytes: e.bytes, len: 3, delay_ns: 0 });
        });
    }

    /// The transport wrapped its loop at `end`: the next block's jump is a wrap, whose chase the
    /// output thread sends quietly (ADR 0071 C2: what a port already has is not sent again).
    pub(in crate::player) fn mark_wrap(&mut self, end: Samples) {
        self.wrap_next = Some(end);
    }

    /// Inside an adoption that re-anchored the transport (ADR 0066 rule 1.1): the next block starts
    /// at `at` and continues the clips, so it is no jump (nothing is released or chased there).
    pub(in crate::player) fn continue_at(&mut self, at: Samples) {
        if self.was_playing {
            self.next = Some(at);
            // The tempo map (and a samples-timebase track's time offset) changed under a chase
            // that may still be continuing: its jump position is stale.
            self.re_anchored = true;
        }
    }

    /// [`Self::block_owned`] with no ownership of clip events (the tracks' events as before ADR 0066).
    #[cfg(test)]
    pub(in crate::player) fn block(&mut self, session: &Session, block: Block) {
        self.block_owned(session, &mut transit_mix::ExternalOwnership::none(), block);
    }

    /// The block's clip events of every external MIDI track, each through its ownership `own` of
    /// its clip events (ADR 0066 section 3).
    pub(in crate::player) fn block_owned(&mut self, session: &Session, own: &mut transit_mix::ExternalOwnership<'_>, block: Block) {
        let at = |offset: usize| block.stamp(block.host_ns, offset);
        // Clock follow: while following plays, the block's events are read over its
        // musical span and each goes out at its frame (as the internal instruments' are), and the
        // next block continues where that span ends: not a locate, nothing released or chased again.
        // A block held at the follower's cap covers no session samples: it scans nothing, sends
        // nothing new and the next block is expected where this one is, its notes held.
        let (scan, warp) = match self.follow_span.filter(|n| *n != block.frames as i64 && *n >= 0 && block.frames > 0) {
            Some(0) => (0, None),
            Some(span) => (usize::try_from(span).unwrap_or(block.frames), Some(span as f64 / block.frames as f64)),
            None => (block.frames, None),
        };
        let to_frame = |offset: usize| warp.map_or(offset, |w: f64| ((offset as f64 / w) as usize).min(block.frames.saturating_sub(1)));
        let edited = self.plan.replace(block.plan).is_some_and(|p| p != block.plan);
        if !block.playing {
            if self.was_playing {
                let stopped = self.out.push(OutEvent { kind: Kind::Stop, at_ns: at(0), ..OutEvent::default() });
                self.banks.stop(stopped);
            }
            // Stop ends every playback note at the output thread, and retires a pending chase. A pedal
            // it leaves part way down is still its track's.
            // The start after it chases every port from what it finds, so nothing of the hearing is
            // carried over: a move made while stopped is no move when it plays (#888).
            let now = self.anchor.map(|(now, _)| now);
            self.held.retain_mut(|h| h.stopped(now));
            self.sent.clear();
            self.hearing.clear();
            self.announced = None;
            own.clear();
            self.chase.retire();
            self.re_anchored = false;
            self.wrap_next = None;
            self.was_playing = false;
            self.next = None;
            return;
        }
        if edited {
            self.chase.edited();
        }
        let jump = self.was_playing && self.next != Some(block.position);
        if !self.was_playing {
            // A track may have moved while stopped: what it left behind is not its to end elsewhere.
            self.held.retain(|h| still_there(session, h).is_some());
        }
        if jump {
            // P(R) of the wrap: each destination adds A / r if its notes carry it.
            self.out.push(OutEvent { kind: Kind::Release, at_ns: at(0), delay_ns: block.delay_ns, ..OutEvent::default() });
            // The release ends what playback holds; the chase below starts what sounds on.
            // It first discards what is due from the jump on: a block rendered ahead and taken back.
            self.held.retain_mut(|h| {
                let Some(track) = still_there(session, h) else { return false };
                let from = due(track, block.stamp(block.host_for(track.external_instrument().is_some()), 0));
                if from != 0 {
                    h.discarded(from);
                }
                h.released()
            });
            self.sent.clear();
            own.clear();
        } else if edited && self.was_playing {
            self.release_edited(session, own, &block);
        }
        // Behind what the plan before still ends, ahead of anything of this one. Not taken (the ring is
        // full): nothing may go to a place the output does not know yet, so every track is held back.
        let mut told = true;
        if self.announces && self.announced != Some(block.plan) {
            told = self.out.push(OutEvent { kind: Kind::Plan(block.plan), at_ns: at(0), delay_ns: block.delay_ns, ..OutEvent::default() });
            self.announced = told.then_some(block.plan);
        }
        let frame = self.played;
        self.played = self.played.saturating_add(block.frames as u64);
        let chase = jump || !self.was_playing;
        let re_anchored = std::mem::take(&mut self.re_anchored);
        let wrap = jump && self.wrap_next.take().is_some_and(|end| self.next == Some(end));
        self.wrap_next = None;
        self.chase.serve(hardware(session).nth(MAX_DESTINATIONS).map_or(usize::MAX, |(i, _)| i as usize));
        if chase {
            self.banks.jumped();
            // ADR 0071 C2: every port is chased from the jump's position (a jump while a chase
            // continues restarts it). From Stop nothing sounds yet, so it goes out at once; a wrap's
            // is quiet about what each port has.
            let kind = if !self.was_playing {
                transit_mix::Jump::Start
            } else if wrap {
                transit_mix::Jump::Wrap
            } else {
                transit_mix::Jump::Locate
            };
            self.chase.start(session, kind, block.position);
        } else if re_anchored {
            // A re-anchor while a chase continues: the rest is chased from where playback is now.
            self.chase.restart(block.position);
        }
        // The block is played in parts, cut where a hardware track's silence changes inside it, so a
        // track always becomes heard at the first sample of a part. An opening past the last cut
        // allowed waits for the next block: late, never on the wrong state.
        self.chase.next_block();
        let any_solo = transit_mix::any_solo(session);
        let mut from = 0;
        for left in (0..PARTS).rev() {
            let cut =
                if left == 0 { None } else { hearing::next_edge(session, any_solo, block.position.saturating_add(from as Samples), scan - from) };
            let to = cut.map_or(scan, |n| from + n);
            let first = from == 0;
            let frames = if first && to == scan { block.frames } else { to - from };
            let part = Part { from, to, frames, chase: chase && first, first, edited: edited && first, told };
            self.part(session, own, &block, frame, part, &to_frame);
            from = to;
            if from >= scan {
                break;
            }
        }
        self.was_playing = true;
        self.next = block.position.checked_add(scan as i64);
    }

    /// One part of a playing block: the chase, then the part's clip events. `frame` is the block's
    /// first played sample, `to_frame` the output frame of a session sample of the block.
    fn part(
        &mut self,
        session: &Session,
        own: &mut transit_mix::ExternalOwnership<'_>,
        block: &Block,
        frame: u64,
        part: Part,
        to_frame: &impl Fn(usize) -> usize,
    ) {
        let position = block.position.saturating_add(part.from as Samples);
        let start = to_frame(part.from);
        let any_solo = transit_mix::any_solo(session);
        self.hearing.at(session, any_solo, position, &part);
        self.banks.next_part();
        if !part.told {
            self.hearing.hold_all();
        }
        // A recording latch moved a samples-timebase track's clip events back to their stored place
        // (ADR 0066 sections 5 and 7): what the track holds ends now, then its port is chased and
        // what sounds there started again, as at a jump, for this track alone.
        self.jumped.clear();
        for (k, (index, track)) in hardware(session).enumerate() {
            if !own.of(track.id).is_some_and(transit_mix::MidiOwnership::take_jumped) {
                // A silent track became heard, whatever opened it (#888): its state is chased before
                // its next note, on the channels it plays, for this track alone.
                if self.hearing.opened(k) {
                    self.chase.start_heard(index, track, position);
                } else if self.hearing.closed(k) {
                    self.chase.stop_heard(track.id.0);
                }
                continue;
            }
            if self.jumped.len() < self.jumped.capacity() {
                self.jumped.push(track.id.0);
            }
            self.chase.start_track(track, position);
            self.banks.jumped();
            let host = block.host_for(track.external_instrument().is_some());
            if let Some(h) = self.held.iter_mut().find(|h| h.track == track.id.0) {
                h.unsent = [[0; 128]; 16];
                for (channel, keys) in (0u8..).zip(h.open.iter_mut()) {
                    for (key, open) in (0u8..).zip(keys.iter_mut()) {
                        while *open > 0 {
                            *open -= 1;
                            let bytes = [0x80 | channel, key, 64];
                            self.out.push(OutEvent {
                                kind: Kind::Message,
                                track: track.id.0,
                                at_ns: block.stamp(host, start),
                                bytes,
                                len: 3,
                                delay_ns: 0,
                            });
                        }
                    }
                }
            }
        }
        // The chase goes after the jump's release and before the block's own events, at the
        // landing stamp of the track it travels with (a start's at once), so at equal deadlines the
        // output thread sends it ahead of the first note that depends on it.
        if part.told && self.chase.pending() {
            let (out, held, banks) = (&mut self.out, &mut self.held, &mut self.banks);
            self.chase.part(session, own, position, part.frames, |track, jump, restore| {
                let at_ns =
                    if jump == transit_mix::Jump::Start { 0 } else { block.stamp(block.host_for(track.external_instrument().is_some()), start) };
                let quiet = matches!(jump, transit_mix::Jump::Wrap | transit_mix::Jump::Heard);
                // An opening is paid for by its track: its state goes behind what else is due.
                let delay_ns = if jump == transit_mix::Jump::Heard { YIELDS } else { 0 };
                let event = match restore {
                    transit_mix::Restore::Message(m) => {
                        OutEvent { kind: Kind::Restore { quiet }, track: track.id.0, at_ns, bytes: m.bytes, len: m.len, delay_ns }
                    }
                    transit_mix::Restore::Patch { channel, group } => OutEvent {
                        kind: Kind::RestorePatch { quiet, group },
                        track: track.id.0,
                        at_ns,
                        bytes: [0xB0 | (channel & 0x0F), 0, 0],
                        len: 3,
                        delay_ns,
                    },
                };
                let pushed = out.push(event);
                // A pedal the chase moved off 0 for a track is that track's to lift, in a silence too.
                if pushed && matches!(event.kind, Kind::Restore { .. }) {
                    note_pedal(held, track, &event);
                }
                if let (false, transit_mix::Restore::Patch { channel, .. }) = (pushed, restore) {
                    banks.refuse(track, channel);
                }
                pushed
            });
            for &track in self.chase.opened() {
                // Not told (the ring is full): its notes would not wait, so they are held back.
                if !self.out.push(OutEvent { kind: Kind::Opened, track, ..OutEvent::default() }) {
                    self.hearing.hold_track(track);
                }
            }
            // Nor is a track told whose state the ring took only a part of, also when there was room
            // again for what came after it. Held back, it opens again with the next part.
            for &(key, all) in self.chase.refusals() {
                for (_, track) in hardware(session).filter(|(_, t)| transit_mix::port_key(&t.midi_output) == Some(key)) {
                    if all || self.chase.opened().contains(&track.id.0) {
                        self.hearing.hold_track(track.id.0);
                    }
                }
            }
        }
        // Ahead of the part's own bank selects and programs: which of them, and of those played live, wait
        // at the output for a bank still to come. Where it could not be told (the ring is full), the
        // tracks whose clips would have waited send nothing in this part.
        if part.told {
            self.banks.tell(session, &self.chase, &mut self.out, &mut self.hearing);
        }
        for (k, (index, track)) in hardware(session).enumerate() {
            let host = block.host_for(track.external_instrument().is_some());
            // ADR 0058 decision 6 as amended 2026-12-13 to 2026-12-22 (#818), one rule with the chase's.
            let silent = self.hearing.silent(k, session, track, any_solo, position);
            // A Mute lane that reaches the track silences each event at that event's own sample: the
            // lanes are collected here, once for the part.
            let lanes = transit_mix::MuteLanesOf::new(session, track);
            // Held back from its first silent event on: only in the block's last part does silence change
            // inside a part. Or from a bank select or program on the ring refused (`full`): what follows
            // depends on it.
            let mut held_back = false;
            let mut full = false;
            let opened = self.hearing.opened(k);
            let (out, held, sent, pending, banks) = (&mut self.out, &mut self.held, &mut self.sent, &mut self.chase, &mut self.banks);
            // A kind playback sends is not chased after it (ADR 0071 C2).
            let port = transit_mix::port_key(&track.midi_output);
            let mut none = transit_mix::MidiOwnership::default();
            let owned = own.of(track.id).unwrap_or(&mut none);
            let jumped = part.first && self.jumped.contains(&track.id.0);
            // Only a jump starts the notes sounding across its instant. A track that became heard starts
            // none: a note whose onset was silenced stays silent, one it still holds from before goes
            // on, and one that sounded at the port or channel it moved from ended there.
            let restart = part.chase || jumped;
            if opened && !jumped && k < MAX_DESTINATIONS {
                note_unsent(held, session, track, owned, position);
            }
            let mut slot = held.iter().position(|h| h.track == track.id.0);
            // A track the output does not serve, or one whose port has no room to be chased yet: no
            // note goes, and each that starts is reported.
            let untold = self.hearing.held(k);
            let refused = k >= MAX_DESTINATIONS || untold || port.is_some_and(|key| pending.refused(key));
            // A latch on a track whose cursors were in force: only the notes it no longer sounds end
            // (their offs were owed and the walk without cursors will not send them); the rest,
            // a held pad included, keep sounding.
            if owned.take_latched()
                && !jumped
                && let Some(h) = slot.and_then(|i| held.get_mut(i))
            {
                release_unsounded(out, h, session, track, owned, block);
            }
            let (len, frame) = (part.to - part.from, frame.saturating_add(start as u64));
            transit_mix::external_midi_events_owned(session, track, owned, position, len, frame, restart, |event| {
                // A muted track still ends its notes, and lifts the pedals it moved. Past the last cut the track is held back from the
                // first silent event to the block's end.
                let silent_now = lanes.silent(position.saturating_add(event.offset as Samples));
                full |= !silent && !silent_now && !held_back && port.is_some_and(|key| banks.lacks(key, event.message()));
                held_back |= silent_now | full;
                // What it did not move it does not lift, nor does it end what the channel's other tracks
                // hold: a message of the channel (CC 120, 121, 123) is not its own.
                let release = transit_midi_io::is_release(event.message())
                    && match event.bytes {
                        [status, 120 | 121 | 123, _] if status & 0xF0 == 0xB0 => {
                            !silent_now && !(silent && transit_mix::external_silent(session, track, any_solo))
                        }
                        _ if (silent || held_back) && pedal(event.message()).is_some() => holds_pedal(held, track, event.message()),
                        _ => true,
                    };
                let missed = (silent || held_back) && !release;
                let (status, channel, key) = (event.bytes[0], usize::from(event.bytes[0] & 0x0F), usize::from(event.bytes[1] & 0x7F));
                let starts = status & 0xF0 == 0x90;
                // A note not sent, beside one of its pitch that is or will be: which end is whose.
                let mut miss = |slot: &mut Option<usize>| {
                    if starts && k < MAX_DESTINATIONS {
                        // Silent from the part's start, it is counted when the track is heard again.
                        *slot = slot.or_else(|| if silent { None } else { held_slot(held, track) });
                        if let Some(h) = slot.and_then(|i| held.get_mut(i)) {
                            h.miss(channel, key);
                        }
                    }
                };
                if missed && silent_now {
                    miss(&mut slot);
                    return;
                }
                let message = OutEvent {
                    kind: Kind::Message,
                    track: track.id.0,
                    at_ns: block.stamp(host, to_frame(part.from + event.offset)),
                    bytes: event.bytes,
                    len: event.len,
                    delay_ns: 0,
                };
                if missed {
                    miss(&mut slot);
                    // Heard again past the last cut: late openings wait for the next block, and each of
                    // their notes is reported. One of a track silent by the session's own rules is not.
                    if status & 0xF0 == 0x90 && !event.restarted && !transit_mix::external_silent(session, track, any_solo) {
                        let why = if full { WithheldWhy::Busy } else { WithheldWhy::Toggled };
                        out.push(OutEvent { kind: Kind::Withheld { why }, ..message });
                    }
                    return;
                }
                if refused && !release {
                    miss(&mut slot);
                    if status & 0xF0 == 0x90 && (part.chase || !event.restarted) {
                        out.push(OutEvent { kind: Kind::Withheld { why: if untold { WithheldWhy::Busy } else { WithheldWhy::NoRoom } }, ..message });
                    }
                    return;
                }
                let waits = matches!(status & 0xF0, 0x90 | 0xC0) && port.is_some_and(|key| pending.waits(key, status & 0x0F, track.id.0));
                match status & 0xF0 {
                    // A note whose channel's chase continues in a later block cannot have its state
                    // in time (ADR 0071 C2): withheld and reported, so its note-off is not sent.
                    0x90 if event.bytes[2] > 0 && waits => {
                        miss(&mut slot);
                        let reading = port.is_some_and(|key| pending.reading(key));
                        let why = if reading { WithheldWhy::Reading } else { WithheldWhy::Restoring };
                        out.push(OutEvent { kind: Kind::Withheld { why }, ..message });
                    }
                    // A program on a channel whose chased bank has not gone yet goes later, from the
                    // chase, behind that bank: never on another bank (ADR 0071 C2).
                    0xC0 if waits && port.is_some_and(|key| pending.hold_program(key, status & 0x0F, event.bytes[1], index)) => {}
                    0x90 => {
                        if out.push(message) {
                            slot = slot.or_else(|| held_slot(held, track));
                            if let Some(open) = slot.and_then(|i| held.get_mut(i)).and_then(|h| h.open.get_mut(channel)?.get_mut(key)) {
                                if *open == 0 {
                                    // An edit's or a latch's release ended what was kept of the pitch.
                                    sent.retain(|n| !n.is(track.id.0, channel, key));
                                }
                                *open = open.saturating_add(1);
                                if sent.len() < sent.capacity() {
                                    sent.push(Sent { track: track.id.0, channel, key, began: event.at });
                                }
                            }
                        } else {
                            miss(&mut slot);
                        }
                    }
                    0x80 => match slot.and_then(|i| held.get_mut(i)) {
                        // An off ends a note this path started; one it never started is not sent.
                        Some(h) => {
                            let (open, unsent) = h.count(channel, key);
                            let (its, place) =
                                if open == 0 { (false, None) } else { ends(sent, session, track, (channel, key), event.at, open, unsent) };
                            let table = if its { &mut h.open } else { &mut h.unsent };
                            if let Some(n) = table.get_mut(channel).and_then(|c| c.get_mut(key)) {
                                *n = n.saturating_sub(1);
                            }
                            if its {
                                if let Some(place) = place {
                                    sent.remove(place);
                                }
                                out.push(message);
                            }
                        }
                        // No entry: nothing started since the last release, unless the table was
                        // full and the track's notes went untracked.
                        None => {
                            if held.len() >= held.capacity() {
                                out.push(message);
                            }
                        }
                    },
                    _ => {
                        if out.push(message) {
                            note_pedal(held, track, &message);
                            if let Some(port) = port {
                                pending.played(port, event.message());
                            }
                        } else if port.is_some_and(|key| banks.miss(key, event.message())) {
                            full = true;
                            held_back = true;
                        }
                    }
                }
            });
            if held_back || refused {
                self.hearing.hold(k);
            }
        }
    }

    /// An edit was adopted during playback: each note a track holds beyond what its clips still
    /// sound across the block start ends now, at offset 0, before the block's own events (#556).
    /// A track that went away, went inactive, went internal or changed its port or channel was
    /// released by the output thread itself; its notes are forgotten here.
    fn release_edited(&mut self, session: &Session, own: &mut transit_mix::ExternalOwnership<'_>, block: &Block) {
        let mut i = 0;
        while let Some(h) = self.held.get_mut(i) {
            let Some(track) = still_there(session, h) else {
                self.held.swap_remove(i);
                continue;
            };
            let none = transit_mix::MidiOwnership::default();
            let owned = own.of(track.id).map_or(&none, |o| &*o);
            release_unsounded(&mut self.out, h, session, track, owned, block);
            i += 1;
        }
    }
}

/// Each note `h` holds of `track` beyond what the track still sounds across the block start (its
/// clips' notes, and those whose off `owned` still owes) ends now, at offset 0 (#556; ADR 0066
/// section 5 at a recording latch).
fn release_unsounded(out: &mut Producer, h: &mut Held, session: &Session, track: &Track, owned: &transit_mix::MidiOwnership, block: &Block) {
    let mut alive = [[0u8; 128]; 16];
    transit_mix::external_notes_across_owned(session, track, owned, block.position, |channel, key| {
        if let Some(n) = alive.get_mut(usize::from(channel & 0x0F)).and_then(|c| c.get_mut(usize::from(key & 0x7F))) {
            *n = n.saturating_add(1);
        }
    });
    let at_ns = block.host_for(track.external_instrument().is_some()).unwrap_or(0);
    for (channel, (open, alive)) in (0u8..).zip(h.open.iter_mut().zip(alive.iter())) {
        for (key, (open, alive)) in (0u8..).zip(open.iter_mut().zip(alive.iter())) {
            while *open > *alive {
                *open -= 1;
                let bytes = [0x80 | channel, key, 64];
                out.push(OutEvent { kind: Kind::Message, track: h.track, at_ns, bytes, len: 3, delay_ns: 0 });
            }
        }
    }
}

#[cfg(test)]
#[path = "external_edit_tests.rs"]
mod edit_tests;

#[cfg(test)]
#[path = "external_solo_tests.rs"]
mod solo_tests;

#[cfg(test)]
#[path = "external_oracle_tests.rs"]
mod oracle_tests;

#[cfg(test)]
#[path = "external_chase_tests.rs"]
mod chase_tests;

#[cfg(test)]
#[path = "external_unmute_tests.rs"]
mod unmute_tests;

#[cfg(test)]
#[path = "external_unmute_rule_tests.rs"]
mod unmute_rule_tests;

#[cfg(test)]
#[path = "external_unmute_bank_tests.rs"]
mod unmute_bank_tests;

#[cfg(test)]
#[path = "external_unmute_reach_tests.rs"]
mod unmute_reach_tests;

#[cfg(test)]
#[path = "external_unmute_edge_tests.rs"]
mod unmute_edge_tests;

#[cfg(test)]
#[path = "external_unmute_lane_tests.rs"]
mod unmute_lane_tests;

#[cfg(test)]
#[path = "external_unmute_silence_tests.rs"]
mod unmute_silence_tests;

#[cfg(test)]
#[path = "external_unmute_onset_tests.rs"]
mod unmute_onset_tests;

#[cfg(test)]
#[path = "external_silent_release_tests.rs"]
mod silent_release_tests;

#[cfg(test)]
#[path = "external_move_tests.rs"]
mod move_tests;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use transit_model::{ChannelFormat, Clip, ClipId, Insert, MidiOutChannel, MidiOutPort, MidiOutput, TrackKind};

    /// A bare MIDI-out track and an External Instrument track, each with a note at frame 0.
    fn session() -> (Session, u64, u64) {
        let mut s = Session::default();
        let mut add = |kind: TrackKind, device: bool, clip: u64| {
            let t = s.add_track(kind, ChannelFormat::Stereo, None);
            // Playback does not depend on the sequence crate; the clip's sequence comes from its JSON.
            let seq = serde_json::from_value(serde_json::json!({"notes": [
                {"pitch": 60, "velocity": 100, "release_velocity": 64, "channel": 0, "start": 0, "length": transit_time::TICKS_PER_QUARTER},
            ], "ctrls": []}))
            .unwrap();
            let track = s.track_mut(t).unwrap();
            track.playlist_mut().unwrap().clips.push(Clip::midi(ClipId(clip), "phrase", 0, 4 * 24_000, seq));
            track.midi_output = MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::Channel(0), offset_ms: 0.0 };
            if device {
                track.instrument = Some(Insert::external("In 1"));
            }
            t.0
        };
        let bare = add(TrackKind::Midi, false, 1);
        let device = add(TrackKind::Instrument, true, 2);
        (s, bare, device)
    }

    /// ADR 0020 decision 2: a bare MIDI-out track's notes go out at P(R) + A / r, with the
    /// delayed mix; an External Instrument track's at P(R), offset 0, since its return comes back
    /// through the plan and is compensated there. A wrap's release carries P(R) and A apart.
    #[test]
    fn only_a_bare_midi_out_track_is_stamped_with_the_mixs_delay() {
        let (s, bare, device) = session();
        let (out, mut rx) = crate::player::midi_out::test_ring(1024);
        let mut external = External::new(out);
        let (host, delay) = (1_000_000_000u64, 22_000_000u64);
        let block = Block {
            playing: true,
            position: 0,
            frames: 64,
            host_ns: Some(host),
            delay_ns: delay,
            ns_per_frame: 1e9 / 48_000.0,
            plan: PlanGeneration::from_raw(1),
        };
        external.block(&s, block);
        let mut ons = Vec::new();
        while let Ok(e) = rx.pop() {
            if e.kind == Kind::Message && e.bytes[0] & 0xF0 == 0x90 {
                ons.push((e.track, e.at_ns));
            }
        }
        ons.sort_unstable();
        assert_eq!(ons, [(bare, host + delay), (device, host)], "the device's note is not delayed by A");
        // A locate: the release names P(R) and A separately so each destination ends on its clock.
        external.block(&s, Block { position: 48_000, ..block });
        let release = std::iter::from_fn(|| rx.pop().ok()).find(|e| e.kind == Kind::Release).unwrap();
        assert_eq!((release.at_ns, release.delay_ns), (host, delay));
    }

    /// ADR 0020 decision 2 for the Measure (N1 of the slice review): a probe note is stamped
    /// P(R0), the presentation time of the block it goes out on, exactly as an External Instrument
    /// track's clip note is (offset 0, no A / r, no other shift), because C is defined against it.
    #[test]
    fn a_measure_note_is_stamped_p_of_its_block_start_like_a_clip_note() {
        let (out, mut rx) = crate::player::midi_out::test_ring(1024);
        let mut external = External::new(out);
        let probe = crate::external_probe::ExtProbe::new(48_000);
        assert!(probe.arm(7, 2, 60, 100, &[0]));
        let (host, delay, ns) = (1_000_000_000u64, 22_000_000u64, 1e9 / 48_000.0);
        let input = vec![vec![0.0f32; 64]];
        let mut ons = Vec::new();
        for i in 0..120u64 {
            let block = Block {
                playing: false,
                position: 0,
                frames: 64,
                host_ns: Some(host + (i as f64 * 64.0 * ns) as u64),
                delay_ns: delay,
                ns_per_frame: ns,
                plan: PlanGeneration::from_raw(1),
            };
            external.measure(&probe, &block, &input, 64, None, false);
            while let Ok(e) = rx.pop() {
                if e.kind == Kind::Message && e.bytes[0] & 0xF0 == 0x90 {
                    ons.push((e.track, e.at_ns, block.host_for(true).unwrap()));
                }
            }
        }
        assert!(!ons.is_empty(), "the warm-up note went out");
        for (track, at_ns, p) in ons {
            assert_eq!(track, 7);
            assert_eq!(at_ns, p, "P(R0) of the block, without the mix's delay");
        }
    }

    // The send chained to the plan: the stamps External pushes, read back as render frames, feed
    // a fake duplex device's input, so the fake return can never disagree with the real stamp.
    const SR: u32 = 48_000;
    const BLOCK: usize = 64;
    /// The session sample of the note and of the software click (120 ticks at 120 bpm).
    const AT: usize = 3000;
    const LEN: usize = 8_192;
    /// The synth's true round trip from its send, in plan frames, and the device's latency C.
    const C: usize = 1061;
    const H0: u64 = 1_000_000_000;

    fn chain_session() -> Session {
        let mut s = Session::default();
        s.edit.delay_compensation = true;
        s.edit.click = false;
        let mut sig = vec![0.0f32; LEN];
        sig[AT] = 0.5;
        let src = transit_model::SourceId(s.next_id + 10_000);
        let buffer = transit_audio_io::AudioBuffer { sample_rate: SR, channels: vec![sig.clone(), sig] };
        s.pool.insert(src, std::sync::Arc::new(transit_model::SourceAudio::new(buffer)));
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Click"));
        let cid = s.new_clip_id();
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, "imp", src, 0, 0, LEN as i64));
        tr.mixer.pan = vec![-1.0, 1.0];
        s
    }

    /// A track playing a note at `AT` to an external port; with `device`, an External Instrument
    /// returning on In 1 with its latency set to `C`.
    fn note_track(s: &mut Session, device: bool) -> u64 {
        let kind = if device { TrackKind::Instrument } else { TrackKind::Midi };
        let t = s.add_track(kind, ChannelFormat::Stereo, None);
        let seq = serde_json::from_value(serde_json::json!({"notes": [
            {"pitch": 60, "velocity": 100, "release_velocity": 64, "channel": 0, "start": AT / 25, "length": 480},
        ], "ctrls": []}))
        .unwrap();
        let cid = s.new_clip_id();
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::midi(cid, "phrase", 0, LEN as i64, seq));
        tr.midi_output = MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::Channel(0), offset_ms: 0.0 };
        if device {
            let mut ins = Insert::external("In 1");
            ins.external.as_mut().unwrap().manual_ms = Some(C as f32 * 1000.0 / SR as f32);
            tr.instrument = Some(ins);
            tr.mixer.pan = vec![-1.0, 1.0];
        }
        t.0
    }

    struct Chained {
        /// Main's first channel from render frame 0 (output frame f is presented at P(f)).
        main: Vec<f32>,
        /// Each note-on's send instant as a render frame: (at_ns - P(0)) / r.
        sends: Vec<(u64, usize)>,
        latency: usize,
    }

    /// Renders `s` through a realtime plan while External stamps each block as the audio thread
    /// does (P(R), and the plan's A from the previous render). The synth on `device` answers `C`
    /// frames after the instant its note-on was stamped, on input 1.
    fn chain(s: &Session, device: Option<u64>) -> Chained {
        use transit_mix::{Adoption, DeviceGeneration, InstanceSpec, MixEngine, PlanCompiler, PlanGeneration, PlanLimits, RenderTarget};
        let io = transit_model::IoMap::for_device("test", "fake duplex", 2, 2);
        let target =
            RenderTarget { device: DeviceGeneration(1), sample_rate: SR, max_block: BLOCK as u32, out_channels: io.outputs, in_channels: io.inputs };
        MixEngine::force_serial(true);
        let mut mix = MixEngine::realtime(target);
        let mut compiler = PlanCompiler::new(target, PlanLimits::default());
        compiler.set_io(std::sync::Arc::new(io.clone()));
        let mut maker = |spec: &InstanceSpec, _: transit_mix::SlotGen| {
            transit_mix::create_instance(&spec.id, spec.state.as_deref(), SR as f32, BLOCK, spec.ch)
                .map(|n| transit_mix::NewInstance { plugin: n.plugin, refused_state: false })
        };
        let mut env = compiler.compile(std::sync::Arc::new(s.clone()), compiler.active(), PlanGeneration::from_raw(1), &mut maker).unwrap();
        assert_eq!(mix.adopt_plan(&mut env), Adoption::Adopted);
        compiler.reclaim(env);
        let (ring, mut rx) = crate::player::midi_out::test_ring(1024);
        let mut external = External::new(ring);
        let ns = 1e9 / f64::from(SR);
        let mut out = vec![vec![0.0f32; BLOCK]; transit_mix::main_channels(s)];
        let (mut main, mut sends, mut onset, mut pos) = (Vec::new(), Vec::new(), None, 0usize);
        while main.len() < LEN + 3 * C {
            let block = Block {
                playing: true,
                position: pos as i64,
                frames: BLOCK,
                host_ns: Some(H0 + (pos as f64 * ns) as u64),
                delay_ns: (mix.latency as f64 * ns) as u64,
                ns_per_frame: ns,
                plan: PlanGeneration::from_raw(1),
            };
            external.block(s, block);
            while let Ok(e) = rx.pop() {
                if e.kind == Kind::Message && e.bytes[0] & 0xF0 == 0x90 {
                    let frame = ((e.at_ns - H0) as f64 / ns).round() as usize;
                    sends.push((e.track, frame));
                    if Some(e.track) == device {
                        onset = Some(frame + C);
                    }
                }
            }
            mix.input =
                (0..usize::from(io.inputs)).map(|c| (0..BLOCK).map(|i| if c == 0 && Some(pos + i) == onset { 0.5 } else { 0.0 }).collect()).collect();
            mix.render_active(pos as i64, BLOCK, &mut out);
            main.extend_from_slice(&out[0]);
            pos += BLOCK;
        }
        Chained { main, sends, latency: mix.latency }
    }

    fn hits(x: &[f32]) -> Vec<usize> {
        x.iter().enumerate().filter(|(_, v)| v.abs() > 1e-3).map(|(i, _)| i).collect()
    }

    /// ADR 0020 decision 2 end to end (B1 of the slice review): the device is the slowest path
    /// (A = C), its note leaves at P(R(S)), the synth answers C later, and delay compensation puts
    /// the onset on the software click's Main frame. Stamped with +A, the onset would land A late.
    #[test]
    fn the_stamped_send_plus_the_round_trip_lands_on_the_click_at_main() {
        let mut s = chain_session();
        let synth = note_track(&mut s, true);
        let r = chain(&s, Some(synth));
        assert_eq!(r.latency, C, "the device is the slowest path");
        assert_eq!(r.sends, [(synth, AT)], "the device's note goes out at P(R(S)), offset 0");
        assert_eq!(hits(&r.main), [AT + C], "the onset and the click reach Main on the same frame");
    }

    /// A bare MIDI-out track with a latent insert on the master: A includes the master insert, the
    /// click is heard at P(AT) + A, and the bare track's note goes out then too.
    #[test]
    fn a_bare_midi_out_track_stays_with_the_click_behind_a_latent_master_insert() {
        let mut s = chain_session();
        let bare = note_track(&mut s, false);
        let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        s.track_mut(master).unwrap().mixer.inserts[0] = Some({
            let mut ins = Insert::new("compressor");
            ins.params.insert("lookahead".into(), 5.0);
            ins
        });
        let i = {
            let mut p = transit_dsp::create("compressor").unwrap();
            p.set_param("lookahead", 5.0);
            p.prepare(48_000.0, 512, 2);
            p.latency()
        };
        assert!(i > 0);
        let r = chain(&s, None);
        assert_eq!(r.latency, i, "A is the master insert's latency");
        assert_eq!(hits(&r.main).first().copied(), Some(AT + i), "the click is heard A late");
        assert_eq!(r.sends, [(bare, AT + i)], "the bare track's note goes out when the click is heard");
    }
}
