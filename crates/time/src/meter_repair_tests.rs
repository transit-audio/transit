//! Meter changes read from a file land on bar lines (#877): the rule, its conflicts and its cost.

use super::*;
use crate::meter_repair::MeterRepair;

fn meter(tick: i64, numerator: u32, denominator: u32) -> MeterEvent {
    MeterEvent { tick, numerator, denominator }
}

/// A map holding `meters` as a file wrote them.
fn read(meters: &[MeterEvent]) -> TempoMap {
    TempoMap { tempos: TempoMap::default().tempos, meters: meters.to_vec() }
}

fn at(bar: i64, beat: i64, tick: i64) -> BarBeat {
    BarBeat { bar, beat, tick }
}

#[test]
fn a_change_inside_a_bar_moves_to_the_bar_line_before_it() {
    // 3/4 written at beat 3 of bar 2, 30 ticks late.
    let written = [meter(0, 4, 4), meter(3840 + 1920 + 30, 3, 4)];
    let mut m = read(&written);
    let said = m.sanitize();
    assert_eq!(m.meters(), [meter(0, 4, 4), meter(3840, 3, 4)]);
    let said = said.unwrap();
    assert_eq!(said.repairs, [MeterRepair::Moved { meter: written[1], from: at(2, 3, 30) }]);
    assert_eq!(said.as_read, read(&written), "what the file held, to compare with");
    assert_eq!(m.sanitize(), None, "a corrected map has nothing left to correct");
}
