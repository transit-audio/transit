//! This machine's controller profile in the undo history, for one case only: a mapping moved
//! between the session and the profile (`midi.map` with `from`) is one undo step, and undoing it
//! puts the mapping back in the store it came from. Every other profile change stays without an
//! undo step (ADR 0028 decision 5), like the I/O map.
//!
//! A profile change made after the move makes no step and is in no record, so replaying a record
//! could delete it. Undo and Redo therefore replay the step on a copy first and are refused when an
//! operation would take out a mapping its own record does not hold whole; a squash is refused
//! when its records would conflict among themselves (ADR 0028 decision 19).

use crate::{Engine, EngineError, Result};
use transit_model::{Control, ControlTarget, Mapping, MappingSet, SourceKind, Strip};

/// The squash refusal (ADR 0028 decision 19).
const SQUASH_REFUSED: &str =
    "These steps cannot be merged: undoing them as one would delete a Controller mapping that one of them made. They stay separate steps.";

/// What one step changed in the profile: the mappings it removed and the ones it added.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ProfileEdit {
    removed: Vec<Mapping>,
    added: Vec<Mapping>,
}

impl ProfileEdit {
    /// The difference from `before` to `after`; `None` when they hold the same mappings.
    fn between(before: &MappingSet, after: &MappingSet) -> Option<Self> {
        let removed: Vec<Mapping> = before.iter().filter(|m| !after.iter().any(|a| a == *m)).cloned().collect();
        let added: Vec<Mapping> = after.iter().filter(|m| !before.iter().any(|b| b == *m)).cloned().collect();
        (!removed.is_empty() || !added.is_empty()).then_some(ProfileEdit { removed, added })
    }
}

/// A mapping a replay operation would take out that the operation's own record does not hold
/// whole. `stored`: the replay itself stored it earlier (not the profile the replay started from).
struct InTheWay {
    mapping: Mapping,
    stored: bool,
}

/// Replay `edits` on `profile`, forward (Redo: each record in order, removing its removed set by
/// target, then storing its added set) or backward (Undo: last record first, removing its added
/// set, then storing its removed set). Before each operation's effect is kept, `in_the_way` hears
/// of every mapping the operation took out (a removal by target, or a store's replace rule) that
/// is not, whole, in the set the record takes out; it returns true to stop the replay there.
/// Returns whether the replay ran to the end. Undo and Redo apply a step through this same code,
/// so the check and the change cannot disagree.
fn replay(profile: &mut MappingSet, edits: &[ProfileEdit], forward: bool, mut in_the_way: impl FnMut(InTheWay) -> bool) -> bool {
    let order: Vec<&ProfileEdit> = if forward { edits.iter().collect() } else { edits.iter().rev().collect() };
    // The mappings the replay stored that are still in `profile`.
    let mut stored: Vec<Mapping> = Vec::new();
    for edit in order {
        let (gone, back) = if forward { (&edit.removed, &edit.added) } else { (&edit.added, &edit.removed) };
        let ops = gone.iter().map(|m| (m, false)).chain(back.iter().map(|m| (m, true)));
        for (m, store) in ops {
            let before: Vec<Mapping> = profile.iter().cloned().collect();
            if store {
                // Each was stored before, so it is valid.
                let _ = profile.set(m.clone());
            } else {
                profile.remove(&m.target);
            }
            // An identical mapping stored over itself is not taken out: nothing is deleted.
            for taken in before.iter().filter(|b| !profile.iter().any(|a| a == *b)) {
                let was_stored = stored.iter().position(|s| s == taken).map(|i| stored.swap_remove(i)).is_some();
                if !gone.contains(taken) && in_the_way(InTheWay { mapping: taken.clone(), stored: was_stored }) {
                    return false;
                }
            }
            if store {
                stored.retain(|s| s != m);
                stored.push(m.clone());
            }
        }
    }
    true
}

impl Engine {
    /// The command running now changed the profile from `before`: the undo step it pushes (if
    /// it changes the document) carries the change, so undo and redo apply it too.
    pub(crate) fn note_profile_edit(&mut self, before: &MappingSet) {
        if let Some(edit) = ProfileEdit::between(before, &self.midi_profile) {
            self.profile_marks.push(edit);
        }
    }

    /// Apply the profile changes an undo step carries: forward for redo, backward for undo.
    /// [`Engine::history_profile_refused`] has passed, so nothing made since is in the way.
    pub(crate) fn apply_profile_edits(&mut self, edits: &[ProfileEdit], forward: bool) {
        if edits.is_empty() {
            return;
        }
        replay(&mut self.midi_profile, edits, forward, |_| false);
        self.midi_profile_revision = self.midi_profile_revision.wrapping_add(1);
    }

    /// The refusal of the next Undo (`redo` false) or Redo, if replaying its profile records would
    /// take out a Controller mapping made or changed after the step (ADR 0028 decision 19).
    /// Checked on a copy, before the history or anything else is touched.
    pub(crate) fn history_profile_refused(&self, redo: bool) -> Option<EngineError> {
        let step = if redo { self.redo.last() } else { self.undo.last() }?;
        if step.profile.is_empty() {
            return None;
        }
        let mut first = None;
        replay(&mut self.midi_profile.clone(), &step.profile, redo, |w| {
            first = Some(w.mapping);
            true
        });
        let m = first?;
        let (verb, further) = if redo { ("Redo", "redo") } else { ("Undo", "undo") };
        Some(EngineError::Refused(format!(
            "{verb} stopped: it would delete the Controller mapping {} to {}, which was made or changed after this step. To keep that mapping, stop here. To {further} further, remove that mapping first.",
            self.mapping_source_text(&m),
            self.profile_target_text(&m.target),
        )))
    }

    /// Before the last `n` steps are squashed: dry-run the merged step's Undo on a copy of the live
    /// profile, then its Redo on the result, going on through conflicts with mappings that came
    /// from the live profile (those are ordinary refusals the user can clear later). Refused when
    /// either replay would take out a mapping that it stored itself and that the taking record
    /// does not hold whole: no change to the live profile could ever clear that (ADR 0028
    /// decision 19).
    pub(crate) fn squash_profile_refused(&self, n: usize) -> Result<()> {
        let from = self.undo.len().saturating_sub(n);
        let edits: Vec<ProfileEdit> = self.undo[from..].iter().flat_map(|h| h.profile.iter().cloned()).collect();
        let mut profile = self.midi_profile.clone();
        let inner = |w: InTheWay| w.stored;
        if replay(&mut profile, &edits, false, inner) && replay(&mut profile, &edits, true, inner) {
            Ok(())
        } else {
            Err(EngineError::Refused(SQUASH_REFUSED.into()))
        }
    }

    /// When a command fails after it recorded profile changes (`midi.map` with `from` has
    /// returned, and the document check then refuses it, or it panics), put the profile back as
    /// it was before the command: the records undone backward, and forgotten.
    pub(crate) fn undo_profile_marks(&mut self) {
        let marks = std::mem::take(&mut self.profile_marks);
        self.apply_profile_edits(&marks, false);
    }

    /// A mapping's source as the MIDI Mappings window's Source column reads it.
    fn mapping_source_text(&self, m: &Mapping) -> String {
        match m.source.kind {
            SourceKind::Cc => format!("CC {}", m.source.number),
            SourceKind::Note => format!("Note {} ({})", transit_midi::note_name(m.source.number, self.message_middle_c), m.source.number),
        }
    }

    /// A Controller mapping's target as the MIDI Mappings window's Target column reads it
    /// ("Strip 2: Volume"; a plug-in parameter by its device's and parameter's names).
    fn profile_target_text(&self, t: &ControlTarget) -> String {
        let Strip::Position(n) = t.strip else { return t.control.label() };
        let track = usize::from(n).checked_sub(1).and_then(|i| self.doc.tracks.get(i));
        let control = match (&t.control, track) {
            (Control::Plugin { slot, param }, Some(track)) => {
                let device = if *slot == transit_model::AutoParam::INSTRUMENT_SLOT {
                    track.instrument.as_ref()
                } else {
                    track.mixer.inserts.get(usize::from(*slot)).and_then(Option::as_ref)
                };
                match device {
                    Some(d) => {
                        let info = transit_dsp::plugin_info(&d.plugin)
                            .or_else(|| transit_clap_host::cached_info(&d.plugin))
                            .or_else(|| transit_vst3_host::cached_info(&d.plugin));
                        let plugin = info.map_or_else(|| d.plugin.clone(), |i| i.name.to_string());
                        match info.and_then(|i| i.param(param)) {
                            Some(p) if p.group.is_empty() => format!("{plugin} > {}", p.name),
                            Some(p) => format!("{plugin} > {} > {}", p.group.replace('/', " > "), p.name),
                            None => format!("{plugin} > parameter {param}"),
                        }
                    }
                    None => t.control.label(),
                }
            }
            _ => t.control.label(),
        };
        format!("Strip {n}: {control}")
    }
}

#[cfg(test)]
#[path = "midi_undo_tests.rs"]
mod tests;
