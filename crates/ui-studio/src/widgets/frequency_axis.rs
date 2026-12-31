//! The shared log frequency axis (README, Components > Frequency strip, `frequencyAxis`): 20 Hz to
//! 20 kHz in three decades inside a plot's 1 px edge, its grid lines and the labels under the plot.
//! One definition for every frequency display.

use super::{caps_pair, r4, role_size};
use crate::theme::TOKENS;
use crate::tokens::{self, frequency::axis, frequency::strip};
use egui::{Painter, Rect, Stroke, pos2};

/// Where the frequency `hz` sits across `plot`.
#[must_use]
pub fn x_of(plot: Rect, hz: f32) -> f32 {
    let along = (hz / axis::MIN_HZ).log10() / (axis::MAX_HZ / axis::MIN_HZ).log10();
    plot.min.x + 1.0 + along * (plot.width() - 2.0)
}

/// The frequency at `x` across `plot`: the inverse of [`x_of`], not limited to the axis.
#[must_use]
pub fn hz_at(plot: Rect, x: f32) -> f32 {
    let along = (x - plot.min.x - 1.0) / (plot.width() - 2.0);
    axis::MIN_HZ * (axis::MAX_HZ / axis::MIN_HZ).powf(along)
}

/// The grid lines in `grid`, the plot's full height inside its edge (the first and last fall on it).
pub fn grid(p: &Painter, plot: Rect) {
    let inner = plot.shrink(1.0);
    for hz in axis::LINES {
        let x = p.round_to_pixel_center(x_of(plot, hz));
        if x > inner.min.x && x < inner.max.x {
            p.line_segment([pos2(x, inner.min.y), pos2(x, inner.max.y)], Stroke::new(1.0, TOKENS.grid));
        }
    }
}

/// The labels in the row under the plot, each centered on its line, the first and the last aligned
/// with the plot's edges. Returns each as printed and where it sits.
pub fn labels(p: &Painter, plot: Rect) -> Vec<(String, [f32; 4])> {
    let last = axis::LABELS.len() - 1;
    axis::LABELS
        .iter()
        .enumerate()
        .map(|(i, (hz, text))| {
            let w = role_size(p, &tokens::READOUT_AXIS, text).x;
            let x = match i {
                0 => plot.min.x,
                i if i == last => plot.max.x - w,
                _ => x_of(plot, *hz) - w / 2.0,
            };
            let r = caps_pair::role_text_at_baseline(p, &tokens::READOUT_AXIS, text, TOKENS.text_faint, x, plot.max.y + strip::LABEL_BASELINE);
            (text.to_string(), r4(r))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frequency_sits_on_the_log_axis_and_the_inverse_reads_it_back() {
        let plot = Rect::from_min_max(pos2(100.0, 0.0), pos2(702.0, 44.0));
        for (hz, x) in [(20.0, 101.0), (200.0, 301.0), (2_000.0, 501.0), (20_000.0, 701.0)] {
            assert!((x_of(plot, hz) - x).abs() < 0.001, "{hz} Hz at {}", x_of(plot, hz));
        }
        for hz in [20.0, 90.0, 1_234.0, 2_500.0, 16_000.0] {
            let back = hz_at(plot, x_of(plot, hz));
            assert!((back / hz - 1.0).abs() < 1e-4, "{hz} read back as {back}");
        }
    }
}
