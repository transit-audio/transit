//! What each clip lock protects (#819, the maintainer's table): the checks the commands share.
//!
//! - A range edit that would split, shorten or remove a locked clip, or shift one, is refused
//!   whole, naming the track ([`range_refusal`], [`shift_refusal`]).
//! - An edit-locked clip is not deleted, cut, cleared or otherwise modified until it is unlocked.
//!   A command that changes selected clips leaves the edit-locked ones out and says so
//!   ([`spare_edit_locked`], or [`partition`] where a command does it itself); with nothing left
//!   to change it is refused. Every other change to one is refused after the fact by
//!   [`edit_lock_violation`], which compares the document before and after any edit, so no
//!   command can forget the lock.
//!
//! A time-locked clip may be trimmed, separated (both pieces keep the lock), deleted and have
//! its contents edited; it is never moved, overwritten, or cut into by a range edit.

use crate::{Engine, EngineError, Result};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use transit_model::{Clip, ClipId, Session, TrackId};
use transit_time::{Range, Samples};

/// The first of `tracks` holding a locked clip (either lock) that a range edit over `range`
/// would split, shorten or remove, except the clips in `spared` (named by the user, or kept
/// whole by the command), as the refusal naming the track.
pub fn range_refusal(s: &Session, tracks: &[TrackId], range: Range, spared: &HashSet<ClipId>) -> Option<EngineError> {
    let hit = |c: &Clip| crate::edit::locked(c) && !spared.contains(&c.id) && cuts(c, range);
    let tr = tracks.iter().filter_map(|t| s.track(*t)).find(|tr| tr.clips().iter().any(hit))?;
    Some(EngineError::Refused(format!("{} has a locked clip in this range", tr.name)))
}

/// Whether an edit over `r` would split, shorten or remove `c`: material in `r` overlaps it, or
/// the point `r` (an empty range) is strictly inside it.
fn cuts(c: &Clip, r: Range) -> bool {
    if r.is_empty() { r.start > c.start && r.start < c.end() } else { c.range().overlaps(&r) }
}

/// The first of `tracks` holding a locked clip that Cut Time or Insert Time would shift (one
/// starting at or after `from`), as the refusal naming the track.
pub fn shift_refusal(s: &Session, tracks: &[TrackId], from: Samples) -> Option<EngineError> {
    let tr = tracks.iter().filter_map(|t| s.track(*t)).find(|tr| tr.clips().iter().any(|c| crate::edit::locked(c) && c.start >= from))?;
    Some(EngineError::Refused(format!("{} has a locked clip this would move", tr.name)))
}

/// `ids` split into the clips a command may change and the edit-locked ones it keeps, each kept
/// clip with its track's name.
pub fn partition(s: &Session, ids: &[ClipId]) -> (Vec<ClipId>, Vec<(String, ClipId)>) {
    let mut free = Vec::new();
    let mut kept = Vec::new();
    for id in ids {
        match s.find_clip(*id) {
            Some((t, c)) if c.edit_locked => kept.push((s.track(t).map(|t| t.name.clone()).unwrap_or_default(), *id)),
            _ => free.push(*id),
        }
    }
    (free, kept)
}

/// "Gtr", "Gtr and Keys", "Gtr, Keys and Bass", in first-seen order without repeats.
fn track_list(kept: &[(String, ClipId)]) -> (String, usize) {
    let mut names: Vec<&str> = Vec::new();
    for (n, _) in kept {
        if !names.contains(&n.as_str()) {
            names.push(n);
        }
    }
    let text = match names.as_slice() {
        [] => String::new(),
        [one] => (*one).to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    (text, names.len())
}

/// The refusal when every clip a command would `verb` (change, delete, cut) is edit-locked:
/// "Gtr has an edit-locked clip: unlock it to delete it".
pub fn edit_locked_refusal(kept: &[(String, ClipId)], verb: &str) -> EngineError {
    let (tracks, n) = track_list(kept);
    EngineError::Refused(match (n, kept.len()) {
        (1, 1) => format!("{tracks} has an edit-locked clip: unlock it to {verb} it"),
        (1, _) => format!("{tracks} has edit-locked clips: unlock them to {verb} them"),
        _ => format!("{tracks} have edit-locked clips: unlock them to {verb} them"),
    })
}

/// The notice when a command applied to the rest of a selection and kept its edit-locked clips:
/// "Kept 1 edit-locked clip on Gtr: unlock it to delete it".
pub fn kept_notice(kept: &[(String, ClipId)], verb: &str) -> String {
    let (tracks, _) = track_list(kept);
    match kept.len() {
        1 => format!("Kept 1 edit-locked clip on {tracks}: unlock it to {verb} it"),
        n => format!("Kept {n} edit-locked clips on {tracks}: unlock them to {verb} them"),
    }
}

/// Commands that change the clips they are given (by `clips`, `clip` or the selection) one by
/// one: an edit-locked clip among them is left out, and with none left the command is refused.
/// Not `audiosuite.process`: without clips named it may generate over a range, and naming the
/// selection's clips would turn that into a process of them; the backstop covers it whole.
const SPARED: &[&str] = &[
    "clip.clear_loop",
    "clip.color",
    "clip.conform_to_tempo",
    "clip.effects_bypass",
    "clip.effects_render",
    "clip.effects_set",
    "clip.elastic_properties",
    "clip.gain",
    "clip.gain_bypass",
    "clip.gain_nudge_down",
    "clip.gain_nudge_up",
    "clip.gain_render",
    "clip.group",
    "clip.identify_sync_point",
    "clip.loop",
    "clip.rating",
    "clip.regroup",
    "clip.remove_pitch_shift",
    "clip.remove_warp",
    "clip.rename",
    "clip.set_loop",
    "clip.split_to_mono",
    "clip.ungroup",
    "clip.unloop",
    "edit.clear_clip_effects",
    "edit.clear_clip_gain",
    "edit.cut_clip_effects",
    "edit.cut_clip_gain",
    "edit.mute_clips",
    "edit.paste_clip_effects",
    "edit.tce_to_timeline",
    "edit.trim_to_file_boundaries",
    "event.remove_duplicate_notes",
];

/// For a [`SPARED`] command whose clips include edit-locked ones: the parameters naming only the
/// others, and the notice saying what was kept. Refused when every clip is edit-locked.
pub(crate) fn spare_edit_locked(e: &Engine, id: &str, p: &Value) -> Result<Option<(Value, String)>> {
    if !SPARED.contains(&id) {
        return Ok(None);
    }
    let ids = crate::cmd::clip_ids_param(e, p);
    let (free, kept) = partition(e.session(), &ids);
    if kept.is_empty() {
        return Ok(None);
    }
    if free.is_empty() {
        return Err(edit_locked_refusal(&kept, "change"));
    }
    let mut q = if p.is_object() { p.clone() } else { json!({}) };
    if let Some(o) = q.as_object_mut() {
        o.remove("clip");
        o.insert("clips".into(), free.iter().map(|c| c.0).collect::<Vec<_>>().into());
    }
    Ok(Some((q, kept_notice(&kept, "change"))))
}

/// Commands that change an edit-locked clip by design: the lock toggles themselves, and undo and
/// redo, which move between states the user already made.
const AUTHORIZED: &[&str] = &["clip.edit_lock", "edit.undo", "edit.redo"];

/// The backstop: an edit-locked clip of `before` that `after` changed or removed, as the refusal
/// naming its track. A clip is matched by id on any playlist of any track, and compared without
/// its lock flags and its take number (derived, never the user's). Not a change: a tempo-map
/// change moving a clip that is not time-locked with its bars (start, length and loop follow the
/// map), and the clip leaving with its whole track or playlist (a track or playlist deletion).
pub(crate) fn edit_lock_violation(id: &str, before: &Session, after: &Session, _base: Option<&Session>) -> Option<EngineError> {
    if AUTHORIZED.contains(&id) {
        return None;
    }
    let locked: Vec<(&transit_model::Track, &Clip)> = before
        .tracks
        .iter()
        .flat_map(|t| t.playlists.iter().flat_map(move |p| p.clips.iter().filter(|c| c.edit_locked).map(move |c| (t, c))))
        .collect();
    if locked.is_empty() {
        return None;
    }
    let now: HashMap<ClipId, &Clip> = after.tracks.iter().flat_map(|t| t.playlists.iter().flat_map(|p| p.clips.iter())).map(|c| (c.id, c)).collect();
    let retimed = before.tempo != after.tempo;
    let changed = |t: &transit_model::Track, c: &Clip| match now.get(&c.id) {
        Some(n) => !same(c, n, retimed),
        None => after.track(t.id).is_some_and(|a| a.playlists.len() >= t.playlists.len()),
    };
    let (t, _) = locked.into_iter().find(|(t, c)| changed(t, c))?;
    Some(edit_locked_refusal(&[(t.name.clone(), ClipId(0))], "change"))
}

/// `a` and `b` are the same clip for the edit lock (see [`edit_lock_violation`]).
fn same(a: &Clip, b: &Clip, retimed: bool) -> bool {
    let mut b = b.clone();
    (b.edit_locked, b.time_locked, b.take) = (a.edit_locked, a.time_locked, a.take);
    if retimed && !a.time_locked {
        (b.start, b.length, b.looping) = (a.start, a.length, a.looping);
    }
    *a == b
}

/// Clip ids as a set, for [`range_refusal`]'s `spared`.
pub fn set(ids: &[ClipId]) -> HashSet<ClipId> {
    ids.iter().copied().collect()
}
