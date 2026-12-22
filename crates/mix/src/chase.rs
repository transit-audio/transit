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
//!
//! **The reading budget:** finding a port's values reads its tracks' controller events on the
//! audio thread, at most [`CHASE_SCAN_PER_BLOCK`] a block; a reading that does not fit continues
//! at the next block from where it stopped, one port at a time in turn. Until its messages went, a
//! port's channels are [`ExternalChase::continuing`], so their notes are withheld and reported, as
//! for the message allowance. A session whose reading fits restores exactly as it would unbudgeted.

use super::*;
use crate::ExternalOwnership;
use crate::midi::{Destination, Rtp, ctrl_message, grid_end, grid_start, left_hidden, midi_loop_frame, midi_offset};
use transit_model::{MidiOutChannel, MidiOutput};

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

/// One track's last writes per destination channel (16 x `IDS`), and the channels holding any:
/// a scan clears and a merge reads only those, so a track writing one channel costs one channel.
struct LastTable {
    slots: Box<[Last]>,
    touched: u16,
}

impl LastTable {
    fn new() -> Self {
        Self { slots: vec![NO_LAST; 16 * IDS].into_boxed_slice(), touched: 0 }
    }

    fn clear(&mut self) {
        for channel in 0..16 {
            if self.touched & (1 << channel) != 0
                && let Some(c) = self.slots.get_mut(channel * IDS..(channel + 1) * IDS)
            {
                c.fill(NO_LAST);
            }
        }
        self.touched = 0;
    }

    /// The written entries, with their index (channel x `IDS` + id).
    fn written(&self) -> impl Iterator<Item = (usize, &Last)> {
        (0..16usize)
            .filter(|c| self.touched & (1 << c) != 0)
            .flat_map(|c| (c * IDS..(c + 1) * IDS).filter_map(|k| self.slots.get(k).map(|l| (k, l))))
            .filter(|(_, l)| l.at != Samples::MIN)
    }
}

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

/// The chase's work per block on the audio thread (ADR 0071 C2), in units of one controller event
/// read; a clip visited costs one, a track looked at one, and each track scan [`SCAN_COST`] for
/// clearing its table and merging it. What does not fit continues at the following blocks from
/// where it stopped; the channels not yet restored are [`ExternalChase::continuing`] meanwhile.
/// Sized so the worst block stays a small fraction of a 128-frame block at 48 kHz (2.67 ms):
/// measured in release on a loaded workstation (`tests/chase_cost.rs`), the longest block of the
/// shapes there took 0.11 to 0.39 ms across runs (about 12 ns an event read), where the 64-port
/// worst case took 4.6 ms in one block unbudgeted.
pub const CHASE_SCAN_PER_BLOCK: usize = 8_192;
/// What starting one track scan costs against [`CHASE_SCAN_PER_BLOCK`] besides its events and the
/// channels it writes ([`CHANNEL_COST`]).
pub const SCAN_COST: usize = 16;
/// What a destination channel a track scan writes costs against [`CHASE_SCAN_PER_BLOCK`] (clearing
/// its 133 entries for the next scan and merging them into the port's values).
pub const CHANNEL_COST: usize = 48;

/// Controller events a reading passes by their tick alone (written at or after the position, so
/// never kept) for one unit of [`CHASE_SCAN_PER_BLOCK`]: measured in release about 1.4 ns a pass
/// against about 12 ns an event read (`tests/chase_cost.rs`).
pub const PASSES_PER_UNIT: u8 = 8;

/// Clips a jump looks at, at most, to find which destination channels its ports have controller
/// history on ([`ExternalChase::start`]), each one unit taken from the jump block's reading budget;
/// a track whose clips are not all looked at within it counts every channel it can write as having
/// history (its first notes there wait on the port's reading, never on a missing state).
pub const HISTORY_LOOKS: usize = CHASE_SCAN_PER_BLOCK / 2;

/// Where a scan of one track's clips stands: started (its table cleared), the clip and the
/// controller event it continues at, and the passes left of the unit last taken for passing events
/// ([`PASSES_PER_UNIT`]).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct ScanAt {
    started: bool,
    clip: usize,
    event: usize,
    passes: u8,
}

/// Takes `n` units from `budget`, or nothing when it has fewer.
fn take(budget: &mut usize, n: usize) -> bool {
    let ok = *budget >= n;
    if ok {
        *budget -= n;
    }
    ok
}

/// The last write of every id before `pos` (a session sample) in `t`'s visible clip content, per
/// destination channel of `dest` (`last` holds `IDS` entries per channel). As playback places
/// them: the track's MIDI Track Offset and Delay, loop cycles, the grid end, the left edge's hidden
/// events, muted clips. Continues from `at` within `budget`; true when the scan is complete.
#[allow(clippy::too_many_arguments)]
fn scan_track(s: &Session, t: &Track, dest: Destination, pos: Samples, last: &mut LastTable, at: &mut ScanAt, budget: &mut usize) -> bool {
    scan_writes(s, t, dest, pos, last, |_, id| Some((id, pos)), at, budget)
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

#[cfg(feature = "testing")]
thread_local! {
    /// Tests: controller events the chase passed without reading them ([`chase_passed_events`]).
    static PASSED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Tests: clips the chase looked at to find a port's channels with history ([`chase_history_clips`]).
    static HISTORY_CLIPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Tests: how many controller events the chase has passed by their tick on this thread so far.
#[cfg(feature = "testing")]
#[must_use]
pub fn chase_passed_events() -> u64 {
    PASSED.with(std::cell::Cell::get)
}

/// Tests: how many clips the chase has looked at for controller history on this thread so far.
#[cfg(feature = "testing")]
#[must_use]
pub fn chase_history_clips() -> u64 {
    HISTORY_CLIPS.with(std::cell::Cell::get)
}

/// [`scan_track`] with a limit per write: `limit(channel, id)` gives the slot the write is kept in
/// and the session sample it must lie before, or `None` to skip it; `most` is the latest of them.
/// Starting (clearing `last`) costs [`SCAN_COST`]; each clip and each event read one unit.
#[allow(clippy::too_many_arguments)]
fn scan_writes(
    s: &Session,
    t: &Track,
    dest: Destination,
    most: Samples,
    last: &mut LastTable,
    limit: impl Fn(usize, usize) -> Option<(usize, Samples)>,
    at: &mut ScanAt,
    budget: &mut usize,
) -> bool {
    if !at.started {
        if !take(budget, SCAN_COST) {
            return false;
        }
        last.clear();
        *at = ScanAt { started: true, ..ScanAt::default() };
    }
    let offset = midi_offset(s, t);
    let most = most.saturating_sub(offset);
    let rtp = Rtp::of(s, t);
    let sr = s.sample_rate;
    while let Some(clip) = t.clips().get(at.clip) {
        if !take(budget, 1) {
            return false;
        }
        let sequence = match &clip.content {
            ClipContent::Midi { sequence } if !clip.muted && clip.start.min(grid_start(s, clip)) < most => sequence,
            _ => {
                *at = ScanAt { clip: at.clip + 1, event: 0, ..*at };
                continue;
            }
        };
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        let grid = grid_end(s, clip);
        let looping = midi_loop_frame(s, clip);
        // A write at or after the limit is never kept, so it is passed by its tick alone, without
        // reading it, at one unit for [`PASSES_PER_UNIT`] passes: the reading of a destination with
        // nothing written before the position is held up by what the clip writes later only when
        // that is tens of thousands of writes. In a looped clip too: every repeat of a write lands
        // after its first place (`LoopFrame::cycle_at`, k >= 1), so a write whose first place is at
        // or after the limit has no repeat before it either. The tick bound keeps two ticks of
        // margin over the sample bound (as playback's own window).
        let future = s.tempo.samples_to_ticks(most.min(grid), sr).saturating_sub(base).saturating_sub(rtp.delay).saturating_add(2);
        while let Some(c) = sequence.ctrls.get(at.event) {
            if c.tick >= future {
                if at.passes == 0 {
                    if !take(budget, 1) {
                        return false;
                    }
                    at.passes = PASSES_PER_UNIT;
                }
                at.passes -= 1;
                at.event += 1;
                #[cfg(feature = "testing")]
                PASSED.with(|n| n.set(n.get().saturating_add(1)));
                continue;
            }
            if !take(budget, 1) {
                return false;
            }
            at.event += 1;
            #[cfg(feature = "testing")]
            SCANNED.with(|n| n.set(n.get().saturating_add(1)));
            if left_hidden(clip, c.tick) {
                continue;
            }
            let Some(id) = id_of_kind(c.kind) else { continue };
            let channel = usize::from(dest.channel(c.channel));
            let Some((id, until)) = limit(channel, id) else { continue };
            let until = until.saturating_sub(offset).min(grid);
            // A channel's first write pays for clearing and merging it.
            if last.touched & (1 << (channel & 15)) == 0 {
                if !take(budget, CHANNEL_COST) {
                    at.event -= 1;
                    return false;
                }
                last.touched |= 1 << (channel & 15);
            }
            let Some(slot) = last.slots.get_mut(channel * IDS + id) else { continue };
            // As playback places it: the Delay moves it, and in a clip that is not looped no earlier
            // than tick 0.
            let tick = c.tick.saturating_add(rtp.delay);
            let tick = if looping.is_some() { tick } else { tick.max(0) };
            let first = s.tempo.tick_to_samples(base.saturating_add(tick), sr);
            let mut place = Some(first);
            if let Some(frame) = looping {
                // The latest cycle that sounds before `until` (ADR 0019); a controller a start trim
                // moved before the clip start only sounds in the cycles.
                let rel = first.saturating_sub(frame.origin);
                if rel >= frame.range.end {
                    continue;
                }
                if rel < 0 {
                    place = None;
                }
                if rel >= frame.range.start
                    && let Some(repeat) = frame.latest_before(s, rel, until)
                {
                    place = Some(repeat);
                }
            }
            if let Some(at) = place
                && at < until
                && at >= slot.at
            {
                *slot = Last { at, value: c.value, end: clip.end() };
            }
        }
        *at = ScanAt { clip: at.clip + 1, event: 0, ..*at };
    }
    true
}

/// Merges one track's last writes (from [`scan_track`] at `pos`) into the destination's values: the
/// later write on the timeline wins, a later track at a tie. A pedal its clip left held, the clip
/// ended at or before `pos`, counts as released at the clip's end (the clip-end release, which
/// playback sends there).
fn merge(last: &LastTable, offset: Samples, pos: Samples, track: u32, into: &mut [Write]) {
    let pos = pos.saturating_sub(offset);
    for (i, l) in last.written() {
        let Some(w) = into.get_mut(i) else { continue };
        let released = is_pedal(i % IDS) && l.end <= pos && l.value >= 64;
        let (at, value) = if released { (l.end, 0) } else { (l.at, l.value) };
        let at = at.saturating_add(offset);
        if at >= w.at {
            *w = Write { at, value, track };
        }
    }
}

/// Per destination channel of `table` with a program in force, the sample before which a bank
/// select of track `track` (its time `shift`) latched for that program, and the latest of them
/// (`Samples::MIN` with no program in force). A bank select on the program's own sample precedes it
/// on the same track (the same-time order sends it first), and on an earlier track; a later track's
/// bank select on that sample goes out after the program (playback sends each track's events in
/// session order) and only latches for the next one.
fn bank_cutoffs(table: &[Write], shift: Samples, track: u32) -> ([Samples; 16], Samples) {
    let mut cutoff = [Samples::MIN; 16];
    for (channel, c) in cutoff.iter_mut().enumerate() {
        if let Some(w) = table.get(channel * IDS + PROGRAM).filter(|w| w.is_set()) {
            let after = track > w.track;
            *c = w.at.saturating_add(shift).saturating_add(if after { 0 } else { 1 });
        }
    }
    (cutoff, cutoff.iter().copied().max().unwrap_or(Samples::MIN))
}

/// The bank select writes of `t` before `cutoff` per channel, kept as `BANK0_AT_PROGRAM` and
/// `BANK32_AT_PROGRAM` (merged into the port's values after: the bank that selected each program
/// in force). Continues from `at` within `budget`; true when complete.
#[allow(clippy::too_many_arguments)]
fn scan_banks(
    s: &Session,
    t: &Track,
    dest: Destination,
    cutoff: [Samples; 16],
    most: Samples,
    last: &mut LastTable,
    at: &mut ScanAt,
    budget: &mut usize,
) -> bool {
    scan_writes(
        s,
        t,
        dest,
        most,
        last,
        |channel, id| {
            let c = cutoff.get(channel).copied().filter(|&c| c != Samples::MIN)?;
            match id {
                0 => Some((BANK0_AT_PROGRAM, c)),
                32 => Some((BANK32_AT_PROGRAM, c)),
                _ => None,
            }
        },
        at,
        budget,
    )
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
/// by playback since the jump (`sent`), within `budget`. The group is `group`
/// ([`PortChase::group`]); it goes whole or not at all, never split across blocks.
#[allow(clippy::too_many_arguments)]
fn step(
    table: &[Write],
    sent: &Sent,
    group: Option<(BankProgram, u32)>,
    channel: u8,
    cursor: &mut usize,
    budget: &mut usize,
    emit: &mut impl FnMut(u32, Restore),
) -> Step {
    let Some(&id) = ORDER.get(*cursor) else { return Step::Done };
    if *cursor == GROUP {
        let Some((group, track)) = group else {
            *cursor += 3;
            return Step::Moved;
        };
        let need = group.sends(None).iter().flatten().count();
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
        emit(w.track, Restore::Message(ExternalMidi { offset: 0, bytes, len, restarted: false }));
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

/// Marks in `landing` (one `Sent` per destination channel) the kinds a track writes on the landing
/// block's first sample `pos` (render position), from `last` (its scan up to and including `pos`;
/// `offset` its MIDI offset less its time shift), bank select and program excepted: playback sends
/// them there, so the jump's chase leaves them to it. A program written there sets its channel's
/// bit in `programs` instead: the chase then still sends the bank in force before the position,
/// and leaves only the program to the block.
fn mark_landing(pos: Samples, offset: Samples, landing: &mut [Sent], programs: &mut u16, last: &LastTable) {
    for (k, l) in last.written() {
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

/// The destination channels `t` can write, one bit each: its one channel when the output sets one,
/// every channel when events keep the channel they were recorded on.
fn channels_of(t: &Track) -> u16 {
    match &t.midi_output {
        MidiOutput::External { channel: MidiOutChannel::Channel(c), .. } => 1 << (c & 15),
        _ => u16::MAX,
    }
}

/// The destination channels `t`'s clips hold controller events for (bank, program, pedals, bend,
/// pressure, controllers: anything the chase could restore), one bit each: its one channel when the
/// output sets one, every channel when events keep the channel they were recorded on. One look at
/// each clip, no event read, each taken from `looks`: with `looks` spent before a clip holding
/// controller events is found, the channels the track can write (a clip not looked at may hold
/// some).
fn history(t: &Track, looks: &mut usize) -> u16 {
    let channels = channels_of(t);
    for c in t.clips() {
        if !take(looks, 1) {
            return channels;
        }
        #[cfg(feature = "testing")]
        HISTORY_CLIPS.with(|n| n.set(n.get().saturating_add(1)));
        if matches!(&c.content, ClipContent::Midi { sequence } if !sequence.ctrls.is_empty()) {
            return channels;
        }
    }
    0
}

/// Whether `t` plays its own clips to the port `key` ([`reaches`]); with `reference`, the output of
/// a track known to play there, by comparing the ports' fields instead of hashing them.
fn plays_to(t: &Track, key: u64, reference: Option<&MidiOutput>) -> bool {
    let Some(MidiOutput::External { port: r, .. }) = reference else { return reaches(t) == Some(key) };
    let MidiOutput::External { port, .. } = &t.midi_output else { return false };
    t.kind.is_midi() && !t.inactive && port.ordinal == r.ordinal && port.name == r.name && port.backend == r.backend && port.id == r.id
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
    /// A silenced track became heard while playing ([`ExternalChase::start_heard`]): at that
    /// instant, only on the channels the track wrote, and quiet as a wrap's.
    Heard,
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
    /// The landing block's writes are marked (in `sent` and `landing_program`).
    marked: bool,
    /// The index of a track that played to the port at the jump (`u32::MAX`: none known): the
    /// reading compares each track's port with its port, not by the key's hash.
    reference: u32,
    /// The port's first turn has come (its values were read): `left` is exact from then on.
    turned: bool,
    /// Per destination channel, a bit: a track reaching the port at the jump has controller events
    /// there in some clip ([`history`]). Until the first turn, `left` is these channels only: a
    /// channel with nothing written anywhere has nothing to restore and is never held up by a
    /// reading.
    history: u16,
    /// Per destination channel, a program playback met while the channel's bank was still owed
    /// ([`NO_PROGRAM`]: none), and the index of the track that played it: the chase sends it with
    /// the bank in force ([`ExternalChase::hold_program`]).
    held: [u8; 16],
    held_track: [u32; 16],
    /// The destination channels chased whoever wrote them: every one at a jump. A chase made for
    /// tracks that became heard has none of its own, only those of a chase it took over.
    scope: u16,
    /// The destination channels the tracks that became heard wrote before the position, found by the
    /// reading: chased besides `scope`.
    wrote: u16,
}

/// No program held ([`PortChase::held`]).
const NO_PROGRAM: u8 = u8::MAX;

impl PortChase {
    fn new(key: u64, jump: Jump, at: Samples, history: u16) -> Self {
        Self {
            key,
            jump,
            at,
            landing_program: 0,
            cursor: [0; 16],
            sent: [[0; 3]; 16],
            left: history,
            marked: false,
            reference: u32::MAX,
            turned: false,
            history,
            held: [NO_PROGRAM; 16],
            held_track: [0; 16],
            scope: u16::MAX,
            wrote: 0,
        }
    }

    /// The bank and program group still to go on `channel` from these `values` (as [`step`] sends
    /// it) and the track it travels with: a held program goes with the bank in force at the
    /// position; otherwise the group in force, unless it sends nothing or playback sent a bank
    /// select or program since the jump.
    fn group(&self, values: &[Write], channel: usize) -> Option<(BankProgram, u32)> {
        let landing = self.landing_program & (1 << (channel & 15)) != 0;
        let (group, track) = bank_and_program_group(values, landing);
        if let Some(&program) = self.held.get(channel).filter(|&&p| p != NO_PROGRAM) {
            let held = BankProgram { selecting: group.latch, program: Some(program), latch: group.latch };
            return Some((held, self.held_track.get(channel).copied().unwrap_or(track)));
        }
        let cancelled = self.sent.get(channel).is_none_or(|sent| [0, 32, PROGRAM].iter().any(|&id| has(sent, id)));
        (group.sends(None).iter().any(Option::is_some) && !cancelled).then_some((group, track))
    }

    /// The block at the jump position, before anything of this chase went out.
    fn landing(&self, pos: Samples) -> bool {
        self.at == pos && self.cursor.iter().all(|&c| c == 0)
    }

    fn done(&self) -> bool {
        self.cursor.iter().all(|&c| usize::from(c) >= KINDS)
    }
}

/// Which scans of a port's values a [`Fill`] is in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pass {
    /// Each reaching track in turn: its landing writes (at the landing block), what it wrote since
    /// the jump (holding cursors), then its values at the jump position.
    Values(Part),
    /// Each reaching track in turn: the bank selects that selected the programs in force.
    Banks,
    /// The port's values are complete in the chase's table.
    Done,
}

/// The scan of one track a [`Pass::Values`] is in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Part {
    Landing,
    Holding,
    Main,
}

/// The finding of one port's values in force, continued across blocks within the per-block budget
/// ([`CHASE_SCAN_PER_BLOCK`]): the port, whether it marks the landing block's writes and whether
/// it finds the values (or only marks), the scan it is in, the track (and whether it was found to
/// reach the port) and where in that track's clips; once complete, the block it completed in (its
/// values are taken anew at any later block).
#[derive(Clone, Copy, Debug)]
struct Fill {
    key: u64,
    landing: bool,
    values: bool,
    pass: Pass,
    track: usize,
    reaching: bool,
    scan: ScanAt,
    done_at: Samples,
}

impl Fill {
    /// The next track, from its first scan.
    fn next_track(self) -> Self {
        let pass = if matches!(self.pass, Pass::Values(_)) { Pass::Values(Part::Landing) } else { self.pass };
        Self { pass, track: self.track + 1, reaching: false, scan: ScanAt::default(), ..self }
    }
}

/// What a track visited by a port's reading costs against [`CHASE_SCAN_PER_BLOCK`] (finding the
/// port it plays to and whether the mix silences it).
pub const TRACK_COST: usize = 2;

/// The controller chase of the external output (ADR 0071 C2): per port and destination channel, at
/// most [`CHASE_PER_BLOCK`] messages a block and [`CHASE_SCAN_PER_BLOCK`] of reading, continued at
/// the following blocks' starts. Fixed state, allocated once by [`ExternalChase::new`]; nothing
/// allocates on the audio thread. It keeps no memory of what was sent: whether a wrap's value
/// changes anything is the output thread's decision, at send time.
pub struct ExternalChase {
    ports: Vec<PortChase>,
    /// One track's last writes per destination channel of a port (16 x `IDS`).
    last: LastTable,
    /// The port's values in force per destination channel (16 x `IDS`).
    table: Box<[Write]>,
    /// The tracks that became heard and whose port's chase is not finished, as (port, track).
    heard: Vec<(u64, u64)>,
    /// What is left of this block's messages and reading ([`Self::next_block`]).
    left: (usize, usize),
    /// The finding of the values in `table`: one port at a time.
    fill: Option<Fill>,
    /// Ports a jump found beyond [`CHASE_PORTS`] and did not chase, since this chase was made.
    not_chased: u64,
    /// The ports still waiting for room, and the session tracks the output serves ([`Self::serve`]).
    refused: Vec<u64>,
    served: usize,
    /// What the jump at a position spent finding its ports' history ([`HISTORY_LOOKS`]), taken from
    /// the reading budget of the block at that position.
    spent: (Samples, usize),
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
            last: LastTable::new(),
            table: vec![Write::NONE; 16 * IDS].into_boxed_slice(),
            heard: Vec::with_capacity(heard::CHASE_TRACKS),
            left: (CHASE_PER_BLOCK, CHASE_SCAN_PER_BLOCK),
            fill: None,
            not_chased: 0,
            refused: Vec::with_capacity(heard::CHASE_TRACKS),
            served: usize::MAX,
            spent: (Samples::MIN, 0),
        }
    }

    /// A start of playback, a locate or a loop wrap (`jump`) at `at`: every port a track of `s`
    /// plays to is chased from `at`; a chase still pending from an earlier jump is replaced. Finding
    /// the ports' channels with history looks at no more than [`HISTORY_LOOKS`] clips, taken from
    /// the reading budget of the block at `at`.
    pub fn start(&mut self, s: &Session, jump: Jump, at: Samples) {
        self.ports.clear();
        self.heard.clear();
        self.refused.clear();
        self.fill = None;
        self.spent = (at, 0);
        let mut looks = self.looks(at);
        for (index, t) in (0u32..).zip(&s.tracks).take(self.served) {
            if let Some(key) = reaches(t) {
                let history = history(t, &mut looks);
                if history != 0 {
                    self.add(key, jump, at, index, history);
                }
            }
        }
        self.spend(at, looks);
    }

    /// The clip events of `t` alone jumped to `at` (a recording latch cleared its time offset, ADR
    /// 0066 sections 5 and 7): the port it plays to is chased from `at` again, as at a locate.
    pub fn start_track(&mut self, t: &Track, at: Samples) {
        if let Some(key) = reaches(t) {
            // The port's other tracks are read again too: every channel may have something.
            self.add(key, Jump::Locate, at, u32::MAX, u16::MAX);
        }
    }

    /// The clip looks left at `at` of [`HISTORY_LOOKS`].
    fn looks(&self, at: Samples) -> usize {
        let spent = if self.spent.0 == at { self.spent.1 } else { 0 };
        HISTORY_LOOKS.saturating_sub(spent)
    }

    /// Records the looks spent at `at`, `left` of them left.
    fn spend(&mut self, at: Samples, left: usize) {
        self.spent = (at, HISTORY_LOOKS.saturating_sub(left));
    }

    /// Chases the port `key` from `at`; `history` the channels a track reaching it has controller
    /// events on, joined with those of the port's chase already made by this jump.
    fn add(&mut self, key: u64, jump: Jump, at: Samples, reference: u32, history: u16) {
        if self.fill.is_some_and(|f| f.key == key) {
            self.fill = None;
        }
        if let Some(p) = self.ports.iter_mut().find(|p| p.key == key) {
            let history = history | p.history;
            let new = PortChase { reference, ..PortChase::new(key, jump, at, history) };
            *p = PortChase { reference: if reference == u32::MAX { p.reference } else { reference }, ..new };
        } else if self.ports.len() < CHASE_PORTS {
            self.ports.push(PortChase { reference, ..PortChase::new(key, jump, at, history) });
        } else {
            self.refuse(key);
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
        self.fill = None;
        for p in &mut self.ports {
            *p = PortChase { reference: p.reference, scope: p.scope, ..PortChase::new(p.key, p.jump, at, p.history) };
        }
    }

    /// Stop: a pending chase is retired.
    pub fn retire(&mut self) {
        self.ports.clear();
        self.heard.clear();
        self.refused.clear();
        self.fill = None;
        self.spent = (Samples::MIN, 0);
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
    /// that channel from now on (a bank select or a program cancels the whole group). A program
    /// playback sent also drops a program held there ([`Self::hold_program`]): the device has the
    /// newer one, and the held one must never follow it.
    pub fn played(&mut self, key: u64, message: &[u8]) {
        let Some((id, channel)) = id_of_message(message) else { return };
        for p in self.ports.iter_mut().filter(|p| p.key == key) {
            mark(&mut p.sent, channel, id);
            if id == PROGRAM
                && let Some(held) = p.held.get_mut(channel)
            {
                *held = NO_PROGRAM;
            }
        }
    }

    /// Playback meets `program` of the track at index `track` on the port `key` and zero-based
    /// `channel` while that port's chase still owes the channel's bank (its group not yet gone, and
    /// no bank select from playback there since the jump): the chase keeps the program and sends it
    /// with the bank in force at the position, when the port's values are read (ADR 0071 C2: a
    /// program never lands on another bank); the caller does not push it. A later one replaces it.
    /// False: the caller sends it as usual.
    pub fn hold_program(&mut self, key: u64, channel: u8, program: u8, track: u32) -> bool {
        let c = usize::from(channel & 15);
        let Some(p) = self.ports.iter_mut().find(|p| p.key == key && p.left & (1 << c) != 0) else { return false };
        let owed = p.cursor.get(c).is_some_and(|&k| usize::from(k) <= GROUP) && p.sent.get(c).is_some_and(|s| !has(s, 0) && !has(s, 32));
        if owed && let (Some(h), Some(t)) = (p.held.get_mut(c), p.held_track.get_mut(c)) {
            *h = program & 0x7F;
            *t = track;
        }
        owed
    }

    /// Whether the port `key`'s values are still being read (its first turn has not come): a note
    /// [`Self::continuing`] there waits on transit's reading of the session, not on the restoration.
    #[must_use]
    pub fn reading(&self, key: u64) -> bool {
        self.ports.iter().any(|p| p.key == key && !p.turned)
    }

    /// The chase of the block `pos..pos + frames` (render positions), at its start, before its own
    /// events: for each pending port in turn, the values in force at its jump position on each
    /// destination channel, kind by kind across the channels in the fixed order, at most
    /// [`CHASE_PER_BLOCK`] messages in all. `emit` gets the track it travels with (its timing and
    /// destination), what made the port's chase and what to push, and answers whether the output
    /// took it.
    ///
    /// The values are taken anew at each block a port's turn starts in, from the session in force,
    /// so a track silenced since the jump sends nothing. Reading them costs at most
    /// [`CHASE_SCAN_PER_BLOCK`] a block: a port whose reading does not fit continues at the next
    /// block from where it stopped (one port at a time, in turn), its channels
    /// [`Self::continuing`] until its messages went. On a track holding ownership cursors across a
    /// tempo re-anchor (ADR 0066 section 3), a kind it wrote between the jump position and the
    /// block's end is left to playback (owed or on time), so the chase never sends a value an owed
    /// controller is about to replace.
    pub fn block(
        &mut self,
        s: &Session,
        own: &mut ExternalOwnership<'_>,
        pos: Samples,
        frames: usize,
        emit: impl FnMut(&Track, Jump, Restore) -> bool,
    ) {
        self.next_block();
        self.part(s, own, pos, frames, emit);
    }

    /// [`Self::block`] for the part `pos..pos + frames` of a block the caller plays in parts: every
    /// part of the block draws on the one allowance [`Self::next_block`] gave it.
    pub fn part(
        &mut self,
        s: &Session,
        own: &mut ExternalOwnership<'_>,
        pos: Samples,
        frames: usize,
        emit: impl FnMut(&Track, Jump, Restore) -> bool,
    ) {
        let (mut budget, mut reading) = self.left;
        // A jump at this position looked for its ports' history from the same budget.
        let spent = if self.spent.0 == pos { self.spent.1 } else { 0 };
        self.spent = (Samples::MIN, 0);
        reading = reading.saturating_sub(spent);
        self.send(s, own, pos, frames, &mut budget, &mut reading, emit);
        self.left = (budget, reading);
    }

    #[allow(clippy::too_many_arguments)]
    fn send(
        &mut self,
        s: &Session,
        own: &mut ExternalOwnership<'_>,
        pos: Samples,
        frames: usize,
        budget: &mut usize,
        reading: &mut usize,
        mut emit: impl FnMut(&Track, Jump, Restore) -> bool,
    ) {
        let solo = any_solo(s);
        let end = pos.saturating_add(frames as Samples);
        // Every pending port at its landing block is marked before any allowance is spent, and a
        // channel whose landing block writes a program gets the bank in force before the position
        // now, outside the allowance (at most two messages a channel): a port behind a large chase
        // must not leave playback's program there to land on another bank. A port whose reading
        // does not fit the landing block misses this; playback's own program then cancels its
        // group.
        for i in 0..self.ports.len() {
            let Some(mut port) = self.ports.get(i).copied() else { continue };
            if !port.landing(pos) || port.marked {
                continue;
            }
            // The landing block's writes first; the values only where a program lands there.
            let mut filled = self.fill(s, own, &mut port, pos, end, solo, false, reading);
            if filled && port.landing_program != 0 {
                filled = self.fill(s, own, &mut port, pos, end, solo, true, reading);
            }
            if let Some(p) = self.ports.get_mut(i) {
                *p = port;
            }
            if !filled {
                return;
            }
            for channel in 0u8..16 {
                let c = usize::from(channel);
                if port.landing_program & port.chased() & (1 << c) == 0
                    || [0, 32, PROGRAM].iter().any(|&id| port.sent.get(c).is_some_and(|sent| has(sent, id)))
                {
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
            if !self.fill(s, own, &mut port, pos, end, solo, true, reading) {
                if let Some(p) = self.ports.get_mut(i) {
                    *p = port;
                }
                break;
            }
            port.pass_unchased();
            let jump = port.jump;
            let blocked = send_port(&self.table, &mut port, budget, &mut |track, restore| {
                if let Some(t) = s.tracks.get(track as usize) {
                    emit(t, jump, restore);
                }
            });
            port.left = left_channels(&self.table, &port);
            port.turned = true;
            if port.done() {
                self.heard.retain(|h| h.0 != port.key);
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
    /// With `values` false, only the landing marks. Within `budget`, continuing the port's reading
    /// from an earlier block; values completed in this block (`pos`) are used again. True when
    /// complete.
    #[allow(clippy::too_many_arguments)]
    fn fill(
        &mut self,
        s: &Session,
        own: &mut ExternalOwnership<'_>,
        port: &mut PortChase,
        pos: Samples,
        end: Samples,
        solo: bool,
        values: bool,
        budget: &mut usize,
    ) -> bool {
        let landing = port.landing(pos) && !port.marked;
        let mut f = match self.fill {
            Some(f) if f.key == port.key && f.pass == Pass::Done && f.done_at == pos && (f.values || !values) && !landing => return true,
            Some(f) if f.key == port.key && f.pass != Pass::Done && f.values == values => f,
            _ => {
                if !take(budget, SCAN_COST) {
                    return false;
                }
                self.table.fill(Write::NONE);
                let first = Pass::Values(Part::Landing);
                Fill { key: port.key, landing, values, pass: first, track: 0, reaching: false, scan: ScanAt::default(), done_at: pos }
            }
        };
        let done = self.read(s, own, port, &mut f, end, solo, budget);
        if done {
            port.marked |= f.landing;
            f.pass = Pass::Done;
            f.done_at = pos;
        }
        self.fill = Some(f);
        done
    }

    /// [`Self::fill`]'s scans from where `f` stands, within `budget`; true when complete.
    #[allow(clippy::too_many_arguments)]
    fn read(
        &mut self,
        s: &Session,
        own: &mut ExternalOwnership<'_>,
        port: &mut PortChase,
        f: &mut Fill,
        end: Samples,
        solo: bool,
        budget: &mut usize,
    ) -> bool {
        // The reference track's port, if it still plays to the port (one hash a block).
        let reference =
            usize::try_from(port.reference).ok().and_then(|r| s.tracks.get(r)).filter(|r| reaches(r) == Some(port.key)).map(|r| &r.midi_output);
        while let Pass::Values(part) = f.pass {
            let Some(t) = s.tracks.get(f.track).filter(|_| f.track < self.served) else {
                // No program in force: no bank selected one.
                if !f.values || bank_cutoffs(&self.table, 0, 0).1 == Samples::MIN {
                    return true;
                }
                *f = Fill { pass: Pass::Banks, track: 0, reaching: false, scan: ScanAt::default(), ..*f };
                break;
            };
            let index = u32::try_from(f.track).unwrap_or(u32::MAX);
            if !f.reaching {
                if !take(budget, TRACK_COST) {
                    return false;
                }
                if !plays_to(t, port.key, reference) || !port.reads(t) || external_silent(s, t, solo) {
                    *f = f.next_track();
                    continue;
                }
                f.reaching = true;
            }
            let dest = Destination::of(t);
            // A samples-timebase track's events are read where its sound is (ADR 0066 section 2):
            // at the render position plus its time offset, as playback reads them.
            let (shift, holding) = own.of(t.id).map_or((0, false), |o| (o.material(0), o.holding()));
            let offset = midi_offset(s, t).saturating_sub(shift);
            let next = match part {
                // What the landing block writes on its first sample goes from playback there.
                Part::Landing if f.landing => {
                    let at = port.at.saturating_add(shift).saturating_add(1);
                    if !scan_track(s, t, dest, at, &mut self.last, &mut f.scan, budget) {
                        return false;
                    }
                    mark_landing(port.at, offset, &mut port.sent, &mut port.landing_program, &self.last);
                    if !f.values {
                        *f = f.next_track();
                        continue;
                    }
                    Pass::Values(Part::Holding)
                }
                Part::Landing if !f.values => {
                    *f = f.next_track();
                    continue;
                }
                Part::Landing => Pass::Values(Part::Holding),
                Part::Holding if holding => {
                    if !scan_track(s, t, dest, end.saturating_add(shift), &mut self.last, &mut f.scan, budget) {
                        return false;
                    }
                    for (k, l) in self.last.written() {
                        if l.at.saturating_add(offset) >= port.at {
                            mark(&mut port.sent, k / IDS, k % IDS);
                        }
                    }
                    Pass::Values(Part::Main)
                }
                Part::Holding => Pass::Values(Part::Main),
                Part::Main => {
                    if !scan_track(s, t, dest, port.at.saturating_add(shift), &mut self.last, &mut f.scan, budget) {
                        return false;
                    }
                    if self.heard.contains(&(port.key, t.id.0)) {
                        port.wrote |= self.last.touched;
                    }
                    merge(&self.last, offset, port.at, index, &mut self.table);
                    *f = f.next_track();
                    continue;
                }
            };
            *f = Fill { pass: next, scan: ScanAt::default(), ..*f };
        }
        // The banks that selected the programs in force, once every track's program is known.
        while f.pass == Pass::Banks {
            let Some(t) = s.tracks.get(f.track).filter(|_| f.track < self.served) else { return true };
            let index = u32::try_from(f.track).unwrap_or(u32::MAX);
            if !f.reaching {
                if !take(budget, TRACK_COST) {
                    return false;
                }
                if !plays_to(t, port.key, reference) || !port.reads(t) || external_silent(s, t, solo) {
                    *f = f.next_track();
                    continue;
                }
                f.reaching = true;
            }
            let shift = own.of(t.id).map_or(0, |o| o.material(0));
            let offset = midi_offset(s, t).saturating_sub(shift);
            let (cutoff, most) = bank_cutoffs(&self.table, shift, index);
            if most == Samples::MIN {
                return true;
            }
            if !scan_banks(s, t, Destination::of(t), cutoff, most, &mut self.last, &mut f.scan, budget) {
                return false;
            }
            merge(&self.last, offset, port.at, index, &mut self.table);
            *f = f.next_track();
        }
        f.pass == Pass::Done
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
                at += 3;
                port.group(values, channel).is_some()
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
            let Some(mut at) = port.cursor.get(c).map(|&k| usize::from(k)).filter(|&k| k == phase) else { continue };
            let values = table.get(c * IDS..(c + 1) * IDS).unwrap_or(&[]);
            let group = (at == GROUP).then(|| port.group(values, c)).flatten();
            let Some(sent) = port.sent.get(c) else { continue };
            let step = step(values, sent, group, channel, &mut at, budget, emit);
            if let Some(cursor) = port.cursor.get_mut(c) {
                *cursor = u8::try_from(at).unwrap_or(u8::MAX);
            }
            if step == Step::Blocked {
                return true;
            }
        }
    }
}

#[path = "chase_heard.rs"]
mod heard;
pub use heard::CHASE_TRACKS;

#[path = "chase_sent.rs"]
mod sent;
pub use sent::{ControllerKind, SentState};

#[cfg(test)]
#[path = "chase_tests.rs"]
mod tests;
