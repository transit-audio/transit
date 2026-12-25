//! Clock follow across a session replacement (#928): where following stopped, and the target resolved for
//! the master's running anchor, are places of the session that was followed there. The slice 1 harness (the
//! ingress worker's follower, the callback's slot, `Audio::fill` block by block) on the three device
//! conditions, the replacement handed to the callback as the host hands it (`Shared::follow_cycle`). A
//! master at 120 BPM against a 120 BPM session: a second is 48 Clock ticks, a tick 1,000 session samples.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::{Arrangement, Presentation};
use super::follow_join_tests::{DEVICES, run_on, until};
use super::follow_tests::{BASE, Ev, Run};

type Device = (u32, usize, f64, Presentation);

fn at(seconds: f64) -> u64 {
    BASE + (seconds * 1e9) as u64
}

/// Clocks at 120 BPM for `seconds`, 0.3 ms after their nominal time, and `events` (seconds from `BASE`).
fn master(seconds: f64, events: &[(f64, Ev)]) -> Vec<(u64, Ev)> {
    let clocks = (0..(seconds * 48.0) as u64).map(|n| (BASE + n * 1_000_000_000 / 48 + 300_000, Ev::Clock));
    let mut out: Vec<_> = clocks.chain(events.iter().map(|&(s, e)| (at(s), e))).collect();
    out.sort_by_key(|(at, _)| *at);
    out
}

fn stopped(run: &Run) -> bool {
    !run.audio.transport.playing && run.audio.follow.arrangement == Arrangement::Idle
}

/// The base of the followed playback in progress (Clock ticks from the top).
fn base(run: &Run, what: &str) -> f64 {
    match run.audio.follow.arrangement {
        Arrangement::Playing { base, .. } => base,
        Arrangement::Idle => panic!("{what}: following does not play (why {:?})", run.audio.follow.why),
    }
}

/// Followed from 0.5 s to 3 s (120 ticks), then the session is replaced, stopped or as it plays, and
/// stands at `place`; the master's Continue at 4 s plays from there. The new session's own place is then
/// kept: stopped after 2 s, the next Continue goes on where it stopped. Nothing allocates.
#[test]
fn a_continue_in_a_session_that_replaced_another_plays_from_where_the_new_one_stands() {
    for device in DEVICES {
        for while_playing in [false, true] {
            for place in [0i64, 48_000] {
                replaced(device, while_playing, place);
            }
        }
    }
    super::external::FRAME_NS.set(None);
}

fn replaced(device: Device, while_playing: bool, place: i64) {
    let what = format!("device {device:?}, replaced while playing {while_playing}, at {place}");
    let events = [(0.51, Ev::Start), (3.01, Ev::Stop), (4.01, Ev::Continue), (6.01, Ev::Stop), (7.01, Ev::Continue)];
    let script = master(9.0, &events);
    let mut run = run_on(device);
    until(&mut run, &script, at(if while_playing { 2.5 } else { 3.3 }));
    assert_eq!(!stopped(&run), while_playing, "{what}: before the replacement");
    run.audio.shared.follow_cycle.begin_session(0);
    if while_playing {
        run.control.stop().unwrap();
        run.block(&script, true);
        run.block(&script, true);
    }
    assert!(stopped(&run), "{what}: the replacement's Stop");
    run.audio.shared.follow_cycle.set_resume(place);
    until(&mut run, &script, at(3.9));
    assert!(stopped(&run), "{what}: stopped until the master's Continue");
    until(&mut run, &script, at(4.2));
    assert_eq!(base(&run, &what), place as f64 / 1_000.0, "{what}: the Continue");
    until(&mut run, &script, at(6.5));
    assert!(stopped(&run), "{what}: the master's Stop");
    let kept = run.audio.follow.retained.unwrap();
    assert!((kept - (place as f64 / 1_000.0 + 96.0)).abs() < 3.0, "{what}: stopped at {kept}");
    until(&mut run, &script, at(7.2));
    assert!((base(&run, &what) - kept).abs() <= 12.0, "{what}: the second Continue resumed at {}, not near {kept}", base(&run, &what));
    let heap = run.measured();
    assert!(heap.iter().all(|h| h.is_zero()), "{what}: the replacement allocated on the callback: {heap:?}");
}

/// A session that replaced a replacement is one too: its first Continue plays from its own start, and
/// from then on the place following stopped at in it is kept, as in the one before.
#[test]
fn each_of_two_replacements_begins_at_its_own_start_and_then_keeps_its_own_place() {
    let events = [
        (0.51, Ev::Start),
        (3.01, Ev::Stop),
        (4.01, Ev::Continue),
        (6.01, Ev::Stop),
        (7.01, Ev::Continue),
        (9.01, Ev::Stop),
        (10.01, Ev::Continue),
    ];
    let script = master(11.0, &events);
    for device in DEVICES {
        let mut run = run_on(device);
        until(&mut run, &script, at(3.5));
        for (which, resumes) in [("the first", 4.2), ("the second", 7.2)] {
            let what = format!("device {device:?}, {which} replacement");
            assert!(stopped(&run) && run.audio.follow.retained.is_some_and(|q| q > 90.0), "{what}: the session before was followed");
            run.audio.shared.follow_cycle.begin_session(0);
            until(&mut run, &script, at(resumes));
            assert_eq!(base(&run, &what), 0.0, "{what}: its first Continue");
            until(&mut run, &script, at(resumes + 2.3));
        }
        let what = format!("device {device:?}");
        assert!(stopped(&run), "{what}: the master's last Stop");
        let kept = run.audio.follow.retained.expect("the second replacement's own place");
        assert!((kept - 96.0).abs() < 3.0, "{what}: stopped at {kept}");
        until(&mut run, &script, at(10.2));
        assert!((base(&run, &what) - kept).abs() <= 12.0, "{what}: resumed at {}, not near {kept}", base(&run, &what));
    }
    super::external::FRAME_NS.set(None);
}

/// The replacement and the master's Continue reach the callback in one block: the Continue is already the
/// new session's.
#[test]
fn a_continue_in_the_replacements_own_block_is_the_new_sessions() {
    for device in DEVICES {
        let what = format!("device {device:?}");
        let script = master(6.0, &[(0.51, Ev::Start), (3.01, Ev::Stop), (4.01, Ev::Continue)]);
        let mut run = run_on(device);
        until(&mut run, &script, at(3.5));
        while run.slot.read().unwrap().is_some_and(|s| s.master.continue_seq.is_none()) {
            // What is replaced now is taken in the block after this one, with whatever arrived for it.
            run.audio.shared.follow_cycle.begin_session(0);
            run.block(&script, false);
        }
        until(&mut run, &script, at(4.3));
        assert_eq!(base(&run, &what), 0.0, "{what}");
    }
    super::external::FRAME_NS.set(None);
}

/// A master runs on from its Continue through the replacement: a local Play in the new session joins it
/// on its beats, counted from the new session's start and not from the old one's place.
#[test]
fn a_play_that_joins_a_master_running_since_its_continue_joins_in_the_new_session() {
    for device in DEVICES {
        let what = format!("device {device:?}");
        let script = master(9.0, &[(0.51, Ev::Start), (3.01, Ev::Stop), (4.01, Ev::Continue)]);
        let mut run = run_on(device);
        until(&mut run, &script, at(5.0));
        assert!(base(&run, &what) > 100.0, "{what}: the Continue in the session before");
        run.audio.shared.follow_cycle.begin_session(0);
        run.control.stop().unwrap();
        until(&mut run, &script, at(6.0));
        assert!(stopped(&run), "{what}: a master running through the replacement restarts nothing");
        run.audio.shared.follow_cycle.request_join();
        until(&mut run, &script, at(6.2));
        assert_eq!(base(&run, &what), 0.0, "{what}: the join's target");
    }
    super::external::FRAME_NS.set(None);
}

/// Only a session that replaced another one is entered where the host's session stands. In the first
/// one a Continue before anything was followed plays from the top, as it did.
#[test]
fn without_a_replacement_the_hosts_place_changes_nothing() {
    for device in DEVICES {
        let what = format!("device {device:?}");
        let script = master(5.0, &[(1.01, Ev::Continue), (2.01, Ev::Stop), (3.01, Ev::Continue)]);
        let mut run = run_on(device);
        run.audio.shared.follow_cycle.set_resume(480_000);
        until(&mut run, &script, at(1.2));
        assert_eq!(base(&run, &what), 0.0, "{what}: the first Continue");
        until(&mut run, &script, at(2.5));
        let kept = run.audio.follow.retained.unwrap();
        until(&mut run, &script, at(3.2));
        assert!((base(&run, &what) - kept).abs() <= 12.0, "{what}: the second Continue");
    }
    super::external::FRAME_NS.set(None);
}
