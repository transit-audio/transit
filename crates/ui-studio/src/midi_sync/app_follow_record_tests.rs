#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Recording while following (S7; rig builds; elsewhere these tests say so and check nothing),
//! through the real host frame loop beside the real callback: a MIDI track armed, the drum machine
//! followed under Transport and Clock (the master owns transport), its Clock at 120 BPM against the
//! 120 BPM session (a Clock is 1,000 saved samples).
use super::app_follow_recovery_tests::run_loop;
use super::app_follow_rig_tests::{frame_loop, rig_build};
use super::app_follow_tests::{START, STOP};
use super::app_sync_tests::{Rig, port_json_of};
use crate::host::lifecycle::TransportPhase;
use serde_json::json;
use transit_midi_io::PortKey;
use transit_midi_io::fake::Fake;

/// The rig: one armed MIDI track, the count-in on (so a test sees it is not requested), the drum
/// machine followed and its port open.
fn follow_recording(name: &str) -> (Rig, PortKey) {
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let mut r = Rig::new(fake, name);
    r.until("the input is enumerated", |r| r.app.sync_world().inputs.iter().any(|p| p.name == "Drum"));
    let t = r.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
    r.run("mix.record_arm", json!({"tracks": [t], "value": true})).unwrap();
    r.app.ui.count_in = true;
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport_and_clock"})).unwrap();
    r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    (r, drum)
}

/// What the host and the callback showed before Clock `n`: (Clock, playing, the phase is
/// Recording, the phase waits for its start (WaitingForClock), the state text, the pass's latch
/// position in saved samples).
type Seen = (u64, bool, bool, bool, Option<&'static str>, Option<i64>);

fn seen_now(n: u64, r: &Rig) -> Seen {
    (
        n,
        r.app.is_playing(),
        matches!(r.app.lifecycle.phase, TransportPhase::Recording { .. }),
        matches!(r.app.lifecycle.phase, TransportPhase::WaitingForClock { .. }),
        r.app.status.state(),
        r.app.player.as_ref().unwrap().midi_recording_latch().map(|p| p.position.sample),
    )
}

fn span(seen: &[Seen], from: u64, to: u64, what: &str, ok: &dyn Fn(&Seen) -> bool) {
    let bad: Vec<_> = seen.iter().filter(|s| (from..to).contains(&s.0) && !ok(s)).collect();
    assert!(seen.iter().any(|s| (from..to).contains(&s.0)), "{what}: no step in Clocks {from}..{to}");
    assert!(bad.is_empty(), "{what} in Clocks {from}..{to}: (Clock, playing, recording, waiting, state, latch) {:?}", &bad[..bad.len().min(6)]);
}

/// B4: Record in transit while it follows a stopped drum machine does not start transit (the master
/// owns the transport): the pass waits visibly ("Waiting for external start", Record pending, no
/// count-in) and the device's Start begins playback and the recording together, latched at the
/// followed start (the session's top). A local Stop then ends it.
#[test]
fn record_from_stopped_while_following_waits_for_the_devices_start_and_latches_with_it() {
    if !rig_build() {
        return;
    }
    let (mut r, drum) = follow_recording("rig-follow-record-wait");
    let mut seen: Vec<Seen> = Vec::new();
    let port = drum.clone();
    run_loop(&mut r, 900, &|| port.clone(), &|_| true, &mut |n, r| {
        seen.push(seen_now(n, r));
        match n {
            50 => {
                r.run("transport.record", json!({})).unwrap();
                Vec::new()
            }
            150 => vec![START],
            320 => {
                r.run("transport.stop", json!({})).unwrap();
                Vec::new()
            }
            _ => Vec::new(),
        }
    });
    assert!(seen.last().unwrap().0 > 380, "the loop reached Clock {}", seen.last().unwrap().0);
    span(&seen, 55, 150, "Record while following a stopped device waits for its Start", &|s| {
        !s.1 && s.3 && s.4 == Some("Waiting for external start") && s.5.is_none()
    });
    assert!(seen.iter().all(|s| s.4 != Some("Count-in")), "a count-in was requested while following");
    span(&seen, 156, 320, "the device's Start began playback and the recording together", &|s| s.1 && s.2);
    let latch = seen.iter().find(|s| s.0 == 200).and_then(|s| s.5).expect("no latch");
    assert!((0..2_000).contains(&latch), "the pass latched at {latch}, not at the followed start (the top)");
    span(&seen, 326, 380, "the local Stop ended it", &|s| !s.1 && !s.2 && !s.3);
}

/// B1: a punch on the fly while following plays latches on the followed timeline. The drum machine
/// at 150 BPM against the 120 BPM session: transit plays the master's bars (a Clock is 1,000 saved
/// samples), so Record pressed at the master's Clock 250 latches where the master is then, near
/// (250 - 25) x 1,000 saved samples, not where the elapsed time at one saved sample per frame
/// would put it (four fifths of that).
#[test]
fn a_punch_while_following_latches_at_the_followed_position() {
    if !rig_build() {
        return;
    }
    let (mut r, drum) = follow_recording("rig-follow-record-punch");
    let mut seen: Vec<Seen> = Vec::new();
    let master = drum.clone();
    frame_loop(&mut r, &drum, 900, 150.0, &mut |n, r| {
        seen.push(seen_now(n, r));
        match n {
            24 => vec![(master.clone(), -1_000_000, START)],
            250 => {
                r.run("transport.record", json!({})).unwrap();
                Vec::new()
            }
            _ => Vec::new(),
        }
    });
    span(&seen, 30, 250, "the master's Start plays", &|s| s.1 && !s.2);
    span(&seen, 260, 400, "the punch records while following plays", &|s| s.1 && s.2);
    let latch = seen.iter().find(|s| s.0 == 300).and_then(|s| s.5).expect("no latch");
    let musical = (250 - 25) * 1_000;
    let elapsed = musical * 4 / 5;
    eprintln!("latched at {latch}; the master at {musical}; elapsed time would say {elapsed}");
    assert!((latch - musical).abs() < 4_800, "the punch latched at {latch}, the master was at {musical} (elapsed time: {elapsed})");
}

/// The master's Stop while the pass waits changes nothing (it waits on); a local Stop cancels the
/// wait and nothing is recorded: the device's next Start then starts playback alone.
#[test]
fn a_local_stop_cancels_a_record_waiting_for_the_devices_start() {
    if !rig_build() {
        return;
    }
    let (mut r, drum) = follow_recording("rig-follow-record-cancel");
    let mut seen: Vec<Seen> = Vec::new();
    let port = drum.clone();
    run_loop(&mut r, 700, &|| port.clone(), &|_| true, &mut |n, r| {
        seen.push(seen_now(n, r));
        match n {
            40 => {
                r.run("transport.record", json!({})).unwrap();
                Vec::new()
            }
            80 => vec![STOP],
            120 => {
                r.run("transport.stop", json!({})).unwrap();
                Vec::new()
            }
            200 => vec![START],
            _ => Vec::new(),
        }
    });
    span(&seen, 45, 120, "the pass waits, the master's Stop changing nothing", &|s| !s.1 && s.3 && s.5.is_none());
    span(&seen, 126, 200, "the local Stop cancelled the wait", &|s| !s.1 && !s.3 && s.4 != Some("Waiting for external start"));
    span(&seen, 206, 280, "the device's Start plays, recording nothing", &|s| s.1 && !s.2 && s.5.is_none());
}
