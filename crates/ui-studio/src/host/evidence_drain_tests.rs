//! ADR 0043 section 5 (installment 1d): the host drain reads the Player's receipts, then drains the
//! application evidence and applies it to the ledger, and only then retires the receipts' facts. On
//! the device-free Player (whose callback publishes evidence from every open) a running Locate's
//! record therefore resolves its live operation in the very drain that retires it; the start's record
//! matches no tracked position operation; nothing is refused.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::testing::{DeviceFree, device_free_app};
use serde_json::json;

fn steps(app: &mut DeviceFree, n: usize) {
    for _ in 0..n {
        app.step();
    }
}

#[test]
fn a_running_locates_evidence_resolves_it_in_the_drain_that_retires_it() {
    let mut d = device_free_app();
    steps(&mut d, 3);
    d.app.run("transport.play", json!({})).unwrap();
    steps(&mut d, 10);
    assert!(d.app.is_playing(), "{}", d.app.status);
    let started = d.app.admission.evidence_report;
    assert!(started.unmatched >= 1 && started.resolved == 0, "the start's record tracks no position operation: {started:?}");
    d.app.run("transport.locate", json!({"at": 48_000})).unwrap();
    steps(&mut d, 5);
    let located = d.app.admission.evidence_report;
    assert_eq!(located.resolved, 1, "the Locate's record resolved it while it was live: {located:?}");
    assert_eq!(located.refused, 0, "{located:?}");
    assert!(d.app.lifecycle.requests.pending_positions().next().is_none(), "its receipt retired it afterward");
}
