//! Following the playhead in the Editor: the one paging decision of the piano roll (ticks from the
//! foreground clip's start) and the audio editor (session samples). A pure function of positions
//! in one unit; the callers decide when it applies (playing, no gesture held).

/// The view pages when the playhead passes this part of its width.
const PAGE_AT: f64 = 0.97;
/// A page puts the playhead this part of the width in from the left edge.
const LEAD: f64 = 0.05;

/// The view's left edge after following the playhead at `pos`, for a view `width` wide whose left
/// edge is at `scroll`: while `pos` is inside `span` (half open) and off the right 3 percent or
/// before the left edge, the view pages so the playhead sits 5 percent in; elsewhere it stays.
pub(crate) fn paged(scroll: f64, width: f64, pos: f64, span: (f64, f64)) -> f64 {
    let inside = pos >= span.0 && pos < span.1;
    if inside && (pos > scroll + width * PAGE_AT || pos < scroll) { pos - width * LEAD } else { scroll }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_view_pages_only_while_the_playhead_is_inside_the_span_and_off_screen() {
        let span = (1000.0, 3000.0);
        assert_eq!(paged(1000.0, 500.0, 1400.0, span), 1000.0, "on screen: it stays");
        assert_eq!(paged(1000.0, 500.0, 1486.0, span), 1461.0, "past 97 percent: 5 percent in");
        assert_eq!(paged(2000.0, 500.0, 1500.0, span), 1475.0, "before the left edge");
        assert_eq!(paged(1000.0, 500.0, 999.0, span), 1000.0, "before the span");
        assert_eq!(paged(1000.0, 500.0, 3000.0, span), 1000.0, "the span's end is outside it");
    }
}
