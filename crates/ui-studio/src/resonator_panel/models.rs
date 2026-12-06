//! The Resonator's per-model text (#778): each model's short picker name, its one-line card
//! description, and what each of the four hero knobs does for it (the knobs' context sub-labels),
//! worded from the help entries (`docs/help/resonator.toml`: Model, Structure, Brightness, Damping,
//! Position) and checked against the part's code (`transit-resonator`, `part.rs`, `modal.rs`,
//! `string.rs`, `plucker.rs`, `fm_voice.rs`). On the modal model Position weights the modes as a
//! strike or pickup point does (`ModalResonator::process`); on the string models it sets where the
//! noise burst plucks (`Plucker::trigger`) and where the string is picked up (`KarplusString`'s
//! pickup tap). String and Reverb is the inharmonic string through a reverb, so its Structure is
//! the string's dispersion.
//! Damping controls string decay and reverb amount and time.
//! Position controls the pluck/pickup position and crossmixes the two outputs before reverb.
//! The FM voice takes Structure as its ratio, Brightness as its index and Position as its feedback.

use transit_dsp::plugins::resonator::MODELS;

/// One model's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelText {
    /// The model's full name (the parameter's choice).
    pub name: &'static str,
    /// The picker's name: at most 12 characters, unique.
    pub short: &'static str,
    /// The card's one-line description.
    pub description: &'static str,
    /// The sub-labels of Structure, Brightness, Damping and Position.
    pub knobs: [&'static str; 4],
}

/// The six models in the firmware's order (the `model` choices).
pub const MODEL_TEXT: [ModelText; 6] = [
    ModelText {
        name: MODELS[0],
        short: "Modal",
        description: "A bank of tuned modes, like a bar, a bell or a plate",
        knobs: ["Mode spacing", "High modes", "Ring time", "Strike / pickup"],
    },
    ModelText {
        name: MODELS[1],
        short: "Sympathetic",
        description: "A plucked string with strings ringing in sympathy",
        knobs: ["Intervals", "High partials", "Ring time", "Pluck / pickup"],
    },
    ModelText {
        name: MODELS[2],
        short: "Inharmonic",
        description: "A string with stiffness or a buzzing bridge",
        knobs: ["Dispersion", "High partials", "Ring time", "Pluck / pickup"],
    },
    ModelText { name: MODELS[3], short: "FM Voice", description: "Two sine operators", knobs: ["FM ratio", "FM index", "Ring time", "Feedback"] },
    ModelText {
        name: MODELS[4],
        short: "Chords",
        description: "Sympathetic strings tuned to a chord",
        knobs: ["Chord", "High partials", "Ring time", "Pluck / pickup"],
    },
    ModelText {
        name: MODELS[5],
        short: "Str + Reverb",
        description: "The inharmonic string through a reverb",
        knobs: ["Dispersion", "High partials", "Ring · reverb", "Pickup / mix"],
    },
];

/// The Chord Strings model's index.
pub const CHORD_STRINGS: usize = 4;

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
