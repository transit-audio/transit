//! Recording placement is isolated from the clock it reads: under identical stepped inputs, a pump
//! with a pending recording placement publishes exactly the reports and snapshots of one without,
//! field for field, for clean, displaced, interrupted and output streams alike.
//!
//! The rest of the isolation baseline is existing coverage that must keep its numbers: #794's
//! `a_forward_gap_restarts_the_fit_from_the_newest_points`, the output recovery and generation
//! tests in `output_unchanged`, and MIDI sync's loss, refit, recovery and deadline tests
//! (`player::midi_out::sync::tests::{clock_edit, clock_refit, clock_recovery}`,
//! `player::audio::midi::tests::clock_expiry_keeps_releases_working_and_recovery_restores_fitted_placement`)
//! with the applied-record tests.
use super::displaced::{Case, Kind, MS, Shift};
use super::displaced_stream::TICK;
use super::*;
use crate::device_clock::{ClockFitter, ClockKey, Direction, Observer, Reader, observation_lane};
use crate::record::start;

struct Twin {
    observer: Observer,
    pump: Pump,
    ui: SnapshotReader,
    audio: SnapshotReader,
    placements: rtrb::Producer<mapping::Mapping>,
}

fn twin(key: ClockKey, rate: u64) -> Twin {
    let (observer, observations) = observation_lane(key, rate as u32);
    let reader = ClockReader { inner: Box::new(Reader { observations, fitter: ClockFitter::new(key), origin: HostOrigin::default() }) };
    let (pump, ui, audio, placements) = prepare(reader);
    Twin { observer, pump, ui, audio, placements }
}

/// A start latched at `t` and left to the placement.
struct Pending {
    _control: start::Control,
    publisher: start::Publisher,
    start: start::Reader,
    reader: mapping::InputStart,
}

/// Every snapshot and the fitter's counts, as published at `now`.
fn published(twin: &mut Twin, now: u64) -> String {
    let ui = twin.ui.poll_with(|| Some(now));
    let audio = twin.audio.poll_with(|| Some(now));
    format!("{ui:?} | {audio:?} | {:?} | {:?}", twin.pump.reader.inner.fitter.counts(), twin.pump.reader.inner.observations.counts())
}

/// Drive `case`'s callbacks into two pumps of one key, stepping both every 5 ms for `run_ns`; the
/// second carries a recording placement latched at `case.at()`. Returns how many steps compared
/// equal, how many of them while the placement was pending, and its outcome.
fn compare(case: &Case, direction: Direction, run_ns: u64) -> (u64, u64, Result<Option<u64>, &'static str>) {
    let key = ClockKey { generation: 8_350, domain: 8_350, direction };
    let (mut plain, mut placed) = (twin(key, case.rate), twin(key, case.rate));
    let (mut control, publisher) = start::pair(transit_mix::EngineEpoch(1));
    let start = control.prepare().unwrap();
    let (placement, reader) = mapping::pair(start.clone(), key);
    assert!(placed.placements.push(placement).is_ok());
    let mut pending = Pending { _control: control, publisher, start, reader };
    let (mut callback, mut tick, mut latched, mut steps, mut compared) = (0, case.opened + TICK, false, 0, 0);
    while tick <= case.opened + run_ns {
        let (due, stamp) = case.stamp(callback);
        if due <= tick {
            let frames = case.frames(callback) as usize;
            assert_eq!(plain.observer.record(frames, stamp), placed.observer.record(frames, stamp));
            callback += 1;
            continue;
        }
        if !latched && tick >= case.at() {
            let point = start::Point {
                host_ns: case.at(),
                output_frame: 0,
                position: crate::timeline_map::Position { sample: 0, fraction: 0, denominator: 1 },
            };
            assert!(pending.publisher.start_placed(pending.start.ticket(), point, None, false));
            latched = true;
        }
        let waiting = latched && pending.reader.frame() == Ok(None);
        assert!(plain.pump.step(|| Some(tick)));
        assert!(placed.pump.step(|| Some(tick)));
        assert_eq!(published(&mut plain, tick), published(&mut placed, tick), "step at {tick}: a pending placement changed what the clock publishes");
        steps += 1;
        compared += u64::from(waiting);
        tick += TICK;
    }
    (steps, compared, pending.reader.frame())
}

#[test]
fn a_pending_recording_placement_never_changes_a_clean_input_clocks_publications() {
    let case = Case::new(4_096, 48_000, 250_000_000, &[]);
    let (_, compared, _) = compare(&case, Direction::Input, 3_000_000_000);
    assert!(compared > 0, "the placement was pending for some compared steps");
}

#[test]
fn a_pending_recording_placement_never_changes_a_displaced_input_clocks_publications() {
    for shifts in [
        vec![Shift::new(Kind::Capture, -20 * MS, 2, 4)],
        vec![Shift::new(Kind::Common, 20 * MS, 2, 11)],
        vec![Shift::onward(Kind::Host, 20 * MS, 8)],
        vec![Shift::gap(200 * MS, 8)],
    ] {
        let mut case = Case::new(2_048, 48_000, 0, &shifts);
        case.latch = case.middle(10);
        let (_, compared, outcome) = compare(&case, Direction::Input, 3_000_000_000);
        assert!(compared > 0, "{shifts:?}: pending for some compared steps; outcome {outcome:?}");
    }
}

#[test]
fn a_pending_recording_placement_never_changes_an_interrupted_input_clocks_publications() {
    let mut case = Case::new(1_024, 48_000, 0, &[Shift::onward(Kind::Capture, -20 * MS, 2)]);
    case.invalid = Some(|k| k == 28 || k == 29);
    case.latch = case.middle(40);
    let (_, compared, outcome) = compare(&case, Direction::Input, 3_000_000_000);
    assert!(compared > 0, "pending for some compared steps; outcome {outcome:?}");
}

#[test]
fn a_recording_placement_queued_on_an_output_pump_never_changes_its_publications() {
    let mut case = Case::new(2_048, 48_000, 0, &[Shift::gap(200 * MS, 30)]);
    case.latch = case.middle(10);
    let (steps, _, _) = compare(&case, Direction::Output, 3_000_000_000);
    assert_eq!(steps, 600, "every 5 ms step over 3 s compared equal");
}

/// The placement history: `prepare` makes one for an input lane and none for an output lane, and a
/// step that drains a full 128-observation lane through `poll_each` into it allocates nothing.
#[test]
fn an_input_pump_keeps_its_observation_history_without_allocating_in_a_step() {
    let case = Case::new(256, 48_000, 0, &[]);
    let output = twin(ClockKey { generation: 812, domain: 12, direction: Direction::Output }, case.rate);
    assert!(output.pump.history.is_none(), "an output lane keeps no placement history");
    let mut twin = twin(ClockKey { generation: 811, domain: 11, direction: Direction::Input }, case.rate);
    assert_eq!(twin.pump.history.as_ref().map(|h| h.pushed()), Some(0), "prepare makes the input's history");
    for k in 0..128 {
        let (_, stamp) = case.stamp(k);
        twin.observer.record(case.frames(k) as usize, stamp);
    }
    let now = case.stamp(127).0;
    let (stepped, stats) = transit_rt::testing::measure(|| twin.pump.step(|| Some(now)));
    assert!(stepped);
    assert!(stats.is_zero(), "the step allocated: {stats:?}");
    let history = twin.pump.history.as_ref().expect("the history stays");
    assert_eq!((history.pushed(), history.rate()), (128, 48_000), "every drained observation fed, the lane's rate adopted");
}
