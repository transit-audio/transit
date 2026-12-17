#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Received-pulse following, criterion 2: TOLERANT ABOUT TIMING. Jitter, a 2 ms stamp grid at 180
//! and 260 to 300 BPM, equal stamps, batched delivery, a stamp rollback, and the captured instant
//! 120/180 BPM steps both ways (with the follower's single 28 ms interval on a slow-down): in each,
//! the reference advances exactly one tick per Clock, the anchor is kept, nothing is marked and
//! nothing stops. The tempo estimate (D (e)) is absent or finite, positive and in range, restarts
//! only at Start, reopen and Unknown, and never measures an interrupted stopped interval (B6).
//! Streams are synthetic (a fixed-seed generator) or capture excerpts; no test reads the host clock.
use super::received::{Input, MAX_PERIOD_NS, MIN_PERIOD_NS, Observed, Omission, Received, Transport, WINDOW_POINTS, bpm_of_period};
use super::received_fixtures::{DT_CONTINUOUS, DT_STEP_DOWN, KSP_ONE_PULSE, KSP_STEP_DOWN, KSP_STEP_UP};

const MS: u64 = 1_000_000;
/// Host time of driver stamp 0 (any offset).
const ORIGIN: u64 = 1_000_000_000_000;

fn period_of(bpm: f64) -> f64 {
    60e9 / (24.0 * bpm)
}

/// A fixed-seed generator (xorshift64*), so every stream is reproducible.
struct Gen(u64);

impl Gen {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    /// Uniform in `[-a, a]` nanoseconds.
    fn jitter(&mut self, a: u64) -> i64 {
        (self.next() % (2 * a + 1)) as i64 - a as i64
    }
}

/// Feeds Clocks after a Start and checks, at every Clock, the count (offset k - 1 at the k-th),
/// the one anchor and no mark. Returns the follower.
fn run_checked(name: &str, clocks: impl IntoIterator<Item = (u64, u64)>) -> Received {
    let mut f = Received::open(None);
    f.apply(Input::Start);
    let mut anchor = None;
    for (k, (stamp_ns, receipt_ns)) in clocks.into_iter().enumerate() {
        f.apply(Input::Clock { stamp_ns, receipt_ns });
        let r = f.reference().unwrap_or_else(|| panic!("{name}: no reference at Clock {}", k + 1));
        assert_eq!(r.newest(), k as u64, "{name}: Clock {} is not offset {k}", k + 1);
        assert!(!r.origin.marked, "{name}: marked at Clock {}", k + 1);
        assert_eq!(f.observed(), Observed::Running, "{name}: stopped at Clock {}", k + 1);
        if k == 0 {
            anchor = f.anchor();
        }
        assert!(anchor.is_some() && f.anchor() == anchor, "{name}: the anchor changed or ended at Clock {}", k + 1);
        if let Some(p) = f.estimate() {
            assert!(p.is_finite() && (MIN_PERIOD_NS..=MAX_PERIOD_NS).contains(&p), "{name}: estimate {p} at Clock {}", k + 1);
        }
    }
    f
}

fn assert_bpm(name: &str, f: &Received, bpm: f64, tolerance: f64) {
    let p = f.estimate().unwrap_or_else(|| panic!("{name}: no estimate"));
    let got = bpm_of_period(p);
    assert!((got - bpm).abs() <= bpm * tolerance, "{name}: estimate {got:.2} BPM, expected {bpm} within {tolerance}");
}

/// Jitter of up to +-2 ms around 120 BPM over 2,000 Clocks.
#[test]
fn jitter_never_changes_the_count() {
    let mut g = Gen(0x9e37_79b9_7f4a_7c15);
    let p = period_of(120.0);
    let clocks: Vec<(u64, u64)> = (1..=2000_u64)
        .map(|k| {
            let t = (ORIGIN as f64 + k as f64 * p) as u64;
            let s = t.saturating_add_signed(g.jitter(2 * MS));
            (s, s + MS)
        })
        .collect();
    let f = run_checked("jitter", clocks);
    assert_bpm("jitter", &f, 120.0, 0.03);
}

/// Driver stamps on a 2 ms grid at 180 and 260 to 300 BPM.
#[test]
fn a_2_ms_stamp_grid_at_180_and_260_to_300_bpm() {
    for bpm in [180.0, 260.0, 280.0, 300.0] {
        let p = period_of(bpm);
        let name = format!("{bpm} BPM on a 2 ms grid");
        let clocks: Vec<(u64, u64)> = (1..=600_u64)
            .map(|k| {
                let t = (k as f64 * p) as u64;
                (ORIGIN + t / (2 * MS) * (2 * MS), ORIGIN + t + 300_000)
            })
            .collect();
        let f = run_checked(&name, clocks);
        assert_bpm(&name, &f, bpm, 0.03);
    }
}

/// Equal stamps are ordinary points: B6's batches of four equal stamps every 20 ms at 500 BPM,
/// and pairs of equal stamps at 120 BPM. The count is exact; any estimate is finite and in range.
#[test]
fn equal_stamps_and_batched_delivery_never_change_the_count() {
    let batches: Vec<(u64, u64)> = (0..800_u64).map(|k| (ORIGIN + k / 4 * 20 * MS, ORIGIN + k / 4 * 20 * MS + MS)).collect();
    run_checked("500 BPM in batches of four", batches);
    let pairs: Vec<(u64, u64)> = (0..800_u64).map(|k| (ORIGIN + k / 2 * 41_666_666, ORIGIN + k / 2 * 41_666_666 + 3 * MS)).collect();
    let f = run_checked("pairs at 120 BPM", pairs);
    assert_bpm("pairs at 120 BPM", &f, 120.0, 0.1);
    // Batched receipts (eight Clocks per callback burst) with clean stamps.
    let p = period_of(120.0) as u64;
    let bursts: Vec<(u64, u64)> = (1..=800_u64).map(|k| (ORIGIN + k * p, ORIGIN + (k / 8 + 1) * 8 * p)).collect();
    let f = run_checked("receipts in bursts of eight", bursts);
    assert_bpm("receipts in bursts of eight", &f, 120.0, 0.001);
}

/// A whole window of equal stamps, and a restart followed by two equal stamps: no estimate (never a
/// zero period or an infinite tempo); the held period is the last valid estimate.
#[test]
fn equal_stamps_alone_give_no_estimate_and_the_held_period_applies() {
    let mut f = Received::open(None);
    for k in 1..=40_u64 {
        let t = ORIGIN + k * 20_833_333;
        f.apply(Input::Clock { stamp_ns: t, receipt_ns: t });
    }
    let held = f.estimate();
    assert!(held.is_some());
    f.apply(Input::Start);
    for _ in 0..WINDOW_POINTS + 3 {
        f.apply(Input::Clock { stamp_ns: ORIGIN + 41 * 20_833_333, receipt_ns: ORIGIN + 41 * 20_833_333 });
        assert_eq!(f.estimate(), None, "an estimate from equal stamps");
        assert_eq!(f.held_period(), held, "the held period is not the last valid estimate");
    }
}

/// A stamp rollback (5000, 1000, 5042 ms) with continuous receipts: the Clock is counted, its stamp
/// is excluded from the fit.
#[test]
fn a_stamp_rollback_is_counted_and_excluded_from_the_fit() {
    let p = 20_833_333_u64;
    let mut clocks: Vec<(u64, u64)> = (1..=240_u64).map(|k| (ORIGIN + 5000 * MS - (240 - k) * p, ORIGIN + 5001 * MS - (240 - k) * p)).collect();
    clocks.push((ORIGIN + 1000 * MS, ORIGIN + 5001 * MS + p));
    clocks.extend((2..=20_u64).map(|k| (ORIGIN + 5000 * MS + k * p, ORIGIN + 5001 * MS + k * p)));
    let mut f = Received::open(None);
    f.apply(Input::Start);
    for (k, &(stamp_ns, receipt_ns)) in clocks.iter().enumerate() {
        f.apply(Input::Clock { stamp_ns, receipt_ns });
        assert_eq!(f.reference().map(|r| r.newest()), Some(k as u64), "the rollback changed the count");
        if k > 2 {
            assert_bpm(&format!("Clock {}", k + 1), &f, 120.0, 0.005);
        }
    }
}

/// The window restarts at a Start (the 2 to 8 ms re-phase across a Start never enters it), at a
/// reopen and at an Unknown discontinuity: one Clock after each, no estimate; two, the exact
/// period of the new run.
#[test]
fn the_estimate_restarts_at_start_reopen_and_unknown_only() {
    for restart in [
        Input::Start,
        Input::Reopen { provisional_ns_per_tick: None },
        Input::Discontinuity { omission: Omission::Unknown, transport: Transport::Intact },
    ] {
        let mut f = Received::open(None);
        let p = 20_000_000_u64;
        let mut t = ORIGIN;
        for _ in 0..40 {
            t += p;
            f.apply(Input::Clock { stamp_ns: t, receipt_ns: t });
        }
        f.apply(restart);
        t += 3 * MS;
        f.apply(Input::Clock { stamp_ns: t, receipt_ns: t });
        assert_eq!(f.estimate(), None, "{restart:?}: an estimate from one Clock after the restart");
        t += 30_000_000;
        f.apply(Input::Clock { stamp_ns: t, receipt_ns: t });
        assert_eq!(f.estimate(), Some(30_000_000.0), "{restart:?}: the window spans the restart");
    }
    // Stop, Continue and Song Position do not restart it (review CRITICAL 2): each is applied
    // INDEPENDENTLY to a window holding a valid 20 ms estimate, and the estimate is read at once and
    // after exactly one further Clock at a different interval (22 ms: within the step detector's
    // threshold, so it enters the fit at once; slice 5). A restart would leave one point after the
    // instruction (no estimate). Stop and Continue begin a new segment, so the 22 ms interval is no
    // tempo observation (B6) and the kept 20 ms estimate stands; a Song Position neither restarts
    // nor breaks a segment, so the 22 ms interval enters the fit: x = 0..6, y = 0, 20, .., 100,
    // 122 ms gives sxy / sxx = 566 ms / 28.
    for (input, after) in [(Input::Stop, 20_000_000.0), (Input::Continue, 20_000_000.0), (Input::SongPosition(5), 566_000_000.0 / 28.0)] {
        let mut f = Received::open(None);
        f.apply(Input::Start);
        let mut t = ORIGIN;
        for _ in 0..6 {
            t += 20_000_000;
            f.apply(Input::Clock { stamp_ns: t, receipt_ns: t });
        }
        assert_eq!(f.estimate(), Some(20_000_000.0), "{input:?}: the window before the instruction");
        f.apply(input);
        assert_eq!(f.estimate(), Some(20_000_000.0), "{input:?} changed the estimate at once");
        t += 22_000_000;
        f.apply(Input::Clock { stamp_ns: t, receipt_ns: t });
        let got = f.estimate().unwrap_or_else(|| panic!("{input:?} restarted the window: no estimate one Clock after it"));
        assert!((got - after).abs() < 1.0, "{input:?}: estimate {got} one Clock after it, expected {after}");
    }
}

/// Review C2: each segment's own integer origin is subtracted before floating-point conversion,
/// so a very long segmented gap loses no precision. Six Clocks at exactly 2.5 ms (1000 BPM, the
/// range's fast endpoint), a Stop, a Continue 10^18 ns later, seven more at 2.5 ms: the 13-point
/// window gives exactly 2,500,000 ns (with the window's first point as the origin of both axes,
/// the second segment's stamps near 10^18 lose their low bits in f64).
#[test]
fn a_long_segmented_gap_keeps_the_exact_endpoint_period() {
    let mut f = Received::open(None);
    f.apply(Input::Start);
    let mut t = ORIGIN;
    for _ in 0..6 {
        t += 2_500_000;
        f.apply(Input::Clock { stamp_ns: t, receipt_ns: t });
    }
    f.apply(Input::Stop);
    t += 1_000_000_000_000_000_000;
    f.apply(Input::Continue);
    for _ in 0..7 {
        f.apply(Input::Clock { stamp_ns: t, receipt_ns: t });
        t += 2_500_000;
    }
    assert_eq!(f.estimate(), Some(2_500_000.0), "a long segmented gap lost the exact endpoint period");
}

/// B6: at 125 BPM, a silent Stop then a Continue 400 ms later: the pause is never a tempo
/// observation (the estimate stays at 125 BPM at every Clock).
#[test]
fn a_silent_stop_continue_does_not_measure_the_pause_as_tempo() {
    let p = period_of(125.0) as u64;
    let mut f = Received::open(None);
    f.apply(Input::Start);
    let mut t = ORIGIN;
    for _ in 0..30 {
        t += p;
        f.apply(Input::Clock { stamp_ns: t, receipt_ns: t });
    }
    f.apply(Input::Stop);
    t += 400 * MS;
    f.apply(Input::Continue);
    for k in 0..30 {
        f.apply(Input::Clock { stamp_ns: t, receipt_ns: t });
        assert_bpm(&format!("Clock {k} after the Continue"), &f, 125.0, 0.001);
        t += p;
    }
}

/// A capture excerpt as Clocks and transport bytes on the host scale: stamp = origin + driver ms;
/// receipt = origin + 1 ms + the arrival offset.
fn inputs<const N: usize>(excerpt: &(u64, u64, [(u8, u32, u32); N])) -> Vec<Input> {
    let (mut ms, mut us) = (excerpt.0, excerpt.1);
    let base_us = excerpt.1;
    excerpt
        .2
        .iter()
        .map(|&(byte, dms, dus)| {
            ms += u64::from(dms);
            us += u64::from(dus);
            match byte {
                0xf8 => Input::Clock { stamp_ns: ORIGIN + ms * MS, receipt_ns: ORIGIN + excerpt.0 * MS + MS + (us - base_us) * 1000 },
                0xfa => Input::Start,
                0xfb => Input::Continue,
                0xfc => Input::Stop,
                _ => panic!("excerpt byte {byte:x}"),
            }
        })
        .collect()
}

fn clocks_of(inputs: &[Input]) -> Vec<(u64, u64)> {
    inputs
        .iter()
        .map(|i| match *i {
            Input::Clock { stamp_ns, receipt_ns } => (stamp_ns, receipt_ns),
            _ => panic!("a transport byte in a Clock-only excerpt"),
        })
        .collect()
}

/// The captured instant tempo steps, both ways, with no transport message: every Clock counts,
/// nothing is marked or ended; the estimate reaches the new tempo within the window. On the
/// KeyStep's slow-down the single 28 ms interval (not a lost pulse) is counted as one Clock.
#[test]
fn captured_tempo_steps_count_every_clock() {
    let long = KSP_STEP_DOWN.2.iter().filter(|r| r.1 >= 26).count();
    assert_eq!(long, 1, "the slow-down excerpt holds the one long interval");
    for (name, clocks, bpm) in [
        ("KeyStep 120 to 180", clocks_of(&inputs(&KSP_STEP_UP)), 180.0),
        ("KeyStep 180 to 120 with one 28 ms interval", clocks_of(&inputs(&KSP_STEP_DOWN)), 120.0),
        ("Digitakt 180 to 120", clocks_of(&inputs(&DT_STEP_DOWN)), 120.0),
    ] {
        let f = run_checked(name, clocks);
        assert_bpm(name, &f, bpm, 0.03);
    }
}

/// The captured Start/Stop excerpts against the transport table: the silent master's Start, one
/// pulse, Stop (retains 1) and the next Start (offset zero on the Start's stamp); the clocking-while-
/// stopped master's Start, one pulse, Stop, 81 stopped Clocks (no position) and the next Start. The
/// expectation is also derived per record by counting Clocks since the newest Start in the test.
#[test]
fn captured_start_and_stop_follow_the_instructions() {
    for (name, stream, retained, last) in
        [("KeyStep silent master", inputs(&KSP_ONE_PULSE), 1, 25), ("Digitakt clocking while stopped", inputs(&DT_CONTINUOUS), 1, 14)]
    {
        let mut f = Received::open(None);
        let mut since_start: Option<u64> = None;
        for (i, input) in stream.iter().enumerate() {
            f.apply(*input);
            match input {
                Input::Start => since_start = Some(0),
                Input::Stop => {
                    if let Some(n) = since_start.take() {
                        assert_eq!(f.retained().map(|p| p.tick), Some(n), "{name}: record {i}: the Stop's retained position");
                    }
                }
                Input::Clock { .. } => {
                    if let Some(n) = since_start.as_mut() {
                        *n += 1;
                    }
                    assert_eq!(f.reference().map(|r| r.newest()), since_start.map(|n| n - 1), "{name}: record {i}");
                }
                _ => {}
            }
            assert_eq!(f.anchor().is_some(), since_start.is_some_and(|n| n > 0), "{name}: record {i}: the anchor");
        }
        assert_eq!(f.retained().map(|p| (p.tick, p.marked)), Some((retained, false)), "{name}: the retained position");
        assert_eq!(f.reference().map(|r| r.newest()), Some(last), "{name}: the last Clock's offset");
    }
}

/// Review C2: the range endpoints, with the limits written here rather than imported: 2,500,000 ns
/// per tick (1000 BPM) and 500,000,000 ns (5 BPM) give estimates; one nanosecond outside does
/// not. Provisional periods: absent, zero, outside and at both endpoints, at opening and reopen.
#[test]
fn the_range_endpoints_are_inclusive_and_invalid_provisional_periods_are_absent() {
    for (period, valid) in [(2_500_000_u64, true), (2_499_999, false), (500_000_000, true), (500_000_001, false)] {
        let mut f = Received::open(None);
        f.apply(Input::Start);
        let mut t = ORIGIN;
        for _ in 0..WINDOW_POINTS {
            t += period;
            f.apply(Input::Clock { stamp_ns: t, receipt_ns: t });
        }
        assert_eq!(f.estimate(), valid.then_some(period as f64), "a window at exactly {period} ns per tick");
        assert_eq!(f.held_period(), valid.then_some(period as f64), "the held period at {period} ns per tick");
    }
    for (provisional, held) in [
        (None, None),
        (Some(0), None),
        (Some(2_499_999), None),
        (Some(2_500_000), Some(2_500_000.0)),
        (Some(500_000_000), Some(500_000_000.0)),
        (Some(500_000_001), None),
        (Some(u64::MAX), None),
    ] {
        assert_eq!(Received::open(provisional).held_period(), held, "opened with provisional {provisional:?}");
        let mut f = Received::open(Some(20_833_333));
        f.apply(Input::Reopen { provisional_ns_per_tick: provisional });
        assert_eq!(f.held_period(), held, "reopened with provisional {provisional:?}");
    }
}

/// Review C2: the newest receipt is the newest callback-entry receipt of the opening. A stamp
/// rollback, an earlier receipt and every instruction keep it; only a reopen clears it.
#[test]
fn the_newest_receipt_is_kept_until_a_reopen() {
    let mut f = Received::open(None);
    assert_eq!(f.newest_receipt(), None);
    f.apply(Input::Clock { stamp_ns: 10 * MS, receipt_ns: 100 * MS });
    assert_eq!(f.newest_receipt(), Some(100 * MS));
    f.apply(Input::Clock { stamp_ns: 5 * MS, receipt_ns: 200 * MS });
    assert_eq!(f.newest_receipt(), Some(200 * MS), "a stamp rollback lost its receipt");
    f.apply(Input::Clock { stamp_ns: 20 * MS, receipt_ns: 150 * MS });
    assert_eq!(f.newest_receipt(), Some(200 * MS), "an earlier receipt moved the newest back");
    for input in [
        Input::Start,
        Input::Stop,
        Input::Continue,
        Input::SongPosition(9),
        Input::Discontinuity { omission: Omission::Unknown, transport: Transport::Intact },
    ] {
        f.apply(input);
        assert_eq!(f.newest_receipt(), Some(200 * MS), "{input:?} changed the newest receipt");
    }
    f.apply(Input::Reopen { provisional_ns_per_tick: None });
    assert_eq!(f.newest_receipt(), None, "a reopen kept the old opening's receipt");
}

/// Review C3: the captured steps converge at the claimed boundary. Once the window holds only
/// Clocks at or after the step (the step's first Clock plus WINDOW_INTERVALS more), the estimate
/// is within 3 percent of the new tempo. The step's first Clock is found here from the intervals:
/// the first interval more than 25 percent from the old period.
#[test]
fn captured_tempo_steps_converge_within_one_window() {
    for (name, clocks, old, new) in [
        ("KeyStep 120 to 180", clocks_of(&inputs(&KSP_STEP_UP)), 120.0, 180.0),
        ("KeyStep 180 to 120 with one 28 ms interval", clocks_of(&inputs(&KSP_STEP_DOWN)), 180.0, 120.0),
        ("Digitakt 180 to 120", clocks_of(&inputs(&DT_STEP_DOWN)), 180.0, 120.0),
    ] {
        let old_period = period_of(old);
        let step = (1..clocks.len())
            .find(|&k| ((clocks[k].0 - clocks[k - 1].0) as f64 - old_period).abs() > 0.25 * old_period)
            .unwrap_or_else(|| panic!("{name}: no step in the excerpt"));
        let boundary = step + WINDOW_POINTS - 1;
        assert!(boundary < clocks.len(), "{name}: the excerpt ends before the boundary");
        let f = run_checked(name, clocks[..=boundary].iter().copied());
        assert_bpm(&format!("{name}, Clock {} (the step at Clock {})", boundary + 1, step + 1), &f, new, 0.03);
    }
}
