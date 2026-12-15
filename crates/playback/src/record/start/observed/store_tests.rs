#![allow(clippy::unwrap_used, clippy::panic)]
use super::history::{Found, Interval};
use super::store::{RECORDS, Record, Store};

fn interval(start: u64, end: u64, found_by: Found) -> Interval {
    Interval { start_frame: start, end_frame: end, start_host: start * 10, end_host: end * 10, found_by }
}

fn spans(store: &Store) -> Vec<(u64, u64, u16)> {
    store.records().iter().map(|r| (r.start_frame, r.end_frame, r.members)).collect()
}

#[test]
fn a_record_is_48_bytes_and_the_store_fits_in_4_kib() {
    assert_eq!(std::mem::size_of::<Record>(), 48);
    let store = std::mem::size_of::<Store>();
    println!("Record {} bytes, Store {store} bytes ({RECORDS} records)", std::mem::size_of::<Record>());
    assert!(store <= 4_096, "{store}");
}

#[test]
fn overlapping_and_abutting_intervals_are_one_record_whose_end_is_the_latest() {
    let mut store = Store::default();
    store.union(interval(10, 20, Found::FourPoint), 0, true, false, 0, 48_000);
    store.union(interval(30, 40, Found::Dense), 0, true, false, 0, 48_000);
    assert_eq!(spans(&store), [(10, 20, 1), (30, 40, 1)]);
    // Abuts both: one record, three detections.
    store.union(interval(20, 30, Found::Veto), 0, true, false, 0, 48_000);
    assert_eq!(spans(&store), [(10, 40, 3)]);
    let record = store.records()[0];
    assert!(record.found(Found::FourPoint) && record.found(Found::Dense) && record.found(Found::Veto) && !record.found(Found::Admission));
    // An empty split interval at an edge abuts.
    store.union(interval(40, 40, Found::FourPoint), 0, true, false, 0, 48_000);
    assert_eq!(spans(&store), [(10, 40, 4)]);
    // An extension of an open stretch is not a new member.
    store.union(interval(40, 55, Found::FourPoint), 0, false, true, 0, 48_000);
    assert_eq!(spans(&store), [(10, 55, 4)]);
    assert!(!store.records()[0].final_end());
    store.close_open();
    assert!(store.records()[0].final_end());
}

#[test]
fn records_of_different_history_scopes_are_never_unioned() {
    let mut store = Store::default();
    store.union(interval(10, 20, Found::Admission), 0, true, false, 0, 48_000);
    store.union(interval(20, 30, Found::FourPoint), 7, true, false, 0, 48_000);
    assert_eq!(spans(&store), [(10, 20, 1), (20, 30, 1)]);
}

#[test]
fn only_records_settled_for_every_later_start_and_unpinned_are_pruned() {
    let mut store = Store::default();
    store.union(interval(0, 100, Found::FourPoint), 0, true, false, 0, 1_000);
    store.union(interval(500, 600, Found::FourPoint), 0, true, false, 0, 1_000);
    store.union(interval(700, 800, Found::FourPoint), 0, true, true, 0, 1_000);
    // A second (1000 frames) after 100 but not after 600.
    store.prune(1_100, 1_000);
    assert_eq!(spans(&store), [(500, 600, 1), (700, 800, 1)]);
    // Pinned: host extent ends after the floor (600·10 > 5000).
    store.pin(5_000);
    store.prune(1_800, 1_000);
    assert_eq!(spans(&store), [(500, 600, 1), (700, 800, 1)], "the pin keeps 500..600; 700..800 is open");
    store.unpin();
    store.prune(1_800, 1_000);
    assert_eq!(spans(&store), [(700, 800, 1)], "an open record is never settled");
}

#[test]
fn a_full_store_prunes_first_and_fails_closed_when_nothing_is_prunable() {
    let mut store = Store::default();
    store.force_unsettled(RECORDS, 0);
    assert!(!store.overflowed);
    store.force_unsettled(1, 3);
    assert!(store.overflowed, "65 unsettled records");
    let mut store = Store::default();
    for i in 0..RECORDS as u64 {
        store.union(interval(10 * i, 10 * i + 1, Found::FourPoint), 0, true, false, 0, 100);
    }
    store.union(interval(10_000, 10_001, Found::FourPoint), 0, true, false, 10_000, 100);
    assert!(!store.overflowed, "settled records make room");
    assert_eq!(store.records().len(), 1);
}

/// Per-member touching is logically equivalent to union touching (design mutation list: so
/// touching is not a mutation target): every span touches a union exactly when it touches one of
/// the union's members.
#[test]
fn touching_a_union_is_touching_one_of_its_members() {
    let members = [(3u64, 7u64), (7, 7), (7, 12), (15, 20), (18, 25)];
    for subset in 1u32..(1 << members.len()) {
        let mut store = Store::default();
        let chosen: Vec<(u64, u64)> = (0..members.len()).filter(|i| subset & (1 << i) != 0).map(|i| members[i]).collect();
        for &(start, end) in &chosen {
            store.union(interval(start, end, Found::Dense), 0, true, false, 0, 1_000);
        }
        for start in 0..28 {
            for end in start..28 {
                let union = store.records().iter().any(|r| r.touches(start, end));
                let member = chosen.iter().any(|&(s, e)| s <= end && e >= start);
                assert_eq!(union, member, "members {chosen:?}, span [{start}, {end}]");
            }
        }
    }
}

/// The asymmetric veto: a veto record reaches the starts after its missing evidence, never back
/// through its first frame to a region that ends there; once a member found by another comparison
/// begins at or before that frame, the record touches from both sides.
#[test]
fn a_veto_only_first_frame_does_not_reach_back_to_an_earlier_region() {
    let mut store = Store::default();
    store.union(interval(100, 120, Found::Veto), 0, true, false, 0, 48_000);
    let veto = store.records()[0];
    assert!(!veto.touches_region(80, 100), "a region ending at the veto's first frame lies before it");
    assert!(veto.touches_region(80, 101) && veto.touches_region(120, 140), "overlap and the start after the readmission");
    store.union(interval(90, 100, Found::FourPoint), 0, true, false, 0, 48_000);
    assert!(store.records()[0].touches_region(70, 90), "the four-point member's edge touches as before");
    let mut same = Store::default();
    same.union(interval(100, 120, Found::Veto), 0, true, false, 0, 48_000);
    same.union(interval(100, 105, Found::Dense), 0, true, false, 0, 48_000);
    assert!(same.records()[0].touches_region(80, 100), "a dense member starting at the same frame touches back");
}
