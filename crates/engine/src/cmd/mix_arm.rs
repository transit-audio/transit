//! `mix.record_arm` and `mix.input_monitor` (#779): a track's own button, or a plain group's
//! button acting on its members.
//!
//! A plain group (a routing folder that is not a rack) in the targets stands for the members its
//! header reaches ([`Session::group_members_deep`]): the members whose own button works
//! ([`Track::can_record_arm`], [`Track::can_input_monitor`]) are set exactly as pressing each
//! button would set them, and the others are skipped and named in the reply's `notice`. The group
//! itself gets no state. Without a `value`, a press turns every target on unless all of them are
//! already on (none or some on: all on; all on: all off). Both are runtime state, not undo steps
//! (`noundo`; undo and redo keep them, `Engine::keep_runtime_state`). A call without a group target
//! replies `{value}` exactly as the commands did before groups were accepted; a reply with a group
//! target adds `tracks`, and `skipped` and `notice` when the group expansion passed members by.
//!
//! A frozen track is never newly armed (#25), pressed on its own, reached through a group or
//! following an edit group: it is skipped and named in `notice` and `skipped` (a reply with
//! `value` null when the press could change nothing). Disarming reaches it as before.
//!
//! Arm changes are accepted during recording and count-in. They update session flags and live-input behavior, but the prepared pass keeps its original capture targets; newly armed tracks are recorded only when a subsequent pass is prepared.

use super::*;
use serde_json::json;
use transit_model::{Session, Track, TrackId};

/// The words of one of the two commands.
pub(super) struct Words {
    cmd: &'static str,
    /// "cannot record", "have no input monitoring": what a skipped member lacks.
    lacks: &'static str,
    /// "can record", "has input monitoring": what no member of the group has.
    none: &'static str,
    /// Arming: a frozen track is not newly set (#25), whether pressed, reached through a plain
    /// group or following an edit group with this attribute; it is named instead. Turning the
    /// state off reaches it as before.
    frozen: Option<&'static str>,
}

pub(super) const ARM: Words = Words { cmd: "mix.record_arm", lacks: "that cannot record", none: "can record", frozen: Some("record") };
pub(super) const MONITOR: Words = Words { cmd: "mix.input_monitor", lacks: "without input monitoring", none: "has input monitoring", frozen: None };

/// The tracks a press reaches, after a plain group gave way to its members.
struct Targets {
    tracks: Vec<TrackId>,
    groups: Vec<String>,
    /// Members the group expansion passed by, each once (two tracks of one name are two), in the
    /// order reached; a track also given directly is not among them.
    skipped: Vec<TrackId>,
}

fn targets(s: &Session, given: &[TrackId], can: fn(&Track) -> bool) -> Targets {
    let mut out = Targets { tracks: Vec::new(), groups: Vec::new(), skipped: Vec::new() };
    let add = |out: &mut Targets, t: TrackId| {
        if !out.tracks.contains(&t) {
            out.tracks.push(t);
        }
    };
    for &id in given {
        let Some(t) = s.track(id) else { continue };
        if !(t.is_folder() && !t.is_rack()) {
            add(&mut out, id);
            continue;
        }
        out.groups.push(t.name.clone());
        for m in s.group_members_deep(id) {
            let Some(member) = s.track(m) else { continue };
            if can(member) {
                add(&mut out, m);
            } else if !out.skipped.contains(&m) {
                out.skipped.push(m);
            }
        }
    }
    // A track given directly was set by its own rule: the notice is about the expansion only.
    let direct = out.tracks.clone();
    out.skipped.retain(|m| !direct.contains(m));
    out
}

/// "Kick, Snare and Room", or the first three names and "2 more".
fn names(list: &[String]) -> String {
    match list {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] if list.len() <= 3 => format!("{} and {last}", init.join(", ")),
        _ => format!("{} and {} more", list[..3].join(", "), list.len() - 3),
    }
}

/// Toggle `get` on the targets of `p` through `set` (see the module text).
pub(super) fn toggle_members(
    e: &mut Engine,
    p: &Value,
    w: &Words,
    set: fn(&mut Session, TrackId, bool),
    get: fn(&Track) -> bool,
    can: fn(&Track) -> bool,
) -> Result<Value> {
    let given = tracks_required(e, w.cmd, p)?;
    let mut t = targets(e.session(), &given, can);
    let groups: Vec<TrackId> = given.iter().copied().filter(|id| e.session().track(*id).is_some_and(|g| g.is_folder() && !g.is_rack())).collect();
    let place = if t.groups.len() == 1 { t.groups[0].clone() } else { "the selected groups".to_string() };
    if t.tracks.is_empty() {
        // Only groups were given, and none holds a track whose button works.
        // A member beyond the folder depth limit that could have been set is the reason, when there is one.
        let deep = groups.iter().flat_map(|g| e.session().group_members_beyond_depth(*g)).filter_map(|m| e.session().track(m)).any(can);
        let why = if deep { ": the folder depth limit was reached" } else { "" };
        return Ok(json!({"value": Value::Null, "tracks": 0, "notice": format!("No track in {place} {}{why}.", w.none)}));
    }
    let s = e.session_mut();
    // A frozen track that is off cannot be turned on (#25): the press decides from the targets it
    // can change, and turns everything on when it can change none.
    let blocked = |s: &Session, x: TrackId| w.frozen.is_some() && s.track(x).is_some_and(|tr| tr.freeze.is_some() && !get(tr));
    let changeable: Vec<TrackId> = t.tracks.iter().copied().filter(|x| !blocked(s, *x)).collect();
    let v =
        p.get("value").and_then(Value::as_bool).unwrap_or_else(|| changeable.is_empty() || !changeable.iter().all(|x| s.track(*x).is_some_and(get)));
    let mut frozen: Vec<TrackId> = Vec::new();
    if let (true, Some(attr)) = (v, w.frozen) {
        frozen = t.tracks.iter().copied().filter(|x| blocked(s, *x)).collect();
        for m in changeable.iter().flat_map(|x| super::mix::grouped(s, *x, attr)) {
            if blocked(s, m) && !frozen.contains(&m) {
                frozen.push(m);
            }
        }
        t.tracks.retain(|x| !frozen.contains(x));
    }
    for x in &t.tracks {
        set(s, *x, v);
    }
    let frozen: Vec<String> = frozen.iter().filter_map(|m| s.track(*m)).map(|m| m.name.clone()).collect();
    let frozen_note = (!frozen.is_empty()).then(|| {
        let one = frozen.len() == 1;
        let (is, it) = if one { ("is", "it") } else { ("are", "them") };
        format!("Skipped {} that {is} frozen: {}. Unfreeze {it} to record.", transit_model::counted(frozen.len(), "track"), names(&frozen))
    });
    // Nothing the press could change: it changed nothing.
    let value = if t.tracks.is_empty() { Value::Null } else { json!(v) };
    if t.groups.is_empty() {
        // No group target: the reply the command always gave, and what it skipped.
        let mut reply = json!({"value": value});
        if let Some(note) = frozen_note {
            reply["notice"] = json!(note);
            reply["skipped"] = json!(frozen);
        }
        return Ok(reply);
    }
    let mut reply = json!({"value": value, "tracks": t.tracks.len()});
    let mut notes = Vec::new();
    let mut skipped: Vec<String> = t.skipped.iter().filter_map(|m| s.track(*m)).map(|m| m.name.clone()).collect();
    if !skipped.is_empty() {
        let n = skipped.len();
        notes.push(format!("Skipped {} in {place} {}: {}.", transit_model::counted(n, "track"), w.lacks, names(&skipped)));
    }
    notes.extend(frozen_note);
    skipped.extend(frozen);
    if !notes.is_empty() {
        reply["notice"] = json!(notes.join(" "));
        reply["skipped"] = json!(skipped);
    }
    Ok(reply)
}

/// `mix.placement {track, value: "auto" | "heard" | "monitored"}` (ADR 0073 rule 3.1): the track's
/// recording timing, a document field with undo (unlike arm and monitor beside it). A change
/// during a pass applies to the next: the pass latched its reference when it was prepared.
pub(super) fn placement(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.placement";
    let track = track_param(e, CMD, p, "track")?.ok_or_else(|| bad(CMD, "`track` is required"))?;
    let value = match str_param(p, "value") {
        Some("auto") => transit_model::Placement::Auto,
        Some("heard") => transit_model::Placement::Heard,
        Some("monitored") => transit_model::Placement::Monitored,
        _ => return Err(bad(CMD, "`value` must be \"auto\", \"heard\" or \"monitored\"")),
    };
    if let Some(t) = e.session_mut().track_mut(track) {
        t.mixer.placement = value;
    }
    Ok(json!({"value": p["value"]}))
}

#[cfg(test)]
#[path = "mix_arm_tests.rs"]
mod tests;
