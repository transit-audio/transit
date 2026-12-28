//! Theme tokens (plan 06 slice 5, ADR 0045): the device design language's dark set and its designed
//! light set, picked by View > Appearance (System follows the OS). Flat: graphite grounds,
//! one signal color for what you set, one mod color for modulation, no gradients, no shadows
//! beyond a 1 px separator. The values come from [`crate::tokens`], which mirrors tokens.json.
//!
//! Every color the studio UI paints comes from [`TOKENS`], which reads the theme of the frame
//! being drawn ([`set_current`], per thread, so tests on parallel threads stay hermetic).

use egui::Color32;
use std::cell::Cell;

/// View > Appearance: follow the OS, or pin dark or light. Kept in `UiState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    System,
    Dark,
    Light,
}

impl Appearance {
    pub const ALL: [Appearance; 3] = [Appearance::System, Appearance::Dark, Appearance::Light];

    pub fn label(self) -> &'static str {
        match self {
            Appearance::System => "System",
            Appearance::Dark => "Dark",
            Appearance::Light => "Light",
        }
    }

    /// Whether View > Appearance offers this choice: v0.7.0 ships dark only, so System and Light
    /// are shown unavailable until the light theme's design pass ([`LIGHT_SHIPS`]).
    pub fn available(self) -> bool {
        LIGHT_SHIPS || self == Appearance::Dark
    }

    /// The appearance the frame draws: the preference itself once light ships, Dark until then
    /// (a saved System or Light preference is kept in `ui.json` but not applied).
    pub fn effective(self) -> Appearance {
        if LIGHT_SHIPS { self } else { Appearance::Dark }
    }

    fn preference(self) -> egui::ThemePreference {
        match self {
            Appearance::System => egui::ThemePreference::System,
            Appearance::Dark => egui::ThemePreference::Dark,
            Appearance::Light => egui::ThemePreference::Light,
        }
    }
}

/// Whether the light theme ships: false for v0.7.0, which is dark only (ADR 0045). [`LIGHT`] is the
/// maintainer's designed set, in code and tested; the maintainer decides when it ships.
pub const LIGHT_SHIPS: bool = false;
/// The hover text on the unavailable System and Light choices.
pub const LIGHT_UNAVAILABLE_TIP: &str = "Returns with the light theme design pass";

/// Color tokens. Everything the studio UI paints takes its colors from here. The design names
/// come first (`docs/design/language`, [`crate::tokens`]); the older names after them read the
/// same values where the design has one (ADR 0045).
pub struct Tokens {
    /// `bg.window`: the window ground.
    pub bg_window: Color32,
    /// `bg.titlebar`: title bars, routing-row fill.
    pub bg_titlebar: Color32,
    /// `surface.panel`: panels.
    pub surface_panel: Color32,
    /// `surface.raised`: chips, model buttons, dropdowns on panels.
    pub surface_raised: Color32,
    /// `surface.inset`: display wells, value fields, segmented tracks.
    pub surface_inset: Color32,
    /// `surface.selected`: the selected segment.
    pub surface_selected: Color32,
    /// `knob.cap`: the knob face.
    pub knob_cap: Color32,
    /// `knob.capActive`: the knob face while held; the fader cap.
    pub knob_cap_active: Color32,
    /// `line.inset`: display-well borders.
    pub line_inset: Color32,
    /// `line.strong`: knob rim, pills, dashed add-row, the switch's off track.
    pub line_strong: Color32,
    /// `grid`: grid lines inside displays.
    pub grid: Color32,
    /// `text.muted`: control labels, section labels.
    pub text_muted: Color32,
    /// `text.faint`: meta, units, column headers.
    pub text_faint: Color32,
    /// `ink.ghost`: secondary traces; a disabled knob's arc.
    pub ink_ghost: Color32,
    /// `ink.arrow`: routing arrows, unused source dots; a disabled knob's pointer.
    pub ink_arrow: Color32,
    /// `signal`: what you set (value arcs, curves, selected outline, switch on).
    pub signal: Color32,
    /// `mod` (a Rust keyword, hence the long name): modulation rings, LFO traces, amounts, GR.
    pub modulation: Color32,
    /// `meter.ok`: level meters.
    pub meter_ok: Color32,
    /// `meter.hot`: clip and over only.
    pub meter_hot: Color32,
    /// The monitor and option toggles' on fill (`toggle.on.option.fill`).
    pub toggle_option_fill: Color32,
    /// An unavailable toggle's fill (`toggle.unavailable.fill`).
    pub toggle_unavailable_fill: Color32,
    /// The switch's knob when on (`switch.onKnob`).
    pub switch_on_knob: Color32,
    /// The default button's fill on hover and while pressed (`chrome.defaultButton`).
    pub default_button_hover: Color32,
    pub default_button_pressed: Color32,
    /// The hover fill of a button on a raised surface (`chrome.button.onRaised.hover`): a color of its own.
    pub on_raised_button_hover: Color32,
    /// `bg.window`.
    pub bg: Color32,
    /// `surface.panel`.
    pub panel: Color32,
    /// `surface.raised`.
    pub panel_raised: Color32,
    pub header: Color32,
    pub header_selected: Color32,
    pub lane: Color32,
    pub lane_alt: Color32,
    /// `lane.preCount`: translucent, darkens the lanes of the pre-count zone before bar 1.
    pub lane_pre_count: Color32,
    pub ruler: Color32,
    /// `line`: panel borders, arc tracks, and the 1 px separator between areas (the only
    /// "shadow" there is).
    pub line: Color32,
    pub grid_bar: Color32,
    pub grid_beat: Color32,
    /// Sub-beat grid lines (1/8 and finer): fainter than a beat line.
    pub grid_sub: Color32,
    /// `text`: primary text, values, pointers.
    pub text: Color32,
    /// `text.muted`.
    pub text_dim: Color32,
    /// `signal`, the one accent: selection, focus, active values.
    pub accent: Color32,
    /// `loop` (a Rust keyword, hence the long name): the loop region's own hue (#326), magenta, clear
    /// of signal, mod and the meter colors for every color-vision type. The brace, the ruler tint
    /// and the edges while Cycle is on, the Cycle button, and the piano roll's out-of-scale rows.
    pub loop_region: Color32,
    pub cursor: Color32,
    /// Record arm and the clip cap: `meter.hot`.
    pub record: Color32,
    /// Mute when on: `text` (the toggle is inverted).
    pub mute: Color32,
    /// Solo when on: `signal`.
    pub solo: Color32,
    /// Input monitoring and meter levels: `meter.ok`.
    pub monitor: Color32,
    /// `surface.raised`.
    pub button: Color32,
    /// The hover token: fill for hovered buttons and rows, one step above `surface.raised`
    /// (`knob.capActive`).
    pub button_hover: Color32,
    pub selection_outline: Color32,
    /// Keyboard focus ring (and the active pane's outline): `signal`.
    pub focus_ring: Color32,
    /// Dims what lies outside a range (piano roll past the clip end).
    pub overlay: Color32,
    /// Text on light fills and on dark fills ([`text_on`]); the dark ink is `bg.window`.
    pub ink_dark: Color32,
    pub ink_light: Color32,
    /// Light theme: clip bodies are the track color lightened, the name strip the track color.
    pub light_clips: bool,
}

/// One token set from the constants in scope (the dark or the light names of [`crate::tokens`]).
macro_rules! token_set {
    ($light_clips:expr) => {
        Tokens {
            bg_window: BG_WINDOW,
            bg_titlebar: BG_TITLEBAR,
            surface_panel: SURFACE_PANEL,
            surface_raised: SURFACE_RAISED,
            surface_inset: SURFACE_INSET,
            surface_selected: SURFACE_SELECTED,
            knob_cap: KNOB_CAP,
            knob_cap_active: KNOB_CAP_ACTIVE,
            line_inset: LINE_INSET,
            line_strong: LINE_STRONG,
            grid: GRID,
            text_muted: TEXT_MUTED,
            text_faint: TEXT_FAINT,
            ink_ghost: INK_GHOST,
            ink_arrow: INK_ARROW,
            signal: SIGNAL,
            modulation: MOD,
            meter_ok: METER_OK,
            meter_hot: METER_HOT,
            toggle_option_fill: TOGGLE_OPTION_FILL,
            toggle_unavailable_fill: TOGGLE_UNAVAILABLE_FILL,
            switch_on_knob: SWITCH_ON_KNOB,
            default_button_hover: DEFAULT_BUTTON_HOVER,
            default_button_pressed: DEFAULT_BUTTON_PRESSED,
            on_raised_button_hover: ON_RAISED_BUTTON_HOVER,
            bg: BG_WINDOW,
            panel: SURFACE_PANEL,
            panel_raised: SURFACE_RAISED,
            header: HEADER,
            header_selected: HEADER_SELECTED,
            lane: LANE,
            lane_alt: LANE_ALT,
            lane_pre_count: LANE_PRE_COUNT,
            ruler: RULER,
            line: LINE,
            grid_bar: GRID_BAR,
            grid_beat: GRID_BEAT,
            grid_sub: GRID_SUB,
            text: TEXT,
            text_dim: TEXT_MUTED,
            accent: SIGNAL,
            loop_region: LOOP_REGION,
            cursor: CURSOR,
            record: RECORD,
            mute: MUTE,
            solo: SOLO,
            monitor: MONITOR,
            button: SURFACE_RAISED,
            button_hover: BUTTON_HOVER,
            selection_outline: SELECTION_OUTLINE,
            focus_ring: FOCUS_RING,
            overlay: OVERLAY,
            ink_dark: INK_DARK,
            ink_light: INK_LIGHT,
            light_clips: $light_clips,
        }
    };
}

/// The design (`color` and `arrangement` in tokens.json).
pub const DARK: Tokens = {
    use crate::tokens::arrangement::*;
    use crate::tokens::color::*;
    use crate::tokens::component::*;
    token_set!(false)
};

/// The maintainer's designed light set (`colorLight` in tokens.json, #326): designed, not derived; the
/// same roles and hues as the dark set, text roles at 4.5:1 on panel and inset, marks at 3:1 on the
/// panel, `mod` a mark-only orange. v0.7.0 ships dark only ([`LIGHT_SHIPS`]): the set is in code and
/// tested, and the maintainer decides when it ships.
pub const LIGHT: Tokens = {
    use crate::tokens::color_light::*;
    token_set!(true)
};

thread_local! {
    static LIGHT_NOW: Cell<bool> = const { Cell::new(false) };
}

/// The tokens of the theme being drawn: `TOKENS.accent` reads dark or light.
pub struct Current;

impl std::ops::Deref for Current {
    type Target = Tokens;
    fn deref(&self) -> &Tokens {
        if LIGHT_NOW.with(Cell::get) { &LIGHT } else { &DARK }
    }
}

pub static TOKENS: Current = Current;

/// Draw with `theme`'s tokens from now on (this thread).
pub fn set_current(theme: egui::Theme) {
    LIGHT_NOW.with(|c| c.set(theme == egui::Theme::Light));
}

/// The theme the tokens currently read.
pub fn current() -> egui::Theme {
    if LIGHT_NOW.with(Cell::get) { egui::Theme::Light } else { egui::Theme::Dark }
}

/// The image tint that leaves a texture's own colors alone (the wordmark is never recolored).
pub const UNTINTED: Color32 = Color32::WHITE;

/// The spacing grid: margins and gaps are multiples of 8 px (4 px half steps inside dense rows).
pub const SPACE: f32 = 8.0;
/// Corner radius of buttons, cards, clips, menus and windows.
pub const RADIUS: f32 = 4.0;
/// Corner radius of small controls (header toggles, readouts, meters, send rows).
pub const RADIUS_SM: f32 = 2.0;
/// Keyboard focus ring width.
pub const FOCUS_W: f32 = 1.5;

/// Rounded top corners only (a card's title, a clip's name strip).
pub fn top_corners() -> egui::CornerRadius {
    top_corners_of(RADIUS)
}

/// Top corners rounded by `radius` (a device window's title bar inside the window's 8).
pub fn top_corners_of(radius: f32) -> egui::CornerRadius {
    let r = radius as u8;
    egui::CornerRadius { nw: r, ne: r, sw: 0, se: 0 }
}

/// Track list row metrics (Cubase-like density).
pub const RULER_H: f32 = 34.0;
pub const TRANSPORT_H: f32 = 40.0;
pub const STATUS_H: f32 = 22.0;
/// Height of a clip's header strip (its name and loop corner).
pub const CLIP_NAME_H: f32 = 18.0;
/// The shortest clip with a loop corner: the clip of the shortest row (24 points, less the 2 between
/// rows), since the corner is the only gesture that loops a clip. It is moved by the rest of its
/// header and the 4 points under it. A shorter clip (in a take lane) trims at its edges and moves
/// everywhere else. The waveform, notes and fades need more: a body of their own over 4 points.
pub const CLIP_HEADER_MIN_H: f32 = CLIP_NAME_H + 4.0;

/// egui's own widgets in `t`'s colors, by the application chrome rules (#326, the maintainer's
/// second design document; `chrome` in tokens.json): flat graphite, no shadows.
///
/// - Buttons are borderless `surface.raised`; hover `button.hover`; pressed `surface.selected`
///   with no signal edge (a bordered control is a latching toggle, never a button).
/// - Popups (menus, combo lists, tooltips) take `window_fill`, `surface.raised`, with a 1 px
///   `line.strong` edge; windows and dialogs override the fill with `surface.panel` ([`window`],
///   [`crate::chrome::modal`]).
/// - Scroll bars float: a thin `ink.ghost` handle at rest that widens on hover to `ink.arrow` on a
///   `surface.panel` track and reads `text.faint` while dragged. egui paints the handle from the
///   widget states' `bg_fill`, which buttons never read (they paint `weak_bg_fill`).
/// - egui shares one stroke and one fill between buttons, text fields, combo boxes and checkboxes,
///   so fields and checks take theirs from a scope at the call site ([`crate::chrome::field`],
///   [`crate::chrome::checkbox`]).
fn visuals(t: &Tokens, light: bool) -> egui::Visuals {
    use crate::tokens::chrome as c;
    let mut v = if light { egui::Visuals::light() } else { egui::Visuals::dark() };
    let none = egui::Stroke::NONE;
    let text = egui::Stroke::new(1.0, t.text);
    v.panel_fill = t.surface_panel;
    v.window_fill = t.surface_raised;
    v.window_stroke = egui::Stroke::new(1.0, t.line_strong);
    // The topmost window's title bar would take `widgets.open`; every title bar is `bg.titlebar`.
    v.window_highlight_topmost = false;
    // The scroll bar's track on hover (egui paints it from `extreme_bg_color`); text fields keep the
    // inset well through `text_edit_bg_color`.
    v.extreme_bg_color = t.surface_panel;
    v.text_edit_bg_color = Some(t.surface_inset);
    v.code_bg_color = t.surface_inset;
    v.faint_bg_color = t.lane_alt;
    // Placeholders and a menu row's shortcut.
    v.weak_text_color = Some(t.text_faint);
    v.selection.bg_fill = t.signal.gamma_multiply(if light { c::SELECTION_ALPHA_LIGHT } else { c::SELECTION_ALPHA_DARK });
    v.selection.stroke = egui::Stroke::new(FOCUS_W, t.focus_ring);
    v.hyperlink_color = t.signal;
    // A warning is `text` and a triangle; an error adds `meter.hot` ([`crate::chrome::Severity`]).
    v.warn_fg_color = t.text;
    v.error_fg_color = t.meter_hot;
    v.disabled_alpha = DISABLED_ALPHA;
    v.widgets.noninteractive.bg_fill = t.surface_panel;
    v.widgets.noninteractive.weak_bg_fill = t.surface_panel;
    v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, t.line);
    v.widgets.noninteractive.fg_stroke = text;
    // (weak_bg_fill: the button face; bg_fill: the scroll handle in that state.)
    for (w, face, handle) in [
        (&mut v.widgets.inactive, t.surface_raised, t.ink_ghost),
        (&mut v.widgets.hovered, t.button_hover, t.ink_arrow),
        (&mut v.widgets.active, t.surface_selected, t.text_faint),
        (&mut v.widgets.open, t.button_hover, t.ink_arrow),
    ] {
        w.weak_bg_fill = face;
        w.bg_fill = handle;
        w.bg_stroke = none;
        w.fg_stroke = text;
    }
    // Flat: no shadows (the 1 px edge is the only lift).
    v.window_shadow = egui::Shadow::NONE;
    v.popup_shadow = egui::Shadow::NONE;
    v.window_corner_radius = egui::CornerRadius::same(c::RADIUS_WINDOW as u8);
    v.menu_corner_radius = egui::CornerRadius::same(c::RADIUS_POPUP as u8);
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = egui::CornerRadius::same(c::RADIUS_CONTROL as u8);
        w.expansion = 0.0;
    }
    v
}

/// egui dims a disabled widget by this alpha. The chrome document gives disabled text `ink.arrow`;
/// `text` at this alpha over `surface.raised` lands on `ink.arrow`'s role (nearer to it than to
/// `text.faint` or `text.muted`), the nearest egui's one dimming factor comes.
pub const DISABLED_ALPHA: f32 = 0.3;

/// The spacing grid and the chrome's metrics on egui's own widgets.
fn spacing(st: &mut egui::Style) {
    use crate::tokens::chrome as c;
    let sp = &mut st.spacing;
    sp.item_spacing = egui::vec2(SPACE, SPACE / 2.0);
    // A button has 12 px a side and is 26 high with a Sans label: egui sizes a button from its
    // label and padding (at least `interact_size.y`, which also sets the height of every
    // horizontal row and grid row, so it keeps egui's 18). The chrome's own buttons
    // ([`crate::chrome::button`], [`crate::chrome::default_button`]) are exactly 26.
    sp.button_padding = egui::vec2(c::BUTTON_PADDING[1], BUTTON_PAD_Y);
    sp.menu_margin = egui::Margin::same(c::POPUP_PADDING as i8);
    sp.window_margin = egui::Margin::same(SPACE as i8);
    sp.indent = 2.0 * SPACE;
    // egui's window close button is `icon_width` square (so are checkboxes and radio buttons, which
    // [`crate::chrome::checkbox`] sizes itself).
    sp.icon_width = WINDOW_CLOSE_SIZE;
    // Floating scroll bars: 4 px at rest, 8 px on hover, 2 px from the edge, round ends.
    sp.scroll = egui::style::ScrollStyle {
        floating: true,
        bar_width: c::SCROLL_HOVER,
        floating_width: c::SCROLL_REST,
        floating_allocated_width: 0.0,
        handle_min_length: c::SCROLL_MIN_HANDLE,
        bar_inner_margin: c::SCROLL_INSET,
        bar_outer_margin: c::SCROLL_INSET,
        foreground_color: false,
        dormant_background_opacity: 0.0,
        active_background_opacity: 0.0,
        interact_background_opacity: 1.0,
        dormant_handle_opacity: 1.0,
        active_handle_opacity: 1.0,
        interact_handle_opacity: 1.0,
        ..sp.scroll
    };
    st.interaction.tooltip_delay = c::TOOLTIP_DELAY_MS as f32 / 1000.0;
    // egui sizes a window's title bar, and the close button inside it, from `TextStyle::Heading`.
    // transit draws no other heading, so Heading is the window-title size too (#206).
    let title = egui::FontId::proportional(WINDOW_TITLE_SIZE);
    st.text_styles.insert(window_title_style(), title.clone());
    st.text_styles.insert(egui::TextStyle::Heading, title);
    // Button labels: Sans 12.
    st.text_styles.insert(egui::TextStyle::Button, egui::FontId::proportional(BUTTON_TEXT_SIZE));
}

/// Button labels, points (Sans 500 12 in the chrome document).
pub const BUTTON_TEXT_SIZE: f32 = 12.0;
/// A button's vertical padding. egui sizes a button from its label (the Body style, a 16 px row
/// in Plex Sans) and this padding, so an egui button is about 24 high: the nearest that still fits
/// the 24 px rows of dense tables (the MIDI Mappings window). The chrome's own buttons are exactly
/// 26 ([`crate::chrome::button`], [`crate::chrome::default_button`]).
pub const BUTTON_PAD_Y: f32 = 4.0;
/// egui's spacing before the chrome (#206 to #326), kept by device windows until their migration
/// (326-M): 8 px button sides, 2 px above and below.
pub const DEVICE_BUTTON_PADDING: egui::Vec2 = egui::vec2(SPACE, SPACE / 4.0);

/// Window title text: Body (13) plus one point, so a title reads as a label of the window and
/// not as a heading, at 1.0 and at 1.5 scale (the bar scales with the text and the margins).
pub const WINDOW_TITLE_SIZE: f32 = 14.0;
/// The close button's hit area, points (egui's default is 14; 22 would also grow every checkbox).
pub const WINDOW_CLOSE_SIZE: f32 = 18.0;
/// Margin above a window's title text (the content margin stays [`SPACE`]). The bar is 26 px at
/// 1.0 scale: the title row (17 px) plus [`WINDOW_TITLE_PAD_TOP`] plus [`WINDOW_TITLE_PAD_BOTTOM`]
/// plus the 2 px of stroke and slack egui adds (#232; #206 had 2 and 2, a 23 px bar).
pub const WINDOW_TITLE_PAD_TOP: i8 = 3;
/// Margin below a window's title text, see [`WINDOW_TITLE_PAD_TOP`].
pub const WINDOW_TITLE_PAD_BOTTOM: i8 = 4;
/// Margin between a window's side edge and the chevron or close hit box (was [`SPACE`], 8, in
/// #206). The title text keeps egui's item spacing (8 px) from the chevron.
pub const WINDOW_TITLE_PAD_X: i8 = 10;

/// The text style of window titles (registered by [`apply`]).
pub fn window_title_style() -> egui::TextStyle {
    egui::TextStyle::Name("window-title".into())
}

/// Every internal window in ui-studio starts here (a source-scan test forbids the plain
/// `egui::Window` constructor elsewhere): its title is in the window-title text style and its
/// title bar has a tight vertical margin; the content keeps the theme's window margin (#206). Its
/// collapse and close controls are Lucide icons ([`crate::title_bar`], #227).
pub fn window<'a>(ctx: &egui::Context, title: impl Into<String>) -> crate::title_bar::Window<'a> {
    use crate::tokens::chrome as c;
    let body = egui::Margin::symmetric(c::TOOL_BODY_PADDING[1] as i8, c::TOOL_BODY_PADDING[0] as i8);
    framed(ctx, title, body)
}

/// A device's window (a built-in instrument or effect panel): [`window`]'s frame and title bar
/// with the device body's own 8 px margin; the device language's A bar replaces the title bar
/// when the panel migrates (#326, 326-M).
pub fn device_window<'a>(ctx: &egui::Context, title: impl Into<String>) -> crate::title_bar::Window<'a> {
    framed(ctx, title, egui::Margin::same(SPACE as i8)).button_padding(DEVICE_BUTTON_PADDING)
}

/// The frame of a migrated device's window (see [`device_panel_window`]).
pub fn device_panel_frame() -> egui::Frame {
    let t = &TOKENS;
    egui::Frame::new()
        .fill(t.bg_window)
        .stroke(egui::Stroke::new(1.0, t.line_strong))
        .corner_radius(crate::tokens::chrome::RADIUS_WINDOW)
        .shadow(egui::epaint::Shadow::NONE)
        .inner_margin(egui::Margin::ZERO)
}

/// A migrated device's window (326-M, the device language's window rule): no egui title bar (the
/// device draws its 52 px A bar), the `bg.window` ground its panels sit on as cards, a 1 px
/// `line.strong` edge, the panel radius, no shadow and no margin (the bar and the footer run edge
/// to edge).
pub fn device_panel_window<'a>(title: impl Into<String>) -> crate::title_bar::Window<'a> {
    let frame = device_panel_frame();
    let text = egui::RichText::new(title);
    crate::title_bar::Window::new(egui::Window::new(text).frame(frame).title_bar(false)).collapsible(false)
}

/// The application chrome's window (#326): `surface.panel` with a 1 px `line.strong` edge and the
/// panel radius, no shadow; the compact title bar on `bg.titlebar` with a 1 px `line` below it
/// ([`crate::title_bar`] paints the line); the body inside `body`.
fn framed<'a>(ctx: &egui::Context, title: impl Into<String>, body: egui::Margin) -> crate::title_bar::Window<'a> {
    let style = ctx.global_style();
    let t = &TOKENS;
    let frame = egui::Frame::window(&style).fill(t.surface_panel).inner_margin(body);
    // The title frame keeps the window's 1 px edge (egui paints it over the window's own, and it
    // keeps the bar 26 high, #232); [`crate::title_bar`] paints the `line` along its bottom.
    let title_frame = egui::Frame::window(&style).fill(t.bg_titlebar).inner_margin(egui::Margin {
        left: WINDOW_TITLE_PAD_X,
        right: WINDOW_TITLE_PAD_X,
        top: WINDOW_TITLE_PAD_TOP,
        bottom: WINDOW_TITLE_PAD_BOTTOM,
    });
    // A context the theme was never applied to (a fresh one in a test) has no such style.
    let text = egui::RichText::new(title);
    let text =
        if style.text_styles.contains_key(&window_title_style()) { text.text_style(window_title_style()) } else { text.size(WINDOW_TITLE_SIZE) };
    crate::title_bar::Window::new(egui::Window::new(text).frame(frame).title_frame(title_frame))
}

/// The layer of the `theme::modal_window` dialog titled `title` (egui derives a window's id from
/// `Atoms::text()`, an `Option`: the `Some` is part of the hash).
pub(crate) fn modal_window_layer(title: &str) -> egui::LayerId {
    egui::LayerId::new(egui::Order::Foreground, egui::Id::new(Some(title)))
}

/// The layer the scrim of the dialog titled `title` paints on (one scrim per dialog, so two
/// dialogs can be up at once, each over its own).
pub(crate) fn modal_scrim_layer(title: &str) -> egui::LayerId {
    egui::LayerId::new(egui::Order::Foreground, egui::Id::new(("modal_scrim", title)))
}

/// A dialog (the design language's modal rule; #244, #770): [`window`], centered and fixed, over
/// the `overlay` scrim. The scrim covers the main window's whole content in the foreground order,
/// so it dims every panel and every other window behind the dialog; the dialog is egui's modal
/// layer ([`crate::title_bar::Window::modal`]), so the views behind it see the dialog's layer under
/// the pointer (their wheel, zoom and drag handling asks `Ui::rect_contains_pointer`, which is
/// false there), take no click and no keyboard focus, and the app's shortcuts wait. A wheel over
/// the dialog itself reaches only the dialog's own scroll areas. The scrim catches the clicks
/// outside the dialog in a widget of its own (egui's hit test does not ask the modal layer), while
/// its area only hovers, so a click on it never raises it over the dialog. Call it each frame the
/// dialog is shown, as `window`. Each dialog has its own scrim, so a dialog over another covers
/// it as well.
pub fn modal_window<'a>(ctx: &egui::Context, title: impl Into<String>) -> crate::title_bar::Window<'a> {
    let title: String = title.into();
    let scrim = modal_scrim_layer(&title);
    egui::Area::new(scrim.id)
        .order(egui::Order::Foreground)
        .fixed_pos(ctx.content_rect().min)
        // The area itself only hovers: a click on it would raise it over the dialog.
        .sense(egui::Sense::hover())
        .show(ctx, |ui| {
            let r = ctx.content_rect();
            ui.set_clip_rect(r);
            // egui's hit test ignores the modal layer: this widget, above every panel and window,
            // is what catches a click or a drag outside the dialog.
            ui.allocate_rect(r, egui::Sense::click_and_drag());
            // The chrome's scrim: a dialog dims what it covers (`overlay`), it does not lift.
            ui.painter().rect_filled(r, 0.0, TOKENS.overlay);
        });
    let layer = modal_window_layer(&title);
    window(ctx, title).modal(layer, scrim)
}

/// Install both themes' visuals and follow `appearance`'s effective choice (System: the OS
/// setting, through egui's `system_theme`; Dark only while [`LIGHT_SHIPS`] is false). Call when
/// the appearance changes; [`follow`] runs every frame.
pub fn apply(ctx: &egui::Context, appearance: Appearance) {
    install(ctx);
    ctx.set_theme(appearance.effective().preference());
    set_current(ctx.theme());
}

/// Both themes' visuals and spacing.
fn install(ctx: &egui::Context) {
    for (theme, tokens) in [(egui::Theme::Dark, &DARK), (egui::Theme::Light, &LIGHT)] {
        ctx.style_mut_of(theme, |st| {
            st.visuals = visuals(tokens, theme == egui::Theme::Light);
            spacing(st);
        });
    }
}

/// Draw `theme` whatever ships: the widget kit's tests check both token sets.
#[cfg(test)]
pub(crate) fn apply_pinned(ctx: &egui::Context, theme: egui::Theme) {
    install(ctx);
    ctx.set_theme(theme);
    set_current(theme);
}

/// Point the tokens at the theme egui resolved for this frame (System follows the OS live).
pub fn follow(ctx: &egui::Context) {
    set_current(ctx.theme());
}

/// White (`toward_white`) or black at `alpha`: a translucent tint that lightens or darkens whatever
/// it is painted over.
pub fn tint(toward_white: bool, alpha: u8) -> Color32 {
    if toward_white { Color32::from_white_alpha(alpha) } else { Color32::from_black_alpha(alpha) }
}

/// WCAG relative luminance of an opaque color.
pub fn luminance(c: Color32) -> f32 {
    let lin = |x: u8| {
        let v = f32::from(x) / 255.0;
        if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
}

/// WCAG contrast ratio of two opaque colors (1 to 21).
pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// A readable text color on `bg`: whichever of the dark and light inks contrasts more.
pub fn text_on(bg: Color32) -> Color32 {
    let t = &TOKENS;
    if contrast(t.ink_dark, bg) >= contrast(t.ink_light, bg) { t.ink_dark } else { t.ink_light }
}

/// A clip's colors from its track color: (body, name strip, name text). Dark theme: the track
/// color as the body under a darker strip; light theme: a lightened body under a strip in the
/// track color. The strip is nudged darker or lighter until its name reads at 4.5:1.
pub fn clip_colors(base: Color32, selected: bool) -> (Color32, Color32, Color32) {
    let t = &TOKENS;
    let (body, mut strip) = if t.light_clips {
        let body = lighten(base, if selected { 0.25 } else { 0.4 });
        (body, if selected { darken(base, 0.08) } else { base })
    } else {
        let body = if selected { lighten(base, 0.12) } else { base };
        (body, darken(body, 0.22))
    };
    for _ in 0..20 {
        let ink = text_on(strip);
        if contrast(ink, strip) >= 4.5 {
            break;
        }
        strip = if ink == t.ink_light { darken(strip, 0.06) } else { lighten(strip, 0.06) };
    }
    (body, strip, text_on(strip))
}

/// `c` mixed toward black by `k` (0..1).
pub fn darken(c: Color32, k: f32) -> Color32 {
    let f = (1.0 - k).clamp(0.0, 1.0);
    Color32::from_rgb((f32::from(c.r()) * f) as u8, (f32::from(c.g()) * f) as u8, (f32::from(c.b()) * f) as u8)
}

/// `c` mixed toward white by `k` (0..1).
pub fn lighten(c: Color32, k: f32) -> Color32 {
    let k = k.clamp(0.0, 1.0);
    let m = |x: u8| (f32::from(x) + (255.0 - f32::from(x)) * k) as u8;
    Color32::from_rgb(m(c.r()), m(c.g()), m(c.b()))
}

pub fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// The family apps/transit installs for numbers (IBM Plex Mono Medium).
const MONO_MEDIUM: &str = crate::tokens::FAMILY_MONO_MEDIUM;

/// Notes, once a frame, which of the design's font families exist (an egui font id naming a
/// family that was not installed panics, and tests and `--no-fonts` runs have only the defaults).
pub fn probe_fonts(ctx: &egui::Context) {
    let mask = ctx.fonts(|f| {
        let families = f.families();
        crate::tokens::FAMILIES
            .iter()
            .enumerate()
            .filter(|(_, n)| families.contains(&egui::FontFamily::Name((**n).into())))
            .fold(0u8, |m, (i, _)| m | 1 << i)
    });
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("transit-font-families"), mask));
}

/// Whether the app installed the font family `name` (as of the last [`probe_fonts`]).
pub fn has_family(ctx: &egui::Context, name: &str) -> bool {
    let mask = ctx.data(|d| d.get_temp::<u8>(egui::Id::new("transit-font-families"))).unwrap_or(0);
    crate::tokens::FAMILIES.iter().position(|n| *n == name).is_some_and(|i| mask & 1 << i != 0)
}

/// Digits for clocks and readouts: `mono-medium` where the app installed it, else Monospace.
pub fn mono(ctx: &egui::Context, size: f32) -> egui::FontId {
    if has_family(ctx, MONO_MEDIUM) { egui::FontId::new(size, egui::FontFamily::Name(MONO_MEDIUM.into())) } else { egui::FontId::monospace(size) }
}
