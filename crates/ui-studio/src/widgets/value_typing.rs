//! The one rule for typing into a value field (#484; `docs/design/language`, Typing a value):
//! Enter commits, Escape cancels, and a click anywhere else commits and hands the keyboard back,
//! as Ableton's and Logic's value fields do (a typed value is kept when the field is left, Escape
//! is the only way to give it up).
//!
//! The field asks for the keyboard once, in the frame it opens, and never again: a press elsewhere
//! takes the focus away from it (egui's surrender on a press outside the focused widget), and the
//! field ends its typing in the frame it sees that, so the next field, the browser's search or the
//! app's shortcuts get the keys at once. A field that asked every frame took the focus back in the
//! same frame the press gave it away, and kept the whole app's keyboard until Enter or Escape.

/// Whether `resp`'s widget holds the keyboard: egui's own focus. `Response::has_focus` also asks
/// that the window report focus, and macOS can report a window that takes the keys as unfocused
/// (egui-winit reads `Window::has_focus`, key window and active app, at each focus event: winit
/// #4371, egui #7588). A field that asks for the keyboard until it has it, or drops its text when
/// it has not, decided by that would select its text again, or drop it, on every frame: it took
/// one character at a time. Every field asks this instead (`clippy.toml` disallows the other).
pub fn holds_keyboard(resp: &egui::Response) -> bool {
    resp.ctx.memory(|m| m.has_focus(resp.id))
}

/// What the typing does after this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Typing {
    /// Still typing: the field keeps the keyboard.
    Open,
    /// Enter, or the field let go of the keyboard (a click elsewhere): apply the text. `enter`
    /// says which, for a caller that keeps a refused text open after Enter only.
    Commit { enter: bool },
    /// Escape, or the field came back without the keyboard it never let go of here (it was not
    /// drawn for a while): give the text up.
    Cancel,
}

/// Whether the cancel key (`Action::ReadoutCancel`, Escape) was pressed this frame, read from the
/// raw events: a text field gives its focus up on Escape before a window's keys run, and the
/// window may consume the key. The keys come from the shortcut table.
pub fn escaped(ui: &egui::Ui) -> bool {
    crate::modal::reaches(ui) && ui.input(|i| crate::shortcuts::hit_raw(i, crate::shortcuts::Action::ReadoutCancel))
}

/// The typing's state after this frame for the field `resp` (a `TextEdit` drawn this frame).
/// `opened`: the typing began this frame; the field asks for the keyboard then, and only then (a
/// caller that opens the field with its text selected asks before drawing it as well: egui drops
/// the selection of a field drawn without the keyboard).
pub fn typing(ui: &egui::Ui, resp: &egui::Response, opened: bool) -> Typing {
    if opened {
        resp.request_focus();
        return Typing::Open;
    }
    if escaped(ui) {
        return Typing::Cancel;
    }
    if holds_keyboard(resp) {
        Typing::Open
    } else if resp.lost_focus() {
        Typing::Commit { enter: crate::modal::reaches(ui) && ui.input(|i| crate::shortcuts::hit_raw(i, crate::shortcuts::Action::ReadoutApply)) }
    } else {
        Typing::Cancel
    }
}

/// What a value field opens on (the maintainer's decision, 2026-12-10: a rounded display that
/// keeps the stored precision and never changes the value by opening): the exact text when it
/// fits the room inside the field's box, else the rounded text the control shows when it is not
/// being edited, so a field never shows a clipped number. `exact` is kept when the field opened
/// rounded: it is the field's tooltip. Either way the field compares its text with the text it
/// opened on, so leaving it unchanged writes nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opening {
    pub text: String,
    /// The exact text, when the field opened on the rounded one.
    pub exact: Option<String>,
}

/// Room left for the text cursor at the end of a selected text, so a text that just fits does not
/// scroll by the cursor's width.
pub const CURSOR_ROOM: f32 = 2.0;

/// The [`Opening`] of a field whose box is `room` points wide, drawn in `font` (measured at the
/// context's current scale); the field's margins give way to a text that fits ([`margin`]).
pub fn opening(ctx: &egui::Context, exact: String, rounded: &str, font: egui::FontId, room: f32) -> Opening {
    if exact == rounded || text_width(ctx, &exact, font) <= room - CURSOR_ROOM {
        Opening { text: exact, exact: None }
    } else {
        Opening { text: rounded.to_string(), exact: Some(exact) }
    }
}

/// The width of `text` laid out on one line in `font`, in points.
pub fn text_width(ctx: &egui::Context, text: &str, font: egui::FontId) -> f32 {
    ctx.fonts_mut(|f| f.layout_no_wrap(text.to_string(), font, egui::Color32::WHITE).size().x)
}

/// The side margin of a field `box_w` wide holding `text`: `max`, given way down to 0 so a text that
/// fits the box (with [`CURSOR_ROOM`]) is not pushed out of it by the margins. The text stays
/// centered, so a short text looks the same either way.
pub fn margin(ctx: &egui::Context, text: &str, font: egui::FontId, box_w: f32, max: f32) -> f32 {
    ((box_w - text_width(ctx, text, font) - CURSOR_ROOM) / 2.0).clamp(0.0, max)
}
