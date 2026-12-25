//! The simulation's stand-in reader ([`PositionsOnly`]) against the shipped one ([`BandLimited`]):
//! the same run, bit for bit, in every figure a row asserts on and in the reader's state after
//! every callback and every piece ([`Run::hash`]). The rows that drop their output run on the
//! stand-in, so a difference here is a row that no longer tests the shipped reader.

use super::*;

/// What the case must show, so that it covers the path it is named after.
#[derive(Clone, Copy)]
enum Shows {
    /// Never dry, nothing discarded.
    Steady,
    /// The ring ran dry after priming, and the reader primed again.
    Dry,
    /// The ring ran far over its target and the reader resynchronized.
    Resync,
}

/// Run one case on both readers for 40 s with a 1 kHz tone (so the shipped reader has a signal to
/// filter) and compare.
fn same(cb: usize, name: &str, shows: Shows, ppm: &dyn Fn(f64) -> f64, jitter_ms: f64, opts: Opts) {
    let opts = Opts { tone_hz: Some(1_000.0), ..opts };
    let mut shipped = simulate_as::<BandLimited>(ppm, cb, jitter_ms, 40.0, opts);
    let mut stand_in = simulate_as::<PositionsOnly>(ppm, cb, jitter_ms, 40.0, opts);
    let label = format!("cb {cb}, {name}");
    let (heard, silent) = (std::mem::take(&mut shipped.output), std::mem::take(&mut stand_in.output));
    assert_eq!(heard.len(), silent.len(), "{label}: output frames");
    assert!(heard.iter().any(|x| x.abs() > 0.4), "{label}: the shipped reader read the tone");
    assert!(silent.iter().all(|x| *x == 0.0), "{label}: the stand-in computes no samples");
    assert_eq!(shipped.hash(), stand_in.hash(), "{label}: shipped {shipped:?}, stand-in {stand_in:?}");
    let shown = match shows {
        Shows::Steady => (shipped.dry, shipped.zeros, shipped.discarded) == (0, 0, 0),
        Shows::Dry => shipped.dry > 0 && shipped.zeros > 0,
        Shows::Resync => shipped.discarded > 0,
    };
    assert!(shown, "{label}: the case does not show what it is named after: {shipped:?}");
}

/// The drifts of the suite's rows: none, slight, the extremes and a step, with and without packet
/// jitter, and QPC skewed against the device at its extremes.
fn same_under_drift(cb: usize) {
    for ppm in [0.0, 50.0, 1_000.0, -1_000.0] {
        same(cb, &format!("{ppm:+} ppm"), Shows::Steady, &|_| ppm, 0.0, Opts::default());
    }
    same(cb, "-1000 ppm, packet jitter 3 ms", Shows::Steady, &|_| -1_000.0, 3.0, Opts::default());
    same(cb, "0 to -900 ppm at 20 s", Shows::Steady, &|t| if t < 20.0 { 0.0 } else { -900.0 }, 0.0, Opts::default());
    for qpc_ppm in [1_000.0, -1_000.0] {
        same(cb, &format!("-200 ppm, QPC {qpc_ppm:+} ppm"), Shows::Steady, &|_| -200.0, 0.0, Opts { qpc_ppm, ..Opts::default() });
    }
}

/// The discontinuities of the suite's rows, each at -1000 ppm: late callbacks, a spell of them, a
/// lag that eases off, a stalled endpoint (dry, then primed again) and a device that falls half a
/// second behind (a resynchronization).
fn same_across_discontinuities(cb: usize) {
    let slow = |_: f64| -1_000.0;
    let late = Opts { late: Some((1.0, 1.5, 0.12)), ..Opts::default() };
    same(cb, "120 ms late every 1.5 s", Shows::Steady, &slow, 0.0, late);
    let spell = Opts { late: Some((32.0, 0.05, 0.045)), late_stop: Some(32.5), device_jitter_ms: 3.0, ..Opts::default() };
    same(cb, "45 ms late every 50 ms for 0.5 s, device jitter 3 ms", Shows::Steady, &slow, 0.0, spell);
    let eases = |t: f64| match t - 32.0 {
        u if (0.0..0.5).contains(&u) => 0.045,
        u if (0.5..0.6).contains(&u) => 0.015,
        u if (0.6..1.6).contains(&u) => 0.018,
        _ => 0.0,
    };
    same(cb, "a lag that eases off", Shows::Steady, &slow, 0.0, Opts { delay: Some(&eases), ..Opts::default() });
    same(cb, "endpoint stalled for 2 s", Shows::Dry, &slow, 0.0, Opts { stall: Some((20.003, 2.0)), ..Opts::default() });
    let behind = |t: f64| if t >= 20.0 { 0.5 } else { 0.0 };
    same(cb, "500 ms behind from 20 s", Shows::Resync, &slow, 0.0, Opts { delay: Some(&behind), device_jitter_ms: 3.0, ..Opts::default() });
}

macro_rules! at_callback_sizes {
    ($($name:ident: $cb:literal),+ $(,)?) => {$(
        mod $name {
            #[test]
            fn the_stand_in_reader_runs_bit_for_bit_like_the_shipped_one_under_drift() {
                super::same_under_drift($cb);
            }

            #[test]
            fn the_stand_in_reader_runs_bit_for_bit_like_the_shipped_one_across_discontinuities() {
                super::same_across_discontinuities($cb);
            }
        }
    )+};
}

at_callback_sizes! {
    at_128_frames: 128,
    at_480_frames: 480,
    at_1440_frames: 1_440,
    at_4096_frames: 4_096,
    at_8192_frames: 8_192,
}
