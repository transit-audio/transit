//! Tests of [`crate::testing::stall`] (here, not in that module: two host crates include
//! `testing.rs` by path for its allocation probe, and would run them too).
#![allow(clippy::panic)]

use crate::testing::stall::*;
use std::time::Duration;

fn message(f: impl FnOnce() + std::panic::UnwindSafe) -> String {
    match std::panic::catch_unwind(f) {
        Ok(()) => panic!("the wait must fail"),
        Err(payload) => payload.downcast_ref::<String>().cloned().unwrap_or_default(),
    }
}

#[test]
fn a_wait_that_never_comes_true_fails_at_the_injected_bound_naming_what_it_waited_for() {
    let text = message(|| with_bound(Duration::from_millis(20), || until("the stuck worker's state", || false)));
    assert!(text.starts_with("stalled: the stuck worker's state"), "{text}");
    let (_send, rx) = std::sync::mpsc::channel::<()>();
    let text = message(move || with_bound(Duration::from_millis(20), || recv(&rx, "a reply that never comes")));
    assert!(text.starts_with("stalled: a reply that never comes"), "{text}");
}

#[test]
fn a_wait_that_comes_true_returns_and_the_injected_bound_is_restored() {
    let mut polls = 0;
    until("the third poll", || {
        polls += 1;
        polls == 3
    });
    assert_eq!(polls, 3);
    let (send, rx) = std::sync::mpsc::channel();
    send.send(7).ok();
    assert_eq!(recv(&rx, "a sent value"), 7);
    let outer = bound();
    let inner = std::panic::catch_unwind(|| with_bound(Duration::from_millis(5), || panic!("inside"))).is_err();
    assert!(inner);
    assert_eq!(bound(), outer, "restored after a panic inside");
    assert_eq!(with_bound(Duration::from_millis(5), bound), Duration::from_millis(5));
}
