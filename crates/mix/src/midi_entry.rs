//! The entries of time-locked MIDI clips across a tempo re-anchor (ADR 0066 sections 2, 3 and 7).
//!
//! `retime` leaves a time-locked clip at its sample, so a re-anchor moves the clip's start tick and
//! the ordinary placement (each event at the whole tick `tick(clip.start) + its tick`) would jump in
//! the clip's own content. A time-locked MIDI clip sounding at the boundary R (R inside its grid
//! range under the old plan, after the track's MIDI Track Offset o) is continued instead, as
//! unfollowing material: from where it was in its own content, at the new tempo. Its read point at R
//! is the content tick q = tick(R - o) - tick(clip.start) under the old plan, fractional, and the
//! entry places content tick k at the plan in force's fractional tick `base + k`, with
//! `base = tick'(R' - o) - q`: q lands on R', and the clip advances at the new tempo from there.
//! The base is never rounded to a whole tick: the shared walk's placement (`played_note`,
//! `LoopFrame`, the controller loop, `grid_end`, `pedal_state_before`) counts whole ticks from
//! `clip.start`, so this module is that placement's fractional-base view, kept apart from it. A
//! later re-anchor keeps the read point (q is read back under the plan that placed it) and sets a
//! new base under the newer map.
//!
//! What the entry plays is the clip as the plan that created it held it: its grid end, clip end and
//! loop, in content ticks. It sends the clip's events with the shared walk's seeds and clip-order
//! keys (tick from the clip's start, then the seed), so the ownership cursor of section 3 owns them
//! as it owns any clip's: each sent once, owed ones in order at a block's first frame. The entry ends
//! at the clip's end (its grid end cuts its notes, its clip end releases the pedals it holds) or at
//! the first sample where the plan in force places another clip of the playlist (the shared
//! next-clip rule of the audio entries, [`crate::continuation::next_clip`]), where its sounding notes
//! are cut and its held pedals released; or when its clip is edited or removed (the cursor's
//! retirement); every clearing change clears it with the rest of the ownership.
//!
//! Storage: at most two entries per consumer of a track's clip events, scalars in its
//! [`crate::midi_own::MidiOwnership`]. Real-time: no allocation, no lock; per block, the work is the
//! clip's events, as the shared walk's.

use super::*;
use crate::midi::{
    ClipEvent, Destination, Rtp, Seed, ctrl_message, grid_end, grid_start, left_edge_hides, left_hidden, midi_loop_frame, pedal_slot_cc,
    pedal_slot_of,
};
use crate::midi_own::ClipKey;
use transit_model::ClipId;
use transit_time::to_samples;

/// Repeat cycles visited per point and block at most (as [`crate::midi::LoopFrame::cycles_touching`]).
const CYCLE_CAP: i64 = 4096;

/// One continued time-locked MIDI clip (see the module docs). Positions are in clip time (before the
/// track's MIDI Track Offset), ticks in the clip's own content (from its grid origin).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MidiEntry {
    pub(crate) id: ClipId,
    /// Its clip's slot in the consumer's ownership (the plan in force's playlist order).
    pub(crate) slot: usize,
    /// The plan in force's fractional tick at which content tick 0 lies.
    base: f64,
    /// The creating plan's grid end, in content ticks: an event at or after it does not sound.
    grid_end: i64,
    /// Where its notes are cut: the grid end, or the clip end when that is earlier.
    last: f64,
    /// The creating plan's clip end, in content ticks (where the pedals it holds are released).
    end: f64,
    /// The creating plan's loop range (ADR 0019), in content ticks; `None`: not looped.
    looping: Option<(i64, i64)>,
    /// The left edge hides what lies before content tick 0 (ADR 0052 decision 17).
    hides: bool,
    /// The first clip-time sample at which the plan in force places another clip of the playlist.
    pub(crate) until: Samples,
    /// The clips of its playlist the creating plan sounded at the boundary with it: layers, which
    /// play on with it and never end it ([`crate::continuation::next_clip`]).
    pub(crate) layers: crate::continuation::Layers,
}

/// Saturating float to tick.
fn tick(x: f64) -> i64 {
    if x.is_nan() { 0 } else { x as i64 }
}

impl MidiEntry {
    /// The entry of `oc` (the clip under the old plan `old`, its track's MIDI Track Offset `o_old`)
    /// when it sounds at `was` under `old`, the adopted plan `new` playing on from `at` (its offset
    /// `o_new`): q is its content tick at `was`, which lands on `at`. `None` when it does not sound
    /// there, is not a MIDI clip, or loops off the tick grid (a cycle under the minimum on the grid,
    /// whose repeats are whole samples, not ticks: not continued).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn make(
        old: &Session,
        oc: &Clip,
        o_old: Samples,
        was: Samples,
        new: &Session,
        o_new: Samples,
        at: Samples,
        slot: usize,
    ) -> Option<Self> {
        if oc.muted || !matches!(oc.content, ClipContent::Midi { .. }) {
            return None;
        }
        let c = was.saturating_sub(o_old);
        if c < grid_start(old, oc) || c >= grid_end(old, oc) {
            return None;
        }
        let sr = old.sample_rate;
        let origin = old.tempo.samples_to_ticks(oc.start, sr);
        let looping = match midi_loop_frame(old, oc) {
            None => None,
            Some(frame) => {
                let (o, start, end) = frame.grid_ticks()?;
                Some((start.saturating_sub(o), end.saturating_sub(o)))
            }
        };
        let q = old.tempo.samples_f_to_ticks_f(c as f64, sr) - origin as f64;
        let end = old.tempo.samples_f_to_ticks_f(oc.end() as f64, sr) - origin as f64;
        let grid_end = old.tempo.samples_to_ticks(oc.end(), sr).saturating_sub(origin);
        let base = new.tempo.samples_f_to_ticks_f(at.saturating_sub(o_new) as f64, new.sample_rate) - q;
        (base.is_finite() && end.is_finite()).then_some(Self {
            id: oc.id,
            slot,
            base,
            grid_end,
            last: end.min(grid_end as f64),
            end,
            looping,
            hides: left_edge_hides(oc),
            until: Samples::MAX,
            layers: [None; crate::continuation::LAYERS],
        })
    }

    /// A later re-anchor (the plan `old` in force played to `was`, `new` plays on from `at`, the
    /// track's offset `o`): the read point is kept in its own coordinate, the base set under `new`.
    pub(crate) fn rebase(&mut self, old: &Session, new: &Session, o: Samples, was: Samples, at: Samples) {
        let q = old.tempo.samples_f_to_ticks_f(was.saturating_sub(o) as f64, old.sample_rate) - self.base;
        let base = new.tempo.samples_f_to_ticks_f(at.saturating_sub(o) as f64, new.sample_rate) - q;
        if base.is_finite() {
            self.base = base;
        }
    }

    /// The same entry at its clip's slot in an adopted plan.
    pub(crate) fn at_slot(&self, slot: usize) -> Self {
        Self { slot, ..*self }
    }

    /// The clip-time sample at which the plan in force `s` places content tick `t`.
    pub(crate) fn at(&self, s: &Session, t: f64) -> Samples {
        to_samples(s.tempo.ticks_f_to_samples_f(self.base + t, s.sample_rate))
    }

    /// The content tick at clip-time sample `x` under `s`, fractional.
    fn tick_of(&self, s: &Session, x: Samples) -> f64 {
        s.tempo.samples_f_to_ticks_f(x as f64, s.sample_rate) - self.base
    }

    /// Where its notes are cut and nothing more starts: its grid end, or the next clip.
    fn cut(&self, s: &Session) -> Samples {
        self.at(s, self.last).min(self.until)
    }

    /// Where the entry ends and the pedals it holds are released: its clip end, or the next clip.
    pub(crate) fn stop(&self, s: &Session) -> Samples {
        self.at(s, self.end).min(self.until)
    }

    /// The clip-order tick of what happens at the entry's cut (an off cut there, a pedal released at
    /// its end): the shared walk keys a clip's grid-end off and clip-end release at its grid end.
    fn cut_tick(&self, s: &Session) -> i64 {
        let t = if self.until == Samples::MAX { self.last } else { self.last.min(self.tick_of(s, self.until)) };
        tick(t.ceil()).min(self.grid_end)
    }

    /// The last whole content tick that `s` places before clip-time sample `c`.
    pub(crate) fn last_tick_before(&self, s: &Session, c: Samples) -> i64 {
        let mut k = tick(self.tick_of(s, c).floor());
        for _ in 0..4 {
            if self.at(s, k as f64) >= c {
                k = k.saturating_sub(1);
            } else if self.at(s, k.saturating_add(1) as f64) < c {
                k = k.saturating_add(1);
            } else {
                break;
            }
        }
        k
    }

    /// The earliest content tick an event of the clip can sit on.
    pub(crate) fn first_tick(&self) -> i64 {
        self.looping.map_or(0, |(ls, _)| ls.min(0))
    }
}

/// A note's spans in content ticks (the shared `note_spans` in ticks): `(on, off)` for the first pass
/// and the repeat cycles that touch ticks `lo..=hi`, the off cut at the loop seam and at `last`.
fn spans(e: &MidiEntry, p: i64, off: f64, lo: f64, hi: f64, mut f: impl FnMut(i64, f64)) {
    let last = e.last;
    let mut emit = |on: i64, off: f64| {
        if (on as f64) < last {
            f(on, off.min(last));
        }
    };
    let off = off.min(last);
    let Some((ls, le)) = e.looping else {
        emit(p, off);
        return;
    };
    if p >= le {
        return;
    }
    if p >= 0 {
        emit(p, off.min(le as f64));
    }
    if p >= ls {
        let cycle = le.saturating_sub(ls).max(1);
        let rel_off = off.min(le as f64).max(p as f64);
        for k in cycles(lo - rel_off, hi - p as f64, cycle) {
            let shift = k.saturating_mul(cycle);
            emit(p.saturating_add(shift), rel_off + shift as f64);
        }
    }
}

/// The repeat cycles `k >= 1` whose shift by `k` cycles lies in `from..=to` (ticks).
fn cycles(from: f64, to: f64, cycle: i64) -> std::ops::RangeInclusive<i64> {
    let c = cycle as f64;
    let k_min = tick((from / c).ceil()).max(1);
    let k_max = tick((to / c).floor());
    k_min..=k_max.min(k_min.saturating_add(CYCLE_CAP))
}

/// One note's events as the entry places them, for the spans touching ticks `lo..=hi`: `f` gets its
/// on (sample, tick), its off (sample, clip-order tick), and the two events.
#[allow(clippy::too_many_arguments)]
fn note_events(
    s: &Session,
    e: &MidiEntry,
    rtp: Rtp,
    n0: &transit_midi::Note,
    (lo, hi): (f64, f64),
    (cut, cut_tick): (Samples, i64),
    mut f: impl FnMut(Samples, i64, Samples, i64, ClipEvent, ClipEvent),
) {
    // The shared `played_note`'s real-time properties, in ticks.
    if e.hides && n0.start < 0 {
        return;
    }
    let mut p = n0.start.saturating_add(rtp.delay);
    if e.hides {
        p = p.max(0);
    }
    let length = ((n0.length as f64 * rtp.duration) as i64).max(1);
    if p as f64 >= e.last {
        return;
    }
    let pitch = (i64::from(n0.pitch) + rtp.transpose).clamp(0, 127) as u8;
    let velocity = (i64::from(n0.velocity) + rtp.velocity).clamp(1, 127) as u8;
    let on_event = ClipEvent::On(pitch, velocity, n0.release_velocity, n0.channel);
    let off_event = ClipEvent::Off(pitch, n0.release_velocity, n0.channel);
    spans(e, p, p.saturating_add(length) as f64, lo, hi, |on_t, off_t| {
        let on = e.at(s, on_t as f64);
        if on >= cut {
            return;
        }
        let placed = e.at(s, off_t);
        let off = placed.min(cut);
        // An off on a tick keeps it; one cut at the grid end or the next clip takes the cut's tick.
        let off_tick = if off < placed || off_t.fract() != 0.0 { cut_tick } else { tick(off_t) };
        f(on, on_t, off, off_tick, on_event, off_event);
    });
}

/// The clip's events in clip time `pos..end` as the entry places them (the note edges, the release
/// of each pedal the clip holds at the entry's end, tested on `dest`, and the controllers), with the
/// shared walk's seeds (their same-time ranks, ADR 0071 C1) and, within one rank, in its visiting
/// order. `visit` gets each event's sample, its clip-order tick, its note partner's sample and tick
/// (its own for anything but a note edge), its seed and the event.
#[allow(clippy::too_many_arguments)]
pub(crate) fn visit(
    s: &Session,
    t: &Track,
    clip: &Clip,
    e: &MidiEntry,
    dest: Destination,
    pos: Samples,
    end: Samples,
    visit: &mut impl FnMut(Samples, i64, Samples, i64, Seed, ClipEvent),
) {
    // A muted clip sounds nothing but keeps its entry (as an audio entry does).
    if clip.muted {
        return;
    }
    let ClipContent::Midi { sequence } = &clip.content else { return };
    let (cut, stop) = (e.cut(s), e.stop(s));
    if stop < pos || e.at(s, e.first_tick() as f64) >= end {
        return;
    }
    let rtp = Rtp::of(s, t);
    // The block in content ticks, with a tick of margin each side for the roundings.
    let window = (e.tick_of(s, pos) - 1.0, e.tick_of(s, end) + 1.0);
    let cut_tick = e.cut_tick(s);
    for (i, n0) in (0u32..).zip(&sequence.notes) {
        note_events(s, e, rtp, n0, window, (cut, cut_tick), |on, on_t, off, off_t, on_event, off_event| {
            if on >= pos && on < end {
                visit(on, on_t, off, off_t, Seed::note_on(i), on_event);
            }
            if off >= pos && off < end {
                visit(off, off_t, on, on_t, Seed::note_off(i, off == on), off_event);
            }
        });
    }
    if stop >= pos && stop < end {
        let held = pedals_held(s, clip, sequence, e, rtp, cut, dest);
        for (slot, recorded) in held.iter().enumerate() {
            let Some(recorded) = *recorded else { continue };
            // On the recorded channel of the clip's last write to this destination pedal, which
            // resolves back to the same destination channel (as the shared clip-end release).
            let event = ClipEvent::Control([0xB0, pedal_slot_cc(slot), 0], recorded);
            visit(stop, cut_tick, stop, cut_tick, Seed::release(slot), event);
        }
    }
    // Events before content tick 0 are what a start trim hid, except in a looped clip (ADR 0052
    // decision 17), as in the shared walk.
    for (j, c) in (0u32..).zip(&sequence.ctrls).filter(|(_, c)| !left_hidden(clip, c.tick)) {
        let point = c.tick.saturating_add(rtp.delay);
        let point = if e.looping.is_some() { point } else { point.max(0) };
        let msg = ctrl_message(c.kind, c.value, rtp.transpose);
        let (seed, event) = (Seed::ctrl(j, msg), ClipEvent::Control(msg, c.channel));
        let mut one = |k: i64| {
            if (k as f64) < window.0 || (k as f64) > window.1 {
                return;
            }
            let at = e.at(s, k as f64);
            if at >= pos && at < end && at < cut {
                visit(at, k, at, k, seed, event);
            }
        };
        match e.looping {
            None => one(point),
            Some((ls, le)) => {
                if point >= le {
                    continue;
                }
                if point >= 0 {
                    one(point);
                }
                if point >= ls {
                    let cycle = le.saturating_sub(ls).max(1);
                    for k in cycles(window.0 - point as f64, window.1 - point as f64, cycle) {
                        one(point.saturating_add(k.saturating_mul(cycle)));
                    }
                }
            }
        }
    }
}

/// The pedal slots of `dest` (16 destination channels times four pedals, ADR 0071) the clip holds
/// down as the entry played it before `cut`: per slot, its last pedal event before `cut` on any
/// recorded channel that reaches that destination channel (looped cycles counted) holds; the
/// recorded channel of that event for each held slot.
#[allow(clippy::too_many_arguments)]
fn pedals_held(
    s: &Session,
    clip: &Clip,
    sequence: &transit_midi::Sequence,
    e: &MidiEntry,
    rtp: Rtp,
    cut: Samples,
    dest: Destination,
) -> [Option<u8>; 64] {
    let mut last: [Option<(i64, bool, u8)>; 64] = [None; 64];
    let before = |k: i64| e.at(s, k as f64) < cut;
    let cut_t = e.tick_of(s, cut);
    for c in sequence.ctrls.iter().filter(|c| !left_hidden(clip, c.tick)) {
        let CtrlKind::Cc(cc) = c.kind else { continue };
        if c.channel >= 16 {
            continue;
        }
        let Some(slot) = pedal_slot_of(cc & 0x7F, dest.channel(c.channel)) else { continue };
        let point = c.tick.saturating_add(rtp.delay);
        let point = if e.looping.is_some() { point } else { point.max(0) };
        let latest = match e.looping {
            None => before(point).then_some(point),
            Some((ls, le)) if point < le => {
                let mut latest = (point >= 0 && before(point)).then_some(point);
                if point >= ls {
                    let cycle = le.saturating_sub(ls).max(1);
                    let top = tick(((cut_t - point as f64) / cycle as f64).floor()).saturating_add(1);
                    let repeat = (1..=top.max(0)).rev().take(3).map(|k| point.saturating_add(k.saturating_mul(cycle))).find(|&x| before(x));
                    latest = latest.max(repeat);
                }
                latest
            }
            Some(_) => None,
        };
        if let (Some(at), Some(entry)) = (latest, last.get_mut(slot))
            && entry.is_none_or(|(prev, _, _)| at >= prev)
        {
            *entry = Some((at, c.value >= 64, c.channel));
        }
    }
    last.map(|l| l.and_then(|(_, held, recorded)| held.then_some(recorded)))
}

/// The pedal slots of `dest` that the entry holds down through the cursor key `sent` (its pedal
/// events up to the last tick the cursor marks sent, as the entry places them).
pub(crate) fn pedals_through(s: &Session, t: &Track, clip: &Clip, e: &MidiEntry, sent: ClipKey, dest: Destination) -> u64 {
    let ClipContent::Midi { sequence } = &clip.content else { return 0 };
    if clip.muted {
        return 0;
    }
    let cut = e.at(s, sent.tick.saturating_add(1) as f64).min(e.cut(s));
    let held = pedals_held(s, clip, sequence, e, Rtp::of(s, t), cut, dest);
    (0..).zip(held.iter()).filter(|(_, r)| r.is_some()).fold(0, |bits, (p, _)| bits | (1u64 << p))
}

/// The notes the entry still owes an off for (its on at or below `sent` in clip order, its off above
/// it), as (pitch, recorded channel): the #556 edit release keeps them sounding.
pub(crate) fn owed_offs(s: &Session, t: &Track, clip: &Clip, e: &MidiEntry, sent: ClipKey, mut visit: impl FnMut(u8, u8)) {
    let ClipContent::Midi { sequence } = &clip.content else { return };
    if clip.muted {
        return;
    }
    let rtp = Rtp::of(s, t);
    let (cut, cut_tick) = (e.cut(s), e.cut_tick(s));
    // A sounding note's on is at or below the cursor and its off above it: its spans touch the
    // cursor's tick (a tick of margin each side).
    let window = (sent.tick as f64 - 1.0, sent.tick as f64 + 2.0);
    for (i, n0) in (0u32..).zip(&sequence.notes) {
        note_events(s, e, rtp, n0, window, (cut, cut_tick), |on, on_t, off, off_t, on_event, _| {
            let on_key = ClipKey { tick: on_t, seed: Seed::note_on(i) };
            let off_key = ClipKey { tick: off_t, seed: Seed::note_off(i, on == off) };
            if let ClipEvent::On(pitch, _, _, channel) = on_event
                && on_key <= sent
                && off_key > sent
            {
                visit(pitch, channel);
            }
        });
    }
}

#[cfg(test)]
#[path = "midi_entry_tests.rs"]
mod tests;
