//! ADR 0059, Decision 1, "Safety controllers", for notes: a safety controller (CC 120 or 123) that
//! ends an owned note whose note-off is already queued for a later frame moves that note-off to its
//! own frame, ahead of it, in arrival order (each keeps its own arrival number). These tests pin the
//! delivered result and the operation bound of that move at the shared queue (the adapters' tests
//! pin what the plug-in receives). Pedal releases moved by CC 121, the panic and Stop, with the
//! delivery-time validation of queued pedal values that protects them, are tested in
//! `pedal_value_tests.rs`.

use super::delivery::{Class, Delivery, NATIVE_EVENTS};
use super::ledger::ENTRIES;
use super::tests::{cc, off, on};
use crate::event::Message;

/// Hands every queued event to the plug-in in one call of `frames`.
fn deliver(q: &mut Delivery, frames: u32) {
    q.prepare(frames);
    let _ = q.batch(frames);
    q.finish(true);
    q.carry();
}

/// The operation bound of one controller's supersession, O(E + Q + M log M), from what the test
/// seam counts (one unit per ledger slot visited, queued event visited, binary-search probe, swap,
/// ordering comparison and moved release): one pass over the ledger and the queue to find the
/// stale set (E + Q), the two binary searches for the boundary frame's bounds (at most
/// log2(Q) + 1 = 12 probes each), one
/// backward pass with at most one swap per event (2Q), the K moved releases (each keeps its own
/// arrival number), and the one ordering of the boundary frame's M events by arrival number (here
/// M = K, the moved releases alone). The standard library bounds its unstable sort's comparisons
/// by O(M log M) without stating the constant; 4 x M x ceil(log2 M) is a generous allowance, and
/// the measured figure is printed. Q is at most the native list (2,480), K and M here at most the
/// ledger (704, ceil(log2) = 10).
const PER_CONTROLLER: u64 = (ENTRIES + NATIVE_EVENTS + 24 + 2 * NATIVE_EVENTS + 4 * ENTRIES * 10 + ENTRIES) as u64;

/// 704 notes sound; their offs are queued at 192; then 96 CC 123 arrive at frames 95 down to 0, so
/// every controller ends the same notes again at an earlier frame. The plug-in gets every off once,
/// at frame 0, in arrival order (here also reservation order), ahead of the last controller; each other controller at its
/// own frame; nothing at 192. The counted operations stay within the per-controller bound, which
/// includes the K log K ordering term.
#[test]
fn descending_controllers_move_the_same_releases_within_an_n_log_n_operation_bound() {
    let mut q = Delivery::new(false);
    let key = |k: usize| (k % 128) as u8;
    for k in 0..ENTRIES {
        assert!(q.admit(0, &on(0, key(k), -1)));
    }
    deliver(&mut q, 256);
    for k in 0..ENTRIES {
        assert!(q.admit(192, &off(0, key(k), -1)));
    }
    let before = q.work();
    for f in (0..96u32).rev() {
        assert!(q.admit(f, &cc(0, 123, 0)));
    }
    let work = q.work() - before;
    eprintln!("supersession operations for 96 controllers: {work} (bound {})", 96 * PER_CONTROLLER);
    q.prepare(256);
    let items = q.items().to_vec();
    assert_eq!(items.len(), ENTRIES + 96);
    let (offs, controllers) = items.split_at(ENTRIES);
    let mut last_seq = 0;
    for (j, it) in offs.iter().enumerate() {
        let Class::Release(i) = it.class else { panic!("item {j} is {:?}", it.class) };
        let seq = q.ledger().get(i).unwrap().seq;
        assert!(seq > last_seq, "arrival order (here also reservation order) at item {j}");
        last_seq = seq;
        assert_eq!((it.offset, it.event.message), (0, Message::NoteOff { key: key(j), velocity: 0, id: crate::event::NoteId::NONE }), "off {j}");
    }
    let frames: Vec<u32> = controllers.iter().map(|it| it.offset).collect();
    assert_eq!(frames, (0..96).collect::<Vec<u32>>(), "each controller at its own frame, the offs ahead of the one at 0");
    assert!(controllers.iter().all(|it| it.event.message == Message::Control { cc: 123, value: 0 }));
    assert!(work <= 96 * PER_CONTROLLER, "supersession operations {work} exceed {} (96 controllers)", 96 * PER_CONTROLLER);
}
