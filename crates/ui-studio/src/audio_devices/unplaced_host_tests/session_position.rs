//! #846: the transport position belongs to a session. A session created or opened after another one has
//! played starts at its own start, and from the moment it establishes a position of its own, by a start
//! of any kind, heard or not, that position is the one kept, told to the sync outputs and continued from.
//! Until then nothing of the session before is.
use super::*;
use crate::host::lifecycle::TransportPhase;

/// The ways a host replaces its session.
const REPLACED_BY: [&str; 2] = ["session.new", "session.open"];

/// Where the new session starts from: far from anything the session before has played.
const AT: i64 = 96_000;

/// `n` duplex blocks, with no frame of the host between them.
fn blocks(r: &mut Rig, n: usize) {
    for _ in 0..n {
        let (value, block) = (signal(r.block), r.block);
        let driver = &r.driver;
        std::thread::scope(|s| {
            s.spawn(|| {
                let data = [value; 512];
                let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
                let source = &mut ab::fake::SliceSource { data: &data, channels: 2 };
                assert!(driver.pump_capture(256, stamp(Clock::Degraded, block, false), format, source));
                let mut out = [0.0f32; 512];
                driver.pump_render(256, stamp(Clock::Degraded, block, true), &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
            })
            .join()
            .unwrap();
        });
        r.block += 1;
        r.input_pumped(Clock::Degraded);
    }
}

/// A host whose session has played.
fn played(tag: &str) -> Rig {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, &format!("session-position-{tag}"));
    r.t.app.test_watch.get_or_insert_with(Default::default);
    pump(&mut r, 10);
    r.cmd("transport.play", json!({}));
    pump(&mut r, 60);
    assert!(r.t.app.is_playing() && r.t.app.player.as_ref().unwrap().position() > 10_000);
    r
}

/// Another session on a working output, by `command`, with an armed audio track.
fn replace(r: &mut Rig, command: &str) {
    if command == "session.open" {
        let path = r.dir.join("Other.transit");
        r.cmd("session.save_as", json!({"path": path.to_string_lossy(), "replace": true}));
        r.cmd("session.open", json!({"path": path.to_string_lossy()}));
        r.take = r.t.app.engine.session().tracks.iter().find(|t| t.name == "Take").unwrap().id;
    } else {
        r.cmd("session.new", json!({}));
        r.take = new_track(&mut r.t, "audio", "Take", Some("stereo"));
    }
    let take = r.take.0;
    r.cmd("mix.record_arm", json!({"tracks": [take], "value": true}));
    pump(r, 20);
    assert!(!r.t.app.restore_pending && !r.t.app.is_playing(), "{command}: {}", r.t.app.status);
}

/// The position kept, and the one last told to the sync outputs, if this session has told one.
fn kept(r: &Rig) -> (i64, Option<i64>) {
    let told = r.t.app.stopped_position().filter(|told| told.reset_generation == r.t.app.admission.reset_generation);
    (r.t.app.retained(), told.map(|told| told.position))
}

/// A MIDI Continue from a controller: where the first block after it plays.
fn goes_on_at(r: &mut Rig) -> i64 {
    let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: 1, host_arrival_ns: 1, seq: 1 };
    raw.bytes[0] = 0xfb;
    r.t.app.dispatch_midi_buttons(vec![transit_playback::ButtonEvent { device: "Controller".into(), generation: 1, raw }]);
    for _ in 0..40 {
        pump(r, 1);
        if r.t.app.is_playing() {
            return r.t.app.position();
        }
    }
    panic!("Continue did not start: {}", r.t.app.status)
}

fn stopped(r: &Rig, what: &str) {
    assert!(r.t.app.lifecycle.phase == TransportPhase::Stopped && !r.t.app.is_playing(), "{what}: {:?}", r.t.app.lifecycle.phase);
}

fn count_in(r: &mut Rig) {
    r.t.app.ui.count_in = true;
    r.t.app.ui.count_in_bars = 1;
}

/// Record with a count-in, then Stop while it clicks: nothing has played in the new session, and its
/// position is where the count-in stood. The same when no frame of the host saw the count-in.
#[test]
fn a_cancelled_count_in_leaves_the_new_sessions_own_position() {
    for command in REPLACED_BY {
        for seen in [true, false] {
            let what = format!("{command}, seen {seen}");
            let mut r = played("count-in");
            replace(&mut r, command);
            r.t.app.set_cursor(AT, None);
            count_in(&mut r);
            r.cmd("transport.record", json!({}));
            if seen {
                pump(&mut r, 20);
                assert!(r.t.app.count_in_state().is_some() && !r.t.app.is_playing(), "{what}: counting in");
            } else {
                blocks(&mut r, 20);
            }
            r.cmd("transport.stop", json!({}));
            pump(&mut r, 20);
            stopped(&r, &what);
            assert_eq!(kept(&r), (AT, Some(AT)), "{what}: kept, and told to the sync outputs");
            assert_eq!(r.t.app.engine.transport.position, AT, "{what}");
            let at = goes_on_at(&mut r);
            assert!((AT..AT + 2_048).contains(&at), "{what}: Continue plays from {at}");
        }
    }
}

/// The Player stands where the session before had played it: what must not show.
fn elsewhere(r: &Rig) -> bool {
    let at = r.t.app.player.as_ref().unwrap().position();
    at > 10_000 && at < AT
}

/// What the session has, and shows, is its own start.
fn at_its_start(r: &Rig, what: &str) {
    let app = &r.t.app;
    let transport = &app.engine.transport;
    let (kept, told) = kept(r);
    assert_eq!((kept, told.unwrap_or(0), transport.position, transport.playhead()), (0, 0, 0, 0), "{what}");
}

/// Every way of starting from the application, then Stop: the position reached is the session's, kept,
/// told and continued from, whether or not a frame of the host saw it play.
#[test]
fn every_start_makes_the_position_the_new_sessions_own() {
    type Start = fn(&mut Rig);
    let starts: [(&str, Start); 7] = [
        ("Play", |r| r.cmd("transport.play", json!({}))),
        ("Play from", |r| r.cmd("transport.play", json!({"from": AT}))),
        ("Play/Stop", |r| r.cmd("transport.toggle", json!({}))),
        ("Half-Speed", |r| r.cmd("transport.half_speed", json!({}))),
        ("Play Edit", |r| {
            let take = r.take.0;
            r.cmd("edit.select", json!({"tracks": [take], "start": AT, "end": AT + 48_000}));
            pump(r, 2);
            r.cmd("transport.play_selection", json!({}));
        }),
        ("Cycle", |r| {
            r.cmd("transport.loop", json!({"start": AT, "end": AT + 48_000, "enabled": true}));
            pump(r, 2);
            r.cmd("transport.play", json!({}));
        }),
        ("Record", |r| r.cmd("transport.record", json!({}))),
    ];
    for command in REPLACED_BY {
        for (name, start) in starts {
            for seen in [true, false] {
                let what = format!("{command}, {name}, seen {seen}");
                let mut r = played("starts");
                replace(&mut r, command);
                r.t.app.set_cursor(AT, None);
                start(&mut r);
                if seen {
                    pump(&mut r, 20)
                } else {
                    blocks(&mut r, 20)
                }
                r.cmd("transport.stop", json!({}));
                pump(&mut r, 20);
                stopped(&r, &what);
                let reached = r.t.app.player.as_ref().unwrap().position();
                assert!((AT + 1_000..AT + 8_192).contains(&reached), "{what}: played to {reached}");
                assert_eq!(kept(&r), (reached, Some(reached)), "{what}: kept, and told to the sync outputs");
                assert_eq!(r.t.app.engine.transport.position, reached, "{what}");
                let at = goes_on_at(&mut r);
                assert!((reached..reached + 2_048).contains(&at), "{what}: Continue plays from {at}, not {reached}");
            }
        }
    }
}

/// A Locate in the new session is its position at once, though a stopped Locate never reaches the Player.
#[test]
fn a_locate_makes_the_position_the_new_sessions_own() {
    for command in REPLACED_BY {
        let mut r = played("locate");
        replace(&mut r, command);
        r.cmd("transport.locate", json!({"at": AT}));
        pump(&mut r, 5);
        stopped(&r, command);
        assert!(elsewhere(&r), "{command}: the Player has not moved");
        assert_eq!(kept(&r), (AT, Some(AT)), "{command}");
        let at = goes_on_at(&mut r);
        assert!((AT..AT + 2_048).contains(&at), "{command}: Continue plays from {at}");
        // While it plays.
        r.cmd("transport.locate", json!({"at": 2 * AT}));
        pump(&mut r, 5);
        r.cmd("transport.stop", json!({}));
        pump(&mut r, 5);
        let (at, told) = kept(&r);
        assert!((2 * AT..2 * AT + 4_096).contains(&at) && told == Some(at), "{command}: {at}, told {told:?}");
    }
}

/// A start that is refused establishes no position, and the one of the session before does not show: a
/// Record the audio thread refuses, with a count-in and without, and a Play on an output that has gone.
#[test]
fn a_refused_start_establishes_no_position_and_shows_none_of_the_session_before() {
    for command in REPLACED_BY {
        for counted in [true, false] {
            let what = format!("{command}, counted {counted}");
            let mut r = played("refused");
            replace(&mut r, command);
            r.t.app.set_cursor(AT, None);
            if counted {
                count_in(&mut r);
            }
            r.cmd("transport.record", json!({}));
            fail_start(&r);
            pump(&mut r, 10);
            r.cmd("transport.stop", json!({}));
            pump(&mut r, 20);
            stopped(&r, &what);
            assert!(elsewhere(&r), "{what}: nothing moved the Player");
            at_its_start(&r, &what);
            let at = goes_on_at(&mut r);
            assert!(at < 2_048, "{what}: Continue plays from {at}");
        }
        let mut r = played("refused-dead");
        replace(&mut r, command);
        r.t.app.set_cursor(AT, None);
        assert!(inject(&r.driver, ab::Direction::Output, ab::StreamError::DeviceNotAvailable));
        r.t.frames(2);
        r.t.app.run("transport.play", json!({})).expect_err("no device");
        r.t.frames(5);
        stopped(&r, command);
        assert!(elsewhere(&r), "{command}: nothing moved the Player");
        at_its_start(&r, command);
    }
}

/// A start still under way in the session before when it is replaced starts nothing in the new one, and
/// leaves no position there: not applied yet, or applied and not yet heard of by the host.
#[test]
fn a_start_pending_when_the_session_is_replaced_does_not_carry_over() {
    for command in REPLACED_BY {
        for counted in [true, false] {
            for applied in [0, 5] {
                let what = format!("{command}, counted {counted}, blocks {applied}");
                let mut r = played("pending");
                r.cmd("transport.stop", json!({}));
                pump(&mut r, 10);
                r.t.app.set_cursor(AT, None);
                if counted {
                    count_in(&mut r);
                }
                r.cmd("transport.record", json!({}));
                blocks(&mut r, applied);
                replace(&mut r, command);
                pump(&mut r, 20);
                stopped(&r, &what);
                assert!(!r.t.app.record_engaged(), "{what}");
                at_its_start(&r, &what);
                let at = goes_on_at(&mut r);
                assert!(at < 2_048, "{what}: Continue plays from {at}");
            }
        }
    }
}

/// What still arrives from the session before. Before the new one has a position: the start that the
/// audio thread applied and the host had not read, and the records of a Player that is not this one's,
/// establish none. After: the fault that ends an output silent since then keeps the new one's own.
#[test]
fn a_late_word_from_the_session_before_neither_establishes_nor_overwrites_a_position() {
    for command in REPLACED_BY {
        let mut r = played("late");
        r.cmd("transport.stop", json!({}));
        pump(&mut r, 10);
        r.cmd("transport.play", json!({"from": 48_000}));
        blocks(&mut r, 5);
        replace(&mut r, command);
        assert!(elsewhere(&r) && !r.t.app.admission.position_established, "{command}: the start applied before the reset");
        at_its_start(&r, command);
        // Another Player's record says nothing of this one.
        let owner = r.t.app.admission.evidence_owner;
        r.t.app.admission.evidence_owner = owner.map(|(runtime, publisher)| (runtime, publisher + 1_000));
        r.cmd("transport.play", json!({"from": 0}));
        blocks(&mut r, 1);
        r.cmd("transport.stop", json!({}));
        pump(&mut r, 5);
        assert!(!r.t.app.admission.position_established, "{command}: another Player's record");
        r.t.app.admission.evidence_owner = owner;
        // Its own position now, with nothing played, and then the output falls silent.
        r.t.app.set_cursor(AT, None);
        count_in(&mut r);
        r.cmd("transport.record", json!({}));
        pump(&mut r, 20);
        r.cmd("transport.stop", json!({}));
        pump(&mut r, 20);
        assert_eq!(kept(&r), (AT, Some(AT)), "{command}");
        r.cmd("transport.record", json!({}));
        for _ in 0..WATCHDOG {
            r.t.frames(1);
            assert_eq!(kept(&r), (AT, Some(AT)), "{command}: while the output is silent");
        }
        assert!(r.t.app.lifecycle.faulted, "{command}");
        r.t.app.reconnect_audio_devices();
        pump(&mut r, 5);
        assert_eq!(kept(&r), (AT, Some(AT)), "{command}: reconnected");
        let at = goes_on_at(&mut r);
        assert!((AT..AT + 2_048).contains(&at), "{command}: Continue plays from {at}");
    }
}

/// A start of the session before that the audio thread applies after the reset, whose Stop could not be
/// sent yet: while it runs the new session shows its own start, and once stopped it is not the new one's.
#[test]
fn a_start_applied_between_the_reset_and_its_stop_establishes_no_position() {
    for command in REPLACED_BY {
        let mut r = played("owed");
        r.cmd("transport.stop", json!({}));
        pump(&mut r, 10);
        let path = r.dir.join("Other.transit");
        r.cmd("session.save_as", json!({"path": path.to_string_lossy(), "replace": true}));
        pump(&mut r, 2);
        r.cmd("transport.play", json!({"from": 48_000}));
        r.t.app.player.as_ref().unwrap().refuse_stops_for_test(true);
        // The command says that the Stop was refused; the session is another one all the same.
        r.t.app.run(command, json!({"path": path.to_string_lossy()})).expect_err("the Stop was refused");
        for _ in 0..5 {
            pump(&mut r, 1);
            at_its_start(&r, &format!("{command}, the Stop owed"));
        }
        assert!(r.t.app.player.as_ref().unwrap().is_playing() && r.t.app.restore_pending, "{command}: the start of the session before");
        assert!(r.t.app.admission.position_established, "{command}: the host has heard of it");
        r.t.app.player.as_ref().unwrap().refuse_stops_for_test(false);
        pump(&mut r, 20);
        stopped(&r, command);
        assert!(elsewhere(&r) && !r.t.app.restore_pending, "{command}");
        at_its_start(&r, command);
        let at = goes_on_at(&mut r);
        assert!(at < 2_048, "{command}: Continue plays from {at}");
    }
}
