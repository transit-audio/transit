//! Clock follow slice 6, recovery, end to end (rig builds only): Clock Lost under Transport and
//! Clock (its default Stop; the maintainer's follower model, 2026-12-16: "sudden loss of clock ->
//! nothing to schedule against - immediate stop"). The slice 1 harness (the ingress worker's
//! follower, the callback's slot, `Audio::fill` block by block from dirty buffers) on the three
//! device conditions, a 120 BPM session with the click on. Every fixture asserts what is heard
//! after the loss (silence: the Round 11 invariant, stopped means silent) and that nothing but the
//! master's next Start starts transit again.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::Presentation;
use super::follow_join_tests::{DEVICES, run_on, until};
use super::follow_tests::{BASE, Ev};

/// The master at 120 BPM: Clocks from `BASE` (0.3 ms late) except in `[gap.0, gap.1)` seconds, its
/// Start 1 ms before the Clock at 0.5 s, and `events` at seconds from `BASE`.
fn master(seconds: f64, gap: (f64, f64), events: &[(f64, Ev)]) -> Vec<(u64, Ev)> {
    let period = 60e9 / (24.0 * 120.0);
    let mut out = Vec::new();
    let mut t = BASE as f64;
    let mut started = false;
    while t < BASE as f64 + seconds * 1e9 {
        let s = (t - BASE as f64) / 1e9;
        if !started && s >= 0.5 {
            out.push((t as u64 - 1_000_000, Ev::Start));
            started = true;
        }
        if !(gap.0..gap.1).contains(&s) {
            out.push((t as u64 + 300_000, Ev::Clock));
        }
        t += period;
    }
    out.extend(events.iter().map(|&(s, e)| (BASE + (s * 1e9) as u64, e)));
    out.sort_by_key(|(at, _)| *at);
    out
}

/// `clock_lost_stops_within_a_beat_into_silence_and_only_the_masters_start_restarts`: the master's
/// Clocks stop at 3 s while it plays (no Stop). Transit stops one beat after the last Clock (within
/// two callbacks), reports Clock Lost, and is silent from then on; a local Play while the clock is
/// silent starts nothing; the Clocks return at 5 s without a Start: transit does not start by
/// itself, and a local Play does not join (the follower lost the count: the return after a silence
/// is a known break); the master's Start at 8 s starts it from the top and ends Clock Lost.
#[test]
fn clock_lost_stops_within_a_beat_into_silence_and_only_the_masters_start_restarts() {
    for device in DEVICES {
        clock_lost(device);
    }
    super::external::FRAME_NS.set(None);
}

fn clock_lost(device: (u32, usize, f64, Presentation)) {
    let what = format!("device {device:?}");
    let script = master(10.0, (3.0, 5.0), &[(7.999, Ev::Stop), (8.0, Ev::Start)]);
    let last = script.iter().rfind(|(t, e)| *e == Ev::Clock && *t < BASE + 3_000_000_000).unwrap().0;
    let expiry = last + (24.0 * 60e9 / (24.0 * 120.0)) as u64;
    let mut run = run_on(device);
    until(&mut run, &script, BASE + 2_900_000_000);
    assert!(run.audio.transport.playing, "{what}: the master's Start did not start");
    let callback_ns = (run.callback as f64 * 1e9 / device.2) as u64;
    while run.audio.transport.playing {
        assert!(run.presented_at(run.next_frame()) < expiry + 2 * callback_ns + 10_000_000, "{what}: Clock Lost did not stop transit");
        run.block(&script, false);
    }
    let stopped_at = run.presented_at(run.next_frame());
    assert!(stopped_at + 2 * callback_ns > expiry, "{what}: stopped {} ms before the clock was lost", (expiry - stopped_at) as f64 / 1e6);
    let rendered = run.slot.rendered();
    // (`why` is the last block's: a callback can render a block after the one that stopped.)
    assert_eq!(rendered.clock_lost, Some(1), "{what}: Clock Lost not reported");
    let quiet = run.left.len() + (0.1 * device.2) as usize;
    // A local Play while the clock is silent.
    until(&mut run, &script, BASE + 3_700_000_000);
    run.audio.shared.follow_cycle.request_join();
    until(&mut run, &script, BASE + 4_900_000_000);
    assert!(!run.audio.transport.playing, "{what}: a local Play joined a silent master");
    // The Clocks return without a Start, and a local Play.
    until(&mut run, &script, BASE + 6_000_000_000);
    assert!(!run.audio.transport.playing, "{what}: the returning clock restarted transit by itself");
    run.audio.shared.follow_cycle.request_join();
    until(&mut run, &script, BASE + 7_900_000_000);
    assert!(!run.audio.transport.playing, "{what}: a local Play joined a count the follower lost");
    assert_eq!(run.slot.rendered().clock_lost, Some(1), "{what}: Clock Lost ended without a start");
    let silent_to = run.left.len();
    let loud: Vec<usize> = (quiet..silent_to).filter(|&f| run.left[f] != 0.0).collect();
    assert!(
        loud.is_empty(),
        "{what}: {} frames sound after Clock Lost, the first {} frames after it",
        loud.len(),
        loud.first().map_or(0, |f| f - quiet)
    );
    // The master's Start: from the top.
    until(&mut run, &script, BASE + 9_000_000_000);
    assert!(run.audio.transport.playing, "{what}: the master's Start after Clock Lost did not start");
    let r = run.slot.rendered();
    assert!(r.q < 72.0, "{what}: the Start did not start from the top (tick {:.1})", r.q);
    assert_eq!(r.clock_lost, None, "{what}: Clock Lost still reported after a start");
    assert_eq!((run.audio.follow.starts, run.audio.follow.stops), (2, 1), "{what}");
}

/// `a_local_stop_works_while_the_clock_fades_out`: the master's Clocks stop; before the loss is
/// declared (within the beat), transit's own Stop stops it at once into silence, and the later
/// expiry neither starts nor stops anything.
#[test]
fn a_local_stop_works_while_the_clock_fades_out() {
    for device in DEVICES {
        let what = format!("device {device:?}");
        let script = master(6.0, (3.0, 6.0), &[]);
        let mut run = run_on(device);
        until(&mut run, &script, BASE + 3_100_000_000);
        assert!(run.audio.transport.playing, "{what}: not playing before the loss");
        run.control.stop().unwrap();
        until(&mut run, &script, BASE + 3_200_000_000);
        assert!(!run.audio.transport.playing, "{what}: the local Stop did not stop while the clock was fading");
        let quiet = run.left.len();
        until(&mut run, &script, BASE + 5_000_000_000);
        assert!(!run.audio.transport.playing, "{what}: something restarted transit");
        assert!(run.left[quiet..].iter().all(|x| *x == 0.0), "{what}: sound after the local Stop");
        assert_eq!((run.audio.follow.starts, run.audio.follow.stops), (1, 1), "{what}");
    }
    super::external::FRAME_NS.set(None);
}
