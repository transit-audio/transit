//! #846: a session created or opened while the output is silent, or about to be reopened, starts at its
//! own start. The Player still stands where the session before it was heard last, and may even say that it
//! plays; no frame publishes, keeps or continues from that position.
use super::*;

/// Playing well into the session, then silent: `blocks` played, none after.
fn played(tag: &str) -> Rig {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, &format!("dead-reset-{tag}"));
    r.t.app.test_watch.get_or_insert_with(Default::default);
    pump(&mut r, 10);
    r.cmd("transport.play", json!({}));
    pump(&mut r, 60);
    assert!(r.t.app.is_playing() && r.t.app.player.as_ref().unwrap().position() > 10_000);
    r
}

/// Another session, by `command`; a dead output may answer with its own line.
fn replace(r: &mut Rig, command: &str) {
    let params = if command == "session.open" {
        let path = r.dir.join("Other.transit");
        transit_engine::Engine::default().execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
        json!({"path": path.to_string_lossy()})
    } else {
        json!({})
    };
    let _ = r.t.app.run(command, params);
    at_its_start(r, "at once");
}

/// Nothing the host publishes or keeps names the position of the session before.
fn at_its_start(r: &Rig, when: &str) {
    let app = &r.t.app;
    let transport = &app.engine.transport;
    assert_eq!((app.retained(), transport.position, transport.playhead(), app.position()), (0, 0, 0, 0), "{when}");
}

/// A MIDI Continue from a controller starts the session at its start.
fn continues_at_its_start(r: &mut Rig) {
    let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: 1, host_arrival_ns: 1, seq: 1 };
    raw.bytes[0] = 0xfb;
    r.t.app.dispatch_midi_buttons(vec![transit_playback::ButtonEvent { device: "Controller".into(), generation: 1, raw }]);
    for _ in 0..40 {
        pump(r, 1);
        if r.t.app.is_playing() {
            break;
        }
    }
    let at = r.t.app.position();
    assert!(r.t.app.is_playing() && at < 2_048, "playing {} at {at}: {}", r.t.app.is_playing(), r.t.app.status);
}

/// Replaced after the output fell silent and before the watchdog says so.
#[test]
fn a_session_replaced_before_the_watchdog_fires_keeps_no_position_of_the_one_before() {
    for command in ["session.new", "session.open"] {
        let mut r = played(command);
        r.t.frames(20);
        assert!(!r.t.app.lifecycle.faulted, "the watchdog has not fired");
        replace(&mut r, command);
        for frame in 0..WATCHDOG {
            r.t.frames(1);
            at_its_start(&r, &format!("{command}, frame {frame}"));
        }
        assert!(r.t.app.lifecycle.faulted);
        let stopped = r.t.app.stopped_position().unwrap();
        assert_eq!((stopped.position, stopped.reset_generation), (0, r.t.app.admission.reset_generation), "what the sync outputs are told");
        r.t.app.reconnect_audio_devices();
        pump(&mut r, 5);
        at_its_start(&r, "reconnected");
        continues_at_its_start(&mut r);
    }
}

/// Replaced on a silent output whose driver then asks to be reset: the reopen ends the transport too.
#[test]
fn a_driver_reset_before_the_new_session_is_taken_keeps_no_position_of_the_one_before() {
    for command in ["session.new", "session.open"] {
        let mut r = played(&format!("reopen-{command}"));
        r.t.frames(20);
        replace(&mut r, command);
        r.t.frames(5);
        assert!(r.t.app.restore_pending, "the audio side has not taken it");
        assert!(inject(&r.driver, ab::Direction::Output, ab::StreamError::ResetRequested));
        for frame in 0..5 {
            r.t.frames(1);
            at_its_start(&r, &format!("{command}, frame {frame}"));
        }
        pump(&mut r, 120);
        assert!(r.t.app.reopen.reopened() > 0, "{}", r.t.app.status);
        at_its_start(&r, "reopened");
        continues_at_its_start(&mut r);
    }
}

/// On a working output: Stop pressed in the new session, before anything played in it.
#[test]
fn a_stop_in_a_new_session_keeps_no_position_of_the_one_before() {
    let mut r = played("stop");
    r.cmd("session.new", json!({}));
    pump(&mut r, 20);
    assert!(!r.t.app.restore_pending);
    r.cmd("transport.stop", json!({}));
    pump(&mut r, 20);
    at_its_start(&r, "after Stop");
    continues_at_its_start(&mut r);
}
