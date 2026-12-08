//! This machine's controller profile in the undo history, for one case only: a mapping moved
//! between the session and the profile (`midi.map` with `from`) is one undo step, and undoing it
//! puts the mapping back in the store it came from. Every other profile change stays without an
//! undo step (ADR 0028 decision 5), like the I/O map.

use crate::Engine;
use transit_model::{Mapping, MappingSet};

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

impl Engine {
    /// The command running now changed the profile from `before`: the undo step it pushes (if
    /// it changes the document) carries the change, so undo and redo apply it too.
    pub(crate) fn note_profile_edit(&mut self, before: &MappingSet) {
        if let Some(edit) = ProfileEdit::between(before, &self.midi_profile) {
            self.profile_marks.push(edit);
        }
    }

    /// Apply the profile changes an undo step carries: forward for redo, backward for undo.
    pub(crate) fn apply_profile_edits(&mut self, edits: &[ProfileEdit], forward: bool) {
        if edits.is_empty() {
            return;
        }
        let order: Vec<&ProfileEdit> = if forward { edits.iter().collect() } else { edits.iter().rev().collect() };
        for edit in order {
            let (gone, back) = if forward { (&edit.removed, &edit.added) } else { (&edit.added, &edit.removed) };
            self.midi_profile.remove_where(|t| gone.iter().any(|m| m.target == *t));
            for m in back {
                // Each was stored before, so it is valid.
                let _ = self.midi_profile.set(m.clone());
            }
        }
        self.midi_profile_revision = self.midi_profile_revision.wrapping_add(1);
    }
}
