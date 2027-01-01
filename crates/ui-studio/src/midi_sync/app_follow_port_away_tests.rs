#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The followed port goes away while transit follows its clock under Transport and Clock, through
//! the real host frame loop beside the real callback and the real ingress worker. The worker then
//! follows nothing, the callback has no source, and the host shows no followed state: it does not
//! go on believing what the master last said. A local Play waits for the master's Start and is
//! never taken for a join of a master that is gone; no Note speaks of a device that sends clock;
//! "Waiting for clock" is not shown for a Start whose port went away. The master still owns the
//! transport, so when the port returns its Start or Continue starts transit as always.
use super::app_follow_rig_tests::follow_with_clips;
use super::app_follow_tests::{CONTINUE, START};
use super::app_sync_tests::Rig;
use super::follow_wait::{WAITING, WAITING_FOR_CLOCK, Wait};
use crate::host::lifecycle::TransportPhase;
use serde_json::json;
use std::ops::Range;
use transit_midi_io::PortKey;
use transit_playback::player::{FollowRead, Observed};

/// The master's Clock period at 120 BPM, in nanoseconds: 1,000 frames of the 48 kHz session.
const PERIOD_NS: f64 = 60e9 / (24.0 * 120.0);

/// What was shown before Clock `n`: (Clock, playing, the state text, the local Play that waits,
/// the status line, the playhead).
type Shown = (u64, bool, Option<&'static str>, Option<Wait>, String, i64);

/// The host frame loop through the Clocks of `range`, the master's clock at 120 BPM on `port` (a
/// port that is away takes nothing, as a pulled cable). Before Clock `n`, what is shown is written
/// down and `script(n, rig)` gives the transport bytes due 1 ms before it; the Clock itself is
/// delivered when `clock`.
fn clocks(r: &mut Rig, port: &PortKey, range: Range<u64>, clock: bool, script: &mut dyn FnMut(u64, &mut Rig) -> Vec<u8>) -> Vec<Shown> {
    let mut next = super::app_sync_tests::host(r.frames()) as f64;
    let mut n = range.start;
    let mut shown = Vec::new();
    while n < range.end {
        let now = super::app_sync_tests::host(r.frames()) as f64;
        while next <= now && n < range.end {
            shown.push((n, r.app.is_playing(), r.app.status.state(), r.app.follow_wait(), r.app.status.to_string(), r.app.engine.transport.position));
            let bytes = script(n, r);
            if let Some(input) = r.fake.input_port(port) {
                for b in bytes {
                    let _ = input.deliver_at(0, next as u64 - 1_000_000, &[b]);
                }
                if clock {
                    let _ = input.deliver_at(0, next as u64, &[0xf8]);
                }
            }
            n += 1;
            next += PERIOD_NS;
        }
        r.settle_ingress();
        r.step();
    }
    shown
}

fn span(shown: &[Shown], range: Range<u64>, what: &str, ok: &dyn Fn(&Shown) -> bool) {
    assert!(shown.iter().any(|s| range.contains(&s.0)), "{what}: no Clock in {range:?}");
    let bad: Vec<_> = shown.iter().filter(|s| range.contains(&s.0) && !ok(s)).collect();
    assert!(bad.is_empty(), "{what} in Clocks {range:?}: (Clock, playing, state, wait, status, playhead) {:?}", &bad[..bad.len().min(4)]);
}

/// The followed port is unplugged and its loss has gone all the way: the source is missing, the
/// worker follows nothing (its own answer, whatever the host keeps showing), a host frame has
/// read that, and transit is stopped.
///
/// Transit that was playing is stopped on the way by whichever comes first: the source's going
/// away, or a beat without a Clock before the host has seen the port go (Clock Lost). Either way
/// no lost clock is held once the worker follows nothing: the callback drops that mark with the
/// source, in the block after the worker withdrew it, and the host frame of the same step reads
/// that. So what the host then knows of the master is what it shows of it, and nothing else.
fn unplug(r: &mut Rig, drum: &PortKey) {
    r.fake.remove_input(drum);
    r.until("the source is missing", |r| r.app.follow_view(&r.app.sync_world()).state == "missing");
    r.until("the worker follows nothing", |r| r.app.player.as_ref().unwrap().followed_clock() == FollowRead::NothingFollowed);
    r.step();
    r.until("transit is stopped", |r| !r.app.is_playing() && r.app.lifecycle.phase == TransportPhase::Stopped);
    assert_eq!(r.app.player.as_ref().unwrap().follow_clock_lost(), None, "the callback holds a lost clock for a source that is gone");
    assert!(!r.app.midi_sync.follow.lost, "the host holds a lost clock for a source that is gone");
}

/// The same device comes back on its port and is followed again, its port open.
fn plug_in_again(r: &mut Rig, drum: &PortKey) -> PortKey {
    let back = r.fake.add_input_with_id(&drum.name, &drum.id);
    r.until("the device is back and followed", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    back
}

/// A local Play with the source away waits for the master's Start, visibly, and is no join.
fn waits_for_the_masters_start(s: &Shown) -> bool {
    !s.1 && s.2 == Some(WAITING) && s.3 == Some(Wait::External)
}

/// The master's Start plays transit, the port then goes away (with transit still playing, or
/// after transit's own Stop while the master ran on: `stopped_locally`), and Play is pressed. The
/// Play waits for the master's Start for as long as the port is away: nothing plays, the state
/// text is "Waiting for external start" and never "Play pending", and the wait is the one for a
/// Start, not a join of a master the host still believes to be running. Nothing is submitted to
/// the Player for it. The port returns and the wait goes on, until the master sends `back_with`:
/// its Start plays from the top, its Continue from where transit stopped. The saved tempo map is
/// what it was through all of it.
fn a_play_with_the_running_masters_port_away(name: &str, stopped_locally: bool, back_with: u8) {
    let (mut r, drum) = follow_with_clips(name);
    r.out = Some(Vec::new());
    let saved = r.app.engine.session().tempo.clone();
    let before = clocks(&mut r, &drum, 0..100, true, &mut |n, r| match n {
        24 => vec![START],
        60 if stopped_locally => {
            r.run("transport.stop", json!({})).unwrap();
            Vec::new()
        }
        _ => Vec::new(),
    });
    span(&before, 30..60, "the master's Start plays", &|s| s.1);
    span(&before, 65..100, "after Clock 60", &|s| s.1 != stopped_locally);
    assert!(r.app.master_known_running(), "the master is known to be running before its port goes away");
    let stopped_at = r.app.engine.transport.position;

    unplug(&mut r, &drum);
    // No lost clock is held (`unplug`), whatever stopped transit. A held one would make the Play
    // wait as well, for another reason: the host then takes the master's position for unknown,
    // whatever it still shows of the master. Without it the Play waits only because the host
    // shows nothing of a master that is gone.
    assert!(!r.app.master_known_running(), "the host still takes the master for running, its port away");
    let _ = crate::host::submissions::take();
    r.run("transport.play", json!({})).unwrap();
    let away = clocks(&mut r, &drum, 100..300, true, &mut |_, _| Vec::new());
    span(&away, 101..300, "Play with the running master's port away waits for its Start", &waits_for_the_masters_start);
    assert!(!r.app.midi_sync.follow.lost, "a lost clock is held while the port is away");
    assert_eq!(crate::host::submissions::take().0, 0, "the host submitted a start to the Player for the waiting Play");

    let back = plug_in_again(&mut r, &drum);
    let returned = clocks(&mut r, &back, 0..120, true, &mut |n, _| if n == 24 { vec![back_with] } else { Vec::new() });
    span(&returned, 0..24, "the port back, its master sending only Clocks: Play still waits", &waits_for_the_masters_start);
    span(&returned, 30..120, "the master's instruction started transit", &|s| s.1 && s.3.is_none());
    // The master's position at Clock n is n - 25 ticks (1,000 frames each) from its first Clock.
    let playhead = returned.iter().find(|s| s.0 == 34).unwrap().5;
    if back_with == START {
        assert!((0..12_000).contains(&playhead), "the master's Start did not start from the top: {playhead}");
    } else {
        assert!(stopped_at > 30_000, "transit had stopped at {stopped_at}, too near the top to tell a Continue from a Start");
        assert!(
            (stopped_at - 13_000..stopped_at + 25_000).contains(&playhead),
            "the master's Continue did not go on from where transit stopped ({stopped_at}): {playhead}"
        );
    }
    assert_eq!(r.app.engine.session().tempo, saved, "following wrote the saved tempo map");
}

#[test]
fn play_after_the_port_of_a_running_master_went_away_mid_play_waits_for_its_start_from_the_top() {
    a_play_with_the_running_masters_port_away("rig-follow-away-playing", false, START);
}

#[test]
fn play_after_the_port_of_a_running_master_went_away_while_stopped_waits_for_its_start_from_the_top() {
    a_play_with_the_running_masters_port_away("rig-follow-away-stopped", true, START);
}

#[test]
fn play_after_the_port_of_a_running_master_went_away_while_stopped_waits_for_its_continue_from_there() {
    a_play_with_the_running_masters_port_away("rig-follow-away-continue", true, CONTINUE);
}

/// The master sent Clocks and never a Start, and its port goes away. A Play then waits for the
/// master's Start, and no Note says that the device is sending clock: it is gone. (With the port
/// present that Note is shown: `a_local_play_joins_a_running_master_and_waits_visibly_for_a_stopped_one`.)
#[test]
fn play_after_the_port_of_a_master_that_only_sent_clocks_went_away_waits_without_the_sending_clock_note() {
    let (mut r, drum) = follow_with_clips("rig-follow-away-clocks-only");
    r.out = Some(Vec::new());
    let before = clocks(&mut r, &drum, 0..100, true, &mut |_, _| Vec::new());
    span(&before, 0..100, "Clocks without a Start play nothing", &|s| !s.1);
    let state = r.app.midi_sync.follow.clock.expect("the followed state, the port present");
    assert!(state.clock.estimated && state.transport == Observed::Stopped, "the master sends clock and has not started: {state:?}");

    unplug(&mut r, &drum);
    r.run("transport.play", json!({})).unwrap();
    let away = clocks(&mut r, &drum, 100..300, true, &mut |_, _| Vec::new());
    span(&away, 101..300, "Play with the port away waits for the master's Start", &waits_for_the_masters_start);
    span(&away, 101..300, "no Note about a device that sends clock", &|s| !s.4.contains("sending clock") && !s.4.contains("has not seen it start"));
}

/// The master's Start arrived (after a beat of its Clocks) and its port goes away before the first
/// Clock after it. "Waiting for clock" is shown while the port is there, and not once it is away:
/// no Clock can come.
#[test]
fn waiting_for_clock_is_not_shown_once_the_port_of_a_started_master_went_away() {
    let (mut r, drum) = follow_with_clips("rig-follow-away-start-pending");
    r.out = Some(Vec::new());
    clocks(&mut r, &drum, 0..24, true, &mut |_, _| Vec::new());
    clocks(&mut r, &drum, 24..30, false, &mut |n, _| if n == 24 { vec![START] } else { Vec::new() });
    r.until("the master's Start waits for its first Clock", |r| r.app.status.state() == Some(WAITING_FOR_CLOCK));
    assert!(!r.app.is_playing());

    unplug(&mut r, &drum);
    let away = clocks(&mut r, &drum, 30..130, false, &mut |_, _| Vec::new());
    span(&away, 30..130, "the port away: nothing waits for a Clock", &|s| !s.1 && s.2 != Some(WAITING_FOR_CLOCK));
    assert!(!r.app.waiting_for_clock());
}
