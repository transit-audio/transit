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
        // Real stamps: no observation departs from its neighboring levels by more than 2 ms.
        assert_eq!(history.excursions_found().0, 0, "open {open}: zero excursions");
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
/// indices: ONE record of three dense detections. Since excursion detection (the sweep ruling) the
/// record holds a fourth member inside the same extent: one observation beside the step departs
/// from both neighboring four-point levels by more than 2 ms (the step plus its own jitter on the
/// trace), an excursion O3 forbids placing across; the record's extent and its dense findings are
/// unchanged.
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
    let (excursions, excursion) = history.excursions_found();
    println!("excursions {excursions} {excursion:?}");
    assert_eq!(excursions, 1);
    assert!(excursion.is_some_and(|i| i.start_frame >= record.start_frame && i.end_frame <= record.end_frame));
    assert_eq!(record.members, 3 + 1, "three dense detections and the excursion");
    assert!(record.found(Found::Dense) && record.found(Found::Excursion) && !record.found(Found::FourPoint));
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

fn displaced_from_8(invalid: Option<fn(u64) -> bool>, declared: Vec<u64>, dropped: Option<fn(u64) -> bool>) -> Case {
    let mut case = Case::new(4_096, 48_000, 0, &[Shift::onward(Kind::Capture, -20 * MS, 8)]);
    (case.invalid, case.declared, case.dropped) = (invalid, declared, dropped);
    case
}

fn found(history: &History) -> Vec<(u64, u64, bool, bool)> {
    history.store().records().iter().map(|r| (r.start_frame, r.end_frame, r.found(Found::Veto), r.found(Found::FourPoint))).collect()
}

/// Correction 1: an unusable stamp or a lost block is missing evidence, not a break. The group
/// before it ({5, 6}) is compared with the first complete group after it ({8, 9}): the -20 ms
/// capture step is an interval over the missing stretch, ending at the readmission (8).
#[test]
fn a_step_across_missing_evidence_is_a_veto_interval_ending_at_the_readmission() {
    for (name, case) in [("invalid", displaced_from_8(Some(|k| k == 7), vec![], None)), ("dropped", displaced_from_8(None, vec![], Some(|k| k == 7)))]
    {
        let mut history = History::new(KEY, 48_000);
        history.pin(0);
        for k in 0..12 {
            if !case.dropped.is_some_and(|d| d(k)) {
                history.push(observation(&case, k).1);
            }
        }
        assert_eq!(found(&history), [(7 * 4_096, 8 * 4_096, true, false)], "{name}");
        assert!(history.veto_pending().is_none(), "{name}: evaluated");
    }
}

/// A declared reset is exempt: nothing is compared across it.
#[test]
fn nothing_is_compared_across_a_declared_reset() {
    let case = displaced_from_8(None, vec![7], None);
    let history = fed(&case, 12);
    assert_eq!(found(&history), []);
    assert_eq!(history.comparisons().vetoes, 0);
}

/// The asymmetric veto (confirmation 1b, "Displaced before Invalid at 12"): the preceding
/// segment's own splits 8|9 and 9|10, finalized at the boundary, are not clean; the later veto across 12 is
/// a separate interval and neither erases nor extends it.
#[test]
fn a_later_veto_never_erases_or_extends_the_preceding_segments_own_contradiction() {
    let mut case = Case::new(4_096, 48_000, 0, &[Shift::new(Kind::Capture, -20 * MS, 10, 3)]);
    case.invalid = Some(|k| k == 12);
    let mut history = History::new(KEY, 48_000);
    history.pin(0);
    for k in 0..12 {
        history.push(observation(&case, k).1);
    }
    history.push(observation(&case, 12).1);
    assert_eq!(found(&history), [(9 * 4_096, 10 * 4_096, false, true)], "8|9 to 9|10, finalized at the boundary");
    for k in 13..18 {
        history.push(observation(&case, k).1);
    }
    assert_eq!(found(&history), [(9 * 4_096, 10 * 4_096, false, true), (12 * 4_096, 13 * 4_096, true, false)]);
}

/// E5-hole and E5-invalid (1024 frames; capture -20 ms from 2; block 28 dropped, or 28 and 29
/// unusable): the veto across the missing evidence is clean (one level on both sides), but the
/// settling second restarts after it: Short at 1200 ms (57600, restarting at 29 or 30), met at
/// 1700 ms (81600).
#[test]
fn the_settling_second_restarts_after_missing_evidence_and_is_met_one_second_later() {
    use crate::record::start::observed::Settling;
    let hole = {
        let mut case = Case::new(1_024, 48_000, 0, &[Shift::onward(Kind::Capture, -20 * MS, 2)]);
        case.dropped = Some(|k| k == 28);
        (case, 29 * 1_024)
    };
    let invalid = {
        let mut case = Case::new(1_024, 48_000, 0, &[Shift::onward(Kind::Capture, -20 * MS, 2)]);
        case.invalid = Some(|k| k == 28 || k == 29);
        (case, 30 * 1_024)
    };
    for (case, restart) in [hole, invalid] {
        let mut history = History::new(KEY, 48_000);
        history.pin(0);
        for k in 0..100 {
            if !case.dropped.is_some_and(|d| d(k)) {
                history.push(observation(&case, k).1);
            }
        }
        assert!(found(&history).iter().all(|r| !r.2), "clean veto: {:?}", found(&history));
        assert!(!history.store().records().is_empty(), "the interval at 1|2");
        let region = |f: u64| f - 9 * 1_024;
        assert_eq!(history.settling(57_600, region(57_600), 0), Settling::Short { since: restart });
        // Met: the scanned second [33600, 81600) lies after the interval and after the restart.
        assert!(matches!(history.settling(81_600, region(81_600), 0), Settling::Settled { since } if since <= 33_600), "{restart}");
    }
}

/// The Focusrite detection replay's +100 ms checks (design section h, confirmation 3): a start
/// 100 ms after the injected resumption is unsettled wherever that check is complete in the
/// trace (its ninth following observation recorded): 892 complete checks per size.
#[test]
fn a_start_100_ms_after_an_injected_step_is_unsettled_on_the_focusrite_trace() {
    use crate::record::start::observed::Settling;
    for ns in STEPS {
        let (mut complete, mut unsettled) = (0, 0);
        for open in 0..2 {
            for at in 20..=491usize {
                let observations = injected(open, at, ns);
                let f_hat = observations[at].first_frame + 4_800;
                let Some(c) = observations.iter().position(|o| o.first_frame + u64::from(o.frames) > f_hat) else {
                    continue;
                };
                if c + 9 >= observations.len() {
                    continue;
                }
                complete += 1;
                let mut history = History::new(observations[0].key, 48_000);
                for &o in &observations[..=c + 9] {
                    history.push(o);
                }
                if matches!(history.settling(f_hat, f_hat - 9 * 128, 0), Settling::Short { .. }) {
                    unsettled += 1;
                }
            }
        }
        println!("{:.1} ms: {unsettled} of {complete} complete +100 ms checks unsettled", ns as f64 / 1e6);
        assert_eq!((complete, unsettled), (892, 892), "{ns} ns");
    }
}

/// The margin on real stamps (usability-cost evidence for the maintainer): on both opens of the
/// Focusrite trace, every observation's `φ` departure from the before and the after neighboring
/// four-point levels. The trace's stamps are a sawtooth (rising about 0.33 ms per callback, falling
/// about 2.6 ms at each reset), so a peak observation can lie beyond 2 ms of ONE neighboring level;
/// none lies beyond 2 ms of BOTH, which is what an excursion needs. Logged, and asserted below 2 ms.
#[test]
fn no_focusrite_observation_departs_from_both_neighboring_levels() {
    for open in 0..2 {
        let observations = super::observed_trace::focusrite(open);
        let mut history = History::new(observations[0].key, 48_000);
        for &o in &observations {
            history.push(o);
        }
        let (mut one_sided, mut both, mut beyond_one) = (0f64, 0f64, 0usize);
        for j in 0..history.pushed() {
            if let Some((before, after)) = history.departures_ns(j) {
                one_sided = one_sided.max(before.abs().max(after.abs()));
                both = both.max(before.abs().min(after.abs()));
                beyond_one += usize::from(before.abs().max(after.abs()) > 2e6);
            }
        }
        println!(
            "open {open}: largest one-sided departure {:.3} ms ({beyond_one} beyond 2 ms), largest departure from both {:.3} ms",
            one_sided / 1e6,
            both / 1e6
        );
        assert!(both <= 2e6, "open {open}: {both} ns");
    }
}

/// THE INVARIANT ON REAL STAMPS: every observation of both opens of the Focusrite trace is judged
/// CONSISTENT (none an excursion, none unjudgeable; the last four wait for their after side), so the
/// coverage check costs a healthy interface nothing. The judgment's own measure is logged: the
/// largest departure of an observation from its surrounding level where no tight side holds it.
#[test]
fn every_focusrite_observation_is_judged_consistent() {
    use crate::record::start::observed::Judgment;
    for open in 0..2 {
        let observations = super::observed_trace::focusrite(open);
        let mut history = History::new(observations[0].key, 48_000);
        for &o in &observations {
            history.push(o);
        }
        let mut counts = std::collections::BTreeMap::new();
        for j in 0..history.pushed() {
            *counts.entry(format!("{:?}", history.entry(j).unwrap().judged)).or_insert(0usize) += 1;
        }
        println!("open {open}: judgments {counts:?}");
        let pending = counts.get("Pending").copied().unwrap_or(0);
        assert_eq!(counts.get("Consistent").copied().unwrap_or(0) + pending, observations.len(), "open {open}: {counts:?}");
        assert!(pending <= 4, "open {open}: only the newest wait for their after side: {counts:?}");
        assert!(matches!(history.entry(0).unwrap().judged, Judgment::Consistent));
    }
}

/// KNOWN ISSUE, DOCUMENTED (the review of the excursion delta, section 2): a healthy sawtooth peak
/// beside an evidence boundary is judged an excursion. Open 0 of the Focusrite trace with
/// observation 24's stamp `Invalid` (no declaration, frames kept): observation 25 (the sawtooth's
/// peak, about 2.24 ms above the following level) becomes the first valid observation after the
/// boundary, and the one level beside it is the following one. Today it is an EXCURSION, recorded
/// over its own frames; a start whose range holds it is refused, and a later one within a second
/// is refused `Changed`. Not a timing change in the input: the 2 ms threshold is kept, the
/// frequency on real hardware is to be measured in qualification.
#[test]
fn a_sawtooth_peak_beside_a_boundary_is_judged_an_excursion_today() {
    use crate::device_clock::Quality;
    use crate::record::start::observed::Judgment;
    let mut observations = super::observed_trace::focusrite(0);
    observations[24].stamp.quality = Quality::Invalid;
    let mut history = History::new(observations[0].key, 48_000);
    for &o in &observations {
        history.push(o);
    }
    let judged: Vec<_> = (22..=28).map(|j| (j, history.entry(j).unwrap().judged)).collect();
    println!("judgments 22 to 28 with 24 Invalid: {judged:?}");
    assert_eq!(history.entry(25).unwrap().judged, Judgment::Excursion, "{judged:?}");
    // Recorded over its own frames, the only excursion of the open (its record is pruned once
    // settled for every later start, so the detection is read, not the store).
    let peak = *history.entry(25).unwrap();
    let (count, newest) = history.excursions_found();
    assert_eq!((count, newest.map(|i| i.start_frame)), (1, Some(peak.first_frame)));
}
