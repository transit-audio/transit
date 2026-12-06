//! The strike well's mapping (#778): pixel columns match an independent reference column by
//! column, the partials' axis and bar heights follow the strip's ranges, and the seconds label the
//! window.

use super::strike_well::{FLOOR_DB, HIGH_HZ, LOW_HZ, bar_height, partial_x, pixel_columns, tick_labels};

/// The reference: column `i` of `n` over `len` spans takes the spans from `i * len / n` up to
/// `(i + 1) * len / n` when downsampling (each span in exactly one column) and span `i * len / n`
/// alone when there are more columns than spans. Folded span by span, written apart from the code.
fn reference(spans: &[[f32; 2]], n: usize) -> Vec<[f32; 2]> {
    let len = spans.len();
    let mut out = Vec::new();
    for i in 0..n {
        let members: Vec<usize> =
            if n <= len { (0..len).filter(|&j| i * len / n <= j && j < (i + 1) * len / n).collect() } else { vec![i * len / n] };
        assert!(!members.is_empty(), "column {i} of {n} over {len} has a span");
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for j in members {
            lo = lo.min(spans[j][0]);
            hi = hi.max(spans[j][1]);
        }
        out.push([lo, hi]);
    }
    out
}

#[test]
fn pixel_columns_match_the_reference_column_by_column() {
    // Interior spikes, positive and negative, at spans that fall inside a column, at a column's
    // first and last span, and next to each other; everything else a small ripple.
    let spikes: [(usize, f32); 8] = [(3, 0.9), (4, -0.8), (257, 0.7), (511, -0.95), (512, 0.6), (700, -0.5), (777, 0.85), (1000, -0.75)];
    let mut spans: Vec<[f32; 2]> = (0..1024).map(|j| [-0.01 - (j % 7) as f32 * 1e-3, 0.01 + (j % 5) as f32 * 1e-3]).collect();
    for (j, v) in spikes {
        if v > 0.0 {
            spans[j][1] = v;
        } else {
            spans[j][0] = v;
        }
    }
    for n in [1, 7, 300, 499, 500, 512, 1000, 1023, 1024] {
        let got = pixel_columns(&spans, n);
        assert_eq!(got, reference(&spans, n), "{n} columns");
        // Every spike shows in exactly one column (from 300 columns on no two spikes of one sign
        // share a column).
        for (j, v) in spikes.iter().copied().filter(|_| n >= 300) {
            let shown = got.iter().filter(|c| if v > 0.0 { c[1] == v } else { c[0] == v }).count();
            assert_eq!(shown, 1, "span {j}'s spike {v} at {n} columns");
        }
    }
    // More columns than spans: each column shows one span, in order, repeating.
    let few = &spans[..4];
    for n in [5, 8, 13] {
        assert_eq!(pixel_columns(few, n), reference(few, n), "{n} columns over 4 spans");
    }
    assert!(pixel_columns(&[], 10).is_empty());
    assert!(pixel_columns(&spans, 0).is_empty());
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
