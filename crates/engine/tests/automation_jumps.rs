//! A jump in an automation lane survives the edits around it.
//!
//! A written range ends in a jump: its value on the last sample, the old curve on the next one. A
//! faster tempo can bring the two onto one sample, where the lane gives the first value at that
//! sample and the last one after it (ADR 0058, decision 2). Edits move, copy and fold both.

use serde_json::{Value, json};
use transit_engine::Engine;
use transit_model::{AutoParam, AutomationPoint, TrackId};
use transit_time::Samples;

fn run(e: &mut Engine, id: &str, p: Value) -> Value {
    e.execute(id, &p).unwrap_or_else(|err| panic!("{id} {p}: {err}"))
}

fn trim() -> AutoParam {
    AutoParam::Plugin { slot: u8::MAX, param: "trim".into() }
}

/// An instrument track (musical time) with a Volume lane of these points.
fn track(points: &[(Samples, f32)]) -> (Engine, TrackId) {
    let mut e = Engine::default();
    let t = TrackId(run(&mut e, "track.new", json!({"kind": "instrument"}))["tracks"][0].as_u64().unwrap());
    set(&mut e, t, AutoParam::Volume, points);
    (e, t)
}

fn set(e: &mut Engine, t: TrackId, param: AutoParam, points: &[(Samples, f32)]) {
    e.session_mut().track_mut(t).unwrap().lane_mut(&param).points = points.iter().map(|&(at, value)| AutomationPoint { at, value }).collect();
}

fn points(e: &Engine, t: TrackId, param: &AutoParam) -> Vec<(Samples, f32)> {
    e.session().track(t).unwrap().lane(param).map(|l| l.points.iter().map(|p| (p.at, p.value)).collect()).unwrap_or_default()
}

fn volume(e: &Engine, t: TrackId) -> Vec<(Samples, f32)> {
    points(e, t, &AutoParam::Volume)
}

/// A flat lane at -20 dB with a jump up from -6 dB at 4000, then flat at -20 dB again.
const JUMP: [(Samples, f32); 4] = [(0, -6.0), (4_000, -6.0), (4_000, -20.0), (90_000, -20.0)];

#[test]
fn a_faster_tempo_brings_the_two_sides_of_a_written_range_onto_one_sample() {
    // What makes such a jump in practice, with commands only.
    let (mut e, t) = track(&[(0, -20.0), (90_001, -20.0)]);
    run(&mut e, "automation.write_range", json!({"track": t.0, "param": "volume", "start": 2_001, "end": 8_001, "value": -6.0}));
    run(&mut e, "event.tempo", json!({"bpm": 240.0, "at": 0}));
    let v = volume(&e, t);
    assert!(v.windows(2).any(|w| w[0].0 == w[1].0 && w[0].1 != w[1].1), "two values on one sample: {v:?}");
}

#[test]
fn writing_a_range_again_keeps_the_automation_after_it() {
    let (mut e, t) = track(&[(0, -20.0), (90_000, -20.0)]);
    for value in [-6.0, -3.0] {
        run(&mut e, "automation.write_range", json!({"track": t.0, "param": "volume", "start": 1_000, "end": 4_000, "value": value}));
    }
    let lane = e.session().track(t).unwrap().lane(&AutoParam::Volume).unwrap().clone();
    assert_eq!(lane.value_at(4_000, 0.0), -3.0);
    assert_eq!((lane.value_at(4_001, 0.0), lane.value_at(20_000, 0.0)), (-20.0, -20.0), "{:?}", lane.points);
}

#[test]
fn a_glide_made_again_keeps_the_automation_after_it() {
    let (mut e, t) = track(&[(0, -20.0), (90_000, -20.0)]);
    for db in [-6.0, -3.0] {
        e.session_mut().track_mut(t).unwrap().mixer.volume_db = db;
        run(&mut e, "edit.automation_glide_to_all", json!({"tracks": [t.0], "start": 1_000, "end": 4_000}));
    }
    let lane = e.session().track(t).unwrap().lane(&AutoParam::Volume).unwrap().clone();
    assert_eq!(lane.value_at(4_000, 0.0), -3.0);
    assert_eq!((lane.value_at(4_001, 0.0), lane.value_at(20_000, 0.0)), (-20.0, -20.0), "{:?}", lane.points);
}

#[test]
fn inserting_time_keeps_jumps_before_and_after_it() {
    let (mut e, t) = track(&[(0, -6.0), (4_000, -6.0), (4_000, -20.0), (50_000, -20.0), (50_000, -3.0)]);
    run(&mut e, "event.insert_time", json!({"start": 10_000, "end": 11_000}));
    assert_eq!(volume(&e, t), [(0, -6.0), (4_000, -6.0), (4_000, -20.0), (51_000, -20.0), (51_000, -3.0)]);
}

#[test]
fn duplicating_and_pasting_keep_a_jump() {
    let want = [(0, -6.0), (4_000, -6.0), (4_000, -20.0), (14_000, -6.0), (14_000, -20.0), (90_000, -20.0)];
    for id in ["edit.duplicate", "edit.duplicate_extend"] {
        let (mut e, t) = track(&JUMP);
        run(&mut e, id, json!({"tracks": [t.0], "start": 1_000, "end": 11_000}));
        assert_eq!(volume(&e, t), want, "{id}");
    }
    let (mut e, t) = track(&JUMP);
    run(&mut e, "edit.copy", json!({"tracks": [t.0], "start": 1_000, "end": 11_000}));
    run(&mut e, "edit.paste", json!({"tracks": [t.0], "at": 11_000}));
    assert_eq!(volume(&e, t), want, "edit.paste");
}

#[test]
fn copying_automation_and_copying_volume_to_a_send_keep_a_jump() {
    let (mut e, t) = track(&JUMP);
    run(&mut e, "edit.copy_all_automation", json!({"tracks": [t.0], "start": 1_000, "end": 11_000}));
    run(&mut e, "edit.paste", json!({"tracks": [t.0], "at": 20_000}));
    let v = volume(&e, t);
    assert!(v.windows(2).any(|w| w == [(23_000, -6.0), (23_000, -20.0)]), "{v:?}");
    let (mut e, t) = track(&JUMP);
    run(&mut e, "automation.copy_to_send", json!({"tracks": [t.0], "send": "a"}));
    assert_eq!(points(&e, t, &AutoParam::SendLevel(0)), JUMP);
}

#[test]
fn folding_the_trim_into_volume_keeps_jumps_in_either_lane() {
    let (mut e, t) = track(&JUMP);
    set(&mut e, t, trim(), &[(0, 0.0), (8_000, 0.0), (8_000, -2.0)]);
    run(&mut e, "track.coalesce_trim", json!({"tracks": [t.0]}));
    let want = [(0, -6.0), (4_000, -6.0), (4_000, -20.0), (8_000, -20.0), (8_000, -22.0), (90_000, -22.0)];
    assert_eq!(volume(&e, t), want);
}

#[test]
fn trimming_and_gliding_beside_and_over_a_jump_keep_it() {
    // The fader is at -4 dB and the lane at -6 dB where the range starts: the trim adds 2 dB.
    let fader = |e: &mut Engine, t: TrackId| e.session_mut().track_mut(t).unwrap().mixer.volume_db = -4.0;
    let (mut e, t) = track(&JUMP);
    fader(&mut e, t);
    run(&mut e, "edit.automation_trim_to_all", json!({"tracks": [t.0], "start": 4_000, "end": 8_000}));
    let want = [(0, -6.0), (3_999, -6.0), (4_000, -4.0), (4_000, -18.0), (7_999, -18.0), (8_000, -20.0), (90_000, -20.0)];
    assert_eq!(volume(&e, t), want);
    let (mut e, t) = track(&JUMP);
    fader(&mut e, t);
    run(&mut e, "edit.automation_glide_to_all", json!({"tracks": [t.0], "start": 4_001, "end": 8_000}));
    let want = [(0, -6.0), (4_000, -6.0), (4_000, -20.0), (4_001, -20.0), (8_000, -4.0), (8_001, -20.0), (90_000, -20.0)];
    assert_eq!(volume(&e, t), want);
}
