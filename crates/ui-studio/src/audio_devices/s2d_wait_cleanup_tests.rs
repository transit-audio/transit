//! D1 and D2 (ADR 0062 slice S2e) in a real clock wait (the armed audio pass waits for the device
//! clock on the scripted driver): Play, a Play from a position and Play Edit are ignored (nothing
//! submitted, the pass, its Record and its prepared take kept, no playback, the retained position
//! MIDI Continue reads unchanged); Toggle cancels the pass (its prepared take released). The base
//! (S2d) submitted each of these starts and kept the cancelled wait until the Stop, so these fail
//! there. The lifecycle's own state is read, so this file is not part of what the base runs.
use super::*;
use crate::host::lifecycle::TransportPhase;

/// The armed audio pass waiting for the device clock.
fn waiting(driver: &ab::fake::FakeBackend) -> (T, transit_test_support::TestDir) {
    let (mut t, _track, dir) = armed_audio(driver);
    t.app.run("edit.select", json!({"start": 48_000, "end": 49_024})).unwrap();
    run(&mut t, driver, 10);
    t.app.run("transport.record", json!({})).unwrap();
    run(&mut t, driver, 5);
    assert!(matches!(t.app.lifecycle.phase, TransportPhase::WaitingForClock { .. }), "{:?}", t.app.lifecycle.phase);
    (t, dir)
}

#[test]
fn d1_d2_starts_are_ignored_in_a_clock_wait() {
    for start in [("transport.play", json!({})), ("transport.play", json!({"from": 96_000})), ("transport.play_selection", json!({}))] {
        let driver = scarlett_driver();
        let (mut t, _dir) = waiting(&driver);
        let (phase, status, retained) = (t.app.lifecycle.phase, t.app.status.to_string(), t.app.midi_transport.retained);
        let what = format!("{} {}", start.0, start.1);
        assert_eq!(t.app.run(start.0, start.1).unwrap()["transport"], "no_effect", "{what}");
        for _ in 0..6 {
            run(&mut t, &driver, 1);
            assert_eq!(t.app.lifecycle.phase, phase, "{what}: the pass is kept");
            assert!(!t.app.is_playing() && !t.app.play_pending() && t.app.take_plan.is_some(), "{what}");
        }
        assert_eq!((t.app.status.to_string(), t.app.midi_transport.retained), (status, retained), "{what}");
        assert!(!crate::host::testing::play_tracked(&t.app), "{what}: nothing submitted");
        // The user's Stop still ends the pass.
        t.app.run("transport.stop", json!({})).unwrap();
        run(&mut t, &driver, 4);
        assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped, "{what}");
        assert!(t.app.take_plan.is_none() && !t.app.take_resources(), "{what}");
    }
}

#[test]
fn d1_toggle_cancels_a_clock_wait() {
    let driver = scarlett_driver();
    let (mut t, _dir) = waiting(&driver);
    assert_eq!(t.app.run("transport.toggle", json!({})).unwrap()["transport"], "submitted");
    assert!(matches!(t.app.lifecycle.phase, TransportPhase::StopPending { .. }), "{:?}", t.app.lifecycle.phase);
    assert!(t.app.take_plan.is_none() && !t.app.take_resources(), "the prepared take is released at once");
    assert_eq!(t.app.status, "No audio clips placed");
    run(&mut t, &driver, 4);
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped);
    assert!(!t.app.is_playing() && crate::host::testing::requests_idle(&t.app));
}
