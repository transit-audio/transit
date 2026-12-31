//! The hero panel (README, Multiband Dynamics: "Hero, one panel"), at the token widths: the label
//! row, the main column, then in signal order In, Low, a crossover gutter, Mid, a gutter, High and
//! Out (the rest). Below the design width the three band columns shrink together; the others keep
//! their widths.
//!
//! Top to bottom in the bands area: the frequency strip ([`strip`]) with its label row, its gap, then the band columns: the header row, the
//! meter group (the gain change meter beside the threshold meter; [`meters`] draws in both), the
//! ratio line and the shared knob row.

use super::meters::{self, GainRecord, LevelRecord, MeterState};
use super::strip;
use super::thresholds::{self, ThresholdRecord};
use super::{BANDS, Dev, MultibandLayout, WellRecord, knob_at, panel, power_button, section_label, solo_button};
use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::device_editor::child;
use crate::help::Id;
use crate::theme::TOKENS;
use crate::tokens::{self, multiband as mb};
use crate::widgets::{self, knob, r4};
use egui::{Align2, Color32, Rect, Stroke, StrokeKind, Ui, pos2};

/// A band column as last drawn.
#[derive(Debug, Clone, Default)]
pub struct BandRecord {
    /// `Low`, `Mid`, `High`.
    pub name: String,
    pub column: [f32; 4],
    /// The column's opacity (dimmed while a solo leaves the band out) and, inside it, that of the
    /// handles, the ratio line and Gain (dimmed while the band is off); each step is `alpha.disabledSection`, never two at once.
    pub opacity: f32,
    pub gain_opacity: f32,
    pub header: [f32; 4],
    pub name_rect: [f32; 4],
    /// The range between the band's used crossovers as printed (`20–90 Hz`) and where it sits
    /// (clipped before the solo button).
    pub range: String,
    pub range_rect: [f32; 4],
    pub solo: [f32; 4],
    pub power: [f32; 4],
    /// The meter group, the gain change well and the threshold well, and the threshold meter's clip
    /// cell.
    pub group: [f32; 4],
    pub gain_change: [f32; 4],
    /// What the gain change meter drew in its well, and its readouts.
    pub gain: GainRecord,
    pub threshold: [f32; 4],
    /// The threshold handles with their values and zones.
    pub thresholds: ThresholdRecord,
    /// The levels the threshold meter drew in its well.
    pub level: LevelRecord,
    pub clip: [f32; 4],
    /// The ratio line as printed, its box and its ink.
    pub ratios: (String, [f32; 4], Color32),
    /// The scale labels as printed and where they sit: the gain change meter's, the threshold
    /// meter's.
    pub gc_labels: Vec<(String, [f32; 4])>,
    pub tm_labels: Vec<(String, [f32; 4])>,
}

/// In or Out as last drawn: the header, the two wells, their clip cells and the scale labels.
#[derive(Debug, Clone, Default)]
pub struct IoRecord {
    /// `IN`, `OUT`.
    pub name: String,
    pub header: [f32; 4],
    pub wells: [[f32; 4]; 2],
    /// Each channel's level as drawn, and whether its clip cell is latched.
    pub levels: [Option<[f32; 4]>; 2],
    pub clipped: [bool; 2],
    pub clips: [[f32; 4]; 2],
    pub labels: Vec<(String, [f32; 4])>,
}

/// The bands area's top below the label row: the strip's plot and label row, and its gap.
pub const STRIP_H: f32 = tokens::frequency::strip::PLOT_HEIGHT + tokens::frequency::strip::LABEL_ROW;
/// The knob row's top below a band column's top: the meter group, the ratio line and the gap.
pub const KNOB_ROW: f32 = mb::METER_TOP + mb::GROUP_H + mb::RATIO_GAP + mb::RATIO_HEIGHT + mb::KNOB_ROW_GAP;

/// The hero's height: its padding, the label row, the strip, the band columns down to the knob
/// row, and an M knob's cell.
pub fn height() -> f32 {
    2.0 * tokens::layout::PANEL_PADDING[0] + mb::LABEL_ROW + mb::LABEL_ROW_GAP + STRIP_H + mb::STRIP_GAP + KNOB_ROW + knob::cell(knob::Size::M).y
}

/// The width of each band column inside an inner width `w`: the token's 226 while Out keeps its
/// width at the design width (68 inside the window's 1 px frame edge, which the token's 70 counts),
/// less below it, the three shrinking together.
pub fn band_width(w: f32) -> f32 {
    let out = mb::OUT - crate::device_window::edge().x;
    let fixed = mb::MAIN + mb::MAIN_GAP + mb::IO + 2.0 * mb::CROSSOVER + out;
    ((w - fixed) / 3.0).min(mb::BAND)
}

/// A dB value as a scale label: `0`, `+12`, `−12` (the minus sign U+2212).
pub fn scale_text(db: f32) -> String {
    if db > 0.0 {
        format!("+{db:.0}")
    } else if db < 0.0 {
        format!("\u{2212}{:.0}", -db)
    } else {
        "0".to_string()
    }
}

/// A frequency as a band edge prints it: the number and its unit (`90`, `Hz`; `2.5`, `kHz`): whole
/// hertz below 1 kHz, kilohertz with at most two decimals below 10 kHz and one from there, trailing
/// zeros dropped (`1.25 kHz`, `12.5 kHz`, `20 kHz`).
pub fn hz_parts(f: f32) -> (String, &'static str) {
    if f.round() >= 1000.0 {
        let k = f / 1000.0;
        let s = if k >= 9.995 { format!("{k:.1}") } else { format!("{k:.2}") };
        (s.trim_end_matches('0').trim_end_matches('.').to_string(), "kHz")
    } else {
        (format!("{f:.0}"), "Hz")
    }
}

/// A band's range between its edges: one unit when both share it (`20–90 Hz`, `2.5–20 kHz`), else
/// each with its own (`90 Hz–2.5 kHz`).
pub fn range_text(lo: f32, hi: f32) -> String {
    let ((a, ua), (b, ub)) = (hz_parts(lo), hz_parts(hi));
    if ua == ub { format!("{a}\u{2013}{b} {ub}") } else { format!("{a} {ua}\u{2013}{b} {ub}") }
}

/// Each band's edges from the used crossovers (ADR 0053 2.4, `used_crossovers`): 20 Hz, the used
/// Low · Mid, the used Mid · High, 20 kHz.
pub fn band_edges((f1, f2): (f32, f32)) -> [(f32, f32); 3] {
    let (lo, hi) = (tokens::frequency::axis::MIN_HZ, tokens::frequency::axis::MAX_HZ);
    [(lo, f1), (f1, f2), (f2, hi)]
}

/// A meter's well, before anything is drawn in it: `surface.inset`, 1 px `line.inset`, radius 1.5.
fn well(ui: &Ui, name: &str, r: Rect, out: &mut MultibandLayout) -> [f32; 4] {
    let t = &TOKENS;
    ui.painter().rect(r, mb::TM_RADIUS, t.surface_inset, Stroke::new(1.0, t.line_inset), StrokeKind::Inside);
    out.wells.push(WellRecord { name: name.to_string(), rect: r4(r), fills: 0 });
    r4(r)
}

/// A scale label (`readout.axis`; `0` in `text`) with `align` at `at`; returns it and its rect.
fn scale_label(ui: &Ui, db: f32, align: Align2, at: egui::Pos2) -> (String, [f32; 4]) {
    let t = &TOKENS;
    let text = scale_text(db);
    let ink = if db == 0.0 { t.text } else { t.text_faint };
    let r = widgets::role_text(ui.painter(), &tokens::READOUT_AXIS, &text, ink, align, at);
    (text, r4(r))
}

/// The y of `db` on the threshold meter's scale (−60 at the well's bottom, 0 at its top).
pub(super) fn tm_y(well: Rect, db: f32) -> f32 {
    let [lo, hi] = mb::TM_RANGE_DB;
    well.max.y - (db - lo) / (hi - lo) * well.height()
}

/// The y of `db` on the gain change meter's scale (±24 about the center).
pub(super) fn gc_y(well: Rect, db: f32) -> f32 {
    well.center().y - db / mb::GC_RANGE_DB * well.height() / 2.0
}

/// A 1 px line across `x0..x1` at `y`, on a whole pixel.
fn hline(ui: &Ui, x0: f32, x1: f32, y: f32, color: Color32) {
    let y = ui.painter().round_to_pixel_center(y);
    ui.painter().line_segment([pos2(x0, y), pos2(x1, y)], Stroke::new(1.0, color));
}

/// The opacities of band `b`'s column and of its settings in it (README, States): the column dims
/// while a solo leaves the band out, the settings of a band that is off (its handles, ratio line and
/// Gain, not its levels) dim where the column does not, and
/// neither does while the bypassed device dims the whole panel.
fn dims(app: &StudioApp, dev: Dev, bypassed: bool, b: usize) -> (f32, f32) {
    let on = |b: usize, what: &str| dev.on(app, &format!("{}_{what}", BANDS[b].0));
    let dim = |yes: bool| if yes { tokens::alpha::DISABLED_SECTION } else { 1.0 };
    let left_out = !on(b, "solo") && (0..BANDS.len()).any(|other| on(other, "solo"));
    (dim(left_out && !bypassed), dim(!on(b, "on") && !left_out && !bypassed))
}

/// One band column at `col` (`band_top` is its header's top, `knob_top` the shared knob row's).
#[allow(clippy::too_many_arguments)]
fn band(
    app: &mut StudioApp,
    ui: &mut Ui,
    dev: Dev,
    st: &MeterState,
    b: usize,
    edges: (f32, f32),
    col: Rect,
    knob_top: f32,
    lay: &mut EditorLayout,
    out: &mut MultibandLayout,
) {
    let t = &TOKENS;
    let (id, name) = BANDS[b];
    let (opacity, gain_opacity) = dims(app, dev, st.bypassed, b);
    let mut rec = BandRecord { name: name.to_string(), column: r4(col), opacity, gain_opacity, ..Default::default() };
    let ui = &mut child(ui, col);
    ui.multiply_opacity(opacity);
    // The header: name, range, then solo and power right-aligned.
    let header = Rect::from_min_size(col.min, egui::vec2(col.width(), mb::HEADER));
    rec.header = r4(header);
    let cy = header.center().y;
    let nr = section_label(ui, pos2(col.min.x, cy), Align2::LEFT_CENTER, name);
    rec.name_rect = r4(nr);
    let power = Rect::from_min_size(pos2(col.max.x - mb::POWER, cy - mb::POWER / 2.0), egui::vec2(mb::POWER, mb::POWER));
    let solo = Rect::from_min_size(pos2(power.min.x - mb::HEADER_GAP - mb::SOLO, cy - mb::SOLO / 2.0), egui::vec2(mb::SOLO, mb::SOLO));
    rec.range = range_text(edges.0, edges.1);
    let rx = nr.max.x + mb::HEADER_GAP;
    let room = Rect::from_x_y_ranges(rx..=solo.min.x - mb::HEADER_GAP, header.y_range());
    let clip = ui.painter().with_clip_rect(room.intersect(ui.painter().clip_rect()));
    let rr = widgets::role_text(&clip, &tokens::READOUT_DISPLAY, &rec.range, t.text_faint, Align2::LEFT_CENTER, pos2(rx, cy));
    rec.range_rect = r4(rr);
    solo_button(app, ui, dev, &format!("{id}_solo"), solo, lay, out);
    power_button(app, ui, dev, &format!("{id}_on"), power, lay, out);
    (rec.solo, rec.power) = (r4(solo), r4(power));
    // The meter group, centered in the column.
    let gx = col.center().x - mb::GROUP_W / 2.0;
    let gy = col.min.y + mb::METER_TOP;
    rec.group = [gx, gy, gx + mb::GROUP_W, gy + mb::GROUP_H];
    let (wt, wb) = (gy + mb::WELL_TOP, gy + mb::WELL_TOP + mb::METER_HEIGHT);
    // The gain change meter: the well, the grid at ±12, the gain change, the center line, the labels.
    let gcx = gx + mb::GC_READOUT_COLUMN + mb::GC_LABEL_COLUMN;
    let gc = Rect::from_min_max(pos2(gcx, wt), pos2(gcx + mb::GC_WIDTH, wb));
    rec.gain_change = well(ui, &format!("{id}.gain_change"), gc, out);
    for db in mb::GC_GRID_DB {
        hline(ui, gc.min.x + 1.0, gc.max.x - 1.0, gc_y(gc, db), t.line_inset);
    }
    let on = dev.on(app, &format!("{id}_on"));
    rec.gain = meters::gain_change(ui, st, b, on, gc, gx + mb::GC_READOUT_COLUMN - mb::GC_READOUT_GAP, out);
    meters::describe(ui, dev, &format!("{id}.gain_change"), gc, Id::MultibandGainChange, meters::gain_label(name, &rec.gain));
    let ov = mb::GC_CENTER_OVERHANG;
    hline(ui, gc.min.x - ov, gc.max.x + ov, gc.center().y, t.line_strong);
    for db in mb::GC_LABELS {
        rec.gc_labels.push(scale_label(ui, db, Align2::RIGHT_CENTER, pos2(gc.min.x - mb::GC_LABEL_GAP, gc_y(gc, db))));
    }
    // The threshold meter: the well, its grid, the zones, the levels, the handles, the clip cell, the
    // scale.
    let tx = gx + mb::GC_READOUT_COLUMN + mb::GC_LABEL_COLUMN + mb::GC_WIDTH + mb::GC_CENTER_OVERHANG + mb::GC_GAP_TO_THRESHOLD;
    let wx = tx + mb::TM_VALUE_COLUMN + mb::TM_VALUE_GAP;
    let tm = Rect::from_min_max(pos2(wx, wt), pos2(wx + mb::TM_WIDTH, wb));
    rec.threshold = well(ui, &format!("{id}.threshold"), tm, out);
    for db in mb::TM_GRID {
        hline(ui, tm.min.x + 1.0, tm.max.x - 1.0, tm_y(tm, db), t.line_inset);
    }
    // What a band that is off dims in its column: its settings, not its levels.
    let faded = &mut child(ui, col);
    faded.multiply_opacity(gain_opacity);
    rec.thresholds = thresholds::zones(app, faded, dev, b, tm);
    rec.level = meters::band_level(ui, st, b, tm, out);
    let ct = gy + mb::CLIP_TOP;
    let cell = Rect::from_min_max(pos2(tm.min.x, ct), pos2(tm.max.x, ct + mb::TM_CLIP_CELL));
    rec.clip = r4(cell);
    meters::describe(ui, dev, &format!("{id}.level"), tm.union(cell), Id::MultibandBandLevel, format!("{name} level"));
    thresholds::handles(app, faded, dev, b, tx, tm, &mut rec.thresholds, lay, out);
    // After the handles: its own rect wins over a handle's reach.
    if meters::clip_cell(ui, dev, id, cell, st.clip[b]) {
        meters::update(app, dev, |st| st.clip[b] = false);
    }
    let sx = tm.max.x + mb::TM_SCALE_GAP;
    for db in mb::TM_LABELS {
        rec.tm_labels.push(scale_label(ui, db, Align2::LEFT_CENTER, pos2(sx, tm_y(tm, db))));
    }
    rec.ratios = ratio_line(app, faded, dev, b, pos2(col.center().x, gy + mb::GROUP_H + mb::RATIO_GAP));
    // The band's Gain on the knob row.
    ui.multiply_opacity(gain_opacity);
    knob_at(app, ui, dev, &format!("{id}_gain"), "Gain", knob::Size::M, col.center().x, knob_top, lay, out);
    out.bands.push(rec);
}

/// Band `b`'s ratios as their knobs print them, centered on `top`: a button that opens Band detail,
/// where the knobs are, or keeps it open.
fn ratio_line(app: &mut StudioApp, ui: &Ui, dev: Dev, b: usize, top: egui::Pos2) -> (String, [f32; 4], Color32) {
    let (id, name) = BANDS[b];
    let [down, up] = ["ratio_down", "ratio_up"].map(|f| dev.text(app, &format!("{id}_{f}")));
    let text = format!("\u{2193} {down} \u{b7} \u{2191} {up}");
    let w = widgets::role_size(ui.painter(), &tokens::READOUT_DISPLAY, &text).x;
    let r = Rect::from_min_size(pos2(top.x - w / 2.0, top.y), egui::vec2(w, mb::RATIO_HEIGHT));
    let resp = ui.interact(r, egui::Id::new(("multiband_ratios", dev.uid(), id)), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("{name} ratios: down {down}, up {up}. Open Band detail")));
    crate::help::hover(ui, &resp, Id::MultibandRatios);
    if resp.clicked() {
        super::detail::set_open(app, true);
    }
    let ink = if resp.hovered() { TOKENS.text_muted } else { TOKENS.text_faint };
    widgets::role_text(ui.painter(), &tokens::READOUT_DISPLAY, &text, ink, Align2::CENTER_CENTER, r.center());
    (text, r4(r), ink)
}

/// In (`left` true) or Out at `col`: the header, the stereo pair of wells with their clip cells and
/// the scale on the outside, the total gain change under Out's, and the Input or Output knob on the
/// knob row.
#[allow(clippy::too_many_arguments)]
fn io(
    app: &mut StudioApp,
    ui: &mut Ui,
    dev: Dev,
    st: &MeterState,
    left: bool,
    col: Rect,
    knob_top: f32,
    lay: &mut EditorLayout,
    out: &mut MultibandLayout,
) {
    let (name, param, label) = if left { ("In", "input", "Input") } else { ("Out", "output", "Output") };
    let end = usize::from(!left);
    let mut rec = IoRecord { name: name.to_uppercase(), ..Default::default() };
    let header = Rect::from_min_size(col.min, egui::vec2(col.width(), mb::HEADER));
    rec.header = r4(section_label(ui, header.center(), Align2::CENTER_CENTER, name));
    let pair = 2.0 * mb::IO_WIDTH + mb::IO_GAP;
    let bx = col.center().x - (pair + mb::IO_LABEL_COLUMN) / 2.0;
    let px = if left { bx + mb::IO_LABEL_COLUMN } else { bx };
    let gy = col.min.y + mb::METER_TOP;
    let (wt, wb) = (gy + mb::IO_TOP, gy + mb::IO_TOP + mb::METER_HEIGHT);
    for c in 0..2 {
        let x = px + c as f32 * (mb::IO_WIDTH + mb::IO_GAP);
        let w = Rect::from_min_max(pos2(x, wt), pos2(x + mb::IO_WIDTH, wb));
        rec.wells[c] = well(ui, &format!("{}.{c}", name.to_lowercase()), w, out);
        meters::describe(ui, dev, &format!("{name}.level.{c}"), w, Id::MultibandIoLevel, format!("{label} level"));
        rec.levels[c] = meters::io_level(ui, st, end, c, w, out);
        let ct = gy + mb::CLIP_TOP;
        let cell = Rect::from_min_max(pos2(x, ct), pos2(x + mb::IO_WIDTH, ct + mb::TM_CLIP_CELL));
        (rec.clips[c], rec.clipped[c]) = (r4(cell), st.io_clip[end][c]);
        if meters::clip_cell(ui, dev, &format!("{name}.{c}"), cell, st.io_clip[end][c]) {
            meters::update(app, dev, |st| st.io_clip[end][c] = false);
        }
    }
    let probe = Rect::from_min_max(pos2(px, wt), pos2(px + pair, wb));
    for db in mb::TM_LABELS {
        let (align, x) = if left { (Align2::RIGHT_CENTER, px - mb::IO_GAP) } else { (Align2::LEFT_CENTER, px + pair + mb::IO_GAP) };
        rec.labels.push(scale_label(ui, db, align, pos2(x, tm_y(probe, db))));
    }
    if !left {
        let y = gy + mb::GROUP_H + mb::TOTAL_GAP;
        let row = Rect::from_x_y_ranges(col.x_range(), y..=y + mb::TOTAL_HEIGHT);
        out.total = meters::total_gain(ui, st, row);
        if let Some((text, _)) = &out.total {
            meters::describe(ui, dev, "total", row, Id::MultibandTotalGain, format!("Total gain change: {text}"));
        }
    }
    knob_at(app, ui, dev, param, label, knob::Size::M, col.center().x, knob_top, lay, out);
    out.io.push(rec);
}

/// The neutral hint (#816; ADR 0053 amendment 2026-12-13, M1): while the device applies no dynamics and
/// raising Depth would ([`transit_dsp::plugins::multiband::raise_depth_applies`]), the label row says so
/// `neutralHint.gap` after `BANDS` (`label.caption`, `text.faint`, left-aligned on the label row's
/// center line; the row's right end stays the meters' `PEAK · AVG`), with Depth's help entry. Gone
/// once processing is requested or raising Depth would do nothing, and while the insert is bypassed
/// (a bypassed device shows nothing that invites action on its dynamics).
fn neutral_hint(app: &StudioApp, ui: &Ui, dev: Dev, left: egui::Pos2, out: &mut MultibandLayout) {
    if dev.ins.bypass || !transit_dsp::plugins::multiband::raise_depth_applies(|id| dev.value(app, id)) {
        return;
    }
    let r = widgets::role_text(ui.painter(), &tokens::LABEL_CAPTION, mb::NEUTRAL_HINT, TOKENS.text_faint, Align2::LEFT_CENTER, left);
    let resp = ui.interact(r, egui::Id::new(("multiband_neutral_hint", dev.uid())), egui::Sense::hover());
    crate::help::hover(ui, &resp, crate::help::Id::MultibandDepth);
    out.neutral_hint = Some((mb::NEUTRAL_HINT.to_string(), r4(r)));
}

/// Draws the hero panel into `rect`.
pub(crate) fn show(app: &mut StudioApp, ui: &mut Ui, dev: Dev, rect: Rect, lay: &mut EditorLayout, out: &mut MultibandLayout) {
    let inner = panel(ui, rect);
    out.hero = r4(rect);
    let st = meters::state(app, dev);
    out.meters_read = st.read;
    let x0 = inner.min.x;
    let label_cy = inner.min.y + mb::LABEL_ROW / 2.0;
    let body_top = inner.min.y + mb::LABEL_ROW + mb::LABEL_ROW_GAP;
    // The columns.
    let bw = band_width(inner.width());
    let main = Rect::from_x_y_ranges(x0..=x0 + mb::MAIN, body_top..=inner.max.y);
    let in_x = main.max.x + mb::MAIN_GAP;
    let mut x = in_x;
    let mut next = |w: f32| {
        let r = Rect::from_x_y_ranges(x..=x + w, body_top..=inner.max.y);
        x += w;
        r
    };
    let in_col = next(mb::IO);
    let bands = [next(bw), next(mb::CROSSOVER), next(bw), next(mb::CROSSOVER), next(bw)];
    let out_col = Rect::from_x_y_ranges(x..=inner.max.x, body_top..=inner.max.y);
    for (name, r) in [
        ("main", main),
        ("in", in_col),
        ("low", bands[0]),
        ("gutter.0", bands[1]),
        ("mid", bands[2]),
        ("gutter.1", bands[3]),
        ("high", bands[4]),
        ("out", out_col),
    ] {
        out.columns.push((name.to_string(), r4(r)));
    }
    // The label row.
    let ml = section_label(ui, pos2(x0, label_cy), Align2::LEFT_CENTER, "Main");
    out.labels.push(("MAIN".to_string(), r4(ml)));
    let bl = section_label(ui, pos2(in_x, label_cy), Align2::LEFT_CENTER, "Bands");
    out.labels.push(("BANDS".to_string(), r4(bl)));
    neutral_hint(app, ui, dev, pos2(bl.max.x + mb::NEUTRAL_HINT_GAP, label_cy), out);
    meters::choice(app, ui, dev, &st, inner.max.x, label_cy, out);
    // The band columns start under the strip; In and Out level with them.
    let band_top = body_top + STRIP_H + mb::STRIP_GAP;
    let knob_top = band_top + KNOB_ROW;
    let below = |r: Rect| Rect::from_x_y_ranges(r.x_range(), band_top..=inner.max.y);
    // The main column: Depth (L) and Time (M) bottom-aligned on the first row, Downward and Upward
    // on the knob row.
    let slot = |i: f32| x0 + i * (mb::MAIN_SLOT + mb::MAIN_SLOT_GAP) + mb::MAIN_SLOT / 2.0;
    let row1 = body_top + mb::MAIN_FIRST_ROW_TOP;
    let (l, m) = (knob::cell(knob::Size::L).y, knob::cell(knob::Size::M).y);
    knob_at(app, ui, dev, "depth", "Depth", knob::Size::L, slot(0.0), row1, lay, out);
    knob_at(app, ui, dev, "time", "Time", knob::Size::M, slot(1.0), row1 + l - m, lay, out);
    knob_at(app, ui, dev, "downward", "Downward", knob::Size::M, slot(0.0), knob_top, lay, out);
    knob_at(app, ui, dev, "upward", "Upward", knob::Size::M, slot(1.0), knob_top, lay, out);
    // The frequency strip: its handles come after the main column in the focus order.
    let plot = Rect::from_x_y_ranges(bands[0].min.x..=bands[4].max.x, body_top..=body_top + tokens::frequency::strip::PLOT_HEIGHT);
    let used = strip::show(app, ui, dev, plot, [0, 1, 2].map(|b| dims(app, dev, st.bypassed, b).0), lay, out);
    io(app, ui, dev, &st, true, below(in_col), knob_top, lay, out);
    for (i, edges) in band_edges(used).into_iter().enumerate() {
        band(app, ui, dev, &st, i, edges, below(bands[2 * i]), knob_top, lay, out);
    }
    io(app, ui, dev, &st, false, below(out_col), knob_top, lay, out);
    // The gutters' dividers: from the band headers' top to 4 above the panel's inner bottom.
    for g in [bands[1], bands[3]] {
        let dx = ui.painter().round_to_pixel_center(g.center().x);
        let (y0, y1) = (band_top, inner.max.y - mb::DIVIDER_BOTTOM_INSET);
        ui.painter().line_segment([pos2(dx, y0), pos2(dx, y1)], Stroke::new(1.0, TOKENS.line));
        out.dividers.push([dx - 0.5, y0, dx + 0.5, y1]);
    }
    lay.level = out.title.readout.clone();
}
