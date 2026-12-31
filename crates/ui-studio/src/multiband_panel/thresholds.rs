//! A band's two thresholds on its level meter (README, Multiband Dynamics, "Threshold meter"; ADR
//! 0053 amendment 2026-12-10, D1): the Down Threshold, above which the band is pulled down, and the
//! Up Threshold, below which it is lifted. Each is a handle at its own value with its own mark,
//! value, zone and keys, named by its parameter and never by its position, so crossed thresholds
//! keep their identities. [`zones`] draws under the levels, [`handles`] over them.

use super::handle::{self, Axis, Gesture, Handle};
use super::{BANDS, Dev, MultibandLayout, finish, hero};
use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::theme::TOKENS;
use crate::tokens::{self, alpha, multiband as mb};
use crate::widgets::{self, caps_pair, r4};
use egui::{Color32, Pos2, Rect, Stroke, Ui, pos2, vec2};

/// The two thresholds in the order they are named everywhere: parameter suffix, name.
pub const THRESHOLDS: [(&str, &str); 2] = [("thr_down", "Down Threshold"), ("thr_up", "Up Threshold")];
const DOWN: usize = 0;
const UP: usize = 1;

/// A threshold handle as last drawn.
#[derive(Debug, Clone, Default)]
pub struct HandleRecord {
    pub param: String,
    /// The value printed beside it and where it sits.
    pub value: String,
    pub value_rect: [f32; 4],
    /// The line (as wide as it draws), its tab, and where a press takes the handle.
    pub line: [f32; 4],
    pub tab: [f32; 4],
    pub hit: [f32; 4],
}

/// A band's thresholds as last drawn, the Down Threshold first.
#[derive(Debug, Clone, Default)]
pub struct ThresholdRecord {
    pub handles: Vec<HandleRecord>,
    /// The zones' fills and their chevrons' centers, `None` where there is no room for one.
    pub zones: [Option<[f32; 4]>; 2],
    pub chevrons: [Option<[f32; 2]>; 2],
}

/// The id of a threshold's handle on the insert `uid` (its field is `id.with("editing")`).
pub fn handle_id(uid: u64, param: &str) -> egui::Id {
    egui::Id::new(("multiband_threshold", uid, param))
}

fn param(b: usize, which: usize) -> String {
    format!("{}_{}", BANDS[b].0, THRESHOLDS[which].0)
}

/// Each threshold's y in the well `tm`.
fn lines(app: &StudioApp, dev: Dev, b: usize, tm: Rect) -> [f32; 2] {
    [DOWN, UP].map(|w| hero::tm_y(tm, dev.value(app, &param(b, w))))
}

/// A value as its label prints it: one decimal, U+2212, no unit.
pub fn label_text(db: f32) -> String {
    let n = format!("{:.1}", db.abs());
    if db < 0.0 && n != "0.0" { format!("\u{2212}{n}") } else { n }
}

/// A `size` chevron at `c`, pointing down or up.
pub(crate) fn chevron(ui: &Ui, c: Pos2, size: [f32; 2], down: bool, stroke: f32, color: Color32) {
    let (w, h) = (size[0] / 2.0, size[1] / 2.0 * if down { 1.0 } else { -1.0 });
    ui.painter().add(egui::Shape::line(vec![c + vec2(-w, -h), c + vec2(0.0, h), c + vec2(w, -h)], Stroke::new(stroke, color)));
}

/// The zones, under the levels: from the Down Threshold to the well's top and from the Up Threshold
/// to its bottom, wherever the handles are; where they overlap both fills lie.
pub(crate) fn zones(app: &StudioApp, ui: &Ui, dev: Dev, b: usize, tm: Rect) -> ThresholdRecord {
    let inner = tm.shrink(1.0);
    let [down, up] = lines(app, dev, b, tm).map(|y| y.clamp(inner.min.y, inner.max.y));
    let fill = TOKENS.modulation.gamma_multiply(alpha::MOD_BAND);
    let zones = [(inner.min.y, down), (up, inner.max.y)].map(|(y0, y1)| {
        let r = Rect::from_min_max(pos2(inner.min.x, y0), pos2(inner.max.x, y1));
        (y1 > y0).then(|| {
            ui.painter().rect_filled(r, 0.0, fill);
            r4(r)
        })
    });
    ThresholdRecord { zones, ..Default::default() }
}

/// Where a press takes each handle: across the meter from `x0` to the tab, `handle.hit` above and
/// below its line, the nearer line winning. Halfway between them, and on the shared line itself, a
/// press at or above takes the Down Threshold.
fn hits(x0: f32, x1: f32, lines: [f32; 2]) -> [Rect; 2] {
    let [down, up] = lines;
    let area = |y: f32| Rect::from_min_max(pos2(x0, y - mb::HANDLE_HIT), pos2(x1, y + mb::HANDLE_HIT));
    let (mut d, mut u) = (area(down), area(up));
    let halfway = (down + up) / 2.0;
    if down <= up {
        d.max.y = d.max.y.min(halfway);
        u.min.y = u.min.y.max(halfway.next_up());
    } else {
        d.min.y = d.min.y.max(halfway);
        u.max.y = u.max.y.min(halfway.next_down());
    }
    [d, u]
}

/// The values' y positions: each at its line, two closer than `handle.valueMinPitch` spread about
/// their midpoint, the higher handle's above; at one place the Down Threshold's.
fn spread([down, up]: [f32; 2]) -> [f32; 2] {
    if (down - up).abs() >= mb::HANDLE_VALUE_MIN_PITCH {
        return [down, up];
    }
    let (middle, half) = ((down + up) / 2.0, mb::HANDLE_VALUE_MIN_PITCH / 2.0);
    if down <= up { [middle - half, middle + half] } else { [middle + half, middle - half] }
}

/// The value a gesture sets, `None` when it changes nothing.
fn value(app: &StudioApp, p: &transit_dsp::ParamInfo, now: f32, tm: Rect, g: &Gesture) -> Option<f32> {
    let clamp = |v: f32| p.clamp(v.clamp(mb::TM_RANGE_DB[0], mb::TM_RANGE_DB[1]));
    match g {
        Gesture::Drag { at, .. } => {
            let db = mb::TM_RANGE_DB[0] + (tm.max.y - at) * mb::HANDLE_DB_PER_POINT;
            Some(clamp((db / mb::HANDLE_STEP_DB).round() * mb::HANDLE_STEP_DB))
        }
        Gesture::Step { by, fine, wheel } => {
            let step = if *wheel { mb::HANDLE_WHEEL_DB } else { mb::HANDLE_KEY_DB }[usize::from(*fine)];
            // Steps add up in hundredths, so ten tenths are one whole.
            Some(clamp(((now + by * step) * 100.0).round() / 100.0))
        }
        Gesture::Reset => Some(p.default),
        Gesture::Typed(text) => crate::device_editor::parse(p, &text.replace('\u{2212}', "-"), app.ui.middle_c),
    }
}

/// The handles with their values and the zones' chevrons, over the levels. `x0` is the threshold
/// meter's left edge, `tm` its well.
#[allow(clippy::too_many_arguments)]
pub(crate) fn handles(
    app: &mut StudioApp,
    ui: &mut Ui,
    dev: Dev,
    b: usize,
    x0: f32,
    tm: Rect,
    rec: &mut ThresholdRecord,
    lay: &mut EditorLayout,
    out: &mut MultibandLayout,
) {
    let t = &TOKENS;
    let ys = lines(app, dev, b, tm);
    let tab_x = tm.max.x + mb::HANDLE_OVERHANG;
    // The clip cell over the well keeps its own place: a handle near 0 dB reaches up to it.
    let under_cell = (tm.min.y - mb::TM_CLIP_GAP).next_up();
    let hit = hits(x0, tab_x + mb::HANDLE_TAB[0], ys).map(|r| Rect::from_min_max(pos2(r.min.x, r.min.y.max(under_cell)), r.max));
    let right = x0 + mb::TM_VALUE_COLUMN;
    let labels = spread(ys);
    for w in [DOWN, UP] {
        let id = param(b, w);
        let Some(p) = dev.param(&id) else { continue };
        let now = dev.value(app, &id);
        let name = format!("{} {}", BANDS[b].1, THRESHOLDS[w].1);
        let (text, printed) = (label_text(now), format!("{} dB", label_text(now)));
        let entry = crate::device_editor::entry_text(p, now, app.ui.middle_c);
        let size = widgets::role_size(ui.painter(), &tokens::VALUE, &text);
        // As tall as two values are apart, so each takes its own presses.
        let label = Rect::from_x_y_ranges(
            right - size.x..=right,
            labels[w] - mb::HANDLE_VALUE_MIN_PITCH / 2.0..=labels[w] + mb::HANDLE_VALUE_MIN_PITCH / 2.0,
        );
        let tab = |y: f32| Rect::from_min_size(pos2(tab_x, y - mb::HANDLE_TAB[1] / 2.0), vec2(mb::HANDLE_TAB[0], mb::HANDLE_TAB[1]));
        let line = |y: f32, width: f32| Rect::from_min_max(pos2(tm.min.x - mb::HANDLE_OVERHANG, y - width / 2.0), pos2(tab_x, y + width / 2.0));
        let h = Handle {
            uid: dev.uid(),
            id: handle_id(dev.uid(), &id),
            axis: Axis::Y,
            at: ys[w],
            mark: line(ys[w], mb::HANDLE_WIDTH).union(tab(ys[w])),
            hit: hit[w],
            label,
            field: Rect::from_center_size(pos2(x0 + mb::TM_VALUE_COLUMN / 2.0, ys[w]), vec2(mb::TM_VALUE_COLUMN, 16.0)),
            name: &name,
            value: now,
            text: &printed,
            entry: &entry,
            fine: mb::HANDLE_FINE,
        };
        let got = handle::interact(app, ui, &h);
        let new = got.gesture.as_ref().and_then(|g| value(app, p, now, tm, g));
        finish(app, ui, dev, &id, &got.response, h.hit, new, lay);
        // Drawn where the stored value is after the gesture, so the handle is never a frame behind.
        let shown = new.unwrap_or(now);
        let y = hero::tm_y(tm, shown);
        let line = line(y, if got.active { mb::HANDLE_HOVER_WIDTH } else { mb::HANDLE_WIDTH });
        let painter = ui.painter();
        painter.rect_filled(line, 0.0, t.signal);
        painter.rect_filled(tab(y), mb::HANDLE_TAB_RADIUS, t.signal);
        chevron(ui, tab(y).center(), mb::HANDLE_MARK, w == DOWN, mb::HANDLE_MARK_STROKE, t.surface_inset);
        let mut drawn =
            HandleRecord { param: id.clone(), value: label_text(shown), line: r4(line), tab: r4(tab(y)), hit: r4(h.hit), ..Default::default() };
        if got.editing {
            out.typing = Some(h.id);
        } else {
            let width = widgets::role_size(painter, &tokens::VALUE, &drawn.value).x;
            let base = labels[w] + (y - ys[w]) + mb::HANDLE_VALUE_BASELINE;
            drawn.value_rect = r4(caps_pair::role_text_at_baseline(painter, &tokens::VALUE, &drawn.value, t.text, right - width, base));
        }
        // The zone's chevron, inside it from its own handle, where the zone is tall enough.
        let (room, inside) = if w == DOWN { (y - tm.min.y, -mb::ZONE_CHEVRON_INSET) } else { (tm.max.y - y, mb::ZONE_CHEVRON_INSET) };
        if room > mb::ZONE_CHEVRON_MIN {
            let c = pos2(tm.center().x, y + inside);
            chevron(ui, c, mb::ZONE_CHEVRON, w == DOWN, mb::ZONE_CHEVRON_STROKE, t.modulation);
            rec.chevrons[w] = Some([c.x, c.y]);
        }
        rec.handles.push(drawn);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nearer_line_takes_the_press_and_a_tie_goes_to_down_from_the_middle_up() {
        let took = |lines: [f32; 2], y: f32| hits(0.0, 82.0, lines).map(|r| r.contains(pos2(41.0, y)));
        assert_eq!(took([100.0, 160.0], 92.0), [true, false], "8 above the line");
        assert_eq!(took([100.0, 160.0], 91.9), [false, false], "further off: nothing");
        assert_eq!(took([100.0, 160.0], 130.0), [false, false], "between them, out of both reaches");
        assert_eq!(took([100.0, 106.0], 102.9), [true, false]);
        assert_eq!(took([100.0, 106.0], 103.0), [true, false], "exactly between: Down");
        assert_eq!(took([100.0, 106.0], 103.1), [false, true]);
        // Crossed: Up above Down, each still by its own line.
        assert_eq!(took([106.0, 100.0], 102.9), [false, true]);
        assert_eq!(took([106.0, 100.0], 103.0), [true, false], "exactly between: Down");
        // One value: the upper half and the line are Down, the lower half Up.
        assert_eq!([95.0, 100.0, 100.1, 105.0].map(|y| took([100.0, 100.0], y)), [[true, false], [true, false], [false, true], [false, true]]);
    }

    #[test]
    fn close_values_spread_about_their_midpoint_with_the_higher_handles_above() {
        assert_eq!(spread([100.0, 113.0]), [100.0, 113.0]);
        assert_eq!(spread([100.0, 104.0]), [95.5, 108.5]);
        assert_eq!(spread([104.0, 100.0]), [108.5, 95.5], "crossed: Up's value above");
        assert_eq!(spread([100.0, 100.0]), [93.5, 106.5], "equal: Down's above");
    }

    #[test]
    fn a_value_prints_one_decimal_with_the_minus_sign_and_no_negative_zero() {
        assert_eq!([-20.0, -0.04, 0.0, -60.0].map(label_text), ["\u{2212}20.0", "0.0", "0.0", "\u{2212}60.0"]);
    }
}
