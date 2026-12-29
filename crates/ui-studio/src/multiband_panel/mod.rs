//! Multiband Dynamics' editor in the design language (#448, ADR 0053 slice 3a: the panel's first
//! installment), in the shared device window ([`crate::device_editor::window`], content-sized, no
//! resize handle). The specification is the README's Multiband Dynamics section and the
//! `multibandDynamics` tokens.
//!
//! Anatomy: A, the shared 52 px title bar (its preset browser names `Neutral` on a fresh insert,
//! #816; its bypass is the insert's); B, the hero panel ([`hero`]): the label row (`MAIN`, `BANDS`,
//! and, while the enabled device applies no dynamics, the neutral hint 12 after `BANDS`), the main
//! column (Depth, Time, Downward, Upward), then in signal order In, the three band columns with the crossover gutters between them, and Out. Each band column has its header
//! (name, the range between its used crossovers, solo and power), its meter group and its Gain;
//! In and Out their meters and the Input and Output knobs, Out the total gain change; the label row
//! ends with the meters' `PEAK · AVG`. What the meters show and when is [`meters`]. Then the Band
//! detail section bar,
//! collapsed with its summary ([`detail`]), and the footer with the load readout.
//!
//! What waits (ADR 0053, Slices 3b, 3c and 5): the frequency strip's place is an empty plot well (its
//! axis, the crossover handles and the band responses are installment 2); the threshold meters draw
//! no handles (installment 3) and the ratio line's row is reserved, empty (installment 3); Band
//! detail does not open (slice 5).
//!
//! Every control writes through `StudioApp::set_builtin_param` (merged while the pointer is held,
//! so a drag is one undo step), takes MIDI Learn and its help entry, and records a
//! [`RowLayout`] in the window's [`EditorLayout`]. The panel's own record is [`MultibandLayout`].

pub(crate) mod detail;
mod handle;
mod hero;
pub(crate) mod meters;
pub(crate) mod note;
mod strip;
mod thresholds;
pub mod window;

#[cfg(test)]
mod controls_tests;
#[cfg(test)]
mod detail_tests;
#[cfg(test)]
mod hero_tests;
#[cfg(test)]
mod meters_tests;
#[cfg(test)]
mod rendered_tests;
#[cfg(test)]
mod strip_tests;
#[cfg(test)]
mod test_rig;
#[cfg(test)]
mod thresholds_tests;
#[cfg(test)]
mod width_tests;

use crate::StudioApp;
use crate::builtin_editor::{EditorLayout, RowLayout};
use crate::device_editor::title_bar::TitleLayout;
use crate::device_editor::{Dev, bipolar, child, set};
use crate::help::Id;
use crate::theme::TOKENS;
use crate::tokens::{self, layout as space, radius};
use crate::widgets::{self, knob, r4};
use egui::{Align2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use transit_model::TrackId;

pub use detail::{CardRecord, DetailRecord};
pub use hero::{BandRecord, IoRecord};
pub use meters::{GainRecord, LevelRecord};
pub use strip::{CrossoverRecord, StripRecord};
pub use thresholds::{HandleRecord, ThresholdRecord};

/// Multiband Dynamics' plug-in id.
pub const MULTIBAND: &str = "multiband_dynamics";

/// The design width (`multibandDynamics.designWidth`): the content lays out at this width and
/// narrower windows shrink the three band columns together down to [`MIN_WIDTH`].
pub const DESIGN_WIDTH: f32 = tokens::multiband::DESIGN_WIDTH;
/// The narrowest the window's content lays out (`width_tests`, the 326-X method): the narrowest
/// multiple of 8 at which, at 1 and 1.5 pixels per point and every knob at the widest value it
/// prints, no label, readout, header text or button meets its neighbor or leaves its column.
/// Measured: at 1,104 Band detail's four knobs no longer fit their cards at either scale.
pub const MIN_WIDTH: f32 = 1112.0;
/// The footer under the content.
pub const FOOTER_H: f32 = 32.0;

/// The bands in signal order: parameter prefix and name.
pub const BANDS: [(&str, &str); 3] = [("low", "Low"), ("mid", "Mid"), ("high", "High")];

/// Whether `plugin`'s editor is this panel.
pub fn handles(plugin: &str) -> bool {
    plugin == MULTIBAND
}

/// The help entry of a control the panel draws.
pub fn help(param: &str) -> Option<Id> {
    Some(match param {
        "depth" => Id::MultibandDepth,
        "time" => Id::MultibandTime,
        "downward" => Id::MultibandDownward,
        "upward" => Id::MultibandUpward,
        "input" => Id::MultibandInput,
        "output" => Id::MultibandOutput,
        "xover_low" | "xover_high" => Id::MultibandCrossover,
        _ => match param.split_once('_')? {
            ("low" | "mid" | "high", "gain") => Id::MultibandBandGain,
            ("low" | "mid" | "high", "solo") => Id::MultibandBandSolo,
            ("low" | "mid" | "high", "on") => Id::MultibandBandOn,
            ("low" | "mid" | "high", "thr_down") => Id::MultibandDownThreshold,
            ("low" | "mid" | "high", "thr_up") => Id::MultibandUpThreshold,
            ("low" | "mid" | "high", "ratio_down") => Id::MultibandDownRatio,
            ("low" | "mid" | "high", "ratio_up") => Id::MultibandUpRatio,
            ("low" | "mid" | "high", "attack") => Id::MultibandAttack,
            ("low" | "mid" | "high", "release") => Id::MultibandRelease,
            _ => return None,
        },
    })
}

/// The text a knob prints: Time as a factor (`x1.00`, ADR 0053 decision 5: `Unit::None`, the panel
/// prints the `x`), every other parameter as its row does.
pub fn value_text(app: &StudioApp, p: &transit_dsp::ParamInfo, v: f32) -> String {
    if p.id == "time" { format!("x{v:.2}") } else { crate::middle_c::param_text(p, v, app.ui.middle_c) }
}

/// One knob as last drawn: the parameter it reads, its label and the kit's record.
#[derive(Debug, Clone)]
pub struct KnobRecord {
    pub param: String,
    pub label: String,
    pub knob: knob::KnobLayout,
}

/// A button as last drawn (a band's solo or power): the parameter it toggles, its rect, whether it
/// is on and its ink (the power glyph's, the solo letter's).
#[derive(Debug, Clone)]
pub struct ButtonRecord {
    pub param: String,
    pub rect: [f32; 4],
    pub on: bool,
    pub ink: egui::Color32,
}

/// A meter well as last drawn: its name (`low.gain_change`, `low.threshold`, `in.0`, ...), its rect
/// and how many fills were drawn in it (none while its meter is at rest or the device bypassed).
#[derive(Debug, Clone)]
pub struct WellRecord {
    pub name: String,
    pub rect: [f32; 4],
    pub fills: usize,
}

/// The whole panel as last drawn, for the tests.
#[derive(Debug, Clone, Default)]
pub struct MultibandLayout {
    pub window: [f32; 4],
    pub title: TitleLayout,
    /// The hero panel.
    pub hero: [f32; 4],
    /// The label row's labels (`MAIN`, `BANDS`, `Meters`) and where they sit.
    pub labels: Vec<(String, [f32; 4])>,
    /// The ballistics choice at the label row's right end (`PEAK · AVG`).
    pub choice: Option<widgets::segmented::SegmentedLayout>,
    /// The neutral hint in the label row, 12 after `BANDS`, while shown (#816).
    pub neutral_hint: Option<(String, [f32; 4])>,
    /// Every column: `main`, `in`, `low`, `gutter.0`, `mid`, `gutter.1`, `high`, `out`.
    pub columns: Vec<(String, [f32; 4])>,
    /// The body's opacity: `alpha.disabledSection` while the device is bypassed.
    pub opacity: f32,
    /// The frequency strip's plot and its label row, and what is drawn in them.
    pub strip: [f32; 4],
    pub strip_labels: [f32; 4],
    pub crossovers: StripRecord,
    /// The refused edit's note as shown and where it sits.
    pub note: Option<(String, [f32; 4])>,
    pub bands: Vec<BandRecord>,
    pub io: Vec<IoRecord>,
    /// The total gain change readout under Out as printed and where it sits, while shown.
    pub total: Option<(String, [f32; 4])>,
    /// The gutters' dividers.
    pub dividers: Vec<[f32; 4]>,
    pub knobs: Vec<KnobRecord>,
    pub buttons: Vec<ButtonRecord>,
    pub wells: Vec<WellRecord>,
    /// Whether the panel read the tap's band meters this frame (never while bypassed).
    pub meters_read: bool,
    /// The handle whose value field is open (it keeps Escape).
    pub typing: Option<egui::Id>,
    /// Band detail: its bar and, while open, its panel.
    pub detail: DetailRecord,
    pub summary: String,
    pub load: String,
    pub footer: [f32; 4],
}

impl MultibandLayout {
    /// The knob that reads `param`.
    pub fn knob(&self, param: &str) -> Option<&KnobRecord> {
        self.knobs.iter().find(|k| k.param == param)
    }

    /// The button that toggles `param`.
    pub fn button(&self, param: &str) -> Option<&ButtonRecord> {
        self.buttons.iter().find(|b| b.param == param)
    }

    /// The column named `name`.
    pub fn column(&self, name: &str) -> Option<[f32; 4]> {
        self.columns.iter().find(|c| c.0 == name).map(|c| c.1)
    }

    /// The band named `name` (`Low`, `Mid`, `High`).
    pub fn band(&self, name: &str) -> Option<&BandRecord> {
        self.bands.iter().find(|b| b.name == name)
    }

    /// The range band `name`'s header prints (empty for no such band).
    pub fn range_of(&self, name: &str) -> String {
        self.band(name).map(|b| b.range.clone()).unwrap_or_default()
    }
}

/// What every control does after drawing: its help entry, its MIDI Learn menu and mark, the value
/// it set, and its row in the window's record (`control` is the rect a row's click lands on).
pub(crate) fn finish(
    app: &mut StudioApp,
    ui: &Ui,
    dev: Dev,
    id: &str,
    resp: &egui::Response,
    control: Rect,
    new: Option<f32>,
    lay: &mut EditorLayout,
) {
    let Some(p) = dev.param(id) else { return };
    if let Some(h) = help(id) {
        crate::help::hover(ui, resp, h);
    }
    if let Some(c) = crate::midi_learn::plugin_control(dev.key.1, p.id) {
        crate::chrome::context_menu(resp, app.learn_checks(dev.key.0, &c))
            .id(resp.id.with("learn_ctx"))
            .show(|ui| app.midi_learn_menu(ui, dev.key.0, c.clone()));
        crate::midi_learn::mark(app, ui.painter(), resp.rect, dev.key.0, c);
    }
    if let Some(v) = new {
        set(app, dev, p.id, v);
    }
    let shown = value_text(app, p, new.map_or_else(|| dev.value(app, p.id), |v| p.clamp(v)));
    lay.rows.push(RowLayout { param: p.id.to_string(), control: r4(control), value: shown });
}

/// The text typed into `p`'s field as the parameter reads it: Time's printed `x` dropped.
pub fn typed_text<'a>(p: &transit_dsp::ParamInfo, s: &'a str) -> &'a str {
    let t = s.trim();
    if p.id == "time" { t.strip_prefix(['x', 'X', '\u{d7}']).unwrap_or(t) } else { t }
}

/// The id of the knob of `param` on the insert `uid` (its value field is `id.with("editing")`).
pub fn knob_id(uid: u64, param: &str) -> egui::Id {
    egui::Id::new(("multiband_knob", uid, param))
}

/// A knob of `size` for parameter `id`, centered on `cx` with its top at `top`, mapped through the
/// parameter's range and taper; its value field opens on the stored value (the Value entry rule).
#[allow(clippy::too_many_arguments)]
pub(crate) fn knob_at(
    app: &mut StudioApp,
    ui: &mut Ui,
    dev: Dev,
    id: &str,
    label: &str,
    size: knob::Size,
    cx: f32,
    top: f32,
    lay: &mut EditorLayout,
    out: &mut MultibandLayout,
) {
    knob_with(app, ui, dev, id, label, size, cx, top, None, lay, out);
}

/// [`knob_at`] with a sub-label's row between the label and the value (blank for an empty `sub`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn knob_with(
    app: &mut StudioApp,
    ui: &mut Ui,
    dev: Dev,
    id: &str,
    label: &str,
    size: knob::Size,
    cx: f32,
    top: f32,
    sub: Option<&str>,
    lay: &mut EditorLayout,
    out: &mut MultibandLayout,
) {
    let c = knob::cell_with(size, sub.is_some());
    let cell = Rect::from_min_size(pos2(cx - c.x / 2.0, top), c);
    let Some(p) = dev.param(id) else { return };
    let v = dev.value(app, id);
    let text = value_text(app, p, v);
    let entry = crate::device_editor::entry_text(p, v, app.ui.middle_c);
    let k = knob::Knob {
        size,
        label,
        value_text: &text,
        edit_text: Some(&entry),
        round_text: None,
        value: p.to_normalized(v),
        default: p.to_normalized(p.default),
        // Time is bipolar about x1.00 at 12 o'clock (its log taper puts x1.00 at the center).
        bipolar: bipolar(p) || p.id == "time",
        modulation: None,
        disabled: false,
        sub,
        live: None,
    };
    let mut ch = child(ui, cell);
    let shown = knob::show(&mut ch, knob_id(dev.uid(), p.id), &k);
    // Typing reads the parameter's own number; Time also takes the factor as it prints (`x2.5`).
    let typed = shown.typed.as_deref().map(|s| typed_text(p, s));
    let new = crate::device_editor::gesture_value(p, shown.value, shown.reset, typed, app.ui.middle_c);
    if shown.wheeled {
        // A wheel gesture's nudges merge into one undo step while the wheel keeps coming.
        app.builtin_editor.devices.wheel_now = true;
    }
    finish(app, &ch, dev, p.id, &shown.response, shown.response.rect, new, lay);
    out.knobs.push(KnobRecord { param: p.id.to_string(), label: label.to_string(), knob: shown.layout });
}

/// The accessible name and state of a band's solo or power button: the parameter's (`Low Solo`).
fn name_toggle(resp: &egui::Response, dev: Dev, param: &str, on: bool) {
    let name = dev.param(param).map_or("", |p| p.name);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, on, name));
}

/// A band's power button (24 square, `surface.panel` with a 1 px `line`, the power glyph 12 in
/// `signal` while the band runs and `text.faint` while it is off): toggles `param`.
pub(crate) fn power_button(app: &mut StudioApp, ui: &mut Ui, dev: Dev, param: &str, rect: Rect, lay: &mut EditorLayout, out: &mut MultibandLayout) {
    let t = &TOKENS;
    let on = dev.on(app, param);
    let resp = ui.interact(rect, egui::Id::new(("multiband_power", dev.uid(), param)), Sense::click());
    name_toggle(&resp, dev, param, on);
    let fill = if resp.hovered() { t.button_hover } else { t.surface_panel };
    ui.painter().rect(rect, radius::SEGMENT, fill, Stroke::new(1.0, t.line), StrokeKind::Inside);
    let ink = if on { t.signal } else { t.text_faint };
    crate::icons::paint(ui.painter(), rect.center(), crate::icons::Icon::Power, tokens::multiband::POWER_GLYPH, ink);
    let new = resp.clicked().then_some(if on { 0.0 } else { 1.0 });
    finish(app, ui, dev, param, &resp, rect, new, lay);
    out.buttons.push(ButtonRecord { param: param.to_string(), rect: r4(rect), on, ink });
}

/// A band's solo button (the toggle's solo role, `S`, 24 square): toggles `param`.
pub(crate) fn solo_button(app: &mut StudioApp, ui: &mut Ui, dev: Dev, param: &str, rect: Rect, lay: &mut EditorLayout, out: &mut MultibandLayout) {
    let on = dev.on(app, param);
    let mut c = child(ui, rect);
    let tg = widgets::toggle::show(
        &mut c,
        egui::Id::new(("multiband_solo", dev.uid(), param)),
        "S",
        widgets::toggle::Role::Solo,
        on,
        true,
        Some(rect.width()),
    );
    name_toggle(&tg.response, dev, param, on);
    finish(app, ui, dev, param, &tg.response, rect, tg.toggled.then_some(if on { 0.0 } else { 1.0 }), lay);
    let (_, ink, _) = widgets::toggle::colors(widgets::toggle::Role::Solo, on, true);
    out.buttons.push(ButtonRecord { param: param.to_string(), rect: r4(rect), on, ink });
}

/// A panel card: `surface.panel`, 1 px `line`, the panel radius. Returns the inner rect (the
/// panel padding, 14 by 16, inside).
pub(crate) fn panel(ui: &Ui, rect: Rect) -> Rect {
    let t = &TOKENS;
    ui.painter().rect(rect, radius::PANEL, t.surface_panel, Stroke::new(1.0, t.line), StrokeKind::Inside);
    rect.shrink2(vec2(space::PANEL_PADDING[1], space::PANEL_PADDING[0]))
}

/// A section label (`label.section`, `text.muted`) at `at` with `align`; returns its rect.
pub(crate) fn section_label(ui: &Ui, at: egui::Pos2, align: Align2, text: &str) -> Rect {
    widgets::role_text(ui.painter(), &tokens::LABEL_SECTION, text, TOKENS.text_muted, align, at)
}

/// The panel's content height at `width` (the window's inside), for the window's size (every
/// frame). It does not depend on the width: the band columns shrink sideways only.
pub fn content_height(app: &StudioApp, ctx: &egui::Context, key: (TrackId, usize), _width: f32) -> f32 {
    app.builtin_at(key).map_or(0.0, |ins| body_height() + note::height(app, &ins) + detail::height(app, ctx))
}

/// The body's height without a note and with Band detail collapsed: the paddings, the hero, the gap
/// and the section bar.
pub fn body_height() -> f32 {
    2.0 * space::WINDOW_PADDING + hero::height() + space::PANEL_GAP + widgets::section_bar::HEIGHT
}

/// Draws the panel's body (below the title bar, above the footer) into `ui`.
pub(crate) fn body(app: &mut StudioApp, ui: &mut Ui, dev: Dev, lay: &mut EditorLayout, out: &mut MultibandLayout) {
    // The window's inside: its width less the frame's edge (never under the minimum's).
    let width = ui.available_width().max(window::min_width(app) - crate::device_window::edge().x);
    let origin = ui.cursor().min;
    // Bypassed, the panel dims and stays editable (README, States).
    out.opacity = if meters::state(app, dev).bypassed { tokens::alpha::DISABLED_SECTION } else { 1.0 };
    ui.multiply_opacity(out.opacity);
    let w = width - 2.0 * space::WINDOW_PADDING;
    let x = origin.x + space::WINDOW_PADDING;
    let mut y = origin.y + space::WINDOW_PADDING;
    hero::show(app, ui, dev, Rect::from_min_size(pos2(x, y), vec2(w, hero::height())), lay, out);
    y += hero::height() + space::PANEL_GAP;
    if let Some(text) = note::text(app, dev.ins) {
        out.note = Some(note::show(ui, Rect::from_min_size(pos2(x, y), vec2(w, tokens::multiband::NOTE_ROW)), &text));
        y += tokens::multiband::NOTE_ROW + space::PANEL_GAP;
    }
    let bar = Rect::from_min_size(pos2(x, y), vec2(w, widgets::section_bar::HEIGHT));
    y += widgets::section_bar::HEIGHT + detail::show(app, ui, dev, bar, lay, out) + space::WINDOW_PADDING;
    ui.allocate_rect(Rect::from_min_max(origin, pos2(origin.x + width, y)), Sense::hover());
}

/// The footer: the audio load on the right (`text.faint`, 11). The device is transit's own, so the
/// footer carries no credit.
pub(crate) fn footer(app: &StudioApp, ui: &mut Ui, rect: Rect, _lay: &mut EditorLayout, out: &mut MultibandLayout) {
    let t = &TOKENS;
    let p = ui.painter();
    p.line_segment([rect.left_top(), rect.right_top()], Stroke::new(1.0, t.line));
    out.footer = r4(rect);
    out.load = format!("Audio load {}", crate::load_readout::percent_text(app.telemetry.snap.current_load_ppm));
    widgets::role_text(
        p,
        &tokens::READOUT_DISPLAY,
        &out.load,
        t.text_faint,
        Align2::RIGHT_CENTER,
        pos2(rect.max.x - space::WINDOW_PADDING, rect.center().y),
    );
}
