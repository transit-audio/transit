//! D1 and D2 (ADR 0062 slice S2e) in a real clock wait (the armed audio pass waits for the device
//! clock on the scripted driver): Play, a Play from a position and Play Edit are ignored (nothing
//! submitted, the pass, its Record and its prepared take kept, no playback, the retained position
//! MIDI Continue reads unchanged); Toggle cancels the pass (its prepared take released). The base
//! (S2d) submitted each of these starts and kept the cancelled wait until the Stop, so these fail
//! there. The lifecycle's own state is read, so this file is not part of what the base runs.
use super::*;
use crate::host::lifecycle::{AfterStop, ParkEnd, TransportPhase};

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
        let (phase, status, retained) = (t.app.lifecycle.phase, t.app.status.to_string(), t.app.retained());
        let what = format!("{} {}", start.0, start.1);
        assert_eq!(t.app.run(start.0, start.1).unwrap()["transport"], "no_effect", "{what}");
        for _ in 0..6 {
            run(&mut t, &driver, 1);
            assert_eq!(t.app.lifecycle.phase, phase, "{what}: the pass is kept");
            assert!(!t.app.is_playing() && !t.app.play_pending() && t.app.take_plan.is_some(), "{what}");
        }
        assert_eq!((t.app.status.to_string(), t.app.retained()), (status, retained), "{what}");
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

/// The clock wait's input watchdog runs on the rig's stepped clock (`asio_rig`). The rig pumps
/// render only while the pass waits, so the armed capture never beats; on a real clock a loaded
/// machine reached the recorder's two-second stall limit inside the wait, and the input's trouble
/// (V2) parked the pass in the test above. Here the limit is reached only when the test steps the
/// clock there: one block short of it the pass is kept; exactly at it the input's trouble ends the
/// pass (Park at the cursor, the take plan released) and the line says why. The interval starts at
/// the watchdog's last reading of the open, unarmed recorder at the rig's time (the frame before
/// the Record), not at the recorder's construction, which reads the real clock (round 4 review).
/// A capture heartbeat cannot start it inside the wait: a capture block ends the clock wait.
#[test]
fn the_clock_waits_input_watchdog_reads_the_rigs_clock() {
    let stall = std::time::Duration::from_secs(2);
    let block = crate::host::testing::RIG_BLOCK;
    let driver = scarlett_driver();
    let (mut t, _track, _dir) = armed_audio(&driver);
    t.app.run("edit.select", json!({"start": 48_000, "end": 49_024})).unwrap();
    run(&mut t, &driver, 10);
    // The initial observation: every frame above read the open recorder unarmed at the rig's time,
    // the last one at the frame before the Record.
    assert!(t.app.recorder.is_some() && !t.app.record_engaged(), "the recorder is open and unarmed");
    t.app.run("transport.record", json!({})).unwrap();
    run(&mut t, &driver, 5);
    let phase = t.app.lifecycle.phase;
    assert!(matches!(phase, TransportPhase::WaitingForClock { .. }), "{phase:?}");
    // Armed readings at five frames so far; the next frame adds one more block.
    t.app.test_watch.as_ref().unwrap().advance(stall - block * 7);
    run(&mut t, &driver, 1);
    assert_eq!(t.app.lifecycle.phase, phase, "one block short: the pass is kept");
    assert!(t.app.take_plan.is_some() && t.app.input_failure.is_none(), "{}", t.app.status);
    // Exactly at the limit.
    run(&mut t, &driver, 1);
    assert_eq!(t.app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } }, "the stall parks the pass");
    assert!(t.app.status.to_string().contains("stopped sending audio"), "{}", t.app.status);
    assert!(t.app.input_failure.is_some() && !t.app.is_playing());
}
