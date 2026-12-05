//! After a compatibility start kept a cancelled clock-wait pass (S2d's activation rule,
//! `pass_guards=false`): the pass is still owned (WaitingForClock, its Record fact retired, its
//! prepared take held), and every pass-ending cleanup still ends it: the user's Stop, a runtime
//! fault (R13), a session reset, and a driver reset that retires the runtime (V3); a replacement is
//! refused while it is owned, as for any pass. And the refusal of the newest compatibility start
//! during the wait ends the pass through the lifecycle, finalized once. The lifecycle's own state is
//! read, so this file is not part of what the base runs.
use super::*;
use crate::host::lifecycle::TransportPhase;

/// The armed audio pass waiting for the device clock, then Play: kept as the base keeps it.
fn kept(driver: &ab::fake::FakeBackend) -> (T, transit_test_support::TestDir) {
    let (mut t, _track, dir) = armed_audio(driver);
    run(&mut t, driver, 10);
    t.app.run("transport.record", json!({})).unwrap();
    run(&mut t, driver, 5);
    assert!(matches!(t.app.lifecycle.phase, TransportPhase::WaitingForClock { .. }), "{:?}", t.app.lifecycle.phase);
    t.app.run("transport.play", json!({})).unwrap();
    run(&mut t, driver, 4);
    let l = &t.app.lifecycle;
    assert!(matches!(l.phase, TransportPhase::WaitingForClock { .. }), "the pass is kept: {:?}", l.phase);
    assert!(!l.requests.tracked().record && l.requests.compat_cancel().is_some(), "the Record retired, the exception marked");
    assert!(t.app.take_plan.is_some() && t.app.is_playing() && t.app.status == "Playing", "{}", t.app.status);
    (t, dir)
}

fn ended(t: &T, why: &str) {
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped, "{why}");
    assert!(t.app.take_plan.is_none() && !t.app.take_resources(), "{why}: the prepared take is released");
    assert!(t.app.lifecycle.requests.compat_cancel().is_none(), "{why}: the mark is gone");
}

#[test]
fn the_users_stop_ends_a_kept_clock_wait_pass() {
    let driver = scarlett_driver();
    let (mut t, _dir) = kept(&driver);
    t.app.run("transport.stop", json!({})).unwrap();
    assert_eq!(t.app.status, "No audio clips placed");
    run(&mut t, &driver, 4);
    ended(&t, "Stop");
    assert_eq!(t.app.status, "No audio clips placed", "the summary stays, as the base");
}

#[test]
fn a_runtime_fault_ends_a_kept_clock_wait_pass() {
    let driver = scarlett_driver();
    let (mut t, _dir) = kept(&driver);
    t.app.player.as_ref().unwrap().fault_runtime();
    run(&mut t, &driver, 2);
    assert!(t.app.lifecycle.faulted, "R13");
    assert!(t.app.take_plan.is_none() && !t.app.take_resources(), "R13 released the prepared take");
    assert!(t.app.lifecycle.requests.compat_cancel().is_none() && t.app.lifecycle.requests.tracked().none());
}

#[test]
fn a_session_reset_ends_a_kept_clock_wait_pass() {
    let driver = scarlett_driver();
    let (mut t, _dir) = kept(&driver);
    t.app.run("session.new", json!({})).unwrap();
    run(&mut t, &driver, 6);
    ended(&t, "reset");
}

/// A replacement asked for while the kept pass is owned is refused by the recording preflight, as
/// for any pass (V4a, Td), and keeps it; the driver's reset retires the runtime (V3) and ends it.
#[test]
fn a_replacement_is_refused_and_a_driver_reset_ends_a_kept_clock_wait_pass() {
    let driver = scarlett_driver();
    let (mut t, _dir) = kept(&driver);
    let runtime = t.app.lifecycle.requests.runtime();
    assert_eq!(t.app.reconnect_with_player(false), Err(crate::audio_devices::REFUSED_RECORDING.to_string()));
    assert!(matches!(t.app.lifecycle.phase, TransportPhase::WaitingForClock { .. }) && t.app.take_plan.is_some(), "kept");
    assert!(inject(&driver, ab::Direction::Output, ab::StreamError::ResetRequested));
    assert!(inject(&driver, ab::Direction::Input, ab::StreamError::ResetRequested));
    run(&mut t, &driver, 1);
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped, "V3");
    assert!(t.app.take_plan.is_none() && !t.app.take_resources(), "V3 released the prepared take");
    run(&mut t, &driver, 20);
    assert_ne!(t.app.lifecycle.requests.runtime(), runtime, "the reset runtime retired and the device reopened");
    assert!(t.app.lifecycle.requests.compat_cancel().is_none() && t.app.lifecycle.requests.tracked().none());
}

/// The newest compatibility start refused during the clock wait ends the pass through the
/// lifecycle (S2d's activation rule): Stopped by section 4, the prepared take released and the
/// record-off tracked; the user's Stop then finalizes nothing more.
#[test]
fn the_newest_starts_refusal_ends_a_clock_wait_pass_once() {
    let driver = scarlett_driver();
    let (mut t, _track, _dir) = armed_audio(&driver);
    run(&mut t, &driver, 10);
    t.app.run("transport.record", json!({})).unwrap();
    run(&mut t, &driver, 5);
    t.app.run("edit.select", json!({"start": 1_i64 << 40, "end": 1_i64 << 40})).unwrap();
    t.app.run("transport.play_selection", json!({})).unwrap();
    assert!(matches!(t.app.lifecycle.phase, TransportPhase::WaitingForClock { .. }), "kept by the compatibility rule");
    for _ in 0..4 {
        if !matches!(t.app.lifecycle.phase, TransportPhase::WaitingForClock { .. }) {
            break;
        }
        run(&mut t, &driver, 1);
    }
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped, "by 4: nothing outstanding, no playback");
    assert!(t.app.lifecycle.requests.tracked().record_off, "the record-off submitted and tracked");
    assert!(t.app.take_plan.is_none() && !t.app.take_resources() && t.app.admission.play_slot.is_none());
    run(&mut t, &driver, 2);
    assert!(t.app.lifecycle.requests.tracked().none());
    t.app.run("transport.stop", json!({})).unwrap();
    assert!(!t.app.lifecycle.requests.tracked().record_off, "the Stop finalizes nothing more");
}

/// A `Failed` stage read while the refused start's receipt is held: O4 ends the pass (StartPending
/// by section 4, the start still outstanding) and finalizes it; the late refusal, the newest start's
/// but outside a pass, is R2's: its group empties to Stopped and nothing is finalized again.
#[test]
fn a_failed_stage_before_the_refused_receipt_finalizes_once() {
    let driver = scarlett_driver();
    let (mut t, _track, _dir) = armed_audio(&driver);
    run(&mut t, &driver, 10);
    t.app.run("transport.record", json!({})).unwrap();
    run(&mut t, &driver, 5);
    t.app.run("edit.select", json!({"start": 1_i64 << 40, "end": 1_i64 << 40})).unwrap();
    t.app.player.as_ref().unwrap().hold_notices(true);
    t.app.run("transport.play_selection", json!({})).unwrap();
    run(&mut t, &driver, 1);
    assert!(t.app.player.as_ref().unwrap().fail_record_start_for_test(transit_playback::StartFailure::Clock));
    run(&mut t, &driver, 1);
    assert_eq!(t.app.lifecycle.phase, TransportPhase::StartPending, "O4, by 4: the start is outstanding");
    assert!(t.app.take_plan.is_none() && !t.app.take_resources(), "finalized by O4");
    assert!(t.app.lifecycle.requests.tracked().record_off);
    let failure = t.app.status.clone();
    t.app.player.as_ref().unwrap().hold_notices(false);
    run(&mut t, &driver, 1);
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped, "R2 in StartPending: the group emptied");
    assert_eq!(t.app.status, "The audio engine can't go there: the position is out of range.", "after {failure:?}");
    assert!(!t.app.lifecycle.requests.tracked().record_off && t.app.lifecycle.requests.tracked().none(), "no second record-off");
}
