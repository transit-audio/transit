//! Boundaries of a recording placed from the input's own timing: on a made-up history, then through the worker's
//! own step.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;
use crate::device_clock::{Direction, Observation, Quality, Stamp};

const SECOND: u64 = 1_000_000_000;
const KEY: ClockKey = ClockKey { generation: 71, domain: 90, direction: Direction::Input };

fn part(part: u16, end: bool) -> Edge {
    Edge { part, end }
}

fn heard(edge: Edge, input: Option<u64>) -> Heard {
    Heard { edge, input, estimated: false }
}

/// Input frame `f` was heard `f` frames after one second of host time; ten seconds of it are known.
fn history() -> History {
    History::clean_for_test(KEY, 48_000, 192, SECOND, 480_000)
}

fn step(timer: &mut EdgeTimer, history: Option<&History>, now: Option<u64>) -> bool {
    timer.take_asked(now);
    timer.service(history, now)
}

/// A boundary is where the input's callbacks say, whatever the output's count of frames would say; one whose
/// moment the output did not tell has no answer, at once.
#[test]
fn a_boundary_is_placed_by_the_inputs_own_timing() {
    let (mut timer, mut asker) = pair(KEY, 8, Arc::default());
    assert_eq!(asker.ask(part(0, true), None), Some(heard(part(0, true), None)));
    assert_eq!(asker.ask(part(1, false), Some(3 * SECOND)), None);
    assert_eq!(asker.ask(part(1, true), Some(4 * SECOND)), None);
    assert_eq!(asker.answers(), [], "the worker has not run");
    assert_eq!(timer.pin_floor(), None);
    timer.take_asked(Some(5 * SECOND));
    assert_eq!(timer.pin_floor(), Some(3 * SECOND - WAIT_NS - 2 * W_NS), "what decides the first of them is kept");
    assert!(!timer.service(Some(&history()), Some(11 * SECOND)));
    assert_eq!(asker.answers(), [heard(part(1, false), Some(96_000)), heard(part(1, true), Some(144_000))]);
    assert_eq!(asker.answers(), [], "each is told once");
}

/// More boundaries than are looked at in one step are all answered, one step after another.
#[test]
fn every_boundary_is_answered_however_many_wait() {
    let (mut timer, mut asker) = pair(KEY, 3 * AT_ONCE, Arc::default());
    for n in 0..3 * AT_ONCE as u16 {
        assert_eq!(asker.ask(part(n, false), Some(2 * SECOND + u64::from(n) * 1_000_000)), None);
    }
    for n in 1..=3 {
        step(&mut timer, Some(&history()), Some(11 * SECOND));
        assert_eq!(asker.answers().len(), AT_ONCE, "step {n}");
    }
    assert_eq!(asker.waiting, []);
}

/// No timing of this input, or none for that moment: no answer in place of a guess, a second after it was asked.
#[test]
fn a_boundary_the_input_says_nothing_of_is_refused_in_time() {
    let (mut timer, mut asker) = pair(KEY, 8, Arc::default());
    let later = 40 * SECOND;
    assert_eq!(asker.ask(part(0, true), Some(later)), None);
    step(&mut timer, Some(&history()), Some(later));
    assert_eq!(asker.answers(), [], "its frames may still come");
    step(&mut timer, Some(&history()), Some(later + WAIT_NS));
    assert_eq!(asker.answers(), [heard(part(0, true), None)]);
    // The history of another opening of the input.
    let other = History::clean_for_test(ClockKey { generation: 72, ..KEY }, 48_000, 192, SECOND, 480_000);
    assert_eq!(asker.ask(part(1, false), Some(3 * SECOND)), None);
    step(&mut timer, Some(&other), Some(11 * SECOND));
    assert_eq!(asker.answers(), [heard(part(1, false), None)]);
}

/// A worker that ended, before or after it took the question, leaves no boundary open; what it told before it
/// ended counts.
#[test]
fn a_worker_that_ended_leaves_no_boundary_open() {
    let finished = Arc::new(AtomicBool::new(false));
    let (mut timer, mut asker) = pair(KEY, 8, Arc::clone(&finished));
    asker.ask(part(0, true), Some(3 * SECOND));
    step(&mut timer, Some(&history()), Some(11 * SECOND));
    asker.ask(part(1, false), Some(4 * SECOND));
    drop(timer);
    assert_eq!(asker.answers(), [heard(part(0, true), Some(96_000)), heard(part(1, false), None)]);
    // Still held where the worker will not look again.
    let (_timer, mut asker) = pair(KEY, 8, Arc::clone(&finished));
    asker.ask(part(2, false), Some(3 * SECOND));
    assert_eq!(asker.answers(), []);
    finished.store(true, Ordering::Release);
    assert_eq!(asker.answers(), [heard(part(2, false), None)]);
}

/// Nobody asks any more: the worker lets go of it.
#[test]
fn the_worker_is_done_when_nobody_asks() {
    let (mut timer, asker) = pair(KEY, 8, Arc::default());
    assert!(!step(&mut timer, None, None));
    drop(asker);
    assert!(step(&mut timer, None, None));
}

/// An input whose stamps are steady, but whose clock runs 100 ppm fast: after ten minutes a count of output
/// frames is 2,880 frames off, and the boundary is still where the input was then.
#[test]
fn a_boundary_after_ten_minutes_does_not_drift() {
    let mut history = History::for_lane(KEY);
    let at = |frame: u64| SECOND + (u128::from(frame) * 1_000_000_000_000 / 48_004_800) as u64;
    for block in 0..150_500u64 {
        let stamp = Stamp {
            host_callback_ns: at((block + 1) * 192),
            backend_callback_ns: at((block + 1) * 192) as i64,
            backend_frame_ns: at(block * 192) as i64,
            quality: Quality::BackendEstimate,
            offset_uncertainty_ns: None,
            discontinuity: false,
        };
        history.push(Observation { key: KEY, first_frame: block * 192, frames: 192, nominal_rate: 48_000, stamp });
    }
    let (mut timer, mut asker) = pair(KEY, 8, Arc::default());
    asker.ask(part(1, false), Some(601 * SECOND));
    step(&mut timer, Some(&history), Some(603 * SECOND));
    let [Heard { input: Some(input), .. }] = asker.answers()[..] else { panic!("placed") };
    let there = 600 * 48_000 + 2_880;
    assert!(input.abs_diff(there) <= 48, "{input}, {there}: within a millisecond");
}
