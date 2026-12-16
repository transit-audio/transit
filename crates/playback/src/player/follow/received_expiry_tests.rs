#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Received-pulse following, gap 3 (D (d)3, B5, Q2, build condition 3): receipt expiry and delayed
//! delivery in the pure unit. Freshness is read from callback-entry receipts only, evaluated on a
//! poll as well as on a Clock; expiry keeps the running context and holds the anchor aside; the
//! first Clock after it is classified Restored (a continuous delayed delivery: same anchor, no
//! mark) or Broken (the known-break rule). A stopped or pending source never expires. Synthetic
//! streams; no test reads the host clock. The consumer's parts (Freewheel, the pending join itself,
//! the callback's own host-time readout: `callback_expiry_uses_receipts_even_with_a_stalled_worker`)
//! are F5's.
use super::received::{Base, Input, Observed, Omission, Outcome, Position, Received, StallEnd, Transport};

/// One tick at 120 BPM, in nanoseconds; the window's estimate of an exact stream is exactly this.
const T: u64 = 20_833_333;
/// Expiry at 120 BPM: 24 ticks of the estimate, written here (24 x 20,833,333 ns).
const LIMIT_120: u64 = 499_999_992;
const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000_000_000;

/// A source running at 120 BPM: `n` Clocks after a Start, stamp = receipt, every `T`. Returns the
/// follower and the newest stamp.
fn running(n: u64) -> (Received, u64) {
    let mut f = Received::open(None);
    f.apply(Input::Start);
    let mut t = 100 * SECOND;
    for _ in 0..n {
        t += T;
        let outcome = f.apply(Input::Clock { stamp_ns: t, receipt_ns: t });
        assert_eq!(outcome, Outcome::default(), "an ordinary Clock reported something");
    }
    (f, t)
}

fn unknown() -> Input {
    Input::Discontinuity { omission: Omission::Unknown, transport: Transport::Intact }
}

/// Silence while playing expires on a poll, with no further Clock: not at exactly the limit,
/// at one nanosecond past it. The reference and the observed transport are kept; the anchor is
/// held aside (unusable); nothing is marked. A second poll reports nothing new.
#[test]
fn silence_expires_while_playing_without_another_clock() {
    let (mut f, t) = running(30);
    assert_eq!(f.estimate(), Some(T as f64));
    let (reference, anchor) = (f.reference(), f.anchor());
    assert!(anchor.is_some());
    assert_eq!(f.apply(Input::Poll { now_receipt_ns: t + LIMIT_120 }), Outcome::default(), "expired at exactly the limit");
    let outcome = f.apply(Input::Poll { now_receipt_ns: t + LIMIT_120 + 1 });
    assert!(outcome.expired, "silence past the limit did not expire on a poll");
    assert_eq!((f.stalled(), f.observed(), f.reference(), f.anchor()), (true, Observed::Running, reference, None), "the stall");
    assert_eq!(f.apply(Input::Poll { now_receipt_ns: t + 10 * SECOND }), Outcome::default(), "a stall expired twice");
}

/// Both masters are ordinary: a source that is stopped (silent, or clocking while stopped), or
/// that has a Start or Continue pending, never expires however long the silence.
#[test]
fn no_expiry_while_stopped_or_pending_and_silent() {
    let hour = 3600 * SECOND;
    let (mut f, t) = running(10);
    f.apply(Input::Stop);
    let quiet = |f: &mut Received, now: u64, what: &str| {
        assert_eq!(f.apply(Input::Poll { now_receipt_ns: now }), Outcome::default(), "{what}: expired");
        assert!(!f.stalled(), "{what}: stalled");
    };
    quiet(&mut f, t + hour, "stopped and silent");
    f.apply(Input::Clock { stamp_ns: t + hour, receipt_ns: t + hour });
    quiet(&mut f, t + 2 * hour, "clocking while stopped");
    f.apply(Input::Start);
    quiet(&mut f, t + 3 * hour, "Start pending");
    f.apply(Input::Stop);
    f.apply(Input::Continue);
    quiet(&mut f, t + 4 * hour, "Continue pending");
    let late = f.apply(Input::Clock { stamp_ns: t + 5 * hour, receipt_ns: t + 5 * hour });
    assert_eq!(late, Outcome::default(), "the Continue's first Clock after an hour expired");
}

/// Expiry reads receipts, never event stamps: stamps on a base an hour behind the receipts, a stamp
/// jumping 10 s ahead and a stamp rollback (5000, 1000, 5042 ms) with continuous receipts and a
/// poll between never expire; continuous stamps with a receipt silence do.
#[test]
fn expiry_reads_receipts_never_stamps() {
    let hour = 3600 * SECOND;
    let mut f = Received::open(None);
    f.apply(Input::Start);
    let mut r = 2 * hour;
    for k in 0..240_u64 {
        r += T;
        let stamp_ns = match k {
            100 => r - hour + 10 * SECOND, // a jump ahead in event time
            200 => r - hour - 4 * SECOND,  // a rollback
            _ => r - hour,
        };
        assert_eq!(f.apply(Input::Clock { stamp_ns, receipt_ns: r }), Outcome::default(), "Clock {k}: stamps expired it");
        assert_eq!(f.apply(Input::Poll { now_receipt_ns: r + T / 2 }), Outcome::default(), "Clock {k}: a poll expired it");
    }
    assert!(f.anchor().is_some() && !f.reference().unwrap().origin.marked);
    assert!(f.apply(Input::Poll { now_receipt_ns: r + 13 * SECOND }).expired, "a receipt silence did not expire");
}

/// B5 and Q2: a delayed but complete burst. Delivery stops for 2 s (expiry fires on a poll), then
/// every Clock of those 2 s arrives at once with its own event stamp. The return is Restored: the
/// same anchor identity again (a pending join is serviced against it), no mark, and the count is
/// exact (one tick per Clock). A Song Position during the stall is kept and applied at the return.
#[test]
fn a_delayed_complete_burst_restores_the_anchor_for_a_pending_join() {
    let (mut f, mut t) = running(30);
    let anchor = f.anchor();
    let silent_until = t + 2 * SECOND;
    assert!(f.apply(Input::Poll { now_receipt_ns: t + 600 * MS }).expired);
    let burst = 2 * SECOND / T;
    for k in 0..burst {
        t += T;
        let outcome = f.apply(Input::Clock { stamp_ns: t, receipt_ns: silent_until });
        let want = if k == 0 { Some(StallEnd::Restored) } else { None };
        assert_eq!(outcome.stall_end, want, "burst Clock {k}");
        assert_eq!(f.anchor(), anchor, "burst Clock {k}: the anchor was not restored");
    }
    let reference = f.reference().unwrap();
    assert_eq!((reference.newest(), reference.origin.marked), (29 + burst, false), "the delayed burst");
    // With a running Song Position admitted during the stall: kept, unmarked, applied at the return.
    let (mut f, t) = running(30);
    assert!(f.apply(Input::Poll { now_receipt_ns: t + 600 * MS }).expired);
    f.apply(Input::SongPosition(64));
    assert_eq!(f.pending_origin(), Some(Position { base: Base::Source, tick: 384, marked: false }));
    let outcome = f.apply(Input::Clock { stamp_ns: t + T, receipt_ns: t + 2 * SECOND });
    assert_eq!(outcome.stall_end, Some(StallEnd::Restored));
    assert_eq!((f.reference().unwrap().newest(), f.reference().unwrap().origin.marked), (384, false));
    assert!(f.anchor().is_some());
}

/// A return that does not qualify is a known break (Q3: the anchor ended, the mark set, the window
/// restarted), and the received count goes on by one per Clock: a genuine silence (the event stamps
/// show the gap), a rolled-back return stamp, and, READING "contiguous ordinals" literally, an exact
/// omission during the stall; and an Unknown during it.
#[test]
fn a_genuine_silence_returns_as_a_known_break() {
    let cases: [(&str, Option<Input>, u64); 4] = [
        ("a genuine silence", None, 2 * SECOND),
        ("a rolled-back return stamp", None, 0),
        ("Known(2) during the stall", Some(Input::Discontinuity { omission: Omission::Known(2), transport: Transport::Intact }), T),
        ("Unknown during the stall", Some(unknown()), T),
    ];
    for (name, during, step) in cases {
        let (mut f, t) = running(30);
        assert!(f.apply(Input::Poll { now_receipt_ns: t + 13 * SECOND }).expired, "{name}");
        let omitted = match during {
            Some(input) => {
                assert_eq!(f.apply(input).stall_end, None, "{name}: an input during the stall ended it");
                u64::from(matches!(input, Input::Discontinuity { omission: Omission::Known(_), .. })) * 2
            }
            None => 0,
        };
        let stamp = if step == 0 { t - MS } else { t + step };
        let outcome = f.apply(Input::Clock { stamp_ns: stamp, receipt_ns: t + 14 * SECOND });
        assert_eq!(outcome.stall_end, Some(StallEnd::Broken), "{name}");
        let reference = f.reference().unwrap();
        assert_eq!((f.anchor(), reference.origin.marked, f.estimate()), (None, true, None), "{name}: the known break");
        assert_eq!(reference.newest(), 30 + omitted, "{name}: the count");
        assert!(!f.stalled(), "{name}");
    }
}

/// Start, Stop and a reopen end a stall by instruction (the running context it kept is gone by
/// the instruction); Continue and a Song Position while running do not end it.
#[test]
fn start_stop_and_reopen_end_a_stall() {
    for input in [Input::Start, Input::Stop, Input::Reopen { provisional_ns_per_tick: None }] {
        let (mut f, t) = running(30);
        assert!(f.apply(Input::Poll { now_receipt_ns: t + SECOND }).expired);
        assert_eq!(f.apply(Input::Continue).stall_end, None, "{input:?}: Continue ended the stall");
        assert_eq!(f.apply(Input::SongPosition(3)).stall_end, None, "{input:?}: a Song Position ended the stall");
        assert_eq!(f.apply(input).stall_end, Some(StallEnd::Instruction), "{input:?}");
        assert!(!f.stalled(), "{input:?}");
    }
    // A Stop during the stall retains as ever (the Song Position's address, reading 4).
    let (mut f, t) = running(30);
    f.apply(Input::Poll { now_receipt_ns: t + SECOND });
    f.apply(Input::SongPosition(16));
    f.apply(Input::Stop);
    assert_eq!(f.retained(), Some(Position { base: Base::Source, tick: 96, marked: false }));
}

/// D (d)3 PROPOSED: a remembered or saved-map period seeds the rendered rate only, never the
/// expiry. Provisional 1000 BPM (2.5 ms per tick) and a source at 5 BPM (500 ms per tick) with a
/// poll 499 ms after each Clock: no Clock expires (before an estimate the cold expiry is one beat
/// at 5 BPM, 12 s; after it, 24 measured ticks).
#[test]
fn a_stale_fast_seed_does_not_expire_every_slow_clock() {
    let slow = 500 * MS;
    let mut f = Received::open(Some(2_500_000));
    assert_eq!(f.held_period(), Some(2_500_000.0));
    f.apply(Input::Start);
    let mut t = 100 * SECOND;
    for k in 0..20 {
        t += slow;
        assert!(!f.apply(Input::Clock { stamp_ns: t, receipt_ns: t }).expired, "Clock {k} expired");
        assert!(!f.apply(Input::Poll { now_receipt_ns: t + slow - MS }).expired, "a poll after Clock {k} expired");
    }
    assert_eq!(f.estimate(), Some(slow as f64));
}
