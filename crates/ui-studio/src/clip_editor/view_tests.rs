//! The view's arithmetic (ADR 0056 decision 2.3, ADR 0067 decisions 7.3 and 9).

use super::view::{MARGIN, View, limits};

#[test]
fn fitting_shows_the_clip_with_ten_percent_each_side() {
    let v = View::fit(96_000, 48_000, 1000.0);
    assert_eq!(v.scroll, 96_000.0 - 4_800.0);
    assert!((v.span(1000.0) - 48_000.0 * (1.0 + 2.0 * MARGIN)).abs() < 1e-6);
    assert!((v.x(0.0, 96_000.0) - 1000.0 * 0.1 / 1.2).abs() < 1e-3);
}

#[test]
fn zoom_keeps_its_anchor_and_its_limits() {
    let v = View { spp: 100.0, scroll: 0.0 };
    let z = v.zoomed(0.5, 30_000.0, 300.0, (1.0, 1e9));
    assert_eq!(z.spp, 50.0);
    assert!((z.x(0.0, 30_000.0) - 300.0).abs() < 1e-3, "the anchor stays under its x");
    assert_eq!(v.zoomed(1e-9, 0.0, 0.0, (0.1875, 1e9)).spp, 0.1875, "the finest zoom");
    let p = v.paged(500.0, true);
    assert_eq!(p.scroll, 50_000.0);
    assert_eq!(p.paged(500.0, false), v);
}

/// Decision 9: the view pages only while the playhead is inside the clip's span.
#[test]
fn following_pages_only_inside_the_clip() {
    let v = View { spp: 100.0, scroll: 0.0 };
    let span = (200_000.0, 400_000.0);
    // Elsewhere in the song: the view stays, on or off screen.
    assert_eq!(v.followed(1000.0, 150_000.0, span, None), v);
    assert_eq!(v.followed(1000.0, 400_000.0, span, None), v, "the clip's end is outside it");
    // Inside the clip and off screen: paged to the playhead, 5 percent in.
    let f = v.followed(1000.0, 250_000.0, span, None);
    assert_eq!(f.scroll, 250_000.0 - 5_000.0);
    // Inside and on screen: no page.
    assert_eq!(f.followed(1000.0, 260_000.0, span, None), f);
}

#[test]
fn the_zoom_runs_from_the_whole_source_to_eight_pixels_a_sample() {
    let (fine, wide) = limits(1.5, 1000.0, 400_000.0, 96_000, false, 1.0);
    assert_eq!(fine, 1.5 / 8.0, "8 physical pixels a sample at 1.5");
    assert_eq!(wide, 400.0, "the whole source in the width");
    let (fine, _) = limits(1.0, 1000.0, 400_000.0, 96_000, true, 1.0);
    assert_eq!(fine, 1024.0, "a disk-backed source stops at a peak bucket a column");
    let (_, wide) = limits(1.0, 1000.0, 10_000.0, 96_000, false, 1.0);
    assert!((wide - 96_000.0 * 1.2 / 1000.0).abs() < 1e-9, "a clip longer than its file (looped) fits");
}
