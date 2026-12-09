//! A local start prepared on the idle grid: the placement arithmetic, checked against crossings the
//! test computes itself (48 kHz, 120 BPM: a grid period of 1000 frames).
#![allow(clippy::unwrap_used, clippy::panic)]
use super::*;

const FXI: i128 = 1_000_000_000;

fn hint(frame: i128) -> GridHint {
    GridHint { runtime: 7, frame_fx: frame * FXI, period_fx: 1000 * FXI, sample_rate: 48_000, device_rate: 48_000 }
}

/// A start from a crossing (bar 1, offset 0) with no compensation is placed on the first grid
/// crossing at least one period (the lead) after the next consumed frame and at or after where it
/// would start now; a start from between crossings is placed so that its first crossing is on the
/// grid; compensation moves the start earlier by its frames, so the compensated crossing is on it.
#[test]
fn a_start_is_placed_so_its_first_crossing_presents_on_a_grid_crossing_a_lead_ahead() {
    let map = TempoMap::default();
    let align = start_alignment(&hint(500), &map, 0).unwrap();
    assert_eq!((align.offset, align.lead_fx), (0.0, 1000 * FXI), "on a crossing; one period covers the lead");
    // Grid crossings at 500 + 1000 n. Applied at frame 10_000 (natural 10_000): the first crossing
    // at least 1000 frames on is 11_500.
    assert_eq!(aligned_start(&align, 10_000, 10_000, 0, 1.0, 48_000), Some(11_500));
    // Already on a crossing a lead ahead: no wait.
    assert_eq!(aligned_start(&align, 11_500, 10_500, 0, 1.0, 48_000), None);
    // 480 samples of compensation: the crossing's compensated instant is on the grid.
    assert_eq!(aligned_start(&align, 10_000, 10_000, 480, 1.0, 48_000), Some(11_020));
    // From sample 250 (the first crossing, sample 1000, is 750 samples on).
    let from = start_alignment(&hint(500), &map, 250).unwrap();
    assert_eq!(from.offset, 750.0);
    assert_eq!(aligned_start(&from, 10_000, 10_000, 0, 1.0, 48_000), Some(10_750), "its crossing at 11_500");
}

/// Above 500 BPM the 5 ms minimum lead takes more than one period: whole periods cover it.
#[test]
fn the_lead_is_the_whole_periods_covering_five_milliseconds() {
    let map = TempoMap::new(900.0, 4, 4).unwrap();
    // 900 BPM: a period of 2_777_777.8 ns (133.3 frames); 5 ms takes 2 periods.
    let period = 60 * 48_000 * FXI / (24 * 900);
    let hint = GridHint { runtime: 7, frame_fx: 0, period_fx: period, sample_rate: 48_000, device_rate: 48_000 };
    let align = start_alignment(&hint, &map, 0).unwrap();
    assert_eq!(align.lead_fx, 2 * period);
}
