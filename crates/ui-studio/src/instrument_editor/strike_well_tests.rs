//! The strike well's mapping (#778): pixel columns keep every span's extremes, the partials' axis
//! and bar heights follow the strip's ranges, and the seconds label the window.

use super::strike_well::{FLOOR_DB, HIGH_HZ, LOW_HZ, bar_height, partial_x, pixel_columns, tick_labels};

#[test]
fn pixel_columns_keep_every_spans_extremes() {
    let spans: Vec<[f32; 2]> = (0..1024).map(|i| [-(i as f32), i as f32]).collect();
    let px = pixel_columns(&spans, 500);
    assert_eq!(px.len(), 500);
    // Every span lands in exactly one pixel: the last pixel holds the last span's extremes.
    assert_eq!(px[499], [-1023.0, 1023.0]);
    assert_eq!(px[0], [-1.0, 1.0], "the first pixel takes spans 0 and 1");
    let lo = px.iter().map(|p| p[0]).fold(0.0, f32::min);
    assert_eq!(lo, -1023.0, "no span is skipped");
    // More pixels than spans: each pixel reads its span.
    let few = pixel_columns(&spans[..4], 8);
    assert_eq!(few.len(), 8);
    assert_eq!(few[7], [-3.0, 3.0]);
    assert!(pixel_columns(&[], 10).is_empty());
}

#[test]
fn partials_sit_on_a_log_axis_and_bars_scale_to_the_floor() {
    assert_eq!(partial_x(LOW_HZ), 0.0);
    assert_eq!(partial_x(HIGH_HZ), 1.0);
    assert_eq!(partial_x(20.0), 0.0, "below the axis clamps");
    let mid = (LOW_HZ * HIGH_HZ).sqrt();
    assert!((partial_x(mid) - 0.5).abs() < 1e-5, "the geometric middle is the middle");
    assert_eq!(bar_height(0.0, 48.0), 48.0);
    assert_eq!(bar_height(FLOOR_DB / 2.0, 48.0), 24.0);
    assert_eq!(bar_height(FLOOR_DB - 10.0, 48.0), 1.5, "the floor keeps a visible stub");
}

#[test]
fn the_seconds_label_the_window() {
    assert_eq!(tick_labels(3), ["0", "1 s", "2 s", "3 s"]);
    assert_eq!(tick_labels(1), ["0", "1 s"]);
}
