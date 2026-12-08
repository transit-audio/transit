//! The Resonator's editor in the design language (#778): the maintainer's mockup drawn from the
//! family's shared pieces ([`crate::instrument_editor`]) in the device window, the anatomy of the
//! Macro Oscillator's.
//!
//! Anatomy (README, Device anatomy): A, the shared title bar; B, the hero row: the Model panel
//! (model card, strike well with its partials, Brightness/Damping pad, model picker, the strums and
//! rate lines; [`hero`]) beside the module's own sections Resonator (Tonic in its header and the
//! four macros at size L with their per-model sub-labels), Strike and Pitch, and Output (Spread,
//! Level and the Voices control with its caption; [`sections`]); C, the Shaper and D, the
//! Modulation section, the family's, with this instrument's destinations; then the footer with
//! the credit and the load readout.
//!
//! Every control writes through `StudioApp::set_builtin_param`, takes MIDI Learn and its help entry
//! and records a [`crate::builtin_editor::RowLayout`]; the record is an
//! [`crate::instrument_editor::InstrumentLayout`] in `EditorLayout::resonator`. Parameter ids,
//! sessions, presets, automation and routes are the instrument's own, unchanged.

mod hero;
pub mod models;
mod sections;
pub(crate) mod strike;
pub mod window;

#[cfg(test)]
mod hero_tests;
#[cfg(test)]
mod sections_tests;
#[cfg(test)]
mod strike_drag_tests;
#[cfg(test)]
mod test_rig;
#[cfg(test)]
mod width_tests;
#[cfg(test)]
mod window_tests;

use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::help::Id;
use crate::instrument_editor::{self, Dev, Family, InstrumentLayout};
use crate::tokens::layout as space;
use egui::{Rect, Sense, Ui, pos2, vec2};
use transit_dsp::plugins::macro_osc::matrix::{ROWS, dst};
use transit_model::TrackId;

/// The Resonator's id (#198).
pub const RESONATOR: &str = "resonator";

/// The credit line in the footer (ADR 0033: credit in the instrument's help and panel).
pub const CREDIT: &str = "A port of Émilie Gillet's open-source resonator (MIT)";

/// The line on how strums work.
pub const STRUMS: &str = "Each note strikes the next voice and rings on; the Shaper can end it";

/// The line on the rate.
pub const RATE: &str = "Runs at 48 kHz in 24-frame blocks, converted at other session rates";

/// The formula over the routing rows: the Resonator's matrix runs per voice for the Shaper's
/// destinations (each voice's own sources) and once for the whole instrument for the rest, Level
/// and Pan included (the part-wide sources: `ResonatorInstrument::sums`; #780).
pub const FORMULA: &str = "out = amount × curve(source) × via · per voice for the Shaper; once for the rest, Level and Pan included";

/// The board's width and the narrowest the content lays out (the Macro Oscillator's: the Shaper
/// and Modulation rows are the same; `width_tests` checks the Resonator's own sections fit).
pub const DESIGN_WIDTH: f32 = 1440.0;
pub const MIN_WIDTH: f32 = 1192.0;
/// The footer under the content.
pub const FOOTER_H: f32 = 32.0;

/// What the family's shared sections need to know about the Resonator.
pub(crate) static FAMILY: Family = Family {
    help,
    destination_of,
    group_of,
    destinations: &transit_dsp::plugins::resonator::DESTINATIONS,
    formula: FORMULA,
    formula_help: Id::ResonatorMatrix,
    addition_help: Id::MacroOscAddition,
};

/// Whether `plugin`'s editor is this panel.
pub fn handles(plugin: &str) -> bool {
    plugin == RESONATOR
}

/// The help entry of a Resonator control: its own for the module's controls and for the shaper's
/// and matrix's entries that say something different here, the Macro Oscillator's for the rest
/// (the same controls doing the same thing).
pub fn help(param: &str) -> Option<Id> {
    Some(match param {
        "model" => Id::ResonatorModel,
        "polyphony" => Id::ResonatorPolyphony,
        "structure" => Id::ResonatorStructure,
        "brightness" => Id::ResonatorBrightness,
        "damping" => Id::ResonatorDamping,
        "position" => Id::ResonatorPosition,
        "accent" => Id::ResonatorAccent,
        "tonic" => Id::ResonatorTonic,
        "spread" => Id::ResonatorSpread,
        "level" => Id::ResonatorLevel,
        "tune" => Id::ResonatorTune,
        "bend_range" => Id::ResonatorBendRange,
        "shaper" => Id::ResonatorShaper,
        "amp_attack" | "amp_decay" | "amp_sustain" | "amp_release" => Id::ResonatorAmpAdsr,
        "amp_velocity" => Id::MacroOscAmpVelocity,
        "filter_mode" => Id::ResonatorFilterMode,
        "filter_slope" => Id::MacroOscFilterSlope,
        "cutoff" => Id::MacroOscCutoff,
        "resonance" => Id::MacroOscResonance,
        "drive" => Id::MacroOscDrive,
        "key_track" => Id::MacroOscKeyTrack,
        "filter_env_amount" => Id::MacroOscFilterEnvAmount,
        "filter_attack" | "filter_decay" | "filter_sustain" | "filter_release" => Id::ResonatorFilterAdsr,
        _ => return numbered_help(param),
    })
}

/// The help entry of an LFO control (`lfo<n>_<field>`) or a matrix row's (`mod<n>_<field>`).
fn numbered_help(param: &str) -> Option<Id> {
    let (head, field) = param.split_once('_')?;
    if head.strip_prefix("lfo").is_some_and(|n| n == "1" || n == "2") {
        return Some(match field {
            "shape" => Id::ResonatorLfoShape,
            "rate" => Id::MacroOscLfoRate,
            "sync" => Id::MacroOscLfoSync,
            "division" => Id::MacroOscLfoDivision,
            "retrigger" => Id::MacroOscLfoRetrigger,
            "fade" => Id::MacroOscLfoFade,
            "amount" => Id::MacroOscLfoAmount,
            _ => return None,
        });
    }
    head.strip_prefix("mod")?.parse::<usize>().ok().filter(|n| (1..=ROWS).contains(n))?;
    Some(match field {
        "source" => Id::MacroOscMatrixSource,
        "via" => Id::MacroOscMatrixVia,
        "dest" => Id::ResonatorMatrixDest,
        "amount" => Id::MacroOscMatrixAmount,
        "curve" => Id::MacroOscMatrixCurve,
        _ => return None,
    })
}

/// The matrix destination a knob's parameter is (`None`: no destination modulates it). The
/// Resonator's four macros take the Macro Oscillator's Harmonics, Timbre, Morph and Decay slots
/// (`transit_dsp::plugins::resonator::DESTINATIONS`).
pub fn destination_of(param: &str) -> Option<usize> {
    Some(match param {
        "tune" => dst::PITCH,
        "structure" => dst::HARMONICS,
        "brightness" => dst::TIMBRE,
        "damping" => dst::MORPH,
        "position" => dst::DECAY,
        "level" => dst::LEVEL,
        "cutoff" => dst::CUTOFF,
        "resonance" => dst::RESONANCE,
        "filter_env_amount" => dst::ENV_AMOUNT,
        "lfo1_rate" => dst::LFO1_RATE,
        "lfo2_rate" => dst::LFO2_RATE,
        "lfo1_amount" => dst::LFO1_AMOUNT,
        "lfo2_amount" => dst::LFO2_AMOUNT,
        _ => return None,
    })
}

/// A destination's group (the routing row's prefix) and its name without the group: the four
/// macros under Resonator, as the panel groups them.
pub fn group_of(dest: usize) -> (&'static str, &'static str) {
    let name = transit_dsp::plugins::resonator::DESTINATIONS.get(dest).copied().unwrap_or("Off");
    match dest {
        dst::PITCH => ("Pitch", name),
        dst::HARMONICS..=dst::DECAY => ("Resonator", name),
        dst::LEVEL | dst::PAN => ("Output", name),
        dst::CUTOFF | dst::RESONANCE => ("Filter", name),
        dst::ENV_AMOUNT => ("Filter", "Env amount"),
        dst::LFO1_RATE | dst::LFO1_AMOUNT => ("LFO 1", name.strip_prefix("LFO 1 ").unwrap_or(name)),
        dst::LFO2_RATE | dst::LFO2_AMOUNT => ("LFO 2", name.strip_prefix("LFO 2 ").unwrap_or(name)),
        _ => ("", name),
    }
}

/// The panel's content height at `width` (the window's inside).
pub fn content_height(app: &StudioApp, ctx: &egui::Context, key: (TrackId, usize), width: f32) -> f32 {
    let Some(ins) = app.builtin_at(key) else { return 0.0 };
    let Some(info) = transit_dsp::plugin_info(&ins.plugin) else { return 0.0 };
    let dev = Dev { key, ins: &ins, info };
    let w = width.max(window::min_width(app) - crate::device_window::edge().x) - 2.0 * space::WINDOW_PADDING;
    let mut h = 2.0 * space::WINDOW_PADDING;
    h += hero_height();
    h += space::PANEL_GAP + instrument_editor::shaper::height(app, dev, w);
    h += space::PANEL_GAP + instrument_editor::modulation::height(app, ctx, dev, w);
    h
}

/// The hero row's height: the taller of the Model panel and the sections column.
pub fn hero_height() -> f32 {
    hero::height().max(sections::height())
}

/// Draws the panel's body (below the title bar, above the footer).
pub(crate) fn body(app: &mut StudioApp, ui: &mut Ui, dev: Dev, lay: &mut EditorLayout, out: &mut InstrumentLayout) {
    let width = ui.available_width().max(window::min_width(app) - crate::device_window::edge().x);
    let origin = ui.cursor().min;
    let w = width - 2.0 * space::WINDOW_PADDING;
    let mut y = origin.y + space::WINDOW_PADDING;
    let x = origin.x + space::WINDOW_PADDING;
    let hero_h = hero_height();
    let left_w = (w - space::PANEL_GAP) * 2.0 / 3.0;
    hero::show(app, ui, dev, Rect::from_min_size(pos2(x, y), vec2(left_w, hero_h)), lay, out);
    let right = Rect::from_min_size(pos2(x + left_w + space::PANEL_GAP, y), vec2(w - left_w - space::PANEL_GAP, hero_h));
    sections::show(app, ui, dev, right, lay, out);
    y += hero_h + space::PANEL_GAP;
    y += instrument_editor::shaper::show(app, ui, dev, Rect::from_min_size(pos2(x, y), vec2(w, 0.0)), lay, out) + space::PANEL_GAP;
    y += instrument_editor::modulation::show(app, ui, dev, Rect::from_min_size(pos2(x, y), vec2(w, 0.0)), lay, out);
    y += space::WINDOW_PADDING;
    ui.allocate_rect(Rect::from_min_max(origin, pos2(origin.x + width, y)), Sense::hover());
}

/// The footer: the credit on the left, the audio load on the right.
pub(crate) fn footer(app: &StudioApp, ui: &mut Ui, rect: Rect, lay: &mut EditorLayout, out: &mut InstrumentLayout) {
    instrument_editor::footer(app, ui, rect, CREDIT, Id::ResonatorCredits, lay, out);
}
