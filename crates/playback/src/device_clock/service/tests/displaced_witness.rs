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
use super::displaced_stream::{Outcome, record};
use super::displaced_widened::{Family, widened};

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
