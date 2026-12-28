//! Options > Settings… (Ctrl+,): one window over the settings the menus hold (#973), with a list of
//! categories on the left and a search field over all of them. It stores nothing of its own: a row
//! reads and writes the same value as its menu item, through the same command where there is one,
//! and every change applies at once. Audio Devices, whose device choices wait for Apply, and Keyboard
//! Shortcuts keep their own windows; their rows open them.

use crate::StudioApp;
use crate::arrange::{R4, r4};
use crate::help::Id as HelpId;
use crate::theme::TOKENS;
use serde_json::{Value, json};

/// The window's title, which is also what its layer is named after.
const TITLE: &str = "Settings";
/// The categories' column (as in Audio Devices) and the gap after it.
const SIDEBAR_WIDTH: f32 = 130.0;
const GAP: f32 = 16.0;
/// The column of controls at the right of the rows, and the width of a list in it.
const CONTROL_WIDTH: f32 = 150.0;
const COMBO_WIDTH: f32 = 110.0;
/// A slider's rail, which leaves room for its value in the column.
const SLIDER_WIDTH: f32 = 60.0;
/// Narrower than this (a small screen, a high interface zoom) the categories go above the rows.
const TWO_COLUMNS: f32 = 440.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Category {
    #[default]
    General,
    Appearance,
    Audio,
    Recording,
    Keyboard,
    Session,
}

impl Category {
    pub(crate) const ALL: [Self; 6] = [Self::General, Self::Appearance, Self::Audio, Self::Recording, Self::Keyboard, Self::Session];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Audio => "Audio",
            Self::Recording => "Recording",
            Self::Keyboard => "Keyboard",
            Self::Session => "This session",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Setting {
    PluginWindows,
    MiddleC,
    CheckForUpdates,
    Appearance,
    InterfaceZoom,
    AudioDevices,
    LowLatency,
    MonitorArmed,
    CountIn,
    ThinAfterWrite,
    KeyboardShortcuts,
    TouchReturn,
}

/// What a row says and where it belongs.
struct Text {
    category: Category,
    name: &'static str,
    about: &'static str,
    /// More words the search finds the row by: its menu, and what other programs call it.
    keywords: &'static str,
}

impl Setting {
    pub(crate) const ALL: [Self; 12] = [
        Self::PluginWindows,
        Self::MiddleC,
        Self::CheckForUpdates,
        Self::Appearance,
        Self::InterfaceZoom,
        Self::AudioDevices,
        Self::LowLatency,
        Self::MonitorArmed,
        Self::CountIn,
        Self::ThinAfterWrite,
        Self::KeyboardShortcuts,
        Self::TouchReturn,
    ];

    const fn text(self) -> Text {
        let (category, name, about, keywords) = match self {
            Self::PluginWindows => (
                Category::General,
                "Plug-in Windows Follow transit",
                "Plug-in windows hide, return and come to the front with transit's window.",
                "window editor vst clap taskbar",
            ),
            Self::MiddleC => {
                (Category::General, "Middle C", "The name of MIDI note 60. Changes names on screen only.", "options octave note names c3 c4 midi")
            }
            Self::CheckForUpdates => (
                Category::General,
                "Check for New Versions on Launch",
                "One anonymous request to GitHub's public API.",
                "help update release privacy",
            ),
            Self::Appearance => (Category::Appearance, "Appearance", "System and Light return with the light theme.", "view theme dark light color"),
            Self::InterfaceZoom => (
                Category::Appearance,
                "Interface zoom",
                "The size of the whole interface. Plug-in windows keep their own scale.",
                "view scale text bigger larger accessibility",
            ),
            Self::AudioDevices => (
                Category::Audio,
                "Audio Devices",
                "Device, sample rate, buffer size, input and output paths, MIDI sync.",
                "driver interface asio wasapi jack alsa coreaudio soundcard hardware insert latency limit clock i/o",
            ),
            Self::LowLatency => (
                Category::Audio,
                "Low Latency",
                "Bypasses effects that delay live playing by more than the limit in Audio Devices.",
                "options delay armed monitored monitoring plug-in",
            ),
            Self::MonitorArmed => (
                Category::Audio,
                "Monitor Armed Tracks",
                "Hear an armed audio track while stopped and while recording.",
                "input monitoring direct listen",
            ),
            Self::CountIn => (Category::Recording, "Count-in", "Counts in before a recording starts.", "transport metronome click pre-roll bar"),
            Self::ThinAfterWrite => (
                Category::Recording,
                "Thin after write",
                "Removes redundant automation points when a write pass ends.",
                "automation breakpoints simplify",
            ),
            Self::KeyboardShortcuts => (Category::Keyboard, "Keyboard Shortcuts", "Every key and what it does.", "help keys hotkeys bindings"),
            Self::TouchReturn => (
                Category::Session,
                "Touch return ramp",
                "How long a released Touch control takes to return to its automation.",
                "file session settings automation ramp time",
            ),
        };
        Text { category, name, about, keywords }
    }

    const fn help(self) -> Option<HelpId> {
        match self {
            Self::MiddleC => Some(HelpId::OptionsMiddleC),
            Self::LowLatency => Some(HelpId::OptionsLowLatency),
            Self::MonitorArmed => Some(HelpId::OptionsMonitorArmed),
            Self::TouchReturn => Some(HelpId::AutomationTouchReturn),
            _ => None,
        }
    }

    /// Why the setting cannot change now; its row then says this in place of its description.
    fn unavailable(self, app: &StudioApp) -> Option<&'static str> {
        match self {
            Self::CheckForUpdates => app.update_check_unavailable(),
            Self::LowLatency => app.record_engaged().then_some(crate::low_latency::REFUSED_RECORDING),
            _ => None,
        }
    }
}

/// The settings that hold every word of `query`, in the categories' order.
pub(crate) fn matching(query: &str) -> Vec<Setting> {
    let query = query.to_lowercase();
    let found = |s: &Setting| {
        let t = s.text();
        let all = [t.name, t.about, t.keywords, t.category.label()].join(" ").to_lowercase();
        query.split_whitespace().all(|word| all.contains(word))
    };
    Setting::ALL.into_iter().filter(found).collect()
}

/// The window as last drawn, for `ui.inspect` and tests.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Layout {
    pub open: bool,
    pub window: R4,
    pub search: R4,
    /// The category shown; `None` while a search shows its results.
    pub category: Option<&'static str>,
    pub categories: Vec<(&'static str, R4)>,
    /// Each row's name, its control, and whether the control takes input.
    pub rows: Vec<(&'static str, R4, bool)>,
}

#[derive(Default)]
pub struct State {
    open: bool,
    /// Asked for since the last frame: come to the front with the keyboard in the search field.
    summoned: bool,
    query: String,
    category: Category,
    pub layout: Layout,
}

/// Raises the `theme::window` titled `title`: one that is open already may be behind another.
fn raise(ctx: &egui::Context, title: &str) {
    ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, egui::Id::new(Some(title))));
}

impl StudioApp {
    /// `window.settings {value?}`: open or close the window (without `value` it flips). Opening it
    /// starts a new search, also when it is open already.
    pub(crate) fn toggle_settings(&mut self, value: Option<bool>) -> Value {
        let s = &mut self.settings_window;
        s.open = value.unwrap_or(!s.open);
        s.summoned = s.open;
        s.query.clear();
        json!({"open": s.open})
    }
}

pub(crate) fn window(app: &mut StudioApp, ctx: &egui::Context) {
    app.settings_window.layout = Layout::default();
    if !app.settings_window.open {
        return;
    }
    let summoned = std::mem::take(&mut app.settings_window.summoned);
    let screen = ctx.content_rect();
    // One size whatever is shown, so nothing moves under the pointer while typing.
    let size = egui::vec2((screen.width() - 60.0).clamp(220.0, 600.0), (screen.height() - 120.0).clamp(80.0, 250.0));
    let mut lay = Layout { open: true, ..Layout::default() };
    let mut open = true;
    // egui keeps a window's largest size: without a limit it would not shrink with the screen. The
    // limit counts what is around the body too: the padding and 1 px edge, the title bar, the search.
    use crate::tokens::chrome as c;
    let [pad_y, pad_x] = c::TOOL_BODY_PADDING;
    let limit = size + egui::vec2(2.0 * pad_x + 2.0, c::TITLE_BAR_HEIGHT + 2.0 * pad_y + 2.0 + c::CONTROL_HEIGHT + 2.0 * crate::theme::SPACE);
    let shown = crate::theme::window(ctx, TITLE)
        .max_size(limit)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_pos(screen.center() - size / 2.0)
        .show(ctx, |ui| {
            ui.set_width(size.x);
            let escaped = search(app, ui, summoned, &mut lay);
            ui.add_space(crate::theme::SPACE);
            if size.x < TWO_COLUMNS {
                egui::ScrollArea::vertical().max_height(size.y).auto_shrink([false, false]).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| categories(&mut app.settings_window, ui, &mut lay));
                    ui.add_space(crate::theme::SPACE);
                    rows(app, ui, &mut lay);
                });
                return escaped;
            }
            ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Min), |ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                ui.vertical(|ui| {
                    ui.set_width(SIDEBAR_WIDTH);
                    categories(&mut app.settings_window, ui, &mut lay);
                });
                ui.vertical(|ui| {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| rows(app, ui, &mut lay));
                });
            });
            escaped
        });
    if let Some(r) = shown {
        lay.window = r4(r.response.rect);
        open &= r.inner != Some(true);
    }
    if summoned {
        raise(ctx, TITLE);
    }
    app.settings_window.open = open;
    lay.open = open;
    app.settings_window.layout = lay;
}

/// The search field. Escape in it clears the text; with nothing typed it closes the window (true).
fn search(app: &mut StudioApp, ui: &mut egui::Ui, summoned: bool, lay: &mut Layout) -> bool {
    let query = &mut app.settings_window.query;
    let field = crate::chrome::text_field(ui, egui::TextEdit::singleline(query).hint_text("Search settings").desired_width(f32::INFINITY));
    lay.search = r4(field.rect);
    if summoned {
        field.request_focus();
    }
    // The field gives the keyboard up on Escape before this reads the key, hence the raw events.
    if !field.lost_focus() || !ui.input(|i| crate::shortcuts::hit_raw(i, crate::shortcuts::Action::DialogCancel)) {
        return false;
    }
    if query.is_empty() {
        return true;
    }
    query.clear();
    field.request_focus();
    false
}

fn categories(state: &mut State, ui: &mut egui::Ui, lay: &mut Layout) {
    let searching = !state.query.trim().is_empty();
    lay.category = (!searching).then(|| state.category.label());
    for c in Category::ALL {
        let b = crate::chrome_pick::option_label(ui, !searching && state.category == c, c.label());
        lay.categories.push((c.label(), r4(b.rect)));
        if b.clicked() {
            // The way back from a search, too.
            state.category = c;
            state.query.clear();
        }
    }
}

/// The category's settings, or the ones a search finds under their categories' names.
fn rows(app: &mut StudioApp, ui: &mut egui::Ui, lay: &mut Layout) {
    let query = app.settings_window.query.trim().to_owned();
    let found = matching(&query);
    if found.is_empty() {
        ui.label(egui::RichText::new("No setting matches.").color(TOKENS.text_dim));
        return;
    }
    let category = app.settings_window.category;
    for c in Category::ALL.into_iter().filter(|c| !query.is_empty() || *c == category) {
        let settings: Vec<_> = found.iter().copied().filter(|s| s.text().category == c).collect();
        if settings.is_empty() {
            continue;
        }
        crate::bounce_in_place::section_label(ui, c.label());
        if c == Category::Session {
            crate::bounce_in_place::hint_line(ui, "Saved in the session, not on this computer.");
        }
        ui.add_space(crate::theme::SPACE / 2.0);
        for s in settings {
            row(app, ui, s, lay);
        }
        ui.add_space(crate::theme::SPACE);
    }
}

fn row(app: &mut StudioApp, ui: &mut egui::Ui, setting: Setting, lay: &mut Layout) {
    let text = setting.text();
    let why = setting.unavailable(app);
    ui.push_id(text.name, |ui| {
        ui.horizontal_top(|ui| {
            // The scroll bar floats over the last points of the row.
            let words = (ui.available_width() - CONTROL_WIDTH - GAP - crate::theme::SPACE).max(80.0);
            let name = ui
                .vertical(|ui| {
                    ui.set_width(words);
                    let name = ui.label(egui::RichText::new(text.name).color(TOKENS.text));
                    crate::bounce_in_place::hint_line(ui, why.unwrap_or(text.about));
                    name
                })
                .inner;
            let size = egui::vec2(CONTROL_WIDTH, crate::tokens::chrome::CONTROL_HEIGHT);
            ui.allocate_ui_with_layout(size, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let r = ui.add_enabled_ui(why.is_none(), |ui| control(app, ui, setting)).inner.labelled_by(name.id);
                if let Some(id) = setting.help() {
                    crate::help::hover(ui, &r, id);
                }
                lay.rows.push((text.name, r4(r.rect), why.is_none()));
            });
        });
    });
    ui.add_space(crate::theme::SPACE);
}

/// The setting's control; a change is made here, as the setting's menu item makes it.
fn control(app: &mut StudioApp, ui: &mut egui::Ui, setting: Setting) -> egui::Response {
    match setting {
        Setting::PluginWindows => command_check(app, ui, app.ui.editors_follow, "window.editors_follow"),
        Setting::LowLatency => command_check(app, ui, app.ui.low_latency, "options.low_latency"),
        Setting::MonitorArmed => command_check(app, ui, app.ui.monitor_armed, "options.monitor_armed"),
        Setting::CheckForUpdates => crate::chrome::checkbox(ui, &mut app.ui.check_for_updates, ""),
        Setting::CountIn => crate::chrome::checkbox(ui, &mut app.ui.count_in, ""),
        Setting::ThinAfterWrite => crate::chrome::checkbox(ui, &mut app.ui.thin_after_write, ""),
        Setting::MiddleC => {
            let current = app.ui.middle_c;
            let options = transit_midi::MiddleC::ALL.map(|m| (m, m.label().to_owned(), true));
            let (r, picked) = choice(ui, current.label(), current, &options);
            if let Some(m) = picked {
                let _ = app.run("options.middle_c", json!({"value": m.label()}));
            }
            r
        }
        Setting::Appearance => {
            let current = app.ui.appearance.effective();
            let options = crate::theme::Appearance::ALL.map(|a| (a, a.label().to_owned(), a.available()));
            let (r, picked) = choice(ui, current.label(), current, &options);
            if let Some(a) = picked {
                app.ui.appearance = a;
            }
            r
        }
        Setting::InterfaceZoom => {
            // The menu's steps; the keys reach other values, which the face then shows.
            let zoom = app.ui.ui_zoom;
            let options = [1.0, 1.25, 1.5, 1.75, 2.0].map(|z: f32| (z, format!("{:.0}%", z * 100.0), true));
            // Checked within the menu's tolerance: 99.8% shows as 100% and is not that step.
            let current = options.iter().map(|o| o.0).find(|z| (z - zoom).abs() < 0.001).unwrap_or(zoom);
            let (r, picked) = choice(ui, &format!("{:.0}%", zoom * 100.0), current, &options);
            if let Some(z) = picked {
                app.set_interface_zoom(ui.ctx(), z);
            }
            r
        }
        Setting::AudioDevices => {
            let (r, _) = crate::chrome::button(ui, "Open…");
            if r.clicked() {
                // An open window keeps the changes that wait there for Apply.
                if !app.audio_devices.open {
                    app.open_audio_devices();
                }
                raise(ui.ctx(), "Audio Devices");
            }
            r
        }
        Setting::KeyboardShortcuts => {
            let (r, _) = crate::chrome::button(ui, "Open…");
            if r.clicked() {
                app.ui.show_shortcuts = true;
            }
            r
        }
        Setting::TouchReturn => {
            ui.spacing_mut().slider_width = SLIDER_WIDTH;
            crate::menus::session_settings::touch_return(app, ui, "")
        }
    }
}

fn command_check(app: &mut StudioApp, ui: &mut egui::Ui, mut on: bool, command: &str) -> egui::Response {
    let r = crate::chrome::checkbox(ui, &mut on, "");
    if r.changed() {
        // A refusal is on the status line, and the check shows the stored value in the next frame.
        let _ = app.run(command, json!({"value": on}));
    }
    r
}

/// A list of `options` (value, text, whether it can be picked) and the one picked in this frame.
fn choice<T: Copy + PartialEq>(ui: &mut egui::Ui, shown: &str, current: T, options: &[(T, String, bool)]) -> (egui::Response, Option<T>) {
    let mut picked = None;
    let r = crate::chrome_pick::Combo::new("choice", shown).width(COMBO_WIDTH).show(ui, |ui| {
        for (value, text, available) in options {
            let row = ui.add_enabled_ui(*available, |ui| crate::chrome_pick::choice_label(ui, *value == current, text)).inner;
            if row.clicked() {
                picked = Some(*value);
            }
        }
    });
    (r.response, picked)
}

#[cfg(test)]
#[path = "settings_window_tests.rs"]
mod tests;
