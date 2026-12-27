//! Controller state at the punch edges (ADR 0069 section 4.3, "Controller state at the edges",
//! installment U1b), written as ordinary controller events on ADR 0071's same-time order: nothing
//! but events is stored.
//!
//! - **S2, entry at `b`:** a piece that starts at a punch edge (the latch of a punch-in while
//!   playing, [`Recording::punch_in`], or a punch range's start) gets, at its first tick, the
//!   player's state there: the live controller snapshot taken when the capture started (S1),
//!   folded with the live events captured before `b`. A pedal is written only when held, at its
//!   held value; every other kind at its last sent value; a kind never sent is not written.
//! - **S3, exit at `e`:** where old material resumes after the take (the clip it merged into, or
//!   the right half of the clip its placement split), every kind whose state at `e` as the
//!   destination hears it differs between the track as placed and the track before placement is
//!   restored to the old state: pedals at the first tick at or after `e`, every other kind at the
//!   tick of `e`, bank select and program as one group.
//!
//! Kinds (both edges): every controller number except CC 6, 38, 96 to 101 and 120 to 127, pitch
//! bend, channel pressure, program; poly pressure is not carried.

use crate::io::Recording;
use crate::midi_take::{Built, Held, Msg, RecEvent};
use std::collections::BTreeMap;
use transit_midi::{CtrlEvent, CtrlKind};
use transit_model::{ClipContent, ClipId, Session, Track, TrackId};
use transit_time::{SampleRate, Samples, TempoMap};

/// The switch pedals: sustain, sostenuto and soft.
const PEDALS: [u8; 3] = [64, 66, 67];

/// Is `kind` carried at an edge?
fn carried(kind: CtrlKind) -> bool {
    match kind {
        CtrlKind::Cc(cc) => !matches!(cc, 6 | 38 | 96..=101 | 120..=u8::MAX),
        CtrlKind::PitchBend | CtrlKind::ChannelPressure | CtrlKind::Program => true,
        CtrlKind::PolyPressure(_) => false,
    }
}

fn pedal(kind: CtrlKind) -> bool {
    matches!(kind, CtrlKind::Cc(cc) if PEDALS.contains(&cc))
}

/// A captured controller message as a clip keeps it (`None` for a note or a kind not carried).
fn ctrl_of(channel: u8, msg: Msg) -> Option<CtrlEvent> {
    let (kind, value) = match msg {
        Msg::Cc { cc, value } => (CtrlKind::Cc(cc), i32::from(value)),
        Msg::PitchBend { value } => (CtrlKind::PitchBend, i32::from(value.min(16_383)) - 8_192),
        Msg::ChannelPressure { value } => (CtrlKind::ChannelPressure, i32::from(value)),
        Msg::Program { program } => (CtrlKind::Program, i32::from(program)),
        Msg::PolyPressure { .. } | Msg::NoteOn { .. } | Msg::NoteOff { .. } => return None,
    };
    carried(kind).then_some(CtrlEvent { tick: 0, channel, kind, value })
}

/// A total order key for a controller kind (the map key beside the channel).
fn kind_key(kind: CtrlKind) -> u16 {
    match kind {
        CtrlKind::Cc(cc) => u16::from(cc),
        CtrlKind::PitchBend => 200,
        CtrlKind::ChannelPressure => 201,
        CtrlKind::Program => 202,
        CtrlKind::PolyPressure(p) => 300 + u16::from(p),
    }
}

/// Where the take's pass has a punch edge at the start of `built`: the latch of a punch-in while
/// playing, or (a pass with a punch range) the piece's start. Only a pass's first piece: the latch
/// of a punch-in while playing is an edge also when the pass is cut into laps (Record pressed while
/// a loop plays: the first lap starts with the state held at the latch); a later lap's entry, and
/// a punch range's under Cycle, are U3's (S4).
fn edge(plan: &Recording, built: &Built) -> Option<Samples> {
    if built.pass != 0 {
        return None;
    }
    if plan.punch_in && built.range.start == plan.start {
        return Some(plan.start);
    }
    if plan.pass.is_some() {
        return None;
    }
    plan.punch.map(|_| built.range.start)
}

/// S2: give each piece of `built` that starts at a punch edge the player's controller state there,
/// as events at its first tick, ahead of the take's own events on that tick. `held` is the pass's
/// live controller snapshot (S1), `events` its captured events (samples since the latch), `shifts`
/// each track's placement shift (ADR 0073 rule 3.5).
///
/// The edge is a placed position and an event's offset is as captured: an event is before the edge
/// when it is PLACED before it, `o − s < edge − start` (round 3's L3). With a shift, what was played
/// inside the shift is placed before a punch-in's latch and is the state the take enters with. (`s` is
/// each event's own while a clock at another tempo was followed: [`RecEvent::back`].)
pub(crate) fn entry(built: &mut [Built], plan: &Recording, events: &[RecEvent], held: &[Held], shifts: crate::take_placement::Shifts<'_>) {
    for b in built.iter_mut() {
        let Some(at) = edge(plan, b) else { continue };
        let (before, shift) = (at.saturating_sub(plan.start), shifts.of(b.track).samples);
        let mut played: Vec<&RecEvent> = events.iter().filter(|e| e.track == b.track && e.offset.saturating_sub(e.back(shift)) < before).collect();
        played.sort_by_key(|e| e.offset);
        write_entry(b, held, played.into_iter().map(|e| (e.channel, e.msg)));
    }
}

/// Write the controller state at the start of `b` as events at its first tick: the pass's snapshot
/// `held`, then what was `played` before that start, in order.
pub(crate) fn write_entry(b: &mut Built, held: &[Held], played: impl Iterator<Item = (u8, Msg)>) {
    let mut state: BTreeMap<(u8, u16), (CtrlEvent, usize)> = BTreeMap::new();
    let mut order = 0;
    let mut fold = |channel: u8, msg: Msg| {
        if let Some(c) = ctrl_of(channel, msg) {
            order += 1;
            state.insert((channel, kind_key(c.kind)), (c, order));
        }
    };
    let mut snapshot: Vec<&Held> = held.iter().filter(|h| h.track == b.track).collect();
    snapshot.sort_by_key(|h| h.order);
    for h in snapshot {
        fold(h.channel, h.msg);
    }
    for (channel, msg) in played {
        fold(channel, msg);
    }
    let mut written: Vec<(CtrlEvent, usize)> = state.into_values().filter(|(c, _)| !pedal(c.kind) || c.value >= 64).collect();
    written.sort_by_key(|(_, order)| *order);
    // Ahead of the take's own events at its first tick (`Sequence::sort` is stable).
    let mut ctrls: Vec<CtrlEvent> = written.into_iter().map(|(c, _)| c).collect();
    ctrls.append(&mut b.sequence.ctrls);
    b.sequence.ctrls = ctrls;
    b.sequence.sort();
}

/// One write in force: its value, the recorded channel it was written on, and its place in time
/// (sample, clip index, event index), so the later of two writes is the one in force.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Write {
    value: i32,
    channel: u8,
    at: (Samples, usize, usize),
}

/// The destination channel `track` sends recorded channel `channel` on (ADR 0071 C2): channel 1
/// (0) for an internal instrument, the resolved channel for an external destination.
fn destination(track: &Track, channel: u8) -> u8 {
    match &track.midi_output {
        transit_model::MidiOutput::External { channel: out, .. } => out.resolve(channel),
        transit_model::MidiOutput::Internal => 0,
    }
}

/// The state in force at `pos` on `track`'s visible content, per destination channel and kind:
/// the last write before `pos`; a pedal left held by a clip that ended at or before `pos` is up
/// (its clip end released it), as the chase does.
fn state_at(track: &Track, pos: Samples, tempo: &TempoMap, sr: SampleRate) -> BTreeMap<(u8, u16), (CtrlKind, Write)> {
    let mut out: BTreeMap<(u8, u16), (CtrlKind, Write)> = BTreeMap::new();
    for (k, clip) in track.clips().iter().enumerate() {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        if clip.muted || clip.start >= pos {
            continue;
        }
        let base = tempo.samples_to_ticks(clip.start, sr);
        let end = clip.end();
        for (i, c) in sequence.ctrls.iter().enumerate() {
            if !carried(c.kind) || transit_mix::left_hidden(clip, c.tick) {
                continue;
            }
            let at = tempo.tick_to_samples(base.saturating_add(c.tick), sr);
            if at >= pos || at >= end {
                continue;
            }
            let ended = end <= pos;
            let value = if ended && pedal(c.kind) && c.value >= 64 { 0 } else { c.value };
            let key = (destination(track, c.channel), kind_key(c.kind));
            let w = Write { value, channel: c.channel, at: (at, k, i) };
            if out.get(&key).is_none_or(|(_, old)| old.at <= w.at) {
                out.insert(key, (c.kind, w));
            }
        }
    }
    out
}

/// One restore: the event to write and the key that orders restores at one tick (the old write's
/// place in time, else the new pedal's).
type Restore = (CtrlEvent, (Samples, usize, usize));

/// The restores at `e` from the old state (`old`, the track before placement) and the new
/// (`new`, the track as placed), by S3's rule.
fn restores(old: &BTreeMap<(u8, u16), (CtrlKind, Write)>, new: &BTreeMap<(u8, u16), (CtrlKind, Write)>) -> Vec<(Restore, bool)> {
    let mut out = Vec::new();
    let mut keys: Vec<&(u8, u16)> = old.keys().chain(new.keys()).collect();
    keys.sort_unstable();
    keys.dedup();
    let bank = |k: u16| matches!(k, 0 | 32 | 202);
    let mut group_dests: Vec<u8> = Vec::new();
    for &&(dest, k) in &keys {
        let (o, n) = (old.get(&(dest, k)), new.get(&(dest, k)));
        let kind = o.or(n).map(|(kind, _)| *kind);
        let Some(kind) = kind else { continue };
        if bank(k) {
            if o.map(|(_, w)| w.value) != n.map(|(_, w)| w.value) && !group_dests.contains(&dest) {
                group_dests.push(dest);
            }
            continue;
        }
        if pedal(kind) {
            let old_value = o.map_or(0, |(_, w)| w.value);
            let new_value = n.map_or(0, |(_, w)| w.value);
            if old_value != new_value {
                let (channel, at) = match (o, n) {
                    (Some((_, w)), _) | (None, Some((_, w))) => (w.channel, w.at),
                    (None, None) => continue,
                };
                out.push(((CtrlEvent { tick: 0, channel, kind, value: old_value }, at), true));
            }
            continue;
        }
        // Any other kind with no old write is not restored: the take's value persists.
        if let Some((_, w)) = o
            && n.is_none_or(|(_, nw)| nw.value != w.value)
        {
            out.push(((CtrlEvent { tick: 0, channel: w.channel, kind, value: w.value }, w.at), false));
        }
    }
    // Bank select and program as one group, when the old material has a program in force.
    for dest in group_dests {
        let Some((_, program)) = old.get(&(dest, 202)) else { continue };
        for (k, kind) in [(0, CtrlKind::Cc(0)), (32, CtrlKind::Cc(32))] {
            if let Some((_, w)) = old.get(&(dest, k)) {
                out.push(((CtrlEvent { tick: 0, channel: w.channel, kind, value: w.value }, (program.at.0, 0, 0)), false));
            }
        }
        out.push(((CtrlEvent { tick: 0, channel: program.channel, kind: CtrlKind::Program, value: program.value }, (program.at.0, 0, 1)), false));
    }
    out
}

/// The first tick at or after sample `at`, and the tick of `at` (the nearest).
fn ticks_of(at: Samples, tempo: &TempoMap, sr: SampleRate) -> (i64, i64) {
    let nearest = tempo.samples_to_ticks(at, sr);
    let first = if tempo.tick_to_samples_f(nearest, sr) < at as f64 { nearest + 1 } else { nearest };
    (first, nearest)
}

/// S3 after one piece of a take was placed on `track` ending at `e`: `before` is the track as it
/// stood before the pass placed anything; `merged_into` the clip the take merged into, `None` for
/// a clip of its own (`new`), whose split left the old material's right half starting at `e`.
pub(crate) fn exit(s: &mut Session, before: &Track, track: TrackId, e: Samples, merged_into: Option<ClipId>, new: Option<ClipId>) {
    // Old material resumes at `e` only where a MIDI clip of the track spanned it.
    let spanned = before.clips().iter().any(|c| matches!(c.content, ClipContent::Midi { .. }) && c.start < e && c.end() > e);
    if !spanned {
        return;
    }
    let (tempo, sr) = (s.tempo.clone(), s.sample_rate);
    let Some(after) = s.track(track) else { return };
    let target = merged_into
        .or_else(|| after.clips().iter().find(|c| c.start == e && Some(c.id) != new && matches!(c.content, ClipContent::Midi { .. })).map(|c| c.id));
    let Some(target) = target else { return };
    let old = state_at(before, e, &tempo, sr);
    let new_state = state_at(after, e, &tempo, sr);
    let mut restores = restores(&old, &new_state);
    restores.sort_by_key(|((_, at), _)| *at);
    let (first, nearest) = ticks_of(e, &tempo, sr);
    let Some(clip) = s.find_clip_mut(target) else { return };
    // A looped clip resumes at a loop phase: a restore written into it would sound at that phase
    // every cycle, and the old state is read from first-cycle positions only. No restore is
    // written; the take's own clip end still releases its pedals.
    if clip.looping.is_some_and(|l| l.is_valid()) {
        return;
    }
    let base = tempo.samples_to_ticks(clip.start, sr);
    let ClipContent::Midi { sequence } = &mut clip.content else { return };
    let mut written: Vec<CtrlEvent> = Vec::new();
    for ((mut c, _), is_pedal) in restores {
        c.tick = if is_pedal { first } else { nearest } - base;
        // The clip's own event for that kind at that tick acts there: nothing is written.
        if sequence.ctrls.iter().any(|own| own.tick == c.tick && own.kind == c.kind && own.channel == c.channel) {
            continue;
        }
        written.push(c);
    }
    if written.is_empty() {
        return;
    }
    // Ahead of the clip's own events at the same tick, in the order of the writes they stand for.
    written.append(&mut sequence.ctrls);
    sequence.ctrls = written;
    sequence.sort();
}

#[cfg(test)]
#[path = "punch_edges_tests.rs"]
mod tests;
