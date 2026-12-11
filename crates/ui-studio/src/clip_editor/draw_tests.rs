//! Long loops (review note N3): every cycle of a looped clip draws through its own segment axis,
//! however many cycles the clip has (no cap), and the cycle lines start at the first cycle in view.

use super::{MAX_CYCLE_LINES, segment_at, segment_axis, visible_cycle_starts};
use transit_model::{Clip, ClipId, ClipLoop, SourceId};

/// A clip at 48000 looping a 64-sample cycle (the model's least, `MIN_CYCLE`) for 300,000 cycles (beyond the 65,536 the first
/// version stopped at): at clip times in the first pass, early repeats and the last repeats, the
/// segment's axis reads exactly the frame the clip's mapping reads (ADR 0056 decision 5.3).
#[test]
fn a_loop_of_any_length_draws_each_cycle_through_its_own_axis() {
    let mut c = Clip::audio(ClipId(1), "loop", SourceId(1), 1_000, 48_000, 64 * 300_000 + 8);
    let lp = ClipLoop { start: 16, end: 80 };
    assert!(lp.is_valid());
    c.looping = Some(lp);
    for rel in [0, 3, 79, 80, 81, 143, 144, 64 * 70_000 + 5, 64 * 299_000 + 7, c.length - 1] {
        let seg = segment_at(&c, lp, rel);
        assert!(seg.1 <= rel && rel < seg.2, "clip time {rel} in its segment {seg:?}");
        let drawn = segment_axis(&c, seg).frame_at((c.start + rel) as f64);
        let mapped = c.source_pos(c.content_pos(rel));
        assert!((drawn - mapped).abs() < 1e-6, "clip time {rel}: drawn frame {drawn}, the mapping reads {mapped}");
    }
}

/// The cycle lines come from the first cycle in the range, not from cycle 0, and stop at
/// [`MAX_CYCLE_LINES`] (more starts than that across one view are under a pixel apart).
#[test]
fn cycle_lines_start_at_the_first_cycle_in_view_and_keep_their_cap() {
    let mut c = Clip::audio(ClipId(1), "loop", SourceId(1), 0, 0, 64 * 300_000);
    c.looping = Some(ClipLoop { start: 0, end: 64 });
    let far = visible_cycle_starts(&c, 64 * 250_000 + 3, 64 * 250_004);
    assert_eq!(far, [64 * 250_001, 64 * 250_002, 64 * 250_003], "the cycles in view, far past cycle 4096");
    assert_eq!(visible_cycle_starts(&c, 0, c.length).len(), MAX_CYCLE_LINES, "the stated cap");
}
