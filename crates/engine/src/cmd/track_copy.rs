//! Copies of whole tracks: `track.duplicate`, and the copy `track.paste` makes ([`super::track_paste`]).
//!
//! A copy is verbatim: clips (hidden events included, ADR 0052 decision 17.10), instrument, MIDI
//! effects, inserts, sends, routing, mixer settings and automation. What names the original by its id
//! is given to the copy too: the settings a clip owns outside itself ([`crate::locks::copy_owned_from`]) and
//! the track's own ([`copy_track_values`]).
//!
//! Tracks copied in one command form their own set, as ADR 0068 decision 3a.3 rules for an instrument
//! and its receiving tracks: a reference from one copied track to another points at the copy. A
//! reference to a track that was not copied stays as it is, except an instrument output, which feeds
//! one track only: that copy is parked (3a.1).
//!
//! A group comes with its members. It owns its summing bus, so its copy gets a bus of its own: two
//! groups on one bus would play every member twice.

use super::track::{in_folder, unique_folder_bus_name};
use super::*;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use transit_model::{BusId, InsertUid, KeyFrom, MAX_RACK_MEMBERS, MacroMapping, RackMember, Route, Session, Track, TrackId, TrackKind};

/// The new number of each number of the original's: the clip groups and loops of the copies.
type Renumbered = BTreeMap<u64, u64>;

pub(super) fn duplicate(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "track.duplicate";
    let asked = copyable(e.session(), tracks_required(e, id, p)?);
    if asked.is_empty() {
        return Err(bad(id, "the master track can't be duplicated"));
    }
    let (playlists, automation, inserts, sends) =
        (bool_or(p, "playlists", true), bool_or(p, "automation", true), bool_or(p, "inserts", true), bool_or(p, "sends", true));
    let from = e.session_arc();
    let s = e.session_mut();
    let copies = copy_tracks(s, &from, &with_members(&from, &asked), |t| {
        t.name = format!("{}.dup", t.name);
        if !playlists {
            t.playlists.iter_mut().for_each(|p| p.clips.clear());
        }
        if !automation {
            t.automation.clear();
        }
        if !inserts {
            t.mixer.inserts.iter_mut().for_each(|i| *i = None);
        }
        if !sends {
            t.mixer.sends.iter_mut().for_each(|i| *i = None);
        }
    });
    for (original, copy) in &copies {
        // A copy would send on the original's path: keep its hardware inserts, switched off.
        let why = format!("send path in use by {}", from.track(*original).map_or("the original", |o| o.name.as_str()));
        if let Some(t) = s.track_mut(*copy) {
            t.mixer.inserts.iter_mut().flatten().filter_map(|i| i.hardware.as_mut()).for_each(|h| h.disabled = Some(why.clone()));
        }
    }
    // Each copy goes directly below its original, a group's below the group's last member.
    for root in roots(&from, &asked) {
        let block = block_of(s, &copies, &from, root);
        let at = end_of(s, root);
        place(s, &block, at);
        if let Some(copy) = copy_of(&copies, root) {
            join_rack_as(s, &from, root, copy).map_err(|m| bad(id, m))?;
        }
    }
    let out: Vec<TrackId> = asked.iter().filter_map(|t| copy_of(&copies, *t)).collect();
    s.edit.selected_tracks = out.clone();
    Ok(json!({"tracks": out}))
}

/// The tracks of `asked` that can be copied, each once: a session has one master.
pub(super) fn copyable(s: &Session, asked: Vec<TrackId>) -> Vec<TrackId> {
    let mut seen = BTreeSet::new();
    asked.into_iter().filter(|t| s.track(*t).is_some_and(|t| t.kind != TrackKind::Master) && seen.insert(t.0)).collect()
}

/// The tracks of `asked` that are not inside another one of them.
pub(super) fn roots(s: &Session, asked: &[TrackId]) -> Vec<TrackId> {
    asked.iter().copied().filter(|t| !asked.iter().any(|root| root != t && in_folder(s, *t, *root))).collect()
}

/// `asked` and every track inside a group among them, in session order.
pub(super) fn with_members(s: &Session, asked: &[TrackId]) -> Vec<TrackId> {
    s.tracks.iter().map(|t| t.id).filter(|t| asked.iter().any(|a| a == t || in_folder(s, *t, *a))).collect()
}

pub(super) fn copy_of(copies: &[(TrackId, TrackId)], original: TrackId) -> Option<TrackId> {
    copies.iter().find(|(o, _)| *o == original).map(|(_, c)| *c)
}

/// Appends a copy of each of `tracks` (tracks of `from`, in its order) to `s` and returns the pairs
/// (original, copy). `prepare` changes a copy before it gets its ids; the name it leaves is made
/// unique. The caller places the copies.
pub(super) fn copy_tracks(s: &mut Session, from: &Session, tracks: &[TrackId], prepare: impl Fn(&mut Track)) -> Vec<(TrackId, TrackId)> {
    let (mut groups, mut loops) = (Renumbered::new(), Renumbered::new());
    let mut copies = Vec::new();
    for t in tracks.iter().filter_map(|t| from.track(*t)) {
        let mut nt = t.clone();
        prepare(&mut nt);
        nt.id = TrackId(s.alloc());
        nt.name = s.unique_track_name(&nt.name, nt.kind);
        clear_runtime_state(&mut nt);
        own_devices(&mut nt);
        for c in nt.playlists.iter_mut().flat_map(|p| &mut p.clips) {
            let original = c.id;
            c.id = s.new_clip_id();
            crate::locks::copy_owned_from(s, from, original, c.id);
            // The copies group and loop among themselves, not with the originals.
            c.group = c.group.map(|g| *groups.entry(g).or_insert_with(|| s.alloc()));
            c.loop_id = c.loop_id.map(|l| *loops.entry(l).or_insert_with(|| s.alloc()));
        }
        copy_track_values(s, from, t.id, nt.id);
        copies.push((t.id, nt.id));
        s.tracks.push(nt);
    }
    let busses = own_busses(s, from, &copies);
    for (_, copy) in &copies {
        if let Some(t) = s.track_mut(*copy) {
            follow(t, &copies, &busses);
        }
    }
    // ADR 0068 decision 3a: a copied receiving track follows its copied source, else it is parked.
    transit_model::audio_from::follow_copies(s, &copies);
    copies
}

/// A copy is not armed, monitored, touched or being written: that is what the user does with the
/// original now, never saved, not what the track is.
fn clear_runtime_state(t: &mut Track) {
    let m = &mut t.mixer;
    (m.record_arm, m.input_monitor, m.grab) = (false, false, None);
    m.touched.clear();
    m.writing.clear();
}

/// The copy's devices are other devices than the original's. A clone keeps their identity, which is
/// right for an undo snapshot; two tracks sharing one would share what is looked up by it, such as
/// the plug-in states a jump in the undo history carries along.
fn own_devices(t: &mut Track) {
    t.mixer.inserts.iter_mut().flatten().chain(&mut t.instrument).for_each(|i| i.uid = InsertUid::default());
    t.midi_effects.iter_mut().for_each(|fx| fx.uid = InsertUid::default());
}

/// Give the copy `to` the settings track `from_track` of `from` has in the edit values, by its id:
/// MIDI Real-Time Properties (`rtp.<id>.`), the MIDI offset, and the target and recent playlists.
fn copy_track_values(s: &mut Session, from: &Session, from_track: TrackId, to: TrackId) {
    let (old, new) = (format!("rtp.{}.", from_track.0), format!("rtp.{}.", to.0));
    let mut values: Vec<(String, f64)> =
        from.edit.values.iter().filter_map(|(k, v)| k.strip_prefix(&old).map(|name| (format!("{new}{name}"), *v))).collect();
    for key in ["midi.offset", "playlist.target", "playlist.recent"] {
        values.extend(from.edit.values.get(&format!("{key}.{}", from_track.0)).map(|v| (format!("{key}.{}", to.0), *v)));
    }
    s.edit.values.extend(values);
}

/// A summing bus for each copied group, with the pairs (the original group's bus, the copy's).
fn own_busses(s: &mut Session, from: &Session, copies: &[(TrackId, TrackId)]) -> Vec<(BusId, BusId)> {
    let mut out: Vec<(BusId, BusId)> = Vec::new();
    for (original, copy) in copies {
        let Some(old) = from.track(*original).filter(|t| t.is_folder()).and_then(|t| match t.mixer.input {
            Route::Bus(b) => from.bus(b),
            _ => None,
        }) else {
            continue;
        };
        if out.iter().any(|(o, _)| *o == old.id) {
            continue;
        }
        let name = s.track(*copy).map_or_else(|| "Folder".to_string(), |t| t.name.clone());
        let name = unique_folder_bus_name(s, &format!("{name} Bus"), None);
        out.push((old.id, s.add_bus(&name, old.format)));
    }
    out
}

/// Points what the copy `t` names among the copied tracks and their groups' busses at the copies.
fn follow(t: &mut Track, copies: &[(TrackId, TrackId)], busses: &[(BusId, BusId)]) {
    let track = |t: &mut TrackId| {
        if let Some(c) = copy_of(copies, *t) {
            *t = c;
        }
    };
    let bus = |b: &mut BusId| {
        if let Some((_, c)) = busses.iter().find(|(o, _)| o == b) {
            *b = *c;
        }
    };
    let route = |r: &mut Route| {
        if let Route::Bus(b) = r {
            bus(b);
        }
    };
    if let Some(f) = t.folder.as_mut() {
        track(f);
    }
    if let Some(v) = t.mixer.vca.as_mut() {
        let mut id = TrackId(*v);
        track(&mut id);
        *v = id.0;
    }
    if let Some(m) = t.midi_from.as_mut() {
        track(&mut m.track);
    }
    route(&mut t.mixer.input);
    route(&mut t.mixer.output);
    t.mixer.sends.iter_mut().flatten().for_each(|x| route(&mut x.target));
    for key in t.mixer.inserts.iter_mut().flatten().filter_map(|i| i.key.as_mut()) {
        match &mut key.from {
            KeyFrom::Track(k) => track(k),
            KeyFrom::Bus(b) => bus(b),
        }
    }
    if let Some(rack) = t.rack.as_mut() {
        // A learned controller drives one target (ADR 0028): the original's knob keeps it.
        rack.macros.iter_mut().for_each(|m| m.midi = None);
        rack.members.iter_mut().for_each(|m| track(&mut m.track));
        rack.macros.iter_mut().flat_map(|m| &mut m.mappings).for_each(|m| track(&mut m.track));
    }
}

/// The copies of `root` and of the tracks inside it, in order.
pub(super) fn block_of(s: &Session, copies: &[(TrackId, TrackId)], from: &Session, root: TrackId) -> Vec<TrackId> {
    copies.iter().filter(|(o, c)| (*o == root || in_folder(from, *o, root)) && s.track(*c).is_some()).map(|(_, c)| *c).collect()
}

/// The place below `t`: after the last track inside it when it is a group.
pub(super) fn end_of(s: &Session, t: TrackId) -> usize {
    s.tracks.iter().rposition(|x| x.id == t || in_folder(s, x.id, t)).map_or(s.tracks.len(), |i| i + 1)
}

/// Moves the tracks `block`, which are at or after index `at`, to `at`, in the order given.
pub(super) fn place(s: &mut Session, block: &[TrackId], at: usize) {
    for (i, t) in block.iter().enumerate() {
        if let Some(now) = s.track_index(*t) {
            let track = s.tracks.remove(now);
            s.tracks.insert((at + i).min(s.tracks.len()), track);
        }
    }
}

/// The copy of a rack member (ADR 0034) in the same rack is a member too, with the member's zones
/// and the macro mappings to it, so the rack's macros and their automation move both alike:
/// a track in a rack's folder that is not one of its members never plays. A full rack refuses it.
pub(super) fn join_rack_as(s: &mut Session, from: &Session, original: TrackId, copy: TrackId) -> std::result::Result<(), String> {
    let Some(folder) = s.track(copy).and_then(|t| t.folder) else { return Ok(()) };
    let member = from.track(folder).and_then(|f| f.rack.as_ref()).and_then(|r| r.member(original)).cloned();
    let Some(rack) = from.track(folder).and_then(|f| f.rack.as_ref()) else { return Ok(()) };
    let mapped: Vec<Vec<MacroMapping>> = rack
        .macros
        .iter()
        .map(|m| m.mappings.iter().filter(|x| x.track == original).map(|x| MacroMapping { track: copy, ..x.clone() }).collect())
        .collect();
    if let (Some(member), Some(rack)) = (member, s.track_mut(folder).and_then(|f| f.rack.as_mut())) {
        if rack.members.len() >= MAX_RACK_MEMBERS {
            return Err(format!("a rack plays at most {MAX_RACK_MEMBERS} instruments"));
        }
        rack.members.push(RackMember { track: copy, ..member });
        rack.macros.iter_mut().zip(mapped).for_each(|(m, own)| m.mappings.extend(own));
    }
    Ok(())
}

#[cfg(test)]
#[path = "track_copy_tests.rs"]
pub(super) mod tests;
