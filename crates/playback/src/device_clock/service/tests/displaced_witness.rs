//! THE LARGEST ESTIMATED ERRORS of the census (widened population, 20.1 ms), WRITTEN OUT for the
//! maintainer's qualification question (2026-12-16): what evidence the Estimated decision rests on,
//! whether anything observable at decision time contradicts it, and whether the stream is plausible
//! backend behavior. No rule is changed here: each witness PRINTS its stream, callback by callback,
//! and PINS the outcome it gets today.
//!
//! Every Estimated start beyond 5 ms in the census is of one family: `GenerationStart` (the
//! widened generator), +20.1 ms from block 0 for 3 to 16 blocks, then truthful, with no declared
//! discontinuity, of kind Host, Common or (at 1,024 frames) Capture.
use super::displaced::Case;
use super::displaced_stream::{Outcome, RESOLVE_NS, Stream, record};
use super::displaced_widened::{Family, widened};
use crate::device_clock::Observation;
use crate::record::start::observed::{Class, Decision, History, Short, trace};

/// The generated case named `what` at `period` (the generator is deterministic: its description
/// and period are its seed).
fn case(period: u64, what: &str) -> Case {
    widened(period, Family::GenerationStart).into_iter().find(|w| w.what == what).map(|w| w.case).expect("the generator makes it")
}

/// Write the stream out: per callback its frames, delivery, the three stamps, and each stamp's
/// paired phase against the true line (what the decision reads, in ms).
fn write_out(name: &str, case: &Case, through: u64) {
    let o = case.opened as i128;
    let ms = |ns: i128| ns as f64 / 1e6;
    println!(
        "witness {name}: {} frames nominal, {} Hz, {:?} blocks, cadence {:?}, latch at {:.3} ms",
        case.period,
        case.rate,
        case.blocks,
        case.cadence,
        ms(case.latch as i128)
    );
    println!(
        "witness {name}: k first frames | delivered host_cb backend_cb backend_frame (ms after open) | true capture of first frame | capture phase off truth | callback phase off truth"
    );
    for k in 0..through {
        let (due, s) = case.stamp(k);
        let first = case.first_frame(k);
        let frames = case.frames(k);
        let truth_first = case.true_ns(first) as i128;
        let truth_end = case.true_ns(first + frames) as i128;
        let (host, cb, cap) = (s.host_callback_ns as i128, s.backend_callback_ns as i128, s.backend_frame_ns as i128);
        // The decision's capture phase pairs the backend's capture time onto the host clock:
        // host + capture - callback; its callback phase is the host stamp against the block's end.
        let capture_off = host + cap - cb - truth_first;
        let callback_off = host - truth_end;
        println!(
            "witness {name}: {k:>2} {first:>6} {frames:>4} | {:>9.3} {:>9.3} {:>9.3} {:>9.3} | {:>9.3} | {:>+8.3} | {:>+8.3}{}",
            ms(due as i128 - o),
            ms(host - o),
            ms(cb - o),
            ms(cap - o),
            ms(truth_first - o),
            ms(capture_off),
            ms(callback_off),
            if case.declares(k) { " declared" } else { "" }
        );
    }
}

/// One witness: its stream written out, its outcome pinned: Estimated, `error` frames from the truth.
fn witness(name: &str, period: u64, what: &str, through: u64, error: i64) {
    let case = case(period, what);
    write_out(name, &case, through);
    let run = record(&case);
    println!(
        "witness {name}: {what} at {period}: outcome {:?}, truth {:?}, decided {:?} at {:?} ms after open",
        run.outcome,
        run.truth,
        run.stream.shadow.decided,
        run.resolved_at.map(|t| (t as f64 - case.opened as f64) / 1e6)
    );
    let got = match (run.outcome, run.truth) {
        (Outcome::Approximate(got), Some(truth)) => got as i64 - truth as i64,
        other => panic!("{name}: {other:?}"),
    };
    assert_eq!(got, error, "{name}");
}

/// The smallest: 256 frames at 48 kHz, the host stamps of blocks 0 to 2 20.1 ms late, the start in
/// block 4 (Eighths blocks, a worker every third callback): Estimated 171, truth 1136.
#[test]
fn the_smallest_20_ms_witness_host() {
    witness("host x3", 256, "start Host 20100000 from 0 x3 After 48000 Eighths", 8, -965);
}

/// The same with every stamp of blocks 0 to 2 20.1 ms late (Common).
#[test]
fn the_20_ms_witness_common() {
    witness("common x3", 256, "start Common 20100000 from 0 x3 After 48000 Eighths", 8, -965);
}

/// The only Capture-kind witness: 1,024 frames, the capture stamps of blocks 0 to 15 20.1 ms late,
/// the start in block 8.
#[test]
fn the_20_ms_witness_capture() {
    witness("capture x16", 1_024, "start Capture 20100000 from 0 x16 Within 48000 Fixed", 18, -965);
}

/// THE DECISION TRACE of a witness (b076h; test-only, no rule): every event of the stream in order
/// (deliveries and worker steps, with what the observed decision returned at each step since the
/// latch), then the admission of every observation with its reason, then the committing decision's
/// internal values, recomputed from the shadow history exactly as it stood when the decision
/// committed (`decide` is pure; the recomputation is asserted equal to the committed decision).
fn traced(name: &str, period: u64, what: &str) -> (Decision, Vec<Class>) {
    let case = case(period, what);
    let t = case.at();
    let ms = |ns: u64| (ns as f64 - case.opened as f64) / 1e6;
    let mut stream = Stream::open(&case);
    let mut take = stream.arm();
    let end = t + RESOLVE_NS;
    let mut events = Vec::new();
    let mut latched = false;
    while stream.shadow.decided.is_none() {
        let (delivered, steps) = (stream.delivered, stream.steps);
        if !latched && !stream.advance(t) {
            // As `record_latched`: the stream run to T, then the latch.
            let ordinal = stream.ordinal();
            stream.latch(&mut take, t, ordinal);
            events.push(format!("latch: the start latched, T = {:.3} ms", ms(t)));
            latched = true;
            continue;
        }
        if latched {
            assert!(stream.advance(end), "{name}: the start decides");
        }
        if stream.delivered > delivered {
            let k = delivered;
            let (due, stamp) = case.stamp(k);
            events.push(format!("deliver block {k} at {:.3} ms (host stamp {:.3} ms)", ms(due), ms(stamp.host_callback_ns)));
        }
        if stream.steps > steps {
            let now = stream.now;
            let state = match (stream.shadow.decided, stream.shadow.latched, stream.shadow.deadline) {
                (Some((decision, at)), ..) => format!("COMMITTED {decision:?} (step at {:.3} ms)", ms(at)),
                (None, Some(t), Some(deadline)) => format!("{:?}", stream.shadow.history.decide(t, Some(now), deadline)),
                _ => "no start yet".to_string(),
            };
            events.push(format!("worker step at {:.3} ms: entries {}; decision {state}", ms(now), stream.shadow.history.pushed()));
        }
    }
    let (decision, at) = stream.shadow.decided.expect("decided");
    let deadline = stream.shadow.deadline.expect("a deadline");
    // Admission: the same observations into a fresh history, recorded.
    trace::start(case.opened);
    let mut fresh = History::new(stream.key, case.rate as u32);
    for k in 0..stream.delivered {
        let (_, stamp) = case.stamp(k);
        fresh.push(Observation {
            key: stream.key,
            first_frame: case.first_frame(k),
            frames: case.frames(k) as u32,
            nominal_rate: case.rate as u32,
            stamp,
        });
    }
    let admission = trace::take();
    let classes: Vec<Class> = (0..fresh.pushed()).map(|s| fresh.entry(s).expect("kept").class).collect();
    let shadow: Vec<Class> = (0..stream.shadow.history.pushed()).map(|s| stream.shadow.history.entry(s).expect("kept").class).collect();
    assert_eq!(classes, shadow, "{name}: the fresh history admits as the shadow's");
    // The committing decision, recomputed and recorded.
    trace::start(case.opened);
    let again = stream.shadow.history.decide(t, Some(at), deadline);
    let inside = trace::take();
    assert_eq!(again, decision, "{name}: the recomputed decision is the committed one");
    for line in events.iter().chain(&admission).chain(&inside) {
        println!("trace {name}: {line}");
    }
    println!("trace {name}: truth {:?}, decided {decision:?}", case.truth(t));
    (decision, classes)
}

/// The smallest witness's decision, traced (b076h item 1): blocks 3 to 5 fail admission (their host
/// stamps are not after block 2's), so the basis span is cut at block 2 and the start is Estimated
/// for Span on blocks 0 to 2 alone.
#[test]
fn the_smallest_20_ms_witness_decision_traced() {
    let (decision, classes) = traced("host x3", 256, "start Host 20100000 from 0 x3 After 48000 Eighths");
    assert!(matches!(decision, Decision::Estimated { frame: 171, .. }), "{decision:?}");
    assert_eq!(&classes[..3], &[Class::Evidence; 3]);
    assert!(classes[3..].iter().all(|&c| c == Class::Failed), "{classes:?}");
}

/// Whether `case`'s first `callbacks` callbacks are a stream a running device can report: host
/// stamps strictly increasing (a monotonic clock read in each callback), both backend stamps never
/// decreasing, and every block's frames ending (capture stamp plus the block's nominal duration) no
/// later than the backend callback that delivered them.
fn monotonic(case: &Case, callbacks: u64) -> bool {
    let mut previous: Option<(u64, i64, i64)> = None;
    (0..callbacks).all(|k| {
        let (_, s) = case.stamp(k);
        let duration = (case.frames(k) * 1_000_000_000 / case.rate) as i64;
        let ok = s.backend_frame_ns + duration <= s.backend_callback_ns
            && previous.is_none_or(|(h, cb, cap)| s.host_callback_ns > h && s.backend_callback_ns >= cb && s.backend_frame_ns >= cap);
        previous = Some((s.host_callback_ns, s.backend_callback_ns, s.backend_frame_ns));
        ok
    })
}

/// b076h item 1, the POSSIBLE variant: every 20.1 ms generation-start case of the widened generator
/// that is a monotonic stream through the start's decision (see [`monotonic`]), recorded, with its
/// outcome and error printed. Measures; asserts only that the subset is not empty.
#[test]
fn the_monotonic_20_ms_generation_start_streams_measured() {
    let mut rows = Vec::new();
    for period in [256, 1_024, 4_096] {
        for w in widened(period, Family::GenerationStart) {
            if !w.what.contains("20100000") {
                continue;
            }
            let run = record(&w.case);
            let shift = w.case.shifts[0];
            let returned = shift.from + shift.len;
            // Monotonic through everything delivered, and through the return of the stamps.
            if !monotonic(&w.case, run.stream.delivered.max(returned + 1)) {
                continue;
            }
            let decided_at = run.stream.shadow.decided.map(|(_, at)| at);
            let seen = if decided_at.is_some_and(|at| w.case.stamp(returned).0 <= at) {
                "return seen before the decision"
            } else {
                "return NOT seen before the decision"
            };
            let error = match (run.outcome.frame(), run.truth) {
                (Some(got), Some(truth)) => Some((got as i64 - truth as i64, (got as f64 - truth as f64) * 1e3 / w.case.rate as f64)),
                _ => None,
            };
            rows.push(format!("{period} {}: {:?}, truth {:?}, error {error:?}; {seen}", w.what, run.outcome, run.truth));
        }
    }
    for row in &rows {
        println!("monotonic 20 ms: {row}");
    }
    println!("monotonic 20 ms: {} streams", rows.len());
    assert!(!rows.is_empty());
}

/// A history of `blocks` (frames, then host callback, backend callback and backend capture in ms),
/// every stamp a backend estimate, the decision of a start at host time `t_ms` after all of them
/// were drained (the deadline far away), traced.
fn decide_on(rate: u32, blocks: &[(u32, i64, i64, i64)], t_ms: u64) -> Decision {
    let key = crate::device_clock::ClockKey { generation: 77, domain: 77, direction: crate::device_clock::Direction::Input };
    let ms = |ms: i64| ms * 1_000_000;
    let mut history = History::new(key, rate);
    let mut first = 0;
    trace::start(0);
    for &(frames, host, callback, capture) in blocks {
        history.push(Observation {
            key,
            first_frame: first,
            frames,
            nominal_rate: rate,
            stamp: crate::device_clock::Stamp {
                host_callback_ns: ms(host) as u64,
                backend_callback_ns: ms(callback),
                backend_frame_ns: ms(capture),
                quality: crate::device_clock::Quality::BackendEstimate,
                offset_uncertainty_ns: None,
                discontinuity: false,
            },
        });
        first += u64::from(frames);
    }
    let now = ms(blocks.last().expect("blocks").1) as u64;
    let decision = history.decide(t_ms * 1_000_000, Some(now), now + 1_000_000_000);
    for line in trace::take() {
        println!("trace short: {line}");
    }
    decision
}

/// The review of 749dc9e9..6832b15c, item 1: Exact from three observations right after an opening.
/// The design's Exact span is "every entry from max(F̂ - 1 s of nominal frames, the scope's first
/// frame) to the frontier" (design note b076e section b): the second is clipped at the scope's
/// beginning, so three agreeing observations of a fresh generation place a start Exact. 48 kHz,
/// 5,760-frame callbacks stamped (1120, 0, -120), (1240, 120, 0), (1360, 240, 120) ms: every paired
/// capture time says frame 0 at 1000 ms; the start at 1010 ms is Exact at frame 480.
#[test]
fn three_agreeing_observations_after_an_opening_place_exact() {
    let decision = decide_on(48_000, &[(5_760, 1_120, 0, -120), (5_760, 1_240, 120, 0), (5_760, 1_360, 240, 120)], 1_010);
    assert!(matches!(decision, Decision::Exact { frame: 480, n: 3, .. }), "{decision:?}");
}

/// The review of 749dc9e9..6832b15c, item 5: an outcome the excursion removal changed OUTSIDE the
/// contract rows and the census. 8 kHz, callbacks of 512, 4,096, 512 and 512 frames stamped
/// (1064, 0, -64), (1576, 512, -7), (1640, 576, 512), (1704, 640, 573) ms: capture phases 0, -7, 0
/// and -3 ms against frame 0 at 1000 ms (taken as the truth: blocks 0 and 2 agree on it). The start
/// at 1010 ms (frame 80 on that line) was Unplaced with the excursion judgment and is Estimated
/// without it (traced): the placement's even support is block 0 alone (the window stops the
/// after side), so the start is placed at frame 80, on the truth; the level around block 0 (the even
/// median of all four, -1.5 ms) puts its own block 1.5 ms off (within 3 ms); the sliding medians
/// span exactly 2 ms; Exact is refused for Range (the capture phases span 7 ms).
#[test]
fn the_excursion_removal_row_outside_the_contract_rows_is_estimated() {
    let decision = decide_on(8_000, &[(512, 1_064, 0, -64), (4_096, 1_576, 512, -7), (512, 1_640, 576, 512), (512, 1_704, 640, 573)], 1_010);
    let Decision::Estimated { frame, why, .. } = decision else { panic!("{decision:?}") };
    let error = frame as i64 - 80;
    println!("excursion-removal row: Estimated {frame} ({why:?}), truth 80, error {error} frames ({:.3} ms)", error as f64 / 8.0);
    assert_eq!((frame, why), (80, Short::Range));
}
