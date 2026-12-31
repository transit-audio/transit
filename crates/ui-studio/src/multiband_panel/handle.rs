//! What the panel's handles share, the thresholds' and the crossovers' (README, Multiband Dynamics,
//! "Gestures, keys and names"): the pointer over a handle's line and its value label, the keyboard
//! focus, the wheel, and the value field. The caller places the handle, draws it and turns the
//! [`Gesture`] into a value.
//!
//! A press takes a handle only inside its own hit area or on its value label. The arrow keys move a
//! handle that has the keyboard focus (Tab), and the one last pressed until a press lands elsewhere or
//! its window stops showing it;
//! Enter and Delete need the focus. A press takes no focus, so Space still plays.

use crate::StudioApp;
use crate::tokens;
use crate::widgets::value_typing::{self, Typing};
use crate::widgets::{self, reset_click};
use egui::{CursorIcon, Key, Modifiers, Pos2, Rect, Response, Sense, Ui, vec2};

/// The direction a handle moves along.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Axis {
    /// Sideways: right is up in value.
    X,
    /// Up and down: up is up in value.
    Y,
}

impl Axis {
    fn of(self, p: Pos2) -> f32 {
        if self == Axis::X { p.x } else { p.y }
    }

    fn cursor(self) -> CursorIcon {
        if self == Axis::X { CursorIcon::ResizeHorizontal } else { CursorIcon::ResizeVertical }
    }

    /// The keys that raise and lower the value.
    fn keys(self) -> [Key; 2] {
        if self == Axis::X { [Key::ArrowRight, Key::ArrowLeft] } else { [Key::ArrowUp, Key::ArrowDown] }
    }
}

/// What the user did to a handle this frame.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Gesture {
    /// The pointer holds it: where on the axis (points) the handle should be; `started` on the
    /// drag's first frame.
    Drag { at: f32, started: bool },
    /// Steps up (or down) by the arrow keys, or by the wheel; `fine` with Shift.
    Step { by: f32, fine: bool, wheel: bool },
    /// Back to the default.
    Reset,
    /// A text entered into the value field (never the text it opened with).
    Typed(String),
}

/// A handle as the caller placed it this frame.
pub(crate) struct Handle<'a> {
    /// The insert whose window draws it.
    pub uid: u64,
    pub id: egui::Id,
    pub axis: Axis,
    /// Where the line sits on the axis.
    pub at: f32,
    /// The line with its tab: what the focus ring surrounds.
    pub mark: Rect,
    /// Where a press takes the handle.
    pub hit: Rect,
    /// The value label's box, which takes the handle too and opens the field on a double-click.
    pub label: Rect,
    /// The value field's box.
    pub field: Rect,
    /// The parameter's name (`Low Down Threshold`) and its value as printed, with its unit.
    pub name: &'a str,
    pub value: f32,
    pub text: &'a str,
    /// The text the field opens with (the stored value in its base unit).
    pub entry: &'a str,
    /// Shift's share of a drag.
    pub fine: f32,
}

pub(crate) struct HandleOut {
    pub gesture: Option<Gesture>,
    /// The pointer's response over the hit area (the help, the MIDI Learn menu).
    pub response: Response,
    /// Hovered or held: the line draws at its hover width.
    pub active: bool,
    /// The value field is open: it stands in the label's place.
    pub editing: bool,
}

/// A drag in progress: where the handle should be and where the pointer was.
#[derive(Clone, Copy)]
struct Drag {
    at: f32,
    pointer: f32,
}

/// Runs the handle's gestures. Call it before drawing the handle.
pub(crate) fn interact(app: &mut StudioApp, ui: &mut Ui, h: &Handle) -> HandleOut {
    // Mouse only: the keyboard focus is the mark's, whose rect the ring surrounds.
    let mouse = Sense::CLICK | Sense::DRAG;
    let area = ui.interact(h.hit, h.id, mouse);
    let label = ui.interact(h.label, h.id.with("label"), mouse);
    let focus = ui.interact(h.mark, h.id.with("focus"), Sense::focusable_noninteractive());
    focus.widget_info(|| {
        let mut info = egui::WidgetInfo::slider(true, f64::from(h.value), format!("{}: {}", h.name, h.text));
        info.current_text_value = Some(h.text.to_string());
        info
    });
    // egui gives a press near a widget to it; here only the handle's own place takes it.
    let on = |p: Option<Pos2>| p.is_some_and(|p| h.hit.contains(p) || h.label.contains(p));
    let pointer = ui.input(|i| i.pointer.interact_pos());
    let hovered = (area.hovered() || label.hovered()) && on(ui.input(|i| i.pointer.hover_pos()));
    let mut gesture = None;
    // The drag: from where the press landed, so the handle keeps its distance to the pointer.
    let (drag_id, mut dragged) = (h.id.with("drag"), false);
    if area.dragged() || label.dragged() {
        let started = area.drag_started() || label.drag_started();
        let origin = ui.input(|i| i.pointer.press_origin());
        let held = if started {
            origin.filter(|_| on(origin)).map(|o| Drag { at: h.at, pointer: h.axis.of(o) })
        } else {
            ui.data(|d| d.get_temp::<Drag>(drag_id))
        };
        if let (Some(mut d), Some(p)) = (held, pointer) {
            let fine = ui.input(|i| i.modifiers.shift);
            d.at += (h.axis.of(p) - d.pointer) * if fine { h.fine } else { 1.0 };
            d.pointer = h.axis.of(p);
            ui.data_mut(|m| m.insert_temp(drag_id, d));
            gesture = Some(Gesture::Drag { at: d.at, started });
            dragged = true;
        }
    } else {
        ui.data_mut(|m| m.remove::<Drag>(drag_id));
    }
    let clicked_on = |r: &Response| on(r.interact_pointer_pos());
    if reset_click(&area) && clicked_on(&area) {
        gesture = Some(Gesture::Reset);
    }
    if hovered {
        // Only a wheel with Ctrl (Cmd) is the handle's; a plain one scrolls what is around it.
        let (by, fine) = widgets::command_wheel(ui);
        if by != 0.0 {
            gesture = Some(Gesture::Step { by, fine, wheel: true });
        }
    }
    // The keys: with the keyboard focus, or since the last press on this handle.
    let this = (h.uid, h.id);
    let armed = &mut app.builtin_editor.devices.armed;
    if ui.input(|i| i.pointer.any_pressed()) {
        if (area.is_pointer_button_down_on() || label.is_pointer_button_down_on()) && on(pointer) {
            *armed = Some(this);
        } else if *armed == Some(this) {
            *armed = None;
        }
    }
    let armed = *armed == Some(this);
    let focused = ui.memory(|m| m.has_focus(focus.id));
    let mut open = reset_click(&label) && clicked_on(&label);
    if focused {
        let (x, y) = (h.axis == Axis::X, h.axis == Axis::Y);
        let filter = egui::EventFilter { tab: false, horizontal_arrows: x, vertical_arrows: y, escape: false };
        ui.memory_mut(|m| m.set_focus_lock_filter(focus.id, filter));
        open |= ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Delete)) {
            gesture = Some(Gesture::Reset);
        }
    }
    if (focused || (armed && !ui.ctx().egui_wants_keyboard_input())) && !crate::modal::up(ui.ctx()) {
        let mods = ui.input(|i| i.modifiers);
        if !mods.alt && !mods.command && !mods.ctrl {
            let held = if mods.shift { Modifiers::SHIFT } else { Modifiers::NONE };
            let [up, down] = h.axis.keys().map(|k| ui.input_mut(|i| i.count_and_consume_key(held, k)));
            if up != down {
                gesture = Some(Gesture::Step { by: up as f32 - down as f32, fine: mods.shift, wheel: false });
            }
        }
    }
    let (typed, editing) = field(ui, h, open);
    if let Some(text) = typed {
        gesture = Some(Gesture::Typed(text));
    }
    // The app ends no gesture while a widget has the keyboard focus, so what starts one here ends the
    // one before: every gesture but a drag going on and a step right after a step.
    let goes_on = match gesture {
        Some(Gesture::Drag { started, .. }) => !started,
        Some(Gesture::Step { .. }) => app.builtin_editor.devices.wheeling,
        _ => false,
    };
    if gesture.is_some() && !goes_on {
        app.end_gesture();
    }
    if matches!(gesture, Some(Gesture::Step { .. })) {
        // Repeated steps merge into one undo step until a frame passes without one.
        app.builtin_editor.devices.wheel_now = true;
    }
    if hovered || dragged {
        ui.ctx().set_cursor_icon(h.axis.cursor());
    }
    let tip = format!("{} \u{b7} drag, Shift fine", h.name);
    let response = if dragged || editing {
        area
    } else {
        label.on_hover_text(tip.as_str());
        area.on_hover_text(tip.as_str())
    };
    HandleOut { gesture, response, active: hovered || dragged, editing }
}

/// The value field over the label (the knob's Value entry rule): opens on `h.entry`, Enter or a click
/// elsewhere commits, Escape cancels, an unchanged text writes nothing. Returns the committed text and
/// whether the field is open.
fn field(ui: &mut Ui, h: &Handle, open: bool) -> (Option<String>, bool) {
    let (edit_id, opened_id) = (h.id.with("editing"), h.id.with("opened"));
    let mut editing = ui.data(|d| d.get_temp::<String>(edit_id));
    let opened = open && editing.is_none();
    if opened {
        editing = Some(h.entry.to_string());
        ui.data_mut(|d| d.insert_temp(opened_id, h.entry.to_string()));
    }
    let Some(text) = editing.as_mut() else { return (None, false) };
    let font = tokens::VALUE.font_id(ui.ctx());
    let side = value_typing::margin(ui.ctx(), text, font.clone(), h.field.width(), 3.0);
    let edit =
        egui::TextEdit::singleline(text).font(font).margin(vec2(side, 1.0)).horizontal_align(egui::Align::Center).vertical_align(egui::Align::Center);
    let shown = ui
        .scope_builder(egui::UiBuilder::new().max_rect(h.field).layout(egui::Layout::centered_and_justified(egui::Direction::TopDown)), |ui| {
            edit.show(ui)
        })
        .inner;
    let typed = match value_typing::typing(ui, &shown.response.response, opened) {
        Typing::Open => {
            ui.data_mut(|d| d.insert_temp(edit_id, text.clone()));
            return (None, true);
        }
        Typing::Commit { .. } => {
            let unchanged = ui.data(|d| d.get_temp::<String>(opened_id)).is_some_and(|o| o == *text);
            (!unchanged).then(|| text.clone())
        }
        Typing::Cancel => None,
    };
    ui.data_mut(|d| {
        d.remove::<String>(edit_id);
        d.remove::<String>(opened_id);
    });
    (typed, false)
}
