//! THE BACKWARD-TIMESTAMP ROBUSTNESS FIXTURES (the maintainer's ruling of 2026-12-16). They are
//! NOT part of the realistic placement qualification population (the census's widened generator
//! admits only streams the code's own backends can deliver, `Case::stream_valid`); they exist
//! because a driver may REPORT malformed timestamps even though a physical clock cannot run
//! backward. "We do not require
//! reconstruction or accurate placement from malformed timing evidence. We require predictable
//! behavior, honest classification and preservation of captured audio." Each fixture is built
//! directly (no generator) and asserts those three, and nothing about accuracy:
//! (a) PREDICTABLE: the same stream gives the same outcome class at every worker cadence the
//!     cadence matrix uses, and the same outcome again when run twice (pinned per cadence);
//! (b) HONEST CLASSIFICATION: the outcome is never Exact for these three MALFORMED streams, and
//!     the take's log line states its class and basis. (A small backward step within the
//!     admission tolerance, `MAX_ESTIMATE_BACKSTEP_NS`, is not malformed: it is ordinary evidence
//!     and may be Exact, as `a_backend_backstep_within_the_tolerance_may_place_exact` pins.)
//! (c) PRESERVATION: every captured frame of the take is in a kept file: from the placed start
//!     (Estimated) or every frame captured after arm (Unplaced), asserted on the frames.
//! The product has no check, threshold or recovery path for these streams.
//!
//! The fixtures are the census's 20 ms witnesses of b076g (+20.1 ms from block 0, then truthful,
//! nothing declared), which the generator made before its correction: Host (the host stamp steps
//! backward), Common (the backend's capture times step backward) and Capture (blocks ending after
//! the callback that delivered them). The smallest one's decision trace (b076h) stays below.
use super::displaced::{Blocks, Cadence, Case, Kind, Shift};
use super::displaced_stream::{Outcome, RESOLVE_NS, Stream, record};
use super::displaced_widened::{Family, widened};
use crate::device_clock::Observation;
use crate::record::start::observed::{Class, Decision, History, Short, trace};
use std::cell::RefCell;

/// 256 frames at 48 kHz, Eighths blocks, a worker every third callback; `kind` stamps of blocks 0
/// to 2 are 20.1 ms late, then truthful; the start in the middle of block 4 (23.667 ms after the
/// open).
fn three_blocks_late(kind: Kind) -> Case {
    let mut case = Case::new(256, 48_000, 0, &[Shift::new(kind, 20_100_000, 0, 3)]);
    case.blocks = Blocks::Eighths;
    case.cadence = Cadence::EveryThird;
    case.latch = case.middle(4);
    case
}

/// THE SMALLEST HOST CASE: block 3's host stamp (21.833 ms) is earlier than block 2's (36.600 ms).
fn host_backstep() -> Case {
    let case = three_blocks_late(Kind::Host);
    assert!(case.stamp(3).1.host_callback_ns < case.stamp(2).1.host_callback_ns, "the host stamp steps backward");
    case
}

/// THE COMMON CASE: every stamp of blocks 0 to 2 late; the backend's capture time steps backward at
/// block 3 (and the host and backend callback stamps with it).
fn common_backstep() -> Case {
    let case = three_blocks_late(Kind::Common);
    assert!(case.stamp(3).1.backend_frame_ns < case.stamp(2).1.backend_frame_ns, "the backend capture time steps backward");
    case
}

/// THE CAPTURE CASE: 1,024 frames at 48 kHz, fixed blocks, a worker every 5 ms; the capture stamps
/// of blocks 0 to 15 are 20.1 ms late, so each of those blocks ends 19.6 ms after the callback that
/// delivered it; the start in the middle of block 8 (181.333 ms).
fn capture_after_callback() -> Case {
    let mut case = Case::new(1_024, 48_000, 0, &[Shift::new(Kind::Capture, 20_100_000, 0, 16)]);
    case.latch = case.middle(8);
    let (_, s) = case.stamp(0);
    assert!(s.backend_frame_ns + 21_333_333 > s.backend_callback_ns, "block 0 ends after its callback");
    case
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

thread_local! {
    /// The placement's log lines said on this thread (the clock worker's step runs on the test's).
    static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Keeps the record start's log lines per thread.
struct Capture;

impl log::Log for Capture {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.target().starts_with("transit_playback::record::start")
    }
    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            LOG.with(|log| log.borrow_mut().push(record.args().to_string()));
        }
    }
    fn flush(&self) {}
}

/// This thread's record start log lines from now on.
fn capture_log() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        log::set_logger(&Capture).expect("the only logger of the playback tests");
        log::set_max_level(log::LevelFilter::Info);
    });
    LOG.with(|log| log.borrow_mut().clear());
}

/// One recording of `case` at `cadence`: the outcome, the take's record start log lines, and what
/// the take writer kept of the audio captured from the open (every block delivered; armed at the
/// open), with the captured frames.
struct Kept {
    outcome: Outcome,
    log: Vec<String>,
    captured: Vec<f32>,
    kept: crate::record::KeptForTest,
}

/// Mono frames whose value is their stream frame, scaled into range.
fn frames(range: std::ops::Range<u64>) -> Vec<f32> {
    range.map(|f| f as f32 / 1e6).collect()
}

fn recorded(name: &str, case: &Case, cadence: &Cadence) -> Kept {
    let mut case = case.clone();
    case.cadence = cadence.clone();
    capture_log();
    let t = case.at();
    let mut stream = Stream::open(&case);
    let mut take = stream.arm();
    stream.run_until(t);
    let ordinal = stream.ordinal();
    stream.latch(&mut take, t, ordinal);
    let (outcome, _) = stream.resolve(&take, RESOLVE_NS);
    assert_ne!(outcome, Outcome::Pending, "{name} {cadence:?}: the start decides");
    let log = LOG.with(|log| log.take());
    let blocks: Vec<Vec<f32>> = (0..stream.delivered).map(|k| frames(case.first_frame(k)..case.first_frame(k) + case.frames(k))).collect();
    let captured = blocks.concat();
    let file = format!("backward-{name}-{cadence:?}").replace([' ', '(', ')', '[', ']', ','], "-");
    let kept = crate::record::keep_for_test(&file, take.start.clone(), take.reader.watch(), case.rate as u32, &blocks);
    Kept { outcome, log, captured, kept }
}

/// The cadences of the cadence matrix (contract.rs `cadence_matrix`).
fn cadences() -> [Cadence; 4] {
    [Cadence::EveryCallback, Cadence::Every5Ms, Cadence::EveryThird, Cadence::Every50MsOverflow]
}

/// The log line that states an Estimated start's class and basis (the input's own timing; these
/// separate inputs carry no ordinal).
const ESTIMATED_LINE: &str = "recording start Estimated from the audio input's own timing (steady, but not within 2 ms for Exact)";

/// THE THREE REQUIREMENTS for one fixture; `pinned` is its outcome class per cadence of
/// [`cadences`]: "Estimated", or "Unplaced: <the reader's reason>".
fn robust(name: &str, case: &Case, pinned: [&str; 4]) {
    write_out(name, case, 18);
    assert!(!case.stream_valid(18), "{name}: outside the realistic placement qualification population");
    let mut classes = Vec::new();
    for cadence in cadences() {
        let run = recorded(name, case, &cadence);
        // (a) PREDICTABLE: the same stream at the same cadence gives the same outcome again.
        let again = recorded(name, case, &cadence);
        assert_eq!((again.outcome, &again.log), (run.outcome, &run.log), "{name} {cadence:?}: the same outcome when run again");
        let (placed, unplaced, error) = &run.kept;
        println!(
            "robustness {name} {cadence:?}: {:?}; log {:?}; kept {:?} placed, {:?} unplaced",
            run.outcome,
            run.log,
            placed.as_ref().map(Vec::len),
            unplaced.as_ref().map(Vec::len)
        );
        assert_eq!(*error, None, "{name} {cadence:?}: never a failed take");
        let class = match run.outcome {
            // (b) HONEST: never Exact.
            Outcome::Exact(frame) => panic!("{name} {cadence:?}: a backward-timestamp stream reached Exact at {frame}: new evidence, report it"),
            Outcome::Approximate(frame) => {
                assert_eq!(run.log, [ESTIMATED_LINE], "{name} {cadence:?}: the log states the class and basis");
                // (c) PRESERVED: the take file holds every captured frame from its placed start on.
                assert_eq!(placed.as_deref(), Some(&run.captured[frame as usize..]), "{name} {cadence:?}: every frame from the placed start is kept");
                assert_eq!(*unplaced, None, "{name} {cadence:?}");
                "Estimated".to_string()
            }
            Outcome::Refused(reason) => {
                assert!(
                    run.log.len() == 1 && run.log[0].starts_with("recording start refused: "),
                    "{name} {cadence:?}: the log states the class and its reason: {:?}",
                    run.log
                );
                // (c) PRESERVED: the kept file holds every frame captured after arm.
                assert_eq!(unplaced.as_deref(), Some(&run.captured[..]), "{name} {cadence:?}: every captured frame is kept unplaced");
                assert_eq!(*placed, None, "{name} {cadence:?}");
                format!("Unplaced: {reason}")
            }
            Outcome::Pending => panic!("{name} {cadence:?}: the start decides"),
        };
        classes.push(class);
    }
    assert_eq!(classes, pinned, "{name}: the outcome class at every callback, 5 ms, every third and 50 ms with overflow");
}

#[test]
fn a_host_stamp_stepping_backward_is_never_exact_and_keeps_its_audio() {
    robust("host backstep", &host_backstep(), ["Estimated", "Estimated", "Estimated", "Estimated"]);
}

#[test]
fn backend_capture_times_stepping_backward_are_never_exact_and_keep_their_audio() {
    robust("common backstep", &common_backstep(), ["Estimated", "Estimated", "Estimated", "Estimated"]);
}

/// The outcome differs by cadence, pinned: Estimated with a worker at every callback or every 5 ms;
/// Unplaced (Unstable, logged `Unstable(Touching)`: a recorded change touches the start's region)
/// with a worker every third callback or every 50 ms with overflow.
#[test]
fn blocks_ending_after_their_callback_are_never_exact_and_keep_their_audio() {
    let unstable = "Unplaced: the audio input's timing was unstable at the start";
    robust("capture after callback", &capture_after_callback(), ["Estimated", "Estimated", unstable, unstable]);
}

/// THE DECISION TRACE of a witness (b076h; test-only, no rule): every event of the stream in order
/// (deliveries and worker steps, with what the observed decision returned at each step since the
/// latch), then the admission of every observation with its reason, then the committing decision's
/// internal values, recomputed from the shadow history exactly as it stood when the decision
/// committed (`decide` is pure; the recomputation is asserted equal to the committed decision).
fn traced(name: &str, case: &Case) -> (Decision, Vec<Class>) {
    let t = case.at();
    let ms = |ns: u64| (ns as f64 - case.opened as f64) / 1e6;
    let mut stream = Stream::open(case);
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

/// The smallest host case's decision, traced (b076h item 1): blocks 3 to 5 fail admission (their
/// host stamps are not after block 2's), so the basis span is cut at block 2 and the start is
/// Estimated for Span on blocks 0 to 2 alone.
#[test]
fn the_smallest_20_ms_witness_decision_traced() {
    let (decision, classes) = traced("host x3", &host_backstep());
    assert!(matches!(decision, Decision::Estimated { why: Short::Span, .. }), "{decision:?}");
    assert_eq!(&classes[..3], &[Class::Evidence; 3]);
    assert!(classes[3..].iter().all(|&c| c == Class::Failed), "{classes:?}");
}

/// b076h item 1, the POSSIBLE variant: every 20.1 ms generation-start case of the widened generator
/// that is a stream the code's backends can deliver through the start's decision and the stamps'
/// return ([`Case::stream_valid`]), recorded, with its outcome and error printed. Measures; asserts only
/// that the subset is not empty.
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
            if !w.case.stream_valid(run.stream.delivered.max(returned + 1)) {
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

/// The review of 6832b15c..856eaf16, item 4: the three observations above with BOTH backend stamps
/// of block two stepping back 1 ms, within the admission tolerance for backend estimates
/// (`MAX_ESTIMATE_BACKSTEP_NS`, 2 ms): (1120, 0, -120), (1240, -1, -121), (1360, 240, 120) ms.
/// This is the design working as stated: the paired capture phases still agree; Exact is relative
/// to the device's timing evidence. The start at 1010 ms is Exact at frame 480.
#[test]
fn a_backend_backstep_within_the_tolerance_may_place_exact() {
    let decision = decide_on(48_000, &[(5_760, 1_120, 0, -120), (5_760, 1_240, -1, -121), (5_760, 1_360, 240, 120)], 1_010);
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
