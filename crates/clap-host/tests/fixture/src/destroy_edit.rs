//! `CMD:gui-destroy-edit:<gain>` (issue #153): the next `gui.destroy` "edits" the gain to
//! `<gain>` as the GUI goes, as a GUI that commits a pending change when it closes does. A CLAP
//! plug-in reports a GUI edit as an output event of a block, so `destroy` hands the value to the
//! audio side and waits until one block reported it and the next block began (the host queues a
//! block's output events when its `process` returns): the edit reaches the host's queue while
//! the GUI is being destroyed. The wait is a forced handshake with the thread that processes,
//! which the test drives; it gives up after a stall bound, which only ends a broken test.

use super::*;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

const IDLE: u8 = 0;
/// `destroy` handed a value over.
const PENDING: u8 = 1;
/// A block reported it.
const REPORTED: u8 = 2;
/// The next block began: the host has queued the edit.
const QUEUED: u8 = 3;

static STAGE: AtomicU8 = AtomicU8::new(IDLE);
static VALUE: AtomicU64 = AtomicU64::new(0);

/// In `gui.destroy`: hands `gain` to the audio side and waits until the host has queued it.
pub fn during_destroy(gain: f64) {
    VALUE.store(gain.to_bits(), Ordering::SeqCst);
    STAGE.store(PENDING, Ordering::SeqCst);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    // timing: stall-bound the test's processing thread runs blocks until the edit is queued; 10 s only ends a broken test
    while STAGE.load(Ordering::SeqCst) != QUEUED && std::time::Instant::now() < deadline {
        std::thread::yield_now();
    }
    STAGE.store(IDLE, Ordering::SeqCst);
}

/// At the start of `process`: the gain this block reports, when `destroy` handed one over.
pub fn take_for_block() -> Option<f64> {
    if STAGE.compare_exchange(REPORTED, QUEUED, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
        return None;
    }
    STAGE.compare_exchange(PENDING, REPORTED, Ordering::SeqCst, Ordering::SeqCst).is_ok().then(|| f64::from_bits(VALUE.load(Ordering::SeqCst)))
}

/// Reports `gain` as a parameter value output event of the block `pr` (param 7).
pub fn report(pr: &clap_process, gain: f64) {
    let e = clap_event_param_value {
        header: clap_event_header {
            size: std::mem::size_of::<clap_event_param_value>() as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_PARAM_VALUE,
            flags: 0,
        },
        param_id: 7,
        cookie: std::ptr::null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value: gain,
    };
    // SAFETY: the host's output event list of this `process` call, valid for the call.
    let out = unsafe { &*pr.out_events };
    // SAFETY: as above; the event lives on this frame for the call.
    assert!(unsafe { (out.try_push.unwrap())(pr.out_events, &e.header) });
}
