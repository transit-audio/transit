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
    // The descriptive metadata commands, while [`METADATA_ALLOWED`] is false.
    "clip.color",
    "clip.rating",
    "clip.rename",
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
    "event.remove_duplicate_notes",
];

/// Rename, color and rating: descriptive metadata that changes neither material, place nor sound
/// (rulings 1a to 1c, the maintainer's choice, not yet made). Refused under an edit lock while this
/// is false. Allowing them is this one change: they then leave the selection filter
/// ([`spare_locked`]) and the backstop ignores the name, color and rating fields for them
/// ([`same`]).
const METADATA_ALLOWED: bool = false;

/// The descriptive metadata commands ([`METADATA_ALLOWED`]).
const METADATA: &[&str] = &["clip.color", "clip.rating", "clip.rename"];

/// Whether command `id` may change an edit-locked clip's descriptive metadata.
fn metadata_allowed(id: &str, allowed: bool) -> bool {
    allowed && METADATA.contains(&id)
}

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
    if metadata_allowed(id, METADATA_ALLOWED) || (!mover && !SPARED.contains(&id)) {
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
    let metadata = metadata_allowed(id, METADATA_ALLOWED);
    for tb in before.tracks.iter().filter(|t| t.playlists.iter().any(|p| p.clips.iter().any(|c| c.edit_locked))) {
        let ok = after.track(tb.id).is_some_and(|ta| {
            let ctx = Ctx { before, after, tb, ta, map: align(tb, ta), conv: conv.as_ref().filter(|_| ta.ticks_timebase), toggle, metadata };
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
    /// The edit may change the descriptive metadata ([`METADATA_ALLOWED`]).
    metadata: bool,
}

impl Ctx<'_> {
    /// Whether the edit-locked clip `l`, on the playlist at `i` before the edit, is intact.
    fn holds(&self, i: usize, l: &Clip) -> bool {
        let Some(j) = self.map.get(i).copied().flatten() else { return false };
        let Some(pa) = self.ta.playlists.get(j) else { return false };
        let Some(now) = pa.clip(l.id) else { return false };
        // (ii) The clip as it was, or as the tempo map's conversion places it.
        if !self.candidates(l).iter().any(|c| same(c, now, Scope { toggle: self.toggle, metadata: self.metadata })) {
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
    let (old, new) = (owned_keys(from), owned_keys(to));
    let renamed: Vec<(String, f64)> = owned_values(s, &old)
        .into_iter()
        .filter_map(|(k, v)| {
            let pre = old.prefixes.iter().zip(&new.prefixes).find_map(|(o, n)| k.strip_prefix(o.as_str()).map(|rest| format!("{n}{rest}")));
            let key = old.keys.iter().zip(&new.keys).find_map(|(o, n)| (k == *o).then(|| n.clone()));
            pre.or(key).map(|k| (k, v))
        })
        .collect();
    s.edit.values.extend(renamed);
    if s.edit.flag(&old.bypass) {
        s.edit.set_flag(&new.bypass, true);
    }
    if let Some(p) = s.midi_originals.get(&from.0).cloned() {
        s.midi_originals.insert(to.0, p);
    }
}

/// `a` and `b` are the same clip for the edit lock: every field equal, except the take number (a
/// derived label the take commands write and clear: it changes neither material, place nor
/// sound), and the lock flags when the edit is a lock toggle. The fields are listed without `..`,
/// so a field added to [`Clip`] has to be decided here.
/// What [`same`] lets differ: the lock flags (a lock toggle), and the name, color and rating
/// ([`METADATA_ALLOWED`]).
#[derive(Clone, Copy, Default)]
pub(crate) struct Scope {
    pub toggle: bool,
    pub metadata: bool,
}

pub(crate) fn same(a: &Clip, b: &Clip, scope: Scope) -> bool {
    let Clip {
        id,
        name,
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
        rating,
        sync_point,
        color,
        stretch,
        group,
        loop_id,
        looping,
        take: _,
        whole_fades,
    } = a;
    *id == b.id
        && (scope.metadata || *name == b.name)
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
        && (scope.metadata || *rating == b.rating)
        && *sync_point == b.sync_point
        && (scope.metadata || *color == b.color)
        && *stretch == b.stretch
        && *group == b.group
        && *loop_id == b.loop_id
        && *looping == b.looping
        && *whole_fades == b.whole_fades
}

/// Clip ids as a set, for [`range_refusal`]'s `spared`.
pub fn set(ids: &[ClipId]) -> HashSet<ClipId> {
    ids.iter().copied().collect()
}
