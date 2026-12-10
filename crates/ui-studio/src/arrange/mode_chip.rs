//! The track's automation mode on its header (#516): a chip 3 points left of A, so A, M, S, R and
//! I keep their columns on every track. The mode governs every lane of the track, so it lives on
//! the track's header and never on a lane header. Touch, Latch and Write show at all times, lanes
//! open or closed, in the Record arm fill and told apart by the word; Off and Read show only while
//! the track's lanes are shown (A on), in the off-toggle look. Where the word would leave the name
//! less than `modeChip.nameFloor`, a writing mode takes the letter form (T, L, W), and narrower
//! still a dot on A's top-right corner; Off and Read have no narrow form. A pick from its menu runs
//! `mix.automation_mode` for the track (one undo step); A's right-click menu (Shift+F10 on the
//! focused A) and the track menu's Automation Mode submenu carry the same list, so every form can
//! be reached. A compact header (no A) shows a writing mode as the letter left of its toggles from
//! 24 points and as the mini letter tile beside its status dot under 24 (`compact_header`).

use super::*;
use crate::automation::{MODES, mode_label};
use crate::tokens::track_header as th;
use transit_model::AutomationMode;

/// How the chip is drawn on a header.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChipForm {
    /// Not shown: Off or Read with the lanes hidden, or no room for the word.
    #[default]
    None,
    /// The mode's word, `modeChip.width` wide.
    Word,
    /// The first letter of a writing mode, toggle-sized.
    Letter,
    /// A filled dot on A's top-right corner (a writing mode with no room for the letter).
    Dot,
    /// The mini letter tile right of the name: a writing mode on a compact header under 24
    /// points, which has no toggles and no room for the letter chip.
    Mini,
}

/// Does `m` record automation while playing?
pub(crate) fn writing(m: AutomationMode) -> bool {
    matches!(m, AutomationMode::Touch | AutomationMode::Latch | AutomationMode::TouchLatch | AutomationMode::Write)
}

/// The chip's form on a full header whose A toggle starts `a_left` points from the header's left
/// edge and whose name starts `name_left` points from it.
pub(crate) fn form(mode: AutomationMode, lanes_shown: bool, a_left: f32, name_left: f32) -> ChipForm {
    let writes = writing(mode);
    if !writes && !lanes_shown {
        return ChipForm::None;
    }
    let room = |chip: f32| a_left - th::CHIP_GAP - chip - th::NAME_GAP - name_left;
    if room(th::CHIP_WIDTH) >= th::NAME_FLOOR {
        ChipForm::Word
    } else if !writes {
        ChipForm::None
    } else if room(th::LETTER_WIDTH) >= th::NAME_FLOOR {
        ChipForm::Letter
    } else {
        ChipForm::Dot
    }
}

/// Where the chip goes on a full header and where the name's room ends (absolute x).
#[derive(Debug, Clone, Copy)]
pub(super) struct Place {
    pub form: ChipForm,
    pub chip: Option<Rect>,
    pub name_end: f32,
}

/// The chip's place on the full header `r` whose A toggle is `a` and whose name starts at
/// `name_x` (absolute).
pub(super) fn place(app: &StudioApp, t: &Track, r: Rect, a: Rect, name_x: f32) -> Place {
    let shown = app.ui.auto_shown.contains(&t.id);
    let form = form(t.mixer.automation_mode, shown, a.min.x - r.min.x, name_x - r.min.x);
    let width = match form {
        ChipForm::Word => Some(th::CHIP_WIDTH),
        ChipForm::Letter => Some(th::LETTER_WIDTH),
        ChipForm::None | ChipForm::Dot | ChipForm::Mini => None,
    };
    let chip = width.map(|w| Rect::from_min_size(pos2(a.min.x - th::CHIP_GAP - w, r.min.y + th::CHIP_TOP), vec2(w, th::CHIP_HEIGHT)));
    let name_end = chip.map_or(a.min.x, |c| c.min.x) - th::NAME_GAP;
    Place { form, chip, name_end }
}

/// The dot form's rect: on A's top-right corner.
pub(super) fn dot_rect(a: Rect) -> Rect {
    Rect::from_center_size(pos2(a.max.x - 1.5, a.min.y + 0.5), vec2(th::DOT, th::DOT))
}

/// Paints the chip (or the dot) of `place` and handles its clicks. Called after A is painted, so
/// the dot lies over it.
#[allow(clippy::too_many_arguments)]
pub(super) fn show(app: &mut StudioApp, ui: &mut Ui, p: &egui::Painter, t: &Track, place: Place, a: Rect, list: Rect, row: &mut TrackRow) {
    let mode = t.mixer.automation_mode;
    row.mode_form = place.form;
    row.mode_text = mode_label(mode).into();
    match (place.form, place.chip) {
        (ChipForm::Dot, _) => {
            let d = dot_rect(a);
            p.circle_stroke(d.center(), th::DOT / 2.0 + th::DOT_RING / 2.0, Stroke::new(th::DOT_RING, header_fill(app, t)));
            p.circle_filled(d.center(), th::DOT / 2.0, TOKENS.record);
            row.mode_chip = r4(d);
        }
        (ChipForm::Word | ChipForm::Letter, Some(b)) => {
            chip(app, ui, p, t, b, place.form, list, row);
        }
        _ => {}
    }
}

/// The header's own fill (the dot's ring).
fn header_fill(app: &StudioApp, t: &Track) -> Color32 {
    let s = app.engine.session();
    if s.edit.selected_tracks.contains(&t.id) || app.chosen_track() == Some(t.id) { TOKENS.header_selected } else { TOKENS.header }
}

/// The chip button `b` in `form` (the word, the letter, or the mini tile's letter): its look, its
/// tooltip, its menu.
#[allow(clippy::too_many_arguments)]
pub(super) fn chip(app: &mut StudioApp, ui: &mut Ui, p: &egui::Painter, t: &Track, b: Rect, form: ChipForm, list: Rect, row: &mut TrackRow) {
    let mode = t.mixer.automation_mode;
    let resp = ui.interact(b.intersect(list), ui.id().with(("mode_chip", t.id.0)), Sense::click());
    crate::help::hover(ui, &resp, crate::help::Id::ArrangeHeaderMode);
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let (fill, ink) = look(mode, resp.hovered(), open);
    let (radius, font) = if form == ChipForm::Mini { (th::MINI_RADIUS, th::MINI_FONT) } else { (th::CHIP_RADIUS, th::CHIP_FONT) };
    p.rect_filled(b, radius, fill);
    let word = mode_label(mode);
    let text = if form == ChipForm::Word { word } else { &word[..1] };
    p.text(b.center(), Align2::CENTER_CENTER, text, font.font_id(ui.ctx()), ink);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, true, format!("Automation mode: {word}")));
    let resp = resp.on_hover_text(format!("Automation mode: {word}. Click to change"));
    row.mode_chip = r4(b);
    row.mode_chip_id = Some(resp.id);
    let picked = crate::chrome_pick::dropdown(&resp).width(196.0).show(|ui| menu_rows(app, ui, mode)).and_then(|r| r.inner);
    apply(app, t.id, mode, picked);
}

/// The chip's fill and ink for `mode`: the Record arm fill for a writing mode (its fill kept on
/// hover and while open), the off-toggle look for Off and Read.
pub(crate) fn look(mode: AutomationMode, hovered: bool, open: bool) -> (Color32, Color32) {
    if writing(mode) {
        (TOKENS.record, theme::text_on(TOKENS.record))
    } else {
        let fill = if open {
            TOKENS.surface_selected
        } else if hovered {
            TOKENS.button_hover
        } else {
            TOKENS.button
        };
        (fill, if mode == AutomationMode::Off { TOKENS.text_faint } else { TOKENS.text_muted })
    }
}

/// The mode menu's rows: the five words with the current one checked, then the note that the mode
/// is the whole track's. Returns the mode picked. Every row goes into `arrange.menu`.
pub(super) fn menu_rows(app: &mut StudioApp, ui: &mut Ui, mode: AutomationMode) -> Option<AutomationMode> {
    let mut picked = None;
    for m in MODES {
        let b = crate::menus::check_button(ui, m == mode, mode_label(m));
        app.arrange.menu.push(crate::mixer::MenuItem::at(ui, mode_label(m).into(), m.label().into(), b.rect));
        if b.clicked() {
            picked = Some(m);
            ui.close();
        }
    }
    ui.separator();
    let note = crate::chrome::menu_note(ui, egui::RichText::new(th::MENU_NOTE).color(TOKENS.text_faint).size(11.0));
    app.arrange.menu.push(crate::mixer::MenuItem::at(ui, th::MENU_NOTE.into(), String::new(), note.rect));
    picked
}

/// Runs a pick: `mix.automation_mode` for the track, one undo step; the current mode again is no
/// change.
pub(super) fn apply(app: &mut StudioApp, id: TrackId, mode: AutomationMode, picked: Option<AutomationMode>) {
    if let Some(m) = picked
        && m != mode
    {
        let _ = app.set_automation_mode(id, m);
    }
}

/// The track menu's Automation Mode submenu.
pub(super) fn submenu(app: &mut StudioApp, ui: &mut Ui, id: TrackId) {
    let Some(mode) = app.engine.session().track(id).map(|t| t.mixer.automation_mode) else { return };
    let r = crate::chrome::submenu(ui, "Automation Mode", true, |ui| menu_rows(app, ui, mode));
    app.arrange.menu.push(crate::mixer::MenuItem::at(ui, "Automation Mode".into(), String::new(), r.response.rect));
    apply(app, id, mode, r.inner.flatten());
}

/// A's accessible name: what A does, and in the dot form the mode, as the chip names it.
pub(super) fn a_name(shown: bool, form: ChipForm, mode: AutomationMode) -> String {
    let base = if shown { "Hide automation" } else { "Show automation" };
    if form == ChipForm::Dot { format!("{base}. Automation mode: {}", mode_label(mode)) } else { base.to_string() }
}

/// A's tooltip: what A does, and the mode when only the dot shows it.
pub(super) fn a_tooltip(shown: bool, form: ChipForm, mode: AutomationMode) -> String {
    let base = if shown { "Hide automation" } else { "Show automation" };
    if form == ChipForm::Dot { format!("{base}\nAutomation mode: {}. Right-click to change", mode_label(mode)) } else { base.to_string() }
}

/// The compact header's letter chip (under 46 points, no A): a writing mode only, left of the
/// leftmost toggle at `right`. Returns the x left of it.
#[allow(clippy::too_many_arguments)]
pub(super) fn compact(app: &mut StudioApp, ui: &mut Ui, p: &egui::Painter, t: &Track, right: f32, cy: f32, clip: Rect, row: &mut TrackRow) -> f32 {
    if !writing(t.mixer.automation_mode) {
        return right;
    }
    let b = Rect::from_min_size(pos2(right - th::LETTER_WIDTH, cy - th::CHIP_HEIGHT / 2.0), vec2(th::LETTER_WIDTH, th::CHIP_HEIGHT));
    row.mode_form = ChipForm::Letter;
    row.mode_text = mode_label(t.mixer.automation_mode).into();
    chip(app, ui, p, t, b, ChipForm::Letter, clip, row);
    right - th::LETTER_WIDTH - th::CHIP_GAP
}

/// The compact header's mini letter tile (under 24 points, no toggles): a writing mode only, its
/// right edge at `right`, centered on `cy`. Returns where the name's room ends.
#[allow(clippy::too_many_arguments)]
pub(super) fn mini(app: &mut StudioApp, ui: &mut Ui, p: &egui::Painter, t: &Track, right: f32, cy: f32, clip: Rect, row: &mut TrackRow) -> f32 {
    if !writing(t.mixer.automation_mode) {
        return right;
    }
    let b = Rect::from_min_size(pos2(right - th::MINI_WIDTH, cy - th::MINI_HEIGHT / 2.0), vec2(th::MINI_WIDTH, th::MINI_HEIGHT));
    row.mode_form = ChipForm::Mini;
    row.mode_text = mode_label(t.mixer.automation_mode).into();
    chip(app, ui, p, t, b, ChipForm::Mini, clip, row);
    b.min.x - th::MINI_GAP
}

#[cfg(test)]
#[path = "mode_chip_tests.rs"]
mod tests;
