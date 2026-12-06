//! The Macro Oscillator's Modulation section: the family's
//! ([`crate::instrument_editor::modulation`]) with this instrument's destination groups.

pub use crate::instrument_editor::modulation::*;
use transit_dsp::plugins::macro_osc::matrix::DESTINATIONS;

/// A destination's group (the board's prefix) and its name without the group.
pub fn group_of(dest: usize) -> (&'static str, &'static str) {
    let name = DESTINATIONS.get(dest).copied().unwrap_or("Off");
    match dest {
        1 => ("Pitch", name),
        2..=4 => ("Tone", name),
        5 => ("Gate", name),
        6 | 14 => ("Output", name),
        7 | 8 => ("Filter", name),
        9 => ("Filter", "Env amount"),
        10 | 12 => ("LFO 1", name.strip_prefix("LFO 1 ").unwrap_or(name)),
        11 | 13 => ("LFO 2", name.strip_prefix("LFO 2 ").unwrap_or(name)),
        _ => ("", name),
    }
}
