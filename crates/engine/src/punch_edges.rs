//! Controller state at the punch edges (ADR 0069 section 4.3, "Controller state at the edges",
//! installment U1b), written as ordinary controller events on ADR 0071's same-time order: nothing
//! but events is stored.
//!
//! - **S2, entry at `b`:** a piece that starts at a punch edge (the latch of a punch-in while
//!   playing, [`Recording::punch_in`], or a punch range's start) gets, at its first tick, the
//!   player's state there: the live controller snapshot taken when the capture started (S1),
//!   folded with the live events captured before `b`. A pedal is written only when held, at its
//!   held value; every other kind at its last sent value; a kind never sent is not written.
//!
//! Kinds: every controller number except CC 6, 38, 96 to 101 and 120 to 127, pitch
//! bend, channel pressure, program; poly pressure is not carried.

use crate::io::Recording;
use crate::midi_take::{Built, Held, Msg, RecEvent};
use std::collections::BTreeMap;
use transit_midi::{CtrlEvent, CtrlKind};
use transit_time::Samples;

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
/// playing, or (a pass with a punch range) the piece's start. Only the first piece of a pass that
/// is not cut into laps: each lap's own entry is U3's (S4).
fn edge(plan: &Recording, built: &Built) -> Option<Samples> {
    if built.pass != 0 || plan.pass.is_some() {
        return None;
    }
    if plan.punch_in && built.range.start == plan.start {
        return Some(plan.start);
    }
    plan.punch.map(|_| built.range.start)
}

/// S2: give each piece of `built` that starts at a punch edge the player's controller state there,
/// as events at its first tick, ahead of the take's own events on that tick. `held` is the pass's
/// live controller snapshot (S1), `events` its captured events (samples since the latch).
pub(crate) fn entry(built: &mut [Built], plan: &Recording, events: &[RecEvent], held: &[Held]) {
    for b in built.iter_mut() {
        let Some(at) = edge(plan, b) else { continue };
        let before = at.saturating_sub(plan.start);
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
        let mut played: Vec<&RecEvent> = events.iter().filter(|e| e.track == b.track && e.offset < before).collect();
        played.sort_by_key(|e| e.offset);
        for e in played {
            fold(e.channel, e.msg);
        }
        let mut written: Vec<(CtrlEvent, usize)> = state.into_values().filter(|(c, _)| !pedal(c.kind) || c.value >= 64).collect();
        written.sort_by_key(|(_, order)| *order);
        // Ahead of the take's own events at its first tick (`Sequence::sort` is stable).
        let mut ctrls: Vec<CtrlEvent> = written.into_iter().map(|(c, _)| c).collect();
        ctrls.append(&mut b.sequence.ctrls);
        b.sequence.ctrls = ctrls;
        b.sequence.sort();
    }
}

#[cfg(test)]
#[path = "punch_edges_tests.rs"]
mod tests;
