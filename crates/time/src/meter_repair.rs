//! Meter changes read from a file, put on bar lines (#877). A meter change means something only on
//! a bar line: [`TempoMap::set_meter`] never makes another, but a file can hold one.

use crate::{BarBeat, MeterEvent, TempoMap};

/// One meter change that [`TempoMap::sanitize`] had to correct. Bars and beats are those of the
/// corrected map, the only bars the session has once it is loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeterRepair {
    /// `meter` (its tick as read) stood at `from`; it now starts bar `from.bar`.
    Moved { meter: MeterEvent, from: BarBeat },
    /// `not_applied` (its tick as read) stood at `from`, and the start of bar `from.bar` already
    /// had a meter change: `stays` is the one there now.
    Conflict { stays: MeterEvent, not_applied: MeterEvent, from: BarBeat },
}

/// What [`TempoMap::sanitize`] corrected among the meter changes; never empty.
#[derive(Debug, Clone, PartialEq)]
pub struct MeterRepairs {
    /// The map before its meter changes were put on bar lines: the valid events of the file, in
    /// tick order. For comparing with the corrected map, never for counting bars.
    pub as_read: TempoMap,
    /// In tick order.
    pub repairs: Vec<MeterRepair>,
}

/// The one place that decides a conflict: `there` starts the bar already, and `moved`, read at `from`,
/// belongs on the same bar line. Returns the change the bar line keeps and what is said of it. The
/// change already there stays; the other is not applied.
fn resolve_conflict(there: MeterEvent, moved: MeterEvent, from: BarBeat) -> (MeterEvent, MeterRepair) {
    (there, MeterRepair::Conflict { stays: there, not_applied: moved, from })
}

/// `events` (valid, in tick order, the first at tick 0) put on bar lines, and what that changed.
///
/// One forward pass. Each change is judged by the bars of the change before it as already
/// corrected, so moving one never leaves a later one off its bar line, and nothing is read twice.
/// A change moves back at most to the change before it, so that is the only one it can meet.
pub(crate) fn on_bar_lines(events: impl IntoIterator<Item = MeterEvent>) -> (Vec<MeterEvent>, Vec<MeterRepair>) {
    let mut out: Vec<MeterEvent> = Vec::new();
    let mut repairs = Vec::new();
    // The bar the last change in `out` starts, and the last row read.
    let mut bar = 1i64;
    let mut last_read = None;
    for meter in events {
        // The same change written twice: nothing is lost with the second.
        if last_read.replace(meter) == Some(meter) {
            continue;
        }
        let Some(there) = out.last_mut() else {
            out.push(meter);
            continue;
        };
        let into = meter.tick - there.tick;
        let (bars, within) = (into / there.ticks_per_bar(), into % there.ticks_per_bar());
        let from = BarBeat { bar: bar + bars, beat: within / there.ticks_per_beat() + 1, tick: within % there.ticks_per_beat() };
        if bars == 0 {
            let (stays, said) = resolve_conflict(*there, meter, from);
            repairs.push(said);
            *there = MeterEvent { tick: there.tick, ..stays };
            continue;
        }
        if within > 0 {
            repairs.push(MeterRepair::Moved { meter, from });
        }
        bar = from.bar;
        out.push(MeterEvent { tick: meter.tick - within, ..meter });
    }
    (out, repairs)
}
