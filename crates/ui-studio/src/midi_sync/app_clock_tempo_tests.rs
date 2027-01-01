#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Clock follow checkpoint 1a end to end: a scripted fake input port (Clocks with arrival stamps
//! the test sets) through the real Player's ingress worker and the received unit, to the published
//! state and the texts the tempo field, EXT's Tempo row and the `midi.sync` reply show. Time is
//! the script's stamps only: nothing here reads or asserts a wall-clock time.
use super::app_sync_tests::{Rig, port_json_of};
use serde_json::json;
use transit_midi_io::PortKey;
use transit_midi_io::fake::Fake;
use transit_playback::player::{FollowState, MasterPosition, Observed};

const CLOCK: u8 = 0xf8;
const START: u8 = 0xfa;
const STOP: u8 = 0xfc;
/// The script's first stamp.
const T0: u64 = 5_000_000_000;
/// Up to this much jitter either way before the 1 ms grid (the rig's Digitakt: interval sd 0.30 ms).
const JITTER_NS: f64 = 250_000.0;
/// The saved tempo: what the field falls back to before a measurement (distinct from the device).
const SAVED: f64 = 100.0;

/// The device's Clocks: a period, jitter from a fixed seed, stamps floored to a 1 ms grid (the
/// driver stamps on the rig are whole milliseconds).
struct Script {
    at: f64,
    seed: u64,
}

impl Script {
    /// The next stamp at `bpm`, up to `jitter_ns` either way before the 1 ms grid.
    fn next(&mut self, bpm: f64, jitter_ns: f64) -> u64 {
        self.at += 60e9 / (24.0 * bpm);
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        let unit = (self.seed >> 11) as f64 / (1u64 << 53) as f64;
        let jittered = self.at + (unit * 2.0 - 1.0) * jitter_ns;
        (jittered / 1e6).floor() as u64 * 1_000_000
    }
}

fn state(r: &Rig) -> Option<FollowState> {
    r.app.midi_sync.follow.clock
}

/// Delivers `bytes` at `stamp`, then steps until the worker published `clocks` Clocks.
fn deliver(r: &mut Rig, key: &PortKey, stamp: u64, bytes: &[u8], clocks: u64) {
    assert!(r.fake.input_port(key).unwrap().deliver_at(0, stamp, bytes));
    r.until("the worker published the delivered Clocks", |r| state(r).is_some_and(|s| s.clock.received == clocks));
}

/// Delivers a transport byte and steps until the unit observes `observed`.
fn instruct(r: &mut Rig, key: &PortKey, stamp: u64, byte: u8, observed: Observed) {
    assert!(r.fake.input_port(key).unwrap().deliver_at(0, stamp, &[byte]));
    r.until("the unit observed the instruction", |r| state(r).is_some_and(|s| s.transport == observed));
}

/// `Drum` chosen with Transport and Clock and followed, its port attached and the worker
/// following it.
fn following_clock(name: &str) -> (Rig, PortKey) {
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let mut r = Rig::new(fake, name);
    r.app.set_tempo_at(0, SAVED, None);
    r.until("the input is enumerated", |r| r.app.sync_world().inputs.iter().any(|p| p.name == "Drum"));
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport_and_clock"})).unwrap();
    r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the worker follows the source", |r| state(r).is_some());
    r.until_session_plays();
    (r, drum)
}

/// How far the tracked tempo may be from the device's: the stamps' error span (the jitter either
/// way plus the 1 ms grid) over the unit's 12-interval window at `bpm`.
fn tolerance(bpm: f64) -> f64 {
    bpm * (2.0 * JITTER_NS + 1e6) / (12.0 * 60e9 / (24.0 * bpm))
}

/// Steady 120 BPM with jitter, a step to 180, Stop, silence: the field shows the tempo transit
/// shows (the last second's Clocks, refreshed four times a second; display only) in its usual form,
/// through the real worker, and `midi.sync` reports both the shown and the tracked value.
#[test]
fn the_followed_tempo_is_shown_steady_through_jitter_follows_a_step_and_holds_through_stop_and_silence() {
    let (mut r, drum) = following_clock("clock-tempo-e2e");
    let tempo = |r: &Rig| r.app.followed_tempo().expect("following Transport and Clock");
    assert_eq!(tempo(&r).text(), "100.00 BPM", "before any Clock: the saved tempo");

    // Fewer than two distinct stamps: three Clocks in one delivery share one stamp. The unit has no
    // estimate, so nothing is tracked.
    let mut clocks = 0;
    clocks += 3;
    deliver(&mut r, &drum, T0, &[CLOCK, CLOCK, CLOCK], clocks);
    let s = state(&r).unwrap();
    assert_eq!(s.clock.tracked_ns, None, "no tempo from one distinct stamp: {s:?}");
    assert_eq!(tempo(&r).text(), "100.00 BPM", "still the saved tempo");

    // The device starts and plays at 120 for ten seconds (480 Clocks), its stamps jittered by up
    // to 0.25 ms and floored to the 1 ms grid; read every six Clocks once the window holds only
    // Clocks after the Start.
    let mut script = Script { at: T0 as f64, seed: 0x9e37_79b9_7f4a_7c15 };
    instruct(&mut r, &drum, T0 + 10_000_000, START, Observed::StartPending);
    let mut worst: f64 = 0.0;
    for batch in 0..80 {
        for _ in 0..6 {
            clocks += 1;
            let stamp = script.next(120.0, JITTER_NS);
            deliver(&mut r, &drum, stamp, &[CLOCK], clocks);
        }
        let s = state(&r).unwrap();
        assert_eq!(s.transport, Observed::Running);
        let bpm = s.tracked_bpm().unwrap();
        let shown = s.shown_bpm().unwrap();
        assert_eq!(tempo(&r).text(), format!("{shown:.2} BPM"), "the field shows the shown tempo");
        if batch >= 3 {
            worst = worst.max((bpm - 120.0).abs());
        }
    }
    assert!(worst <= tolerance(120.0), "tracked within {} BPM of 120: worst {worst}", tolerance(120.0));

    // The pattern switches to 180: once the window holds only Clocks at 180 the field reads 180
    // within the tolerance.
    let mut worst: f64 = 0.0;
    for batch in 0..60 {
        for _ in 0..4 {
            clocks += 1;
            let stamp = script.next(180.0, JITTER_NS);
            deliver(&mut r, &drum, stamp, &[CLOCK], clocks);
        }
        let s = state(&r).unwrap();
        let bpm = s.tracked_bpm().unwrap();
        assert_eq!(tempo(&r).text(), format!("{:.2} BPM", s.shown_bpm().unwrap()));
        if batch >= 4 {
            worst = worst.max((bpm - 180.0).abs());
        }
    }
    assert!(worst <= tolerance(180.0), "tracked within {} BPM of 180: worst {worst}", tolerance(180.0));
    let (last, tracked) = (state(&r).unwrap().shown_bpm().unwrap(), state(&r).unwrap().tracked_bpm().unwrap());
    assert!((last - 180.0).abs() <= 0.5, "the shown tempo reads 180 within 0.5 BPM: {last}");

    // Stop, then silence: transport stops, the field keeps the last tracked tempo; nothing changes it.
    let stop_at = script.at as u64 + 1_000_000;
    instruct(&mut r, &drum, stop_at, STOP, Observed::Stopped);
    let stopped = state(&r).unwrap();
    assert_eq!((stopped.master_position, stopped.clock.ticks), (MasterPosition::default(), None));
    r.steps(32);
    assert_eq!(state(&r).unwrap(), stopped, "silence publishes nothing new");
    assert_eq!(tempo(&r).text(), format!("{last:.2} BPM"));
    let reply = r.run("midi.sync", json!({})).unwrap();
    assert_eq!(reply["clock"]["field"], json!(format!("{last:.2} BPM")), "{reply}");
    assert_eq!(reply["clock"]["bpm"], json!(last), "the displayed value: {reply}");
    assert_eq!(reply["clock"]["tracked_bpm"], json!(tracked), "the raw tracked value: {reply}");
    assert_eq!(reply["clock"]["transport"], json!("Stopped"), "{reply}");
}

/// A read that could not be made leaves what was shown; a worker that follows nothing empties it.
/// The two never give the same answer while something is shown.
#[test]
fn a_read_that_could_not_be_made_keeps_what_was_shown_and_nothing_followed_empties_it() {
    use super::clock_tempo::shown_after;
    use transit_playback::player::FollowRead;
    let mut shown = FollowState::opened(4, 1);
    shown.clock.received = 48;
    let mut newer = shown;
    newer.clock.received = 49;
    assert_eq!(shown_after(FollowRead::State(newer), Some(shown), 4), Some(newer), "a state read is shown");
    assert_eq!(shown_after(FollowRead::NotReadableNow, Some(shown), 4), Some(shown), "not read: the last state stays");
    assert_eq!(shown_after(FollowRead::NothingFollowed, Some(shown), 4), None, "nothing followed: nothing shown");
    assert_eq!(shown_after(FollowRead::NotReadableNow, None, 4), None, "not read, and nothing was shown");
    assert_eq!(shown_after(FollowRead::NothingFollowed, None, 4), None);
}

/// A frame without a Player could not read the followed clock, so what was shown stays; only a
/// frame in which no clock is to be followed, or a worker that follows nothing, empties it.
#[test]
fn a_frame_without_a_player_keeps_what_was_shown_and_a_frame_that_follows_no_clock_empties_it() {
    use super::clock_tempo::{frame_read, shown_after};
    use transit_playback::player::FollowRead;
    let shown = FollowState::opened(4, 1);
    assert_eq!(frame_read(true, || None), FollowRead::NotReadableNow, "following, no Player");
    assert_eq!(shown_after(frame_read(true, || None), Some(shown), 4), Some(shown));
    for player in [None, Some(FollowRead::State(shown)), Some(FollowRead::NotReadableNow), Some(FollowRead::NothingFollowed)] {
        assert_eq!(frame_read(false, || player), FollowRead::NothingFollowed, "no clock to follow: {player:?}");
        assert_eq!(shown_after(frame_read(false, || player), Some(shown), 4), None);
    }
    for read in [FollowRead::State(shown), FollowRead::NotReadableNow, FollowRead::NothingFollowed] {
        assert_eq!(frame_read(true, || Some(read)), read, "the Player's answer is passed on as it is");
    }
    let asked = std::cell::Cell::new(false);
    frame_read(false, || {
        asked.set(true);
        None
    });
    assert!(!asked.get(), "the Player is not asked while no clock is to be followed");
}

/// Only the current source generation's state is shown or kept: another generation's state is not
/// shown and does not empty what this generation shows, and a state kept from an earlier
/// generation does not outlive it.
#[test]
fn only_the_current_generation_is_shown_or_kept() {
    use super::clock_tempo::shown_after;
    use transit_playback::player::FollowRead;
    let (earlier, current) = (FollowState::opened(3, 1), FollowState::opened(4, 2));
    assert_eq!(shown_after(FollowRead::State(earlier), Some(current), 4), Some(current), "the earlier follower's last state");
    assert_eq!(shown_after(FollowRead::State(earlier), None, 4), None);
    assert_eq!(shown_after(FollowRead::NotReadableNow, Some(earlier), 4), None, "a new generation keeps nothing of the old");
    assert_eq!(shown_after(FollowRead::State(earlier), Some(earlier), 4), None);
}

/// Through the real worker: the followed port goes away, so the worker follows nothing and the
/// surfaces empty (the field is back at the saved tempo and `midi.sync` names no clock state),
/// while transit still follows the missing source.
#[test]
fn the_followed_state_empties_when_the_followed_port_goes_away() {
    let (mut r, drum) = following_clock("clock-tempo-port-gone");
    let mut script = Script { at: T0 as f64, seed: 0x9e37_79b9_7f4a_7c15 };
    for clocks in 1..=48 {
        let stamp = script.next(120.0, 0.0);
        deliver(&mut r, &drum, stamp, &[CLOCK], clocks);
    }
    let shown = state(&r).unwrap().shown_bpm().expect("a tempo after two beats of Clocks");
    assert_eq!(r.app.followed_tempo().unwrap().text(), format!("{shown:.2} BPM"));
    r.fake.remove_input(&drum);
    r.until("the source is missing", |r| r.app.follow_view(&r.app.sync_world()).state == "missing");
    r.until("the worker follows nothing", |r| state(r).is_none());
    assert!(r.app.following_clock(), "the missing source is still the one transit follows");
    assert_eq!(r.app.followed_tempo().unwrap().text(), "100.00 BPM", "the saved tempo, as before any Clock");
    let reply = r.run("midi.sync", json!({})).unwrap();
    assert_eq!(reply["clock"]["following"], json!(true), "{reply}");
    assert_eq!((&reply["clock"]["bpm"], &reply["clock"]["transport"]), (&json!(null), &json!(null)), "{reply}");
    r.steps(32);
    assert_eq!(state(&r), None, "nothing brings the old state back");
}

/// The tempo field through a followed port's going away and coming back: the master's tempo while
/// its Clocks arrive (120), the saved tempo (100) at every step while the port is away, and the
/// master's new tempo (90) once it is back. Following only shows a tempo: the saved tempo map is
/// the same value before the first Clock, at each of those places and at the end.
#[test]
fn the_field_shows_the_saved_tempo_while_the_port_is_away_and_following_never_writes_it() {
    use transit_playback::player::FollowRead;
    let (mut r, drum) = following_clock("clock-tempo-port-away-saved");
    let saved = r.app.engine.session().tempo.clone();
    assert_eq!(saved.tempo_at_tick(0), SAVED);
    let field = |r: &Rig| r.app.followed_tempo().expect("following Transport and Clock").text();
    let shown = |r: &Rig| state(r).and_then(|s| s.shown_bpm()).expect("a tempo after two beats of Clocks");
    let mut script = Script { at: T0 as f64, seed: 0x9e37_79b9_7f4a_7c15 };
    for clocks in 1..=48 {
        let stamp = script.next(120.0, JITTER_NS);
        deliver(&mut r, &drum, stamp, &[CLOCK], clocks);
    }
    assert!((shown(&r) - 120.0).abs() <= tolerance(120.0), "the master's 120: {}", shown(&r));
    assert_eq!(field(&r), format!("{:.2} BPM", shown(&r)));
    assert_eq!(r.app.engine.session().tempo, saved, "following wrote the saved tempo map while the Clocks arrived");

    r.fake.remove_input(&drum);
    r.until("the source is missing", |r| r.app.follow_view(&r.app.sync_world()).state == "missing");
    r.until("the worker follows nothing", |r| r.app.player.as_ref().unwrap().followed_clock() == FollowRead::NothingFollowed);
    for step in 0..64 {
        r.step();
        assert!(r.app.following_clock(), "the missing source is still the one transit follows");
        assert_eq!(field(&r), "100.00 BPM", "the saved tempo while the port is away (step {step})");
        assert_eq!(r.app.engine.session().tempo, saved, "the saved tempo map changed while the port was away (step {step})");
    }

    let back = r.fake.add_input_with_id(&drum.name, &drum.id);
    r.until("the device is back and followed", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the worker follows the source again", |r| state(r).is_some());
    assert_eq!(field(&r), "100.00 BPM", "back, before any Clock of the new opening: still the saved tempo");
    script.at += 2e9;
    for clocks in 1..=48 {
        let stamp = script.next(90.0, JITTER_NS);
        deliver(&mut r, &back, stamp, &[CLOCK], clocks);
    }
    assert!((shown(&r) - 90.0).abs() <= tolerance(90.0), "the master's 90: {}", shown(&r));
    assert_eq!(field(&r), format!("{:.2} BPM", shown(&r)));
    assert_eq!(r.app.engine.session().tempo, saved, "following wrote the saved tempo map");
    assert_eq!(r.app.engine.session().tempo.tempo_at_tick(0), SAVED);
}

/// The followed Start's origin is taken at its first Clock (offset zero), and the published state
/// names that Start's `seq`.
#[test]
fn a_followed_start_counts_from_its_first_clock_and_names_its_seq() {
    let (mut r, drum) = following_clock("clock-tempo-origin");
    deliver(&mut r, &drum, T0, &[CLOCK], 1);
    instruct(&mut r, &drum, T0 + 1_000_000, START, Observed::StartPending);
    deliver(&mut r, &drum, T0 + 20_000_000, &[CLOCK], 2);
    let s = state(&r).unwrap();
    assert_eq!(s.transport, Observed::Running);
    assert_eq!((s.master_position.origin.map(|o| o.tick), s.clock.ticks), (Some(0), Some(1)), "{s:?}");
    assert_eq!(s.master_position.newest_tick(&s.clock), Some(0), "offset zero: {s:?}");
    // Port sequence: Clock 0, Start 1, Clock 2.
    assert_eq!(s.master_position.start_seq, Some(1), "{s:?}");
}
