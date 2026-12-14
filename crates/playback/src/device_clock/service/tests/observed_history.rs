//! The observation history's admission on the rig's stamps (design section a line 2): B4's
//! coalesced admission failures, the ALSA backend time restart's readmission, and the search keys
//! across non-evidence entries.
use super::displaced::{Case, Kind, MS, Shift};
use super::observed_feed::{fed, feed};
use crate::record::start::observed::{Admission, Class, Found, History};

fn ms(n: u64) -> u64 {
    n * 1_000_000
}

#[test]
fn b4_age_out_coalesces_blocks_600_to_706_into_one_admission_interval_readmitted_at_707() {
    // 32 frames at 192 kHz; capture -20 ms on 600 to 2199.
    let case = Case::new(32, 192_000, ms(200), &[Shift::new(Kind::Capture, -20 * MS, 600, 1_600)]);
    let mut history = History::new(super::observed_feed::KEY, 192_000);
    let admissions = feed(&mut history, &case, 0..800);
    for &(k, admission) in &admissions {
        let expected = if (600..=706).contains(&k) { Admission::Failed } else { Admission::Admitted };
        assert_eq!(admission, expected, "block {k}");
    }
    let (count, interval) = history.admission_found();
    let interval = interval.unwrap();
    assert_eq!(count, 1, "one coalesced interval");
    assert_eq!((interval.start_frame, interval.end_frame, interval.found_by), (600 * 32, 707 * 32, Found::Admission));
    assert_eq!(interval.end_host, case.stamp(707).1.host_callback_ns, "first readmission at 707");
}

#[test]
fn alsa_backend_time_restart_rejects_the_backstep_block_and_readmits_the_following_one() {
    let restart = (60 * 48_000u64).div_ceil(1_024);
    let case = Case::new(1_024, 48_000, 0, &[Shift::onward(Kind::Backend, -60_000 * MS, restart)]);
    let mut history = History::new(super::observed_feed::KEY, 48_000);
    let admissions = feed(&mut history, &case, 0..restart + 40);
    for &(k, admission) in &admissions {
        let expected = if k == restart { Admission::Recovered } else { Admission::Admitted };
        assert_eq!(admission, expected, "block {k}");
    }
    assert_eq!(history.scope_start(), 0, "no declared break, no new scope");
    let interval = history.admission_found().1.unwrap();
    assert_eq!((interval.start_frame, interval.end_frame), (restart * 1_024, (restart + 1) * 1_024));
}

#[test]
fn every_focusrite_observation_is_admitted_through_its_healthy_backward_ticks() {
    for open in 0..2 {
        let observations = super::observed_trace::focusrite(open);
        assert_eq!(observations.len(), 512);
        let mut history = History::new(observations[0].key, 48_000);
        let mut backward = 0;
        let mut previous: Option<crate::device_clock::Stamp> = None;
        for (k, o) in observations.into_iter().enumerate() {
            if let Some(p) = previous {
                backward += usize::from(o.stamp.backend_callback_ns < p.backend_callback_ns || o.stamp.backend_frame_ns < p.backend_frame_ns);
            }
            previous = Some(o.stamp);
            assert_eq!(history.push(o), Admission::Admitted, "open {open} callback {k}");
        }
        assert!(backward >= 6, "open {open}: the trace's healthy backward ticks ({backward}) are exercised");
        assert_eq!(history.admission_found(), (0, None));
    }
}

#[test]
fn search_keys_stay_non_decreasing_across_holes_invalid_and_declared_entries() {
    let mut case = Case::new(256, 48_000, 0, &[]);
    case.invalid = Some(|k| k == 5 || k == 6);
    case.dropped = Some(|k| k == 9 || k == 10 || k == 20);
    case.declared = vec![14];
    let history = fed(&case, 30);
    let mut previous = (0, 0);
    let mut seen = Vec::new();
    for seq in history.oldest()..history.pushed() {
        let entry = history.entry(seq).unwrap();
        assert!((entry.first_frame, entry.host_ns) >= previous, "entry {seq} {entry:?}");
        previous = (entry.first_frame, entry.host_ns);
        seen.push(entry.class);
    }
    let count = |class| seen.iter().filter(|&&c| c == class).count();
    assert_eq!((count(Class::Evidence), count(Class::Unusable), count(Class::Declared), count(Class::Hole)), (24, 2, 1, 2));
    assert_eq!(history.scope_start(), 13, "the declared entry's sequence (one hole before it)");
    // Every evidence entry is found by its own host time and its own frames.
    for seq in history.oldest()..history.pushed() {
        let entry = *history.entry(seq).unwrap();
        if entry.class == Class::Evidence {
            assert_eq!(history.first_at_or_after(entry.host_ns), Some(seq));
            assert_eq!(history.containing(entry.first_frame + u64::from(entry.frames) - 1), Some(seq));
        }
    }
    // A host time inside the hole of 9 and 10 finds block 11; frames inside it are the hole's.
    let eleven = history.first_at_or_after(case.stamp(9).1.host_callback_ns).unwrap();
    assert_eq!(history.entry(eleven).unwrap().first_frame, 11 * 256);
    assert_eq!(history.entry(history.containing(9 * 256 + 3).unwrap()).unwrap().class, Class::Hole);
}
