//! `mix.mute` (#944): a press of Mute on the tracks that have one.
//!
//! The Master has no mute: its level stage is a fader alone (ADR 0058 decision 12), in playback
//! and in every render. So the command leaves a Master out of the tracks it was given, an edit
//! group that shares Mute does not carry the press to one, and the reply's `notice` says that it
//! was skipped. A `mixer.mute` an earlier build stored on a Master is neither read nor written
//! here: it does not decide what a press sets, and it stays in the session as it is.
//!
//! Without a `value`, a press turns the mute of every target on unless all of them are already
//! muted. A press that names only the Master changes nothing, is no undo step, and replies
//! `value` null with the notice.

use super::*;
use serde_json::json;
use transit_model::{AutoParam, Track, TrackId};

/// What the reply's `notice` says when a Master was among the tracks, and what a command that
/// names only the Master's mute is refused with.
pub const NO_MASTER_MUTE: &str = "The Master has no mute.";

/// `param` is the Mute lane of a track that has no mute. The commands that write automation
/// leave such a lane out: they do not create it, and one an earlier build stored stays as it is.
pub(super) fn no_mute_lane(tr: &Track, param: &AutoParam) -> bool {
    *param == AutoParam::Mute && !tr.can_mute()
}

/// The tracks of `given` that have the lane `param`. For Mute that leaves the Master out.
pub(super) fn with_lane(e: &Engine, given: &[TrackId], param: &AutoParam) -> Vec<TrackId> {
    given.iter().copied().filter(|t| e.session().track(*t).is_none_or(|tr| !no_mute_lane(tr, param))).collect()
}

/// `reply` with the notice when the command left a Master's mute out.
pub(super) fn noted(mut reply: Value, skipped: bool) -> Value {
    if skipped {
        reply["notice"] = json!(NO_MASTER_MUTE);
    }
    reply
}

pub(super) fn mute(e: &mut Engine, p: &Value) -> Result<Value> {
    let given = tracks_required(e, "mix.mute", p)?;
    let tracks: Vec<TrackId> = given.iter().copied().filter(|t| e.session().track(*t).is_none_or(Track::can_mute)).collect();
    if tracks.is_empty() {
        return Ok(json!({"value": Value::Null, "notice": NO_MASTER_MUTE}));
    }
    let s = e.session_mut();
    let v = p.get("value").and_then(Value::as_bool).unwrap_or_else(|| !tracks.iter().all(|t| s.track(*t).is_some_and(|tr| tr.mixer.mute)));
    for t in &tracks {
        for id in super::mix::grouped(s, *t, "mute") {
            if let Some(tr) = s.track_mut(id).filter(|tr| tr.can_mute()) {
                tr.mixer.mute = v;
            }
        }
    }
    let mut reply = json!({"value": v});
    if tracks.len() < given.len() {
        reply["notice"] = json!(NO_MASTER_MUTE);
    }
    Ok(reply)
}

#[cfg(test)]
#[path = "mix_mute_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "mix_mute_lane_tests.rs"]
mod lane_tests;

#[cfg(test)]
#[path = "mix_mute_preset_tests.rs"]
mod preset_tests;
