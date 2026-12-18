//! Four-point comparisons and dispatch candidates on the rig's stamps (design section a line 6 i
//! to iii; build plan commit 7): F5's candidate clears when 27|28 finalizes by the known end (block
//! 30), F5b's and F5c's become intervals, a cut of three is compared on its nearest two, drift is
//! charged at the observed slope only, and the healthy Focusrite trace finds nothing.
use super::displaced::{Case, Kind, MS, Shift, bursty};
use super::observed_feed::{KEY, fed, observation};
use crate::record::start::observed::{Found, Group, History, Outcome, Split};

/// F5's dispatch: block 21's callbacks 200 ms late (1138.67 ms), 22 to 25 at 1139.67 to 1142.67
/// ms, then on the cadence again; capture stamps truthful (as the contract row).
fn f5_delay(callback: u64) -> i64 {
    if !(21..=25).contains(&callback) {
        return 0;
    }
    let target = 1_138_666_667 + (callback as i64 - 21) * MS;
    let woke = ((callback + 1) * 2_048 * 1_000_000_000 / 48_000) as i64 + super::displaced::WAKE as i64;
    target - woke
}

fn f5() -> Case {
    let mut case = Case::new(2_048, 48_000, 906_000_000, &[]);
    case.patterns = vec![(Kind::Dispatch, f5_delay)];
    case
}

/// Push `case`'s callbacks one at a time; return the callback whose push first made `seen` true.
fn first_push(case: &Case, callbacks: u64, seen: impl Fn(&History) -> bool) -> (Option<u64>, History) {
    let mut history = History::new(KEY, u32::try_from(case.rate).unwrap());
    let mut first = None;
    for k in 0..callbacks {
        history.push(observation(case, k).1);
        if first.is_none() && seen(&history) {
            first = Some(k);
        }
    }
    (first, history)
}

#[test]
fn f5_backlog_delivery_clears_its_dispatch_candidate_when_block_30_finalizes_27_28() {
    let (cleared_at, history) = first_push(&f5(), 40, |h| h.comparisons().cleared.is_some());
    assert_eq!(cleared_at, Some(30), "known-end sparse finalization of 27|28");
    let cleared = history.comparisons().cleared.unwrap();
    assert_eq!((cleared.first, cleared.last), (19, 26), "the candidate 19|20 to 26|27");
    assert_eq!(history.found(), (0, None), "a cleared candidate is no interval");
}

#[test]
fn f5b_never_returning_becomes_a_dispatch_interval_when_block_25_is_admitted() {
    let case = Case::new(2_048, 48_000, 906_000_000, &[Shift::onward(Kind::Dispatch, 200 * MS, 21)]);
    let (found_at, history) = first_push(&case, 40, |h| h.found().0 > 0);
    assert_eq!(found_at, Some(25));
    let interval = history.found().1.unwrap();
    assert_eq!((interval.start_frame, interval.end_frame, interval.found_by), (20 * 2_048, 22 * 2_048, Found::Dispatch));
    assert!(history.comparisons().cleared.is_none());
}

#[test]
fn f5c_backend_callback_not_recovered_turns_the_candidate_into_an_interval() {
    let mut case = f5();
    // The backend callback stays 200 ms late from 21; the backend FRAME time moves by the same
    // backend-minus-host displacement, so the paired capture time stays truthful.
    case.patterns.push((Kind::Backend, |k| if k >= 21 { 200 * MS - f5_delay(k) } else { 0 }));
    let (found_at, history) = first_push(&case, 40, |h| h.found().0 > 0);
    assert_eq!(found_at, Some(30), "decided where F5 clears");
    let interval = history.found().1.unwrap();
    assert_eq!((interval.start_frame, interval.end_frame, interval.found_by), (20 * 2_048, 27 * 2_048, Found::Dispatch));
    assert!(history.comparisons().cleared.is_none());
}

#[test]
fn a_cut_of_three_is_compared_on_its_nearest_two() {
    // 256 frames, centered +-2.5 ms alternation from the generation's start: split 2|3 has three
    // observations before it, cut by the start.
    let mut case = Case::new(256, 48_000, 0, &[]);
    case.patterns = vec![(Kind::Capture, bursty)];
    let history = fed(&case, 12);
    let Outcome::Final(split) = history.split_after(2) else {
        panic!("2|3 is final once 6 is admitted");
    };
    assert_eq!((split.before.first, split.before.last, split.after.first, split.after.last), (1, 2, 3, 6));
    assert!(split.clean, "the nearest two alternate about the after group's level");
    // The independent predicate: the three as they stand give a false 2.5 ms displacement.
    let three: Vec<_> = (0..3).map(|seq| *history.entry(seq).unwrap()).collect();
    let as_it_stands = Group::of(history.scale(), &three).unwrap();
    assert!(!Split::of(history.scale(), as_it_stands, split.after).clean);
}

#[test]
fn f3a_an_abrupt_2_5_ms_step_is_not_absorbed_by_a_capped_drift() {
    let case = Case::new(4_096, 48_000, 0, &[Shift::new(Kind::Capture, -2_500_000, 2, 7)]);
    let history = fed(&case, 14);
    let Outcome::Final(split) = history.split_after(8) else { panic!("8|9 is final") };
    assert!(!split.capture_clean, "8|9: 2.5 ms between flat levels, no supported slope");
    let (_, interval) = history.found();
    assert_eq!(interval.unwrap().end_frame, 9 * 4_096, "the stretch ends at 8|9");
}

#[test]
fn c_drift_is_charged_at_the_observed_two_point_slope() {
    let mut case = Case::new(4_096, 16_000, 0, &[]);
    case.line_scale = Some((10_045, 10_000));
    let history = fed(&case, 40);
    assert!(history.comparisons().finalized >= 30);
    assert_eq!(history.comparisons().not_clean, 0, "every split clean at a 0.45 percent drift");
    assert_eq!(history.found(), (0, None));
}

#[test]
fn b2_biased_alternation_is_a_displaced_level_not_scatter() {
    let mut case = Case::new(4_096, 48_000, 0, &[]);
    case.patterns = vec![(Kind::Capture, |k| match k {
        2..=7 if k.is_multiple_of(2) => -3_250_000,
        2..=7 => -1_150_000,
        _ => 0,
    })];
    let history = fed(&case, 14);
    let Outcome::Final(split) = history.split_after(7) else { panic!("7|8 is final") };
    assert!(!split.clean, "pair centers at -2.2 ms: a displaced level");
}

#[test]
fn the_healthy_focusrite_trace_has_no_not_clean_four_point_split() {
    for open in 0..2 {
        let observations = super::observed_trace::focusrite(open);
        let mut history = History::new(observations[0].key, 48_000);
        // Admission and every comparison it completes never allocate.
        let ((), stats) = transit_rt::testing::measure(|| {
            for &o in &observations {
                history.push(o);
            }
        });
        assert!(stats.is_zero(), "push allocated: {stats:?}");
        let cmp = history.comparisons();
        println!(
            "open {open}: {} splits finalized, max clean residuals {:.6} / {:.6} ms",
            cmp.finalized,
            cmp.max_residual_ns[0] / 1e6,
            cmp.max_residual_ns[1] / 1e6
        );
        assert_eq!(cmp.not_clean, 0, "open {open}");
        assert!(cmp.finalized >= 505, "open {open}: {}", cmp.finalized);
        assert_eq!(history.found(), (0, None));
    }
}
