//! The controller chase of the external output (ADR 0071 C2): on a locate, a loop wrap and a start
//! of playback, each external port and destination channel gets the controller state in force at
//! the new position, so a program, bend or pedal written before it is not missing when play resumes
//! there. This module computes what is required; it keeps no memory of what was sent (the MIDI
//! output thread keeps that, in its send order: [`SentState`]).
//!
//! **A destination** is an external port and destination channel. The value of each kind is the
//! last write before the position along the timeline in the visible content of every track that
//! reaches the destination and is heard there (the state playback from the session start would
//! have there): a write counts on the channel the track's MIDI output resolves, a pedal its clip
//! left held and released at the clip's end is chased up, hidden events and muted clips write
//! nothing.
//!
//! **Kinds** ([`ORDER`]): every controller number but the parameter-number controllers (CC 6, 38,
//! 96 to 101), the channel mode messages (CC 120 to 127) and the note prefixes (CC 84 Portamento
//! Control, CC 88 High Resolution Velocity Prefix: each acts on the note after it, so its last value
//! is not state); pitch bend, channel pressure and program. Poly pressure is not chased. Nothing is
//! chased that no visible event wrote.
//!
//! **Order** per destination channel: pedals, then bank select and program as one group (the bank
//! latch always restored; with a program in force, the bank it was selected with, the program, then
//! the latch where it differs: [`BankProgram`]), then pitch bend, channel pressure, then the other
//! controllers by number (so a 14-bit pair's MSB, CC 1 to 31, goes before its LSB, CC 33 to 63).
//!
//! **Shared destinations:** two tracks on one port and resolved channel are one destination, sent
//! the last write across both once. A track the mix silences on its external output (its mute, a
//! muted group or VCA around it, another track's solo: [`external_silent`]) contributes nothing.
//! The bank and program group travels with the program's track (its timing).
//!
//! **The allowance:** at most [`CHASE_PER_BLOCK`] messages per block across every port, at the
//! block's start, before the block's own events; the rest continues at the following blocks'
//! starts, skipping a kind playback has sent since the jump.

use super::*;
use crate::ExternalOwnership;
use crate::midi::{Destination, Rtp, ctrl_message, grid_end, grid_start, left_hidden, midi_loop_frame, midi_offset};
use transit_model::MidiOutput;

/// Controller ids: 0 to 127 a controller number, then these three.
const BEND: usize = 128;
const PRESSURE: usize = 129;
const PROGRAM: usize = 130;
/// The bank select values (CC 0, CC 32) in force when the program in force was written: the bank
/// that selected the sounding patch.
const BANK0_AT_PROGRAM: usize = 131;
const BANK32_AT_PROGRAM: usize = 132;
/// Ids a destination channel holds a value for.
const IDS: usize = 133;
/// The kinds a chase sends on one destination channel: 110 controllers (bank select included),
/// pitch bend, channel pressure and program.
pub(crate) const KINDS: usize = 113;
/// Where the bank select and program group starts in [`ORDER`]: CC 0, CC 32, program.
const GROUP: usize = 4;

const fn is_pedal(cc: usize) -> bool {
    matches!(cc, 64 | 66 | 67 | 69)
}

/// A controller the chase sends: not a parameter-number controller (its data entry would land in
/// whatever parameter the device has selected), not a channel mode message (a command) and not a
/// note prefix (it acts on the next note).
const fn chased_cc(cc: usize) -> bool {
    !matches!(cc, 6 | 38 | 84 | 88 | 96..=101 | 120..=127)
}

/// The chase's fixed order on one destination channel, as controller ids.
pub(crate) const ORDER: [u8; KINDS] = order();

const fn order() -> [u8; KINDS] {
    let mut o = [0u8; KINDS];
    o[0] = 64;
    o[1] = 66;
    o[2] = 67;
    o[3] = 69;
    o[GROUP] = 0;
    o[GROUP + 1] = 32;
    o[GROUP + 2] = PROGRAM as u8;
    o[7] = BEND as u8;
    o[8] = PRESSURE as u8;
    let (mut i, mut cc) = (9, 1);
    while cc < 128 {
        if cc != 32 && !is_pedal(cc) && chased_cc(cc) {
            o[i] = cc as u8;
            i += 1;
        }
        cc += 1;
    }
    assert!(i == KINDS, "the chase's order holds every kind once");
    o
}

/// The controller id a clip controller writes; `None` for poly pressure.
fn id_of_kind(kind: CtrlKind) -> Option<usize> {
    match kind {
        CtrlKind::Cc(n) => Some(usize::from(n & 0x7F)),
        CtrlKind::PitchBend => Some(BEND),
        CtrlKind::ChannelPressure => Some(PRESSURE),
        CtrlKind::Program => Some(PROGRAM),
        CtrlKind::PolyPressure(_) => None,
    }
}

/// The message of controller `id` at `value` on zero-based `channel`, and its length.
fn message(id: usize, value: i32, channel: u8) -> ([u8; 3], u8) {
    let kind = match id {
        BEND => CtrlKind::PitchBend,
        PRESSURE => CtrlKind::ChannelPressure,
        PROGRAM => CtrlKind::Program,
        n => CtrlKind::Cc(u8::try_from(n).unwrap_or(0)),
    };
    let m = ctrl_message(kind, value, 0);
    let len = if matches!(m[0], 0xC0 | 0xD0) { 2 } else { 3 };
    ([m[0] | (channel & 0x0F), m[1], if len == 3 { m[2] } else { 0 }], len)
}

/// One track's last write of an id on a destination channel, in the track's clip time: its sample,
/// its value, and the end of the clip that wrote it.
#[derive(Clone, Copy)]
struct Last {
    at: Samples,
    value: i32,
    end: Samples,
}

const NO_LAST: Last = Last { at: Samples::MIN, value: 0, end: Samples::MAX };

/// The value in force of an id on a destination channel: when it was written on the timeline (a
/// released pedal at its clip's end), the value, and the index of the track that wrote it.
#[derive(Clone, Copy)]
struct Write {
    at: Samples,
    value: i32,
    track: u32,
}

impl Write {
    const NONE: Self = Self { at: Samples::MIN, value: 0, track: 0 };

    fn is_set(self) -> bool {
        self.at != Samples::MIN
    }
}

/// The last write of every id before `pos` (a session sample) in `t`'s visible clip content, per
/// destination channel of `dest` (`last` holds `IDS` entries per channel). As playback places
/// them: the track's MIDI Track Offset and Delay, loop cycles, the grid end, the left edge's hidden
/// events, muted clips.
fn scan_track(s: &Session, t: &Track, dest: Destination, pos: Samples, last: &mut [Last]) {
    scan_writes(s, t, dest, pos, last, |_, id| Some((id, pos)));
}

#[cfg(feature = "testing")]
thread_local! {
    /// Tests: controller events the chase has read on this thread ([`chase_scanned_events`]).
    static SCANNED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Tests: how many controller events the chase has read on this thread so far (its cost measure).
#[cfg(feature = "testing")]
#[must_use]
pub fn chase_scanned_events() -> u64 {
    SCANNED.with(std::cell::Cell::get)
}

/// [`scan_track`] with a limit per write: `limit(channel, id)` gives the slot the write is kept in
/// and the session sample it must lie before, or `None` to skip it; `most` is the latest of them.
fn scan_writes(
    s: &Session,
    t: &Track,
    dest: Destination,
    most: Samples,
    last: &mut [Last],
    limit: impl Fn(usize, usize) -> Option<(usize, Samples)>,
) {
    last.fill(NO_LAST);
    let offset = midi_offset(s, t);
    let most = most.saturating_sub(offset);
    let rtp = Rtp::of(s, t);
    let sr = s.sample_rate;
    for clip in t.clips() {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        if clip.muted || clip.start.min(grid_start(s, clip)) >= most {
            continue;
        }
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        let grid = grid_end(s, clip);
        let looping = midi_loop_frame(s, clip);
        for c in sequence.ctrls.iter().filter(|c| !left_hidden(clip, c.tick)) {
            #[cfg(feature = "testing")]
            SCANNED.with(|n| n.set(n.get().saturating_add(1)));
            let Some(id) = id_of_kind(c.kind) else { continue };
            let channel = usize::from(dest.channel(c.channel));
            let Some((id, until)) = limit(channel, id) else { continue };
            let until = until.saturating_sub(offset).min(grid);
            let Some(slot) = last.get_mut(channel * IDS + id) else { continue };
            // As playback places it: the Delay moves it, and in a clip that is not looped no earlier
            // than tick 0.
            let tick = c.tick.saturating_add(rtp.delay);
            let tick = if looping.is_some() { tick } else { tick.max(0) };
            let first = s.tempo.tick_to_samples(base.saturating_add(tick), sr);
            let mut at = Some(first);
            if let Some(frame) = looping {
                // The latest cycle that sounds before `until` (ADR 0019); a controller a start trim
                // moved before the clip start only sounds in the cycles.
                let rel = first.saturating_sub(frame.origin);
                if rel >= frame.range.end {
                    continue;
                }
                if rel < 0 {
                    at = None;
                }
                if rel >= frame.range.start
                    && let Some(repeat) = frame.latest_before(s, rel, until)
                {
                    at = Some(repeat);
                }
            }
            if let Some(at) = at
                && at < until
                && at >= slot.at
            {
                *slot = Last { at, value: c.value, end: clip.end() };
            }
        }
    }
}

/// Merges one track's last writes (from [`scan_track`] at `pos`) into the destination's values: the
/// later write on the timeline wins, a later track at a tie. A pedal its clip left held, the clip
/// ended at or before `pos`, counts as released at the clip's end (the clip-end release, which
/// playback sends there).
fn merge(last: &[Last], offset: Samples, pos: Samples, track: u32, into: &mut [Write]) {
    let pos = pos.saturating_sub(offset);
    for (i, (l, w)) in last.iter().zip(into.iter_mut()).enumerate() {
        if l.at == Samples::MIN {
            continue;
        }
        let released = is_pedal(i % IDS) && l.end <= pos && l.value >= 64;
        let (at, value) = if released { (l.end, 0) } else { (l.at, l.value) };
        let at = at.saturating_add(offset);
        if at >= w.at {
            *w = Write { at, value, track };
        }
    }
}

/// For each destination channel of `table` with a program in force, the bank select values in
/// force when that program was written from `t`'s content, merged into `table` as
/// `BANK0_AT_PROGRAM` and `BANK32_AT_PROGRAM`. `shift` and `offset` as for the track's main merge;
/// `pos` the chase position. A bank select on the program's own sample precedes it on the same
/// track (the same-time order sends it first), and on an earlier track; a later track's bank select
/// on that sample goes out after the program (playback sends each track's events in session
/// order) and only latches for the next one.
#[allow(clippy::too_many_arguments)]
fn merge_banks_at_program(
    s: &Session,
    t: &Track,
    dest: Destination,
    shift: Samples,
    offset: Samples,
    pos: Samples,
    track: u32,
    last: &mut [Last],
    table: &mut [Write],
) {
    let mut cutoff = [Samples::MIN; 16];
    for (channel, c) in cutoff.iter_mut().enumerate() {
        if let Some(w) = table.get(channel * IDS + PROGRAM).filter(|w| w.is_set()) {
            let after = track > w.track;
            *c = w.at.saturating_add(shift).saturating_add(if after { 0 } else { 1 });
        }
    }
    let most = cutoff.iter().copied().max().unwrap_or(Samples::MIN);
    if most == Samples::MIN {
        return;
    }
    scan_writes(s, t, dest, most, last, |channel, id| {
        let c = cutoff.get(channel).copied().filter(|&c| c != Samples::MIN)?;
        match id {
            0 => Some((BANK0_AT_PROGRAM, c)),
            32 => Some((BANK32_AT_PROGRAM, c)),
            _ => None,
        }
    });
    merge(last, offset, pos, track, table);
}

/// Ids playback has sent on a destination channel since the jump, one bit each.
type Sent = [u64; 3];

fn has(sent: &Sent, id: usize) -> bool {
    sent.get(id / 64).is_some_and(|w| w & (1 << (id % 64)) != 0)
}

/// What [`step`] did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    /// The cursor moved past one kind (or the whole group).
    Moved,
    /// The budget has no room for what is at the cursor.
    Blocked,
    /// The cursor is past the last kind.
    Done,
}

/// One destination channel's bank and program group as values: the bank select values in force
/// when the program in force was written (the bank that selected the sounding patch), that program,
/// and the bank select values in force at the position (the latch the device must end with).
/// `None` where nothing was written; an unwritten bank component has no default. Fixed size and
/// `Copy`: the one description of a group the chase and the MIDI output thread both decide from
/// ([`BankProgram::sends`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BankProgram {
    /// CC 0 and CC 32 in force when the program was written.
    pub selecting: [Option<u8>; 2],
    pub program: Option<u8>,
    /// CC 0 and CC 32 in force at the position.
    pub latch: [Option<u8>; 2],
}

/// The controller id of each place of a group's messages ([`BankProgram::sends`]), in sending
/// order: the selecting CC 0 and CC 32, the program, then the latch's CC 0 and CC 32.
pub const GROUP_PLACES: [usize; 5] = [0, 32, PROGRAM, 0, 32];

impl BankProgram {
    /// What of the group goes, by place ([`GROUP_PLACES`]), each with its value.
    ///
    /// With no `sent` (a start, a locate) the whole group: where a program is in force, the
    /// selecting bank values (each if written), the program, then each latch value that differs
    /// from the one that selected the program; where none is, the latch alone.
    ///
    /// With `sent`, what the destination was last sent (a loop wrap): the whole group when the
    /// destination was last sent another program, or that program with another written selecting
    /// bank component (one never sent differs); else only the latch values that differ from the
    /// last sent, so a destination already sounding the patch is not reloaded; nothing when the
    /// latch matches too.
    #[must_use]
    pub fn sends(&self, sent: Option<&BankProgramSent>) -> [Option<u8>; 5] {
        let differs = |i: usize| self.latch[i].filter(|&v| sent.is_none_or(|s| s.bank(i) != Some(v)));
        let Some(program) = self.program else { return [None, None, None, differs(0), differs(1)] };
        let reload =
            sent.is_none_or(|s| s.program() != Some(program) || (0..2).any(|i| self.selecting[i].is_some_and(|b| s.bank_at_program(i) != Some(b))));
        if !reload {
            return [None, None, None, differs(0), differs(1)];
        }
        let then = |i: usize| self.latch[i].filter(|&v| self.selecting[i] != Some(v));
        [self.selecting[0], self.selecting[1], Some(program), then(0), then(1)]
    }

    /// The messages of [`Self::sends`] on zero-based `channel`, in sending order.
    #[must_use]
    pub fn messages(&self, channel: u8, sent: Option<&BankProgramSent>) -> [Option<([u8; 3], u8)>; 5] {
        let mut out = [None; 5];
        for ((slot, value), id) in out.iter_mut().zip(self.sends(sent)).zip(GROUP_PLACES) {
            *slot = value.map(|v| message(id, i32::from(v), channel));
        }
        out
    }
}

/// No value sent to that destination channel (or not known).
pub(crate) const UNSENT: i16 = i16::MIN;

/// The value a message of controller `id` carries, as compared: the data byte, or a pitch bend's
/// 14 bits.
fn encoded(id: usize, bytes: &[u8]) -> i16 {
    let (a, b) = (bytes.get(1).copied().unwrap_or(0), bytes.get(2).copied().unwrap_or(0));
    match id {
        BEND => (i16::from(a & 0x7F)) | (i16::from(b & 0x7F) << 7),
        PROGRAM | PRESSURE => i16::from(a & 0x7F),
        _ => i16::from(b & 0x7F),
    }
}

/// The encoded value the chase would send for `w` of controller `id`.
fn encoded_write(id: usize, w: Write) -> i16 {
    encoded(id, &message(id, w.value, 0).0)
}

/// The bank and program group of one destination channel's values `table`: the bank latch at the
/// position always; where a program is in force, the bank select values in force when it was
/// written and that program. When the landing block writes a program on its own first sample
/// (`landing_program`), the chase sends the bank in force before the position and leaves the
/// program to that block. Also the track the group travels with: the program's writer (bank and
/// program travel together at the program's time), else the latch's.
fn bank_and_program_group(table: &[Write], landing_program: bool) -> (BankProgram, u32) {
    let value = |id: usize| table.get(id).copied().filter(|w| w.is_set());
    let byte = |id: usize, slot: usize| value(slot).map(|w| u8::try_from(encoded_write(id, w)).unwrap_or(0));
    let latch = [byte(0, 0), byte(32, 32)];
    let latch_writer = value(0).or(value(32)).map_or(0, |w| w.track);
    let Some(program) = byte(PROGRAM, PROGRAM).filter(|_| !landing_program) else {
        return (BankProgram { latch, ..BankProgram::default() }, latch_writer);
    };
    let selecting = [byte(0, BANK0_AT_PROGRAM), byte(32, BANK32_AT_PROGRAM)];
    (BankProgram { selecting, program: Some(program), latch }, value(PROGRAM).map_or(latch_writer, |w| w.track))
}

/// What the chase hands its caller to push: one message, or one channel's bank and program group,
/// which the output sends whole ([`BankProgram::messages`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restore {
    /// A controller, bend, pressure or pedal value at the block's start.
    Message(ExternalMidi),
    /// The bank and program group of zero-based destination channel `channel`.
    Patch { channel: u8, group: BankProgram },
}

/// The kind (or the bank and program group) at `cursor` of one destination channel's values
/// `table`: handed to `emit` (the writing track's index and what to send) unless unwritten or sent
/// by playback since the jump (`sent`), within `budget`. The group goes whole or not at all, never
/// split across blocks; playback's own bank select or program since the jump cancels the whole
/// group, so a chased program never lands on playback's bank.
fn step(
    table: &[Write],
    sent: &Sent,
    landing_program: bool,
    channel: u8,
    cursor: &mut usize,
    budget: &mut usize,
    emit: &mut impl FnMut(u32, Restore),
) -> Step {
    let Some(&id) = ORDER.get(*cursor) else { return Step::Done };
    if *cursor == GROUP {
        let (group, track) = bank_and_program_group(table, landing_program);
        let need = group.sends(None).iter().flatten().count();
        if need == 0 || [0, 32, PROGRAM].iter().any(|&id| has(sent, id)) {
            *cursor += 3;
            return Step::Moved;
        }
        if need > *budget {
            return Step::Blocked;
        }
        emit(track, Restore::Patch { channel, group });
        *budget -= need;
        *cursor += 3;
        return Step::Moved;
    }
    let id = usize::from(id);
    if let Some(w) = table.get(id).copied().filter(|w| w.is_set())
        && !has(sent, id)
    {
        if *budget == 0 {
            return Step::Blocked;
        }
        let (bytes, len) = message(id, w.value, channel);
        emit(w.track, Restore::Message(ExternalMidi { offset: 0, bytes, len }));
        *budget -= 1;
    }
    *cursor += 1;
    Step::Moved
}

/// What a destination channel was last sent of bank select and program (CC 0, CC 32, program, and
/// the bank latched when that program went out; [`UNSENT`] where nothing is known): what a loop
/// wrap's group compares against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BankProgramSent([i16; 5]);

/// The ids [`BankProgramSent`] keeps, in its order.
const BANK_PROGRAM_IDS: [usize; 5] = [0, 32, PROGRAM, BANK0_AT_PROGRAM, BANK32_AT_PROGRAM];

impl Default for BankProgramSent {
    fn default() -> Self {
        Self([UNSENT; 5])
    }
}

impl BankProgramSent {
    /// The five values out of a destination channel's state by controller id (`IDS` entries).
    fn of_ids(state: &[i16]) -> Self {
        Self(BANK_PROGRAM_IDS.map(|id| state.get(id).copied().unwrap_or(UNSENT)))
    }

    fn slot(&self, slot: usize) -> Option<u8> {
        self.0.get(slot).copied().filter(|&v| v != UNSENT).and_then(|v| u8::try_from(v).ok())
    }

    /// The bank select value last sent: `component` 0 for CC 0, 1 for CC 32; `None` when none was.
    #[must_use]
    pub fn bank(&self, component: usize) -> Option<u8> {
        self.slot(component.min(1))
    }

    /// The program last sent.
    #[must_use]
    pub fn program(&self) -> Option<u8> {
        self.slot(2)
    }

    /// The bank select value latched when the last program went out (`component` as [`Self::bank`]).
    #[must_use]
    pub fn bank_at_program(&self, component: usize) -> Option<u8> {
        self.slot(3 + component.min(1))
    }
}

/// Marks in `landing` (one `Sent` per destination channel) the kinds `t` writes on the landing
/// block's first sample `pos` (render position; `shift` its time offset), bank select and program
/// excepted: playback sends them there, so the jump's chase leaves them to it. A program written
/// there sets its channel's bit in `programs` instead: the chase then still sends the bank in
/// force before the position, and leaves only the program to the block.
#[allow(clippy::too_many_arguments)]
fn mark_landing(
    s: &Session,
    t: &Track,
    dest: Destination,
    pos: Samples,
    shift: Samples,
    offset: Samples,
    landing: &mut [Sent],
    programs: &mut u16,
    last: &mut [Last],
) {
    scan_track(s, t, dest, pos.saturating_add(shift).saturating_add(1), last);
    for (k, l) in last.iter().enumerate() {
        let (channel, id) = (k / IDS, k % IDS);
        if l.at == Samples::MIN || l.at.saturating_add(offset) < pos || id == 0 || id == 32 {
            continue;
        }
        if id == PROGRAM {
            *programs |= 1 << (channel & 15);
        } else if let Some(word) = landing.get_mut(channel).and_then(|w| w.get_mut(id / 64)) {
            *word |= 1 << (id % 64);
        }
    }
}

/// Chase messages on external destinations per block, across every port (ADR 0071 C2): what does
/// not fit continues at the start of the following blocks.
pub const CHASE_PER_BLOCK: usize = 256;
/// Ports a chase is kept for at once: a port beyond it is not chased, and is counted
/// ([`ExternalChase::ports_not_chased`]).
pub const CHASE_PORTS: usize = 64;

/// The controller id and the channel of a raw MIDI 1.0 message; `None` for anything else.
fn id_of_message(message: &[u8]) -> Option<(usize, usize)> {
    let status = *message.first()?;
    let channel = usize::from(status & 0x0F);
    let id = match status & 0xF0 {
        0xB0 => usize::from(*message.get(1)? & 0x7F),
        0xE0 => BEND,
        0xD0 => PRESSURE,
        0xC0 => PROGRAM,
        _ => return None,
    };
    Some((id, channel))
}

fn mark(sent: &mut [Sent; 16], channel: usize, id: usize) {
    if let Some(word) = sent.get_mut(channel).and_then(|s| s.get_mut(id / 64)) {
        *word |= 1 << (id % 64);
    }
}

/// A fingerprint of an external MIDI port (not its channel); `None` for an internal destination.
/// Hashes in place: no allocation.
#[must_use]
pub fn port_key(output: &MidiOutput) -> Option<u64> {
    let MidiOutput::External { port, .. } = output else { return None };
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    (port.backend.as_str(), port.name.as_str(), port.ordinal, port.id.as_str()).hash(&mut h);
    Some(h.finish())
}

/// The port `t` plays its own clips to on the external output: an active MIDI track with an
/// external destination (a frozen track plays its render, not MIDI: the plan's session holds it as
/// an audio track).
fn reaches(t: &Track) -> Option<u64> {
    (t.kind.is_midi() && !t.inactive).then(|| port_key(&t.midi_output)).flatten()
}

/// Whether any track's solo is in force, as the mix counts it: an inactive track's solo solos
/// nothing (ADR 0058 decision 6).
#[must_use]
pub fn any_solo(s: &Session) -> bool {
    s.tracks.iter().any(|t| t.mixer.solo && !t.inactive)
}

/// Whether the mix silences `t` on its external MIDI output (ADR 0058 decision 6 as amended
/// 2026-12-13, #818): a mute beats solo, and the mutes that reach a hardware track are its own, a
/// muted group (or a group on a muted VCA) around it at any depth and its VCA's; with a solo in
/// force (`any_solo`, [`any_solo`]) a track that is not soloed, not solo safe, not inside a soloed
/// group and not on a soloed VCA is silent. A silenced track still ends its notes, but sends no
/// other event and contributes nothing to a chase. The walks allocate nothing.
#[must_use]
pub fn external_silent(s: &Session, t: &Track, any_solo: bool) -> bool {
    let muted = t.mixer.mute || s.inside_muted_folder(t) || s.vca_of(t).is_some_and(|v| v.mixer.mute);
    muted || (any_solo && !t.mixer.solo && !t.mixer.solo_safe && !s.inside_soloed_folder(t) && !s.on_soloed_vca(t))
}

/// What made a port's chase: the output treats each differently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Jump {
    /// Playback started from Stop: nothing sounds yet, so the chase can go out at once, ahead of
    /// the first note, without changing what is heard.
    Start,
    /// A locate while playing (or a recording latch's jump): the whole required state, at the
    /// jump's own instant.
    Locate,
    /// A loop wrap: at the wrap's instant, and quiet: the output skips what the port already has.
    Wrap,
}

/// One port's pending chase: what made it, the jump position and, per destination channel, the
/// cursor into [`ORDER`] and the kinds playback has sent since the jump.
#[derive(Clone, Copy)]
struct PortChase {
    key: u64,
    jump: Jump,
    at: Samples,
    /// Per destination channel, a bit: the landing block writes a program on its first sample.
    landing_program: u16,
    cursor: [u8; 16],
    sent: [Sent; 16],
    /// Per destination channel, a bit: something is still to be pushed there in a later block
    /// (every channel until the port's first turn).
    left: u16,
}

impl PortChase {
    fn new(key: u64, jump: Jump, at: Samples) -> Self {
        Self { key, jump, at, landing_program: 0, cursor: [0; 16], sent: [[0; 3]; 16], left: u16::MAX }
    }

    /// The block at the jump position, before anything of this chase went out.
    fn landing(&self, pos: Samples) -> bool {
        self.at == pos && self.cursor.iter().all(|&c| c == 0)
    }

    fn done(&self) -> bool {
        self.cursor.iter().all(|&c| usize::from(c) >= KINDS)
    }
}

/// The controller chase of the external output (ADR 0071 C2): per port and destination channel, at
/// most [`CHASE_PER_BLOCK`] messages a block, continued at the following blocks' starts. Fixed
/// state, allocated once by [`ExternalChase::new`]; nothing allocates on the audio thread. It keeps
/// no memory of what was sent: whether a wrap's value changes anything is the output thread's
/// decision, at send time.
pub struct ExternalChase {
    ports: Vec<PortChase>,
    /// One track's last writes per destination channel of a port (16 x `IDS`).
    last: Box<[Last]>,
    /// The port's values in force per destination channel (16 x `IDS`).
    table: Box<[Write]>,
    /// Ports a jump found beyond [`CHASE_PORTS`] and did not chase, since this chase was made.
    not_chased: u64,
}

impl Default for ExternalChase {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for ExternalChase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExternalChase").field("ports", &self.ports.len()).finish_non_exhaustive()
    }
}

impl ExternalChase {
    /// Allocates the chase's fixed state (not on the audio thread).
    #[must_use]
    pub fn new() -> Self {
        Self {
            ports: Vec::with_capacity(CHASE_PORTS),
            last: vec![NO_LAST; 16 * IDS].into_boxed_slice(),
            table: vec![Write::NONE; 16 * IDS].into_boxed_slice(),
            not_chased: 0,
        }
    }

    /// A start of playback, a locate or a loop wrap (`jump`) at `at`: every port a track of `s`
    /// plays to is chased from `at`; a chase still pending from an earlier jump is replaced.
    pub fn start(&mut self, s: &Session, jump: Jump, at: Samples) {
        self.ports.clear();
        for t in &s.tracks {
            if let Some(key) = reaches(t) {
                self.add(key, jump, at);
            }
        }
    }

    /// The clip events of `t` alone jumped to `at` (a recording latch cleared its time offset, ADR
    /// 0066 sections 5 and 7): the port it plays to is chased from `at` again, as at a locate.
    pub fn start_track(&mut self, t: &Track, at: Samples) {
        if let Some(key) = reaches(t) {
            self.add(key, Jump::Locate, at);
        }
    }

    fn add(&mut self, key: u64, jump: Jump, at: Samples) {
        if let Some(p) = self.ports.iter_mut().find(|p| p.key == key) {
            *p = PortChase::new(key, jump, at);
        } else if self.ports.len() < CHASE_PORTS {
            self.ports.push(PortChase::new(key, jump, at));
        } else {
            self.not_chased = self.not_chased.saturating_add(1);
        }
    }

    /// Ports a jump left unchased because more than [`CHASE_PORTS`] were in use.
    #[must_use]
    pub fn ports_not_chased(&self) -> u64 {
        self.not_chased
    }

    /// A tempo re-anchor (ADR 0066 rule 1.1) while a chase continues: every pending port starts
    /// over from `at`, the position the next block continues from; ports already sent keep what
    /// they sent.
    pub fn restart(&mut self, at: Samples) {
        for p in &mut self.ports {
            *p = PortChase::new(p.key, p.jump, at);
        }
    }

    /// Stop: a pending chase is retired.
    pub fn retire(&mut self) {
        self.ports.clear();
    }

    /// A chase is still to be pushed.
    #[must_use]
    pub fn pending(&self) -> bool {
        !self.ports.is_empty()
    }

    /// Whether the chase of the port `key` still has something to push on zero-based destination
    /// `channel` in a later block: a note there cannot have its state in force in time (ADR 0071 C2;
    /// a continuation follows at least [`CHASE_PER_BLOCK`] messages), so the caller withholds it.
    #[must_use]
    pub fn continuing(&self, key: u64, channel: u8) -> bool {
        self.ports.iter().any(|p| p.key == key && p.left & (1 << (channel & 15)) != 0)
    }

    /// Playback pushed `message` to the port `key` ([`port_key`]): a pending chase skips its kind on
    /// that channel from now on (a bank select or a program cancels the whole group).
    pub fn played(&mut self, key: u64, message: &[u8]) {
        let Some((id, channel)) = id_of_message(message) else { return };
        for p in self.ports.iter_mut().filter(|p| p.key == key) {
            mark(&mut p.sent, channel, id);
        }
    }

    /// The chase of the block `pos..pos + frames` (render positions), at its start, before its own
    /// events: for each pending port in turn, the values in force at its jump position on each
    /// destination channel, kind by kind across the channels in the fixed order, at most
    /// [`CHASE_PER_BLOCK`] messages in all. `emit` gets the track it travels with (its timing and
    /// destination), what made the port's chase and what to push, and answers whether the output
    /// took it.
    ///
    /// The values are taken anew at each block from the session in force, so a track silenced since
    /// the jump sends nothing. On a track holding ownership cursors across a tempo re-anchor (ADR
    /// 0066 section 3), a kind it wrote between the jump position and the block's end is left to
    /// playback (owed or on time), so the chase never sends a value an owed controller is about to
    /// replace.
    pub fn block(
        &mut self,
        s: &Session,
        own: &mut ExternalOwnership<'_>,
        pos: Samples,
        frames: usize,
        mut emit: impl FnMut(&Track, Jump, Restore) -> bool,
    ) {
        let mut budget = CHASE_PER_BLOCK;
        let solo = any_solo(s);
        let end = pos.saturating_add(frames as Samples);
        // Every pending port at its landing block is marked before any allowance is spent, and a
        // channel whose landing block writes a program gets the bank in force before the position
        // now, outside the allowance (at most two messages a channel): a port behind a large chase
        // must not leave playback's program there to land on another bank.
        for i in 0..self.ports.len() {
            let Some(mut port) = self.ports.get(i).copied() else { continue };
            if !port.landing(pos) {
                continue;
            }
            self.fill(s, own, &mut port, pos, end, solo);
            for channel in 0u8..16 {
                let c = usize::from(channel);
                if port.landing_program & (1 << c) == 0 || [0, 32, PROGRAM].iter().any(|&id| port.sent.get(c).is_some_and(|sent| has(sent, id))) {
                    continue;
                }
                let values = self.table.get(c * IDS..(c + 1) * IDS).unwrap_or(&[]);
                let (group, track) = bank_and_program_group(values, true);
                // The group is done once the output took the bank: the block's program follows it.
                // A bank select the output refused is not marked, so the group's turn below offers
                // it again, still before the block's own events.
                if group.sends(None).iter().any(Option::is_some)
                    && let Some(t) = s.tracks.get(track as usize)
                    && emit(t, port.jump, Restore::Patch { channel, group })
                {
                    mark(&mut port.sent, c, 0);
                    mark(&mut port.sent, c, 32);
                }
            }
            if let Some(p) = self.ports.get_mut(i) {
                *p = port;
            }
        }
        let mut i = 0;
        while let Some(mut port) = self.ports.get(i).copied() {
            self.fill(s, own, &mut port, pos, end, solo);
            let jump = port.jump;
            let blocked = send_port(&self.table, &mut port, &mut budget, &mut |track, restore| {
                if let Some(t) = s.tracks.get(track as usize) {
                    emit(t, jump, restore);
                }
            });
            port.left = left_channels(&self.table, &port);
            if port.done() {
                self.ports.remove(i);
            } else {
                if let Some(p) = self.ports.get_mut(i) {
                    *p = port;
                }
                i += 1;
            }
            if blocked {
                break;
            }
        }
    }

    /// The values in force for `port` at its jump position, into `self.table`: every reaching
    /// track scanned (at its time offset), the landing block's own first-sample writes marked at
    /// the landing block, and a cursor-holding track's writes since the jump left to playback.
    fn fill(&mut self, s: &Session, own: &mut ExternalOwnership<'_>, port: &mut PortChase, pos: Samples, end: Samples, solo: bool) {
        self.table.fill(Write::NONE);
        let landing = port.landing(pos);
        for (index, t) in (0u32..).zip(&s.tracks) {
            if reaches(t) != Some(port.key) || external_silent(s, t, solo) {
                continue;
            }
            let dest = Destination::of(t);
            // A samples-timebase track's events are read where its sound is (ADR 0066 section 2):
            // at the render position plus its time offset, as playback reads them.
            let (shift, holding) = own.of(t.id).map_or((0, false), |o| (o.material(0), o.holding()));
            let offset = midi_offset(s, t).saturating_sub(shift);
            if landing {
                // What the landing block writes on its first sample goes from playback there.
                mark_landing(s, t, dest, pos, shift, offset, &mut port.sent, &mut port.landing_program, &mut self.last);
            }
            if holding {
                scan_track(s, t, dest, end.saturating_add(shift), &mut self.last);
                for (k, l) in self.last.iter().enumerate() {
                    if l.at != Samples::MIN && l.at.saturating_add(offset) >= port.at {
                        mark(&mut port.sent, k / IDS, k % IDS);
                    }
                }
            }
            scan_track(s, t, dest, port.at.saturating_add(shift), &mut self.last);
            merge(&self.last, offset, port.at, index, &mut self.table);
        }
        // The banks that selected the programs in force, once every track's program is known.
        for (index, t) in (0u32..).zip(&s.tracks) {
            if reaches(t) != Some(port.key) || external_silent(s, t, solo) {
                continue;
            }
            let shift = own.of(t.id).map_or(0, |o| o.material(0));
            let offset = midi_offset(s, t).saturating_sub(shift);
            merge_banks_at_program(s, t, Destination::of(t), shift, offset, port.at, index, &mut self.last, &mut self.table);
        }
    }
}

/// The destination channels of `port` with something still to push from their cursors, against the
/// port's values `table` (as [`step`] would find them).
fn left_channels(table: &[Write], port: &PortChase) -> u16 {
    let mut left = 0;
    for channel in 0..16 {
        let (Some(&cursor), Some(sent)) = (port.cursor.get(channel), port.sent.get(channel)) else { continue };
        let values = table.get(channel * IDS..(channel + 1) * IDS).unwrap_or(&[]);
        let mut at = usize::from(cursor);
        while let Some(&id) = ORDER.get(at) {
            let pending = if at == GROUP {
                let (group, _) = bank_and_program_group(values, port.landing_program & (1 << channel) != 0);
                at += 3;
                group.sends(None).iter().any(Option::is_some) && ![0, 32, PROGRAM].iter().any(|&id| has(sent, id))
            } else {
                at += 1;
                values.get(usize::from(id)).is_some_and(|w| w.is_set()) && !has(sent, usize::from(id))
            };
            if pending {
                left |= 1 << channel;
                break;
            }
        }
    }
    left
}

/// One port's chase from its cursors, kind by kind across its 16 destination channels (a channel's
/// pedals, then every channel's bank and program, and so on); true when the budget stopped it.
fn send_port(table: &[Write], port: &mut PortChase, budget: &mut usize, emit: &mut impl FnMut(u32, Restore)) -> bool {
    loop {
        let Some(phase) = port.cursor.iter().copied().min().map(usize::from).filter(|&c| c < KINDS) else { return false };
        for channel in 0u8..16 {
            let c = usize::from(channel);
            let (Some(cursor), Some(sent)) = (port.cursor.get_mut(c), port.sent.get(c)) else { continue };
            if usize::from(*cursor) != phase {
                continue;
            }
            let values = table.get(c * IDS..(c + 1) * IDS).unwrap_or(&[]);
            let mut at = usize::from(*cursor);
            let landing_program = port.landing_program & (1 << c) != 0;
            let step = step(values, sent, landing_program, channel, &mut at, budget, emit);
            *cursor = u8::try_from(at).unwrap_or(u8::MAX);
            if step == Step::Blocked {
                return true;
            }
        }
    }
}

#[path = "chase_sent.rs"]
mod sent;
pub use sent::{ControllerKind, SentState};

#[cfg(test)]
#[path = "chase_tests.rs"]
mod tests;
