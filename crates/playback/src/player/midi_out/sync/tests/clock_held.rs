//! A worker late at every send (#784, ADR 0066 limit (f), the late-worker finding). Each tick is held
//! until half a period after the previous tick's actual send (ADR 0043 section 5: minor lateness never
//! bunches two ticks), so a worker more than half a period late at every send can only send a tick
//! every half period plus its lateness: slower than the grid at that tempo. An ordinary run then
//! faults on lateness within a few ticks (the worker really cannot keep the grid), and a recovery or
//! a catch-up, whose lateness is measured from the actual sends, faults when its lag behind its grid
//! has grown at [`LAG_GROWTH`] consecutive crossings: the device is never left silently off the beat.
//! A recovery that converges, however far behind, never faults on it. The fixture of `tests.rs`
//! (48 kHz, every record, time and outcome injected); the worker's sends stamped.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::at;
use super::*;

/// How far ahead of its presentation a record is observed (the record lead).
const LEAD_NS: u64 = 10_000_000;
/// The tempo edit's frame B: old position 192 000 at 60 BPM (crossing 96), crossing-aligned.
const EDIT: u64 = 240_000;
/// The consecutive growing crossings the sender allows a recovery or catch-up (the product's
/// constant, restated: the test pins its value).
const LAG_GROWTH: usize = 6;

fn map(bpm: f64) -> Arc<TempoMap> {
    Arc::new(TempoMap::new(bpm, 4, 4).unwrap())
}

/// Dispatch every scheduled deadline up to `until`, each send `late(n)` ns after it was due (`n`
/// counts the worker's wakes), stamping each wire with its send time.
fn run_late(sender: &mut Sender, from: u64, until: u64, late: &dyn Fn(usize) -> u64, out: &mut Vec<(u64, Wire)>) {
    let mut now = from;
    let mut passes = 0usize;
    while let Some(due) = sender.next_deadline().filter(|&d| d <= until) {
        now = now.max(due.saturating_add(late(passes)));
        sender.dispatch(now, &mut |w| {
            out.push((now, *w));
            Outcome::Sent
        });
        passes += 1;
        assert!(passes < 2_000_000, "dispatch did not settle");
    }
}

/// The running Clocks the receiver counts after its Start: `(crossing, sent at)`.
fn clock_sends(stamped: &[(u64, Wire)]) -> Vec<(i64, u64)> {
    let (mut n, mut running, mut out) = (-1i64, false, Vec::new());
    for (t, w) in stamped {
        match w.message {
            Message::Start => (running, n) = (true, -1),
            Message::Clock if running => {
                n += 1;
                out.push((n, *t));
            }
            _ => {}
        }
    }
    out
}

/// What a 60 to 600 BPM case measured.
struct Rise {
    /// Crossing, its send, its grid send time (its 600 BPM grid deadline, the Delay applied).
    clocks: Vec<(i64, u64, u64)>,
    faults: u64,
}

/// Play from song zero (frame 48 000) at 60 BPM with Delay `delay_ms`; at frame [`EDIT`] the tempo
/// becomes 600 BPM, the record read one lead ahead and on time. From the record's read on, the
/// worker sends every message `late(n)` ns after it is due; one second of wire time.
fn rise(delay_ms: f64, late: &dyn Fn(usize) -> u64) -> Rise {
    let mut rig = Rig::new(PortConfig { output_delay_ms: delay_ms, ..super::clock::clocked() });
    rig.map = map(60.0);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let read = host(EDIT) - LEAD_NS;
    let mut stamped = Vec::new();
    run_late(&mut rig.sender, H0, read, &|_| 0, &mut stamped);
    rig.map = map(600.0);
    rig.feed(record(1, AppliedKind::Tempo, 19_200, true, EDIT), read);
    run_late(&mut rig.sender, read, read + 1_000_000_000, late, &mut stamped);
    let delay = (delay_ms * 1e6) as i64;
    let grid = |k: i64| at(EDIT + 200 * (k - 96) as u64).saturating_add_signed(delay);
    let clocks = clock_sends(&stamped).into_iter().filter(|&(k, _)| k >= 96).map(|(k, t)| (k, t, grid(k))).collect();
    Rise { clocks, faults: rig.sender.counts(0).faults }
}

/// The lag of each Clock behind its grid, ms.
fn lags(r: &Rise) -> Vec<f64> {
    r.clocks.iter().map(|&(_, sent, grid)| (sent as f64 - grid as f64) / 1e6).collect()
}

/// The reviewer's check (i): 60 to 600 BPM at Delay 0, the Tempo record read on time (no recovery:
/// the 600 BPM crossings are all still to come), then every send 3 ms late (more than half the 4.167
/// ms period): the ordinary run's lateness grows by about 0.92 ms a tick and the port faults
/// within three ticks. 2 ms late (under half a period) never faults and keeps a constant lag.
/// Measured (printed). Base: holds (guard of the ordinary-mode lateness fault, which the ruling
/// keeps).
#[test]
fn a_steadily_late_worker_faults_an_ordinary_run_within_three_ticks() {
    let r = rise(0.0, &|_| 3_000_000);
    eprintln!("check (i), 3 ms late: {} Clocks at 600 BPM, faults {}, lags {:?} ms", r.clocks.len(), r.faults, lags(&r));
    assert!(r.faults >= 1, "3 ms late: the port faults");
    assert!(r.clocks.len() <= 3, "within three ticks: {:?}", lags(&r));
    let r = rise(0.0, &|_| 2_000_000);
    assert_eq!(r.faults, 0, "2 ms late: no fault");
    assert!(lags(&r).iter().all(|l| (l - 2.0).abs() < 0.01), "2 ms late: a constant lag: {:?}", lags(&r));
}

/// The reviewer's check (ii) and the rule it led to: the same rise at Delay -100 ms (crossings 96 to
/// 98 went ahead under the old map, so the run recovers at the minimum spacing, limit (b)) with
/// every send 3 ms late from the record's read: each recovery clock goes 2.083 + 3 ms after the
/// last, slower than the 4.167 ms grid, so the lag grows about 0.92 ms a clock and never ends.
/// Before the rule: no fault, the device runs at about 492 BPM against transit's 600, off the beat
/// without end (printed: the measurement). Now: the port faults at the crossing where the lag has
/// grown at [`LAG_GROWTH`] consecutive crossings. The same for a late start's catch-up (a 600 BPM
/// start, every send 3 ms late). Base failure: no fault (the silent drift). Control: the growth
/// count never reaching its bound: fails.
#[test]
fn a_recovery_or_catch_up_whose_lag_keeps_growing_faults_the_port() {
    let r = rise(-100.0, &|_| 3_000_000);
    let l = lags(&r);
    eprintln!("check (ii), 3 ms late in the 60 to 600 BPM recovery: {} Clocks, faults {}, lags {l:?} ms", r.clocks.len(), r.faults);
    assert!(r.faults >= 1, "the growing recovery faults: lags {l:?}");
    assert!(l.windows(2).skip(1).all(|w| w[1] > w[0]), "the lag grows at every clock until the fault: {l:?}");
    // Crossings 96 to 98 went ahead under the old map; the recovery begins with crossing 99, sent
    // when the record is read, and the port faults once its lag has grown LAG_GROWTH times.
    let recovered = r.clocks.iter().filter(|c| c.0 >= 99).count();
    assert!(recovered <= LAG_GROWTH + 1, "faulted within {LAG_GROWTH} growing clocks of the recovery: {l:?}");
    // A late start's catch-up: 600 BPM from song zero, every send 3 ms late.
    let mut rig = Rig::new(super::clock::clocked());
    rig.map = map(600.0);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let mut stamped = Vec::new();
    run_late(&mut rig.sender, H0, host(48_000) + 1_000_000_000, &|_| 3_000_000, &mut stamped);
    let clocks = clock_sends(&stamped);
    eprintln!("a 600 BPM start, 3 ms late at every send: {} Clocks, faults {}", clocks.len(), rig.sender.counts(0).faults);
    assert!(rig.sender.counts(0).faults >= 1, "the growing catch-up faults");
    assert!(clocks.len() <= 2 * LAG_GROWTH + 2, "within a few clocks: {}", clocks.len());
}

/// No fault for a recovery that converges, however far behind it starts: the 60 to 600 BPM recovery
/// with an on-time worker (limit (b): 38 clocks at 2.083 ms, 75 ms behind at first), with a worker
/// 1 and 2 ms late at every send (under half a period: the lag shrinks every clock; at 2 ms only by
/// 0.083 ms a clock, so it is still about 59 ms behind after a second, measured), and with one 3 ms
/// late at every other wake (the lag grows at one clock and shrinks at the next). On time and 1 ms
/// late the recovery ends, the last clocks on their grid plus the worker's lateness. Base: holds
/// (guard).
#[test]
fn a_converging_recovery_never_faults_however_far_behind() {
    let cases: [(&str, &dyn Fn(usize) -> u64, Option<f64>); 4] = [
        ("on time", &|_| 0, Some(0.0)),
        ("1 ms late", &|_| 1_000_000, Some(1.0)),
        ("2 ms late", &|_| 2_000_000, None),
        ("3 ms late at every other wake", &|n| if n % 2 == 0 { 3_000_000 } else { 0 }, None),
    ];
    for (what, late, tail) in cases {
        let r = rise(-100.0, late);
        let l = lags(&r);
        assert_eq!(r.faults, 0, "{what}: no fault: {l:?}");
        let start = l.iter().copied().fold(0.0, f64::max);
        assert!(start > 70.0, "{what}: the recovery starts far behind: {l:?}");
        assert!(l.len() > 200, "{what}: the clock runs on: {}", l.len());
        let end = l[l.len() - 1];
        eprintln!("{what}: {} Clocks, the lag from {start:.2} ms to {end:.2} ms", l.len());
        assert!(end < start, "{what}: converging: {start} to {end}");
        if let Some(tail) = tail {
            assert!(l[l.len() - 20..].iter().all(|x| *x <= tail + 0.01), "{what}: back on the grid: {:?}", &l[l.len() - 20..]);
        }
    }
}

/// The streak rule's edge, in the same recovery: a worker 2.2 ms late (0.117 ms over half the 600
/// BPM period, so each late send grows the lag by that little, far under a period in all) at five
/// sends in a row and on time at the sixth never faults; six late sends in a row fault at the
/// sixth growth. Base failure: none (the five-in-six case), the six-in-a-row case does not fault.
/// Control: the streak bound one larger (the six-in-a-row case passes).
#[test]
fn five_growing_crossings_then_one_shrinking_never_fault_and_six_in_a_row_do() {
    let late = 2_200_000;
    let five = rise(-100.0, &|n| if n % 6 == 5 { 0 } else { late });
    let l = lags(&five);
    assert_eq!(five.faults, 0, "five late in six: no fault: {l:?}");
    let mut streak = (0usize, 0usize);
    for w in l.windows(2).skip(3) {
        streak.0 = if w[1] > w[0] { streak.0 + 1 } else { 0 };
        streak.1 = streak.1.max(streak.0);
    }
    assert_eq!(streak.1, 5, "the longest growth is five crossings: {l:?}");
    let six = rise(-100.0, &|n| if n % 7 == 6 { 0 } else { late });
    assert!(six.faults >= 1, "six late in a row: the port faults: {:?}", lags(&six));
}

/// The balance rule: a worker 3 ms late at five sends in six never grows the lag six times in a
/// row, yet drifts on balance (5 x 0.917 - 2.083 = +2.5 ms a sixteenth; before the rule measured
/// from 80.5 to 171.4 ms over 221 Clocks with no fault). It now faults once the lag has risen more
/// than a period (4.167 ms) above the lowest it reached since the recovery began (printed: after how
/// many Clocks and at what lag). Base failure (streak rule only): no fault. Control: the balance
/// bound at two periods (this case then faults later; the boundary test below fails).
#[test]
fn a_recovery_that_drifts_on_balance_faults_once_its_lag_rises_a_period_above_its_lowest() {
    let r = rise(-100.0, &|n| if n % 6 == 5 { 0 } else { 3_000_000 });
    let l = lags(&r);
    assert!(r.faults >= 1, "five late in six: the drift faults: {l:?}");
    let low = l[3..].iter().copied().fold(f64::INFINITY, f64::min);
    let last = l[l.len() - 1];
    eprintln!("five late sends in six: faulted after {} Clocks of the recovery, the last sent {last:.2} ms behind (lowest {low:.2} ms)", l.len() - 3);
    assert!(last - low <= 4.167 + 0.01, "it faults at the first Clock that would rise past a period: {l:?}");
}

/// The balance rule's edge: an on-time recovery (converging) whose worker is late at five sends in
/// a row (passes 10 to 14) by just enough that the lag rises in all by just under a period (no
/// fault) or just over (fault: the send that would rise past it), then on time again; and a
/// recovery that converges, plateaus (the worker late by half a period less a nanosecond: the lag
/// stays within a nanosecond) for twenty Clocks, and converges again (no fault). Base failure: the
/// just-over case does not fault. Control: the balance bound at two periods.
#[test]
fn a_rise_of_just_under_a_period_never_faults_and_just_over_does() {
    let period: f64 = 60e9 / (600.0 * 24.0);
    let half = (period / 2.0).ceil();
    for (rise_ns, faults) in [(period - 50_000.0, false), (period + 50_000.0, true)] {
        let late = (half + rise_ns / 5.0 - (half * 2.0 - period)).round() as u64;
        let r = rise(-100.0, &|n| if (10..15).contains(&n) { late } else { 0 });
        let l = lags(&r);
        assert_eq!(r.faults >= 1, faults, "a rise of {:.3} ms (late {late} ns at five sends): {l:?}", rise_ns / 1e6);
    }
    let plateau = (period - half).floor() as u64;
    let r = rise(-100.0, &|n| if (10..30).contains(&n) { plateau } else { 0 });
    assert_eq!(r.faults, 0, "a plateau then convergence: no fault: {:?}", lags(&r));
}

/// The port's text names the cause of a falling-behind fault, and only of that fault.
#[test]
fn a_falling_behind_fault_names_its_cause() {
    let mut rig = Rig::new(super::clock::clocked());
    rig.map = map(600.0);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let mut stamped = Vec::new();
    run_late(&mut rig.sender, H0, host(48_000) + 1_000_000_000, &|_| 3_000_000, &mut stamped);
    let now = host(48_000) + 1_000_000_000;
    assert_eq!((rig.sender.counts(0).behind, rig.sender.label(0, now)), (1, Some(SYNC_BEHIND)));
    // A lateness fault of an ordinary run keeps the plain text.
    let mut rig = Rig::new(PortConfig { output_delay_ms: 0.0, ..super::clock::clocked() });
    rig.map = map(60.0);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let read = host(EDIT) - LEAD_NS;
    let mut stamped = Vec::new();
    run_late(&mut rig.sender, H0, read, &|_| 0, &mut stamped);
    rig.map = map(600.0);
    rig.feed(record(1, AppliedKind::Tempo, 19_200, true, EDIT), read);
    run_late(&mut rig.sender, read, read + 100_000_000, &|_| 3_000_000, &mut stamped);
    assert_eq!((rig.sender.counts(0).behind, rig.sender.label(0, read + 100_000_000)), (0, Some(SYNC_FAULT)));
}
