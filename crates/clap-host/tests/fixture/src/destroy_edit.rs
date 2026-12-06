//! `CMD:gui-destroy-edit:<gain>` (issue #153): the next `gui.destroy` "edits" the gain to
//! `<gain>` as the GUI goes, as a GUI that commits a pending change when it closes does. A CLAP
//! plug-in reports a GUI edit as an output event of a block, so `destroy` hands the value to the
//! audio side and waits until a block reported it and the host queued it: the edit reaches the
//! host's queue while the GUI is being destroyed.
//!
//! The handshake keeps the GUI's thread and the processing thread from ever holding the plug-in's
//! state (`Fx`) at the same time. Every step is an atomic of this module:
//! - armed (`arm`, by the state load): blocks skip without touching `Fx`, since the GUI's thread
//!   may be in a GUI call (the close) that holds it;
//! - pending: `destroy` has released every `Fx` borrow and waits, touching only these atomics;
//!   the next block (reporting) runs with `Fx` and reports the value;
//! - reported: that block's `process` has returned (the host then queues its output events
//!   before its own process call returns); the next block only acknowledges this (queued) and
//!   skips, without touching `Fx`;
//! - queued: `destroy` returns and the host goes on with the reopen, which holds `Fx` in GUI
//!   calls; blocks skip until `destroy` set idle again. The test runs no block from the
//!   acknowledging one until the reopen has finished.
//!
//! The wait in `destroy` has a stall bound that aborts the test process: it never returns, and
//! never resets the stage, before QUEUED, since another thread may still hold the plug-in's state.

use super::*;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

const IDLE: u8 = 0;
/// A value is armed for the next `destroy`.
const ARMED: u8 = 1;
/// `destroy` released the plug-in's state and waits.
const PENDING: u8 = 2;
/// A block is reporting the value.
const REPORTING: u8 = 3;
/// That block's `process` returned.
const REPORTED: u8 = 4;
/// The next block began: the host has queued the edit.
const QUEUED: u8 = 5;

static STAGE: AtomicU8 = AtomicU8::new(IDLE);
static VALUE: AtomicU64 = AtomicU64::new(0);

/// What a block does under the handshake.
pub enum Block {
    /// Processes as usual.
    Normal,
    /// Processes as usual and reports this gain.
    Report(f64),
    /// Returns at once without touching the plug-in's state.
    Skip,
}

/// From the state load: the next `destroy` edits the gain to `gain`.
pub fn arm(gain: f64) {
    VALUE.store(gain.to_bits(), Ordering::SeqCst);
    STAGE.store(ARMED, Ordering::SeqCst);
}

/// In `gui.destroy`, after its last use of the plug-in's state: hands the armed value to the
/// audio side and waits until the host has queued it. Nothing when none is armed.
pub fn during_destroy() {
    if STAGE.compare_exchange(ARMED, PENDING, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    // timing: stall-bound the test's processing thread runs blocks until the edit is queued
    // The stall bound aborts the test process without releasing exclusion; only QUEUED permits destruction to return.
    loop {
        if STAGE.load(Ordering::SeqCst) == QUEUED {
            STAGE.store(IDLE, Ordering::SeqCst);
            return;
        }
        if std::time::Instant::now() >= deadline {
            std::process::abort();
        }
        std::thread::yield_now();
    }
}

/// At the start of `process`, before it touches the plug-in's state.
pub fn at_block_start() -> Block {
    match STAGE.load(Ordering::SeqCst) {
        IDLE => Block::Normal,
        PENDING if STAGE.compare_exchange(PENDING, REPORTING, Ordering::SeqCst, Ordering::SeqCst).is_ok() => {
            Block::Report(f64::from_bits(VALUE.load(Ordering::SeqCst)))
        }
        REPORTED => {
            // The acknowledgment: the reporting block's process returned and the host queued its
            // output before this block could begin.
            let _ = STAGE.compare_exchange(REPORTED, QUEUED, Ordering::SeqCst, Ordering::SeqCst);
            Block::Skip
        }
        _ => Block::Skip,
    }
}

/// After the reporting block's `process` body returned (no borrow of the plug-in's state left).
pub fn reported() {
    let _ = STAGE.compare_exchange(REPORTING, REPORTED, Ordering::SeqCst, Ordering::SeqCst);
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
