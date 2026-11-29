//! ADR 0059, Decision 1, "Safety controllers": a safety controller that ends an owned note or press
//! whose release is already queued for a later frame moves that release to its own frame, ahead of
//! it, oldest reservation first. These tests pin the delivered result and the cost bound of that
//! move at the shared queue (the adapters' tests pin what the plug-in receives).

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

/// The cost bound of one controller's supersession: one pass over the ledger and a bounded number
/// of passes over the queue (the one ordering of the stale set is counted once per entry).
const PER_CONTROLLER: u64 = (ENTRIES + 3 * NATIVE_EVENTS) as u64;

/// 704 notes sound; their offs are queued at 192; then 96 CC 123 arrive at frames 95 down to 0, so
/// every controller ends the same notes again at an earlier frame. The plug-in gets every off once,
/// at frame 0, oldest reservation first, ahead of the last controller; each other controller at its
/// own frame; nothing at 192. The work stays within the per-controller bound.
#[test]
fn descending_controllers_move_the_same_releases_in_bounded_work() {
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
    eprintln!("supersession work for 96 controllers: {work}");
    q.prepare(256);
    let items = q.items().to_vec();
    assert_eq!(items.len(), ENTRIES + 96);
    let (offs, controllers) = items.split_at(ENTRIES);
    let mut last_seq = 0;
    for (j, it) in offs.iter().enumerate() {
        let Class::Release(i) = it.class else { panic!("item {j} is {:?}", it.class) };
        let seq = q.ledger().get(i).unwrap().seq;
        assert!(seq > last_seq, "oldest reservation first at item {j}");
        last_seq = seq;
        assert_eq!((it.offset, it.event.message), (0, Message::NoteOff { key: key(j), velocity: 0, id: crate::event::NoteId::NONE }), "off {j}");
    }
    let frames: Vec<u32> = controllers.iter().map(|it| it.offset).collect();
    assert_eq!(frames, (0..96).collect::<Vec<u32>>(), "each controller at its own frame, the offs ahead of the one at 0");
    assert!(controllers.iter().all(|it| it.event.message == Message::Control { cc: 123, value: 0 }));
    assert!(work <= 96 * PER_CONTROLLER, "supersession work {work} exceeds {} (96 controllers)", 96 * PER_CONTROLLER);
}
