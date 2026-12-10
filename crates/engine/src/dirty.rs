//! What counts as a modification of the open document ([`Engine::is_dirty`]): the document as
//! last opened or saved against the current one, apart from what changes without editing (the
//! selection, the playhead, the zoom, what is held or armed, the identity) and the bytes of a
//! hosted device's state that are known to vary on every read.
//!
//! **State noise.** Some hosted plug-ins return state bytes that differ on every read with nothing
//! done to them: a few bytes carry a counter, a random value or a time. Each read before the save
//! question stores the new bytes, so without a rule the session would read modified right after a
//! save. The rule works on the decoded bytes, by position:
//! - The host reads such a device twice with nothing done in between (no playback, recording,
//!   open gesture or plug-in loading) and hands both reads to [`Engine::learn_state_noise`]. When
//!   the two reads have the same length, the positions where they differ are learned as varying
//!   positions of that device. The set only grows while the length stays; a pair of one other
//!   length (a real edit changed it, such as a preset switch) starts a new set at that length. It
//!   is kept per device instance (track and uid, so a duplicated track's copy learns its own) and
//!   is forgotten when the session is replaced.
//! - A difference between the saved state and the current state is noise, and no modification,
//!   only if both have the length the positions were learned at and every differing byte is at a
//!   learned position. Any other difference (another length, one byte elsewhere) is a change.
//! - A device whose two reads differ in length, or whose varying positions exceed the bound
//!   ([`STATE_NOISE_MAX_POSITIONS`] positions, or more than one byte in
//!   [`STATE_NOISE_BYTES_PER_POSITION`]), is not maskable at all: every change of its state counts.
//!
//! The state bytes are still stored and saved; the plug-in's own notice
//! ([`Engine::mark_plugin_state_changed`]) and its parameter edits still count. A real edit that
//! changes only bytes already learned as varying is the one change this rule cannot see (a known
//! limit). A real value that changes between the two reads without anything the host can see (a
//! control held in the plug-in's own window) is learned as varying too; for that reason the timed
//! read does not learn from a plug-in whose editor window is open.

use super::*;
use std::collections::{BTreeSet, HashMap};

/// The most varying byte positions a device may have and still be maskable.
pub const STATE_NOISE_MAX_POSITIONS: usize = 4096;
/// A maskable device has at most one varying position per this many bytes of its state (1
/// percent).
pub const STATE_NOISE_BYTES_PER_POSITION: usize = 100;

/// What is known about the varying bytes of one device's state.
#[derive(Clone, Debug)]
pub(crate) enum StateNoise {
    /// These positions varied between two reads of a state of `len` bytes.
    Positions { len: usize, at: BTreeSet<usize> },
    /// Its reads differed in length or in too many positions: every change of its state counts.
    Unmaskable,
}

/// The learned noise of each device, by (track, uid).
pub(crate) type NoiseMap = HashMap<(TrackId, u64), StateNoise>;

/// Whether `count` varying positions in a state of `len` bytes are within the bound.
fn within_bound(count: usize, len: usize) -> bool {
    count <= STATE_NOISE_MAX_POSITIONS && count.saturating_mul(STATE_NOISE_BYTES_PER_POSITION) <= len
}

impl Engine {
    /// Learns from two reads of the hosted device `uid` on `track` taken one right after the other
    /// with nothing done in between (see the module docs). Reads that agree teach nothing; reads
    /// of different lengths, or too many varying positions, make the device unmaskable; two reads
    /// of one length other than the learned one replace what was learned. A uid of 0 (a device
    /// without one) is ignored.
    pub fn learn_state_noise(&mut self, track: TrackId, uid: u64, first: &[u8], second: &[u8]) {
        if uid == 0 || first == second {
            return;
        }
        let entry = self.state_noise.entry((track, uid)).or_insert_with(|| StateNoise::Positions { len: first.len(), at: BTreeSet::new() });
        if let StateNoise::Positions { len, at } = entry {
            let pair_agrees = first.len() == second.len();
            if pair_agrees && first.len() != *len {
                // A real edit changed the state's length (a preset switch): the positions belong
                // to the old layout. Learn afresh at the new length; masking needs the saved and
                // the current state at the learned length, so nothing at the old one is masked.
                (*len, *at) = (first.len(), BTreeSet::new());
            }
            if pair_agrees {
                for (i, _) in first.iter().zip(second).enumerate().filter(|(_, (a, b))| a != b) {
                    at.insert(i);
                    if !within_bound(at.len(), *len) {
                        break;
                    }
                }
            }
            if !pair_agrees || !within_bound(at.len(), *len) {
                *entry = StateNoise::Unmaskable;
            }
        }
        // `is_dirty`'s answer for this revision may have counted those bytes: ask again.
        self.dirty_at.set((self.revision.wrapping_sub(1), false));
    }

    /// How many varying positions were learned for the device `uid` on `track` while it is
    /// maskable; None when nothing was learned or it is unmaskable.
    pub fn state_noise_positions(&self, track: TrackId, uid: u64) -> Option<usize> {
        match self.state_noise.get(&(track, uid))? {
            StateNoise::Positions { at, .. } => Some(at.len()),
            StateNoise::Unmaskable => None,
        }
    }

    /// Whether the device `uid` on `track` was found unmaskable (see the module docs).
    pub fn state_noise_unmaskable(&self, track: TrackId, uid: u64) -> bool {
        matches!(self.state_noise.get(&(track, uid)), Some(StateNoise::Unmaskable))
    }
}

/// The stored state of every hosted device of `s` named in `noise` (inserts, instruments and MIDI
/// effect stages), by (track, uid).
fn states_of<'a>(s: &'a Session, noise: &NoiseMap) -> HashMap<(TrackId, u64), &'a Option<String>> {
    let mut out = HashMap::new();
    for t in &s.tracks {
        let devices = t.mixer.inserts.iter().flatten().chain(t.instrument.as_ref()).map(|i| (i.uid.get(), &i.state));
        for (uid, state) in devices.chain(t.midi_effects.iter().map(|fx| (fx.uid.get(), &fx.state))) {
            if noise.contains_key(&(t.id, uid)) {
                out.insert((t.id, uid), state);
            }
        }
    }
    out
}

/// Whether the state `now` differs from `saved` (both base64) only at the learned positions of
/// `noise`, both having the length they were learned at.
fn only_noise(saved: &str, now: &str, noise: &StateNoise) -> bool {
    let StateNoise::Positions { len, at } = noise else { return false };
    let (Some(a), Some(b)) = (transit_model::b64::decode(saved), transit_model::b64::decode(now)) else { return false };
    a.len() == *len && b.len() == *len && a.iter().zip(&b).enumerate().all(|(i, (x, y))| x == y || at.contains(&i))
}

/// Equal apart from what changes without editing: the selection, the playhead, the zoom, and the
/// learned varying bytes of hosted states (see the module docs).
pub(crate) fn same_document(saved: &Session, doc: &Session, noise: &NoiseMap) -> bool {
    let mut doc = doc.clone();
    for (t, f) in doc.tracks.iter_mut().zip(&saved.tracks) {
        (t.mixer.record_arm, t.mixer.input_monitor) = (f.mixer.record_arm, f.mixer.input_monitor);
        t.mixer.touched.clone_from(&f.mixer.touched);
    }
    if !noise.is_empty() {
        let kept = states_of(saved, noise);
        for t in &mut doc.tracks {
            let id = t.id;
            let take = |uid: u64, state: &mut Option<String>| {
                let (Some(was), Some(n)) = (kept.get(&(id, uid)), noise.get(&(id, uid))) else { return };
                if let (Some(a), Some(b)) = (was.as_deref(), state.as_deref())
                    && a != b
                    && only_noise(a, b, n)
                {
                    state.clone_from(was);
                }
            };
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
#[path = "dirty_noise_tests.rs"]
mod dirty_noise_tests;
