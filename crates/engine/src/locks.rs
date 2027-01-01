//! What each clip lock protects (#819, the maintainer's table): the checks the commands share.
//!
//! - A range edit that would split, shorten or remove a locked clip, or shift one, is refused
//!   whole, naming the track ([`range_refusal`], [`shift_refusal`]).
//! - An edit-locked clip is not deleted, cut, cleared or otherwise modified until it is unlocked.
//!   A command that changes selected clips leaves the edit-locked ones out and says so
//!   ([`spare_locked`], or [`partition`] where a command does it itself); with nothing left
//!   to change it is refused. Every other change to one is refused after the fact by
//!   [`edit_lock_violation`], which compares the document before and after any edit, so no
//!   command can forget the lock.
//!
//! Descriptive metadata is not protected (rulings 1a to 1c, the maintainer's words): "Allow
//! renaming, recoloring and rating edit-locked clips. The edit lock protects musical content,
//! position and playback behavior, not descriptive metadata." Rename, color and rating apply to an
//! edit-locked clip like any other, and the invariant compares every field of a clip but its name,
//! color and rating ([`same`]).
//!
//! A time-locked clip may be trimmed, separated (both pieces keep the lock), deleted and have
//! its contents edited; it is never moved, overwritten, or cut into by a range edit.
//!
//! # The edit-lock invariant
//!
//! [`edit_lock_violation`] checks it after every edit, comparing the document before and after.
//! For every clip that was edit-locked before the edit:
//!
//! 1. It still exists, on the same track and the same playlist ([`align`]: playlists have no id).
//!    Deleting its track or playlist, flattening or deleting its take, or moving it to another
//!    playlist breaks this.
//! 2. It is the same clip: every field equal ([`same`]), and the settings it owns outside the
//!    clip ([`owned`]) too. When the tempo map changed, the one other permitted result is the
//!    clip as the retime places it from the old clip ([`crate::retime::followed`]: it follows its
//!    bars, notes, fades, envelope, sync point and loop included); a split, a trim or anything
//!    else the edit did to it is a change.
//! 3. Nothing new is heard over it on its playlist, active or not. The mix plays every unmuted
//!    clip of the active playlist that overlaps the playhead, summed (audio) or merged (MIDI
//!    events), so another clip covers it wherever their ranges overlap and the other clip is
//!    unmuted ([`heard`]); layer order changes nothing that is heard. A clip that already covered
//!    part of it may keep covering that part, or less; a new clip, a clip grown or moved over it,
//!    or a covering clip unmuted, breaks the invariant.
//!
//! # Mixed selections
//!
//! Independent edits apply to the clips they may change and keep the edit-locked ones, in one undo
//! step, with "Kept N edit-locked clip(s) on {tracks}: unlock it/them to {verb} it/them"; with only
//! edit-locked clips they are refused. An edit whose result for the free clips depends on the
//! locked ones (a coordinated edit) is refused whole: applying it to part of them would give a
//! different result from the one asked for.
//!
//! | Command | Mixed selection | Why |
//! |---|---|---|
//! | Delete and Cut of selected clips | applied to the rest | each clip goes on its own (`cmd::edit`) |
//! | clip gain, clip effects, mute, loop, warp, pitch, conform, split to mono, TCE, trim to file, remove duplicate notes ([`SPARED`]) | applied to the rest | one clip at a time ([`spare_locked`]) |
//! | Transpose, Quantize, Change Velocity, Change Duration, Flatten and Restore Performance, Trim to Fill ([`SPARED`]) | applied to the rest | one clip at a time |
//! | rename, color, rating | applied to every clip | not protected (rulings 1a to 1c) |
//! | moves, nudge, shift, space, quantize to grid ([`MOVERS`]) | applied to the rest, either lock kept | each clip moves on its own (ruling 7f) |
//! | a move of clips sharing a group with a locked one | refused whole | the group's alignment (ruling 1e) |
//! | Separate, Separate on Grid, Separate at Transients, Trim to Selection, Trim Start/End to Insertion, Create and Delete Fades, Fade to Start/End, Heal ([`sparing`]) | applied to the rest | run twice when an edit-locked clip changed |
//! | a crossfade between a free and an edit-locked clip ([`crossfade_refusal`]) | refused whole | the crossfade is one edit of both |
//! | Heal of a free piece with an edit-locked one, transients found in a mix that holds an edit-locked clip ([`sparing`]'s second run differs) | refused whole | coordinated |
//! | group, ungroup, regroup, ungroup all | refused whole | a group is a relationship (ruling 1d) |
//! | Process in place (`audiosuite.process`) | applied to the rest; edit-locked clips alone refused before anything renders | one clip at a time; a longer result landing on a locked neighbor is known only after rendering and refused when placed |
//! | Consolidate, Strip Silence, the range edits | refused whole | a range edit that would cut a locked clip ([`range_refusal`]) |
//! | Split Notes (Select/Split Notes with split) | refused whole | its new tracks gather the notes of every clip together |
//! | the `midi.*` note and controller edits, scale mode, chord add | one clip each | no mixed selection can occur |
//!
//! What the lock does not hold, in the rule's own words (#819, the playlist ruling): Edit Lock
//! protects a clip on its own track and playlist, including its contents, placement, boundaries,
//! clip-owned settings and protection against new overlapping playback on that playlist. It does
//! not lock the track's choice of active playlist.
//!
//! A musician may explicitly select, create or duplicate a playlist without unlocking any clip.
//! Switching may start or stop playback of protected clips. Their original playlist membership,
//! material, settings and lock states must remain unchanged. Copies inherit both lock states.
//! When a copy command also activates its destination, report that change.
//!
//! This permission does not authorize comp substitution, recording over protected material,
//! movement between playlists, deletion, or any other prohibited edit. Choosing a take that
//! exchanges material between playlists remains a comp edit, regardless of how the take is
//! identified.
//!
//! The exemptions are exactly: the lock toggles themselves (their own flags may change), and
//! ordinary Undo and Redo. Nothing is exempt for a container: a track, playlist or take that holds
//! an edit-locked clip is not deleted until the clip is unlocked.

use crate::{Engine, EngineError, Result};
use serde_json::{Value, json};
use std::collections::HashSet;
use transit_model::{Clip, ClipId, Session, Track, TrackId};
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

/// [`shift_refusal`] on track `t`, leaving out the clips in `going` (a Cut removes them).
pub fn shift_refusal_except(s: &Session, t: TrackId, from: Samples, going: &[ClipId]) -> Option<EngineError> {
    let tr = s.track(t)?;
    tr.clips()
        .iter()
        .any(|c| crate::edit::locked(c) && c.start >= from && !going.contains(&c.id))
        .then(|| EngineError::Refused(format!("{} has a locked clip this would move", tr.name)))
}

/// `ids` split into the clips a command may change and the edit-locked ones it keeps, each kept
/// clip with its track's name.
pub fn partition(s: &Session, ids: &[ClipId]) -> (Vec<ClipId>, Vec<(String, ClipId)>) {
    partition_by(s, ids, |c| c.edit_locked)
}

/// `ids` split by `kept` into the clips a command may change and the ones it keeps, each kept clip
/// with its track's name. A clip is looked up on every playlist, so an id on an inactive playlist
/// is judged by its own lock too.
fn partition_by(s: &Session, ids: &[ClipId], kept_if: impl Fn(&Clip) -> bool) -> (Vec<ClipId>, Vec<(String, ClipId)>) {
    let mut free = Vec::new();
    let mut kept = Vec::new();
    for id in ids {
        match find_any(s, *id) {
            Some((t, c)) if kept_if(c) => kept.push((t.name.clone(), *id)),
            _ => free.push(*id),
        }
    }
    (free, kept)
}

/// The clip `id` on any playlist of any track, with its track.
fn find_any(s: &Session, id: ClipId) -> Option<(&Track, &Clip)> {
    s.tracks.iter().find_map(|t| t.playlists.iter().find_map(|p| p.clip(id)).map(|c| (t, c)))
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
    locked_refusal(kept, "an edit-locked clip", "edit-locked clips", verb)
}

/// [`edit_locked_refusal`] for `one` (a clip of that kind) and `many`.
fn locked_refusal(kept: &[(String, ClipId)], one: &str, many: &str, verb: &str) -> EngineError {
    let (tracks, n) = track_list(kept);
    EngineError::Refused(match (n, kept.len()) {
        (1, 1) => format!("{tracks} has {one}: unlock it to {verb} it"),
        (1, _) => format!("{tracks} has {many}: unlock them to {verb} them"),
        _ => format!("{tracks} have {many}: unlock them to {verb} them"),
    })
}

/// The notice when a command applied to the rest of a selection and kept its edit-locked clips:
/// "Kept 1 edit-locked clip on Gtr: unlock it to delete it".
pub fn kept_notice(kept: &[(String, ClipId)], verb: &str) -> String {
    kept_kind_notice(kept, "edit-locked", verb)
}

/// [`kept_notice`] for clips of lock `kind` ("edit-locked", "locked").
fn kept_kind_notice(kept: &[(String, ClipId)], kind: &str, verb: &str) -> String {
    let (tracks, _) = track_list(kept);
    match kept.len() {
        1 => format!("Kept 1 {kind} clip on {tracks}: unlock it to {verb} it"),
        n => format!("Kept {n} {kind} clips on {tracks}: unlock them to {verb} them"),
    }
}

/// Commands that change the clips they are given (by `clips`, `clip` or the selection) one by
/// one: an edit-locked clip among them is left out, and with none left the command is refused.
/// Not `audiosuite.process`: without clips named it may generate over a range, and naming the
/// selection's clips would turn that into a process of them; the backstop covers it whole. Not
/// the group commands (ruling 1d): a group is a relationship, so leaving the edit-locked clip out
/// would silently form a smaller group than the one asked for; the backstop refuses them whole.
const SPARED: &[&str] = &[
    "clip.clear_loop",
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
    "clip.identify_sync_point",
    "clip.loop",
    "clip.remove_pitch_shift",
    "clip.remove_warp",
    "clip.set_loop",
    "clip.split_to_mono",
    "clip.unloop",
    "edit.clear_clip_effects",
    "edit.clear_clip_gain",
    "edit.cut_clip_effects",
    "edit.cut_clip_gain",
    "edit.mute_clips",
    "edit.paste_clip_effects",
    "edit.tce_to_timeline",
    "edit.trim_to_file_boundaries",
    "edit.trim_to_fill_selection",
    "event.change_duration",
    "event.change_velocity",
    "event.flatten_performance",
    "event.quantize",
    "event.remove_duplicate_notes",
    "event.restore_performance",
    "event.transpose",
];

/// Commands that move the clips they are given in time, each on its own (ruling 7f): a locked clip
/// (either lock) among them stays where it is and the result says so; with none left to move the
/// command is refused. A move whose clips share a clip group with a locked one is a coordinated
/// edit (ruling 1e): refused whole, so the group's alignment is never broken.
const MOVERS: &[&str] = &["clip.quantize_to_grid", "edit.move_clips", "edit.nudge", "edit.shift", "edit.space_clips"];

/// For a [`SPARED`] command whose clips include edit-locked ones, or a [`MOVERS`] command whose
/// clips include locked ones: the parameters naming only the others, and the notice saying what was
/// kept. Refused when every clip is kept, or (a mover) when a kept clip shares a group with a moved
/// one.
pub(crate) fn spare_locked(e: &Engine, id: &str, p: &Value) -> Result<Option<(Value, String)>> {
    let mover = MOVERS.contains(&id);
    if !mover && !SPARED.contains(&id) {
        return Ok(None);
    }
    let s = e.session();
    let ids = crate::cmd::clip_ids_param(e, p);
    let (free, kept) = if mover { partition_by(s, &ids, crate::edit::locked) } else { partition(s, &ids) };
    if kept.is_empty() {
        return Ok(None);
    }
    if mover {
        let group = |id: &ClipId| find_any(s, *id).and_then(|(_, c)| c.group);
        if let Some((name, _)) = kept.iter().find(|(_, k)| group(k).is_some_and(|g| free.iter().any(|f| group(f) == Some(g)))) {
            return Err(EngineError::Refused(format!("{name} has a locked clip in this group: unlock it to move the group")));
        }
    }
    let (kind, verb) = if mover { ("locked", "move") } else { ("edit-locked", "change") };
    if free.is_empty() {
        return Err(if mover { locked_refusal(&kept, "a locked clip", "locked clips", verb) } else { edit_locked_refusal(&kept, verb) });
    }
    let mut q = if p.is_object() { p.clone() } else { json!({}) };
    if let Some(o) = q.as_object_mut() {
        o.remove("clip");
        o.insert("clips".into(), free.iter().map(|c| c.0).collect::<Vec<_>>().into());
    }
    Ok(Some((q, kept_kind_notice(&kept, kind, verb))))
}

/// Commands that move between states the user already made: Undo and Redo (ruling 7c). A jump
/// through Edit > Undo History is a run of Undo steps.
const HISTORY: &[&str] = &["edit.undo", "edit.redo"];

/// The lock toggles themselves: they change the lock flags of the clips they name, nothing else.
const LOCK_TOGGLES: &[&str] = &["clip.edit_lock", "clip.time_lock"];

/// The backstop, as an invariant over the document before and after an edit `id` (see the module
/// docs, "The edit-lock invariant"): the first edit-locked clip it breaks, as the refusal naming
/// its track. `base` is the start of a tempo gesture (`Engine::execute_merged`), which every step
/// of the gesture converts from: when the map changed, the clips are compared with it instead of
/// with the previous step's result.
pub(crate) fn edit_lock_violation(id: &str, before: &Session, after: &Session, base: Option<&Session>) -> Option<EngineError> {
    if HISTORY.contains(&id) {
        return None;
    }
    let before = match base {
        Some(b) if before.tempo != after.tempo => b,
        _ => before,
    };
    let conv = (before.tempo != after.tempo).then(|| crate::retime::Conversion::new(&before.tempo, &after.tempo, after.sample_rate));
    let toggle = LOCK_TOGGLES.contains(&id);
    for tb in before.tracks.iter().filter(|t| t.playlists.iter().any(|p| p.clips.iter().any(|c| c.edit_locked))) {
        let ok = after.track(tb.id).is_some_and(|ta| {
            let ctx = Ctx { before, after, tb, ta, map: align(tb, ta), conv: conv.as_ref().filter(|_| ta.ticks_timebase), toggle };
            tb.playlists.iter().enumerate().all(|(i, p)| p.clips.iter().filter(|c| c.edit_locked).all(|l| ctx.holds(i, l)))
        });
        if !ok {
            return Some(edit_locked_refusal(&[(tb.name.clone(), ClipId(0))], "change"));
        }
    }
    None
}

/// One track's edit-locked clips, before and after an edit.
struct Ctx<'a> {
    before: &'a Session,
    after: &'a Session,
    tb: &'a Track,
    ta: &'a Track,
    /// Each playlist of `tb`: where it is in `ta`, `None` when it is gone ([`align`]).
    map: Vec<Option<usize>>,
    /// The tempo-map conversion the edit applied, on a track whose clips follow the bars.
    conv: Option<&'a crate::retime::Conversion>,
    toggle: bool,
}

impl Ctx<'_> {
    /// Whether the edit-locked clip `l`, on the playlist at `i` before the edit, is intact.
    fn holds(&self, i: usize, l: &Clip) -> bool {
        let Some(j) = self.map.get(i).copied().flatten() else { return false };
        let Some(pa) = self.ta.playlists.get(j) else { return false };
        let Some(now) = pa.clip(l.id) else { return false };
        // (ii) The clip as it was, or as the tempo map's conversion places it.
        if !self.candidates(l).iter().any(|c| same(c, now, Scope { toggle: self.toggle })) {
            return false;
        }
        if owned(self.before, l.id) != owned(self.after, l.id) {
            return false;
        }
        // (iii) Nothing is heard over it that was not heard there before.
        let Some(pb) = self.tb.playlists.get(i) else { return false };
        pa.clips.iter().filter(|x| x.id != l.id).all(|x| {
            let Some(over) = heard(x).and_then(|r| r.intersect(&now.range())) else { return true };
            pb.clip(x.id).is_some_and(|was| {
                self.candidates(was)
                    .iter()
                    .any(|c| heard(c).and_then(|r| r.intersect(&now.range())).is_some_and(|w| w.start <= over.start && over.end <= w.end))
            })
        })
    }

    /// What a clip may be after the edit when nothing changed it: itself, and under a tempo-map
    /// change, also the clip its retime would place (it follows its bars; [`crate::retime`]).
    fn candidates<'c>(&self, c: &'c Clip) -> Vec<std::borrow::Cow<'c, Clip>> {
        let mut out = vec![std::borrow::Cow::Borrowed(c)];
        if let Some(conv) = self.conv.filter(|_| !c.time_locked)
            && let Some(moved) = crate::retime::followed(c, conv)
        {
            out.push(std::borrow::Cow::Owned(moved));
        }
        out
    }
}

/// Where a clip is heard on its playlist: its range, unless it is muted. The mix plays every
/// unmuted clip of the active playlist that overlaps the playhead, summed (transit-mix
/// `render_audio_clips`, and every MIDI clip's events merged), so a clip covers another wherever
/// their ranges overlap; layer order decides nothing that is heard.
fn heard(c: &Clip) -> Option<Range> {
    (!c.muted).then(|| c.range())
}

/// Each playlist of `before`: its index in `after`, or `None` when it is gone. Playlists have no
/// id. Every command appends playlists or removes them, and none reorders or renames one, so the
/// playlists that stay keep their order: each is matched in order to the next one of `after` with
/// its name that shares a clip with it (or is empty, or it was).
fn align(before: &Track, after: &Track) -> Vec<Option<usize>> {
    let mut next = 0;
    before
        .playlists
        .iter()
        .map(|p| {
            let found = (next..after.playlists.len()).find(|&k| {
                after
                    .playlists
                    .get(k)
                    .is_some_and(|q| q.name == p.name && (p.clips.is_empty() || q.clips.is_empty() || p.clips.iter().any(|c| q.clip(c.id).is_some())))
            })?;
            next = found + 1;
            Some(found)
        })
        .collect()
}

/// The keys of the settings a clip owns that are stored outside it, by its id. The class is every
/// setting keyed by a clip id outside the clip (found by a search of every key written with a clip
/// id, #819):
/// - in the edit values, the prefixes `clip_fx.<id>.` (clip effects) and `elastic.<id>.` (elastic
///   settings), and the keys `clip.bpm.<id>` and `clip.len0.<id>` (Conform to Tempo's reference
///   tempo and length) and `clip.pitch.<id>` (a pitch shift);
/// - in the flags, `clip_fx.bypass.<id>` (the clip-effect bypass);
/// - `Session::midi_originals[<id>]`, the performance Flatten Performance stored ([`owned`]).
///
/// Not a setting of the clip: the selection (`EditState::selected_clips`) names clips, and changes
/// nothing about any of them.
struct OwnedKeys {
    prefixes: [String; 2],
    keys: [String; 3],
    bypass: String,
}

fn owned_keys(id: ClipId) -> OwnedKeys {
    let n = id.0;
    OwnedKeys {
        prefixes: [format!("clip_fx.{n}."), format!("elastic.{n}.")],
        keys: [format!("clip.bpm.{n}"), format!("clip.len0.{n}"), format!("clip.pitch.{n}")],
        bypass: format!("clip_fx.bypass.{n}"),
    }
}

/// What `id` owns outside the clip ([`owned_keys`]) in one document, for the invariant.
#[derive(PartialEq)]
struct Owned<'s> {
    values: Vec<(String, f64)>,
    bypass: bool,
    performance: Option<&'s transit_midi::Sequence>,
}

/// The settings `id` owns outside the clip ([`owned_keys`]), for the invariant.
fn owned(s: &Session, id: ClipId) -> Owned<'_> {
    let k = owned_keys(id);
    Owned { values: owned_values(s, &k), bypass: s.edit.flag(&k.bypass), performance: s.midi_originals.get(&id.0) }
}

/// The edit values under `k`'s prefixes and keys, by key.
fn owned_values(s: &Session, k: &OwnedKeys) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    for pre in &k.prefixes {
        let from = (std::ops::Bound::Included(pre.as_str()), std::ops::Bound::Unbounded);
        out.extend(s.edit.values.range::<str, _>(from).take_while(|(k, _)| k.starts_with(pre.as_str())).map(|(k, v)| (k.clone(), *v)));
    }
    out.extend(k.keys.iter().filter_map(|key| s.edit.values.get(key).map(|v| (key.clone(), *v))));
    out
}

/// Give the copy `to` of clip `from` the settings `from` owns outside the clip ([`owned_keys`]), so
/// a copied clip plays, conforms and restores its performance as the original does.
pub fn copy_owned(s: &mut Session, from: ClipId, to: ClipId) {
    let copy = owned_copy(s, from, to);
    give_owned(s, to, copy);
}

/// [`copy_owned`] for a copy in `s` of a clip of another document `doc`, or of `s` as it was.
pub(crate) fn copy_owned_from(s: &mut Session, doc: &Session, from: ClipId, to: ClipId) {
    give_owned(s, to, owned_copy(doc, from, to));
}

/// The settings `from` owns outside the clip in `s`: the values under the keys of `to`, the bypass
/// and the stored performance.
type OwnedCopy = (Vec<(String, f64)>, bool, Option<transit_midi::Sequence>);

fn owned_copy(s: &Session, from: ClipId, to: ClipId) -> OwnedCopy {
    let (old, new) = (owned_keys(from), owned_keys(to));
    let renamed: Vec<(String, f64)> = owned_values(s, &old)
        .into_iter()
        .filter_map(|(k, v)| {
            let pre = old.prefixes.iter().zip(&new.prefixes).find_map(|(o, n)| k.strip_prefix(o.as_str()).map(|rest| format!("{n}{rest}")));
            let key = old.keys.iter().zip(&new.keys).find_map(|(o, n)| (k == *o).then(|| n.clone()));
            pre.or(key).map(|k| (k, v))
        })
        .collect();
    (renamed, s.edit.flag(&old.bypass), s.midi_originals.get(&from.0).cloned())
}

fn give_owned(s: &mut Session, to: ClipId, (values, bypass, performance): OwnedCopy) {
    s.edit.values.extend(values);
    if bypass {
        s.edit.set_flag(&owned_keys(to).bypass, true);
    }
    if let Some(p) = performance {
        s.midi_originals.insert(to.0, p);
    }
}

/// What [`same`] lets differ besides the fields it never compares: the lock flags (a lock toggle).
#[derive(Clone, Copy, Default)]
pub(crate) struct Scope {
    pub toggle: bool,
}

/// `a` and `b` are the same clip for the edit lock: every field equal, except the take number (a
/// derived label the take commands write and clear: it changes neither material, place nor
/// sound), the descriptive metadata (name, color and rating: rulings 1a to 1c), and the lock flags
/// when the edit is a lock toggle. The fields are listed without `..`, so a field added to [`Clip`]
/// has to be decided here.
pub(crate) fn same(a: &Clip, b: &Clip, scope: Scope) -> bool {
    let Clip {
        id,
        // Descriptive metadata, not protected (rulings 1a to 1c).
        name: _,
        color: _,
        rating: _,
        start,
        length,
        content,
        scale_mode,
        gain_db,
        gain_env,
        fade_in,
        fade_out,
        muted,
        edit_locked,
        time_locked,
        sync_point,
        stretch,
        group,
        loop_id,
        looping,
        take: _,
        whole_fades,
    } = a;
    *id == b.id
        && *start == b.start
        && *length == b.length
        && *content == b.content
        && *scale_mode == b.scale_mode
        && *gain_db == b.gain_db
        && *gain_env == b.gain_env
        && *fade_in == b.fade_in
        && *fade_out == b.fade_out
        && *muted == b.muted
        && (scope.toggle || (*edit_locked == b.edit_locked && *time_locked == b.time_locked))
        && *sync_point == b.sync_point
        && *stretch == b.stretch
        && *group == b.group
        && *loop_id == b.loop_id
        && *looping == b.looping
        && *whole_fades == b.whole_fades
}

/// A command that edits the clips under a range or a point on tracks, run so that it changes only
/// the clips it may (#819, mixed selections). `edit` applies the command to a session and returns
/// its count; it takes the session only, so it reaches nothing outside the document (no clipboard,
/// staged import, job or file).
///
/// - It runs on the document as asked (the copy every edit makes). When that changed no
///   edit-locked clip, that is the result, and nothing more is copied or run.
/// - Otherwise it runs again on a fresh copy of the document as it was before, with those
///   edit-locked clips held out of their playlists (put back unchanged after, where their starts
///   place them among the edited clips):
///   - when the other clips come out differently in the two runs, the edit was one made across
///     them together (a heal of a free piece with an edit-locked one, transients found in the mix
///     of a track): applying it to part of them would give a different result from the one asked
///     for, so it is refused whole ([`coordinated_refusal`]);
///   - when it changed nothing else, it is refused with the lock notice ([`edit_locked_refusal`]);
///   - otherwise the second run's document is the result, and the notice names the kept clips.
///
/// Only the installed run's document survives, with its own id counter, so the clips the edit
/// makes take the ids they would take had the edit-locked clips not been there.
pub(crate) fn sparing(e: &mut Engine, verb: &str, edit: impl Fn(&mut Session) -> Result<usize>) -> Result<(usize, Option<String>)> {
    let before = e.session_arc();
    let n = edit(e.session_mut())?;
    let kept = changed_edit_locked(&before, e.session());
    if kept.is_empty() {
        return Ok((n, None));
    }
    let held_ids: HashSet<ClipId> = kept.iter().map(|(_, c)| *c).collect();
    let mut held = (*before).clone();
    // Each playlist that held some: its clips as they were, and the ones held out.
    let mut out = Vec::new();
    for t in &mut held.tracks {
        for (i, p) in t.playlists.iter_mut().enumerate() {
            if p.clips.iter().any(|c| held_ids.contains(&c.id)) {
                let was = p.clips.clone();
                let (kept, rest): (Vec<Clip>, Vec<Clip>) = p.clips.drain(..).partition(|c| held_ids.contains(&c.id));
                p.clips = rest;
                out.push((t.id, i, was, kept));
            }
        }
    }
    let n = edit(&mut held)?;
    // Back unchanged. A playlist whose other clips the edit left alone is as it was, in its layer
    // order. Otherwise each goes where its start places it among the edited clips, in the
    // playlist's order (start, then id: `Playlist::sort`), before the first clip that sorts after
    // it; not at its old index, since the edit may have added, removed or moved clips ahead of it
    // (#848).
    for (t, i, was, kept) in out {
        let Some(p) = held.track_mut(t).and_then(|t| t.playlists.get_mut(i)) else { continue };
        if p.clips.iter().eq(was.iter().filter(|c| !held_ids.contains(&c.id))) {
            p.clips = was;
            continue;
        }
        for c in kept {
            let at = p.clips.iter().position(|d| (d.start, d.id.0) > (c.start, c.id.0)).unwrap_or(p.clips.len());
            p.clips.insert(at, c);
        }
    }
    if !others_alike(&before, e.session(), &held, &held_ids) {
        return Err(coordinated_refusal(&kept, verb));
    }
    if held == *before {
        return Err(edit_locked_refusal(&kept, verb));
    }
    e.doc = std::sync::Arc::new(held);
    Ok((n, Some(kept_notice(&kept, verb))))
}

/// The edit-locked clips of `before` that `after` changed or removed (by [`same`], or the settings
/// they own outside the clip), each with its track's name.
fn changed_edit_locked(before: &Session, after: &Session) -> Vec<(String, ClipId)> {
    let mut kept = Vec::new();
    for t in before.tracks.iter().filter(|t| t.playlists.iter().any(|p| p.clips.iter().any(|c| c.edit_locked))) {
        let now = after.track(t.id);
        for c in t.playlists.iter().flat_map(|p| &p.clips).filter(|c| c.edit_locked) {
            let intact = now.and_then(|n| n.playlists.iter().find_map(|p| p.clip(c.id))).is_some_and(|a| same(c, a, Scope::default()));
            if !intact || owned(before, c.id) != owned(after, c.id) {
                kept.push((t.name.clone(), c.id));
            }
        }
    }
    kept
}

/// Whether the clips other than `held` came out alike in the run as asked (`asked`) and the run
/// without the held clips (`spared`): every clip that was there before is the same in both (or gone
/// from both), and every clip the spared run made is one the asked run made too, on the same
/// track and playlist (its id aside: the two runs number new clips apart). Clips only the asked run
/// made came from the held clips.
fn others_alike(before: &Session, asked: &Session, spared: &Session, held: &HashSet<ClipId>) -> bool {
    let anon = |c: &Clip| Clip { id: ClipId(0), ..c.clone() };
    let was: HashSet<ClipId> = before.tracks.iter().flat_map(|t| t.playlists.iter().flat_map(|p| p.clips.iter().map(|c| c.id))).collect();
    let old = |c: &&Clip| was.contains(&c.id);
    spared.tracks.iter().all(|ts| {
        let Some(ta) = asked.track(ts.id) else { return false };
        ts.playlists.iter().enumerate().all(|(i, ps)| {
            let Some(pa) = ta.playlists.get(i) else { return false };
            let kept_alike = |p: &transit_model::Playlist, q: &transit_model::Playlist| {
                p.clips.iter().filter(|c| !held.contains(&c.id)).filter(old).all(|c| q.clip(c.id).is_some_and(|d| same(c, d, Scope::default())))
            };
            let made_alike = ps.clips.iter().filter(|c| !old(c)).all(|c| {
                let c = anon(c);
                pa.clips.iter().filter(|d| !old(d)).any(|d| same(&c, &anon(d), Scope::default()))
            });
            kept_alike(ps, pa) && kept_alike(pa, ps) && made_alike
        })
    })
}

/// The crossfade a range edit over `r` would draw on one of `tracks` between a free clip and an
/// edit-locked one, touching: an edit across both together, refused whole (#819, mixed
/// selections). The fade each side would get alone can equal its half of the crossfade, so the
/// second run of [`sparing`] cannot always tell; this names the case.
pub fn crossfade_refusal(s: &Session, tracks: &[TrackId], r: Range) -> Option<EngineError> {
    tracks.iter().filter_map(|t| s.track(*t)).find_map(|tr| {
        let mut cs: Vec<&Clip> = tr.clips().iter().collect();
        cs.sort_by_key(|c| c.start);
        cs.windows(2).find_map(|w| {
            let (a, b) = (w[0], w[1]);
            let boundary = a.end();
            (b.start == boundary && r.start < boundary && r.end > boundary && a.edit_locked != b.edit_locked)
                .then(|| coordinated_refusal(&[(tr.name.clone(), if a.edit_locked { a.id } else { b.id })], "fade"))
        })
    })
}

/// The refusal of an edit made across clips together, one of them edit-locked: "Gtr has an
/// edit-locked clip this would fade together with other clips: unlock it to fade them together".
pub fn coordinated_refusal(kept: &[(String, ClipId)], verb: &str) -> EngineError {
    let (tracks, n) = track_list(kept);
    let have = if n == 1 { "has" } else { "have" };
    let (what, it) = if kept.len() == 1 { ("an edit-locked clip", "it") } else { ("edit-locked clips", "them") };
    EngineError::Refused(format!("{tracks} {have} {what} this would {verb} together with other clips: unlock {it} to {verb} them together"))
}

/// `v` with the notice of [`sparing`], when there is one.
pub fn with_notice(mut v: Value, notice: Option<String>) -> Value {
    if let (Some(n), Some(o)) = (notice, v.as_object_mut()) {
        o.insert("notice".into(), n.into());
        o.insert("kept_locked".into(), true.into());
    }
    v
}

/// Clip ids as a set, for [`range_refusal`]'s `spared`.
pub fn set(ids: &[ClipId]) -> HashSet<ClipId> {
    ids.iter().copied().collect()
}
