//! The Macro Oscillator's editor in the design language (#326, job 326-M): the maintainer's board
//! (`docs/design/language/mockups/Main.dc.html`) drawn entirely from the widget kit and the
//! tokens, in a floating window of its own ([`window`]).
//!
//! Anatomy (README, Device anatomy): A, the 52 px title bar ([`title_bar`]); B, the hero row: the
//! oscillator panel (model card, scope, Timbre/Morph pad, model picker) beside the module's own
//! sections Tone, Gate · LPG, Pitch and Output ([`hero`], [`sections`]); C, the Shaper behind its
//! section bar ([`shaper`]); D, the Modulation section bar, source chips and routing rows
//! ([`modulation`]); then the footer with the credit and the load readout.
//!
//! Every control writes through `StudioApp::set_builtin_param` (merged while the pointer is held,
//! so a drag is one undo step), takes MIDI Learn and its help entry, and records a
//! [`RowLayout`] in the window's [`EditorLayout`], so the editor's existing checks read it the way
//! they read the other panels. The panel's own record is [`MacroLayout`].

mod hero;
pub(crate) mod modulation;
mod sections;
mod shaper;
pub(crate) mod wave;
pub mod window;

#[cfg(test)]
mod hero_tests;
#[cfg(test)]
mod live_marker_tests;
#[cfg(test)]
mod modulation_tests;
#[cfg(test)]
mod ring_reach_tests;
#[cfg(test)]
mod sections_tests;
#[cfg(test)]
mod shaper_tests;
#[cfg(test)]
mod test_rig;
#[cfg(test)]
mod title_bar_tests;
#[cfg(test)]
mod typing_tests;
#[cfg(test)]
mod width_tests;
#[cfg(test)]
mod window_tests;

use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::tokens::layout as space;
use egui::{Rect, Sense, Ui, pos2, vec2};
use transit_dsp::plugins::macro_osc::matrix::{ROWS, dst};
use transit_model::TrackId;

#[cfg(test)]
pub(crate) use crate::device_editor::parse;
pub use crate::device_editor::title_bar::TitleLayout;
#[cfg(test)]
pub(crate) use crate::device_editor::value_at;
pub(crate) use crate::device_editor::{Dev, Lead, child, dropdown};
#[cfg(test)]
pub(crate) use crate::instrument_editor::division_norm;
pub use crate::instrument_editor::{
    HeroLayout, InstrumentLayout, KnobRecord, Route, SegmentRecord, ToggleRecord, WellRecord, active, division_order,
};

/// The Macro Oscillator's record: the family's.
pub type MacroLayout = InstrumentLayout;
pub(crate) use crate::instrument_editor::{Family, finish, knob_row, panel, section_label};
pub use modulation::{ChipRecord, RouteRecord};

/// The Macro Oscillator's plug-in id (ADR 0033, #195).
pub const MACRO_OSC: &str = "macro_oscillator";

/// The credit line in the footer (ADR 0033: the credit is required).
pub const CREDIT: &str = "A port of Émilie Gillet's open-source macro oscillator (MIT)";

/// The formula over the routing rows: the Macro Oscillator's matrix runs for every voice.
pub const FORMULA: &str = "out = amount × curve(source) × via · per voice";

/// What the family's shared sections need to know about the Macro Oscillator.
pub(crate) static FAMILY: Family = Family {
    help,
    destination_of,
    group_of: modulation::group_of,
    destinations: &transit_dsp::plugins::macro_osc::matrix::DESTINATIONS,
    formula: FORMULA,
    formula_help: crate::help::Id::MacroOscMatrix,
    addition_help: crate::help::Id::MacroOscAddition,
};

/// The board's width: the content lays out on its 12-column grid at this width and narrower
/// windows shrink the fractional columns down to [`MIN_WIDTH`].
pub const DESIGN_WIDTH: f32 = 1440.0;
/// The narrowest the window's content lays out; below it the window keeps this width.
/// Set by the content (326-X, `width_tests`): the narrowest multiple of 8 at which, with every
/// section open and every knob at the widest value it prints, no label or readout meets its
/// neighbor or leaves its panel.
pub const MIN_WIDTH: f32 = 1192.0;
/// The footer under the content.
pub const FOOTER_H: f32 = 32.0;

/// Whether `plugin`'s editor is this panel (the other built-ins keep the older panel system until
/// their own migrations).
pub fn handles(plugin: &str) -> bool {
    plugin == MACRO_OSC
}

/// The help entry of a control, by parameter id (unchanged from the older panel: a control that
/// kept its place kept its id).
pub fn help(param: &str) -> Option<crate::help::Id> {
    use crate::help::Id;
    Some(match param {
        "model" => Id::MacroOscModel,
        "harmonics" => Id::MacroOscHarmonics,
        "timbre" => Id::MacroOscTimbre,
        "morph" => Id::MacroOscMorph,
        "decay" => Id::MacroOscDecay,
        "lpg_color" => Id::MacroOscLpgColor,
        "aux_mix" => Id::MacroOscAuxMix,
        "level" => Id::MacroOscLevel,
        "tune" => Id::MacroOscTune,
        "bend_range" => Id::MacroOscBendRange,
        "mod_wheel" => Id::MacroOscModWheel,
        "voices" => Id::MacroOscVoices,
        "shaper" => Id::MacroOscShaper,
        "amp_attack" | "amp_decay" | "amp_sustain" | "amp_release" => Id::MacroOscAmpAdsr,
        "amp_velocity" => Id::MacroOscAmpVelocity,
        "filter_mode" => Id::MacroOscFilterMode,
        "filter_slope" => Id::MacroOscFilterSlope,
        "cutoff" => Id::MacroOscCutoff,
        "resonance" => Id::MacroOscResonance,
        "drive" => Id::MacroOscDrive,
        "key_track" => Id::MacroOscKeyTrack,
        "filter_env_amount" => Id::MacroOscFilterEnvAmount,
        "filter_attack" | "filter_decay" | "filter_sustain" | "filter_release" => Id::MacroOscFilterAdsr,
        _ => return numbered_help(param),
    })
}

/// The help entry of an LFO control (`lfo<n>_<field>`) or a matrix row's (`mod<n>_<field>`).
fn numbered_help(param: &str) -> Option<crate::help::Id> {
    use crate::help::Id;
    let (head, field) = param.split_once('_')?;
    if head.strip_prefix("lfo").is_some_and(|n| n == "1" || n == "2") {
        return Some(match field {
            "shape" => Id::MacroOscLfoShape,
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
        "dest" => Id::MacroOscMatrixDest,
        "amount" => Id::MacroOscMatrixAmount,
        "curve" => Id::MacroOscMatrixCurve,
        _ => return None,
    })
}

/// The matrix destination a knob's parameter is (`None`: no destination modulates it).
pub fn destination_of(param: &str) -> Option<usize> {
    Some(match param {
        "tune" => dst::PITCH,
        "harmonics" => dst::HARMONICS,
        "timbre" => dst::TIMBRE,
        "morph" => dst::MORPH,
        "decay" => dst::DECAY,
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

/// The panel's content height at `width` (the window's inside), for the window's size (326-X: every
/// frame).
pub fn content_height(app: &StudioApp, ctx: &egui::Context, key: (TrackId, usize), width: f32) -> f32 {
    let Some(ins) = app.builtin_at(key) else { return 0.0 };
    let Some(info) = transit_dsp::plugin_info(&ins.plugin) else { return 0.0 };
    let dev = Dev { key, ins: &ins, info };
    let w = width.max(window::min_width(app) - crate::device_window::edge().x) - 2.0 * space::WINDOW_PADDING;
    let mut h = 2.0 * space::WINDOW_PADDING;
    h += hero::height(w);
    h += space::PANEL_GAP + shaper::height(app, dev, w);
    h += space::PANEL_GAP + modulation::height(app, ctx, dev, w);
    h
}

/// Draws the panel's body (below the title bar, above the footer) into `ui` at `width`.
pub(crate) fn body(app: &mut StudioApp, ui: &mut Ui, dev: Dev, lay: &mut EditorLayout, out: &mut MacroLayout) {
    // The window's inside: its width less the frame's edge (never under the minimum's).
    let width = ui.available_width().max(window::min_width(app) - crate::device_window::edge().x);
    let origin = ui.cursor().min;
    let w = width - 2.0 * space::WINDOW_PADDING;
    let mut y = origin.y + space::WINDOW_PADDING;
    let x = origin.x + space::WINDOW_PADDING;
    // The knob markers' reading (#653): once a frame, before any knob draws. The Macro Oscillator
    // is the first panel to show them.
    out.live = crate::instrument_editor::live_reading(app, dev);
    let hero_h = hero::height(w);
    let left_w = (w - space::PANEL_GAP) * 2.0 / 3.0;
    hero::show(app, ui, dev, Rect::from_min_size(pos2(x, y), vec2(left_w, hero_h)), lay, out);
    let right = Rect::from_min_size(pos2(x + left_w + space::PANEL_GAP, y), vec2(w - left_w - space::PANEL_GAP, hero_h));
    sections::show(app, ui, dev, right, lay, out);
    y += hero_h + space::PANEL_GAP;
    y += shaper::show(app, ui, dev, Rect::from_min_size(pos2(x, y), vec2(w, 0.0)), lay, out) + space::PANEL_GAP;
    y += modulation::show(app, ui, dev, Rect::from_min_size(pos2(x, y), vec2(w, 0.0)), lay, out);
    y += space::WINDOW_PADDING;
    ui.allocate_rect(Rect::from_min_max(origin, pos2(origin.x + width, y)), Sense::hover());
}

/// The footer: the credit on the left, the audio load on the right (`text.faint`, 11).
pub(crate) fn footer(app: &StudioApp, ui: &mut Ui, rect: Rect, lay: &mut EditorLayout, out: &mut MacroLayout) {
    crate::instrument_editor::footer(app, ui, rect, CREDIT, crate::help::Id::MacroOscCredits, lay, out);
}
