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

/// The part 1 review's finding 8 at host level (installment 1d part 3): a Player replaced through
/// the production reopen path while a running Locate of the old one is still unapplied. The ledger
/// moves to the replacement's runtime and binds the replacement's publisher; the old operation is
/// retired with the old Player, so no record can resolve it; the replacement's own records (its
/// publications numbered from zero again) are applied, and its running Locate resolves exactly once
/// (negative control: with the binding left on the old publisher, the replacement's records were
/// refused and its Locate never resolved).
#[test]
fn a_replacement_players_evidence_resolves_only_its_own_operations() {
    let mut d = device_free_app();
    steps(&mut d, 3);
    d.app.run("transport.play", json!({})).unwrap();
    steps(&mut d, 10);
    assert!(d.app.is_playing(), "{}", d.app.status);
    let old_owner = d.app.admission.evidence_owner.expect("bound to the first Player's publisher");
    // A running Locate submitted and never applied by the old Player.
    d.app.run("transport.locate", json!({"at": 48_000})).unwrap();
    assert!(d.app.lifecycle.requests.pending_positions().next().is_some(), "the Locate is live");
    let before = d.app.admission.evidence_report;

    d.app
        .reconnect_audio_using(false, |session, _cfg| transit_playback::Player::prepare_device_free(session).expect("the replacement Player"))
        .unwrap();
    let owner = d.app.admission.evidence_owner.expect("bound again at the old Player's retirement");
    assert_ne!(owner.1, old_owner.1, "the replacement's publisher");
    assert_eq!(owner.0, d.app.lifecycle.requests.runtime(), "under the ledger's new runtime");
    assert!(d.app.lifecycle.requests.pending_positions().next().is_none(), "the old Locate retired with its Player");
    steps(&mut d, 5);
    let after_reopen = d.app.admission.evidence_report;
    assert_eq!(after_reopen.resolved, before.resolved, "nothing of the old Player resolved: {after_reopen:?}");

    d.app.run("transport.play", json!({})).unwrap();
    steps(&mut d, 10);
    assert!(d.app.is_playing(), "{}", d.app.status);
    d.app.run("transport.locate", json!({"at": 96_000})).unwrap();
    steps(&mut d, 5);
    let located = d.app.admission.evidence_report;
    assert_eq!(located.resolved, before.resolved + 1, "the replacement's Locate resolved once: {located:?}");
    assert_eq!(located.refused, before.refused, "none of the replacement's records refused: {located:?}");
}
