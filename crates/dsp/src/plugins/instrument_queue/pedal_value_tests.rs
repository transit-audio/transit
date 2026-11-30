//! ADR 0059, Decision 1, "Pedals", at the shared hosted queue: queued pedal value changes are
//! validated at delivery, and pedal releases move at CC 121, the panic and Stop. These tests pin
//! what the queue hands (the adapters' tests pin what the plug-in receives): identity through entry
//! reuse, the projection of a batch, slot recovery and the discard count, a failed or skipped call,
//! the token pool's bound and the operation bound.

use super::delivery::{Class, Delivery, Item, ORDINARY};
use super::ledger::ENTRIES;
use super::pedal_values::TOKENS;
use super::tests::{cc, off, on};
use crate::event::Message;

/// One call of `frames` that succeeds: what it hands.
fn call(q: &mut Delivery, frames: u32) -> Vec<Item> {
    q.prepare(frames);
    let handed = q.batch(frames).to_vec();
    q.finish(true);
    q.carry();
    handed
}

/// The pedal values (CC 64) among `items`, as (offset, value).
fn values(items: &[Item]) -> Vec<(u32, u8)> {
    items
        .iter()
        .filter_map(|it| match it.event.message {
            Message::Control { cc: 64, value } => Some((it.offset, value)),
            _ => None,
        })
        .collect()
}

fn ok(q: &Delivery) {
    if let Err(e) = q.check_invariants() {
        panic!("invariants: {e}");
    }
}

/// A value queued under A, whose release a first sub-call delivers (A's entry freed), is still A's
/// after B reuses that entry: B open, or B already releasing. The value is discarded either way,
/// and an up-class value of A is discarded while B is active.
#[test]
fn a_stale_value_keeps_its_identity_after_its_entry_is_reused() {
    for b_releases in [false, true] {
        for down in [true, false] {
            let mut q = Delivery::new(false);
            assert!(q.admit(0, &cc(0, 64, 127)));
            let _ = call(&mut q, 256);
            let a = q.ledger().iter().next().map(|(i, _)| i).unwrap();
            if down {
                assert!(q.admit(200, &cc(0, 64, 100)), "A's down value at 200");
                assert!(q.admit(50, &cc(0, 64, 0)), "A's release at 50");
            } else {
                assert!(q.admit(50, &cc(0, 64, 0)), "A's release at 50");
                assert!(q.admit(200, &cc(0, 64, 30)), "A's up value at 200");
            }
            q.prepare(256);
            let first = q.batch(100).to_vec();
            assert_eq!(values(&first), vec![(50, 0)], "the first sub-call hands A's release");
            q.finish(true);
            assert!(q.ledger().get(a).is_none(), "A's entry is freed");
            assert!(q.admit(150, &cc(0, 64, 127)), "B");
            let b = q.ledger().iter().next().map(|(i, _)| i).unwrap();
            assert_eq!(b, a, "B reuses A's entry");
            if b_releases {
                assert!(q.admit(160, &cc(0, 64, 0)), "B's release at 160");
            }
            let second = q.batch(256).to_vec();
            let want = if b_releases { vec![(150, 127), (160, 0)] } else { vec![(150, 127)] };
            let what = format!("B releasing {b_releases}, A's value down {down}");
            if !down && b_releases {
                // B has ended at A's value's position: no other reservation is active, so A's up
                // value is handed.
                assert_eq!(values(&second), vec![(150, 127), (160, 0), (200, 30)], "{what}");
            } else {
                assert_eq!(values(&second), want, "{what}: A's value is discarded");
            }
            q.finish(true);
            q.carry();
            let discarded = u64::from(!(!down && b_releases));
            assert_eq!(q.discarded(), discarded, "{what}: counted once");
            assert_eq!(q.ordinary(), 0, "{what}: its slot is back");
            ok(&q);
        }
    }
}

/// A batch is checked against a projection, not the ledger at its start: a start and a release
/// earlier in the same batch count at the value's position. Press, values, release and values in
/// one batch: every value inside the interval is handed, the down value after the release is not.
#[test]
fn a_batch_projects_its_own_starts_and_releases() {
    let mut q = Delivery::new(false);
    for (o, v) in [(0, 127), (1, 90), (2, 100), (3, 0), (4, 20)] {
        assert!(q.admit(o, &cc(0, 64, v)));
    }
    let handed = call(&mut q, 8);
    assert_eq!(values(&handed), vec![(0, 127), (1, 90), (2, 100), (3, 0), (4, 20)]);
    assert_eq!(q.discarded(), 0);
    // A down value admitted while the press was open, queued after its release (out of time order):
    // outside the interval in delivery order, discarded.
    let mut q = Delivery::new(false);
    assert!(q.admit(0, &cc(0, 64, 127)));
    assert!(q.admit(6, &cc(0, 64, 90)));
    assert!(q.admit(3, &cc(0, 64, 0)));
    let handed = call(&mut q, 8);
    assert_eq!(values(&handed), vec![(0, 127), (3, 0)]);
    assert_eq!(q.discarded(), 1);
    ok(&q);
}

/// Hundreds of discarded values return every ordinary slot and are counted once each: after the
/// panic revokes A's 500 queued down values, the next call discards them all, and the whole
/// ordinary allowance is free again (1,024 admitted, the next refused).
#[test]
fn discarded_values_return_their_slots_and_are_counted_once() {
    let mut q = Delivery::new(false);
    assert!(q.admit(0, &cc(0, 64, 127)));
    let _ = call(&mut q, 256);
    for k in 0..500u32 {
        assert!(q.admit(10 + k % 200, &cc(0, 64, 64 + (k % 60) as u8)));
    }
    assert_eq!(q.ordinary(), 500);
    q.all_notes_off();
    ok(&q);
    let handed = call(&mut q, 256);
    assert_eq!(values(&handed), vec![(0, 0)], "only A's release, at the boundary");
    assert_eq!(q.discarded(), 500);
    assert_eq!(q.ordinary(), 0);
    assert_eq!(q.values().tokens_in_use(), 0, "A's token is back in the pool");
    ok(&q);
    for k in 0..ORDINARY {
        assert!(q.admit(0, &cc(0, 1, (k % 128) as u8)), "ordinary event {k}");
    }
    assert!(!q.admit(0, &cc(0, 1, 0)), "the allowance is full again at 1,024");
    let _ = call(&mut q, 256);
    assert_eq!(q.discarded(), 500, "no event counted twice");
}

/// A failed call commits nothing projected: the entries it handed owe their releases (Decision 2),
/// the active counts equal a recount, and every owed release is delivered by the next call. A batch
/// prepared for a call that is then never made (a refused start: carry without finish) commits
/// nothing either: the next call hands what it would have handed.
#[test]
fn a_failed_or_unmade_call_commits_nothing_projected() {
    let mut q = Delivery::new(false);
    assert!(q.admit(0, &cc(0, 64, 127)));
    let _ = call(&mut q, 16);
    for (o, v) in [(2, 0), (3, 30), (4, 127), (5, 100)] {
        assert!(q.admit(o, &cc(0, 64, v)));
    }
    q.prepare(16);
    let handed = q.batch(16).to_vec();
    assert_eq!(values(&handed), vec![(2, 0), (3, 30), (4, 127), (5, 100)], "A's release, its up value, B and B's value");
    q.finish(false);
    q.carry();
    ok(&q);
    assert_eq!(q.ledger().outstanding(), 2, "A and B still owned");
    assert_eq!(q.owed(), 2, "A's release is owed again and B's is owed");
    let handed = call(&mut q, 16);
    assert_eq!(values(&handed), vec![(0, 0), (0, 0)], "both owed releases");
    assert_eq!(q.ledger().outstanding(), 0);
    ok(&q);

    // The unmade call: compared with the same queue carried without the batch (a skipped call).
    let mut q = Delivery::new(false);
    assert!(q.admit(0, &cc(0, 64, 127)));
    let _ = call(&mut q, 16);
    for (o, v) in [(9, 100), (3, 0), (4, 127), (6, 90)] {
        assert!(q.admit(o, &cc(0, 64, v)));
    }
    let mut fresh = q.clone();
    q.prepare(16);
    let batched = q.batch(16).to_vec();
    assert_eq!(values(&batched), vec![(3, 0), (4, 127), (6, 90)], "that batch would discard A's value at 9");
    q.carry();
    fresh.carry();
    ok(&q);
    let again = call(&mut q, 16);
    let want = call(&mut fresh, 16);
    assert_eq!(again, want, "the unmade call committed nothing");
    assert_eq!(values(&want), vec![(0, 100), (0, 0), (0, 127), (0, 90)], "carried in arrival order: A's value before its release");
    assert_eq!((q.discarded(), q.ordinary()), (0, 0));
}

/// The token pool never runs out. 703 reservations keep their tokens (their values handed, their
/// releases waiting) while 1,024 queued values each hold the token of a reservation that has ended:
/// 1,727 tokens in use, nothing refused. A press then takes the last entry, and its first attempted
/// tied value takes the last token before the full allowance refuses the value: all 1,728 in use,
/// which is safe, since every entry now has its token and no ordinary slot is left for a value that
/// could need another. After delivery every token is back.
#[test]
fn the_token_pool_holds_every_reservation_and_every_retained_value() {
    let mut q = Delivery::new(false);
    q.prepare(u32::MAX);
    let far = u32::MAX - 1;
    let mut t = 0u32;
    // 703 reservations on CC 64 of channel 0: a press and its value, handed; its release waits.
    for k in 0..ENTRIES - 1 {
        assert!(q.admit(t, &cc(0, 64, 127)), "press {k}");
        assert!(q.admit(t, &cc(0, 64, 100)), "value {k}");
        assert!(q.admit(far, &cc(0, 64, 0)), "release {k}");
        let _ = q.batch(t + 1).to_vec();
        q.finish(true);
        t += 1;
    }
    // 1,024 reservations on CC 66 through the last entry: a press, its value at the far frame, its
    // release, handed: the reservation ends while its value stays queued.
    for k in 0..ORDINARY {
        assert!(q.admit(t, &cc(0, 66, 127)), "press {k}");
        assert!(q.admit(far, &cc(0, 66, 100)), "value {k}");
        assert!(q.admit(t, &cc(0, 66, 0)), "release {k}");
        let _ = q.batch(t + 1).to_vec();
        q.finish(true);
        t += 1;
    }
    assert_eq!(q.ledger().outstanding(), ENTRIES - 1);
    assert_eq!(q.ordinary(), ORDINARY, "1,024 values retained");
    assert_eq!(q.values().tokens_in_use(), TOKENS - 1);
    assert_eq!(q.refusals.starts + q.refusals.ordinary, 0, "nothing refused");
    ok(&q);
    assert!(q.admit(t, &cc(0, 67, 127)), "a press into the last entry");
    assert!(!q.admit(t, &cc(0, 67, 100)), "its value is refused at the full allowance");
    assert_eq!(q.refusals.ordinary, 1);
    assert_eq!(q.values().tokens_in_use(), TOKENS, "the refused value's tie took the last token");
    ok(&q);
    assert!(q.admit(far, &cc(0, 67, 0)), "that press's release");
    let handed = q.batch(u32::MAX).to_vec();
    assert_eq!(handed.iter().filter(|it| matches!(it.class, Class::Value(_))).count(), 0, "no retained value is handed");
    assert_eq!(handed.len(), ENTRIES + 1, "the 703 releases, the last press and its release");
    q.finish(true);
    assert_eq!(q.discarded(), ORDINARY as u64);
    assert_eq!((q.ledger().outstanding(), q.ordinary()), (0, 0));
    assert_eq!(q.values().tokens_in_use(), 0, "every token back");
    ok(&q);
}

/// The operation bound with many release-bearing sub-calls and retained values: 256 notes and one
/// pedal sound; 256 note-offs at frames 0 to 255 and 256 values of the held pedal at 256 to 511
/// are delivered in 512 one-frame sub-calls. Every value is handed. The validation work, an
/// instrumented visit count on the path of batches that complete (the scan for each batch's end, the
/// projection's fixed setup, each batch item visited and settled), is at most 3 per queued event
/// plus 3 per sub-call: no rescan of the retained values after a sub-call. Not counted: the fixed
/// passes over the 704 entries at the panic and Stop (revocation) and at a processing error
/// (recount), and the sort that puts back a batch abandoned without `finish`.
#[test]
fn validation_work_is_bounded_per_event_and_sub_call() {
    let mut q = Delivery::new(false);
    for k in 0..256u32 {
        assert!(q.admit(0, &on(0, (k % 128) as u8, k as i32)));
    }
    assert!(q.admit(0, &cc(0, 64, 127)));
    let _ = call(&mut q, 512);
    for k in 0..256u32 {
        assert!(q.admit(k, &off(0, (k % 128) as u8, k as i32)));
    }
    for k in 0..256u32 {
        assert!(q.admit(256 + k, &cc(0, 64, 64 + (k % 64) as u8)));
    }
    let before = q.checks();
    q.prepare(512);
    let mut values_handed = 0;
    for f in 0..512u32 {
        values_handed += q.batch(f + 1).iter().filter(|it| matches!(it.class, Class::Value(_))).count();
        q.finish(true);
    }
    q.carry();
    let work = q.checks() - before;
    let bound = 3 * 512 + 3 * 512;
    eprintln!("validation operations: {work} (bound {bound})");
    assert_eq!(values_handed, 256, "every value of the held pedal is handed");
    assert_eq!(q.discarded(), 0);
    assert!(work <= bound, "validation operations {work} exceed {bound}");
    ok(&q);
}

/// CC 121 moves an already-queued pedal release of its channel to its frame, ahead of it, keeping
/// the release's payload and arrival number; a release queued at or before the controller's frame
/// stays; another channel's is untouched. A press queued for a later frame keeps its start, and the
/// inherited `Ledger::imply` closes it with an implied release at the press's own frame (150).
#[test]
fn cc_121_moves_its_channels_queued_pedal_releases() {
    let mut q = Delivery::new(false);
    for (ch, n) in [(0u8, 64u8), (0, 66), (1, 64)] {
        assert!(q.admit(0, &cc(ch, n, 127)));
    }
    let _ = call(&mut q, 256);
    assert!(q.admit(200, &cc(0, 64, 30)), "CC 64's release, value 30");
    assert!(q.admit(40, &cc(0, 66, 0)), "CC 66's release, before the controller");
    assert!(q.admit(200, &cc(1, 64, 0)), "channel 1's release");
    assert!(q.admit(150, &cc(0, 67, 127)), "a press after the controller's frame");
    let seq = |q: &Delivery, ch: u8, n: u8| {
        q.items()
            .iter()
            .find(|it| it.event.channel == ch && it.event.message == Message::Control { cc: n, value: if n == 64 && ch == 0 { 30 } else { 0 } })
            .map(|it| it.seq)
    };
    let moved_seq = seq(&q, 0, 64);
    assert!(q.admit(100, &cc(0, 121, 0)));
    let handed = call(&mut q, 256);
    let got: Vec<(u32, u8, u8, u8)> = handed
        .iter()
        .filter_map(|it| match it.event.message {
            Message::Control { cc: n, value } => Some((it.offset, it.event.channel, n, value)),
            _ => None,
        })
        .collect();
    assert_eq!(
        got,
        vec![(40, 0, 66, 0), (100, 0, 64, 30), (100, 0, 121, 0), (150, 0, 67, 127), (150, 0, 67, 0), (200, 1, 64, 0)],
        "CC 64's release moved to 100 ahead of the controller; CC 66's stays at 40; channel 1's at 200; the later press, closed at its own frame"
    );
    let moved = handed.iter().find(|it| it.event.message == Message::Control { cc: 64, value: 30 }).map(|it| it.seq);
    assert_eq!(moved, moved_seq, "the same item, its own arrival number");
    ok(&q);
}
