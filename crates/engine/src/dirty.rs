//! What counts as a modification of the open document ([`Engine::is_dirty`]): the document as
//! last opened or saved against the current one, apart from what changes without editing (the
//! selection, the playhead, the zoom, what is held or armed, the identity) and the state bytes of
//! a hosted device known to be unstable.
//!
//! **Unstable state.** Some hosted plug-ins return different state bytes on every read with
//! nothing done to them (the bytes carry a timestamp, a counter or an id). Each read before the
//! save question would store new bytes and make the session read modified right after a save. The
//! host marks such a device ([`Engine::mark_state_unstable`]) when two reads with nothing done in
//! between disagree; from then on, until the session is replaced, its state bytes are not evidence
//! of a modification. They are still stored and saved; the plug-in's own notice
//! ([`Engine::mark_plugin_state_changed`]) and its parameter edits still count.

use super::*;
use std::collections::{HashMap, HashSet};

impl Engine {
    /// Marks the hosted device `uid` as one whose state bytes change on every read (see the
    /// module docs). A uid of 0 (a device without one) is ignored.
    pub fn mark_state_unstable(&mut self, uid: u64) {
        if uid != 0 && self.unstable_states.insert(uid) {
            // `is_dirty`'s answer for this revision may count those bytes: ask again.
            self.dirty_at.set((self.revision.wrapping_sub(1), false));
        }
    }

    /// Whether the hosted device `uid` was marked with [`Engine::mark_state_unstable`].
    pub fn state_unstable(&self, uid: u64) -> bool {
        self.unstable_states.contains(&uid)
    }
}

/// The stored state of every hosted device of `s` with a uid in `uids` (inserts, instruments and
/// MIDI effect stages), by uid.
fn states_of(s: &Session, uids: &HashSet<u64>) -> HashMap<u64, Option<String>> {
    let devices = s.tracks.iter().flat_map(|t| t.mixer.inserts.iter().flatten().chain(t.instrument.as_ref())).map(|i| (i.uid.get(), &i.state));
    let stages = s.tracks.iter().flat_map(|t| t.midi_effects.iter()).map(|fx| (fx.uid.get(), &fx.state));
    devices.chain(stages).filter(|(uid, _)| uids.contains(uid)).map(|(uid, state)| (uid, state.clone())).collect()
}

/// Equal apart from what changes without editing: the selection, the playhead, the zoom, and the
/// state bytes of the devices in `unstable` (see the module docs).
pub(crate) fn same_document(saved: &Session, doc: &Session, unstable: &HashSet<u64>) -> bool {
    let mut doc = doc.clone();
    for (t, f) in doc.tracks.iter_mut().zip(&saved.tracks) {
        (t.mixer.record_arm, t.mixer.input_monitor) = (f.mixer.record_arm, f.mixer.input_monitor);
        t.mixer.touched.clone_from(&f.mixer.touched);
    }
    if !unstable.is_empty() {
        let kept = states_of(saved, unstable);
        let take = |uid: u64, state: &mut Option<String>| {
            if let Some(was) = kept.get(&uid) {
                state.clone_from(was);
            }
        };
        for t in &mut doc.tracks {
            for i in t.mixer.inserts.iter_mut().flatten().chain(t.instrument.as_mut()) {
                take(i.uid.get(), &mut i.state);
            }
            for fx in &mut t.midi_effects {
                take(fx.uid.get(), &mut fx.state);
            }
        }
    }
    // The identity is not an edit (O.4.6): one given at load leaves the document unmodified.
    doc.id = saved.id;
    let (from, to) = (&saved.edit, &mut doc.edit);
    to.selection = from.selection;
    to.timeline_selection = from.timeline_selection;
    to.selected_tracks.clone_from(&from.selected_tracks);
    to.selected_clips.clone_from(&from.selected_clips);
    to.playhead = from.playhead;
    to.zoom = from.zoom;
    *saved == doc
}

#[cfg(test)]
#[path = "dirty_unstable_tests.rs"]
mod dirty_unstable_tests;
