//! Self-tests of the stepped stream rig and its frame-truth oracle: the oracle reads the true line
//! (and nothing else), displaced stamps never move the truth, and the rig drives the worker's own
//! step on the cadence it names.
use super::displaced::{Blocks, Cadence, Case, Kind, MS, OPENED, Shape, Shift, bursty};
use super::displaced_stream::{Outcome, Stream, record};

#[test]
fn the_oracle_reads_the_true_line_at_every_block_shape() {
    for blocks in [Blocks::Fixed, Blocks::Eighths, Blocks::Alternate(384, 640)] {
        for (period, rate) in [(256, 44_100), (1_024, 48_000), (4_096, 96_000)] {
            let mut case = Case::new(period, rate, 0, &[]);
            case.blocks = blocks;
            for callback in 0..40 {
                let first = case.first_frame(callback);
                assert_eq!(case.first_frame(callback + 1), first + case.frames(callback), "{blocks:?} blocks are contiguous");
                // A frame's own capture instant reads back as that frame.
                assert_eq!(case.truth(case.true_ns(first)), Some(first), "{blocks:?} {period} {rate} callback {callback}");
                let middle = first + case.frames(callback) / 2;
                assert_eq!(case.truth(OPENED + case.middle(callback)), Some(middle));
            }
        }
    }
    // Rounding to the nearest frame: 48 kHz frames are 20 833.3 ns apart.
    let case = Case::new(4_096, 48_000, 0, &[]);
    assert_eq!(case.truth(OPENED + 10_416), Some(0));
    assert_eq!(case.truth(OPENED + 10_417), Some(1));
    assert_eq!(case.truth(OPENED + 250_000_000), Some(12_000));
}

#[test]
fn the_oracle_has_no_frame_inside_a_dropout_or_before_the_stream() {
    // 20 ms lost before block 8 (frame 32 768, nominally captured at 682.67 ms).
    let case = Case::new(4_096, 48_000, 0, &[Shift::gap(20 * MS, 8)]);
    assert_eq!(case.truth(OPENED - 1), None, "before the stream began");
    assert_eq!(case.truth(OPENED + 682_000_000), Some(32_736));
    assert_eq!(case.truth(OPENED + 690_000_000), None, "inside the dropout");
    assert_eq!(case.truth(OPENED + 702_666_667), Some(32_768), "the resumption: block 8's first frame");
    assert_eq!(case.truth(OPENED + 1_000_000_000), Some(47_040), "after it: 20 ms of frames were never captured");
    // Two dropouts: the second's edge is on the line already moved by the first.
    let case = Case::new(1_024, 48_000, 0, &[Shift::gap(8 * MS, 100), Shift::gap(20 * MS, 102)]);
    assert_eq!(case.truth(OPENED + 2_142_000_000), Some(102_432));
    let edge = case.true_ns(case.first_frame(102)) - 20_000_000;
    assert_eq!(case.truth(edge + 1), None);
    assert_eq!(case.truth(edge - 1), Some(case.first_frame(102)));
}

#[test]
fn the_oracle_follows_a_scaled_line_and_a_base_ordinal() {
    // Each frame takes 1.0045 of its nominal duration: frame 79 642 is captured 5 s after the open.
    let mut case = Case::new(4_096, 16_000, 0, &[]);
    case.line_scale = Some((10_045, 10_000));
    assert_eq!(case.truth(OPENED + 5_000_000_000), Some(79_642));
    // A stream whose first device frame is not zero reports device ordinals.
    let mut case = Case::new(1_024, 8_000, 0, &[]);
    case.base_frame = u64::MAX - (1 << 20);
    case.opened = (1 << 63) - 10_000_000_000;
    assert_eq!(case.truth(case.opened + 1_000_000_000), Some(case.base_frame + 8_000));
}

#[test]
fn displaced_stamps_never_move_the_truth_and_backend_moves_keep_the_paired_time() {
    let clean = Case::new(4_096, 48_000, 0, &[]);
    let paired = |stamp: crate::device_clock::Stamp| {
        i128::from(stamp.host_callback_ns) + i128::from(stamp.backend_frame_ns) - i128::from(stamp.backend_callback_ns)
    };
    for (kind, capture, host, backend, delivery) in
        [(Kind::Capture, 1, 0, 0, 0), (Kind::Host, 0, 1, 0, 0), (Kind::Common, 1, 1, 1, 0), (Kind::Backend, 1, 0, 1, 0), (Kind::Dispatch, 0, 1, 1, 1)]
    {
        let case = Case::new(4_096, 48_000, 0, &[Shift::new(kind, 3 * MS, 5, 1)]);
        for callback in 0..10 {
            assert_eq!(case.truth(OPENED + case.middle(callback)), clean.truth(OPENED + clean.middle(callback)), "{kind:?}");
            let ((due, moved), (due0, stamp)) = (case.stamp(callback), clean.stamp(callback));
            let by = if callback == 5 { 3 * MS } else { 0 };
            assert_eq!(i128::from(moved.backend_frame_ns) - i128::from(stamp.backend_frame_ns), i128::from(by * capture), "{kind:?}");
            assert_eq!(i128::from(moved.host_callback_ns) - i128::from(stamp.host_callback_ns), i128::from(by * host), "{kind:?}");
            assert_eq!(i128::from(moved.backend_callback_ns) - i128::from(stamp.backend_callback_ns), i128::from(by * backend), "{kind:?}");
            assert_eq!(i128::from(due) - i128::from(due0), i128::from(by * delivery), "{kind:?}");
            if matches!(kind, Kind::Backend | Kind::Dispatch) {
                assert_eq!(paired(moved), paired(stamp), "{kind:?} keeps the paired capture time truthful");
            }
        }
    }
    // A backend clock 0.9995 of host: both backend stamps read on it; the paired time moves only by
    // 0.05 percent of the 86 ms capture-to-callback interval.
    let mut skewed = Case::new(4_096, 48_000, 0, &[]);
    skewed.backend_scale = Some((9_995, 10_000));
    for callback in [50, 500] {
        let truthful = paired(clean.stamp(callback).1);
        assert!((paired(skewed.stamp(callback).1) - truthful).abs() <= 50_000, "the paired time absorbs the skew");
        assert_ne!(skewed.stamp(callback).1.backend_frame_ns, clean.stamp(callback).1.backend_frame_ns);
    }
}

#[test]
fn invalid_declared_and_patterned_callbacks_carry_their_stamps() {
    let mut case = Case::new(256, 48_000, 0, &[]);
    case.invalid = Some(|callback| callback == 3);
    case.declared = vec![5];
    case.patterns = vec![(Kind::Capture, bursty)];
    let quality = |k| case.stamp(k).1.quality;
    assert_eq!(quality(3), crate::device_clock::Quality::Invalid);
    assert_eq!(quality(5), crate::device_clock::Quality::Invalid);
    assert_eq!(quality(4), crate::device_clock::Quality::BackendEstimate);
    // Only the declaring callback carries the declaration.
    assert!(case.stamp(5).1.discontinuity && !case.stamp(3).1.discontinuity && !case.stamp(4).1.discontinuity);
    let clean = Case::new(256, 48_000, 0, &[]);
    assert_eq!(case.stamp(2).1.backend_frame_ns - clean.stamp(2).1.backend_frame_ns, -2_500_000);
    assert_eq!(case.stamp(7).1.backend_frame_ns - clean.stamp(7).1.backend_frame_ns, 2_500_000);
}

#[test]
fn the_rig_drives_the_workers_own_step_and_a_clean_start_places_exactly() {
    let case = Case::new(4_096, 48_000, 250_000_000, &[]);
    let run = record(&case);
    assert_eq!(run.truth, Some(12_000));
    assert!(run.stream.steps > 50, "the worker stepped through its own pump: {}", run.stream.steps);
    assert!(run.stream.fitter().map().is_some(), "the worker's fitter saw the stream");
    match run.outcome {
        Outcome::Exact(frame) => assert!(frame.abs_diff(12_000) <= 1, "placed at {frame}"),
        other => panic!("a clean start must place exactly, got {other:?}"),
    }
    assert!(run.resolved_at.is_some());
}

#[test]
fn cadences_step_the_worker_as_named() {
    let run_to = |cadence: Cadence| {
        let mut case = Case::new(4_096, 48_000, 0, &[]);
        case.cadence = cadence;
        let mut stream = Stream::open(&case);
        stream.run_until(OPENED + 1_000_000_000);
        stream
    };
    // Callbacks are delivered at (k + 1) * 85.333 ms + 0.5 ms: eleven by 1 s.
    let every = run_to(Cadence::EveryCallback);
    assert_eq!((every.delivered, every.steps), (11, 11));
    let third = run_to(Cadence::EveryThird);
    assert_eq!((third.delivered, third.steps), (11, 3));
    let five = run_to(Cadence::Every5Ms);
    assert_eq!((five.delivered, five.steps), (11, 200));
    let listed = run_to(Cadence::Steps(vec![OPENED + 100_000_000, OPENED + 900_000_000]));
    // The two listed steps, then every 5 ms after the last: 905, 910, ..., 1000 ms.
    assert_eq!((listed.delivered, listed.steps), (11, 2 + 20));
}

#[test]
fn lost_publications_advance_the_ordinal_and_are_reported() {
    let mut case = Case::new(4_096, 48_000, 0, &[]);
    case.dropped = Some(|callback| callback == 3);
    let mut stream = Stream::open(&case);
    stream.run_until(OPENED + 1_000_000_000);
    assert_eq!(stream.lost, vec![3]);
    assert_eq!(stream.next_frame(), 11 * 4_096, "the ordinal counts the lost block's frames");
    assert_eq!(stream.pump.reader.inner.observations.counts().dropped, 1);
    // A four-observation lane serviced every 50 ms overflows at 256-frame blocks (5.3 ms).
    let mut case = Case::new(256, 48_000, 0, &[]);
    case.cadence = Cadence::Every50MsOverflow;
    let mut stream = Stream::open(&case);
    stream.run_until(OPENED + 1_000_000_000);
    assert!(stream.lost.len() > 80, "lane overflow loses publications: {}", stream.lost.len());
    assert_eq!(stream.pump.reader.inner.observations.counts().dropped, stream.lost.len() as u64);
}

#[test]
fn shapes_carry_the_duplex_ordinal_and_the_helpers_read_the_nominal_line() {
    assert!(Shape::Eligible.capture_precedes_render());
    assert!(!Shape::PairedWasapi.capture_precedes_render() && !Shape::Separate.capture_precedes_render());
    for shape in [Shape::Separate, Shape::PairedWasapi, Shape::Eligible] {
        let mut case = Case::new(4_096, 48_000, 250_000_000, &[]);
        case.shape = shape;
        let run = record(&case);
        // A latch at 250 ms follows block 1's delivery (171.17 ms): the input's next frame is 8192.
        // Only an input whose capture precedes its render publishes it (`Recorder::build`).
        assert_eq!(run.ordinal, shape.capture_precedes_render().then_some(8_192), "{shape:?}");
        assert!(run.outcome.frame().is_some(), "{shape:?}: a clean start is placed");
    }
    let case = Case::new(4_096, 48_000, 0, &[]);
    assert_eq!(case.limit(), 97);
    assert_eq!(Case::new(256, 96_000, 0, &[]).limit(), 193);
    assert_eq!(Case::new(256, 44_100, 0, &[]).limit(), 90);
    assert_eq!(case.callback_at(250_000_000), 2);
    assert!(case.direction_valid(20));
    // A capture stamp later than its own callback is not an input a backend reports.
    let late = Case::new(4_096, 48_000, 0, &[Shift::onward(Kind::Capture, 200 * MS, 3)]);
    assert!(late.direction_valid(3) && !late.direction_valid(4));
}

/// Store pressure reaches the pump's own history and the shadow's alike: the design's 64 records,
/// fill the store; 65 overflow both (one call per stream: a second call's records would union with
/// the first's, which share their frames).
#[test]
fn forced_unsettled_records_reach_the_pump_and_the_shadow_alike() {
    use crate::record::start::observed::RECORDS;
    let both = |stream: &Stream| {
        let shadow = &stream.shadow.history;
        let pump = stream.pump.history.as_deref().map(|h| (h.store().records().len(), h.overflowed()));
        assert_eq!(pump, Some((shadow.store().records().len(), shadow.overflowed())), "the pump's history and the shadow's alike");
        (shadow.store().records().len(), shadow.overflowed())
    };
    for (n, expected) in [(RECORDS, (RECORDS, false)), (RECORDS + 1, (RECORDS, true))] {
        let mut stream = Stream::open(&Case::new(4_096, 48_000, 0, &[]));
        stream.force_unsettled(n);
        assert_eq!(both(&stream), expected, "{n} unsettled records");
    }
}

/// The rig's transport and lifecycle hooks: a clock wait is the start's Waiting stage, Stop cancels
/// a start that was not applied, and a teardown ends the worker and marks it finished.
#[test]
fn the_rig_waits_for_a_clock_stops_and_tears_down() {
    use crate::record::start::Status;
    let mut stream = Stream::open(&Case::new(4_096, 48_000, 250_000_000, &[]));
    let mut take = stream.arm();
    take.wait_for_clock();
    assert_eq!(take.start.status(), Status::Waiting);
    take.stop();
    assert_eq!(take.start.status(), Status::Cancelled, "Stop cancels a start that was not applied");
    let finished = std::sync::Arc::clone(&stream.pump.state.finished);
    stream.tear_down();
    assert!(finished.load(std::sync::atomic::Ordering::Acquire), "the worker is finished");
}
