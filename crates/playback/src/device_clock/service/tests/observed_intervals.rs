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
