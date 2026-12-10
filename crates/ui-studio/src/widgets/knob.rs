//! The design language's knob (`docs/design/language`, Components > Knob): a 270 degree sweep in
//! a 100-unit box scaled to its size, a `line` track, the value arc in `signal` (from 7 o'clock,
//! or from 12 o'clock when bipolar), the modulation ring in `mod` over the travel the modulation can
//! reach below and above the value (#653), a `knob.cap` face with a `line.strong` rim and a `text` pointer; the label below in
//! `label.control` (`label.hero` at size L) and the value below that in mono.
//!
//! The live modulation marker (#653; README, Knob: Live modulation marker): automation moves the
//! control, modulation moves a marker. Given where the modulated value is now ([`Live`]), the dial
//! draws a `text` dot ringed in `surface.panel` on the modulation ring at that value, and the span
//! the value swept since the last frame along the ring in `text` at `alpha.modSweep`; the pointer
//! keeps showing the set (or automated) value. No marker without a drawn ring (no route, a depth of
//! 0, a disabled knob) or without a reading (no voice sounding, a bypassed device). The knob asks
//! for a repaint only while the reading changes between frames.
//!
//! Interaction: vertical drag (Shift for fine; a drag accumulates from where it started, so a stepped
//! parameter follows the pointer and the dial shows the stored value), double-click to reset, click
//! the value to type (Enter or a click elsewhere commits, Escape cancels: `value_typing`; a commit
//! of the text the field opened with is no commit at all, so clicking a value and pressing Enter
//! never changes the sound or adds an undo step),
//! Ctrl+scroll (Cmd on macOS) to nudge. A plain wheel is never the knob's: it scrolls the panel
//! around it and leaves the value alone (326-M: a device body scrolls). The knob works on a normalized position (0..1); the caller maps it to the
//! parameter, formats the value text and parses what was typed.

use super::r4;
use super::value_typing::Typing;
use crate::theme::TOKENS;
use crate::tokens::{self, knob as geo};
use egui::{Align2, Color32, Pos2, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};

/// Pixels of vertical drag for the full travel, and the divisor Shift applies.
pub const DRAG_PX: f32 = 200.0;
pub const FINE: f32 = 10.0;
/// One Ctrl+wheel notch (or 40 px of smooth scroll) moves this much; Shift a tenth of it.
pub const NUDGE: f32 = 0.01;
/// While the live marker moves, the knob asks to be drawn again this soon (about 30 times a second,
/// the open device windows' own rate).
pub const LIVE_REPAINT: std::time::Duration = std::time::Duration::from_millis(33);
/// Rows under the dial: the label and the value.
pub const LABEL_H: f32 = 16.0;
pub const VALUE_H: f32 = 15.0;
/// The context sub-label's row between the label and the value (README, Knob: hero knobs).
pub const SUB_H: f32 = 14.0;

/// The three sizes of the design (diameters from tokens.json).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Size {
    /// A device's 2 to 4 hero controls.
    L,
    /// The default.
    M,
    /// Dense sections.
    S,
}

impl Size {
    pub fn diameter(self) -> f32 {
        match self {
            Size::L => geo::L,
            Size::M => geo::M,
            Size::S => geo::S,
        }
    }
}

/// What the knob shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum State {
    Default,
    /// Held or hovered: the cap lifts to `knob.capActive`.
    Active,
    /// A modulation ring is drawn.
    Modulated,
    /// Arc in `ink.ghost`, pointer in `ink.arrow`; no interaction.
    Disabled,
}

/// The inputs of one knob.
pub struct Knob<'a> {
    pub size: Size,
    pub label: &'a str,
    /// The value as the caller formats it, in real units (`1.20 kHz`).
    pub value_text: &'a str,
    /// The text the value field opens with for typing, when it is not `value_text`: a numeric
    /// parameter opens on its exact value (`46.875%` where the knob prints `47%`), a knob that
    /// prints a derived value on its parameter's own value; `None` opens on `value_text`.
    pub edit_text: Option<&'a str>,
    /// The rounded text the field opens on when `edit_text` does not fit the value row (the
    /// maintainer's decision, 2026-12-10); `None` is `value_text`. A knob that prints a derived
    /// value passes its parameter's own rounded text.
    pub round_text: Option<&'a str>,
    /// Normalized position, 0..1.
    pub value: f32,
    /// Where double-click returns (normalized).
    pub default: f32,
    /// The arc grows from 12 o'clock instead of 7.
    pub bipolar: bool,
    /// The modulation's reach around the value (#653), normalized travel: how far it can take the
    /// value down and up, `[below, above]` with `below <= 0 <= above` (a source that runs one way
    /// reaches one side, [`one_sided`]); `None` hides the ring (no route, or the modulation section
    /// is disabled).
    pub modulation: Option<[f32; 2]>,
    pub disabled: bool,
    /// The context sub-label under the label (`label.caption`): what the knob does for the
    /// current model; `None` leaves the row out.
    pub sub: Option<&'a str>,
    /// Where the modulated value is now (#653); `None` draws no marker (no voice sounds, the device
    /// is bypassed, or the panel publishes none). Drawn only with the modulation ring.
    pub live: Option<Live>,
}

impl<'a> Knob<'a> {
    pub fn new(label: &'a str, value_text: &'a str, value: f32) -> Knob<'a> {
        Knob {
            size: Size::M,
            label,
            value_text,
            edit_text: None,
            round_text: None,
            value,
            default: 0.0,
            bipolar: false,
            modulation: None,
            disabled: false,
            sub: None,
            live: None,
        }
    }
}

/// The modulated value (#653) in the knob's normalized positions, unclamped: where it is now and
/// the lowest and highest it reached since the last frame. The dial clamps it to the travel; a
/// value past either end rests the marker at that stop (the modulation clips there).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Live {
    pub now: f32,
    pub lo: f32,
    pub hi: f32,
}

impl Live {
    /// The marker of a knob at `base` (normalized) whose modulation moves it by `now` and swept `lo`
    /// to `hi` (normalized travel, on the scale its ring is drawn with).
    #[must_use]
    pub fn from_sums(base: f32, now: f32, lo: f32, hi: f32) -> Live {
        Live { now: base + now, lo: base + lo.min(now), hi: base + hi.max(now) }
    }
}

/// The live marker as drawn: its angle, center and diameter in points, the swept span along the
/// ring (`None` under a tenth of a degree) and whether the value clipped at a stop.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct MarkerPaint {
    pub deg: f32,
    pub center: [f32; 2],
    pub diameter: f32,
    pub sweep_deg: Option<[f32; 2]>,
    pub clipped: bool,
}

/// Where everything was drawn, and with which tokens (for tests and `ui.inspect`).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct KnobLayout {
    /// The whole cell (dial, label, value).
    pub rect: [f32; 4],
    pub dial: [f32; 4],
    pub label: [f32; 4],
    /// The sub-label's row (`None` without one).
    pub sub: Option<[f32; 4]>,
    pub value: [f32; 4],
    pub size: Size,
    pub state: State,
    /// The pointer's angle, degrees clockwise from 12 o'clock.
    pub pointer_deg: f32,
    /// The value arc, degrees clockwise from 12 o'clock (equal ends: no arc).
    pub arc_deg: [f32; 2],
    /// The modulation ring, when drawn.
    pub mod_deg: Option<[f32; 2]>,
    /// The live modulation marker, when drawn (#653).
    pub marker: Option<MarkerPaint>,
    /// Radii in points: track and value arc, ring, cap.
    pub radii: [f32; 3],
    #[serde(skip)]
    pub cap: Color32,
    #[serde(skip)]
    pub arc: Color32,
    #[serde(skip)]
    pub pointer: Color32,
    /// Whether the value field is open for typing.
    pub editing: bool,
    /// The open value field: its rect and the width of its text (the field never grows past the
    /// value row; a text the user types past its width scrolls inside it).
    pub field: Option<([f32; 4], f32)>,
    /// The exact text when the open field shows the rounded one: its tooltip.
    pub field_exact: Option<String>,
}

/// What a knob did this frame.
pub struct KnobOut {
    pub response: egui::Response,
    pub layout: KnobLayout,
    /// The new normalized value, when the user turned, nudged or reset it.
    pub value: Option<f32>,
    /// The new value is a reset (a double or triple click): the caller sets the parameter's
    /// default itself, not the value at the default's position.
    pub reset: bool,
    /// Text the user typed into the value field and confirmed with Enter or a click elsewhere;
    /// `None` when the confirmed text is the one the field opened with (nothing was changed).
    pub typed: Option<String>,
    /// The new value came from a Ctrl+wheel nudge (the caller merges a wheel gesture's nudges into
    /// one undo step while the wheel continues).
    pub wheeled: bool,
}

/// The pointer angle of a normalized position: degrees clockwise from 12 o'clock.
pub fn angle(norm: f32) -> f32 {
    geo::START_DEGREES + geo::SWEEP_DEGREES * norm.clamp(0.0, 1.0)
}

/// The value arc's ends: from 7 o'clock (unipolar) or 12 o'clock (bipolar) to the pointer.
pub fn arc_span(norm: f32, bipolar: bool) -> [f32; 2] {
    let a = angle(norm);
    let origin = if bipolar { angle(0.5) } else { angle(0.0) };
    [origin.min(a), origin.max(a)]
}

/// The modulation ring's ends: from the value plus the reach below to the value plus the reach
/// above (`reach` as [`Knob::modulation`]), clamped to the sweep.
pub fn mod_span(norm: f32, reach: [f32; 2]) -> [f32; 2] {
    let (a, b) = (angle(norm + reach[0]), angle(norm + reach[1]));
    [a.min(b), a.max(b)]
}

/// The reach of a modulation that moves the value one way by `depth` (normalized, signed): from the
/// value to the value plus `depth`.
#[must_use]
pub fn one_sided(depth: f32) -> [f32; 2] {
    [depth.min(0.0), depth.max(0.0)]
}

/// The normalized position after dragging `dy` points (up is negative) from `norm`.
pub fn dragged(norm: f32, dy: f32, fine: bool) -> f32 {
    (norm - dy / DRAG_PX / if fine { FINE } else { 1.0 }).clamp(0.0, 1.0)
}

/// The normalized position after scrolling `notches` wheel notches (up is positive).
pub fn nudged(norm: f32, notches: f32, fine: bool) -> f32 {
    (norm + notches * NUDGE / if fine { FINE } else { 1.0 }).clamp(0.0, 1.0)
}

/// A point at `deg` (clockwise from 12) and `r` from `c`.
fn polar(c: Pos2, r: f32, deg: f32) -> Pos2 {
    let a = (deg - 90.0).to_radians();
    c + vec2(a.cos(), a.sin()) * r
}

fn arc(c: Pos2, r: f32, from: f32, to: f32) -> Vec<Pos2> {
    let n = (((to - from).abs() / geo::SWEEP_DEGREES * 48.0).ceil() as usize).max(2);
    (0..=n).map(|i| polar(c, r, from + (to - from) * i as f32 / n as f32)).collect()
}

/// The cell size of a knob of `size`: the dial, the label row and the value row.
pub fn cell(size: Size) -> egui::Vec2 {
    let d = size.diameter();
    vec2(d.max(56.0), d + LABEL_H + VALUE_H)
}

/// The cell size with the sub-label's row when `sub`.
pub fn cell_with(size: Size, sub: bool) -> egui::Vec2 {
    cell(size) + vec2(0.0, if sub { SUB_H } else { 0.0 })
}

/// The horizontal margin inside the value field, at most (`value_typing::margin`).
const FIELD_MARGIN: f32 = 4.0;

/// Draws the knob and handles its gestures.
pub fn show(ui: &mut Ui, id: egui::Id, k: &Knob) -> KnobOut {
    let t = &TOKENS;
    let d = k.size.diameter();
    let (rect, _) = ui.allocate_exact_size(cell_with(k.size, k.sub.is_some()), Sense::hover());
    let dial = Rect::from_center_size(pos2(rect.center().x, rect.min.y + d / 2.0), vec2(d, d));
    let label = Rect::from_min_size(pos2(rect.min.x, dial.max.y), vec2(rect.width(), LABEL_H));
    let sub_r = k.sub.map(|_| Rect::from_min_size(pos2(rect.min.x, label.max.y), vec2(rect.width(), SUB_H)));
    let value_r = Rect::from_min_size(pos2(rect.min.x, sub_r.map_or(label.max.y, |r| r.max.y)), vec2(rect.width(), VALUE_H));
    let sense = if k.disabled { Sense::hover() } else { Sense::click_and_drag() };
    let response = ui.interact(dial, id, sense);
    let value_resp = ui.interact(value_r, id.with("value"), if k.disabled { Sense::hover() } else { Sense::click() });
    let edit_id = id.with("editing");
    let opened_id = id.with("opened");
    let exact_id = id.with("exact");
    let drag_id = id.with("drag");
    let mut editing = ui.data(|d| d.get_temp::<String>(edit_id));
    let mut new = None;
    let mut typed = None;
    let mut wheeled = false;
    let mut reset = false;
    let mut opened = false;
    if !k.disabled {
        let fine = ui.input(|i| i.modifiers.shift);
        if response.dragged() {
            // The gesture accumulates: the running position starts at the stored value when the
            // drag starts and takes every frame's delta, so the caller's rounding (a Choice, whole
            // semitones) only picks the step and never becomes the next frame's base.
            let dy = ui.input(|i| i.pointer.delta().y);
            let base = if response.drag_started() { k.value } else { ui.data(|d| d.get_temp::<f32>(drag_id)).unwrap_or(k.value) };
            let n = dragged(base, dy, fine);
            ui.data_mut(|d| d.insert_temp(drag_id, n));
            if (n - base).abs() > f32::EPSILON {
                new = Some(n);
            }
        } else {
            ui.data_mut(|d| d.remove::<f32>(drag_id));
        }
        if super::reset_click(&response) {
            new = Some(k.default);
            reset = true;
        }
        if response.hovered() {
            // Only a wheel with Ctrl (Cmd) is the knob's, and the knob takes it; a plain wheel
            // stays with the scroll area around it.
            let (notches, fine) = super::command_wheel(ui);
            if notches != 0.0 {
                let n = nudged(k.value, notches, fine);
                if (n - k.value).abs() > f32::EPSILON {
                    new = Some(n);
                    wheeled = true;
                }
            }
        }
        if value_resp.clicked() && editing.is_none() {
            // The exact text when it fits the value row (less the field's margins), else the
            // rounded text (the maintainer's decision, 2026-12-10): never a clipped number.
            let exact = k.edit_text.unwrap_or(k.value_text).to_string();
            let rounded = k.round_text.unwrap_or(k.value_text);
            let o = super::value_typing::opening(ui.ctx(), exact, rounded, tokens::VALUE.font_id(ui.ctx()), value_r.width());
            ui.data_mut(|d| {
                d.insert_temp(opened_id, o.text.clone());
                match &o.exact {
                    Some(x) => {
                        d.insert_temp(exact_id, x.clone());
                    }
                    None => d.remove::<String>(exact_id),
                }
            });
            editing = Some(o.text);
            opened = true;
        }
    }
    let mut field = None;
    let mut field_exact = None;
    if let Some(text) = editing.as_mut() {
        let font = tokens::VALUE.font_id(ui.ctx());
        let side = super::value_typing::margin(ui.ctx(), text, font.clone(), value_r.width(), FIELD_MARGIN);
        let edit = egui::TextEdit::singleline(text)
            .font(font)
            .margin(egui::vec2(side, 1.0))
            .horizontal_align(egui::Align::Center)
            .vertical_align(egui::Align::Center);
        // `Ui::put`, keeping the field's output: a text wider than the value row scrolls inside it.
        let shown_edit = ui
            .scope_builder(egui::UiBuilder::new().max_rect(value_r).layout(egui::Layout::centered_and_justified(egui::Direction::TopDown)), |ui| {
                edit.show(ui)
            })
            .inner;
        let r = shown_edit.response.response;
        field = Some((r4(r.rect), shown_edit.galley.size().x));
        // Opened on the rounded text: the exact value stays one hover away.
        field_exact = ui.data(|d| d.get_temp::<String>(exact_id));
        let r = match &field_exact {
            Some(x) => r.on_hover_text(x.as_str()),
            None => r,
        };
        // Enter or a click elsewhere commits, Escape cancels (#484, `value_typing`). A commit of
        // the text the field opened with changes nothing (#778): no value, no undo step.
        match super::value_typing::typing(ui, &r, opened) {
            Typing::Open => {}
            Typing::Commit { .. } => {
                let unchanged = ui.data(|d| d.get_temp::<String>(opened_id)).is_some_and(|o| o == *text);
                typed = (!unchanged).then(|| text.clone());
                editing = None;
            }
            Typing::Cancel => editing = None,
        }
    }
    ui.data_mut(|d| match &editing {
        Some(text) => {
            d.insert_temp(edit_id, text.clone());
        }
        None => {
            d.remove::<String>(edit_id);
            d.remove::<String>(opened_id);
            d.remove::<String>(exact_id);
        }
    });
    // A drag paints the stored value (what the session holds after the caller's rounding), never
    // the raw position; the other gestures paint their result.
    let shown = if response.dragged() && !reset && !wheeled { k.value } else { new.unwrap_or(k.value) };
    let state = if k.disabled {
        State::Disabled
    } else if response.dragged() || response.hovered() {
        State::Active
    } else if k.modulation.is_some() {
        State::Modulated
    } else {
        State::Default
    };
    let dial_paint = paint_dial_live(ui.painter(), dial, shown, k.bipolar, k.modulation, k.live, state);
    live_repaint(ui, id.with("live"), dial_paint.marker.and(k.live));
    let p = ui.painter();
    let label_role = if k.size == Size::L { tokens::LABEL_HERO } else { tokens::LABEL_CONTROL };
    let label_ink = if k.disabled { t.text_faint } else { label_role.color() };
    super::role_text(p, &label_role, k.label, label_ink, Align2::CENTER_CENTER, label.center());
    if let (Some(text), Some(r)) = (k.sub, sub_r) {
        super::role_text(p, &tokens::LABEL_CAPTION, text, t.text_faint, Align2::CENTER_CENTER, r.center());
    }
    if editing.is_none() {
        let ink = if k.disabled { t.text_faint } else { tokens::VALUE.color() };
        super::role_text(p, &tokens::VALUE, k.value_text, ink, Align2::CENTER_CENTER, value_r.center());
    }
    let layout = KnobLayout {
        rect: r4(rect),
        dial: r4(dial),
        label: r4(label),
        sub: sub_r.map(r4),
        value: r4(value_r),
        size: k.size,
        state,
        pointer_deg: dial_paint.pointer_deg,
        arc_deg: dial_paint.arc_deg,
        mod_deg: dial_paint.mod_deg,
        marker: dial_paint.marker,
        radii: dial_paint.radii,
        cap: dial_paint.cap,
        arc: dial_paint.arc,
        pointer: dial_paint.pointer,
        editing: editing.is_some(),
        field,
        field_exact,
    };
    KnobOut { response, layout, value: new, reset, typed, wheeled }
}

/// What [`paint_dial`] drew: the angles, radii and inks.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DialPaint {
    pub dial: [f32; 4],
    pub state: State,
    pub pointer_deg: f32,
    pub arc_deg: [f32; 2],
    pub mod_deg: Option<[f32; 2]>,
    pub marker: Option<MarkerPaint>,
    pub radii: [f32; 3],
    #[serde(skip)]
    pub cap: Color32,
    #[serde(skip)]
    pub arc: Color32,
    #[serde(skip)]
    pub pointer: Color32,
}

/// Asks for the next frame while the drawn reading `live` differs from the one this knob drew last
/// frame (kept under `id`), so a moving marker keeps moving and a still or absent one costs no
/// repaint.
fn live_repaint(ui: &Ui, id: egui::Id, live: Option<Live>) {
    let last = ui.data(|d| d.get_temp::<Live>(id));
    match live {
        Some(l) => {
            if last != Some(l) {
                ui.ctx().request_repaint_after(LIVE_REPAINT);
            }
            ui.data_mut(|d| d.insert_temp(id, l));
        }
        None => {
            if last.is_some() {
                ui.data_mut(|d| d.remove::<Live>(id));
            }
        }
    }
}

/// Paints the dial alone in `dial` (track, value arc, modulation ring, cap, pointer) at the
/// normalized `value`, without a label, a value row or any input: [`show`] draws its dial with
/// it, and a caller that owns its own gestures (the mixer's pan knob) uses it directly.
pub fn paint_dial(p: &egui::Painter, dial: Rect, value: f32, bipolar: bool, modulation: Option<[f32; 2]>, state: State) -> DialPaint {
    paint_dial_live(p, dial, value, bipolar, modulation, None, state)
}

/// [`paint_dial`] with the live modulation marker (#653) when `live` is given and the ring is drawn.
pub fn paint_dial_live(
    p: &egui::Painter,
    dial: Rect,
    value: f32,
    bipolar: bool,
    modulation: Option<[f32; 2]>,
    live: Option<Live>,
    state: State,
) -> DialPaint {
    let t = &TOKENS;
    let s = dial.width() / geo::BOX;
    let c = dial.center();
    let (cap, arc_c, pointer_c) = match state {
        State::Disabled => (t.knob_cap, t.ink_ghost, t.ink_arrow),
        State::Active => (t.knob_cap_active, t.signal, t.text),
        _ => (t.knob_cap, t.signal, t.text),
    };
    let (track_r, ring_r, cap_r) = (geo::TRACK_RADIUS * s, geo::MOD_RING_RADIUS * s, geo::CAP_RADIUS * s);
    p.add(Shape::line(arc(c, track_r, angle(0.0), angle(1.0)), Stroke::new(geo::TRACK_STROKE * s, t.line)));
    let span = arc_span(value, bipolar);
    if span[1] - span[0] > 0.1 {
        p.add(Shape::line(arc(c, track_r, span[0], span[1]), Stroke::new(geo::TRACK_STROKE * s, arc_c)));
    }
    let mod_deg = modulation.filter(|_| state != State::Disabled).map(|reach| mod_span(value, reach));
    let ring = mod_deg.filter(|[a, b]| b - a > 0.1);
    if let Some([a, b]) = ring {
        p.add(Shape::line(arc(c, ring_r, a, b), Stroke::new(geo::MOD_RING_STROKE * s, t.modulation)));
    }
    // The live marker rides the drawn ring only: no ring (no route, a depth of 0, disabled), no marker.
    let marker = live.filter(|_| ring.is_some()).map(|l| marker_paint(c, ring_r, s, l));
    if let Some([a, b]) = marker.and_then(|m| m.sweep_deg) {
        let ink = t.text.gamma_multiply(crate::tokens::alpha::MOD_SWEEP);
        p.add(Shape::line(arc(c, ring_r, a, b), Stroke::new(geo::MOD_MARKER_SWEEP_STROKE * s, ink)));
    }
    p.circle(c, cap_r, cap, Stroke::new(geo::CAP_RIM_STROKE * s, t.line_strong));
    let a = angle(value);
    p.line_segment([polar(c, geo::POINTER_FROM * s, a), polar(c, geo::POINTER_TO * s, a)], Stroke::new(geo::POINTER_STROKE * s, pointer_c));
    if let Some(m) = marker {
        // Over everything: the dot, ringed in the panel's ground so it parts from the amber ring.
        let at = pos2(m.center[0], m.center[1]);
        p.circle_filled(at, m.diameter / 2.0 + geo::MOD_MARKER_RING, t.surface_panel);
        p.circle_filled(at, m.diameter / 2.0, t.text);
    }
    DialPaint {
        dial: r4(dial),
        state,
        pointer_deg: a,
        arc_deg: span,
        mod_deg,
        marker,
        radii: [track_r, ring_r, cap_r],
        cap,
        arc: arc_c,
        pointer: pointer_c,
    }
}

/// Where the live marker of `live` sits on a ring of radius `ring_r` around `c` at scale `s` (points
/// per box unit): the clamped value's angle, the dot's center and diameter (`knob.modMarker.size`
/// box units, never under `minSize` points), the swept span and whether the value clipped.
pub fn marker_paint(c: Pos2, ring_r: f32, s: f32, live: Live) -> MarkerPaint {
    let deg = angle(live.now);
    let at = polar(c, ring_r, deg);
    let (lo, hi) = (angle(live.lo.min(live.now)), angle(live.hi.max(live.now)));
    MarkerPaint {
        deg,
        center: [at.x, at.y],
        diameter: (geo::MOD_MARKER_SIZE * s).max(geo::MOD_MARKER_MIN),
        sweep_deg: (hi - lo > 0.1).then_some([lo, hi]),
        clipped: !(0.0..=1.0).contains(&live.now),
    }
}
