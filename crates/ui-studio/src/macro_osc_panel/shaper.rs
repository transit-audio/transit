//! The Macro Oscillator's Shaper: the family's ([`crate::instrument_editor::shaper`]).

pub(crate) use crate::instrument_editor::shaper::*;

/// The collapse key of the Macro Oscillator's section in `UiState::device_sections`.
#[cfg(test)]
pub fn section_key(section: &str) -> String {
    crate::instrument_editor::shaper::section_key(super::MACRO_OSC, section)
}
