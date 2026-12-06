//! The Modal Voice's per-model text (#778): each model's picker name, its card description, the
//! labels and context sub-labels of the four resonator knobs, the section titles, and the region
//! sub-labels of the knobs whose value falls in a named range. Every phrase is checked against the
//! voice's code (`transit-modal-voice`); the claim table is in the result note of the change that
//! wrote it and in `models_tests.rs`, which holds an independent expected table.
//!
//! - The three resonator models keep the panel's names (Geometry, Brightness, Damping, Position):
//!   Geometry is the modal bank's stiffness (`ModalResonator::compute_filters`, `LUT_STIFFNESS`),
//!   the string's dispersion (`KarplusString::set_dispersion`) or the chord (`Voice::process`,
//!   `CHORDS`); Brightness sets how fast the high modes or partials die away (the modes' Q loss,
//!   the string's damping filter); Damping how long it rings; Position the pickup comb across the
//!   modes (`ModalResonator::process`, the amplitudes) or the string's pickup tap (the center output
//!   is the string minus its tap).
//! - The FM Pair (`fm_pair.rs`) gives the same knobs other roles, so their labels follow it: Geometry
//!   the filter's shape (low-pass at 0, high-pass at 50%, band-pass at 100%: `ProcessMultimode`) and
//!   its resonance, Brightness its cutoff, Damping how far the envelope opens it (and the VCA),
//!   Position the two oscillators' rotation in the stereo field; Bow Level the second oscillator's
//!   detune, Bow Timbre the feedback; Blow the first oscillator (level, ratio, FM amount) and Strike
//!   the second.

use transit_dsp::plugins::modal_voice::{MODELS, display};

/// The FM Pair's model index.
pub const FM_PAIR: usize = 3;
/// The Chord Strings model's index.
pub const CHORD_STRINGS: usize = 2;

/// One model's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelText {
    /// The model's full name (the parameter's choice).
    pub name: &'static str,
    /// The picker's name: at most 12 characters, unique.
    pub short: &'static str,
    /// The card's one-line description.
    pub description: &'static str,
    /// The labels of Geometry, Brightness, Damping and Position.
    pub labels: [&'static str; 4],
    /// Their sub-labels (Chord Strings names its chord in Geometry's: [`geometry_sub`]).
    pub subs: [&'static str; 4],
}

/// The four models in the firmware's order (the `model` choices).
pub const MODEL_TEXT: [ModelText; 4] = [
    ModelText {
        name: MODELS[0],
        short: "Modal",
        description: "A bank of 52 tuned modes, like a bar, a plate or a bell",
        labels: ["Geometry", "Brightness", "Damping", "Position"],
        subs: ["Stiffness", "High modes", "Ring time", "Pickup comb"],
    },
    ModelText {
        name: MODELS[1],
        short: "String",
        description: "One string with stiffness or a buzzing bridge",
        labels: ["Geometry", "Brightness", "Damping", "Position"],
        subs: ["Dispersion", "High partials", "Ring time", "Pickup comb"],
    },
    ModelText {
        name: MODELS[2],
        short: "Chords",
        description: "Five strings tuned to a chord",
        labels: ["Geometry", "Brightness", "Damping", "Position"],
        subs: ["Chord", "High partials", "Ring time", "Pickup comb"],
    },
    ModelText {
        name: MODELS[3],
        short: "FM Pair",
        description: "Two FM oscillators through a swept filter",
        labels: ["Shape · Res", "Cutoff", "Env depth", "Rotation"],
        subs: ["LP → HP → BP", "Filter", "Filter env", "Stereo motion"],
    },
];

/// The text of model `m` (clamped to the table).
#[must_use]
pub fn model_text(m: usize) -> &'static ModelText {
    &MODEL_TEXT[m.min(MODEL_TEXT.len() - 1)]
}

/// Model `m`'s (short, full) names for the picker (clamped to the table).
#[must_use]
pub fn picker_name(m: usize) -> (&'static str, &'static str) {
    let t = model_text(m);
    (t.short, t.name)
}

/// The picker's groups: the three resonators, then the module's hidden voice on a row of its own.
pub const GROUPS: [(&str, usize, usize); 2] = [("Resonator", 0, 1), ("Hidden voice", FM_PAIR, 1)];

/// Geometry's sub-label: the model's, or on Chord Strings the chord the geometry picks.
#[must_use]
pub fn geometry_sub(model: usize, geometry_pct: f32) -> String {
    if model == CHORD_STRINGS {
        format!("Chord {}", display::chord_name(display::chord_index(knob(geometry_pct))))
    } else {
        model_text(model).subs[0].to_string()
    }
}

/// A knob's percent as the part reads it (the module's CV scaler ceiling: `CONTROL_MAX`).
#[must_use]
pub fn knob(pct: f32) -> f32 {
    (pct / 100.0).clamp(0.0, transit_dsp::plugins::modal_voice::CONTROL_MAX)
}

/// The section titles of the Resonator panel and the Bow, Blow and Strike panels, and the faint
/// asides the FM Pair keeps beside its own (the controls they were).
#[must_use]
pub fn section_titles(model: usize) -> [(&'static str, &'static str); 4] {
    if model == FM_PAIR {
        [("Filter · Motion", ""), ("Pair", "bow controls"), ("Osc 1", "blow controls"), ("Osc 2", "strike controls")]
    } else {
        [("Resonator", ""), ("Bow", ""), ("Blow", ""), ("Strike", "")]
    }
}

/// The labels of the exciter row's knobs (Bow Level and Timbre; Blow Level, Flow and Timbre; Strike
/// Level, Mallet and Timbre).
#[must_use]
pub fn exciter_labels(model: usize) -> [&'static str; 8] {
    if model == FM_PAIR {
        ["Detune", "Feedback", "Level", "Ratio", "FM amount", "Level", "Ratio", "FM amount"]
    } else {
        ["Level", "Timbre", "Level", "Flow", "Timbre", "Level", "Mallet", "Timbre"]
    }
}

/// The Contour knob's region (both voices: `contour_adsr` in `voice.rs` and `fm_pair.rs`):
/// percussive below 40% (no sustain), the sustain rising to full from 40% to 60%, sustained above.
#[must_use]
pub fn contour_region(pct: f32) -> &'static str {
    let s = knob(pct);
    if s < 0.4 {
        "Percussive"
    } else if s < 0.6 {
        "Partial sustain"
    } else {
        "Sustained"
    }
}

/// The Blow Level knob's region (`Voice::process`: the tube joins in once `level · 1.5` passes 1).
#[must_use]
pub fn blow_region(pct: f32) -> &'static str {
    if knob(pct) * 1.5 > 1.0 { "Breath + reed" } else { "Breath" }
}

/// The Blow header's hint (where the reed joins in: 2/3 of the travel).
pub const BLOW_HINT: &str = "reed from 67%";

/// The Strike Level knob's region (`Voice::process`: past `level · 1.25 = 1` the strike stops
/// getting louder and its raw signal bleeds into the output).
#[must_use]
pub fn strike_region(pct: f32) -> &'static str {
    if knob(pct) * 1.25 > 1.0 { "Hit + bleed" } else { "Hit" }
}

/// The Mallet's ranges and their shares of the travel (`Voice::process` maps the control onto the
/// strike's four models: samples below 40%, the mallet to 60%, the plectrum to 80%, the particles
/// above).
pub const MALLET_ZONES: [(&str, f32); 4] = [("SAMPLES", 40.0), ("MALLET", 20.0), ("PLECTRUM", 20.0), ("PARTICLES", 20.0)];

/// The Mallet knob's region: the strike model it plays (the exciter's `set_meta` over four models
/// of the remapped control: `0.625 · m` up to 40%, then `1.25 · m - 0.25`).
#[must_use]
pub fn mallet_region(pct: f32) -> &'static str {
    let m = knob(pct);
    let meta = if m <= 0.4 { m * 0.625 } else { m * 1.25 - 0.25 };
    match (meta * 4.0) as usize {
        0 => "Samples",
        1 => "Mallet",
        2 => "Plectrum",
        _ => "Particles",
    }
}

/// The Space knob's region (`ModalVoice::process`): the dry exciter on the left output below 10%,
/// the stereo spread from there, a reverb from 60%, frozen from 175%.
#[must_use]
pub fn space_region(pct: f32) -> &'static str {
    let s = (pct / 100.0).clamp(0.0, 2.0);
    if s >= 1.75 {
        "Freeze"
    } else if s > 0.6 {
        "Reverb"
    } else if s < 0.1 {
        "Dry"
    } else {
        "Spread"
    }
}

/// Where Space's scale mark sits: the reverb freezes from 175% (of a 200% travel).
pub const SPACE_FREEZE: f32 = 175.0;

/// The FM Pair's oscillator ratio as its knob prints it: the modulator's frequency to the
/// carrier's.
#[must_use]
pub fn ratio_text(pct: f32) -> String {
    format!("{:.2}:1", display::fm_ratio(knob(pct)))
}
