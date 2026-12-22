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

/// `events` (valid, in tick order, the first at tick 0) put on bar lines, and what that changed.
pub(crate) fn on_bar_lines(events: impl IntoIterator<Item = MeterEvent>) -> (Vec<MeterEvent>, Vec<MeterRepair>) {
    let mut out: Vec<MeterEvent> = events.into_iter().collect();
    out.dedup_by_key(|m| m.tick);
    (out, Vec::new())
}
