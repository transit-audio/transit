//! Following the playhead in the Editor: the one paging decision of the piano roll (ticks from the
//! foreground clip's start) and the audio editor (session samples). A pure function of positions
//! in one unit; the callers decide when it applies (playing, no gesture held).
//!
//! Moving the view by hand while the transport plays stops following ([`Hand`], ADR 0067 decision 9).

use crate::StudioApp;

/// The view pages when the playhead passes this part of its width.
const PAGE_AT: f64 = 0.97;
/// A page puts the playhead this part of the width in from the left edge.
const LEAD: f64 = 0.05;

/// A ruler drag zooms by its height and scrolls by its width: from this many points sideways, what
/// egui takes for a drag rather than a click, it is a scroll by hand.
pub(crate) const DRAG_SCROLLS: f32 = 6.0;

/// A view in time: its left edge and its units a point.
pub(crate) type TimeView = (f64, f64);

/// Whether the hand changed the view: another zoom, or a move that can be seen. At the left end and at
/// a zoom limit a gesture leaves it as it was, but for rounding.
pub(crate) fn changed(from: TimeView, to: TimeView) -> bool {
    from.1 != to.1 || ((to.0 - from.0) / from.1).abs() > 0.01
}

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
    if !leaves(scroll, width, pos, cycle) {
        return scroll;
    }
    let page = cycle.map_or(pos, |c| c.at) - width * LEAD;
    cycle.map_or(page, |c| page.min((c.end - width).max(c.lo)))
}

/// Whether the playhead at `pos` (with `cycle`, at its position there) is where a followed view
/// pages: before the left edge, or off the right 3 percent unless the cycle's end is on screen.
pub(crate) fn leaves(scroll: f64, width: f64, pos: f64, cycle: Option<Cycle>) -> bool {
    let at = cycle.map_or(pos, |c| c.at);
    let end_shown = cycle.is_some_and(|c| scroll + width >= c.end);
    at < scroll || (!end_shown && at > scroll + width * PAGE_AT)
}

/// A move of the view in time by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Move {
    Scroll,
    Zoom,
}

/// A drag on a bar ruler, which zooms and scrolls at once: what it has done so far.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RulerDrag {
    /// It went [`DRAG_SCROLLS`] or more sideways, kept when it comes back.
    sideways: bool,
    /// It changed the view, kept when it comes back.
    changed: bool,
    /// The view it was pressed on and the view it has now.
    views: Option<(TimeView, TimeView)>,
}

/// One editor's view and the hand on it: whether it may follow. While the transport plays, any
/// scroll that moves the view in time stops following, wherever the playhead is and whether or not one is drawn, and a
/// zoom does when it takes the playhead from where following keeps it. Following starts again at
/// the next playback start and at a locate, whoever asks for them ([`StudioApp::resume_following`]),
/// and when the editor opens, reveals or fits a clip; not at a wrap, a repeat, an unmute or a scroll
/// back to the playhead. View state: never saved.
#[derive(Debug, Clone, Copy, Default)]
pub struct Hand {
    moved: Option<Move>,
    /// The sideways way, in points, of a wheel scroll that goes mainly up or down.
    drift: f32,
    stopped: bool,
}

impl Hand {
    /// The view was scrolled in time by hand.
    pub(crate) fn scrolled(&mut self) {
        self.moved = Some(Move::Scroll);
    }

    /// The view was zoomed in time by hand (a scroll in the same frame counts before it).
    pub(crate) fn zoomed(&mut self) {
        self.moved.get_or_insert(Move::Zoom);
    }

    /// A ruler drag, now `dx` points sideways of its press, took the view from `from` to `to`.
    pub(crate) fn dragged(&mut self, drag: &mut RulerDrag, dx: f32, from: TimeView, to: TimeView) {
        drag.sideways |= dx.abs() >= DRAG_SCROLLS;
        drag.changed |= changed(from, to);
        drag.views = Some((drag.views.map_or(from, |(pressed, _)| pressed), to));
        if drag.sideways && drag.changed {
            self.scrolled();
        }
    }

    /// A ruler drag was let go: a zoom, unless it already counted as a scroll or left the view as it
    /// was pressed.
    pub(crate) fn released(&mut self, drag: RulerDrag) {
        if drag.views.is_some_and(|(pressed, now)| changed(pressed, now)) {
            self.zoomed();
        }
    }

    /// The wheel moved the view in time by `by.x` points while it scrolled the other way by `by.y`.
    /// The small sideways part of a scroll up or down counts once it adds up to [`DRAG_SCROLLS`].
    pub(crate) fn wheeled(&mut self, by: egui::Vec2) {
        self.drift += by.x;
        if by.x.abs() >= by.y.abs() || self.drift.abs() >= DRAG_SCROLLS {
            self.scrolled();
        }
    }

    /// The wheel rests.
    pub(crate) fn wheel_rests(&mut self) {
        self.drift = 0.0;
    }

    pub(crate) fn resume(&mut self) {
        *self = Hand::default();
    }

    /// Once a frame, before following: takes what the hand did, `leaves` saying whether the playhead
    /// is where a followed view would page, and returns whether the view may follow.
    pub(crate) fn follows(&mut self, playing: bool, leaves: bool) -> bool {
        self.stopped |= playing
            && match self.moved.take() {
                Some(Move::Scroll) => true,
                Some(Move::Zoom) => leaves,
                None => false,
            };
        !self.stopped
    }

    #[cfg(test)]
    pub(crate) fn stopped(self) -> bool {
        self.stopped
    }
}

impl StudioApp {
    /// Both editors follow again: playback started, or its position was moved.
    pub(crate) fn resume_following(&mut self) {
        self.keys.hand.resume();
        self.clip_editor.hand.resume();
    }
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

    /// Where a zoom stops following is where the view would page.
    #[test]
    fn a_playhead_leaves_the_view_past_97_percent_unless_the_cycle_ends_in_it() {
        assert!(!leaves(1000.0, 500.0, 1000.0, None) && leaves(1000.0, 500.0, 999.0, None));
        let edge = 1000.0 + 500.0 * PAGE_AT;
        assert!(!leaves(1000.0, 500.0, edge, None), "exactly 97 percent");
        assert!(leaves(1000.0, 500.0, edge + 0.001, None));
        let cycle = |end: f64| Some(Cycle { at: 1499.0, lo: 0.0, end });
        assert!(!leaves(1000.0, 500.0, 9000.0, cycle(1500.0)), "the cycle's end is in view");
        assert!(leaves(1000.0, 500.0, 9000.0, cycle(1500.5)), "it is not");
        assert!(leaves(1600.0, 500.0, 9000.0, cycle(1700.0)), "before the left edge");
    }

    #[test]
    fn a_view_left_on_the_repeats_comes_back_to_the_cycle() {
        let span = (0.0, 4000.0);
        assert_eq!(paged(2000.0, 1000.0, 2500.0, span, looped(2500.0)), 0.0);
        assert_eq!(paged(2000.0, 1500.0, 2500.0, span, looped(2500.0)), 0.0, "a wider view starts at the cycle's start");
    }
}
