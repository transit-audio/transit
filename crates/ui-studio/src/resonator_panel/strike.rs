//! The strike well's picture (#778): the request is every parameter's value as the panel shows it,
//! rendered by `transit_dsp::plugins::resonator::preview` on the family's worker
//! ([`crate::instrument_editor::preview`]), and the readouts around it.
//!
//! - **The request** changes whenever any parameter does (the shaper and the matrix shape the
//!   strike too), so the picture follows every control; it does not follow the played notes (the
//!   instrument publishes no voice activity): it is always one strike at C3.
//! - **The readouts:** `STRIKE · <model>`, and on Chord Strings the chord Structure picks, named
//!   from the chord table at the current polyphony (`CHORD m7`); on the right the note in the
//!   Middle C setting and the window (`C3 · 3.0 s window`).

use super::models::{CHORD_STRINGS, model_text};
use crate::StudioApp;
use crate::instrument_editor::Dev;
use crate::instrument_editor::preview::Render;
use transit_dsp::plugins::resonator::preview::{NOTE, Request, Strike, render, render_until};
use transit_dsp::plugins::resonator::{STRUCTURE_MAX, chord_name, chord_of};

impl Render for Request {
    type Out = Strike;
    const THREAD: &'static str = "resonator-preview";

    fn render(&self) -> Strike {
        render(self)
    }

    /// A strike renders in 100 ms steps: one overtaken by a newer request ends at its next step
    /// (once its partials are in) with the strike so far.
    fn render_until(&self, stop: &dyn Fn() -> bool) -> Strike {
        render_until(self, stop)
    }
}

/// The request for the current values: every parameter in the table's order, as the controls show
/// them (an automation lane being followed included).
pub fn request(app: &StudioApp, dev: Dev) -> Request {
    Request { values: dev.info.params.iter().map(|p| dev.value(app, p.id)).collect() }
}

/// The chord Chord Strings plays at the current Structure and Voices: its name from the chord
/// table (`None` on the other models).
pub fn chord(app: &StudioApp, dev: Dev, model: usize) -> Option<&'static str> {
    if model != CHORD_STRINGS {
        return None;
    }
    let structure = (dev.value(app, "structure") / 100.0).min(STRUCTURE_MAX);
    let polyphony = match dev.index(app, "polyphony") {
        0 => 1,
        1 => 2,
        _ => 4,
    };
    Some(chord_name(polyphony, chord_of(structure)))
}

/// The well's left readout.
pub fn readout(app: &StudioApp, dev: Dev, model: usize) -> String {
    let name = model_text(model).name;
    match chord(app, dev, model) {
        Some(c) => format!("STRIKE · {name} · CHORD {c}"),
        None => format!("STRIKE · {name}"),
    }
}

/// The well's right readout: the note in the Middle C setting, and the window once a render has
/// landed.
pub fn right_readout(app: &StudioApp, shown: Option<&Strike>) -> String {
    let note = transit_midi::note_name(NOTE, app.ui.middle_c);
    match shown {
        Some(s) => format!("{note} · {:.1} s window", s.window_s as f32),
        None => note,
    }
}
