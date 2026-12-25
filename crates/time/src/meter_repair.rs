//! What [`TempoMap::sanitize`] corrected among the meter changes read from a file (#877). A meter
//! change means something only on a bar line: [`TempoMap::set_meter`] never makes another, but a
//! file can hold one.

use std::fmt;

use crate::{BarBeat, MeterEvent, TempoMap};

/// One meter change that had to be corrected. Bars and beats are those of the corrected map, the
/// only bars the session has once it is loaded. Its text ([`fmt::Display`]) is the load note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeterRepair {
    /// `meter` (its tick as read) stood at `from`; it now starts bar `from.bar`, at tick `to`.
    Moved { meter: MeterEvent, from: BarBeat, to: i64 },
    /// `not_applied` (its tick as read) stood at `from`, and the start of bar `from.bar` already
    /// had a meter change: `stays` is the one there now.
    Conflict { stays: MeterEvent, not_applied: MeterEvent, from: BarBeat },
}

impl fmt::Display for MeterRepair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MeterRepair::Moved { meter: MeterEvent { tick, numerator, denominator }, to, .. } => {
                write!(f, "the {numerator}/{denominator} meter change at tick {tick} moved to the bar line at tick {to}")
            }
            MeterRepair::Conflict { stays, not_applied: MeterEvent { tick, numerator, denominator }, .. } => write!(
                f,
                "the {numerator}/{denominator} meter change at tick {tick} collides with the meter change at tick {} and was dropped",
                stays.tick
            ),
        }
    }
}

/// What [`TempoMap::sanitize_as_read`] corrected among the meter changes; never empty.
#[derive(Debug, Clone, PartialEq)]
pub struct MeterRepairs {
    /// The map before its meter changes were put on bar lines: the valid events of the file, in
    /// tick order. For comparing with the corrected map, never for counting bars.
    pub as_read: TempoMap,
    /// In tick order.
    pub repairs: Vec<MeterRepair>,
}
