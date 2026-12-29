//! The panel's meters (README, Multiband Dynamics: "Gain change meter", "What each meter reads, and
//! how often", "Who owns the meter state"; ADR 0053 decision 6 and slice 4).
//!
//! One [`MeterState`] per insert, held with the device windows' memory
//! ([`crate::device_editor::window::State::band_meters`]) while its window is open. [`step`] runs once
//! per frame before the window is drawn: it takes the largest
//! values since the last frame from the insert's scope tap (the read clears them), steps every
//! displayed value and hold, and asks for the next frame while any meter draws something. The drawing
//! only reads the state.
//!
//! Bypassed, by the user or by Low Latency, the state is reset and the cells are not read, so every
//! meter is empty at once (ADR 0053 6.5). Collapsed to its bar the window shows no meter: nothing is
//! read or stepped, and only the clip latches are kept. The first read after a bypass, after the
//! window opens or after it expands is thrown away: the cells may hold maxima from before.

use super::{BANDS, Dev, MultibandLayout, hero};
use crate::StudioApp;
use crate::theme::TOKENS;
use crate::tokens::{self, multiband as mb};
use crate::widgets::fader::FLOOR_DB;
use crate::widgets::level_meter::{Ballistics, meter_step};
use crate::widgets::{self, r4, segmented};
use egui::{Align2, Color32, Rect, Ui, pos2, vec2};
use transit_dsp::BandMeters;

/// A displayed value this close to its target (dB) lands on it, so a meter comes to rest: a
/// hundredth of a dB is under a thirtieth of a point on either scale.
const SETTLED_DB: f32 = 0.01;

/// One displayed value in both ballistics: the bottom of the scale it is drawn on, at or under which
/// nothing draws, what it shows now as PEAK and as AVG, and its held extreme (PEAK's).
#[derive(Debug, Clone, Copy)]
pub struct Reading {
    bottom: f32,
    pub shown: f32,
    pub average: f32,
    pub held: f32,
    held_ms: f32,
}

impl Reading {
    /// Silent: at `silence`, on a scale from `bottom` up.
    const fn silent(silence: f32, bottom: f32) -> Reading {
        Reading { bottom, shown: silence, average: silence, held: silence, held_ms: 0.0 }
    }

    /// One frame of `dt` seconds toward `target`: the peak fall-off, the average, and the hold at the highest
    /// displayed value for `hold_ms`, after which it falls with the value.
    fn step(&mut self, target: f32, dt: f32, hold_ms: f32) {
        let toward = |from: f32, ballistics: Ballistics| {
            let v = meter_step(from, target, dt, ballistics);
            if (v - target).abs() < SETTLED_DB { target } else { v }
        };
        self.shown = toward(self.shown, Ballistics::PEAK_FALLOFF);
        self.average = toward(self.average, Ballistics::VU);
        self.held_ms += dt * 1000.0;
        if self.shown >= self.held {
            (self.held, self.held_ms) = (self.shown, 0.0);
        } else if self.held_ms >= hold_ms {
            self.held = self.shown;
        }
    }

    /// Whether it draws anything. Under its scale it may still change (a noise floor), unseen.
    fn drawn(&self) -> bool {
        self.shown > self.bottom || self.average > self.bottom || self.held > self.bottom
    }
}

/// The meters of one insert between frames.
#[derive(Debug, Clone, Copy)]
pub struct MeterState {
    /// The frame last stepped: a second pass of the same frame steps nothing.
    frame: Option<u64>,
    /// The cells have been read since the window opened or the bypass ended.
    primed: bool,
    /// The window draws AVG (the choice `PEAK · AVG`): the state of the open panel, not saved.
    pub avg: bool,
    /// The cells were read this frame.
    pub read: bool,
    /// The insert is bypassed, by the user or by Low Latency.
    pub bypassed: bool,
    /// Per band: the boost and the reduction in dB, each 0 or more.
    pub gain: [[Reading; 2]; 3],
    /// Per band: the input and the output level in dBFS.
    pub level: [[Reading; 2]; 3],
    /// Per band: its output has passed 0 dBFS since its clip cell was last cleared.
    pub clip: [bool; 3],
    /// The device's input and output, each left and right, in dBFS, and their latches.
    pub io: [[Reading; 2]; 2],
    pub io_clip: [[bool; 2]; 2],
    /// The total gain change in dB, smoothed; `None` while In is too quiet to compare.
    pub total: Option<f32>,
}

impl Default for MeterState {
    fn default() -> MeterState {
        MeterState {
            frame: None,
            primed: false,
            avg: false,
            read: false,
            bypassed: false,
            gain: [[Reading::silent(0.0, 0.0); 2]; 3],
            level: [[Reading::silent(FLOOR_DB, mb::TM_RANGE_DB[0]); 2]; 3],
            clip: [false; 3],
            io: [[Reading::silent(FLOOR_DB, mb::TM_RANGE_DB[0]); 2]; 2],
            io_clip: [[false; 2]; 2],
            total: None,
        }
    }
}

impl MeterState {
    /// Every meter empty (the device is bypassed).
    fn reset(&mut self) {
        *self = MeterState { frame: self.frame, avg: self.avg, bypassed: true, ..MeterState::default() };
    }

    /// Every meter silent and every latch kept (the window is collapsed).
    fn rest(&mut self) {
        *self = MeterState { frame: self.frame, avg: self.avg, clip: self.clip, io_clip: self.io_clip, ..MeterState::default() };
    }

    /// One frame of `dt` seconds toward the values `m`.
    fn advance(&mut self, m: &BandMeters, dt: f32) {
        for (gain, [boost, reduction, ..]) in self.gain.iter_mut().zip(m.bands) {
            gain[0].step(boost, dt, mb::GC_HOLD_MS);
            gain[1].step(reduction, dt, mb::GC_HOLD_MS);
        }
        for ((level, clip), [_, _, peaks @ ..]) in self.level.iter_mut().zip(&mut self.clip).zip(m.bands) {
            for (l, peak) in level.iter_mut().zip(peaks) {
                l.step(dbfs(peak), dt, mb::TM_HOLD_MS);
            }
            *clip |= peaks[1] > 1.0;
        }
        for ((level, clip), peaks) in self.io.iter_mut().zip(&mut self.io_clip).zip(m.io) {
            for ((l, c), peak) in level.iter_mut().zip(clip).zip(peaks) {
                l.step(dbfs(peak), dt, mb::TM_HOLD_MS);
                *c |= peak > 1.0;
            }
        }
        // The loudest displayed Out channel against the loudest displayed In channel, whichever
        // sides they are on: how much louder the device made the signal as a whole.
        let [input, output] = self.io.map(|side| self.now(side[0]).max(self.now(side[1])));
        self.total = (input >= mb::TOTAL_HIDE_BELOW_DB).then(|| {
            let now = output - input;
            self.total.map_or(now, |was| now + (was - now) * (-dt * 1000.0 / mb::TOTAL_SMOOTHING_MS).exp())
        });
    }

    /// What `r` shows in the chosen ballistics.
    fn now(&self, r: Reading) -> f32 {
        if self.avg { r.average } else { r.shown }
    }

    /// `r`'s hold line's value: PEAK's alone, AVG hides the holds.
    fn hold(&self, r: Reading) -> Option<f32> {
        (!self.avg && r.held > r.bottom).then_some(r.held)
    }

    /// Whether any meter shows something.
    fn moving(&self) -> bool {
        self.gain.iter().chain(&self.level).chain(&self.io).flatten().any(Reading::drawn)
    }
}

/// A linear peak in dBFS, silence at the meters' floor.
fn dbfs(peak: f32) -> f32 {
    if peak > 0.0 { (20.0 * peak.log10()).max(FLOOR_DB) } else { FLOOR_DB }
}

/// Steps the meters of the device `dev` once for this frame.
pub(crate) fn step(app: &mut StudioApp, ctx: &egui::Context, dev: Dev) {
    let (frame, dt) = (ctx.cumulative_frame_nr(), ctx.input(|i| i.stable_dt).clamp(0.0, 0.1));
    let uid = dev.uid();
    if app.builtin_editor.devices.band_meters.get(&uid).is_some_and(|s| s.frame == Some(frame)) {
        return;
    }
    let bypassed = dev.ins.bypass || app.mode_bypassed(uid);
    let collapsed = app.builtin_editor.devices.collapsed.contains(&uid);
    let hub = if bypassed || collapsed { None } else { app.scope_hub() };
    let taken = hub.and_then(|h| h.band_meters(dev.key.0, crate::scope_strip::hub_uid(dev.key, dev.ins)));
    let st = app.builtin_editor.devices.band_meters.entry(uid).or_default();
    st.frame = Some(frame);
    if bypassed {
        st.reset();
        return;
    }
    if collapsed {
        st.rest();
        return;
    }
    (st.bypassed, st.read) = (false, taken.is_some());
    let values = taken.filter(|_| st.primed).unwrap_or_default();
    st.primed |= st.read;
    st.advance(&values, dt);
    if st.moving() {
        ctx.request_repaint();
    }
}

/// The meters of `dev` as this frame shows them.
pub(crate) fn state(app: &StudioApp, dev: Dev) -> MeterState {
    app.builtin_editor.devices.band_meters.get(&dev.uid()).copied().unwrap_or_default()
}

/// Changes the kept state of `dev`'s meters.
pub(crate) fn update(app: &mut StudioApp, dev: Dev, change: impl FnOnce(&mut MeterState)) {
    if let Some(st) = app.builtin_editor.devices.band_meters.get_mut(&dev.uid()) {
        change(st);
    }
}

/// A gain change meter's drawing: `[boost, reduction]` each, `None` where nothing is drawn.
#[derive(Debug, Clone, Default)]
pub struct GainRecord {
    pub fills: [Option<[f32; 4]>; 2],
    pub holds: [Option<[f32; 4]>; 2],
    /// The caps of readings past the range.
    pub caps: [Option<[f32; 4]>; 2],
    /// The readouts as printed and where they sit: boost and reduction, or one `off`.
    pub readouts: Vec<(String, [f32; 4])>,
}

/// Fills `r` square with `color` and returns it as recorded.
fn fill(ui: &Ui, r: Rect, color: Color32) -> Option<[f32; 4]> {
    ui.painter().rect_filled(r, 0.0, color);
    Some(r4(r))
}

/// A held reading's line, `h` tall at `y`, across `inner` and kept inside it.
fn hold_line(ui: &Ui, inner: Rect, y: f32, h: f32, color: Color32) -> Option<[f32; 4]> {
    let y = y.clamp(inner.min.y + h / 2.0, inner.max.y - h / 2.0);
    fill(ui, Rect::from_x_y_ranges(inner.x_range(), y - h / 2.0..=y + h / 2.0), color)
}

/// `db` with `sign` before it, one decimal; `None` when it prints as zero.
fn signed(db: f32, sign: char) -> Option<String> {
    let n = format!("{db:.1}");
    (n != "0.0").then(|| format!("{sign}{n}"))
}

/// The signs of the readouts: a boost and a reduction (U+2212).
const SIGNS: [char; 2] = ['+', '\u{2212}'];

/// Band `b`'s gain change in its `well`, over the grid and under the center line: the boost up
/// from the center and the reduction down from it, 1 px inside the well, each with its hold and,
/// past the range, its cap; the readouts right-aligned at `right`. `on`: the band runs; off, only
/// the center line shows and the readout is one `off`.
pub(crate) fn gain_change(ui: &Ui, st: &MeterState, b: usize, on: bool, well: Rect, right: f32, out: &mut MultibandLayout) -> GainRecord {
    let t = &TOKENS;
    let mut rec = GainRecord::default();
    let mut readout = |text: String, ink: Color32, y: f32| {
        let r = widgets::role_text(ui.painter(), &tokens::VALUE, &text, ink, Align2::RIGHT_CENTER, pos2(right, y));
        rec.readouts.push((text, r4(r)));
    };
    if !on {
        readout("off".to_string(), t.text_faint, well.center().y);
        return rec;
    }
    let readout_y = [well.min.y + well.height() / 4.0, well.max.y - well.height() / 4.0];
    let inner = well.shrink(1.0);
    for half in 0..2 {
        let v = st.gain[b][half];
        let (now, hold) = (st.now(v), st.hold(v));
        // PEAK prints the held value; AVG has no hold and prints what its bar shows.
        match signed(hold.unwrap_or(now), SIGNS[half]) {
            _ if st.bypassed => readout("\u{2013}".to_string(), t.text_faint, readout_y[half]),
            Some(text) => readout(text, t.text, readout_y[half]),
            None => readout("0.0".to_string(), t.text_faint, readout_y[half]),
        }
        let y = |db: f32| hero::gc_y(well, if half == 0 { db } else { -db }).clamp(inner.min.y, inner.max.y);
        if now > 0.0 {
            rec.fills[half] = fill(ui, Rect::from_two_pos(pos2(inner.min.x, well.center().y), pos2(inner.max.x, y(now))), t.modulation);
        }
        if let Some(held) = hold {
            rec.holds[half] = hold_line(ui, inner, y(held), mb::GC_HOLD_HEIGHT, t.text.gamma_multiply(mb::GC_HOLD_ALPHA));
        }
        if now > mb::GC_RANGE_DB {
            rec.caps[half] = hold_line(ui, inner, y(now), mb::GC_OVER_RANGE_HEIGHT, t.text);
        }
    }
    count(out, &format!("{}.gain_change", BANDS[b].0), &rec.fills);
    rec
}

/// A threshold meter's levels as drawn, `None` where nothing is.
#[derive(Debug, Clone, Default)]
pub struct LevelRecord {
    pub input: Option<[f32; 4]>,
    pub output: Option<[f32; 4]>,
    /// The output's hold line.
    pub hold: Option<[f32; 4]>,
    /// The clip cell is latched.
    pub clip: bool,
}

/// The span of `inner`, `width` wide about its center, from its bottom up to `db` on the threshold
/// meter's scale of `well`; `None` at or under the scale's bottom.
fn level_span(well: Rect, width: f32, db: f32) -> Option<Rect> {
    let inner = well.shrink(1.0);
    let top = hero::tm_y(well, db).max(inner.min.y);
    (top < inner.max.y).then(|| Rect::from_min_max(pos2(well.center().x - width / 2.0, top), pos2(well.center().x + width / 2.0, inner.max.y)))
}

/// Band `b`'s levels in its threshold meter's `well`, over the grid: the input as a ghost area
/// across the well, the output as a bar in it, and the output's hold line. A level at or above
/// 0 dBFS fills to the top.
pub(crate) fn band_level(ui: &Ui, st: &MeterState, b: usize, well: Rect, out: &mut MultibandLayout) -> LevelRecord {
    let t = &TOKENS;
    let inner = well.shrink(1.0);
    let [input, output] = st.level[b];
    let ghost = t.ink_ghost.gamma_multiply(mb::TM_INPUT_ALPHA);
    let rec = LevelRecord {
        input: level_span(well, inner.width(), st.now(input)).and_then(|r| fill(ui, r, ghost)),
        output: level_span(well, mb::TM_OUTPUT_WIDTH, st.now(output)).and_then(|r| fill(ui, r, t.meter_ok)),
        hold: st
            .hold(output)
            .and_then(|db| level_span(well, inner.width(), db))
            .and_then(|r| hold_line(ui, inner, r.min.y, mb::TM_HOLD_HEIGHT, t.text)),
        clip: st.clip[b],
    };
    count(out, &format!("{}.threshold", BANDS[b].0), &[rec.input, rec.output]);
    rec
}

/// One channel of In (`end` 0) or Out (1) in its `well`: the level as a solid bar across the well
/// (the meters show peaks only, and no hold: `ioMeter` names none).
pub(crate) fn io_level(ui: &Ui, st: &MeterState, end: usize, channel: usize, well: Rect, out: &mut MultibandLayout) -> Option<[f32; 4]> {
    let r = level_span(well, well.width() - 2.0, st.now(st.io[end][channel])).and_then(|r| fill(ui, r, TOKENS.meter_ok));
    count(out, &format!("{}.{channel}", ["in", "out"][end]), &[r]);
    r
}

/// The total gain change readout (`Δ +2.1 dB`, the number signed with one decimal) centered in the
/// row `r`; nothing while there is none.
pub(crate) fn total_gain(ui: &Ui, st: &MeterState, r: Rect) -> Option<(String, [f32; 4])> {
    let (t, p) = (&TOKENS, ui.painter());
    let total = st.total?;
    let number = signed(total.abs(), SIGNS[usize::from(total < 0.0)]).unwrap_or_else(|| "0.0".to_string()) + " dB";
    let delta = "\u{394} ";
    let w = widgets::role_size(p, &tokens::LABEL_CAPTION, delta).x;
    let left = r.center().x - (w + widgets::role_size(p, &tokens::VALUE, &number).x) / 2.0;
    let d = widgets::role_text(p, &tokens::LABEL_CAPTION, delta, t.text_faint, Align2::LEFT_CENTER, pos2(left, r.center().y));
    let n = widgets::role_text(p, &tokens::VALUE, &number, t.text, Align2::LEFT_CENTER, pos2(left + w, r.center().y));
    Some((format!("{delta}{number}"), r4(d.union(n))))
}

/// A meter's hover over `r`: its help entry `help` and its accessible name `label`. It takes no
/// click.
pub(crate) fn describe(ui: &Ui, dev: Dev, name: &str, r: Rect, help: crate::help::Id, label: String) {
    let resp = ui.interact(r, egui::Id::new(("multiband_meter", dev.uid(), name)), egui::Sense::hover());
    crate::help::hover(ui, &resp, help);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &label));
}

/// A gain change meter's accessible name: the band and the readouts with their unit (`Low gain
/// change: +7.4 dB, −3.1 dB`), `off` and the bypassed dash as they print.
pub(crate) fn gain_label(band: &str, rec: &GainRecord) -> String {
    let with_unit = |t: &String| if t.ends_with(|c: char| c.is_ascii_digit()) { format!("{t} dB") } else { t.clone() };
    format!("{band} gain change: {}", rec.readouts.iter().map(|r| with_unit(&r.0)).collect::<Vec<_>>().join(", "))
}

/// A clip cell: `line` at rest, `meter.hot` while `latched`, radius 1. A click on it clears the
/// latch: returns whether it was clicked. The mouse only: it is no keyboard focus stop.
pub(crate) fn clip_cell(ui: &Ui, dev: Dev, name: &str, r: Rect, latched: bool) -> bool {
    ui.painter().rect_filled(r, 1.0, if latched { TOKENS.meter_hot } else { TOKENS.line });
    ui.interact(r, egui::Id::new(("multiband_clip", dev.uid(), name)), egui::Sense::CLICK).clicked()
}

/// The ballistics choice of the label row: `Meters` and `PEAK · AVG`, right-aligned at `right` and
/// centered on `cy`, for every meter of this panel.
pub(crate) fn choice(app: &mut StudioApp, ui: &mut Ui, dev: Dev, st: &MeterState, right: f32, cy: f32, out: &mut MultibandLayout) {
    let widths = CHOICES.map(|o| widgets::role_size(ui.painter(), &tokens::VALUE, o).x + 2.0 * segmented::SEGMENT_PAD);
    let size = vec2(widths.iter().sum::<f32>() + 2.0 * segmented::PADDING, segmented::HEIGHT);
    let at = Rect::from_min_size(pos2(right - size.x, cy - size.y / 2.0), size);
    let mut c = crate::device_editor::child(ui, at);
    let seg = segmented::show(&mut c, egui::Id::new(("multiband_ballistics", dev.uid())), &CHOICES, usize::from(st.avg), None);
    describe(ui, dev, "ballistics", at, crate::help::Id::MultibandBallistics, "Meters".to_string());
    if let Some(i) = seg.picked {
        update(app, dev, |st| st.avg = i == 1);
    }
    let left = pos2(at.min.x - mb::METERS_LABEL_GAP, cy);
    let label = widgets::role_text(ui.painter(), &tokens::LABEL_CONTROL, "Meters", TOKENS.text_muted, Align2::RIGHT_CENTER, left);
    out.labels.push(("Meters".to_string(), r4(label)));
    out.choice = Some(seg.layout);
}

/// The ballistics choice's segments.
pub const CHOICES: [&str; 2] = ["PEAK", "AVG"];

/// Notes in the well named `name` how many fills were drawn in it.
fn count(out: &mut MultibandLayout, name: &str, fills: &[Option<[f32; 4]>]) {
    if let Some(w) = out.wells.iter_mut().find(|w| w.name == name) {
        w.fills = fills.iter().flatten().count();
    }
}
