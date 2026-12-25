//! What a strip holds between blocks: its complete state, its retained panic payloads, and the
//! watchdog the tests use to tell a held strip from a hung one.

#[allow(dead_code)] // The shared rig carries helpers this binary does not use.
#[path = "../common/mod.rs"]
mod common;

mod sched_watchdog;
mod strip_panics_order;
mod strip_state_completeness;
