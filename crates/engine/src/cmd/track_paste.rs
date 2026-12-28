//! Copy Track and Paste Track: `track.copy`, `track.paste`.
//!
//! Copy Track holds the document as it was then, so the paste has what the tracks had when they were
//! copied, also after they were changed or deleted. The copy itself is Duplicate Track's
//! ([`super::track_copy::copy_tracks`]); what is added here is the place it lands in and the
//! references: a track, bus or source the copy names may be gone since, or its number may name
//! something else after an undo.
//!
//! The copied tracks belong to their session, like copied audio clips (#476): another document drops
//! them ([`crate::Clipboard::forget_session_sources`]).

use super::track::{folder_bus, in_folder};
use super::track_copy::{block_of, copy_of, copy_tracks, copyable, end_of, join_rack_as, place, roots, with_members};
use super::*;
use crate::{Clipboard, TrackCopy};
use serde_json::json;
use std::borrow::Cow;
use std::collections::BTreeMap;
use transit_model::{BusId, ClipContent, KeyFrom, MAX_RACK_MEMBERS, Route, Session, SourceId, Track, TrackId, TrackKind};

pub(super) fn has_copied_track(e: &Engine) -> std::result::Result<(), String> {
    if e.clipboard.whole_tracks.is_some() { Ok(()) } else { Err("no track has been copied".into()) }
}

pub(super) fn copy(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "track.copy";
    let asked = copyable(e.session(), tracks_required(e, id, p)?);
    // In session order, as they are pasted: the first one of the paste's reply is the top one.
    let tracks: Vec<TrackId> = e.session().tracks.iter().map(|t| t.id).filter(|t| asked.contains(t)).collect();
    if tracks.is_empty() {
        return Err(bad(id, "the master track can't be copied"));
    }
    let held = TrackCopy { doc: e.session_arc(), tracks: tracks.clone(), known_below: u64::MAX };
    e.set_clipboard(Clipboard { whole_tracks: Some(held), ..Clipboard::default() });
    Ok(json!({"tracks": tracks}))
}

pub(super) fn paste(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "track.paste";
    has_copied_track(e).map_err(|m| bad(id, m))?;
    let Some(held) = e.clipboard.whole_tracks.clone() else { return Err(bad(id, "no track has been copied")) };
    let below = track_param(e, id, p, "below")?;
    let s = e.session_mut();
    let below = below.or_else(|| s.tracks.iter().rev().map(|t| t.id).find(|t| s.edit.selected_tracks.contains(t)));
    let from = at_tempo_of(&held.doc, s, &held.tracks).map_err(|m| bad(id, m))?;
    let from: &Session = &from;
    // No number of the copied document is given out again: one that is not here names nothing.
    s.next_id = s.next_id.max(from.next_id);
    let first_new = s.next_id.max(1);
    let roots = roots(from, &held.tracks);
    let (parent, at) = place_below(s, below, roots.iter().any(|t| from.track(*t).is_some_and(Track::is_folder)));

    let copies = copy_tracks(s, from, &with_members(from, &held.tracks), |_| {});
    let (mut block, mut into_group) = (Vec::new(), Vec::new());
    for root in from.tracks.iter().map(|t| t.id).filter(|t| roots.contains(t)) {
        block.extend(block_of(s, &copies, from, root));
        if let Some(copy) = copy_of(&copies, root) {
            let same_folder = parent == from.track(root).and_then(|t| t.folder) && parent.is_none_or(|f| f.0 < held.known_below);
            into_group.extend(enter_folder(s, from, (root, copy), parent, same_folder).map_err(|m| bad(id, m))?.map(|bus| (copy, bus)));
        }
    }
    let mut here = Here { from, known_below: held.known_below, first_new, sources: BTreeMap::new() };
    for (_, copy) in &copies {
        here.resolve(s, *copy);
    }
    for (copy, bus) in into_group {
        if let Some(t) = s.track_mut(copy) {
            t.mixer.output = bus;
        }
    }
    place(s, &block, at);
    enable_free_hardware(s, &copies);
    let out: Vec<TrackId> = held.tracks.iter().filter_map(|t| copy_of(&copies, *t)).collect();
    s.edit.selected_tracks.clone_from(&out);
    Ok(json!({"tracks": out}))
}

/// The copied document with the music of `tracks` where the session's tempo map puts it now: a tempo
/// change since the copy moved everything else that follows its bars.
fn at_tempo_of<'a>(doc: &'a Session, s: &Session, tracks: &[TrackId]) -> std::result::Result<Cow<'a, Session>, String> {
    if doc.tempo == s.tempo {
        return Ok(Cow::Borrowed(doc));
    }
    let mut moved = doc.clone();
    moved.tempo = s.tempo.clone();
    // Only the copied tracks: another one's clips must not refuse the paste.
    let copied = with_members(doc, tracks);
    moved.tracks.retain(|t| copied.contains(&t.id));
    crate::retime::retime_to_tempo(&mut moved, &doc.tempo)?;
    let mut retimed = std::mem::take(&mut moved.tracks).into_iter().peekable();
    moved.tracks = doc.tracks.iter().map(|t| retimed.next_if(|r| r.id == t.id).unwrap_or_else(|| t.clone())).collect();
    Ok(Cow::Owned(moved))
}

/// The folder and the index of a paste below `below`: beside it in its folder, after a group's last
/// member, at the end without one, and never below the master. A copied group goes below the
/// outermost group around `below`: groups are one level deep.
fn place_below(s: &Session, below: Option<TrackId>, group: bool) -> (Option<TrackId>, usize) {
    let end = s.tracks.iter().position(|t| t.kind == TrackKind::Master).unwrap_or(s.tracks.len());
    let Some(mut target) = below.filter(|t| s.track(*t).is_some_and(|t| t.kind != TrackKind::Master)) else { return (None, end) };
    if group {
        target = s.tracks.iter().find(|t| t.folder.is_none() && in_folder(s, target, t.id)).map_or(target, |t| t.id);
    }
    (s.track(target).and_then(|t| t.folder), end_of(s, target))
}

/// The copy of `root` goes into `parent`, routed as `track.move_to_folder` and
/// `track.remove_from_folder` route a track they move, and joins a rack there, with its own zones in
/// the rack it was copied from. A full rack refuses it. The answer is the group's bus when the copy
/// plays through it: a number of the session as it is now, set once the copy's own are resolved.
fn enter_folder(
    s: &mut Session,
    from: &Session,
    (root, copy): (TrackId, TrackId),
    parent: Option<TrackId>,
    same_folder: bool,
) -> std::result::Result<Option<Route>, String> {
    let old_bus = from.track(root).and_then(|t| t.folder).and_then(|f| folder_bus(from, f));
    let new_bus = parent.and_then(|f| folder_bus(s, f));
    let Some(t) = s.track_mut(copy) else { return Ok(None) };
    t.folder = parent;
    if same_folder {
        return join_rack_as(s, from, root, copy).map(|()| None);
    }
    let follows = t.mixer.output == Route::Main || old_bus.as_ref() == Some(&t.mixer.output);
    if follows {
        t.mixer.output = Route::Main;
    }
    let bus = new_bus.filter(|_| follows);
    let midi = t.kind.is_midi();
    let Some(folder) = parent.filter(|_| midi) else { return Ok(bus) };
    if s.track(folder).and_then(|f| f.rack.as_ref()).is_some_and(|r| r.members.len() >= MAX_RACK_MEMBERS) {
        return Err(format!("a rack plays at most {MAX_RACK_MEMBERS} instruments"));
    }
    super::rack::join(s, folder, &[copy]);
    Ok(bus)
}

/// What the copied document's numbers name in the session now.
struct Here<'a> {
    from: &'a Session,
    /// Numbers from here on were given out again since the copy, or can be ([`TrackCopy::known_below`]).
    known_below: u64,
    /// The first number this paste gave out: from here on they are the copies' own.
    first_new: u64,
    /// The sources brought back, by their number in the copied document.
    sources: BTreeMap<u64, SourceId>,
}

impl Here<'_> {
    /// Points everything the pasted track names outside the copy at what is here now. A bus that is
    /// gone comes back under its name, audio comes back from the copy; a track that is gone is
    /// named by a number of its own, which no other track ever gets.
    fn resolve(&mut self, s: &mut Session, copy: TrackId) {
        let Some(mut t) = s.track(copy).cloned() else { return };
        t.mixer.vca = t.mixer.vca.filter(|v| self.has_track(s, TrackId(*v)));
        if let Some(m) = t.midi_from.as_mut() {
            m.track = self.track(s, m.track);
        }
        if let Some(a) = t.audio_from.as_mut() {
            a.track = self.track(s, a.track);
        }
        self.route(s, &mut t.mixer.input);
        self.route(s, &mut t.mixer.output);
        for send in t.mixer.sends.iter_mut().flatten() {
            self.route(s, &mut send.target);
        }
        for key in t.mixer.inserts.iter_mut().flatten().filter_map(|i| i.key.as_mut()) {
            match &mut key.from {
                KeyFrom::Track(k) => *k = self.track(s, *k),
                KeyFrom::Bus(b) => *b = self.bus(s, *b),
            }
        }
        for clip in t.playlists.iter_mut().flat_map(|p| &mut p.clips) {
            if let ClipContent::Audio { source, .. } = &mut clip.content {
                *source = self.source(s, *source);
            }
        }
        if let Some(patch) = t.instrument.as_mut().and_then(|i| i.sampler_patch.as_mut()) {
            patch.remap_media(|id| self.source(s, id));
        }
        if let Some(f) = t.freeze.as_mut() {
            f.source = self.source(s, f.source);
        }
        if let Some(here) = s.track_mut(copy) {
            *here = t;
        }
    }

    fn known(&self, id: u64) -> bool {
        id < self.known_below || id >= self.first_new
    }

    fn has_track(&self, s: &Session, id: TrackId) -> bool {
        self.known(id.0) && s.track(id).is_some()
    }

    /// Track 0 is the disconnected sentinel and stays.
    fn track(&self, s: &mut Session, id: TrackId) -> TrackId {
        if id.0 == 0 || self.has_track(s, id) { id } else { TrackId(s.alloc()) }
    }

    fn route(&self, s: &mut Session, r: &mut Route) {
        if let Route::Bus(b) = r {
            *b = self.bus(s, *b);
        }
    }

    fn bus(&self, s: &mut Session, id: BusId) -> BusId {
        if self.known(id.0) && s.bus(id).is_some() {
            return id;
        }
        // As Import Session Data: busses are matched by name, created when missing.
        match self.from.bus(id) {
            Some(b) => s.add_bus(&b.name, b.format),
            None => BusId(s.alloc()),
        }
    }

    fn source(&mut self, s: &mut Session, id: SourceId) -> SourceId {
        if let Some(here) = self.sources.get(&id.0) {
            return *here;
        }
        // A source that is here is the same one, also after its file was relinked: the copy plays
        // what every other clip of it plays.
        let here = if self.known(id.0) && s.source(id).is_some() {
            id
        } else {
            let audio = self.from.pool.get(id);
            let new = SourceId(s.alloc());
            if let Some(was) = self.from.source(id) {
                // Its file may be gone with the source: the audio in memory is written again on save.
                let unsaved = audio.is_some_and(|a| !a.is_disk());
                s.sources.push(transit_model::Source { id: new, unsaved, ..was.clone() });
            }
            if let Some(audio) = audio {
                s.pool.insert(new, std::sync::Arc::clone(audio));
            }
            new
        };
        self.sources.insert(id.0, here);
        here
    }
}

/// A send path serves one hardware insert: the copies' inserts stay on where theirs is free, as after Copy, Delete, Paste, and are switched off with the
/// reason where it is not. The tracks that were here keep theirs.
fn enable_free_hardware(s: &mut Session, copies: &[(TrackId, TrackId)]) {
    let mut on = Vec::new();
    for (_, copy) in copies {
        let Some(t) = s.track_mut(*copy) else { continue };
        for (slot, h) in t.mixer.inserts.iter_mut().enumerate().filter_map(|(i, x)| Some((i, x.as_mut()?.hardware.as_mut()?))) {
            if h.disabled.is_none() {
                h.disabled = Some("send path in use".into());
                on.push((*copy, slot));
            }
        }
    }
    let set = |s: &mut Session, (t, slot): (TrackId, usize), why: Option<String>| {
        if let Some(h) = s.track_mut(t).and_then(|t| t.mixer.inserts.get_mut(slot)?.as_mut()?.hardware.as_mut()) {
            h.disabled = why;
        }
    };
    for at in on {
        let user = |s: &Session| {
            let send = s.track(at.0)?.mixer.inserts.get(at.1)?.as_ref()?.hardware.as_ref()?.send.clone();
            let uses = |t: &&Track| {
                t.mixer
                    .inserts
                    .iter()
                    .flatten()
                    .filter_map(|i| i.hardware.as_ref())
                    .any(|h| h.disabled.is_none() && h.send.eq_ignore_ascii_case(&send))
            };
            s.tracks.iter().find(uses).map(|t| t.name.clone())
        };
        let taken = user(s);
        set(s, at, None);
        if let Some(c) = transit_model::hardware_conflict(s) {
            set(s, at, Some(taken.map_or(c.reason, |name| format!("send path in use by {name}"))));
        }
    }
}

#[cfg(test)]
#[path = "track_paste_tests.rs"]
mod tests;
