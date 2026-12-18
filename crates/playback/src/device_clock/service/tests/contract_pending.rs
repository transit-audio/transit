//! Contract rows the switch made expressible (design section h; section e, line 4): a store forced
//! full, a paired-WASAPI start that waits for its output clock, a Stop and a teardown while the
//! placement is pending, and several armed tracks on two inputs. Each runs the worker's own
//! `Pump::step` and the production mapping on the stepped rig.
use super::contract::{Reason::*, base, exact, ms, refused, row};
use super::displaced::{Case, Kind, MS, OPENED, Shape, Shift};
use super::displaced_stream::{Outcome, RESOLVE_NS, Run, Stream, Take};
use crate::record::start::Status;
use crate::record::start::mapping::{REFUSED, refusal_text};
use crate::record::start::observed::RECORDS;

/// Resolve `take`, latched at `t` with the stream's ordinal, and settle the shadow.
fn latched(mut stream: Stream, mut take: Take, case: &Case, t: u64) -> Run {
    let ordinal = stream.ordinal();
    stream.latch(&mut take, t, ordinal);
    finish(stream, &take, case, t, ordinal)
}

fn finish(mut stream: Stream, take: &Take, case: &Case, t: u64, ordinal: Option<u64>) -> Run {
    let (outcome, resolved_at) = stream.resolve(take, RESOLVE_NS);
    stream.settle_shadow(RESOLVE_NS);
    Run { outcome, resolved_at, truth: case.truth(t), ordinal, latched: None, stream }
}

/// "Store overflow": 65 unsettled intervals forced into the generation (a test build); the store is
/// full with nothing prunable, so every later decision in the generation is refused.
#[test]
fn store_overflow() {
    let case = base(ms(250));
    let mut stream = Stream::open(&case);
    let take = stream.arm();
    stream.run_until(OPENED + ms(100));
    stream.force_unsettled(RECORDS + 1);
    stream.run_until(case.at());
    let run = latched(stream, take, &case, case.at());
    row("Store overflow", &run, Some(12_000), refused(CapacityStore));
}

/// "F6e paired-WASAPI startup": Record 20 ms after the output opens; the transport waits for the
/// output clock (the start Waiting: nothing is decided, no deadline runs), then latches with its T.
/// A paired input publishes no ordinal, so the start is placed from observed timing alone.
#[test]
fn f6e_paired_wasapi_startup() {
    let mut case = Case::new(480, 48_000, ms(300), &[]);
    case.shape = Shape::PairedWasapi;
    let t = case.at();
    let mut stream = Stream::open(&case);
    let mut take = stream.arm();
    stream.run_until(OPENED + ms(20));
    take.wait_for_clock();
    stream.run_until(t);
    assert_eq!(take.start.status(), Status::Waiting);
    assert_eq!(take.outcome(), Outcome::Pending, "while the transport waits nothing is decided");
    assert_eq!(stream.shadow.deadline, None, "and no deadline runs");
    assert_eq!(stream.ordinal(), None, "a paired input publishes no ordinal");
    let truth = case.truth(t).unwrap();
    row("F6e paired-WASAPI startup", &latched(stream, take, &case, t), Some(truth), exact(truth, 1));
}

/// "Stop while pending": Stop 50 ms after the latch. Stop cancels only a start that has not been
/// applied (`Control::cancel`), so the applied start stays Started and its placement is decided
/// during finalization with the evidence then admitted.
#[test]
fn stop_while_pending() {
    let case = base(ms(250));
    let t = case.at();
    let mut stream = Stream::open(&case);
    let mut take = stream.arm();
    stream.run_until(t);
    let ordinal = stream.ordinal();
    stream.latch(&mut take, t, ordinal);
    stream.run_until(t + ms(50));
    assert_eq!(take.outcome(), Outcome::Pending);
    take.stop();
    assert!(matches!(take.start.status(), Status::Started(_)), "Stop leaves an applied start in place");
    let run = finish(stream, &take, &case, t, ordinal);
    assert!(run.resolved_at.is_some_and(|at| at > t + ms(50)), "decided after the Stop: {:?}", run.resolved_at);
    row("Stop while pending", &run, Some(12_000), exact(12_000, 1));
}

/// "Teardown while pending": the device closes 50 ms after the latch (the clock service stops and
/// its worker ends): the placement is cancelled with main's FAILED and no placement message (no
/// refusal reason's text).
#[test]
fn teardown_while_pending() {
    let case = base(ms(250));
    let t = case.at();
    let mut stream = Stream::open(&case);
    let mut take = stream.arm();
    stream.run_until(t);
    let ordinal = stream.ordinal();
    stream.latch(&mut take, t, ordinal);
    stream.run_until(t + ms(50));
    assert_eq!(take.outcome(), Outcome::Pending);
    stream.tear_down();
    let Outcome::Refused(text) = take.outcome() else { panic!("a torn-down placement fails: {:?}", take.outcome()) };
    assert_eq!(text, "recording start could not be mapped by the input clock worker");
    assert!((0..8).all(|i| refusal_text(REFUSED + i) != Some(text)), "no refusal reason, no placement message");
}

/// "Multiple armed tracks": two tracks on one input, one on another; capture 20 ms early on 2 to 5
/// on the first. One placement per input pass (the recorder prepares one input start per pass and
/// its writer fails or places every take of the pass with it; each refused take is named: the
/// writer test `a_start_refused_while_recording_keeps_its_captured_audio_as_an_unplaced_file`);
/// the other input is decided separately at the same T.
#[test]
fn multiple_armed_tracks() {
    let displaced = Case::new(4_096, 48_000, ms(250), &[Shift::new(Kind::Capture, -20 * MS, 2, 4)]);
    let clean = base(ms(250));
    let t = clean.at();
    assert_eq!(displaced.at(), t);
    let mut first = Stream::open_generation(&displaced, 834);
    let mut other = Stream::open_generation(&clean, 835);
    let first_take = first.arm();
    let other_take = other.arm();
    first.run_until(t);
    other.run_until(t);
    let first_run = latched(first, first_take, &displaced, t);
    let other_run = latched(other, other_take, &clean, t);
    row("Multiple armed tracks, the displaced input", &first_run, Some(12_000), refused(Unstable));
    row("Multiple armed tracks, the other input", &other_run, Some(12_000), exact(12_000, 1));
}
