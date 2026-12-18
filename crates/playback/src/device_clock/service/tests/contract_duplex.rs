//! Contract rows: late callbacks delivered in a backlog (F5), the literal #587 start, long
//! displacements at tiny periods (B4), the duplex ordinal and a zero start time (F6), a start ahead
//! of the input (#429) and the drain order at the deadline.
use super::contract::{Reason::*, Required, base, exact, ms, refused, row, row_at};
use super::displaced::{Cadence, Case, Kind, MS, OPENED, Shape, Shift};
use super::displaced_stream::{RESOLVE_NS, Run, Stream, record, record_latched};

/// F5's dispatch: block 21's callbacks 200 ms late (1138.67 ms), 22 to 25 at 1139.67 to 1142.67 ms,
/// then on the cadence again; capture stamps truthful.
fn f5_delay(callback: u64) -> i64 {
    if !(21..=25).contains(&callback) {
        return 0;
    }
    let target = 1_138_666_667 + (callback as i64 - 21) * MS;
    let woke = ((callback + 1) * 2_048 * 1_000_000_000 / 48_000) as i64 + super::displaced::WAKE as i64;
    target - woke
}

fn f5(shape: Shape) -> Case {
    let mut case = Case::new(2_048, 48_000, ms(906), &[]);
    case.patterns = vec![(Kind::Dispatch, f5_delay)];
    case.shape = shape;
    case
}

#[test]
fn f5_587_backlog_delivery() {
    let case = f5(Shape::Separate);
    let at = case.stamp(30).0;
    row_at("F5 #587 backlog delivery", &record(&case), Some(43_488), exact(43_488, 1), Some(at));
}

#[test]
fn f5_587_backlog_delivery_duplex() {
    let case = f5(Shape::Eligible);
    let at = case.stamp(30).0;
    row_at("F5 #587 backlog delivery, duplex", &record(&case), Some(43_488), exact(43_488, 1), Some(at));
}

fn f5b(latch: u64) -> Case {
    Case::new(2_048, 48_000, latch, &[Shift::onward(Kind::Dispatch, 200 * MS, 21)])
}

#[test]
fn f5b_never_returning() {
    let case = f5b(ms(906));
    let at = case.stamp(25).0;
    row_at("F5b never returning", &record(&case), Some(43_488), refused(Unstable), Some(at));
}

#[test]
fn f5b_later_latch() {
    row("F5b, later latch", &record(&f5b(ms(1_500))), Some(72_000), refused(Changed));
}

#[test]
fn f5c_host_recovers_backend_does_not() {
    // The backend callback stays 200 ms late from 21 while the host recovers as in F5; the backend
    // frame time moves by the same backend-minus-host displacement, so the paired capture time
    // stays truthful.
    let mut case = f5(Shape::Separate);
    case.patterns.push((Kind::Backend, |k| if k >= 21 { 200 * MS - f5_delay(k) } else { 0 }));
    row("F5c host recovers, backend does not", &record(&case), Some(43_488), refused(Unstable));
}

fn literal_587(shape: Shape, continued: bool) -> Case {
    let mut case = Case::new(2_048, 48_000, ms(906), &[Shift::new(Kind::Common, 200 * MS, 21, if continued { u64::MAX } else { 1 })]);
    if !continued {
        case.callbacks = Some(22);
    }
    case.shape = shape;
    case
}

#[test]
fn literal_587_nothing_after() {
    row("#587 literal, nothing after", &record(&literal_587(Shape::Separate, false)), Some(43_488), refused(Unstable));
}

#[test]
fn literal_587_nothing_after_duplex() {
    let run = record(&literal_587(Shape::Eligible, false));
    row("#587 literal, nothing after, duplex", &run, Some(43_488), Required::Ordinal(run.ordinal.unwrap()));
}

#[test]
fn literal_587_nothing_after_paired_wasapi_shape() {
    row("#587 literal, nothing after, paired-WASAPI shape", &record(&literal_587(Shape::PairedWasapi, false)), Some(43_488), refused(Unstable));
}

#[test]
fn literal_587_continued() {
    row("#587 literal, continued", &record(&literal_587(Shape::Separate, true)), Some(43_488), refused(Unstable));
}

#[test]
fn literal_587_continued_duplex() {
    let run = record(&literal_587(Shape::Eligible, true));
    row("#587 literal, continued, duplex", &run, Some(43_488), Required::Ordinal(run.ordinal.unwrap()));
}

#[test]
fn b4_capacity() {
    let case = Case::new(16, 192_000, ms(175), &[Shift::onward(Kind::Capture, -2_050_000, 144)]);
    row("B4 capacity", &record(&case), Some(33_600), refused(Changed));
}

/// B4's age-out: 32 frames at 192 kHz, capture 20 ms early on 600 to 2199.
fn b4_age_out(cadence: Cadence) -> Case {
    let mut case = Case::new(32, 192_000, ms(200), &[Shift::new(Kind::Capture, -20 * MS, 600, 1_600)]);
    case.cadence = cadence;
    case
}

/// The worker every 5 ms to the latch, then first at `first_service` after it.
fn serviced_first_at(first_service: u64) -> Cadence {
    let mut steps: Vec<u64> = (1..=40).map(|k| OPENED + k * 5_000_000).collect();
    steps.push(first_service);
    Cadence::Steps(steps)
}

#[test]
fn b4_age_out_decided_before_the_return() {
    row("B4 age-out, decided before the return", &record(&b4_age_out(Cadence::EveryCallback)), Some(38_400), refused(Changed));
}

#[test]
fn b4_age_out_return_already_admitted() {
    let case = b4_age_out(serviced_first_at(OPENED + ms(367)));
    let run = record(&case);
    assert_eq!(run.stream.lost.first(), Some(&1_325), "the lane keeps the admission run 600 to 706 and its readmission at 707");
    row("B4 age-out, return already admitted", &run, Some(38_400), refused(Changed));
}

#[test]
fn b4_pinning() {
    let case = b4_age_out(serviced_first_at(OPENED + ms(1_200)));
    let run = record(&case);
    assert_eq!(run.stream.lost.first(), Some(&1_325), "the lane keeps the admission run 600 to 706 and its readmission at 707");
    row("B4 pinning", &run, Some(38_400), refused(Changed));
}

fn four_displaced(shape: Shape) -> Case {
    let mut case = Case::new(4_096, 48_000, ms(250), &[Shift::new(Kind::Capture, -20 * MS, 2, 4)]);
    case.shape = shape;
    case
}

#[test]
fn f6a_paired_wasapi_capture_stall() {
    row("F6a paired WASAPI, capture stall", &record(&four_displaced(Shape::PairedWasapi)), Some(12_000), refused(Unstable));
}

#[test]
fn f6b_eligible_duplex() {
    let run = record(&four_displaced(Shape::Eligible));
    row("F6b eligible duplex", &run, Some(12_000), Required::Ordinal(run.ordinal.unwrap()));
}

/// PRECEDENCE (the maintainer's ruling of 2026-12-16): an observed ESTIMATED placement takes
/// precedence over the duplex ordinal; the ordinal is the fallback where the observed basis fails.
/// Reason: the ordinal gives callback-relative alignment with no physical latency correction, so
/// block-scale error is possible on healthy hardware; a supported observed level is the better
/// estimate. 256 frames at 48 kHz on an eligible duplex device, one block about half a second
/// before the start displaced 2.05 ms in its capture stamp: the start has its observed basis (no
/// comparison records one block) but not Exact's range, so it is Estimated on the level, which is
/// the truth; the latch's ordinal lies elsewhere.
#[test]
fn an_observed_estimate_takes_precedence_over_the_duplex_ordinal() {
    let mut case = Case::new(256, 48_000, 0, &[Shift::new(Kind::Capture, 2_050_000, 100, 1)]);
    case.shape = Shape::Eligible;
    case.latch = case.middle(190);
    let run = record(&case);
    let truth = run.truth.expect("captured");
    let ordinal = run.ordinal.expect("the eligible latch carries an ordinal");
    assert_ne!(ordinal, truth, "the ordinal and the observed level differ, so the precedence shows");
    assert!(
        matches!(run.stream.shadow.decided, Some((crate::record::start::observed::Decision::Estimated { .. }, _))),
        "the observed basis holds: {:?}",
        run.stream.shadow.decided
    );
    row("Precedence: observed Estimated over the duplex ordinal", &run, Some(truth), Required::Estimated { frame: truth, within: 0 });
}

/// PRECEDENCE, the fallback: where the observed basis fails (four blocks 20 ms early around the
/// start), the eligible ordinal places the start, reported as estimated, never exact.
#[test]
fn the_duplex_ordinal_is_the_fallback_where_the_observed_basis_fails() {
    let run = record(&four_displaced(Shape::Eligible));
    assert!(
        matches!(run.stream.shadow.decided, Some((crate::record::start::observed::Decision::Refused(_), _))),
        "the observed basis fails: {:?}",
        run.stream.shadow.decided
    );
    row("Precedence: the duplex ordinal as the fallback", &run, Some(12_000), Required::Ordinal(run.ordinal.unwrap()));
}

/// Latch a zero start time (the output had no map) at `latch_at`, carrying `ordinal`.
fn zero_t(case: &Case, latch_at: u64, ordinal: Option<u64>) -> Run {
    let mut stream = Stream::open(case);
    let mut take = stream.arm();
    stream.run_until(latch_at);
    stream.latch(&mut take, 0, ordinal);
    let (outcome, resolved_at) = stream.resolve(&take, RESOLVE_NS);
    stream.settle_shadow(RESOLVE_NS);
    Run { outcome, resolved_at, truth: case.truth(0), ordinal, latched: None, stream }
}

#[test]
fn f6c_injected_zero_t_without_an_ordinal() {
    let mut case = base(ms(250));
    case.shape = Shape::PairedWasapi;
    row("F6c injected zero T without an ordinal", &zero_t(&case, case.at(), None), None, refused(NoTiming));
}

#[test]
fn f6d_zero_t_eligible() {
    let mut case = base(ms(250));
    case.shape = Shape::Eligible;
    // At 250 ms the input's next frame is block 2's first (8192), delivered at 256.5 ms.
    let run = zero_t(&case, case.at(), Some(8_192));
    row("F6d zero T, eligible", &run, None, Required::Ordinal(8_192));
}

#[test]
fn f6d_zero_t_eligible_never_admitted() {
    let mut case = base(ms(250));
    case.shape = Shape::Eligible;
    case.callbacks = Some(2);
    row("F6d zero T, eligible, never admitted", &zero_t(&case, case.at(), Some(8_192)), None, refused(NoTiming));
}

fn f6f(callbacks: Option<u64>) -> Run {
    let mut case = Case::new(256, 48_000, 0, &[]);
    case.shape = Shape::Eligible;
    case.callbacks = callbacks;
    // Only [0, 256) is admitted when the ordinal 512 arrives (block 0 delivered at 5.83 ms).
    let latch_at = case.stamp(0).0 + 1;
    zero_t(&case, latch_at, Some(512))
}

#[test]
fn f6f_ordinal_beyond_the_admitted_block() {
    row("F6f ordinal beyond the admitted block", &f6f(None), None, Required::Ordinal(512));
}

#[test]
fn f6f_ordinal_beyond_the_admitted_block_never_admitted() {
    row("F6f ordinal beyond the admitted block, never admitted", &f6f(Some(2)), None, refused(NoTiming));
}

/// F6g: the observed decision refuses (capture 20 ms early on 20 to 30 around the start in 25), and
/// the latch's ordinal is the first frame of the block after the newest delivered one.
fn f6g(callbacks: Option<u64>) -> Run {
    let mut case = Case::new(256, 48_000, 0, &[Shift::new(Kind::Capture, -20 * MS, 20, 11)]);
    case.shape = Shape::Eligible;
    case.callbacks = callbacks;
    case.latch = case.middle(25);
    let latch_at = case.stamp(25).0 + 1;
    let run = record_latched(&case, latch_at, case.at());
    assert_eq!(run.ordinal, Some(26 * 256));
    run
}

#[test]
fn f6g_nonzero_t_refused_ordinal_ahead() {
    let run = f6g(None);
    row("F6g nonzero T, refused, ordinal ahead", &run, Some(25 * 256 + 128), Required::Ordinal(26 * 256));
}

#[test]
fn f6g_nonzero_t_refused_ordinal_never_admitted() {
    let run = f6g(Some(26));
    row("F6g nonzero T, refused, ordinal never admitted", &run, Some(25 * 256 + 128), refused(Unstable));
}

#[test]
fn ahead_of_input_429() {
    // T is frame 48 528's capture (1011 ms); the latch is published at 961 ms, when the newest
    // input block is 21.
    let case = Case::new(2_048, 48_000, ms(1_011), &[]);
    row("#429 ahead of input", &record_latched(&case, OPENED + ms(961), case.at()), Some(48_528), exact(48_528, 1));
}

#[test]
fn deadline_edge_completion() {
    let mut case = base(0);
    case.latch = case.middle(10);
    let t = case.at();
    let mut steps: Vec<u64> = (1..=179).map(|k| OPENED + k * 5_000_000).collect();
    steps.push(t + 1);
    steps.push(t + 1 + crate::record::start::mapping::WAIT_NS);
    case.cadence = Cadence::Steps(steps);
    let run = record_latched(&case, t, t);
    row_at("Deadline-edge completion", &run, Some(43_008), exact(43_008, 1), Some(t + 1 + crate::record::start::mapping::WAIT_NS));
}

/// The ordinal ruling's duplex companions: every stamp `Invalid` (a driver that reports no timing),
/// on an eligible duplex device. The ordinal is callback-relative, so timestamp validity is not
/// required: it is admitted on delivered frames in uninterrupted correspondence from its
/// originating block, and placed approximately.
fn all_invalid(shape: Shape) -> Case {
    let mut case = base(ms(250));
    case.invalid = Some(|_| true);
    case.shape = shape;
    case
}

#[test]
fn all_invalid_eligible_duplex() {
    let run = record(&all_invalid(Shape::Eligible));
    assert_eq!(run.ordinal, Some(8_192), "the latch carries block 2's first frame");
    row("All invalid, eligible duplex", &run, Some(12_000), Required::Ordinal(8_192));
}

/// A zero start time at 250 ms whose ordinal leads one block past the latch's next frame: its
/// originating block is 1 ([4096, 8192)) and the ordinal lies in block 3, so block 2 lies between.
fn all_invalid_zero_t_led(case: Case) -> Run {
    let run = zero_t(&case, case.at(), Some(12_288));
    assert_eq!(run.stream.shadow.origin, Some(4_096), "the originating block is the newest delivered");
    run
}

#[test]
fn all_invalid_eligible_duplex_zero_t() {
    let run = all_invalid_zero_t_led(all_invalid(Shape::Eligible));
    row("All invalid, eligible duplex, zero T", &run, None, Required::Ordinal(12_288));
}

#[test]
fn all_invalid_eligible_duplex_zero_t_declared_break_before_the_ordinal() {
    let mut case = all_invalid(Shape::Eligible);
    case.declared = vec![2];
    let run = all_invalid_zero_t_led(case);
    row("All invalid, eligible duplex, zero T, declared break before the ordinal", &run, None, refused(NoTiming));
}

#[test]
fn all_invalid_eligible_duplex_zero_t_hole_before_the_ordinal() {
    let mut case = all_invalid(Shape::Eligible);
    case.dropped = Some(|k| k == 2);
    let run = all_invalid_zero_t_led(case);
    assert_eq!(run.stream.lost, [2]);
    row("All invalid, eligible duplex, zero T, hole before the ordinal", &run, None, refused(NoTiming));
}

#[test]
fn all_invalid_paired_wasapi_zero_t() {
    // Paired WASAPI does not guarantee capture before render: no ordinal is admitted there.
    let case = all_invalid(Shape::PairedWasapi);
    let run = zero_t(&case, case.at(), Some(8_192));
    assert_eq!(run.stream.shadow.ordinal, None);
    row("All invalid, paired WASAPI, zero T", &run, None, refused(NoTiming));
}
