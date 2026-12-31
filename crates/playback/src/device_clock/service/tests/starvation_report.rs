//! Reports (#880), printed and never gated: what a clock worker that does not run costs a recording
//! start. Run one with `cargo test --release -p transit-playback --lib -- --ignored --nocapture
//! --test-threads=1 starvation_report`.
//!
//! - `placement_around_an_overflow` is deterministic: the worker's own [`Pump::step`] behind the real
//!   lane of [`OBSERVATIONS`], both on stepped host time, the worker skipping its steps until the
//!   lane has refused some observations.
//! - `placement_around_a_loss_in_a_recorded_trace` removes observations from a real device's
//!   trace, beside the same trace whole.
//! - `the_worker_cost_per_observation`, `the_worker_wake_interval` and
//!   `the_worker_behind_a_paced_device` time this machine.
//! - `the_worker_wakes_and_losses_of_one_run` times this machine too: the wakes and the losses of the
//!   same run, which the two before it take in runs of their own.
use super::displaced::{Cadence, Case, Shape};
use super::displaced_stream::{Outcome, RESOLVE_NS, Stream, TICK};
use super::*;
use crate::device_clock::{ClockFitter, OBSERVATIONS};
use crate::record::start::observed::History;
use std::time::Instant;

const BLOCKS: [u64; 7] = [32, 64, 128, 256, 512, 1024, 2048];
const RATES: [u64; 4] = [44_100, 48_000, 96_000, 192_000];
/// The worker runs normally this long: the second before the stall is all evidence.
const WARM: u64 = 1_100_000_000;
/// Blocks looked at on each side of the hole.
const AROUND: u64 = 24;

fn ms(ns: u64) -> f64 {
    ns as f64 / 1e6
}

/// A stream whose worker steps every 5 ms, skips every step after `stalled`, and steps again at
/// `resumed`, then every 5 ms.
fn stalled_case(block: u64, rate: u64, shape: Shape, invalid: bool, resumed: u64) -> (Case, u64) {
    let mut case = Case::new(block, rate, 0, &[]);
    let mut steps: Vec<u64> = (1..=WARM / TICK).map(|k| case.opened + k * TICK).collect();
    let stalled = *steps.last().unwrap();
    steps.push(resumed);
    case.cadence = Cadence::Steps(steps);
    case.shape = shape;
    case.invalid = invalid.then_some(|_| true);
    (case, stalled)
}

/// The first callback the full lane refuses while the worker is stalled, and when it is delivered.
fn first_lost(block: u64, rate: u64) -> (u64, u64, u64) {
    let (case, stalled) = stalled_case(block, rate, Shape::Separate, false, u64::MAX - TICK);
    let mut stream = Stream::open(&case);
    let mut callback = 0;
    while stream.lost.is_empty() {
        assert!(stream.advance(case.stamp(callback).0));
        callback = stream.delivered;
    }
    (stream.lost[0], case.stamp(stream.lost[0]).0, stalled)
}

/// A start at block `at`: at the host time its middle was captured (`timed`; the newest block
/// delivered is then an earlier one), or with no host time, just as it is delivered. The ordinal is
/// the newest delivered block's first frame, as `Publisher::duplex_input_frame` gives it. Returns
/// the outcome, when it was decided and the latch's own time, and the callbacks lost.
fn start_at(case: &Case, at: u64, timed: bool) -> (Outcome, u64, u64, Vec<u64>) {
    let mut stream = Stream::open(case);
    let mut take = stream.arm();
    let host = case.true_ns(case.first_frame(at)) + case.period * 500_000_000 / case.rate;
    let latch_at = if timed { host } else { case.stamp(at).0 };
    stream.run_until(latch_at);
    let ordinal = stream.next_frame() - case.period;
    stream.latch(&mut take, if timed { host } else { 0 }, Some(ordinal));
    let (outcome, decided) = stream.resolve(&take, RESOLVE_NS);
    let end = case.stamp(stream.delivered + 1).0;
    stream.run_until(end);
    (outcome, decided.unwrap_or(u64::MAX), latch_at, stream.lost.clone())
}

fn word(outcome: Outcome) -> String {
    match outcome {
        Outcome::Exact(_) => "exact".into(),
        Outcome::Approximate(_) => "estimated".into(),
        Outcome::Refused(why) => format!("refused ({why})"),
        Outcome::Pending => "pending".into(),
    }
}

/// Outcomes of consecutive callbacks as runs: `from..=to outcome`, relative to `zero`.
fn runs(outcomes: &[(u64, Outcome)], zero: u64) -> String {
    let mut out: Vec<(i64, i64, String)> = Vec::new();
    for (at, outcome) in outcomes {
        let (at, word) = (*at as i64 - zero as i64, word(*outcome));
        match out.last_mut() {
            Some(last) if last.2 == word => last.1 = at,
            _ => out.push((at, at, word)),
        }
    }
    out.iter().map(|(a, b, w)| format!("[{a}..={b}] {w}")).collect::<Vec<_>>().join(", ")
}

/// For every buffer and rate: how long a stall the lane absorbs, and what a start placed around the
/// lost observations gets, for one lost observation and for a quarter of a second of them.
#[test]
#[ignore = "a report: prints the tables, asserts nothing about them"]
fn placement_around_an_overflow() {
    for rate in RATES {
        for block in BLOCKS {
            let (lost, lost_at, stalled) = first_lost(block, rate);
            println!("{rate} Hz, {block} frames: the first loss {:.3} ms after the worker's last step", ms(lost_at - stalled));
            let period = block * 1_000_000_000 / rate;
            for count in [1, 250_000_000u64.div_ceil(period).max(2)] {
                // The worker runs again just after the last loss.
                let last = lost + count - 1;
                for (name, shape, invalid) in [
                    ("host time, no ordinal", Shape::Separate, false),
                    ("host time and ordinal", Shape::Eligible, false),
                    ("ordinal only", Shape::Eligible, true),
                ] {
                    let resumed = Case::new(block, rate, 0, &[]).stamp(last).0 + 1_000;
                    let (case, _) = stalled_case(block, rate, shape, invalid, resumed);
                    // At most a few blocks inside a long hole: its edges.
                    let inside = (lost..=last).filter(|c| *c < lost + 3 || *c + 3 > last);
                    let mut outcomes = Vec::new();
                    let mut first_placed = None;
                    for at in (lost - AROUND..lost).chain(inside).chain(last + 1..=last + AROUND) {
                        let (outcome, decided, latched, dropped) = start_at(&case, at, !invalid);
                        assert_eq!(dropped, (lost..=last).collect::<Vec<_>>(), "the losses");
                        if at > last && outcome.frame().is_some() && first_placed.is_none() {
                            first_placed = Some((at - last, decided - latched));
                        }
                        outcomes.push((at, outcome));
                    }
                    // Exact again: the first callback from which a start is (outcomes are monotonic there).
                    let (mut low, mut high) = (last, last + 1_300_000_000 / period + AROUND);
                    let exact = |at| matches!(start_at(&case, at, !invalid).0, Outcome::Exact(_));
                    let exact_again = exact(high).then(|| {
                        while high - low > 1 {
                            let middle = low + (high - low) / 2;
                            if exact(middle) { high = middle } else { low = middle }
                        }
                        (high - last, ms((high - last) * period))
                    });
                    println!(
                        "  {count} lost, {name}: {}; first placed: {:?} blocks after the last loss, decided after {:.3} ms; exact again (blocks, ms): {exact_again:?}",
                        runs(&outcomes, lost),
                        first_placed.map(|p| p.0),
                        first_placed.map_or(f64::NAN, |p| ms(p.1)),
                    );
                }
            }
        }
    }
}

/// The saved Focusrite USB ASIO trace (128 frames at 48 kHz, its callbacks bunched) with
/// observations removed as a full lane removes them: which presses each loss refuses.
#[test]
#[ignore = "a report: prints the refused presses, asserts nothing about them"]
fn placement_around_a_loss_in_a_recorded_trace() {
    use crate::record::start::observed::{Decision, replay::duty_cycle};
    for open in 0..2 {
        let whole = super::observed_trace::focusrite(open);
        for (from, count) in [(200, 0), (200, 1), (203, 1), (206, 1), (200, 8), (200, 40)] {
            let mut kept = whole.clone();
            kept.drain(from..from + count);
            let report = duty_cycle(&kept);
            // A press in a removed block is not replayed: it has no stamps to press at. The last
            // presses of every trace are refused because the trace ends, not for the loss.
            let decided: Vec<(u64, Decision)> =
                report.presses.iter().filter_map(|p| Some((kept[p.block].first_frame / u64::from(p.frames), p.decided?.0))).collect();
            let mut refused: Vec<(u64, u64, String)> = Vec::new();
            for (block, decision) in decided.iter().filter(|(_, d)| matches!(d, Decision::Refused(_))) {
                let why = format!("{decision:?}");
                match refused.last_mut() {
                    Some((_, last, was)) if *last + 1 == *block && *was == why => *last = *block,
                    _ => refused.push((*block, *block, why)),
                }
            }
            println!(
                "trace open {open}, blocks {from}..{} lost: {} presses decided, detections {}, refused {refused:?}",
                from + count,
                decided.len(),
                report.detections
            );
        }
    }
}

/// What the worker spends: the fit and the placement history per observation, and a whole step
/// with an empty and with a full lane.
#[test]
#[ignore = "a bench: prints this machine's timings, asserts nothing about them"]
fn the_worker_cost_per_observation() {
    const N: u64 = 20_000;
    for (rate, block) in [(48_000u64, 32u64), (48_000, 256), (48_000, 2048), (192_000, 32)] {
        let case = Case::new(block, rate, 0, &[]);
        let key = ClockKey { generation: 880, domain: 880, direction: Direction::Input };
        let observations: Vec<_> = (0..2 * N)
            .map(|k| crate::device_clock::Observation {
                key,
                first_frame: k * block,
                frames: block as u32,
                nominal_rate: rate as u32,
                stamp: case.stamp(k).1,
            })
            .collect();
        let (warm, timed) = observations.split_at(N as usize);
        let best = |mut run: Box<dyn FnMut() -> f64>| (0..5).map(|_| run()).fold(f64::MAX, f64::min);
        let (w, m) = (warm.to_vec(), timed.to_vec());
        let fit = best(Box::new(move || {
            let mut fitter = ClockFitter::new(key);
            for o in &w {
                let _ = fitter.observe(*o);
            }
            let started = Instant::now();
            for o in &m {
                let _ = std::hint::black_box(fitter.observe(*o));
            }
            started.elapsed().as_nanos() as f64 / N as f64
        }));
        let (w, m) = (warm.to_vec(), timed.to_vec());
        let keep = best(Box::new(move || {
            let mut history = History::new(key, rate as u32);
            for o in &w {
                let _ = history.push(*o);
            }
            let started = Instant::now();
            for o in &m {
                let _ = std::hint::black_box(history.push(*o));
            }
            started.elapsed().as_nanos() as f64 / N as f64
        }));
        // Whole steps: a full lane, then an empty one.
        let (mut observer, lane) = observation_lane(key, rate as u32);
        let reader = ClockReader { inner: Box::new(Reader { observations: lane, fitter: ClockFitter::new(key), origin: HostOrigin::default() }) };
        let (mut pump, _ui, _audio, _placements) = prepare(reader);
        let (mut full, mut empty) = (Vec::new(), Vec::new());
        for lane in observations.as_chunks::<OBSERVATIONS>().0 {
            lane.iter().for_each(|o| assert!(observer.record(block as usize, o.stamp)));
            let now = Some(lane[OBSERVATIONS - 1].stamp.host_callback_ns);
            for steps in [&mut full, &mut empty] {
                let started = Instant::now();
                assert!(pump.step(|| now));
                steps.push(started.elapsed().as_nanos() as f64 / 1e3);
            }
        }
        full.sort_by(f64::total_cmp);
        empty.sort_by(f64::total_cmp);
        println!(
            "{rate} Hz, {block} frames: fit {fit:.0} ns, history {keep:.0} ns per observation; a step with {OBSERVATIONS} waiting {:.1} us median, {:.1} us at most of {}; an empty step {:.2} us median",
            full[full.len() / 2],
            full[full.len() - 1],
            full.len(),
            empty[empty.len() / 2]
        );
    }
}

/// How often the worker's own wait really wakes it: `park_timeout` of [`PERIOD`], as its loop
/// calls it, on an idle machine and beside one or two spinning threads per logical processor.
#[test]
#[ignore = "a bench: prints this machine's wake intervals, asserts nothing about them"]
fn the_worker_wake_interval() {
    let processors = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    for spinning in [0, processors, 2 * processors] {
        let stop = AtomicBool::new(false);
        let mut wakes: Vec<f64> = std::thread::scope(|s| {
            for _ in 0..spinning {
                s.spawn(|| {
                    while !stop.load(Ordering::Relaxed) {
                        std::hint::spin_loop();
                    }
                });
            }
            let worker = s.spawn(|| {
                let mut last = Instant::now();
                (0..2_000)
                    .map(|_| {
                        std::thread::park_timeout(PERIOD);
                        let now = Instant::now();
                        let gap = (now - last).as_nanos() as f64 / 1e6;
                        last = now;
                        gap
                    })
                    .collect()
            });
            // The spinning threads stop before a panic is passed on: the scope waits for them.
            let wakes = worker.join();
            stop.store(true, Ordering::Relaxed);
            wakes.unwrap()
        });
        wakes.sort_by(f64::total_cmp);
        let at = |q: f64| wakes[((wakes.len() - 1) as f64 * q) as usize];
        println!(
            "{spinning} spinning threads on {processors} processors: wakes every {:.2} ms median, {:.2} ms at 99 percent, {:.2} ms at 99.9 percent, {:.2} ms at most",
            at(0.5),
            at(0.99),
            at(0.999),
            at(1.0)
        );
    }
}

/// The real clock worker behind a device paced in real time (a promoted thread offering one
/// observation per block): how many the lane refuses in ten seconds, on this machine as it is and
/// beside one spinning thread per logical processor.
#[test]
#[ignore = "a bench: prints this machine's losses, asserts nothing about them"]
fn the_worker_behind_a_paced_device() {
    let processors = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    for (spinning, rate, block) in
        [0, processors].into_iter().flat_map(|n| [(n, 192_000u64, 32u64), (n, 96_000, 32), (n, 192_000, 64), (n, 48_000, 32)])
    {
        let (callback, reader) = crate::device_clock::stream_clock(Direction::Input, rate as u32).unwrap();
        let mut observer = callback.observer;
        let service = ClockService::start(reader).unwrap();
        let stop = AtomicBool::new(false);
        let (offered, late, promoted) = std::thread::scope(|s| {
            for _ in 0..spinning {
                s.spawn(|| {
                    while !stop.load(Ordering::Relaxed) {
                        std::hint::spin_loop();
                    }
                });
            }
            let device = s.spawn(|| {
                let promoted = transit_rt::promote_audio_thread();
                let case = Case::new(block, rate, 0, &[]);
                let (started, n) = (Instant::now(), 10 * rate / block);
                let mut late = 0;
                for k in 0..n {
                    let due = std::time::Duration::from_nanos((k + 1) * block * 1_000_000_000 / rate);
                    while started.elapsed() < due {
                        std::hint::spin_loop();
                    }
                    late = late.max((started.elapsed() - due).as_nanos() as u64);
                    observer.record(block as usize, case.stamp(k).1);
                }
                let how = format!("{promoted:?}");
                transit_rt::demote(promoted);
                (n, late, how)
            });
            // As above: the spinning threads stop before a panic is passed on.
            let done = device.join();
            stop.store(true, Ordering::Relaxed);
            done.unwrap()
        });
        println!(
            "{rate} Hz, {block} frames beside {spinning} spinning threads: {} of {offered} observations refused (the device at most {:.2} ms late; {promoted})",
            observer.counts.dropped.load(Ordering::Relaxed),
            ms(late)
        );
        drop(service);
    }
}

/// The gaps between consecutive wakes in `at`, summed up: how many exceed each lane span measured
/// here, and apart from those, how many exceed the 100 ms a published map lives past its newest
/// observation. The first can lose observations; the second loses none, it leaves a reader
/// without a map.
fn gaps(at: &[Instant]) -> String {
    let mut gaps: Vec<f64> = at.windows(2).map(|w| (w[1] - w[0]).as_nanos() as f64 / 1e6).collect();
    gaps.sort_by(f64::total_cmp);
    let q = |q: f64| gaps.get((gaps.len().saturating_sub(1) as f64 * q) as usize).copied().unwrap_or(f64::NAN);
    let over = |ms: f64| gaps.iter().filter(|gap| **gap > ms).count();
    let span = |rate: u64, block: u64| (OBSERVATIONS as u64 * block * 1_000_000 / rate) as f64 / 1e3;
    let (short, long) = (span(192_000, 32), span(96_000, 32));
    format!(
        "{} wakes, {:.2} ms median, {:.2} ms at 99 percent, {:.2} ms at most; {} over {short:.1} ms, {} over {long:.1} ms; {} over the map's {:.0} ms",
        gaps.len(),
        q(0.5),
        q(0.99),
        q(1.0),
        over(short),
        over(long),
        over(ms(crate::device_clock::HORIZON_NS)),
        ms(crate::device_clock::HORIZON_NS)
    )
}

/// The wakes and the losses of the same run, beside one spinning thread per logical processor. Each
/// round measures a bare waiter alone (as `the_worker_wake_interval` does), then the real worker
/// behind a paced device (as `the_worker_behind_a_paced_device` does) with the same bare waiter
/// beside it. The real worker's steps are timed where it reads its host time, once a step before it
/// drains, with the observations offered by then: more than the lane holds between two steps must
/// be lost, so the losses that follow from the steps stand beside the losses counted.
#[test]
#[ignore = "a bench: prints this machine's wakes and losses, asserts nothing about them"]
fn the_worker_wakes_and_losses_of_one_run() {
    use std::sync::atomic::AtomicU64;
    /// About the 2,000 wakes the wake report takes, at the system tick.
    const SECONDS: u64 = 35;
    const ROUNDS: u32 = 3;
    let processors = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    for round in 1..=ROUNDS {
        for device in [None, Some((192_000u64, 32u64)), Some((96_000, 32)), Some((192_000, 64))] {
            let (stop, offered) = (AtomicBool::new(false), Arc::new(AtomicU64::new(0)));
            let steps = Arc::new(Mutex::new(Vec::<(Instant, u64)>::with_capacity(16_384)));
            let (mut observer, service) = device
                .map(|(rate, _)| {
                    let (callback, reader) = crate::device_clock::stream_clock(Direction::Input, rate as u32).unwrap();
                    let (origin, offered, steps) = (reader.host_origin(), Arc::clone(&offered), Arc::clone(&steps));
                    let now = move || {
                        steps.lock().unwrap().push((Instant::now(), offered.load(Ordering::Relaxed)));
                        origin.now_ns()
                    };
                    (callback.observer, ClockService::start_with(reader, now, PERIOD).unwrap())
                })
                .unzip();
            let lane = observer.as_mut();
            let (wakes, late) = std::thread::scope(|s| {
                for _ in 0..processors {
                    s.spawn(|| {
                        while !stop.load(Ordering::Relaxed) {
                            std::hint::spin_loop();
                        }
                    });
                }
                let waiter = s.spawn(|| {
                    let started = Instant::now();
                    let mut wakes = Vec::with_capacity(16_384);
                    while started.elapsed().as_secs() < SECONDS {
                        std::thread::park_timeout(PERIOD);
                        wakes.push(Instant::now());
                    }
                    wakes
                });
                let offered = &offered;
                let paced = device.zip(lane).map(|((rate, block), observer)| {
                    s.spawn(move || {
                        let promoted = transit_rt::promote_audio_thread();
                        let how = format!("{promoted:?}");
                        let case = Case::new(block, rate, 0, &[]);
                        let (started, mut late) = (Instant::now(), 0);
                        for k in 0..SECONDS * rate / block {
                            let due = std::time::Duration::from_nanos((k + 1) * block * 1_000_000_000 / rate);
                            while started.elapsed() < due {
                                std::hint::spin_loop();
                            }
                            late = late.max((started.elapsed() - due).as_nanos() as u64);
                            observer.record(block as usize, case.stamp(k).1);
                            offered.store(k + 1, Ordering::Relaxed);
                        }
                        transit_rt::demote(promoted);
                        (late, how)
                    })
                });
                // As above: the spinning threads stop before a panic is passed on.
                let (wakes, late) = (waiter.join(), paced.map(std::thread::ScopedJoinHandle::join));
                stop.store(true, Ordering::Relaxed);
                (wakes.unwrap(), late.map(Result::unwrap))
            });
            println!("round {round}, {processors} spinning threads, device {device:?} (Hz, frames)");
            println!("  a bare waiter: {}", gaps(&wakes));
            if let (Some(observer), Some((late, how))) = (&observer, late) {
                let steps = steps.lock().unwrap().clone();
                let follow: u64 = steps.windows(2).map(|w| (w[1].1 - w[0].1).saturating_sub(OBSERVATIONS as u64)).sum();
                let most = steps.windows(2).map(|w| w[1].1 - w[0].1).max().unwrap_or(0);
                println!("  the real worker: {}", gaps(&steps.iter().map(|step| step.0).collect::<Vec<_>>()));
                println!(
                    "  {} of {} observations refused by the full lane; {follow} follow from its steps ({most} offered between two at most, {OBSERVATIONS} fit); the device at most {:.2} ms late ({how})",
                    observer.counts.dropped.load(Ordering::Relaxed),
                    offered.load(Ordering::Relaxed),
                    ms(late)
                );
            }
            drop(service);
        }
    }
}
