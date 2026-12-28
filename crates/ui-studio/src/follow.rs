//! Following the playhead in the Editor: the one paging decision of the piano roll (ticks from the
//! foreground clip's start) and the audio editor (session samples). A pure function of positions
//! in one unit; the callers decide when it applies (playing, no gesture held).

/// The view pages when the playhead passes this part of its width.
const PAGE_AT: f64 = 0.97;
/// A page puts the playhead this part of the width in from the left edge.
const LEAD: f64 = 0.05;

/// The editable cycle of a looped clip with repeats, while the playhead is inside that clip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Cycle {
    /// The playhead's position inside the cycle: where it is in the first pass, in a repeat folded
    /// back by the clip's own loop mapping.
    pub at: f64,
    /// The editable part of the clip: from its start (or the loop's, when that is earlier) to the
    /// loop's end, where the repeats begin.
    pub lo: f64,
    pub end: f64,
}

/// The view's left edge after following the playhead at `pos`, for a view `width` wide whose left
/// edge is at `scroll`: while `pos` is inside `span` (half open) and off the right 3 percent or
/// before the left edge, the view pages so the playhead sits 5 percent in; elsewhere it stays.
///
/// With `cycle` the view follows the position inside the editable cycle and never pages on to the
/// repeats (#966): with the cycle's end on screen it stays, and a page stops at the cycle's end.
pub(crate) fn paged(scroll: f64, width: f64, pos: f64, span: (f64, f64), cycle: Option<Cycle>) -> f64 {
    if !(pos >= span.0 && pos < span.1) {
        return scroll;
    }
    let at = cycle.map_or(pos, |c| c.at);
    let end_shown = cycle.is_some_and(|c| scroll + width >= c.end);
    if at >= scroll && (end_shown || at <= scroll + width * PAGE_AT) {
        return scroll;
    }
    let page = at - width * LEAD;
    cycle.map_or(page, |c| page.min((c.end - width).max(c.lo)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_view_pages_only_while_the_playhead_is_inside_the_span_and_off_screen() {
        let span = (1000.0, 3000.0);
        assert_eq!(paged(1000.0, 500.0, 1400.0, span, None), 1000.0, "on screen: it stays");
        assert_eq!(paged(1000.0, 500.0, 1486.0, span, None), 1461.0, "past 97 percent: 5 percent in");
        assert_eq!(paged(2000.0, 500.0, 1500.0, span, None), 1475.0, "before the left edge");
        assert_eq!(paged(1000.0, 500.0, 999.0, span, None), 1000.0, "before the span");
        assert_eq!(paged(1000.0, 500.0, 3000.0, span, None), 1000.0, "the span's end is outside it");
    }

    /// A clip at 0 whose cycle `0..1000` repeats to 4000 (#966).
    fn looped(pos: f64) -> Option<Cycle> {
        Some(Cycle { at: pos % 1000.0, lo: 0.0, end: 1000.0 })
    }

    #[test]
    fn a_view_that_shows_the_cycle_never_moves_through_the_repeats() {
        let span = (0.0, 4000.0);
        for width in [1000.0, 1020.0, 1500.0, 5000.0] {
            for pos in (0..4000).step_by(7).map(f64::from) {
                assert_eq!(paged(0.0, width, pos, span, looped(pos)), 0.0, "width {width}, playhead {pos}");
            }
        }
        assert_eq!(paged(0.0, 1000.0, 4000.0, span, None), 0.0, "after the last repeat");
        assert_eq!(paged(0.0, 1000.0, -1.0, span, None), 0.0, "before the clip");
    }

    #[test]
    fn a_view_closer_than_the_cycle_pages_inside_it_and_stops_at_its_end() {
        let span = (0.0, 4000.0);
        for pass in [0.0, 1000.0, 3000.0] {
            let go = |scroll: f64, at: f64| paged(scroll, 400.0, pass + at, span, looped(pass + at));
            assert_eq!(go(0.0, 388.0), 0.0, "on screen in pass {pass}");
            assert_eq!(go(0.0, 389.0), 369.0, "paged 5 percent in, as in an unlooped clip");
            assert_eq!(go(369.0, 758.0), 600.0, "the page stops at the cycle's end");
            assert_eq!(go(600.0, 999.0), 600.0, "and stays there to the end");
            assert_eq!(go(600.0, 0.0), -20.0, "the wrap pages back to the cycle's start");
        }
    }

    #[test]
    fn a_view_left_on_the_repeats_comes_back_to_the_cycle() {
        let span = (0.0, 4000.0);
        assert_eq!(paged(2000.0, 1000.0, 2500.0, span, looped(2500.0)), 0.0);
        assert_eq!(paged(2000.0, 1500.0, 2500.0, span, looped(2500.0)), 0.0, "a wider view starts at the cycle's start");
    }
}
