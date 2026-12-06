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
}

pub(super) const ARM: Words = Words { cmd: "mix.record_arm", lacks: "that cannot record", none: "can record" };
pub(super) const MONITOR: Words = Words { cmd: "mix.input_monitor", lacks: "without input monitoring", none: "has input monitoring" };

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
    let t = targets(e.session(), &given, can);
    let place = if t.groups.len() == 1 { t.groups[0].clone() } else { "the selected groups".to_string() };
    if t.tracks.is_empty() {
        // Only groups were given, and none holds a track whose button works.
        return Ok(json!({"value": Value::Null, "tracks": 0, "notice": format!("No track in {place} {}.", w.none)}));
    }
    let s = e.session_mut();
    let v = p.get("value").and_then(Value::as_bool).unwrap_or_else(|| !t.tracks.iter().all(|x| s.track(*x).is_some_and(get)));
    for x in &t.tracks {
        set(s, *x, v);
    }
    if t.groups.is_empty() {
        // No group target: the reply the command always gave.
        return Ok(json!({"value": v}));
    }
    let mut reply = json!({"value": v, "tracks": t.tracks.len()});
    if !t.skipped.is_empty() {
        let skipped: Vec<String> = t.skipped.iter().filter_map(|m| s.track(*m)).map(|m| m.name.clone()).collect();
        let n = skipped.len();
        reply["notice"] = json!(format!("Skipped {} in {place} {}: {}.", transit_model::counted(n, "track"), w.lacks, names(&skipped)));
        reply["skipped"] = json!(skipped);
    }
    Ok(reply)
}

#[cfg(test)]
#[path = "mix_arm_tests.rs"]
mod tests;
