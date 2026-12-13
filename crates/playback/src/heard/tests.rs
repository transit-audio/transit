//! ADR 0072 H1: the heard position's pieces, each driven by hand (no device, no clock): the
//! compensation ring, the interval, the walk-back, the shown record and the plan ring.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::device_clock::{ClockKey, Direction};
use crate::timeline_map::{Rate, SEGMENTS, Timeline};

const KEY: ClockKey = ClockKey { generation: 1, domain: 1, direction: Direction::Output };

fn comp(key: u64, latency: u64) -> Compensation {
    Compensation::new(key, latency, Approximate::default())
}

/// A history built by advancing `timeline` by `frames` in callbacks of `chunk`.
fn history_of(timeline: &mut Timeline, frames: u32, chunk: u32) -> History {
    let mut h = History::default();
    let mut left = frames;
    while left > 0 {
        let n = left.min(chunk);
        timeline.advance(n, |s| h.push(s).unwrap()).unwrap();
        left -= n;
    }
    h
}

/// A playing timeline at `sample` on a device of `device` Hz for a session of `session` Hz, with
/// `looped` engaged when given.
fn playing(sample: i64, session: u64, device: u64, looped: Option<(i64, i64)>) -> Timeline {
    let rate = Rate::new(session, device).unwrap();
    let mut t = Timeline::new(KEY, 1, 0, 0, rate).unwrap();
    t.change(2, Some(sample), rate, true, looped).unwrap();
    t
}

fn heard(h: &History, f: u64, a: u64) -> (Position, Walk) {
    let w = walk_back(h.segments(), f, a);
    (position_at(h, w.g.nearest()).unwrap(), w)
}

/// `the_compensation_key_is_taken_before_the_block_renders`, the ring's part: rule 2.2's worked
/// example keys 0, 256, 512, 768 with the block's own `A`; each frame finds the block presenting
/// it. (The capture point itself is pinned through the callback in `player::audio::heard_tests`.)
#[test]
fn compensation_is_taken_from_the_block_presenting_the_frame() {
    let mut r = CompensationRing::default();
    for (key, a) in [(0, 100), (256, 100), (512, 300), (768, 300)] {
        r.append(comp(key, a));
    }
    assert_eq!(r.entries().len(), 2, "an entry only where A changes");
    assert_eq!(r.lookup(511), Some((100, false)), "before the changed block's key: the old value");
    assert_eq!(r.lookup(512), Some((300, false)), "from it: the new");
    assert_eq!(r.lookup(10_000), Some((300, false)));
}

/// `a_discarded_block_removes_its_compensation_entry`, the ring's part: a restart discarded a
/// pending block whose entry was appended; the fresh block's key is not after it, so the entry
/// goes and the ring stays strictly increasing. Negative control: appending without removing
/// leaves a key at or after the new one.
#[test]
fn a_discarded_block_removes_its_compensation_entry() {
    let mut r = CompensationRing::default();
    r.append(comp(0, 100));
    r.append(comp(512, 300));
    // A Locate restarts the converter at 400: the block keyed 512 is never presented.
    r.append(comp(400, 200));
    let keys: Vec<u64> = r.entries().iter().map(|e| e.key).collect();
    assert_eq!(keys, vec![0, 400]);
    assert!(r.entries().windows(2).all(|w| w[0].key < w[1].key));
    assert_eq!(r.lookup(600), Some((200, false)), "the fresh block's value from the restart frame");
}

/// `more_compensation_entries_than_the_ring_holds_use_the_oldest_and_mark_approximate`: one entry
/// more than the ring holds (rule 2.2's 17 with 16, now `RING + 1`, as amended 2026-12-12) inside
/// one output delay: the oldest is dropped and counted, the newest kept, and a frame before the
/// oldest retained key finds the oldest, approximate. Negative control: dropping entries by the presented frame instead of by count
/// loses the entry a refit needs (`a_backward_refit_still_finds_its_compensation_entry`).
#[test]
fn more_compensation_entries_than_the_ring_holds_use_the_oldest_and_mark_approximate() {
    let mut r = CompensationRing::default();
    for k in 0..=RING as u64 {
        r.append(comp(k * 10, k + 1));
    }
    assert_eq!(r.entries().len(), RING);
    assert_eq!(r.entries()[0].key, 10, "the oldest left when one more came");
    assert_eq!(r.entries()[RING - 1].latency, RING as u64 + 1, "the newest is never lost");
    assert_eq!(r.dropped(), 1);
    assert_eq!(r.lookup(5), Some((2, true)), "before the oldest: the oldest, approximate");
    assert_eq!(r.lookup(10), Some((2, false)));
}

/// `a_backward_refit_still_finds_its_compensation_entry`, the ring's part: entries are kept by
/// count, so a presented frame that moves back across a key still finds the entry before it.
#[test]
fn a_backward_refit_still_finds_its_compensation_entry() {
    let mut r = CompensationRing::default();
    r.append(comp(0, 100));
    r.append(comp(1_000, 200));
    assert_eq!(r.lookup(1_500), Some((200, false)));
    assert_eq!(r.lookup(900), Some((100, false)), "f moved back across the key: the earlier entry, exact");
}

/// `repeated_latency_changes_keep_the_record_approximate_until_w_after_the_last`, the interval's
/// part: changes every few blocks keep `quiet` moving; after the last, approximate until its `W`.
/// Totals falling 10,000, 1,000, 0 in three changes: the first change's deadline governs.
#[test]
fn repeated_latency_changes_keep_the_record_approximate_until_w_after_the_last() {
    const N: usize = 256;
    let mut i = Interval::new(256, N);
    assert!(!i.block(N, false, 4_800), "steady: exact");
    for k in 0..40 {
        assert!(i.block(N, k % 4 == 0, 4_800), "approximate while changes come");
    }
    let (n, quiet) = i.counts();
    // The last change was at block 37 (k = 36): W = 2 × (4,800 + 4,800) + 256 + 512.
    assert_eq!(quiet, (37 * N as u64) + 2 * 9_600 + 256 + 512);
    let mut at = n;
    while at < quiet {
        assert!(i.block(N, false, 4_800));
        at += N as u64;
    }
    assert!(!i.block(N, false, 4_800), "exact from the first block beginning at or past quiet");

    let mut f = Interval::new(256, N);
    f.block(N, false, 10_000);
    f.block(N, true, 1_000);
    let (_, first) = f.counts();
    assert_eq!(first, N as u64 + 2 * 11_000 + 256 + 512, "the first change: S_old + S_new = 11,000");
    f.block(N, true, 0);
    assert_eq!(f.counts().1, first, "a later, shorter deadline does not shorten the interval");
}

/// `heard_position_walks_back_across_a_loop_wrap`: loop `[48,000, 96,000)`, `A` = 4,800, equal
/// rates. For 4,800 render samples after the wrap the heard position is in the previous lap, and
/// `g` increases throughout while the session position drops at the wrap.
#[test]
fn heard_position_walks_back_across_a_loop_wrap() {
    let mut t = playing(90_000, 48_000, 48_000, Some((48_000, 96_000)));
    let h = history_of(&mut t, 20_000, 512);
    // Frame 6,000 presents 96,000 → wrapped to 48,000.
    let (at_wrap, w) = heard(&h, 6_000, 4_800);
    assert_eq!((at_wrap.sample, w.g.nearest(), w.beyond), (91_200, 1_200, false));
    let (after, _) = heard(&h, 6_000 + 4_799, 4_800);
    assert_eq!(after.sample, 95_999, "still the previous lap");
    let (heard_wrap, _) = heard(&h, 6_000 + 4_800, 4_800);
    assert_eq!(heard_wrap.sample, 48_000, "the wrap is heard 4,800 samples after it was presented");
    let mut last = Frames::whole(0);
    for f in (1_000..20_000).step_by(97) {
        let w = walk_back(h.segments(), f, 4_800);
        assert!(w.g.after(last) || w.g == last, "g never decreases");
        last = w.g;
    }
}

/// `a_loop_shorter_than_the_compensation_walks_back_over_several_laps`: a loop of 1,000 samples,
/// `A` = 4,800: the walk-back counts 4.8 laps.
#[test]
fn a_loop_shorter_than_the_compensation_walks_back_over_several_laps() {
    let mut t = playing(0, 48_000, 48_000, Some((0, 1_000)));
    let h = history_of(&mut t, 20_000, 512);
    let (p, w) = heard(&h, 10_000, 4_800);
    assert!(!w.beyond);
    assert_eq!(w.g.nearest(), 5_200);
    assert_eq!(p.sample, 200, "5,200 frames from the start of a 1,000-sample loop");
}

/// `heard_position_beyond_the_kept_history_is_approximate`: a loop of 50 samples and `A` = 4,800:
/// more segment boundaries than the history keeps lie inside one window, so the walk-back reaches
/// the oldest segment's first frame and the record is approximate. Negative control: treating
/// the end of the segments as found marks it exact.
#[test]
fn heard_position_beyond_the_kept_history_is_approximate() {
    let mut t = playing(0, 48_000, 48_000, Some((0, 50)));
    let h = history_of(&mut t, 20_000, 512);
    let w = walk_back(h.segments(), 19_000, 4_800);
    assert!(w.beyond, "64 segments of 50 frames are 3,200 frames: less than 4,800");
    let oldest = h.segments().next().unwrap().first_output;
    assert_eq!(w.g, Frames::whole(oldest));
    // A frame past the history's end is approximate too.
    assert!(walk_back(h.segments(), 20_000, 0).beyond);
}

/// `a_speed_change_inside_the_window_walks_back_at_each_segment_rate`: speed 1 to 0.5 inside one
/// latency window, and steady half speed. At half speed a frame presents half a render sample.
#[test]
fn a_speed_change_inside_the_window_walks_back_at_each_segment_rate() {
    let full = Rate::new(48_000, 48_000).unwrap();
    let half = Rate::new(24_000, 48_000).unwrap();
    let mut t = Timeline::new(KEY, 1, 0, 0, full).unwrap();
    t.change(2, Some(0), full, true, None).unwrap();
    let mut h = History::default();
    t.advance(10_000, |s| h.push(s).unwrap()).unwrap();
    t.change(3, None, half, true, None).unwrap();
    t.advance(10_000, |s| h.push(s).unwrap()).unwrap();
    // 2,000 frames at half speed are 1,000 samples; the other 3,800 at full speed.
    let (p, w) = heard(&h, 12_000, 4_800);
    assert_eq!(w.g.nearest(), 6_200);
    assert_eq!(p.sample, 6_200);
    // Steady half speed: 4,800 samples are 9,600 frames.
    let (p, w) = heard(&h, 20_000, 4_800);
    assert_eq!((w.g.nearest(), p.sample), (10_400, 10_200));
}

/// At a converted rate the heard frame is an exact fraction: 48 kHz on 44.1 kHz, `A` = 1,636 is
/// 1,503.0 + 0.0825 output frames, so it rounds to 1,503 frames back and keeps its fraction.
#[test]
fn a_converted_rate_keeps_the_heard_frame_exact() {
    let mut t = playing(0, 48_000, 44_100, None);
    let h = history_of(&mut t, 10_000, 441);
    let w = walk_back(h.segments(), 5_000, 1_636);
    // 1,636 × 147 / 160 = 1,503.075 frames.
    assert_eq!(w.g, Frames { num: 5_000 * 160 - 1_636 * 147, den: 160 });
    assert_eq!(w.g.nearest(), 3_497);
}

/// `the_shown_heard_frame_never_decreases_under_a_refit`: a computed record whose frame is not
/// after the one shown does not replace it; the first one after it does. Negative control:
/// showing every computed record moves the shown frame back.
#[test]
fn the_shown_heard_frame_never_decreases_under_a_refit() {
    let mut s = Shown::default();
    assert_eq!(s.next(Frames::whole(1_000)), Decision::Show);
    assert_eq!(s.next(Frames::whole(990)), Decision::Keep, "a refit stepped back");
    assert_eq!(s.next(Frames::whole(1_000)), Decision::Keep, "equal is not after");
    assert_eq!(s.next(Frames { num: 2_001, den: 2 }), Decision::Show);
}

/// `a_running_locate_is_released_by_counted_samples_not_its_position`, the shown part: a boundary
/// holds until a computed `g` reaches its frame, whatever position it names; two Locates to the
/// same position each hold until their own frame. With the walk-back at 48 kHz on 44.1 kHz and
/// `A` = 1,636: `B + 1,503` counts 1,635.918 render samples and holds, `B + 1,504` releases.
#[test]
fn a_running_locate_is_released_by_counted_samples_not_its_position() {
    const B: u64 = 10_000;
    let mut t = playing(0, 48_000, 44_100, None);
    let h = history_of(&mut t, 20_000, 441);
    let at = Position { sample: 0, fraction: 0, denominator: 1 };
    let mut s = Shown::default();
    s.boundary(Boundary { frame: B, position: at });
    let hold = s.next(walk_back(h.segments(), B + 1_503, 1_636).g);
    assert_eq!(hold, Decision::Hold(Boundary { frame: B, position: at }), "1,635.918 samples do not reach A");
    assert_eq!(s.next(walk_back(h.segments(), B + 1_504, 1_636).g), Decision::Show, "B + 1,504 releases");
    // A second Locate to the same position later holds again until its own frame.
    s.boundary(Boundary { frame: B + 5_000, position: at });
    assert!(matches!(s.next(walk_back(h.segments(), B + 5_000 + 100, 1_636).g), Decision::Hold(_)));
}

/// `each_re_anchor_names_its_plan_from_its_applied_frame`, the ring's part: each re-anchor's plan
/// from its frame; an adoption with an equal map raises the newest entry in place; a `g` before
/// the oldest entry names the oldest, approximate; a `g` inside a re-anchor's lead `[s, B)` is
/// approximate (the lead segments of rule 2.10 are not built in H1 yet).
#[test]
fn each_re_anchor_names_its_plan_from_its_applied_frame() {
    let mut p = PlanRing::default();
    p.re_anchor(100, 100, 1, None);
    // A re-anchor applied at 4,985 whose converter lead presents the new plan from 5,000.
    p.re_anchor(4_985, 5_000, 4, None);
    p.raise(6);
    assert_eq!(p.plan_at(4_984), Some((1, false)));
    assert_eq!(p.plan_at(4_990), Some((1, true)), "inside the lead [s, B): the old plan, approximate");
    assert_eq!(p.plan_at(5_000), Some((6, false)), "raised in place");
    assert_eq!(p.plan_at(50), Some((1, true)), "before the oldest: approximate");
}

/// ADR 0073 rule 3.6 (as built for ADR 0072 rule 2.2): a consumer finds the entry containing an
/// output frame. A latch inside a block finds the run of blocks it lies in, the newest runs on, and
/// two frames presenting the same loop position in two laps find their own entries: lookup is by
/// output frame, never by position. No mutation of the ring fails it: `end` is always the next
/// entry's key (a discard reopens the run before it), so a lookup by key alone finds the same entry
/// (run 2026-12-12: the "ignore `end`" control passed); `end` is there for a consumer that keeps
/// entries apart from the ring. The test pins the lookup by frame against a loop's repeated
/// positions directly.
#[test]
fn the_entry_containing_an_output_frame_is_found_by_frame_not_by_position() {
    let mut r = CompensationRing::default();
    r.append(comp(0, 100));
    r.append(comp(256, 100));
    r.append(comp(512, 300));
    let (e, before) = r.entry_at(300).unwrap();
    assert_eq!((e.key, e.end, e.latency, before), (0, 512, 100, false), "a latch inside the second block: the run [0, 512)");
    assert_eq!(r.entry_at(10_000).unwrap().0.end, u64::MAX, "the newest runs on");
    // A loop of 1,000 samples at equal rates: frames 1,500 and 2,500 present the same position.
    let mut t = playing(0, 48_000, 48_000, Some((0, 1_000)));
    let h = history_of(&mut t, 3_000, 512);
    assert_eq!(position_at(&h, 1_500).unwrap(), position_at(&h, 2_500).unwrap());
    let mut laps = CompensationRing::default();
    laps.append(comp(0, 100));
    laps.append(comp(2_000, 400));
    assert_eq!(laps.entry_at(1_500).unwrap().0.latency, 100);
    assert_eq!(laps.entry_at(2_500).unwrap().0.latency, 400, "the same position in the next lap: its own entry");
    // A discard shortens the run before it: the entry a restart removed no longer ends it.
    laps.append(comp(1_800, 100));
    assert_eq!(laps.entries().len(), 1, "back to one run");
    assert_eq!(laps.entry_at(2_500).unwrap().0.latency, 100);
}

/// Rule 2.3's error bound, accumulated: one change opens the interval at `S_old + S_new`; a change
/// inside it adds its new `S` (overlapping changes: the sum of `S` over every table reported since
/// the record was last exact); the entry carries it, and it is 0 again once exact. Negative
/// control: the latest change's bound alone (`bound = s_prev + s_new` at every change) reports
/// 3,000 where 4,000 is owed.
#[test]
fn an_interval_open_across_a_frame_reports_its_accumulated_bound() {
    const N: usize = 256;
    let mut i = Interval::new(256, N);
    assert_eq!(i.report(N, false, false, 1_000), Approximate::default());
    let first = i.report(N, true, false, 2_000);
    assert_eq!((first.approximate, first.bound, first.unknown), (true, 3_000, false), "S_old + S_new");
    let steady = i.report(N, false, false, 2_000);
    assert_eq!(steady.bound, 3_000, "unchanged while the interval runs");
    let second = i.report(N, true, false, 1_000);
    assert_eq!(second.bound, 4_000, "plus the new table's S");
    assert_eq!((first.first, first.latest, second.first, second.latest), (1, 1, 1, 2), "one interval, extended by a second change");
    let mut r = CompensationRing::default();
    r.append(Compensation::new(0, 100, first));
    r.append(Compensation::new(512, 100, steady));
    r.append(Compensation::new(768, 100, second));
    assert_eq!(r.entries().len(), 2, "A and the approximate state unchanged: the second change still appends");
    assert_eq!(r.entry_at(600).unwrap().0.bound, 3_000, "the entry containing the frame carries the bound in force");
    assert_eq!(r.entry_at(800).unwrap().0.bound, 4_000);
    let (_, quiet) = i.counts();
    while i.counts().0 < quiet {
        assert_eq!(i.report(N, false, false, 1_000).bound, 4_000);
    }
    assert_eq!(i.report(N, false, false, 1_000), Approximate::default(), "exact again: no bound");
}

/// L4: a strip resumed from a gap inside the interval makes its error unknown (not bounded by `S`)
/// until the record is exact again, also when a later change without a gap overlaps it. Negative
/// control: dropping `gap` in `Interval::report` reports a bound.
#[test]
fn a_strip_gap_reports_an_unknown_bound() {
    const N: usize = 256;
    let mut i = Interval::new(256, N);
    i.report(N, false, false, 500);
    let gap = i.report(N, true, true, 500);
    assert!(gap.approximate && gap.unknown);
    assert!(i.report(N, true, false, 700).unknown, "a later change keeps it unknown");
    let (_, quiet) = i.counts();
    while i.counts().0 < quiet {
        i.report(N, false, false, 700);
    }
    assert!(!i.report(N, false, false, 700).unknown, "known again once exact");
}

/// As amended 2026-12-12: a resumed gap with `A` and the approximate state unchanged appends an
/// entry with `unknown` set, and an entry dropped by overflow is reported to a consumer (the frame
/// it covered is before the oldest kept, read as unknown), never as a stale bound. Negative
/// control: appending only when `A` or `approximate` moves loses the gap's entry.
#[test]
fn a_resumed_gap_appends_unknown_and_an_overflow_reports_unknown() {
    const N: usize = 256;
    let mut i = Interval::new(256, N);
    i.report(N, false, false, 500);
    let mut r = CompensationRing::default();
    r.append(Compensation::new(0, 100, i.report(N, true, false, 500)));
    r.append(Compensation::new(256, 100, i.report(N, true, true, 500)));
    assert_eq!(r.entries().len(), 2);
    let (e, before) = r.entry_at(300).unwrap();
    assert!(e.unknown && e.approximate && !before);
    // A burst of changes overflows the ring: the frames of the dropped entries are reported as
    // before the oldest kept.
    for k in 0..RING as u64 {
        r.append(Compensation::new(512 + k * 256, 100, i.report(N, true, false, 500)));
    }
    assert_eq!(r.dropped(), 2);
    let (_, before) = r.entry_at(300).unwrap();
    assert!(before, "a consumer learns the latch's entry was dropped: unknown, not a stale bound");
}

/// `a_tempo_re_anchor_is_heard_through_the_old_map_until_its_applied_frame`, the converted-rate
/// example (48 kHz session on a 44.1 kHz device, a lead of 15 frames): T2 re-anchors at `s` to
/// 192,000 under a newer identity and leads in, so its history holds new-map positions before the
/// target for `[s, B)`. The walk reads those frames from the old timeline's copy instead: a record
/// whose heard frame lies there names the old plan at the old timeline's position, exactly (not
/// approximate), and `g = B` names the new plan at 192,000. With `A` = 4,800 render samples (4,410
/// output frames at this rate) the heard frame lands in the lead. Negative control: `merge`
/// pushing the history segment whole (no lead replacement) reads 191,983.67 + 5 frames there, the
/// new identity's lead-in.
#[test]
fn a_tempo_re_anchor_is_heard_through_the_old_map_until_its_applied_frame() {
    const S: u64 = 5_000;
    const AHEAD: u64 = 15;
    let rate = Rate::new(48_000, 44_100).unwrap();
    let mut t = Timeline::new(KEY, 1, 0, 0, rate).unwrap();
    t.change(2, Some(90_000), rate, true, None).unwrap();
    let mut h = History::default();
    t.advance(S as u32, |s| h.push(s).unwrap()).unwrap();
    let before = t;
    t.re_anchor(3, 192_000, None, false).unwrap();
    t.lead_in(AHEAD).unwrap();
    t.advance(10_000, |s| h.push(s).unwrap()).unwrap();
    let mut plans = PlanRing::default();
    plans.re_anchor(0, 0, 1, None);
    plans.re_anchor(S, S + AHEAD, 2, lead_of(before, AHEAD));
    let mut merged = [None; 2 * SEGMENTS];
    let n = plans.merge(&h, &mut merged);
    let segs = || merged[..n].iter().flatten();
    // The old timeline's own position five frames after s.
    let mut old = before;
    old.advance(5, |_| {}).unwrap();
    let want = old.position().unwrap();
    let w = walk_back(segs(), S + 5 + 4_410, 4_800);
    let at = Frames::whole(S + 5);
    assert!(!w.g.after(at) && !at.after(w.g), "4,800 render samples are 4,410 output frames here: {:?}", w.g);
    assert_eq!(position_among(segs(), S + 5).unwrap(), want, "the lead is heard at the old timeline's position");
    assert_eq!(plans.plan_at(S + 5), Some((1, false)), "the old plan, exact");
    assert_eq!(position_among(segs(), S + AHEAD).unwrap().sample, 192_000, "B presents the target");
    assert_eq!(plans.plan_at(S + AHEAD), Some((2, false)));
    assert_ne!(position_at(&h, S + 5).unwrap(), want, "T2's history holds the new identity's lead-in there");
}

/// `sync_deadline_maps_back_to_its_position` (section 4.1): with `A` constant and no boundary in
/// the window, the frame presented at the sender's deadline `P(R(S)) + A / Fs` lies `A` render
/// samples after the frame presenting `R(S)`, so the heard position there is `S`, at equal and at
/// converted rates (within one output frame). Negative control: walking back by 0.
#[test]
fn sync_deadline_maps_back_to_its_position() {
    for device in [48_000u64, 44_100] {
        let mut t = playing(0, 48_000, device, None);
        let h = history_of(&mut t, 40_000, 512);
        const A: u64 = 4_800;
        for s in [10_000i64, 17_123, 30_000] {
            // The frame presenting render sample S, and the deadline A render samples later.
            let r = (0..40_000u64).find(|&f| position_at(&h, f).unwrap().sample >= s).unwrap();
            let deadline = r + (A * device).div_ceil(48_000);
            let (p, _) = heard(&h, deadline, A);
            assert!((p.sample - s).abs() <= 2, "device {device}: S {s} heard as {}", p.sample);
        }
    }
}

/// Gap identity per strip (ADR 0073 rule 3.6): two strips resuming in one block count two, one
/// strip in one block counts one, and the count accumulates while the interval is open and
/// returns to 0 when exact; an entry carries it and is appended when it moves. Negative control:
/// the per-block flag alone (`gaps = u32::from(gaps > 0)`) reports 1 for the two strips.
#[test]
fn two_strips_resuming_in_one_block_are_told_from_one() {
    const N: usize = 256;
    let mut one = Interval::new(256, N);
    one.report_gaps(N, false, 0, 500);
    assert_eq!(one.report_gaps(N, true, 1, 500).gaps, 1);
    let mut two = Interval::new(256, N);
    two.report_gaps(N, false, 0, 500);
    let a = two.report_gaps(N, true, 2, 500);
    assert_eq!((a.gaps, a.unknown), (2, true), "two strips in one block");
    let b = two.report_gaps(N, true, 1, 500);
    assert_eq!(b.gaps, 3, "a later resume inside the same interval adds");
    let mut r = CompensationRing::default();
    r.append(Compensation::new(0, 100, a));
    r.append(Compensation::new(256, 100, b));
    assert_eq!(r.entries().len(), 2, "the count moved: a new entry");
}

/// The ordinals ring's removal of a discarded block's run (ADR 0072 rule 2.12 with section 4.2; the
/// review of step 1 asked for it to be observable): forty Locates in a row, each serviced while a
/// rendered block that wraps to the loop start (a run of its own) is pending, so each restart
/// discards that run. Removed with its block, the ring holds exactly one run per real start (the
/// first play and each restart: 41, within its 64), and the first restart's run is still there for
/// a frame a reader may still ask about; every restart's frames, also those keyed at or after the
/// discarded block's, name the restart's ordinals. Negative control (run 2026-12-13): not removing
/// the discarded runs (`rendered` without its removal loop): 81 runs are appended and the ring,
/// full, holds 64 (17 evicted, the first restarts among them) instead of 41.
#[test]
fn discarded_runs_leave_the_ordinals_ring_with_its_starts() {
    const N: i64 = 512;
    let mut ring = OrdinalRing::default();
    let (mut key, mut ord, mut pos) = (0u64, 0i64, 10_000i64);
    let mut restarts = Vec::new();
    for c in 0..40i64 {
        // A played block continuing the run (the first one starts it).
        ring.rendered(key, N as usize, ord, pos, true);
        key += N as u64;
        ord += N;
        // The block that wraps to the loop start, rendered (its samples counted) but never presented.
        let pending = key;
        ring.rendered(pending, N as usize, ord, 0, true);
        ord += N;
        // A Locate restarts the converter 200 frames before the pending block's key.
        let (rk, lp) = (pending - 200, 100_000 * (c + 1));
        ring.rendered(rk, N as usize, ord, lp, true);
        restarts.push((rk, pending, ord, lp));
        key = rk + N as u64;
        ord += N;
        pos = lp + N;
    }
    assert_eq!(ring.len(), 41, "one run per real start: the first play and each restart");
    for (rk, pending, o, lp) in &restarts {
        for f in [*rk, *rk + 10, *pending, *pending + 10] {
            let d = i64::try_from(f - rk).unwrap();
            assert_eq!(ring.ordinal_at(f, lp + d), Some(o + d), "frame {f} of the restart at {rk}");
        }
    }
}

/// The ordinals ring at capacity (review of the A1/H2 integration, N2): once runs were evicted, a
/// frame older than every kept run names no ordinal, never the oldest kept run's. Seventy runs, each
/// a block wrapping to position 0 (a run of its own), evict six; frame 100 (the second run's
/// first frame, position 0) must name nothing, though the oldest kept run also starts at position 0.
/// Negative control: the held-boundary branch answering for a frame before every kept run (the
/// code before the fix): it names the oldest kept run's ordinal, 600.
#[test]
fn a_frame_of_an_evicted_run_names_no_ordinal() {
    let mut ring = OrdinalRing::default();
    for j in 0..70i64 {
        ring.rendered(u64::try_from(j * 100).unwrap(), 100, j * 100, 0, true);
    }
    assert_eq!(ring.len(), ORDINAL_RUNS);
    assert_eq!(ring.ordinal_at(100, 0), None, "an evicted run's frame");
    assert_eq!(ring.ordinal_at(6_950, 50), Some(6_950), "a kept run's frame");
}
