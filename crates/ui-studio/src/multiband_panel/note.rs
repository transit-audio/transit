//! The note row under the hero (README, Multiband Dynamics, Window): a refused edit in the engine's
//! words, until the next accepted edit on the panel or until the window closes.

use super::Dev;
use crate::StudioApp;
use crate::theme::TOKENS;
use crate::tokens::{self, layout as space, multiband as mb};
use crate::widgets;
use egui::{Align2, Rect, Ui, pos2};
use std::collections::BTreeMap;

const GLYPH: f32 = 15.0;
const GAP: f32 = 6.0;

/// A refusal shown on a panel, and the device's values it was made against.
#[derive(Debug, Clone)]
pub(crate) struct Note {
    text: String,
    params: BTreeMap<String, f32>,
}

/// Shows `text` on the panel of `dev`.
pub(crate) fn refused(app: &mut StudioApp, dev: Dev, text: String) {
    app.builtin_editor.devices.notes.insert(dev.uid(), Note { text, params: dev.ins.params.clone() });
}

/// The note shown on the panel of the insert `ins`: gone once a value has changed since.
pub(crate) fn text(app: &StudioApp, ins: &transit_model::Insert) -> Option<String> {
    app.builtin_editor.devices.notes.get(&ins.uid.get()).filter(|n| n.params == ins.params).map(|n| n.text.clone())
}

/// The height the row adds under the hero, with its gap.
pub(crate) fn height(app: &StudioApp, ins: &transit_model::Insert) -> f32 {
    if text(app, ins).is_some() { space::PANEL_GAP + mb::NOTE_ROW } else { 0.0 }
}

/// Draws the row into `rect`; returns its words and where they sit.
pub(crate) fn show(ui: &Ui, rect: Rect, text: &str) -> (String, [f32; 4]) {
    let p = ui.painter().with_clip_rect(rect.intersect(ui.painter().clip_rect()));
    crate::icons::paint(&p, pos2(rect.min.x + GLYPH / 2.0, rect.center().y), crate::chrome::Severity::Error.icon(), GLYPH, TOKENS.meter_hot);
    let at = pos2(rect.min.x + GLYPH + GAP, rect.center().y);
    let r = widgets::role_text(&p, &tokens::LABEL_CONTROL, text, TOKENS.text, Align2::LEFT_CENTER, at);
    (text.to_string(), widgets::r4(r))
}
