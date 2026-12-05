//! More S2d integration gates (ADR 0062), on the helpers of `gates_tests.rs`: a Player replacement
//! requested from Stopped that fails before the old Player is retired keeps every fact and
//! `faulted` (tables A, V4a; record section 7), and the actual retirement still discharges them.
use super::*;
use transit_playback::player::TestRefusal;

/// The continuation rule across a nested runtime replacement (driver notes): the session is
/// replaced by one at another sample rate; the audio side acknowledges the reset's Stop; Play is
/// pressed before the host's session sync has published the replacement. Play's admission drains
/// the frontier (the Reset completes), and its preconditions find the session needs the device
/// reopened: V4a, the old Player's retirement and V4b run nested inside the Play's submission. The
/// Play is tracked on the new Player, so the transition's StartPending holds there (never Stopped
/// with an executable Play), and its receipt makes it Playing, said as "Playing".
#[test]
fn a_play_whose_preconditions_reopen_the_player_starts_on_the_new_one() {
    let mut app = app();
    app.reopen_with = Some(Box::new(device_free));
    let runtime = app.lifecycle.requests.runtime();
    cmd(&mut app, "session.new", json!({"sample_rate": 44_100})).unwrap();
    assert_eq!(app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Reset });
    // The audio callback acknowledges the reset's Stop; no host step runs (its session sync would
    // publish the replacement first).
    player(&app).step_device_free();
    assert_eq!(cmd(&mut app, "transport.play", json!({})).unwrap()["transport"], "submitted");
    assert_eq!(app.player.as_ref().unwrap().device_rate, 44_100, "the Player was replaced inside the Play's preconditions");
    assert_ne!(app.lifecycle.requests.runtime(), runtime, "a new runtime");
    assert_eq!(app.lifecycle.phase, TransportPhase::StartPending, "the Play is tracked on the new Player");
    assert_eq!(app.lifecycle.requests.group().members, 1);
    assert_eq!(app.status, "Play pending");
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Playing);
    assert_eq!(app.status, "Playing");
    assert!(player(&app).is_playing());
}

fn device_free(session: std::sync::Arc<transit_model::Session>, _: &transit_playback::AudioConfig) -> transit_playback::Player {
    transit_playback::Player::prepare_device_free(session).unwrap()
}

/// A take finished: its Stop's frontier is in, its record-off's receipt held, so the transport is
/// Stopped and finalizing. A Reconnect whose closing of the old Player's editors fails (before the
/// old Player is dropped) keeps the record-off fact and `finalizing`; once the replacement goes
/// through, the old runtime's facts are discharged and a new runtime begins.
#[test]
fn a_replacement_failing_before_retirement_from_stopped_keeps_the_record_off() {
    let (mut app, _dir) = recording();
    player(&app).hold_notices(true);
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Stopped);
    assert!(app.lifecycle.requests.tracked().record_off, "the record-off's receipt is held");
    let runtime = app.lifecycle.requests.runtime();
    refuse(&app, TestRefusal::CloseEditors, true);
    app.reopen_with = Some(Box::new(device_free));
    assert!(app.reconnect_with_player(false).is_err(), "the editors' close refused");
    invariants(&app, "after the failed replacement");
    assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
    assert!(app.lifecycle.requests.tracked().record_off, "the record-off fact survives a failure before the retirement");
    assert!(app.engine.capabilities().finalizing, "still finalizing");
    assert_eq!(app.lifecycle.requests.runtime(), runtime, "the same runtime");
    refuse(&app, TestRefusal::CloseEditors, false);
    app.reconnect_with_player(false).unwrap();
    invariants(&app, "after the replacement");
    assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
    assert!(app.lifecycle.requests.idle(), "the actual retirement discharged everything: {:?}", app.lifecycle.requests.tracked());
    assert_ne!(app.lifecycle.requests.runtime(), runtime, "a new runtime");
    assert!(!app.engine.capabilities().finalizing);
}

/// A faulted Stopped lifecycle: a Reconnect that fails before the old Player is retired keeps
/// `faulted` (starts still refuse); the actual retirement clears it. (Defensive coverage: a
/// faulted lifecycle always has a faulted runtime, whose next refused call would fault the
/// lifecycle again through R13, so this does not tell a cleared-then-refaulted `faulted` from a
/// kept one; the matrix's own copy pins V4a's Stopped cell.)
#[test]
fn a_replacement_failing_before_retirement_keeps_faulted() {
    let mut app = playing();
    player(&app).fault_runtime();
    assert!(cmd(&mut app, "transport.stop", json!({})).is_err());
    assert!(app.lifecycle.faulted && app.lifecycle.phase == TransportPhase::Stopped);
    refuse(&app, TestRefusal::CloseEditors, true);
    app.reopen_with = Some(Box::new(device_free));
    assert!(app.reconnect_with_player(false).is_err(), "the editors' close refused");
    assert!(app.lifecycle.faulted, "`faulted` survives a failure before the retirement");
    assert!(!app.engine.capabilities().exclusive_ok);
    refuse(&app, TestRefusal::CloseEditors, false);
    app.reconnect_with_player(false).unwrap();
    assert!(!app.lifecycle.faulted, "the actual retirement clears it");
    steps(&mut app, 3);
    cmd(&mut app, "transport.play", json!({})).unwrap();
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Playing);
}
