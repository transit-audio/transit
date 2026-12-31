//! The pump's pin of a pending start under ACTIVE PRUNING (design section f: pins before pruning,
//! including the first drain after the start is seen Started). `History::push` prunes on every
//! admission whatever records are settled for every later start and unpinned, so a start whose
//! decision is still pending when such a record becomes prunable keeps it only through the pin.
//!
//! The stream is R3's (4096 frames at 48 kHz, capture 20 ms early from block 8: one record
//! `[7·4096, 9·4096)`, final), latched in the middle of block 19 (truth 79872). Its provisional
//! estimate on the stamps is F̂ = 80832, so its settling second `[F̂ - R, F̂)` begins at 32832,
//! before the record's end 36864: Refused Changed (latched at 20, the second is met: E5). The
//! worker stalls from the latch until block 28 is delivered (no publication lost: the lane holds
//! 128), and in that one drain the record becomes settled for every later start (a supported second
//! after its end by block 20, and beyond the dense reach by block 27) and is pruned unless pinned:
//! the decision then reads a history without it and places by the stamps (never right here).
use super::contract::{Reason::*, refused, row};
use super::displaced::{Cadence, Case, Kind, MS, OPENED, Shift};
use super::displaced_stream::{RESOLVE_NS, Run, Stream};
use super::edges;
use super::observed_feed::fed;

/// The latch: the middle of block 19.
const LATCH_BLOCK: u64 = 19;
/// The last block the stalled worker's first drain holds.
const STALL_THROUGH: u64 = 28;
/// The record R3's step leaves: `[7·4096, 9·4096)`.
const RECORD: (u64, u64) = (7 * 4_096, 9 * 4_096);

fn r3_case() -> Case {
    let mut case = Case::new(4_096, 48_000, 0, &[Shift::onward(Kind::Capture, -20 * MS, 8)]);
    case.latch = case.middle(LATCH_BLOCK);
    case
}

/// The worker every 5 ms up to the latch, once just after it when `step_after_latch`, then not
/// again until block [`STALL_THROUGH`] has been delivered.
fn stalled(case: &Case, step_after_latch: bool) -> (Cadence, u64) {
    let t = case.at();
    let mut steps: Vec<u64> = (1..).map(|k| OPENED + k * 5_000_000).take_while(|&s| s < t).collect();
    if step_after_latch {
        steps.push(t + 1);
    }
    let stall_end = case.stamp(STALL_THROUGH).0 + 1;
    steps.push(stall_end);
    (Cadence::Steps(steps), stall_end)
}

/// Run the stalled stream; the take is armed at the open, or at the latch itself
/// (`arm_at_latch`: the placement is still queued when the first step after the latch runs).
fn run(step_after_latch: bool, arm_at_latch: bool) -> (Run, u64) {
    let mut case = r3_case();
    let (cadence, stall_end) = stalled(&case, step_after_latch);
    case.cadence = cadence;
    let t = case.at();
    let mut stream = Stream::open(&case);
    let early = (!arm_at_latch).then(|| stream.arm());
    stream.run_until(t);
    let mut take = early.unwrap_or_else(|| stream.arm());
    let ordinal = stream.ordinal();
    stream.latch(&mut take, t, ordinal);
    let (outcome, resolved_at) = stream.resolve(&take, RESOLVE_NS);
    stream.settle_shadow(RESOLVE_NS);
    (Run { outcome, resolved_at, truth: case.truth(t), ordinal, latched: None, stream }, stall_end)
}

/// The precondition that makes the pin matter: fed the same observations without a pin, the
/// history prunes the record by block [`STALL_THROUGH`] (it holds it at the latch's block).
fn active_pruning_removes_the_record_unpinned() {
    let case = r3_case();
    let records = |n| fed(&case, n).store().records().iter().map(|r| (r.start_frame, r.end_frame)).collect::<Vec<_>>();
    assert_eq!(records(LATCH_BLOCK + 1), [RECORD], "the latch's block: the record is there");
    assert_eq!(records(STALL_THROUGH + 1), [], "settled for every later start and unpinned: pruned");
}

fn check(name: &'static str, run: &Run, stall_end: u64) {
    active_pruning_removes_the_record_unpinned();
    assert!(run.stream.lost.is_empty(), "{name}: no publication lost (a hole would move the supported span)");
    assert_eq!(run.resolved_at, Some(stall_end), "{name}: decided in the stalled worker's first drain");
    row(name, run, Some(79_872), refused(Changed));
}

/// The pump pins its pending start before a drain in which the record it needs becomes prunable.
#[test]
fn a_pending_start_pins_a_record_pruned_in_a_stalled_drain() {
    let (run, stall_end) = run(true, false);
    check("Pin under active pruning, stalled worker", &run, stall_end);
}

/// The first step that sees the start Started (its placement popped in that very step) pins before
/// its drain: nothing ran between the latch and the stalled drain.
#[test]
fn the_first_step_after_the_latch_pins_before_its_drain() {
    let (run, stall_end) = run(false, true);
    check("Pin before the first drain", &run, stall_end);
}

/// A boundary of a recording is asked for where the start of the other tests latches: the record it needs is pinned
/// in the same stalled drain, or it would be placed by stamps that are off.
#[test]
fn a_pending_boundary_pins_a_record_pruned_in_a_stalled_drain() {
    active_pruning_removes_the_record_unpinned();
    let mut case = r3_case();
    let (cadence, stall_end) = stalled(&case, true);
    case.cadence = cadence;
    let mut stream = Stream::open(&case);
    let (_take, mut asker) = stream.arm_with_edges();
    stream.run_until(case.at());
    let edge = edges::Edge { part: 1, end: false };
    assert_eq!(asker.ask(edge, Some(case.at())), None);
    stream.run_until(stall_end);
    assert_eq!(asker.answers(), [edges::Heard { edge, input: None, estimated: false }]);
}
