//! The omission notice (#614, the bounded C3 design; the maintainer's concession of 2026-12-14:
//! "Accept explicitly reported automation omissions ... These are deliberate product limitations,
//! not permission for silent data loss"): when the mix omits a stretch it could not prove was
//! heard, the status line says so once per pass and per reason; a proven discard (output a Stop or
//! a Locate discarded) is correctly unwritten and says nothing. The counts come through the test
//! seam, as a Player's would.

use super::stamps_tests::{move_to, report, stamped_pass};
use super::*;
use crate::automation::stamps::{UNCONFIRMED_NOTE, UNROUTED_NOTE, UNSETTLED_NOTE};
use transit_mix::{SourceOrd, StampKind, StampLane, WriteOmissions, WriteStamp};

fn status(t: &T) -> Option<String> {
    t.app.status.message().map(|m| m.text.clone())
}

/// One count of `reason` (0 unconfirmed, 1 unsettled, 2 unrouted) raised by `by`.
fn raise(t: &mut T, reason: usize, by: u64) {
    let o = &mut t.app.auto.stamps.seam_omissions;
    match reason {
        0 => o.unconfirmed += by,
        1 => o.unsettled += by,
        _ => o.unrouted += by,
    }
}

/// Each reason says its own line once per pass: a second omission of the same reason in the pass
/// says nothing more; the next pass says it again.
/// Negative control: in `stamps::receive`, the per-reason said flags not kept (the line is set
/// again within the pass).
#[test]
fn each_omission_reason_is_said_once_per_pass() {
    for (reason, note) in [(0, UNCONFIRMED_NOTE), (1, UNSETTLED_NOTE), (2, UNROUTED_NOTE)] {
        let mut t = T::new();
        let a = stamped_pass(&mut t, 0);
        let s1 = move_to(&mut t, a, -6.0);
        report(&mut t, a, s1, 10_000);
        assert_eq!(status(&t), None, "nothing omitted yet");
        raise(&mut t, reason, 1);
        t.held(1);
        assert_eq!(status(&t).as_deref(), Some(note), "reason {reason}");
        t.app.status.set("something else");
        raise(&mut t, reason, 2);
        t.held(3);
        assert_eq!(status(&t).as_deref(), Some("something else"), "reason {reason}: once per pass");
        // A new pass: Stop, then Play again.
        t.key("Space");
        t.frames(20);
        t.key("Space");
        t.frames(2);
        t.app.status.set("next pass");
        raise(&mut t, reason, 1);
        move_to(&mut t, a, -9.0);
        assert_eq!(status(&t).as_deref(), Some(note), "reason {reason}: said again in the next pass");
    }
}

/// Counts that rose before the pass began say nothing (they are another pass's); unheard reports of a
/// proven discard (no count rises) say nothing and write no point.
/// Negative control: the pass's base counts not taken at its start (the earlier count is announced).
#[test]
fn a_proven_discard_and_an_earlier_pass_say_nothing() {
    let mut t = T::new();
    t.app.auto.stamps.seam_omissions = WriteOmissions { unconfirmed: 3, unsettled: 4, unrouted: 5 };
    let a = stamped_pass(&mut t, 0);
    let s1 = move_to(&mut t, a, -6.0);
    report(&mut t, a, s1, 10_000);
    let s2 = move_to(&mut t, a, -9.0);
    let x = WriteStamp { unheard: true, ..WriteStamp::new(StampKind::Applied, s2, a, StampLane::Volume, 20_000, SourceOrd::new(20_000)) };
    t.app.auto.stamps.deliver_hand(x);
    t.held(3);
    assert_eq!(status(&t), None, "nothing said");
    assert_eq!(t.points(a, &AutoParam::Volume), vec![(10_000, -6.0)], "the unheard report writes no point");
}
