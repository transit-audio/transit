#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The commands that write automation or map a controller refuse the Master's mute (#944).
use super::*;
use transit_model::{AutomationLane, ChannelFormat, Session, TrackKind};

/// Kick and Snare (audio) and a Master, in an engine.
fn rig() -> (Engine, [TrackId; 3]) {
    let mut s = Session::default();
    let kick = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Kick"));
    let snare = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Snare"));
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, Some("Mix Bus"));
    (Engine::new(s), [kick, snare, master])
}

fn lane(e: &Engine, t: TrackId, param: &AutoParam) -> Option<AutomationLane> {
    e.session().track(t).unwrap().lane(param).cloned()
}

fn points(e: &Engine, t: TrackId, param: &AutoParam) -> usize {
    lane(e, t, param).map_or(0, |l| l.points.len())
}

/// Stores on the Master what an earlier build could: a Mute lane with one point.
fn store_lane(e: &mut Engine, master: TrackId) -> AutomationLane {
    let mut stored = AutomationLane::new(AutoParam::Mute);
    stored.set_point(40, 1.0);
    let mut s = e.session().clone();
    s.track_mut(master).unwrap().automation.push(stored.clone());
    e.replace_session(s);
    stored
}

/// `p` names only the Master's mute: the command changes nothing, is no undo step, and its reply
/// is the notice.
fn refused_alone(e: &mut Engine, command: &str, p: &Value) {
    let (undo, before) = (e.undo_pushes(), e.session().clone());
    let r = e.execute(command, p).unwrap();
    assert_eq!(r["notice"].as_str(), Some(NO_MASTER_MUTE), "{command} {p}: {r}");
    assert_eq!(*e.session(), before, "{command} {p}");
    assert_eq!(e.undo_pushes(), undo, "{command} {p}");
}

#[test]
fn a_breakpoint_on_the_masters_mute_is_refused_and_the_other_tracks_get_theirs() {
    let (mut e, [kick, snare, master]) = rig();
    refused_alone(&mut e, "automation.set_point", &json!({"track": master.0, "param": "mute", "at": 100, "value": 1.0}));
    let r = e.execute("automation.set_point", &json!({"tracks": [kick.0, master.0, snare.0], "param": "mute", "at": 100, "value": 1.0})).unwrap();
    assert_eq!(r, json!({"at": 100, "value": 1.0, "notice": NO_MASTER_MUTE}));
    assert_eq!([kick, snare, master].map(|t| points(&e, t, &AutoParam::Mute)), [1, 1, 0]);
    assert!(lane(&e, master, &AutoParam::Mute).is_none(), "no lane was made");
    // A lane an earlier build stored is not written either.
    let stored = store_lane(&mut e, master);
    refused_alone(&mut e, "automation.set_point", &json!({"track": master.0, "param": "mute", "at": 100, "value": 0.0, "from": 0}));
    assert_eq!(lane(&e, master, &AutoParam::Mute), Some(stored));
    // Control: the Master's other lanes are written as before, with no notice.
    let r = e.execute("automation.set_point", &json!({"track": master.0, "param": "volume", "at": 100, "value": -6.0})).unwrap();
    assert_eq!(r, json!({"at": 100, "value": -6.0}));
    assert_eq!(points(&e, master, &AutoParam::Volume), 1);
}

#[test]
fn a_written_range_of_the_masters_mute_is_refused_and_the_other_tracks_get_theirs() {
    let (mut e, [kick, snare, master]) = rig();
    refused_alone(&mut e, "automation.write_range", &json!({"track": master.0, "param": "mute", "start": 0, "end": 500, "value": 1.0}));
    let stored = store_lane(&mut e, master);
    refused_alone(&mut e, "automation.write_range", &json!({"track": master.0, "param": "mute", "start": 0, "end": 500, "value": 0.0}));
    let r = e
        .execute("automation.write_range", &json!({"tracks": [kick.0, master.0, snare.0], "param": "mute", "start": 0, "end": 500, "value": 1.0}))
        .unwrap();
    assert_eq!(r, json!({"notice": NO_MASTER_MUTE}));
    assert!(points(&e, kick, &AutoParam::Mute) > 0 && points(&e, snare, &AutoParam::Mute) > 0);
    assert_eq!(lane(&e, master, &AutoParam::Mute), Some(stored), "the stored lane is as it was");
    // Control: the Master's volume is written, with no notice.
    let r = e.execute("automation.write_range", &json!({"track": master.0, "param": "volume", "start": 0, "end": 500, "value": -6.0})).unwrap();
    assert_eq!(r, json!({}));
    assert!(points(&e, master, &AutoParam::Volume) > 0);
}
