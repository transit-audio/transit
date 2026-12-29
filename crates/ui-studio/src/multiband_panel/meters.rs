//! The panel's meters (README, Multiband Dynamics: "Gain change meter", "What each meter reads, and
//! how often", "Who owns the meter state"; ADR 0053 decision 6 and slice 4).
//!
//! One [`MeterState`] per insert, held with the device windows' memory
//! ([`crate::device_editor::window::State::band_meters`]) while its window is open. [`step`] runs once
//! per frame before the window is drawn (also while it is collapsed to its bar): it takes the largest
//! values since the last frame from the insert's scope tap (the read clears them), steps every
//! displayed value and hold, and asks for the next frame while anything is off its rest. The drawing
//! only reads the state.
//!
//! Bypassed, by the user or by Low Latency, the state is reset and the cells are not read, so every
//! meter is empty at once (ADR 0053 6.5). The first read after a bypass or after the window opens is
//! thrown away: the cells may hold maxima from before.

use super::{BANDS, Dev, MultibandLayout, hero};
use crate::StudioApp;
use crate::theme::TOKENS;
use crate::tokens::{self, multiband as mb};
use crate::widgets::level_meter::{Ballistics, meter_step};
use crate::widgets::{self, r4};
use egui::{Align2, Color32, Rect, Ui, pos2};
use transit_dsp::BandMeters;

/// A displayed value this close to its target (dB) lands on it, so a meter comes to rest: a
/// hundredth of a dB is under a thirtieth of a point on either scale.
const SETTLED_DB: f32 = 0.01;

/// One displayed value: what it shows at rest, what it shows now, and its held extreme.
#[derive(Debug, Clone, Copy)]
pub struct Reading {
    rest: f32,
    pub shown: f32,
    pub held: f32,
    held_ms: f32,
}

impl Reading {
    const fn at_rest(rest: f32) -> Reading {
        Reading { rest, shown: rest, held: rest, held_ms: 0.0 }
    }

    /// One frame of `dt` seconds toward `target`: the peak fall-off, and the hold at the highest
    /// displayed value for `hold_ms`, after which it falls with the value.
    fn step(&mut self, target: f32, dt: f32, hold_ms: f32) {
        let v = meter_step(self.shown, target, dt, Ballistics::PEAK_FALLOFF);
        self.shown = if (v - target).abs() < SETTLED_DB { target } else { v };
        self.held_ms += dt * 1000.0;
        if self.shown >= self.held {
            (self.held, self.held_ms) = (self.shown, 0.0);
        } else if self.held_ms >= hold_ms {
            self.held = self.shown;
        }
    }

    fn moving(&self) -> bool {
        self.shown > self.rest || self.held > self.rest
    }
}

/// The meters of one insert between frames.
#[derive(Debug, Clone, Copy)]
pub struct MeterState {
    /// The frame last stepped: a second pass of the same frame steps nothing.
    frame: Option<u64>,
    /// The cells have been read since the window opened or the bypass ended.
    primed: bool,
    /// The cells were read this frame.
    pub read: bool,
    /// The insert is bypassed, by the user or by Low Latency.
    pub bypassed: bool,
    /// Per band: the boost and the reduction in dB, each 0 or more.
    pub gain: [[Reading; 2]; 3],
}

impl Default for MeterState {
    fn default() -> MeterState {
        MeterState { frame: None, primed: false, read: false, bypassed: false, gain: [[Reading::at_rest(0.0); 2]; 3] }
    }
}

impl MeterState {
    /// Every meter empty (the device is bypassed).
    fn reset(&mut self) {
        *self = MeterState { frame: self.frame, bypassed: true, ..MeterState::default() };
    }

    /// One frame of `dt` seconds toward the values `m`.
    fn advance(&mut self, m: &BandMeters, dt: f32) {
        for (gain, [boost, reduction, ..]) in self.gain.iter_mut().zip(m.bands) {
            gain[0].step(boost, dt, mb::GC_HOLD_MS);
            gain[1].step(reduction, dt, mb::GC_HOLD_MS);
        }
    }

    /// Whether any meter shows something.
    fn moving(&self) -> bool {
        self.gain.iter().flatten().any(Reading::moving)
    }
}

/// Steps the meters of the device `dev` once for this frame.
pub(crate) fn step(app: &mut StudioApp, ctx: &egui::Context, dev: Dev) {
    let (frame, dt) = (ctx.cumulative_frame_nr(), ctx.input(|i| i.stable_dt).clamp(0.0, 0.1));
    let uid = dev.uid();
    if app.builtin_editor.devices.band_meters.get(&uid).is_some_and(|s| s.frame == Some(frame)) {
        return;
    }
    let bypassed = dev.ins.bypass || app.mode_bypassed(uid);
    let hub = if bypassed { None } else { app.scope_hub() };
    let taken = hub.and_then(|h| h.band_meters(dev.key.0, crate::scope_strip::hub_uid(dev.key, dev.ins)));
    let st = app.builtin_editor.devices.band_meters.entry(uid).or_default();
    st.frame = Some(frame);
    if bypassed {
        st.reset();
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
        match signed(v.held, SIGNS[half]) {
            _ if st.bypassed => readout("\u{2013}".to_string(), t.text_faint, readout_y[half]),
            Some(text) => readout(text, t.text, readout_y[half]),
            None => readout("0.0".to_string(), t.text_faint, readout_y[half]),
        }
        let y = |db: f32| hero::gc_y(well, if half == 0 { db } else { -db }).clamp(inner.min.y, inner.max.y);
        if v.shown > 0.0 {
            rec.fills[half] = fill(ui, Rect::from_two_pos(pos2(inner.min.x, well.center().y), pos2(inner.max.x, y(v.shown))), t.modulation);
        }
        if v.held > 0.0 {
            rec.holds[half] = hold_line(ui, inner, y(v.held), mb::GC_HOLD_HEIGHT, t.text.gamma_multiply(mb::GC_HOLD_ALPHA));
        }
        if v.shown > mb::GC_RANGE_DB {
            rec.caps[half] = hold_line(ui, inner, y(v.shown), mb::GC_OVER_RANGE_HEIGHT, t.text);
        }
    }
    count(out, &format!("{}.gain_change", BANDS[b].0), &rec.fills);
    rec
}

/// Notes in the well named `name` how many fills were drawn in it.
fn count(out: &mut MultibandLayout, name: &str, fills: &[Option<[f32; 4]>]) {
    if let Some(w) = out.wells.iter_mut().find(|w| w.name == name) {
        w.fills = fills.iter().flatten().count();
    }
}
