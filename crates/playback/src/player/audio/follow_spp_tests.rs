//! Clock follow, Song Position while following in Pattern mode (the only follow mode built, the
//! default; rig builds only). The coordinator's ruling (i) of 2026-12-17, from the maintainer's three
//! authority domains (2026-12-16): in Pattern mode the master owns clock and transport, transit owns
//! its arrangement position, so a Song Position neither relocates nor stops transit, stopped or
//! running. A Song Position still states where the master is: after one, the master's beats fall on
//! its new grid, and a Continue resumes transit's own position on that grid (`follow::target_of`).
//! The slice 1 harness (the ingress worker's follower, the callback's slot, `Audio::fill` block by
//! block) on the three device conditions; Song Position as scripted F2 messages (no device on the
//! rig sends Song Position over USB).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::Presentation;
use super::follow_join_tests::{DEVICES, run_on, until};
use super::follow_tests::{BASE, Ev, Run};
use transit_time::Range;

/// One bar of the 120 BPM session in samples (48 kHz) and in Clock ticks.
const BAR: i64 = 96_000;
const BAR_TICKS: f64 = 96.0;

/// A master at 120 BPM sending Clocks throughout (0.3 ms after their nominal time), its Start 1 ms
/// before the Clock at 0.5 s, and `events` at seconds from `BASE`.
fn master(seconds: f64, events: &[(f64, Ev)]) -> Vec<(u64, Ev)> {
    let period = 60e9 / (24.0 * 120.0);
    let mut out = Vec::new();
    let mut t = BASE as f64;
    let mut started = false;
    while t < BASE as f64 + seconds * 1e9 {
        if !started && t >= BASE as f64 + 0.5e9 {
            out.push((t as u64 - 1_000_000, Ev::Start));
            started = true;
        }
        out.push((t as u64 + 300_000, Ev::Clock));
        t += period;
    }
    out.extend(events.iter().map(|&(s, e)| (BASE + (s * 1e9) as u64, e)));
    out.sort_by_key(|(at, _)| *at);
    out
}

/// The master's Clocks counted from the first Clock after `after` to the presentation of the next
/// block (fractional, by the Clocks' own spacing).
fn count_since(run: &Run, script: &[(u64, Ev)], after: u64) -> f64 {
    let mut clocks = script.iter().filter(|(t, e)| *e == Ev::Clock && *t > after).map(|(t, _)| *t);
    let first = clocks.next().unwrap();
    let period = clocks.next().unwrap() - first;
    (run.presented_at(run.next_frame()) as f64 - first as f64) / period as f64
}

fn at(script: &[(u64, Ev)], what: Ev) -> u64 {
    script.iter().find(|(_, e)| *e == what).unwrap().0
}

/// Transit's arrangement position (Clock ticks from the top) is `want` within a tick, with the
/// cycle `[qa, qb)` wrapping it when given.
fn position_is(run: &Run, want: f64, cycle: Option<(f64, f64)>, what: &str) {
    let want = match cycle {
        Some((qa, qb)) if want >= qb => qa + (want - qa).rem_euclid(qb - qa),
        _ => want,
    };
    let q = run.slot.rendered().q;
    assert!((q - want).abs() < 1.0, "{what}: transit at tick {q:.2}, expected {want:.2}");
}

/// `a_running_song_position_neither_moves_nor_stops_transit`: the master runs from its Start; a
/// Song Position while it runs (off the beat, inside the cycle and outside it) leaves transit
/// playing where it was, counting on; transit's own Stop and a local Play then join where transit
/// would be had it started with the master's Start (the Song Position moved nothing of transit's).
#[test]
fn a_running_song_position_neither_moves_nor_stops_transit() {
    for device in DEVICES {
        // No cycle; a Song Position to sixteenth 37 (bar 3, off the beat).
        running(device, None, 37);
        // Cycle bars 3 to 4: a Song Position inside it (sixteenth 36, bar 3 beat 2) and outside it
        // (sixteenth 100, bar 7).
        running(device, Some((2 * BAR, 4 * BAR)), 36);
        running(device, Some((2 * BAR, 4 * BAR)), 100);
    }
    super::external::FRAME_NS.set(None);
}

fn running(device: (u32, usize, f64, Presentation), cycle: Option<(i64, i64)>, spp: u16) {
    let what = format!("device {device:?}, cycle {cycle:?}, Song Position {spp}");
    let script = master(10.0, &[(3.000_15, Ev::SongPosition(spp)), (4.200_15, Ev::SongPosition(spp + 3))]);
    let mut run = run_on(device);
    let cycle_ticks = cycle.map(|(a, b)| (a as f64 / BAR as f64 * BAR_TICKS, b as f64 / BAR as f64 * BAR_TICKS));
    if let Some((start, end)) = cycle {
        run.audio.shared.follow_cycle.set(Some(Range { start, end }));
    }
    let top = cycle_ticks.map_or(0.0, |c| c.0);
    let start = at(&script, Ev::Start);
    until(&mut run, &script, BASE + 2_900_000_000);
    assert!(run.audio.transport.playing, "{what}: the master's Start did not start transit");
    position_is(&run, top + count_since(&run, &script, start), cycle_ticks, &format!("{what}, before the Song Position"));
    until(&mut run, &script, BASE + 6_000_000_000);
    assert!(run.audio.transport.playing, "{what}: a running Song Position stopped transit");
    assert_eq!((run.audio.follow.starts, run.audio.follow.stops), (1, 0), "{what}: a running Song Position restarted or stopped transit");
    position_is(&run, top + count_since(&run, &script, start), cycle_ticks, &format!("{what}, after two Song Positions"));
    // Transit's own Stop, then a local Play: it joins where transit would be had it started with
    // the master's Start.
    run.control.stop().unwrap();
    until(&mut run, &script, BASE + 6_500_000_000);
    assert!(!run.audio.transport.playing, "{what}: the local Stop did not stop");
    run.audio.shared.follow_cycle.request_join();
    until(&mut run, &script, BASE + 8_000_000_000);
    assert_eq!(run.audio.follow.starts, 2, "{what}: the local Play after a running Song Position did not join");
    position_is(&run, top + count_since(&run, &script, start), cycle_ticks, &format!("{what}, the join"));
}

/// `a_stopped_song_position_changes_nothing_and_a_continue_resumes_on_its_grid`: the master stops,
/// sends a Song Position (off the beat; outside the cycle when there is one), and Continues:
/// stopped, transit moves nowhere; at the Continue it resumes its own retained position, moved to
/// the nearest position on the master's new beat grid (the Song Position's sixteenth sets the grid),
/// and counts on from there; with a cycle the resumed position is inside it and wraps.
#[test]
fn a_stopped_song_position_changes_nothing_and_a_continue_resumes_on_its_grid() {
    for device in DEVICES {
        stopped(device, None, 5);
        stopped(device, Some((0, 2 * BAR)), 100);
    }
    super::external::FRAME_NS.set(None);
}

fn stopped(device: (u32, usize, f64, Presentation), cycle: Option<(i64, i64)>, spp: u16) {
    let what = format!("device {device:?}, cycle {cycle:?}, Song Position {spp}");
    let script = master(9.0, &[(3.000_15, Ev::Stop), (3.5, Ev::SongPosition(spp)), (4.199, Ev::Continue)]);
    let mut run = run_on(device);
    let cycle_ticks = cycle.map(|(a, b)| (a as f64 / BAR as f64 * BAR_TICKS, b as f64 / BAR as f64 * BAR_TICKS));
    if let Some((start, end)) = cycle {
        run.audio.shared.follow_cycle.set(Some(Range { start, end }));
    }
    until(&mut run, &script, BASE + 3_300_000_000);
    assert!(!run.audio.transport.playing, "{what}: the master's Stop did not stop");
    let retained = run.slot.rendered().q;
    let parked = run.audio.transport.render_position;
    until(&mut run, &script, BASE + 4_100_000_000);
    assert_eq!((run.audio.transport.playing, run.audio.transport.render_position), (false, parked), "{what}: a stopped Song Position moved transit");
    assert!((run.slot.rendered().q - retained).abs() < 1e-9, "{what}: a stopped Song Position changed transit's retained position");
    let origin = f64::from(spp) * 6.0;
    let resumed = origin + 24.0 * ((retained - origin) / 24.0).round();
    assert!((resumed - retained).abs() <= 12.0);
    until(&mut run, &script, BASE + 7_000_000_000);
    assert!(run.audio.transport.playing, "{what}: the Continue did not resume");
    assert_eq!((run.audio.follow.starts, run.audio.follow.stops), (2, 1), "{what}");
    let continued = at(&script, Ev::Continue);
    position_is(&run, resumed + count_since(&run, &script, continued), cycle_ticks, &format!("{what}, after the Continue"));
}

/// `pending_start_spp_cannot_retarget_the_later_join` (the plan's S4 test): a Song Position after
/// the master's Start and before its first Clock moves neither the Start's target (the top) nor a
/// later join's.
#[test]
fn pending_start_spp_cannot_retarget_the_later_join() {
    for device in DEVICES {
        let what = format!("device {device:?}");
        let period: f64 = 60e9 / (24.0 * 120.0);
        // The Start 1 ms before the Clock at 0.5 s; the Song Position 0.5 ms before that Clock.
        let first = (BASE as f64 + period * (0.5e9 / period).ceil()) as u64;
        let script = master(6.0, &[(((first - BASE) as f64 - 500_000.0) / 1e9, Ev::SongPosition(64))]);
        let mut run = run_on(device);
        until(&mut run, &script, BASE + 2_000_000_000);
        let start = at(&script, Ev::Start);
        position_is(&run, count_since(&run, &script, start), None, &format!("{what}, the Start"));
        run.control.stop().unwrap();
        until(&mut run, &script, BASE + 2_500_000_000);
        run.audio.shared.follow_cycle.request_join();
        until(&mut run, &script, BASE + 4_000_000_000);
        assert_eq!(run.audio.follow.starts, 2, "{what}: the join");
        position_is(&run, count_since(&run, &script, start), None, &format!("{what}, the join"));
    }
    super::external::FRAME_NS.set(None);
}
