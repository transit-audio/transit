#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Clock follow checkpoint 1a end to end: a scripted fake input port (Clocks with arrival stamps
//! the test sets) through the real Player's ingress worker and the received unit, to the published
//! state and the texts the tempo field, EXT's Tempo row and the `midi.sync` reply show. Time is
//! the script's stamps only: nothing here reads or asserts a wall-clock time.
use super::app_sync_tests::{Rig, port_json_of};
use serde_json::json;
use transit_midi_io::PortKey;
use transit_midi_io::fake::Fake;
use transit_playback::player::{DISPLAY_INTERVAL_NS, FollowState, MasterPosition, Observed};

const CLOCK: u8 = 0xf8;
const START: u8 = 0xfa;
const STOP: u8 = 0xfc;
/// The script's first stamp.
const T0: u64 = 5_000_000_000;
/// Up to this much jitter either way before the 1 ms grid (the rig's Digitakt: interval sd 0.30 ms).
const JITTER_NS: f64 = 250_000.0;
/// The saved tempo: what the field falls back to before a measurement (distinct from the device).
const SAVED: f64 = 100.0;

/// Transport and Clock available on this thread for the rig's life.
struct Available;
impl Available {
    fn on() -> Self {
        transit_model::midi_sync::set_clock_follow_available_for_tests(true);
        Self
    }
}
impl Drop for Available {
    fn drop(&mut self) {
        transit_model::midi_sync::set_clock_follow_available_for_tests(false);
    }
}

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
    (r, drum)
}

/// Steady 120 BPM with jitter, a step to 180, Stop, silence: the shown tempo, its update rule and
/// the texts, through the real worker.
#[test]
fn the_followed_tempo_is_shown_steady_through_jitter_follows_a_step_and_holds_through_stop_and_silence() {
    let _available = Available::on();
    let (mut r, drum) = following_clock("clock-tempo-e2e");
    let tempo = |r: &Rig| r.app.followed_tempo().expect("following Transport and Clock");
    assert_eq!(tempo(&r).field(), "100.00 BPM", "before any Clock: the saved tempo");
    assert_eq!(tempo(&r).row(), "100 BPM (saved tempo until clock is measured)");

    // Fewer than two distinct stamps: three Clocks in one delivery share one stamp.
    let mut clocks = 0;
    clocks += 3;
    deliver(&mut r, &drum, T0, &[CLOCK, CLOCK, CLOCK], clocks);
    let s = state(&r).unwrap();
    assert_eq!((s.clock.measured_ns, s.clock.shown.bpm), (None, None), "no tempo from one distinct stamp: {s:?}");
    assert_eq!(tempo(&r).field(), "100.00 BPM", "still the saved tempo");

    // The device starts and plays at 120 for ten seconds (480 Clocks), its stamps jittered by up
    // to 0.25 ms and floored to the 1 ms grid; read every six Clocks.
    let mut script = Script { at: T0 as f64, seed: 0x9e37_79b9_7f4a_7c15 };
    instruct(&mut r, &drum, T0 + 10_000_000, START, Observed::StartPending);
    let mut measured = Vec::new();
    let mut changes: Vec<(u32, u64)> = Vec::new();
    let record = |s: &FollowState, changes: &mut Vec<(u32, u64)>| {
        if let Some(bpm) = s.clock.shown.bpm
            && changes.last().is_none_or(|(_, at)| *at != s.clock.shown.at_ns)
        {
            changes.push((bpm, s.clock.shown.at_ns));
        }
    };
    for batch in 0..80 {
        for _ in 0..6 {
            clocks += 1;
            let stamp = script.next(120.0, JITTER_NS);
            deliver(&mut r, &drum, stamp, &[CLOCK], clocks);
        }
        let s = state(&r).unwrap();
        assert_eq!(s.transport, Observed::Running);
        record(&s, &mut changes);
        // The display line holds 48 intervals (49 Clocks) after the Start before it shows anything.
        if batch >= 9 {
            measured.push(s.measured_bpm().unwrap());
            assert_eq!(s.clock.shown.bpm, Some(120), "steady 120 with jitter: shown 120 at every read (batch {batch}, {s:?})");
        }
    }
    let mean = measured.iter().sum::<f64>() / measured.len() as f64;
    assert!((mean - 120.0).abs() < 0.1, "the measured mean within 0.1 BPM of 120: {mean}");
    assert!(measured.iter().all(|m| (m - 120.0).abs() < 0.6), "every measurement inside the hysteresis: {measured:?}");
    assert_eq!(changes.len(), 1, "one change while steady (the first showing): {changes:?}");
    assert_eq!(tempo(&r).field(), "~120 BPM");
    assert_eq!(tempo(&r).row(), "~120 BPM (estimate)");

    // The pattern switches to 180: within the display line's 48 intervals plus one display interval
    // of stamps the shown tempo is 180 and stays there (the first run of this test, with the
    // 12-interval estimate as the display's input, showed 179, 180 and 181 in turn: that noise is
    // why the display has its own longer line), the measured mean is within 0.2 BPM of 180, and
    // every change is at least the display interval after the last.
    let step_at = script.at as u64;
    let mut settled = Vec::new();
    for _ in 0..60 {
        for _ in 0..4 {
            clocks += 1;
            let stamp = script.next(180.0, JITTER_NS);
            deliver(&mut r, &drum, stamp, &[CLOCK], clocks);
        }
        let s = state(&r).unwrap();
        record(&s, &mut changes);
        let window_ns = (48.0 * 60e9 / (24.0 * 180.0)) as u64;
        // The display line's 48 intervals at 180 BPM, one display interval, and one interval of margin for
        // where the first change after the step falls.
        let period_ns = (60e9 / (24.0 * 180.0)) as u64;
        if s.clock.newest_ns.unwrap() > step_at + window_ns + DISPLAY_INTERVAL_NS + 2 * period_ns {
            assert_eq!(s.clock.shown.bpm, Some(180), "settled at 180 within the display line and one display interval: {changes:?} {s:?}");
            settled.push(s.measured_bpm().unwrap());
        }
    }
    assert!(changes.windows(2).all(|w| w[1].1 - w[0].1 >= DISPLAY_INTERVAL_NS), "changes bounded in rate: {changes:?}");
    assert!(changes.len() <= 5, "no flicker across the step: {changes:?}");
    let mean = settled.iter().sum::<f64>() / settled.len() as f64;
    assert!((mean - 180.0).abs() < 0.2, "the measured mean after the step within 0.2 BPM of 180: {mean}");
    let shown = state(&r).unwrap().clock.shown.bpm.unwrap();
    assert_eq!(tempo(&r).field(), format!("~{shown} BPM"));

    // Stop, then silence: transport stops, the tempo stays as last measured; nothing changes it.
    let stop_at = script.at as u64 + 1_000_000;
    instruct(&mut r, &drum, stop_at, STOP, Observed::Stopped);
    let stopped = state(&r).unwrap();
    assert_eq!((stopped.master_position, stopped.clock.ticks), (MasterPosition::default(), None));
    r.steps(32);
    assert_eq!(state(&r).unwrap(), stopped, "silence publishes nothing new");
    assert_eq!(tempo(&r).field(), format!("~{shown} BPM"));
    let reply = r.run("midi.sync", json!({})).unwrap();
    assert_eq!(reply["clock"]["field"], json!(format!("~{shown} BPM")), "{reply}");
    assert_eq!(reply["clock"]["shown_bpm"], json!(shown), "{reply}");
    assert_eq!(reply["clock"]["transport"], json!("Stopped"), "{reply}");
}

/// The followed Start's origin is taken at its first Clock (offset zero), and the published state
/// names that Start's `seq`.
#[test]
fn a_followed_start_counts_from_its_first_clock_and_names_its_seq() {
    let _available = Available::on();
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
