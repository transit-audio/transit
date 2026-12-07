//! The Modal Voice's editor in the design language (#778): the maintainer's mockup drawn from the
//! family's shared pieces ([`crate::instrument_editor`]) in the device window, the anatomy of the
//! Macro Oscillator's.
//!
//! Anatomy (README, Device anatomy): A, the shared title bar; B, the hero row: the Voice panel
//! (model card, the exciter well, the flow arrow, the modes well (the FM Pair's filter well), the
//! Brightness/Damping pad, the model picker; [`hero`]) beside the Resonator panel (its four knobs at
//! size L with their per-model labels and sub-labels) over Play (Velocity, Tune, Bend) and Output
//! (Space with its region sub-label and freeze mark, Level; [`sections`]); the exciter row: Contour
//! with the gate line, Bow, Blow and Strike (with the Mallet's range map); C, the Shaper and D, the
//! Modulation section, the family's, with this instrument's destinations; then the footer with the
//! credit, the rate line and the load readout.
//!
//! The FM Pair (the module's hidden voice) keeps every knob in its place on its parameter; the
//! labels, sub-labels and section titles follow it ([`models`]), its ratio knobs print the ratio
//! they land on, and the hero swaps the modes well for its filter's response.
//!
//! Every control writes through `StudioApp::set_builtin_param`, takes MIDI Learn and its help entry
//! and records a [`crate::builtin_editor::RowLayout`]; the record is a [`ModalVoiceLayout`] in
//! `EditorLayout::modal_voice`. Parameter ids, sessions, presets, automation and routes are the
//! instrument's own, unchanged. The displays draw from the parameters through the voice's own
//! formulas (`transit_dsp::plugins::modal_voice::display`), never from a playing voice: no voice
//! activity is shown.

mod hero;
pub mod models;
mod sections;
pub mod wells;
pub mod window;

#[cfg(test)]
mod entry_tests;
#[cfg(test)]
mod hero_tests;
#[cfg(test)]
mod models_tests;
#[cfg(test)]
mod picker_pair_tests;
#[cfg(test)]
mod sections_tests;
#[cfg(test)]
mod test_rig;
#[cfg(test)]
mod typing_tests;
#[cfg(test)]
mod width_tests;
#[cfg(test)]
mod window_tests;

use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::help::Id;
use crate::instrument_editor::marks::RangeMapRecord;
use crate::instrument_editor::{self, CaptionRecord, Dev, Family, InstrumentLayout};
use crate::theme::TOKENS;
use crate::tokens::{self, layout as space};
use crate::widgets::{self, r4};
use egui::{Align2, Rect, Sense, Ui, pos2, vec2};
use transit_dsp::plugins::macro_osc::matrix::{ROWS, dst};
use transit_model::TrackId;

/// The Modal Voice's id (#198 slice 2).
pub const MODAL_VOICE: &str = "modal_voice";

/// The credit line in the footer (ADR 0033: credit in the instrument's help and panel).
pub const CREDIT: &str = "A port of Émilie Gillet's open-source modal synthesizer (MIT)";

/// The line on how the gate works, beside Contour (the FM Pair has no bow, blow or strike: its
/// gate opens its envelope, which opens its filter and its VCA).
pub const GATE: &str = "One voice: a key or the pedal holds the gate (bow and blow sound, the strike hits on the note)";
pub const GATE_FM: &str = "One voice: a key or the pedal holds the gate (its envelope opens the filter and the VCA)";

/// The line on the rate, in the footer.
pub const RATE: &str = "Runs at 32 kHz in 16-frame blocks, converted to the session rate";

/// The formula over the routing rows: the Modal Voice is one voice, its matrix serves the whole
/// instrument (`ModalVoiceInstrument::sums`).
/// One instrument-wide matrix, evaluated on the part and shaper control grids.
pub const FORMULA: &str = "out = amount × curve(source) × via · once for the whole instrument";

/// The board's width and the narrowest the content lays out (the Macro Oscillator's: the Shaper
/// and Modulation rows are the same; `width_tests` checks the Modal Voice's own sections fit).
pub const DESIGN_WIDTH: f32 = 1440.0;
pub const MIN_WIDTH: f32 = 1192.0;
/// The footer under the content.
pub const FOOTER_H: f32 = 32.0;

/// What the family's shared sections need to know about the Modal Voice.
pub(crate) static FAMILY: Family = Family {
    help,
    destination_of,
    group_of,
    destinations: &transit_dsp::plugins::modal_voice::DESTINATIONS,
    formula: FORMULA,
    formula_help: Id::ModalVoiceMatrix,
    addition_help: Id::MacroOscAddition,
};

/// The Modal Voice's own displays and marks as last drawn, beside the family's record.
#[derive(Debug, Clone, Default)]
pub struct ModalVoiceLayout {
    pub ins: InstrumentLayout,
    /// The exciter well (the FM Pair's envelope well).
    pub excite: wells::ExciteRecord,
    /// The modes well (partials, strings), or the FM Pair's filter well.
    pub spectrum: wells::SpectrumRecord,
    /// The flow arrow between the two wells.
    pub arrow: [f32; 4],
    /// The Mallet's range map (`None` on the FM Pair).
    pub range_map: Option<RangeMapRecord>,
    /// Space's freeze mark.
    pub space_mark: [f32; 4],
    /// The section titles as drawn, by panel.
    pub titles: Vec<(String, String, [f32; 4])>,
    /// The gate line beside Contour.
    pub gate: CaptionRecord,
}

/// Whether `plugin`'s editor is this panel.
pub fn handles(plugin: &str) -> bool {
    plugin == MODAL_VOICE
}

/// Drops what editor `uid` kept between frames (its window closed): the wells' computed data.
pub(crate) fn forget_editor(ctx: &egui::Context, uid: u64) {
    hero::forget(ctx, uid);
}

/// The help entry of a Modal Voice control: its own for the module's controls and for the shaper's
/// and matrix's entries that say something different here, the Macro Oscillator's for the rest
/// (the same controls doing the same thing).
pub fn help(param: &str) -> Option<Id> {
    Some(match param {
        "model" => Id::ModalVoiceModel,
        "contour" => Id::ModalVoiceContour,
        "bow_level" => Id::ModalVoiceBowLevel,
        "bow_timbre" => Id::ModalVoiceBowTimbre,
        "blow_level" => Id::ModalVoiceBlowLevel,
        "flow" => Id::ModalVoiceFlow,
        "blow_timbre" => Id::ModalVoiceBlowTimbre,
        "strike_level" => Id::ModalVoiceStrikeLevel,
        "mallet" => Id::ModalVoiceMallet,
        "strike_timbre" => Id::ModalVoiceStrikeTimbre,
        "geometry" => Id::ModalVoiceGeometry,
        "brightness" => Id::ModalVoiceBrightness,
        "damping" => Id::ModalVoiceDamping,
        "position" => Id::ModalVoicePosition,
        "space" => Id::ModalVoiceSpace,
        "velocity" => Id::ModalVoiceVelocity,
        "level" => Id::ModalVoiceLevel,
        "tune" => Id::ModalVoiceTune,
        "bend_range" => Id::ModalVoiceBendRange,
        "shaper" => Id::ModalVoiceShaper,
        "amp_attack" | "amp_decay" | "amp_sustain" | "amp_release" => Id::ModalVoiceAmpAdsr,
        "amp_velocity" => Id::MacroOscAmpVelocity,
        "filter_mode" => Id::ModalVoiceFilterMode,
        "filter_slope" => Id::MacroOscFilterSlope,
        "cutoff" => Id::MacroOscCutoff,
        "resonance" => Id::MacroOscResonance,
        "drive" => Id::MacroOscDrive,
        "key_track" => Id::MacroOscKeyTrack,
        "filter_env_amount" => Id::MacroOscFilterEnvAmount,
        "filter_attack" | "filter_decay" | "filter_sustain" | "filter_release" => Id::ModalVoiceFilterAdsr,
        _ => return numbered_help(param),
    })
}

/// The help entry of a LFO control (`lfo<n>_<field>`) or a matrix row's (`mod<n>_<field>`).
fn numbered_help(param: &str) -> Option<Id> {
    let (head, field) = param.split_once('_')?;
    if head.strip_prefix("lfo").is_some_and(|n| n == "1" || n == "2") {
        return Some(match field {
            "shape" => Id::ModalVoiceLfoShape,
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
        "dest" => Id::ModalVoiceMatrixDest,
        "amount" => Id::MacroOscMatrixAmount,
        "curve" => Id::MacroOscMatrixCurve,
        _ => return None,
    })
}

/// The matrix destination a knob's parameter is (`None`: no destination modulates it). The four
/// resonator controls take the Macro Oscillator's Harmonics, Timbre, Morph and Decay slots, the bow
/// and the blow two of its extra ones (`transit_dsp::plugins::modal_voice::DESTINATIONS`); the
/// strength and the pan have no knob.
pub fn destination_of(param: &str) -> Option<usize> {
    Some(match param {
        "tune" => dst::PITCH,
        "geometry" => dst::HARMONICS,
        "brightness" => dst::TIMBRE,
        "damping" => dst::MORPH,
        "position" => dst::DECAY,
        "level" => dst::LEVEL,
        "bow_level" => dst::EXTRA2,
        "blow_level" => dst::EXTRA3,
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
/// resonator controls under Resonator, the strength, the bow and the blow under Exciter.
pub fn group_of(dest: usize) -> (&'static str, &'static str) {
    let name = transit_dsp::plugins::modal_voice::DESTINATIONS.get(dest).copied().unwrap_or("Off");
    match dest {
        dst::PITCH => ("Pitch", name),
        dst::HARMONICS..=dst::DECAY => ("Resonator", name),
        dst::LEVEL | dst::PAN => ("Output", name),
        dst::CUTOFF | dst::RESONANCE => ("Filter", name),
        dst::ENV_AMOUNT => ("Filter", "Env amount"),
        dst::LFO1_RATE | dst::LFO1_AMOUNT => ("LFO 1", name.strip_prefix("LFO 1 ").unwrap_or(name)),
        dst::LFO2_RATE | dst::LFO2_AMOUNT => ("LFO 2", name.strip_prefix("LFO 2 ").unwrap_or(name)),
        dst::EXTRA1..=dst::EXTRA3 => ("Exciter", name),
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
    h += hero_height() + space::PANEL_GAP + sections::exciter_h();
    h += space::PANEL_GAP + instrument_editor::shaper::height(app, dev, w);
    h += space::PANEL_GAP + instrument_editor::modulation::height(app, ctx, dev, w);
    h
}

/// The hero row's height: the taller of the Voice panel and the column beside it.
pub fn hero_height() -> f32 {
    hero::height().max(sections::column_h())
}

/// Draws the panel's body (below the title bar, above the footer).
pub(crate) fn body(app: &mut StudioApp, ui: &mut Ui, dev: Dev, lay: &mut EditorLayout, out: &mut ModalVoiceLayout) {
    let width = ui.available_width().max(window::min_width(app) - crate::device_window::edge().x);
    let origin = ui.cursor().min;
    let w = width - 2.0 * space::WINDOW_PADDING;
    let mut y = origin.y + space::WINDOW_PADDING;
    let x = origin.x + space::WINDOW_PADDING;
    let hero_h = hero_height();
    let left_w = (w - space::PANEL_GAP) * 2.0 / 3.0;
    hero::show(app, ui, dev, Rect::from_min_size(pos2(x, y), vec2(left_w, hero_h)), lay, out);
    let right = Rect::from_min_size(pos2(x + left_w + space::PANEL_GAP, y), vec2(w - left_w - space::PANEL_GAP, hero_h));
    sections::column(app, ui, dev, right, lay, out);
    y += hero_h + space::PANEL_GAP;
    y += sections::exciters(app, ui, dev, Rect::from_min_size(pos2(x, y), vec2(w, sections::exciter_h())), lay, out) + space::PANEL_GAP;
    y += instrument_editor::shaper::show(app, ui, dev, Rect::from_min_size(pos2(x, y), vec2(w, 0.0)), lay, &mut out.ins) + space::PANEL_GAP;
    y += instrument_editor::modulation::show(app, ui, dev, Rect::from_min_size(pos2(x, y), vec2(w, 0.0)), lay, &mut out.ins);
    y += space::WINDOW_PADDING;
    ui.allocate_rect(Rect::from_min_max(origin, pos2(origin.x + width, y)), Sense::hover());
}

/// The footer: the credit on the left, the rate line and the audio load on the right.
pub(crate) fn footer(app: &StudioApp, ui: &mut Ui, rect: Rect, lay: &mut EditorLayout, out: &mut ModalVoiceLayout) {
    instrument_editor::footer(app, ui, rect, CREDIT, Id::ModalVoiceCredits, lay, &mut out.ins);
    let p = ui.painter();
    let load_w = widgets::role_size(p, &tokens::READOUT_DISPLAY, &out.ins.load).x;
    let at = pos2(rect.max.x - space::WINDOW_PADDING - load_w - tokens::SPACE[4], rect.center().y);
    let r = widgets::role_text(p, &tokens::LABEL_CONTROL, RATE, TOKENS.text_faint, Align2::RIGHT_CENTER, at);
    let resp = ui.interact(r, egui::Id::new(("modal_voice_rate", out.ins.title.uid)), Sense::hover());
    crate::help::hover(ui, &resp, Id::ModalVoiceRate);
    out.ins.notes.push((RATE.to_string(), r4(r)));
}
