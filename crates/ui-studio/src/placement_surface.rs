//! ADR 0073 rule 3.1's setting surface: a track's recording timing (`mix.placement`) as the
//! context menu of its input-monitor control ("Recording timing: Auto (as heard) / As heard / As
//! monitored"), and while it is armed a badge riding its record button's top-left corner, `H`, `M`
//! or `S`, with its hover: the reference the pass places the take by (during a pass the one it
//! latched when it was prepared, a change applying to the next; otherwise the one the next pass
//! would latch). In arrange headers (full and compact) and mixer strips.
//!
//! **Shown only while the heard shift is applied** ([`StudioApp::heard_shifts_applied`], THE
//! SWITCH of `host::placement`). With it off, every take but an External Instrument's return is
//! placed as today, as monitored, so a menu offering As heard or an `H` badge would claim a placement
//! transit does not make. The command stays (a script can store the setting; it decides nothing until then).

use crate::StudioApp;
use crate::theme::TOKENS;
use egui::{Align2, FontId, Rect, Sense, Ui, vec2};
use transit_engine::take_placement::Reference;
use transit_model::{Placement, Track, TrackId};

/// The menu's heading.
pub const TITLE: &str = "Recording timing";

/// The badge's size, and how far it sits inside the record button's top-left corner.
const SIZE: f32 = 10.0;
const INSET: f32 = 2.0;

/// A badge as drawn, for `ui.inspect`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Badge {
    pub rect: crate::arrange::R4,
    pub letter: &'static str,
}

/// The badge's letter.
pub fn letter(r: Reference) -> &'static str {
    match r {
        Reference::Heard => "H",
        Reference::Monitored => "M",
        Reference::Sent => "S",
    }
}

/// The badge's hover.
pub fn hover(r: Reference) -> &'static str {
    match r {
        Reference::Heard => "Recording timing: as heard",
        Reference::Monitored => "Recording timing: as monitored",
        Reference::Sent => "Recording timing: as sent (this input returns what transit sends)",
    }
}

/// The reference track `t`'s badge shows: none while the surface is hidden, while the track is not
/// armed, or when nothing it records takes a reference.
pub fn badge(app: &StudioApp, t: &Track) -> Option<Reference> {
    if !shown(app) || !t.mixer.record_arm {
        return None;
    }
    match app.latched_reference(t.id) {
        Some(latched) => latched,
        None => app.reference_of(t),
    }
}

/// Track `t`'s badge riding its record button `arm`'s top-left corner, ringed in `ring` (the
/// surface under it), its hover naming the reference; None when it has none.
pub fn paint(app: &StudioApp, ui: &Ui, p: &egui::Painter, t: &Track, arm: Rect, ring: egui::Color32, clip: Rect) -> Option<Badge> {
    let r = badge(app, t)?;
    let b = Rect::from_min_size(arm.min - vec2(SIZE / 2.0 - INSET, SIZE / 2.0 - INSET), vec2(SIZE, SIZE));
    p.rect_filled(b.expand(1.0), crate::theme::RADIUS_SM, ring);
    p.rect_filled(b, crate::theme::RADIUS_SM, TOKENS.button);
    p.text(b.center(), Align2::CENTER_CENTER, letter(r), FontId::monospace(8.0), TOKENS.text);
    let _ = ui.interact(b.intersect(clip), ui.id().with(("placement_badge", t.id.0)), Sense::hover()).on_hover_text(hover(r));
    Some(Badge { rect: crate::arrange::r4(b), letter: letter(r) })
}

/// An `R4` as a rect.
pub fn rect(r: crate::arrange::R4) -> Rect {
    Rect::from_min_max(egui::pos2(r[0], r[1]), egui::pos2(r[2], r[3]))
}

/// Is the surface shown (THE SWITCH, or a test's seam)?
pub fn shown(app: &StudioApp) -> bool {
    app.heard_shifts_applied()
}

/// What `Auto` resolves to for `t` now, as the menu's first row names it.
fn auto_label(app: &StudioApp, t: &Track) -> &'static str {
    let mut auto = t.clone();
    auto.mixer.placement = Placement::Auto;
    match app.reference_of(&auto) {
        Some(Reference::Heard) => "Auto (as heard)",
        Some(Reference::Monitored) => "Auto (as monitored)",
        Some(Reference::Sent) => "Auto (as sent)",
        None => "Auto",
    }
}

/// The menu's rows on track `id`, each recorded in `log`; a pick runs `mix.placement` (one undo
/// step; the current setting again changes nothing).
pub fn menu(app: &mut StudioApp, ui: &mut Ui, id: TrackId, log: &mut Vec<crate::mixer::MenuItem>) {
    let Some(t) = app.engine.session().track(id) else { return };
    let (setting, auto) = (t.mixer.placement, auto_label(app, t));
    let note = crate::chrome::menu_note(ui, egui::RichText::new(TITLE).color(TOKENS.text_faint).size(11.0));
    log.push(crate::mixer::MenuItem::at(ui, TITLE.into(), String::new(), note.rect));
    for (value, label, word) in
        [(Placement::Auto, auto, "auto"), (Placement::Heard, "As heard", "heard"), (Placement::Monitored, "As monitored", "monitored")]
    {
        let b = crate::menus::check_button(ui, setting == value, label);
        crate::help::hover(ui, &b, crate::help::Id::TrackPlacement);
        log.push(crate::mixer::MenuItem::at(ui, label.into(), word.into(), b.rect));
        if b.clicked() {
            if value != setting {
                let _ = app.run("mix.placement", serde_json::json!({"track": id.0, "value": word}));
            }
            ui.close();
        }
    }
}

/// The menu as the context menu of the input-monitor control `response` of track `id`, when the
/// surface is shown; its rows go to `log`.
pub fn context_menu(app: &mut StudioApp, response: &egui::Response, id: TrackId, log: &mut Vec<crate::mixer::MenuItem>) {
    if !shown(app) {
        return;
    }
    crate::chrome::context_menu(response, true).id(response.id.with("placement")).show(|ui| menu(app, ui, id, log));
}

#[cfg(test)]
#[path = "placement_surface_tests.rs"]
mod tests;
