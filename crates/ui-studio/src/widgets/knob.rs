//! The design language's knob (`docs/design/language`, Components > Knob): a 270 degree sweep in
//! a 100-unit box scaled to its size, a `line` track, the value arc in `signal` (from 7 o'clock,
//! or from 12 o'clock when bipolar), the modulation ring in `mod` from the base value to base plus
//! depth, a `knob.cap` face with a `line.strong` rim and a `text` pointer; the label below in
//! `label.control` (`label.hero` at size L) and the value below that in mono.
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
    /// Normalized position, 0..1.
    pub value: f32,
    /// Where double-click returns (normalized).
    pub default: f32,
    /// The arc grows from 12 o'clock instead of 7.
    pub bipolar: bool,
    /// Signed modulation depth (normalized); `None` hides the ring (no route, or the modulation
    /// section is disabled).
    pub modulation: Option<f32>,
    pub disabled: bool,
    /// The context sub-label under the label (`label.caption`): what the knob does for the
    /// current model; `None` leaves the row out.
    pub sub: Option<&'a str>,
}

impl<'a> Knob<'a> {
    pub fn new(label: &'a str, value_text: &'a str, value: f32) -> Knob<'a> {
        Knob { size: Size::M, label, value_text, edit_text: None, value, default: 0.0, bipolar: false, modulation: None, disabled: false, sub: None }
    }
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
    /// The open value field: its rect and the width of its text (wider than the rect: the text
    /// scrolls inside the field, which never grows past the value row).
    pub field: Option<([f32; 4], f32)>,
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

/// The modulation ring's ends: from the base value to base plus depth, clamped to the sweep.
pub fn mod_span(norm: f32, depth: f32) -> [f32; 2] {
    let (a, b) = (angle(norm), angle(norm + depth));
    [a.min(b), a.max(b)]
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
            let text = k.edit_text.unwrap_or(k.value_text).to_string();
            ui.data_mut(|d| d.insert_temp(opened_id, text.clone()));
            editing = Some(text);
            opened = true;
        }
    }
    let mut field = None;
    if let Some(text) = editing.as_mut() {
        let edit = egui::TextEdit::singleline(text)
            .font(tokens::VALUE.font_id(ui.ctx()))
            .margin(egui::vec2(4.0, 1.0))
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
    let dial_paint = paint_dial(ui.painter(), dial, shown, k.bipolar, k.modulation, state);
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
        radii: dial_paint.radii,
        cap: dial_paint.cap,
        arc: dial_paint.arc,
        pointer: dial_paint.pointer,
        editing: editing.is_some(),
        field,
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
    pub radii: [f32; 3],
    #[serde(skip)]
    pub cap: Color32,
    #[serde(skip)]
    pub arc: Color32,
    #[serde(skip)]
    pub pointer: Color32,
}

/// Paints the dial alone in `dial` (track, value arc, modulation ring, cap, pointer) at the
/// normalized `value`, without a label, a value row or any input: [`show`] draws its dial with
/// it, and a caller that owns its own gestures (the mixer's pan knob) uses it directly.
pub fn paint_dial(p: &egui::Painter, dial: Rect, value: f32, bipolar: bool, modulation: Option<f32>, state: State) -> DialPaint {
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
    let mod_deg = modulation.filter(|_| state != State::Disabled).map(|depth| mod_span(value, depth));
    if let Some([a, b]) = mod_deg
        && b - a > 0.1
    {
        p.add(Shape::line(arc(c, ring_r, a, b), Stroke::new(geo::MOD_RING_STROKE * s, t.modulation)));
    }
    p.circle(c, cap_r, cap, Stroke::new(geo::CAP_RIM_STROKE * s, t.line_strong));
    let a = angle(value);
    p.line_segment([polar(c, geo::POINTER_FROM * s, a), polar(c, geo::POINTER_TO * s, a)], Stroke::new(geo::POINTER_STROKE * s, pointer_c));
    DialPaint { dial: r4(dial), state, pointer_deg: a, arc_deg: span, mod_deg, radii: [track_r, ring_r, cap_r], cap, arc: arc_c, pointer: pointer_c }
}
