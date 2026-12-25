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
    let said = m.sanitize_as_read();
    assert_eq!(m.meters(), [meter(0, 4, 4), meter(3840, 3, 4)]);
    let said = said.unwrap();
    assert_eq!(said.repairs, [MeterRepair::Moved { meter: written[1], from: at(2, 3, 30), to: 3840 }]);
    assert_eq!(said.as_read, read(&written), "what the file held, to compare with");
    assert_eq!(m.sanitize_as_read(), None, "a corrected map has nothing left to correct");
}

/// Each change is judged by the bars as already corrected, never by the bars the file had: 5/4 at
/// 7680 is on a bar line of the first 4/4, and inside a bar of the 3/4 that now starts at 3840.
#[test]
fn a_later_change_is_judged_against_the_corrected_bars() {
    let written = [meter(0, 4, 4), meter(4800, 3, 4), meter(7680, 5, 4)];
    let mut m = read(&written);
    let said = m.sanitize_as_read();
    assert_eq!(m.meters(), [meter(0, 4, 4), meter(3840, 3, 4), meter(6720, 5, 4)]);
    assert_eq!(
        said.unwrap().repairs,
        [
            MeterRepair::Moved { meter: written[1], from: at(2, 2, 0), to: 3840 },
            MeterRepair::Moved { meter: written[2], from: at(3, 2, 0), to: 6720 }
        ]
    );
}

#[test]
fn a_change_inside_the_first_bar_conflicts_with_the_first_meter() {
    let written = [meter(0, 4, 4), meter(1920, 3, 4), meter(7680, 6, 8)];
    let mut m = read(&written);
    let said = m.sanitize_as_read();
    assert_eq!(m.meters(), [meter(0, 4, 4), meter(7680, 6, 8)], "the bar line keeps its meter; the change after it still counts in 4/4");
    assert_eq!(said.unwrap().repairs, [MeterRepair::Conflict { stays: written[0], not_applied: written[1], from: at(1, 3, 0) }]);
}

#[test]
fn a_change_moved_onto_another_change_is_a_reported_conflict() {
    // Onto a change that was on its bar line all along.
    let written = [meter(0, 4, 4), meter(3840, 3, 4), meter(4800, 5, 4)];
    let mut m = read(&written);
    let said = m.sanitize_as_read();
    assert_eq!(m.meters(), &written[..2]);
    assert_eq!(said.unwrap().repairs, [MeterRepair::Conflict { stays: written[1], not_applied: written[2], from: at(2, 2, 0) }]);
    // Onto one that was itself moved there: both are said, and the one that stays is named where it is.
    let written = [meter(0, 4, 4), meter(4800, 3, 4), meter(5760, 5, 4)];
    let mut m = read(&written);
    let said = m.sanitize_as_read();
    assert_eq!(m.meters(), [meter(0, 4, 4), meter(3840, 3, 4)]);
    assert_eq!(
        said.unwrap().repairs,
        [
            MeterRepair::Moved { meter: written[1], from: at(2, 2, 0), to: 3840 },
            MeterRepair::Conflict { stays: meter(3840, 3, 4), not_applied: written[2], from: at(2, 3, 0) }
        ]
    );
    // The same signature conflicts too: it restarted the bar where it stood.
    let written = [meter(0, 4, 4), meter(960, 4, 4)];
    let mut m = read(&written);
    let said = m.sanitize_as_read();
    assert_eq!(m.meters(), &written[..1]);
    assert_eq!(said.unwrap().repairs, [MeterRepair::Conflict { stays: written[0], not_applied: written[1], from: at(1, 2, 0) }]);
}

/// Two changes at one tick: the first is kept, as before, and the other is never dropped unsaid.
#[test]
fn two_changes_at_one_tick_are_a_reported_conflict() {
    for tick in [3840, 4800] {
        let written = [meter(0, 4, 4), meter(tick, 3, 4), meter(tick, 5, 4)];
        let mut m = read(&written);
        let said = m.sanitize_as_read();
        assert_eq!(m.meters(), [meter(0, 4, 4), meter(3840, 3, 4)]);
        let conflict = MeterRepair::Conflict { stays: meter(3840, 3, 4), not_applied: written[2], from: at(2, 1 + (tick - 3840) / 960, 0) };
        assert_eq!(said.and_then(|r| r.repairs.last().copied()), Some(conflict), "tick {tick}");
    }
    // One change written twice says nothing: nothing of it is lost.
    let mut m = read(&[meter(0, 4, 4), meter(3840, 3, 4), meter(3840, 3, 4)]);
    assert_eq!(m.sanitize_as_read(), None);
    assert_eq!(m.meters(), [meter(0, 4, 4), meter(3840, 3, 4)]);
}

#[test]
fn a_map_the_setters_made_is_left_alone() {
    let mut m = TempoMap::default();
    m.set_meter(m.bar_start_tick(3), 7, 8).unwrap();
    m.set_meter(m.bar_start_tick(4), 3, 4).unwrap();
    m.set_meter(m.bar_start_tick(9), 64, 64).unwrap();
    m.set_meter(m.bar_start_tick(10), 1, 64).unwrap();
    m.set_meter(m.bar_start_tick(12), 4, 4).unwrap();
    assert_eq!(m.meters().len(), 6);
    let before = m.clone();
    assert_eq!(m.sanitize_as_read(), None);
    assert_eq!(m, before);
}

/// Hostile maps: whatever the rows, every change left is on a bar line of the one before it, every
/// row is kept, moved or named in a conflict, and the rules for a valid row are as before.
#[test]
fn any_file_loads_with_every_change_on_a_bar_line_and_every_row_accounted_for() {
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let (mut moved, mut conflicts) = (0, 0);
    for round in 0..400 {
        let mut written: Vec<MeterEvent> = (0..next(12))
            .map(|_| {
                let tick = if next(20) == 0 { i64::MAX - next(4_000) as i64 } else { next(400) as i64 * 60 - 240 };
                meter(tick, next(67) as u32, [0, 1, 2, 3, 4, 8, 16, 32, 64][next(9) as usize])
            })
            .collect();
        let mut m = read(&written);
        let said = m.sanitize_as_read().map(|r| r.repairs).unwrap_or_default();
        let kept = m.meters();
        assert_eq!(kept.first().map(|e| e.tick), Some(0), "round {round}: {written:?}");
        assert!(kept.iter().all(|e| valid_meter(e.numerator, e.denominator)));
        for pair in kept.windows(2) {
            let into = pair[1].tick - pair[0].tick;
            assert!(into > 0 && into % pair[0].ticks_per_bar() == 0, "round {round}: {written:?} loaded as {kept:?}");
        }
        written.retain(|e| e.tick >= 0 && valid_meter(e.numerator, e.denominator));
        written.sort_by_key(|e| e.tick);
        written.dedup();
        let invented = usize::from(written.first().is_none_or(|e| e.tick > 0));
        let lost = said.iter().filter(|r| matches!(r, MeterRepair::Conflict { .. })).count();
        assert_eq!(kept.len() + lost, written.len() + invented, "round {round}: {written:?} loaded as {kept:?}, said {said:?}");
        moved += said.len() - lost;
        conflicts += lost;
        assert_eq!(m.sanitize_as_read(), None, "round {round}");
    }
    assert!(moved > 100 && conflicts > 100, "the maps exercise both outcomes: {moved} moved, {conflicts} conflicts");
}

/// 10,000 changes, two of three inside a bar: each is judged by the bars before it as corrected.
#[test]
fn a_large_map_is_corrected_throughout() {
    let rows: Vec<MeterEvent> = (0..10_000).map(|i| meter(i * 4 * 960 + (i % 3) * 480, 4, 4)).collect();
    let mut m = read(&rows);
    let said = m.sanitize_as_read().unwrap().repairs;
    assert_eq!(m.meters().len(), 10_000);
    assert!(m.meters().iter().zip(0..).all(|(e, i)| e.tick == i * 3840));
    assert_eq!(said.len(), 6_666);
    assert!(said.iter().all(|r| matches!(r, MeterRepair::Moved { meter, from, to } if *to == (from.bar - 1) * 3840 && *to < meter.tick)));
}
