//! Uncertain intervals on the rig's stamps (design section a lines 6 iv to vi and 8; build plan
//! commit 8): the store keeps unioned intervals with their final ends, a pending start's pin keeps
//! a settled record from pruning, the dense comparison and the veto across missing evidence.
use super::displaced::{Case, Kind, MS, OPENED, Shift};
use super::observed_feed::{KEY, fed, observation};
use crate::record::start::observed::{Found, History, Record};

fn records(history: &History) -> Vec<(u64, u64, bool)> {
    history.store().records().iter().map(|r: &Record| (r.start_frame, r.end_frame, r.final_end())).collect()
}

/// B4's age-out: 32 frames at 192 kHz, capture 20 ms early on 600 to 2199.
fn b4_age_out() -> Case {
    Case::new(32, 192_000, 200 * 1_000_000, &[Shift::new(Kind::Capture, -20 * MS, 600, 1_600)])
}

#[test]
fn r3_early_is_one_record_from_6_7_to_8_9_final_at_9s_first_frame() {
    let case = Case::new(4_096, 48_000, 0, &[Shift::onward(Kind::Capture, -20 * MS, 8)]);
    let history = fed(&case, 16);
    assert_eq!(records(&history), [(7 * 4_096, 9 * 4_096, true)]);
    assert!(history.store().records()[0].found(Found::FourPoint));
}

/// B4 pinning (design section a line 8, PERSISTENCE): by 1.2 s the coalesced admission record
/// [600, 707) is settled for every later start; pruning inside the drain removes it unless a
/// pending start pinned it before the drain.
#[test]
fn b4_a_pending_start_pins_the_settled_admission_record_before_the_drain() {
    let case = b4_age_out();
    let callbacks = 7_200; // 1.2 s at 32 frames and 192 kHz
    let start = (600 * 32, 707 * 32, true);
    let unpinned = fed(&case, callbacks);
    assert!(!records(&unpinned).contains(&start), "settled and unpinned: pruned ({:?})", records(&unpinned));
    assert_eq!(records(&unpinned).len(), 1, "the return at 2199|2200 stays: not settled yet");
    let mut pinned = History::new(KEY, 192_000);
    // The pin from T alone (the start at 200 ms): every record ending after T less a second and
    // two windows.
    pinned.pin((OPENED + 200 * 1_000_000).saturating_sub(1_400 * 1_000_000));
    for k in 0..callbacks {
        pinned.push(observation(&case, k).1);
    }
    assert!(records(&pinned).contains(&start), "{:?}", records(&pinned));
}

/// The injected step sizes of the Focusrite detection replay, in ns.
pub(super) const STEPS: [i64; 5] = [2_100_000, 4_500_000, 5_300_000, 5_800_000, 20 * MS];

/// Open `open` of the Focusrite trace with every stamp of observation `at` onward moved `ns` later
/// (a common forward step before `at`).
pub(super) fn injected(open: u64, at: usize, ns: i64) -> Vec<crate::device_clock::Observation> {
    let mut observations = super::observed_trace::focusrite(open);
    for o in &mut observations[at..] {
        o.stamp.host_callback_ns = o.stamp.host_callback_ns.checked_add_signed(ns).unwrap();
        o.stamp.backend_callback_ns += ns;
        o.stamp.backend_frame_ns += ns;
    }
    observations
}

/// The record containing the split before observation `at`, after pushing `observations`.
fn containing_split(history: &History, first_frame: u64) -> Option<Record> {
    history.store().records().iter().copied().find(|r| r.start_frame <= first_frame && r.end_frame >= first_frame)
}

#[test]
fn every_dense_comparison_on_the_healthy_focusrite_trace_is_clean() {
    let mut range = (f64::INFINITY, f64::NEG_INFINITY);
    for open in 0..2 {
        let mut history = History::new(super::observed_trace::focusrite(open)[0].key, 48_000);
        for o in super::observed_trace::focusrite(open) {
            history.push(o);
        }
        let cmp = history.comparisons();
        let (low, high) = cmp.dense_range_ns.unwrap();
        println!("open {open}: {} dense comparisons, residuals {:.6} to {:.6} ms", cmp.dense_evaluated, low / 1e6, high / 1e6);
        assert_eq!(cmp.dense_found, 0, "open {open}");
        assert!(cmp.dense_evaluated >= 490, "open {open}: {}", cmp.dense_evaluated);
        assert!(history.store().records().is_empty(), "open {open}: zero intervals");
        range = (range.0.min(low), range.1.max(high));
    }
    // The design's figures (the judge's replay): -0.082875 to +0.068850 ms.
    assert_eq!(((range.0 / 1e3).round() as i64, (range.1 / 1e3).round() as i64), (-83, 69), "{range:?}");
}

/// The Focusrite DETECTION replay (design section h): a common forward step of 2.1, 4.5, 5.3,
/// 5.8 and 20 ms before each observation 20 to 491 of each open creates an interval containing
/// the injected split: 944 of 944 per size. Per size, how many the four-point split found and
/// how many only the dense comparison found are logged (the dense-only positions feed the
/// "Trace" fixtures).
#[test]
fn every_injected_step_on_the_focusrite_trace_is_detected_at_its_physical_split() {
    for ns in STEPS {
        let (mut contained, mut four_point, mut dense_only) = (0, 0, Vec::new());
        for open in 0..2 {
            for at in 20..=491usize {
                let observations = injected(open, at, ns);
                let mut history = History::new(observations[0].key, 48_000);
                for &o in &observations[..(at + 30).min(observations.len())] {
                    history.push(o);
                }
                let Some(record) = containing_split(&history, observations[at].first_frame) else {
                    continue;
                };
                contained += 1;
                if record.found(Found::FourPoint) || record.found(Found::Dispatch) {
                    four_point += 1;
                } else {
                    dense_only.push((open, at));
                }
            }
        }
        println!(
            "{:.1} ms: {contained} of 944 contained; four-point {four_point}, dense only {} {:?}",
            ns as f64 / 1e6,
            dense_only.len(),
            dense_only
        );
        assert_eq!(contained, 944, "{ns} ns");
    }
}

/// The union (design mutation list): the dense-only injection of 2.1 ms before observation 25
/// of open 0 is detected by three dense comparisons whose spans union to [15, 35) in observation
/// indices: ONE record of three detections.
#[test]
fn a_dense_only_injection_before_25_is_one_record_of_three_detections() {
    let observations = injected(0, 25, 2_100_000);
    let mut history = History::new(observations[0].key, 48_000);
    for &o in &observations[..60] {
        history.push(o);
    }
    let records: Vec<Record> = history.store().records().to_vec();
    println!("{records:?}");
    assert_eq!(records.len(), 1);
    let record = records[0];
    assert_eq!((record.start_frame, record.end_frame), (observations[15].first_frame, observations[35].first_frame));
    assert_eq!(record.members, 3);
    assert!(record.found(Found::Dense) && !record.found(Found::FourPoint));
}

/// The dense scope's sparse suppression (design line 6 iv; R3, latch middle of 22): at 85 ms
/// blocks the groups are sparse, so no dense comparison runs over a span the four-point
/// detection 6|7 to 8|9 overlaps; the record stays [end of 6, first frame of 9).
#[test]
fn r3_sparse_groups_suppress_the_dense_comparison_over_the_four_point_detection() {
    let case = Case::new(4_096, 48_000, 0, &[Shift::onward(Kind::Capture, -20 * MS, 8)]);
    // Pinned (a pending start): the record is settled for later starts by block 21.
    let mut history = History::new(KEY, 48_000);
    history.pin(0);
    for k in 0..40 {
        history.push(observation(&case, k).1);
    }
    assert_eq!(records(&history), [(7 * 4_096, 9 * 4_096, true)]);
    assert!(history.comparisons().dense_evaluated > 0, "dense comparisons ran away from the detection");
}
