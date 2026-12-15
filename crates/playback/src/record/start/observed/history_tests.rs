#![allow(clippy::unwrap_used, clippy::panic)]
use super::{Admission, CAPACITY, Class, Entry, Found, History};
use crate::device_clock::{ClockKey, Direction, Observation, Quality, Stamp};
use transit_rt::testing::measure;

const KEY: ClockKey = ClockKey { generation: 7, domain: 107, direction: Direction::Input };

/// Block `i` of a clean 480-frame, 48 kHz stream: captured from `i * 10 ms`, called back 10 ms
/// later, estimated stamps.
fn obs(i: u64) -> Observation {
    let at = i as i64 * 10_000_000;
    Observation {
        key: KEY,
        first_frame: i * 480,
        frames: 480,
        nominal_rate: 48_000,
        stamp: Stamp {
            host_callback_ns: 1_010_000_000 + i * 10_000_000,
            backend_callback_ns: at + 10_000_000,
            backend_frame_ns: at,
            quality: Quality::BackendEstimate,
            offset_uncertainty_ns: None,
            discontinuity: false,
        },
    }
}

fn history() -> History {
    History::new(KEY, 48_000)
}

fn classes(h: &History) -> Vec<Class> {
    (h.oldest()..h.pushed()).map(|seq| h.entry(seq).unwrap().class).collect()
}

#[test]
fn an_entry_is_48_bytes_and_the_ring_holds_32768_of_them() {
    assert_eq!(std::mem::size_of::<Entry>(), 48);
    assert_eq!(CAPACITY * std::mem::size_of::<Entry>(), 1_572_864);
}

#[test]
fn a_clean_stream_is_admitted_with_increasing_search_keys() {
    let mut h = history();
    for i in 0..20 {
        assert_eq!(h.push(obs(i)), Admission::Admitted);
    }
    assert_eq!(h.pushed(), 20);
    assert!(classes(&h).iter().all(|&c| c == Class::Evidence));
    assert_eq!(h.first_capture_ns(), Some(1_000_000_000));
    assert_eq!(h.first_at_or_after(1_010_000_000 + 55_000_000), Some(6));
    assert_eq!(h.containing(480 * 7 + 479), Some(7));
    assert_eq!(h.containing(480 * 20), None);
    assert_eq!(h.admission_found(), (0, None));
}

#[test]
fn another_generations_observation_and_an_empty_block_are_not_stored() {
    let mut h = history();
    let mut foreign = obs(0);
    foreign.key.generation = 8;
    assert_eq!(h.push(foreign), Admission::Ignored);
    let mut empty = obs(0);
    empty.frames = 0;
    assert_eq!(h.push(empty), Admission::Ignored);
    assert_eq!((h.pushed(), h.ignored(), h.seen_frames()), (0, 2, false));
}

#[test]
fn an_ordinal_hole_is_stored_as_its_own_entry_and_the_keys_stay_searchable() {
    let mut h = history();
    for i in [0, 1, 2, 5, 6] {
        assert_eq!(h.push(obs(i)), Admission::Admitted);
    }
    assert_eq!(classes(&h), [Class::Evidence, Class::Evidence, Class::Evidence, Class::Hole, Class::Evidence, Class::Evidence]);
    let hole = h.entry(3).unwrap();
    assert_eq!((hole.first_frame, hole.frames, hole.host_ns), (1_440, 960, obs(2).stamp.host_callback_ns));
    assert_eq!(h.containing(1_500), Some(3), "a frame in the hole is held by the hole entry");
    assert_eq!(h.containing(2_400), Some(4));
    // The host key of the hole carries block 2's: a time between 2's and 5's callbacks finds 5.
    assert_eq!(h.first_at_or_after(obs(3).stamp.host_callback_ns), Some(4));
}

#[test]
fn an_invalid_stamp_is_unusable_and_only_a_declared_one_opens_a_new_scope() {
    let mut h = history();
    h.push(obs(0));
    let mut invalid = obs(1);
    invalid.stamp = Stamp::INVALID;
    assert_eq!(h.push(invalid), Admission::Unusable);
    assert_eq!(h.scope_start(), 0);
    let mut declared = obs(2);
    declared.stamp = Stamp::DISCONTINUITY;
    assert_eq!(h.push(declared), Admission::Declared);
    assert_eq!(h.scope_start(), 2);
    assert_eq!(h.push(obs(3)), Admission::Admitted);
    assert_eq!(classes(&h), [Class::Evidence, Class::Unusable, Class::Declared, Class::Evidence]);
    let unusable = h.entry(1).unwrap();
    assert_eq!((unusable.first_frame, unusable.host_ns), (480, obs(0).stamp.host_callback_ns), "keys carried, ordinal kept");
}

#[test]
fn estimated_stamps_may_step_back_two_ms_and_a_frame_only_backstep_beyond_keeps_the_reference() {
    let mut h = history();
    for i in 0..4 {
        h.push(obs(i));
    }
    // Block 4's capture stamp 12 ms early: 2 ms behind block 3's. Tolerated.
    let mut o = obs(4);
    o.stamp.backend_frame_ns -= 12_000_000;
    assert_eq!(h.push(o), Admission::Admitted);
    // Block 5's capture stamp 12.000001 ms behind block 4's, its callback forward: a frame-only
    // backstep fails and keeps the reference (block 4).
    let mut o = obs(5);
    o.stamp.backend_frame_ns = obs(4).stamp.backend_frame_ns - 12_000_000 - 2_000_001;
    assert_eq!(h.push(o), Admission::Failed);
    let mut o = obs(6);
    o.stamp.backend_frame_ns = obs(4).stamp.backend_frame_ns - 12_000_000 - 2_000_001;
    assert_eq!(h.push(o), Admission::Failed, "still judged against block 4");
    assert_eq!(h.push(obs(7)), Admission::Admitted);
    assert_eq!(h.admission_found().0, 1);
    let interval = h.admission_found().1.unwrap();
    assert_eq!((interval.start_frame, interval.end_frame, interval.found_by), (2_400, 3_360, Found::Admission));
}

#[test]
fn measured_stamps_get_no_backstep_tolerance() {
    let mut h = history();
    let measured = |i| {
        let mut o = obs(i);
        o.stamp.quality = Quality::Measured;
        o
    };
    h.push(measured(0));
    let mut o = measured(1);
    o.stamp.backend_frame_ns = obs(0).stamp.backend_frame_ns - 1;
    assert_eq!(h.push(o), Admission::Failed);
}

#[test]
fn a_backend_callback_backstep_is_rejected_and_the_next_block_is_readmitted_against_a_new_reference() {
    let mut h = history();
    for i in 0..10 {
        h.push(obs(i));
    }
    let restart = |i: u64| {
        let mut o = obs(i);
        o.stamp.backend_callback_ns -= 60_000_000_000;
        o.stamp.backend_frame_ns -= 60_000_000_000;
        o
    };
    assert_eq!(h.push(restart(10)), Admission::Recovered);
    assert_eq!(h.push(restart(11)), Admission::Admitted);
    assert_eq!(h.push(restart(12)), Admission::Admitted);
    assert_eq!(h.scope_start(), 0, "a clock correction alone opens no new scope");
    let interval = h.admission_found().1.unwrap();
    assert_eq!((interval.start_frame, interval.end_frame), (4_800, 5_280), "the rejected block alone");
}

#[test]
fn host_times_must_strictly_increase_and_ordinals_never_go_back() {
    let mut h = history();
    h.push(obs(0));
    let mut o = obs(1);
    o.stamp.host_callback_ns = obs(0).stamp.host_callback_ns;
    assert_eq!(h.push(o), Admission::Failed);
    let mut o = obs(2);
    o.first_frame = 400;
    assert_eq!(h.push(o), Admission::Failed, "an ordinal before the previous end");
    assert_eq!(h.entry(2).unwrap().first_frame, 960, "its search key is the previous end");
    let mut o = obs(3);
    o.stamp.backend_frame_ns = o.stamp.backend_callback_ns + 1;
    assert_eq!(h.push(o), Admission::Failed, "a capture after its own callback");
    let mut o = obs(4);
    o.first_frame = u64::MAX - 100;
    assert_eq!(h.push(o), Admission::Failed, "a frame end that overflows");
    assert_eq!(h.push(obs(5)), Admission::Admitted, "the failed entries' keys keep the ordinals contiguous");
    let interval = h.admission_found().1.unwrap();
    assert_eq!((h.admission_found().0, interval.start_frame, interval.end_frame), (1, 480, 2_400), "four failures, one interval");
}

#[test]
fn a_declared_reset_restarts_the_backend_reference_and_closes_a_failure_run() {
    let mut h = history();
    for i in 0..5 {
        h.push(obs(i));
    }
    let mut o = obs(5);
    o.stamp.backend_frame_ns -= 30_000_000;
    assert_eq!(h.push(o), Admission::Failed);
    let mut declared = obs(6);
    declared.stamp = Stamp::DISCONTINUITY;
    assert_eq!(h.push(declared), Admission::Declared);
    let interval = h.admission_found().1.unwrap();
    assert_eq!((interval.start_frame, interval.end_frame), (2_400, 2_880), "closed at the declared break");
    let mut o = obs(7);
    o.stamp.backend_callback_ns = 1_000;
    o.stamp.backend_frame_ns = 0;
    assert_eq!(h.push(o), Admission::Admitted, "the new scope's backend times restart near zero");
}

#[test]
fn a_rate_other_than_the_generations_is_an_admission_failure() {
    let mut h = history();
    let mut o = obs(0);
    o.nominal_rate = 44_100;
    assert_eq!(h.push(o), Admission::Failed);
    let mut h = History::new(KEY, 4_000);
    let mut o = obs(0);
    o.nominal_rate = 4_000;
    assert_eq!(h.push(o), Admission::Failed, "outside 8 kHz to 768 kHz");
}

#[test]
fn eviction_keeps_the_newest_capacity_entries_and_push_never_allocates() {
    let mut h = history();
    let ((), stats) = measure(|| {
        for i in 0..CAPACITY as u64 + 10 {
            h.push(obs(i));
        }
    });
    assert!(stats.is_zero(), "push allocated: {stats:?}");
    assert_eq!(h.oldest(), 10);
    assert!(h.entry(9).is_none());
    assert_eq!(h.entry(10).unwrap().first_frame, 4_800);
    assert_eq!(h.containing(4_799), None, "an evicted frame is held by nothing");
    assert_eq!(h.containing(4_800), Some(10));
}

#[test]
fn the_ordinal_history_check_needs_delivered_frames_not_valid_timestamps() {
    use super::Ordinal;
    use super::OrdinalCheck::{Admitted, Ahead, Fails};
    let at = |frame, origin| Ordinal { frame, origin };
    let mut h = history();
    assert_eq!(h.ordinal_check(at(0, 0)), Ahead, "nothing observed yet");
    h.push(obs(0));
    let mut unusable = obs(1);
    unusable.stamp.quality = Quality::Invalid;
    h.push(unusable);
    h.push(obs(2));
    assert_eq!((h.ordinal_check(at(0, 0)), h.ordinal_check(at(479, 0))), (Admitted, Admitted));
    // The ordinal ruling: an Invalid STAMP with a well-formed ordinal, rate and frame count carries
    // the ordinal (it is callback-relative; timestamp validity is a category error here).
    assert_eq!((h.ordinal_check(at(480, 480)), h.ordinal_check(at(959, 0))), (Admitted, Admitted), "block 1's stamp alone is unusable");
    assert_eq!(h.ordinal_check(at(960, 480)), Admitted);
    assert_eq!((h.ordinal_check(at(1_439, 960)), h.ordinal_check(at(1_440, 960))), (Admitted, Ahead), "beyond the newest block: wait for it");
}

/// Blocks 0 to 4 of the clean stream with `change` applied to block 2's observation, every stamp
/// Invalid (the all-Invalid driver), pushed in order.
fn all_invalid_with(change: impl Fn(&mut Observation)) -> History {
    let mut h = history();
    for i in 0..5 {
        let mut o = obs(i);
        o.stamp.quality = Quality::Invalid;
        if i == 2 {
            change(&mut o);
        }
        h.push(o);
    }
    h
}

#[test]
fn an_all_invalid_stream_carries_the_ordinal_from_its_originating_block() {
    use super::{Ordinal, OrdinalCheck::Admitted};
    let h = all_invalid_with(|_| {});
    assert!(classes(&h).iter().all(|&c| c == Class::Unusable));
    assert_eq!(h.ordinal_check(Ordinal { frame: 1_440, origin: 960 }), Admitted, "the block after the origin");
    assert_eq!(h.ordinal_check(Ordinal { frame: 1_000, origin: 960 }), Admitted, "inside the originating block");
}

#[test]
fn a_break_between_the_originating_block_and_the_ordinal_fails_the_check() {
    use super::{Ordinal, OrdinalCheck::Fails};
    // Origin block 1, ordinal in block 3: block 2 lies between them.
    let check = |h: &History| h.ordinal_check(Ordinal { frame: 3 * 480 + 10, origin: 480 });
    let declared = all_invalid_with(|o| o.stamp.discontinuity = true);
    assert_eq!(classes(&declared)[2], Class::Declared);
    assert_eq!(check(&declared), Fails, "a declared break");
    let mut hole = history();
    for i in [0, 1, 3, 4] {
        let mut o = obs(i);
        o.stamp.quality = Quality::Invalid;
        hole.push(o);
    }
    assert_eq!(classes(&hole)[2], Class::Hole);
    assert_eq!(check(&hole), Fails, "a hole");
    let rate = all_invalid_with(|o| o.nominal_rate = 44_100);
    assert_eq!(classes(&rate)[2], Class::Unusable, "the class is unchanged: an evidence boundary either way");
    assert_eq!(check(&rate), Fails, "a rate that is not the generation's");
    let failed = {
        let mut h = history();
        for i in 0..5 {
            let mut o = obs(i);
            if i == 2 {
                o.stamp.host_callback_ns = 1;
            }
            h.push(o);
        }
        h
    };
    assert_eq!(classes(&failed)[2], Class::Failed);
    assert_eq!(check(&failed), Fails, "a failed admission is an observable contradiction");
}

#[test]
fn a_malformed_ordinal_never_carries_the_ordinal() {
    use super::{Ordinal, OrdinalCheck::Fails};
    let mut h = history();
    for i in 0..3 {
        let mut o = obs(i);
        o.stamp.quality = Quality::Invalid;
        h.push(o);
    }
    // Block 3 claims to start inside block 2 (an ordinal before the previous end): its first frame
    // is substituted for the search keys, never trusted.
    let mut back = obs(3);
    back.stamp.quality = Quality::Invalid;
    back.first_frame = 2 * 480 + 100;
    h.push(back);
    let entry = *h.entry(3).unwrap();
    assert_eq!((entry.first_frame, entry.class, entry.ordinal_ok), (3 * 480, Class::Unusable, false));
    assert_eq!(h.ordinal_check(Ordinal { frame: 3 * 480 + 10, origin: 2 * 480 }), Fails);
    assert_eq!(h.ordinal_check(Ordinal { frame: 3 * 480 + 10, origin: 3 * 480 }), Fails, "even as its own origin");
}

#[test]
fn an_ordinal_is_never_admitted_from_another_generation() {
    use super::{Ordinal, Placement, Refusal, Start, WAIT_NS};
    let mut h = history();
    for i in 0..5 {
        let mut o = obs(i);
        o.key.generation += 1;
        o.stamp.quality = Quality::Invalid;
        h.push(o);
    }
    assert_eq!(h.ignored(), 5, "another generation's observations are never stored");
    let mut start = Start::new(0, Some(Ordinal { frame: 1_440, origin: 960 }), Some(0));
    assert_eq!(start.step(&h, Some(1)), Placement::Pending, "no frame of this generation yet: wait");
    assert_eq!(start.step(&h, Some(WAIT_NS)), Placement::Refused(Refusal::NoTiming));
}
