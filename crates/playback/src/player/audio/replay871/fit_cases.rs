//! The fit witnesses: device streams through the clock worker and the audio reader, no DAW. Each
//! freezes every update's outcome and surviving map, every published map in full, the counts, every
//! read and every conversion query (failed queries with their error kind).
use super::synth::{CALLBACK, Gen, MS, Mod, OPENED, READ, STEP, Script, TICK};
use super::witness;
use crate::device_clock::{Direction, Quality};

/// Frames delivered by host time `now` (callbacks at or before it, lost ones included).
fn delivered(g: &Gen, now: u64) -> u64 {
    (0..g.callbacks).take_while(|&k| g.callback(k).0 <= now).count() as u64 * u64::from(g.frames)
}

/// The standard queries at a read: frames around the newest observed one and past the projection,
/// hosts before, at and after now.
fn probes(s: &mut Script, g: &Gen, now: u64) {
    let next = delivered(g, now);
    let frames = [0, next.saturating_sub(u64::from(g.frames)), next, next + 4_799, next + 4_800, next + 4_801, next + 4_802];
    s.read(g.name, now, &frames, &[now - 20 * MS, now, now + 100 * MS]);
}

/// Open `g`, step its worker every 5 ms to `until`, read and query every `every`.
fn plain(s: &mut Script, g: &Gen, until: u64, every: u64) {
    s.stream(g.clone(), g.start);
    s.worker(g.name, g.start + TICK, until, TICK);
    let mut t = g.start + every;
    while t <= until {
        probes(s, g, t);
        t += every;
    }
}

/// A steady output stream: warming up, the first map, steady refits, reads and queries, a query
/// with another stream's key (WrongClock), and expiry once callbacks stop.
#[test]
fn replay871_steady_backend_estimate_output() {
    let mut s = Script::new("replay871_steady_backend_estimate_output", "a steady 48 kHz output, 256-frame callbacks, backend estimates");
    let g = Gen::new("o", 11, Direction::Output, 48_000, 256, 70);
    plain(&mut s, &g, OPENED + 550 * MS, 50 * MS);
    s.at(OPENED + 300 * MS, READ, format!("f2h o now={} frame=12800 key=99/99/output", OPENED + 300 * MS));
    s.at(OPENED + 300 * MS, READ, format!("h2f o now={} host={} key=11/11/input", OPENED + 300 * MS, OPENED + 300 * MS));
    witness(&s);
}

/// Measured stamps with an offset uncertainty, then arrival-only stamps, then Measured with a
/// larger uncertainty: the map's quality is the window's least, its uncertainty only Measured's.
#[test]
fn replay871_measured_and_arrival_quality() {
    let mut s = Script::new("replay871_measured_and_arrival_quality", "Measured (50 us), Arrival from callback 30, Measured (80 us) from 60");
    let mut g = Gen::new("o", 12, Direction::Output, 48_000, 256, 140);
    g.quality = Quality::Measured;
    g.unc = Some(50_000);
    g.mods = vec![(30, Mod::Quality(Quality::Arrival, None)), (60, Mod::Quality(Quality::Measured, Some(80_000)))];
    plain(&mut s, &g, OPENED + 800 * MS, 50 * MS);
    witness(&s);
}

/// A stepped clock: every stamp 3 ms later from callback 30 on, nothing declared. The fit fails its
/// residual, the newest four points restart it, and the map returns once they span 100 ms.
#[test]
fn replay871_stepped_clock() {
    let mut s = Script::new("replay871_stepped_clock", "an undeclared +3 ms step of every stamp at callback 30");
    let mut g = Gen::new("i", 13, Direction::Input, 48_000, 256, 100);
    g.mods = vec![(30, Mod::Step(3_000_000))];
    plain(&mut s, &g, OPENED + 600 * MS, 25 * MS);
    witness(&s);
}

/// One late callback (#570): its host stamp alone is 3 ms late. The fit is withheld while it is in
/// the window (no outlier rejection), and the outlier handling of today is frozen as it is.
#[test]
fn replay871_late_callback_outlier() {
    let mut s = Script::new("replay871_late_callback_outlier", "callback 30's host stamp 3 ms late (one outlier, #570)");
    let mut g = Gen::new("o", 14, Direction::Output, 48_000, 256, 110);
    g.mods = vec![(30, Mod::Host(3_000_000))];
    plain(&mut s, &g, OPENED + 650 * MS, 25 * MS);
    witness(&s);
}

/// Observation queue overflow: the worker stalls for 800 ms while 256-frame callbacks continue,
/// so the 128-entry lane fills and later callbacks are dropped (the ordinal advances); the first
/// step after the stall drains 128, the next the rest, and the gap is folded into the fit.
#[test]
fn replay871_lane_overflow() {
    let mut s = Script::new("replay871_lane_overflow", "the worker stalls from 150 ms to 950 ms: the 128-entry lane overflows");
    let g = Gen::new("o", 15, Direction::Output, 48_000, 256, 220);
    s.stream(g.clone(), g.start);
    s.worker("o", OPENED + TICK, OPENED + 150 * MS, TICK);
    s.worker("o", OPENED + 950 * MS, OPENED + 1_250 * MS, TICK);
    for t in (1..=12).map(|k| OPENED + k * 100 * MS) {
        probes(&mut s, &g, t);
    }
    witness(&s);
}

/// A delayed drain: the worker skips 60 ms, then 160 ms; reads in the gaps see the map age and
/// expire at its horizon, and the late drain refits from everything queued.
#[test]
fn replay871_delayed_drain() {
    let mut s = Script::new("replay871_delayed_drain", "worker gaps of 60 ms (from 200 ms) and 160 ms (from 350 ms)");
    let g = Gen::new("o", 16, Direction::Output, 48_000, 256, 110);
    s.stream(g.clone(), g.start);
    s.worker("o", OPENED + TICK, OPENED + 200 * MS, TICK);
    s.worker("o", OPENED + 260 * MS, OPENED + 350 * MS, TICK);
    s.worker("o", OPENED + 510 * MS, OPENED + 650 * MS, TICK);
    for t in (1..=22).map(|k| OPENED + 180 * MS + k * 20 * MS) {
        probes(&mut s, &g, t);
    }
    witness(&s);
}

/// Callbacks longer than the 100 ms validity horizon: 8,192 frames at 48 kHz (170.7 ms). A map
/// exists only within 100 ms after each callback (#570's second half, frozen as it is).
#[test]
fn replay871_callbacks_longer_than_the_horizon() {
    let mut s = Script::new("replay871_callbacks_longer_than_the_horizon", "8192-frame callbacks at 48 kHz: 170.7 ms each");
    let g = Gen::new("o", 17, Direction::Output, 48_000, 8_192, 8);
    plain(&mut s, &g, OPENED + 1_500 * MS, 40 * MS);
    witness(&s);
}

/// The horizon's endpoints: the stream stops; reads and conversions at the last observation's host
/// time less one, at it, at the horizon less one, at it and one past it.
#[test]
fn replay871_horizon_edges() {
    let mut s = Script::new(
        "replay871_horizon_edges",
        "reads and conversions at observed_at - 1, observed_at, valid_until - 1, valid_until, valid_until + 1",
    );
    let g = Gen::new("o", 18, Direction::Output, 48_000, 256, 60);
    s.stream(g.clone(), g.start);
    let last = g.callback(g.callbacks - 1).0;
    s.worker("o", OPENED + TICK, last, TICK);
    s.at(last, STEP, format!("step o now={last}"));
    let next = delivered(&g, last);
    for now in [last - 1, last, last + 100 * MS - 1, last + 100 * MS, last + 100 * MS + 1] {
        s.read("o", now, &[next - 256, next + 4_799, next + 4_800, next + 4_801], &[last, last + 100 * MS]);
    }
    // A snapshot read at the horizon, queried with nows around it (each conversion checks its own now).
    s.at(last + 200 * MS, READ, format!("read o now={}", last + 100 * MS));
    for now in [last - 1, last, last + 100 * MS, last + 100 * MS + 1] {
        s.at(last + 200 * MS, READ, format!("f2h o now={now} frame={}", next - 256));
        s.at(last + 200 * MS, READ, format!("h2f o now={now} host={last}"));
    }
    // The arithmetic guard of the inverse conversion, on the same snapshot at observed_at: a host
    // exactly 2^40 ns past the map's host origin, and 1 ns further.
    let origin = g.callback(0).0;
    for host in [origin + (1 << 40), origin + (1 << 40) + 1] {
        s.at(last + 200 * MS, READ, format!("h2f o now={last} host={host}"));
    }
    witness(&s);
}

/// The fit's arithmetic guard: output stamps whose backend frame time lies 2^40 ns after the
/// backend callback time (stream `a`: published; its inverse conversion at now then fails its
/// arithmetic) and 2^40 + 1 ns after it (stream `b`).
///
/// LEGACY BEHAVIOR, A DECLARED DIFFERENCE (the fixture README's legacy section): stream `b`'s fit
/// fails its arithmetic guard (`device_clock.rs` 493-496), and `observe` treats every error other
/// than WarmingUp as a possible step (`device_clock.rs` 414-416): the window is cut to the newest
/// four points, a discontinuity is counted, and the update reports WarmingUp. The shared library
/// reports the arithmetic failure as its own outcome and keeps its window; these lines are
/// re-recorded at adoption with a reviewed diff.
#[test]
fn replay871_fit_arithmetic_guard() {
    let mut s = Script::new("replay871_fit_arithmetic_guard", "presentation stamped 2^40 ns (a) and 2^40 + 1 ns (b) after the callback");
    for (name, generation, delay) in [("a", 19, 1_i64 << 40), ("b", 20, (1_i64 << 40) + 1)] {
        let mut g = Gen::new(name, generation, Direction::Output, 48_000, 256, 40);
        g.delay = delay;
        s.stream(g.clone(), g.start);
        s.worker(name, OPENED + TICK, OPENED + 250 * MS, TICK);
        s.read(name, OPENED + 200 * MS, &[19_200], &[OPENED + 200 * MS]);
    }
    witness(&s);
}

/// The window's first point (frame and host origin) once a 4 ms stream holds 64 points at `now`.
fn origin(g: &Gen, now: u64) -> (u64, u64) {
    let n = (0..g.callbacks).take_while(|&k| g.callback(k).0 <= now).count() as u64;
    let first = n - 64;
    (first * u64::from(g.frames), g.callback(first).0)
}

/// Rounding at a half, both directions and both signs. Exact 4 ms streams whose fit is exact in
/// binary (a window of 64 points): at 128 kHz a frame is 7,812.5 ns, so an odd local frame delta
/// maps to a host delta ending in .5 (output, offset +2 ms: positive; input, offset -4.5 ms:
/// negative); at 8 kHz a frame is 125,000 ns, so a host delta of 62,500 past the offset maps to a
/// local frame delta of +0.5, one before it to -0.5 (whose frame lies before the window), and
/// 312,500 to +2.5. Rounding is half away from zero on the signed local delta, before the integer
/// origin is added.
#[test]
fn replay871_rounding_at_a_half() {
    let mut s = Script::new("replay871_rounding_at_a_half", "exact fits at 128 kHz and 8 kHz with local deltas of exactly one half");
    s.note("a: output 128 kHz 512-frame callbacks, presentation 2 ms after the callback (offset +2000000 ns)");
    s.note("b: input 128 kHz 512-frame callbacks, capture 4.5 ms before the callback (offset -4500000 ns)");
    s.note("c: input 8 kHz 32-frame callbacks, capture 4.5 ms before the callback (offset -4500000 ns)");
    let a = Gen::new("a", 31, Direction::Output, 128_000, 512, 86);
    let b = Gen::new("b", 32, Direction::Input, 128_000, 512, 86);
    let c = Gen::new("c", 33, Direction::Input, 8_000, 32, 86);
    for g in [&a, &b, &c] {
        s.stream(g.clone(), g.start);
        s.worker(g.name, OPENED + TICK, OPENED + 340 * MS, TICK);
    }
    for now in [OPENED + 300 * MS, OPENED + 340 * MS] {
        let (fo, _) = origin(&a, now);
        s.read("a", now, &[fo, fo + 1, fo + 3, fo + 5], &[]);
        let (fo, _) = origin(&b, now);
        s.read("b", now, &[fo, fo + 1, fo + 3, fo + 5], &[]);
        let (_, ho) = origin(&c, now);
        let base = ho - 4_500_000;
        s.read("c", now, &[], &[base, base + 62_500, base - 62_500, base + 312_500, base - 312_500, base + 62_499, base - 62_499]);
    }
    witness(&s);
}

/// A stream restart: output generation 21 stops, generation 22 opens. A reader holding the old map
/// queries it with the old key (valid to its horizon, then Stale) and with the new key
/// (WrongClock); the new map refuses the old key.
#[test]
fn replay871_restart_new_generation() {
    let mut s = Script::new("replay871_restart_new_generation", "output generation 21 replaced by generation 22 at 330 ms");
    let old = Gen::new("o1", 21, Direction::Output, 48_000, 256, 60);
    let mut new = Gen::new("o2", 22, Direction::Output, 48_000, 256, 60);
    new.start = OPENED + 330 * MS;
    s.stream(old.clone(), old.start);
    s.worker("o1", OPENED + TICK, OPENED + 320 * MS, TICK);
    s.at(OPENED + 320 * MS, READ, format!("read o1 now={}", OPENED + 320 * MS));
    s.at(OPENED + 321 * MS, CALLBACK, "close o1".to_string());
    s.stream(new.clone(), new.start);
    s.worker("o2", new.start + TICK, OPENED + 650 * MS, TICK);
    // The old map's horizon: 100 ms after its last observation, and 1 ns past it.
    let horizon = old.callback(old.callbacks - 1).0 + 100 * MS;
    for now in [OPENED + 380 * MS, horizon, horizon + 1, OPENED + 500 * MS, OPENED + 640 * MS] {
        s.read("o2", now, &[4_000, 8_000], &[now]);
        s.at(now, READ, format!("f2h o1 now={now} frame=19000"));
        s.at(now, READ, format!("f2h o1 now={now} frame=19000 key=22/22/output"));
        s.at(now, READ, format!("f2h o2 now={now} frame=4000 key=21/21/output"));
    }
    witness(&s);
}

/// Separately drifting clocks: an input 100 ppm slow (its frames take longer) and an output 50 ppm
/// fast, each fitted on its own; no rate or phase is shared.
#[test]
fn replay871_drifting_input_and_output() {
    let mut s = Script::new("replay871_drifting_input_and_output", "input at +100 ppm, output at -50 ppm against host time");
    let mut i = Gen::new("i", 41, Direction::Input, 48_000, 256, 100);
    i.ppm = 100;
    let mut o = Gen::new("o", 42, Direction::Output, 48_000, 256, 100);
    o.ppm = -50;
    for g in [&i, &o] {
        plain(&mut s, g, OPENED + 600 * MS, 100 * MS);
    }
    witness(&s);
}
