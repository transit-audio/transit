#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Whose place a followed master's Continue resumes at (#928), through the real host frame loop beside
//! the real callback: the place belongs to the session that was followed there. The master sends Clock at
//! 120 BPM against 120 BPM sessions (a Clock is 1,000 session samples, a beat 24,000).
use super::app_follow_rig_tests::{frame_loop, rig_with_followers};
use super::app_follow_tests::{CONTINUE, START, STOP};
use super::app_sync_tests::{Rig, host};
use serde_json::json;

/// What a new session does before the master's Continue.
#[derive(Clone, Copy, Default, Debug)]
struct Before {
    locate: Option<i64>,
    record: bool,
    /// The session is replaced while following still plays, not after the master's Stop.
    while_playing: bool,
}

/// What the Continue then did there: the first position seen playing, where the recording latched and
/// the one clip it made starts.
#[derive(Debug)]
struct Continued {
    first: i64,
    latch: Option<i64>,
    clip: Option<i64>,
}

/// A session followed for four beats and stopped, replaced by `command`; then the master's Continue as the
/// first thing that plays.
fn continue_after(command: &str, before: Before) -> Continued {
    let (mut r, drum, keys, _) = rig_with_followers("follow-session", true);
    let dir = transit_test_support::TestDir::new("follow-session-file");
    let path = dir.path().join("Other.transit");
    r.run("session.save_as", json!({"path": path.to_string_lossy(), "replace": true})).unwrap();
    let replace = if before.while_playing { 110 } else { 130 };
    let (mut old, mut prepared, mut asked) = (None, false, false);
    let (mut first, mut latch) = (None, None);
    frame_loop(&mut r, &drum, 700, 120.0, &mut |n, r| {
        if n > 200 {
            first = first.or(r.app.is_playing().then_some(r.app.engine.transport.position));
            latch = latch.or(r.app.player.as_ref().unwrap().midi_recording_latch().map(|p| p.position.sample));
        }
        match n {
            24 => vec![(drum.clone(), -1_000_000, START)],
            120 => vec![(drum.clone(), -1_000_000, STOP)],
            n if n == replace && old.is_none() => {
                old = Some(r.app.player.as_ref().unwrap().position());
                let params = if command == "session.open" { json!({"path": path.to_string_lossy()}) } else { json!({}) };
                r.run(command, params).unwrap();
                Vec::new()
            }
            150 if !prepared => {
                prepared = true;
                assert!(!r.app.is_playing(), "stopped before the Continue");
                let track = r.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
                r.run("mix.record_arm", json!({"tracks": [track], "value": true})).unwrap();
                if let Some(at) = before.locate {
                    r.run("transport.locate", json!({"at": at})).unwrap();
                }
                Vec::new()
            }
            180 if before.record && !asked => {
                asked = true;
                r.run("transport.record", json!({})).unwrap();
                Vec::new()
            }
            200 => vec![(drum.clone(), -1_000_000, CONTINUE)],
            220 | 235 => {
                let at = host(r.frames());
                let bytes = if n == 220 { [0x90, 60, 100] } else { [0x80, 60, 0] };
                assert!(r.fake.input_port(&keys).unwrap().deliver_at(0, at, &bytes));
                Vec::new()
            }
            260 => vec![(drum.clone(), -1_000_000, STOP)],
            _ => Vec::new(),
        }
    });
    r.steps(30);
    assert!(old.unwrap() > 80_000, "the session before was followed to {old:?}");
    let clips: Vec<i64> = r.app.engine.session().tracks.iter().flat_map(|t| t.clips().iter().map(|c| c.start)).collect();
    assert_eq!(clips.len(), usize::from(before.record), "{command}, {before:?}: {}", r.app.status.last_text());
    Continued { first: first.expect("the Continue played"), latch, clip: clips.first().copied() }
}

const REPLACED_BY: [&str; 2] = ["session.new", "session.open"];

/// Whether `at` is where a start at `place` is first seen: a few blocks after it.
fn just_after(at: i64, place: i64) -> bool {
    (place..place + 4_000).contains(&at)
}

#[test]
fn a_followed_continue_after_new_or_open_plays_from_the_new_sessions_start() {
    for command in REPLACED_BY {
        let got = continue_after(command, Before::default());
        assert!(just_after(got.first, 0), "{command}: {got:?}");
    }
}

/// The session is replaced while the followed master plays on: the audio thread writes down where it
/// stopped only as it stops, after the replacement was asked for.
#[test]
fn a_followed_continue_plays_from_the_start_of_a_session_opened_while_following_played() {
    for command in REPLACED_BY {
        let got = continue_after(command, Before { while_playing: true, ..Before::default() });
        assert!(just_after(got.first, 0), "{command}: {got:?}");
    }
}

#[test]
fn a_record_waiting_for_the_masters_continue_latches_at_the_new_sessions_place() {
    for command in REPLACED_BY {
        for place in [0, 48_000] {
            let got = continue_after(command, Before { record: true, locate: (place > 0).then_some(place), ..Before::default() });
            assert!(got.latch.is_some_and(|at| just_after(at, place)), "{command}, at {place}: {got:?}");
            assert_eq!(got.clip, got.latch, "{command}, at {place}: the clip lies where the recording latched");
        }
    }
}

#[test]
fn a_locate_in_the_new_session_is_where_its_first_followed_continue_plays_from() {
    for command in REPLACED_BY {
        let got = continue_after(command, Before { locate: Some(48_000), ..Before::default() });
        assert!(just_after(got.first, 48_000), "{command}: {got:?}");
    }
}

/// A session followed for four beats and stopped, and the file it is saved in. The master's `message`, a
/// Continue or a Start, and the Clock it precedes have arrived for the callback's next block.
fn followed_with_next(message: u8) -> (Rig, transit_test_support::TestDir, String) {
    let (mut r, drum, ..) = rig_with_followers("follow-same-block", true);
    let dir = transit_test_support::TestDir::new("follow-same-block-file");
    let path = dir.path().join("Other.transit").to_string_lossy().into_owned();
    r.run("session.save_as", json!({"path": path, "replace": true})).unwrap();
    let (first, mut clocks) = (host(r.frames()), 0u64);
    while clocks < 130 {
        // One step at a time: a Clock is due every 1,000 output frames.
        let due = first + clocks * 1_000_000_000 / 48;
        if host(r.frames()) >= due {
            let port = r.fake.input_port(&drum).unwrap();
            match clocks {
                24 => assert!(port.deliver_at(0, due - 1_000_000, &[START])),
                120 => assert!(port.deliver_at(0, due - 1_000_000, &[STOP])),
                129 => assert!(port.deliver_at(0, due - 1_000_000, &[message])),
                _ => {}
            }
            assert!(port.deliver_at(0, due, &[0xf8]));
            clocks += 1;
            r.settle_ingress();
        } else {
            r.step();
        }
    }
    let player = r.app.player.as_ref().unwrap();
    assert!(!player.is_playing() && player.position() > 80_000, "followed and stopped at {}", player.position());
    (r, dir, path)
}

/// The master's Continue arrives for the very block that applies the reset's Stop: it is already the new
/// session's. The audio thread is told of the replacement at the reset, not when it is handed the new
/// session, frames later. Its own position is read: what the host then shows and plays is #932.
#[test]
fn a_continue_in_the_block_of_the_resets_stop_starts_at_the_new_sessions_start() {
    for command in REPLACED_BY {
        // The block runs once the host is done with the command, or as soon as it submits the Stop.
        for block_at_once in [false, true] {
            let (mut r, _dir, path) = followed_with_next(CONTINUE);
            if block_at_once {
                r.app.player.as_ref().unwrap().run_block_after_next_stop_for_test(512);
            }
            r.run(command, json!({"path": path})).unwrap();
            r.steps(3);
            let player = r.app.player.as_ref().unwrap();
            assert!(player.is_playing(), "{command}, at once {block_at_once}: the Continue plays");
            assert!(just_after(player.position(), 0), "{command}, at once {block_at_once}: plays from {}", player.position());
        }
    }
}

/// The same block, and whose content plays in it: the reset's end is judged once, at its Stop's receipt,
/// and refused while the master plays, so the audio thread is never handed the new session.
#[test]
#[ignore = "#932: New or Open in the block of the master's Start or Continue leaves the old session playing"]
fn a_session_opened_in_the_block_of_the_masters_start_reaches_the_audio_thread() {
    for command in REPLACED_BY {
        for message in [START, CONTINUE] {
            let (mut r, _dir, path) = followed_with_next(message);
            r.run(command, json!({"path": path})).unwrap();
            r.steps(30);
            let player = r.app.player.as_ref().unwrap();
            assert!(player.is_playing(), "{command}, message {message:#x}: the master plays");
            let handed = player.has_requested_session(&r.app.engine.session_arc());
            assert!(handed, "{command}, message {message:#x}: the old session plays on, the host is {:?}", r.app.lifecycle.phase);
        }
    }
}

/// The reset's Stop is refused and tried again on later frames, and meanwhile the master stops and
/// continues: the old session, still with the audio thread, is followed and stopped once more after the
/// replacement was told, so the replacement is told again with each try. That place is not the new
/// session's either: its Continue plays from its start.
#[test]
fn a_place_the_old_session_stopped_at_while_the_resets_stop_was_refused_is_not_the_new_sessions() {
    for command in REPLACED_BY {
        let (mut r, drum, ..) = rig_with_followers("follow-refused-stop", true);
        let dir = transit_test_support::TestDir::new("follow-refused-stop-file");
        let path = dir.path().join("Other.transit");
        r.run("session.save_as", json!({"path": path.to_string_lossy(), "replace": true})).unwrap();
        let (mut asked, mut between, mut first) = (false, false, None);
        frame_loop(&mut r, &drum, 500, 120.0, &mut |n, r| {
            let player = r.app.player.as_ref().unwrap();
            between |= (119..140).contains(&n) && player.is_playing();
            if n > 200 {
                first = first.or(r.app.is_playing().then_some(r.app.engine.transport.position));
            }
            match n {
                24 => vec![(drum.clone(), -1_000_000, START)],
                110 if !asked => {
                    asked = true;
                    player.refuse_stops_for_test(true);
                    r.run(command, json!({"path": path.to_string_lossy()})).expect_err("the reset's Stop is refused");
                    Vec::new()
                }
                114 | 170 => vec![(drum.clone(), -1_000_000, STOP)],
                118 | 200 => vec![(drum.clone(), -1_000_000, CONTINUE)],
                140 => {
                    player.refuse_stops_for_test(false);
                    Vec::new()
                }
                _ => Vec::new(),
            }
        });
        assert!(between, "{command}: the old session was followed again before its Stop");
        let first = first.expect("the new session's Continue played");
        assert!(just_after(first, 0), "{command}: plays from {first}");
    }
}

/// The same refused Stop, between two frames of the host: the master stops the old session, and its
/// Continue arrives for the very block that applies the retried Stop. Being told while the old session
/// played is enough: the place it stopped at is given up at the next block that finds it stopped.
#[test]
fn a_continue_in_the_block_of_the_resets_retried_stop_starts_at_the_new_sessions_start() {
    for command in REPLACED_BY {
        let (mut r, drum, ..) = rig_with_followers("follow-retried-stop", true);
        let dir = transit_test_support::TestDir::new("follow-retried-stop-file");
        let path = dir.path().join("Other.transit").to_string_lossy().into_owned();
        r.run("session.save_as", json!({"path": path, "replace": true})).unwrap();
        let (from, mut asked) = (host(r.frames()), false);
        frame_loop(&mut r, &drum, 270, 120.0, &mut |n, r| match n {
            24 => vec![(drum.clone(), -1_000_000, START)],
            110 if !asked => {
                asked = true;
                r.app.player.as_ref().unwrap().refuse_stops_for_test(true);
                r.run(command, json!({"path": path})).expect_err("the reset's Stop is refused");
                Vec::new()
            }
            114 => vec![(drum.clone(), -1_000_000, STOP)],
            118 => vec![(drum.clone(), -1_000_000, CONTINUE)],
            _ => Vec::new(),
        });
        assert!(asked && r.app.player.as_ref().unwrap().is_playing(), "{command}: the old session is followed again");
        // The Clocks the loop has not sent, up to five beats played in all: the master's beat then falls
        // on the session's start.
        let clocks = (host(r.frames()) - from).div_ceil(1_000_000_000 / 48);
        assert!(clocks < 148, "{command}: {clocks} Clocks");
        let port = r.fake.input_port(&drum).unwrap();
        let due = |n: u64| from + n * 1_000_000_000 / 48;
        for n in clocks..148 {
            while host(r.frames()) < due(n) {
                r.step();
            }
            assert!(port.deliver_at(0, due(n), &[0xf8]));
            r.settle_ingress();
        }
        while host(r.frames()) < due(148) {
            r.step();
        }
        assert!(port.deliver_at(0, due(148) - 1_000_000, &[STOP]));
        r.settle_ingress();
        let player = r.app.player.as_ref().unwrap();
        player.step_device_free();
        let stopped = player.position();
        assert!(!player.is_playing() && stopped > 20_000, "{command}: the old session stopped again, at {stopped}");
        assert!(port.deliver_at(0, due(148) - 500_000, &[CONTINUE]) && port.deliver_at(0, due(148), &[0xf8]));
        r.settle_ingress();
        let player = r.app.player.as_ref().unwrap();
        player.refuse_stops_for_test(false);
        player.run_block_after_next_stop_for_test(512);
        r.app.poll_player();
        let player = r.app.player.as_ref().unwrap();
        assert!(player.is_playing(), "{command}: the Continue plays in the block of the Stop");
        assert!(just_after(player.position(), 0), "{command}: plays from {}", player.position());
    }
}

/// Within one session the place is kept: each Continue goes on, to the beat, where the master's Stop
/// before it stopped playback.
#[test]
fn followed_continues_within_one_session_go_on_where_it_stopped() {
    let (mut r, drum, ..) = rig_with_followers("follow-one-session", true);
    let mut seen: Vec<(u64, bool, i64)> = Vec::new();
    frame_loop(&mut r, &drum, 700, 120.0, &mut |n, r| {
        seen.push((n, r.app.is_playing(), r.app.engine.transport.position));
        match n {
            24 => vec![(drum.clone(), -1_000_000, START)],
            100 | 180 | 260 => vec![(drum.clone(), -1_000_000, STOP)],
            140 | 220 => vec![(drum.clone(), -1_000_000, CONTINUE)],
            _ => Vec::new(),
        }
    });
    goes_on_where_it_stopped(&seen, 100, 140);
    goes_on_where_it_stopped(&seen, 180, 220);
}

/// `seen`: (Clock, playing, position). Stopped at the Clock `stop`, continued at the Clock `go`.
fn goes_on_where_it_stopped(seen: &[(u64, bool, i64)], stop: u64, go: u64) {
    let stopped = seen.iter().find(|s| s.0 == go - 1).unwrap();
    assert!(!stopped.1 && stopped.2 > 40_000, "stopped at Clock {stop}: {stopped:?}");
    let on = seen.iter().find(|s| s.0 >= go && s.1).unwrap();
    assert!((on.2 - stopped.2).abs() < 12_000 + 4_000, "the Continue at Clock {go} plays from {on:?}, stopped at {stopped:?}");
}
