//! Multiband Dynamics in the insert commands (ADR 0053, registered with the panel's first
//! installment, slice 3a): the crossover spacing checked when set (decision 2.4: `mix.insert_param`
//! refuses a crossover that breaks the one-octave spacing against the other stored one, and
//! `mix.insert` and `mix.insert_params` refuse a breaking pair whole, the document unchanged), the
//! factory default preset named on a fresh insert (decision 9), and an insert of an id this build
//! does not know kept as saved (decision 13).

use crate::Engine;
use serde_json::json;
use transit_model::{ChannelFormat, Insert, Session, TrackKind};

const MB: &str = "multiband_dynamics";

/// An engine with one audio track holding Multiband Dynamics in slot 0 (a fresh insert).
fn rig() -> (Engine, u64) {
    let mut e = Engine::default();
    let r = e.execute("track.new", &json!({"kind": "audio"})).unwrap();
    let t = r["tracks"][0].as_u64().unwrap();
    e.execute("mix.insert", &json!({"track": t, "slot": 0, "plugin": MB})).unwrap();
    (e, t)
}

fn stored(e: &Engine, t: u64, id: &str) -> f32 {
    let tr = e.session().track(transit_model::TrackId(t)).unwrap();
    tr.mixer.inserts[0].as_ref().unwrap().params[id]
}

fn session_text(e: &Engine) -> String {
    e.session().to_json().unwrap()
}

#[test]
fn insert_param_refuses_a_crossover_that_breaks_the_spacing_and_stores_nothing() {
    let (mut e, t) = rig();
    // The defaults: 90 Hz and 2.5 kHz.
    assert_eq!((stored(&e, t, "xover_low"), stored(&e, t, "xover_high")), (90.0, 2500.0));
    let before = session_text(&e);
    // Mid · High below twice Low · Mid.
    e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": "xover_low", "value": 1000.0})).unwrap();
    let err = e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": "xover_high", "value": 1500.0})).unwrap_err().to_string();
    assert!(err.contains("Mid · High must be at least 2000 Hz"), "{err}");
    assert_eq!(stored(&e, t, "xover_high"), 2500.0, "the other value is not moved and nothing is stored");
    // Low · Mid above half of Mid · High.
    let err = e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": "xover_low", "value": 1500.0})).unwrap_err().to_string();
    assert!(err.contains("Low · Mid must be at most 1250 Hz"), "{err}");
    assert_eq!(stored(&e, t, "xover_low"), 1000.0);
    // At the spacing exactly: accepted.
    e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": "xover_low", "value": 1250.0})).unwrap();
    assert_eq!(stored(&e, t, "xover_low"), 1250.0);
    assert_ne!(session_text(&e), before, "negative control: an accepted write changes the document");
    // Every other parameter is only clamped, never refused.
    e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": "low_thr_up", "value": 40.0})).unwrap();
    assert_eq!(stored(&e, t, "low_thr_up"), 0.0);
}

#[test]
fn insert_params_and_insert_refuse_a_breaking_pair_whole() {
    let (mut e, t) = rig();
    let before = session_text(&e);
    // A pair that breaks the spacing, with another value beside it: nothing is stored.
    let err = e
        .execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"xover_low": 400.0, "xover_high": 600.0, "depth": 10.0}}))
        .unwrap_err()
        .to_string();
    assert!(err.contains("one octave"), "{err}");
    assert_eq!(session_text(&e), before, "refused whole: the document is unchanged");
    // A value is clamped into its range before the check (ADR 0053 2.4): `xover_high` 150 Hz is stored
    // as its 200 Hz floor, which is an octave above the stored 90 Hz, so it is accepted, not refused.
    // One crossover breaking the spacing against the stored other one is refused, in both directions,
    // the document unchanged: with Low · Mid at 1,000 Hz, Mid · High 1,500 Hz; with Mid · High at
    // 2,500 Hz, Low · Mid 1,500 Hz.
    e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"xover_low": 1000.0}})).unwrap();
    let before = session_text(&e);
    let err = e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"xover_high": 1500.0}})).unwrap_err().to_string();
    assert!(err.contains("Mid · High must be at least 2000 Hz"), "{err}");
    assert_eq!(session_text(&e), before);
    let err = e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"xover_low": 1500.0}})).unwrap_err().to_string();
    assert!(err.contains("Low · Mid must be at most 1250 Hz"), "{err}");
    assert_eq!(session_text(&e), before);
    // Negative control: the clamped single write named above is accepted.
    e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"xover_low": 90.0}})).unwrap();
    e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"xover_high": 150.0}})).unwrap();
    assert_eq!(stored(&e, t, "xover_high"), 200.0, "clamped into its range, then checked");
    let before = session_text(&e);
    assert!(e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"xover_low": 120.0}})).is_err(), "120 Hz against 200 Hz");
    assert_eq!(session_text(&e), before);
    // A pair that moves both apart in one write is accepted even though either alone would not be.
    e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"xover_low": 1800.0, "xover_high": 3600.0}})).unwrap();
    assert_eq!((stored(&e, t, "xover_low"), stored(&e, t, "xover_high")), (1800.0, 3600.0));
    // `mix.insert` with a breaking pair leaves the slot as it was.
    let before = session_text(&e);
    let err = e
        .execute("mix.insert", &json!({"track": t, "slot": 1, "plugin": MB, "params": {"xover_low": 1000.0, "xover_high": 1200.0}}))
        .unwrap_err()
        .to_string();
    assert!(err.contains("one octave"), "{err}");
    assert_eq!(session_text(&e), before);
    let tr = e.session().track(transit_model::TrackId(t)).unwrap();
    assert!(tr.mixer.inserts[1].is_none(), "nothing inserted");
    // A single crossover in `mix.insert` is checked against the other's default: Low · Mid 1,500 Hz
    // against the default 2.5 kHz is refused; Mid · High 150 Hz is clamped to 200 Hz against the
    // default 90 Hz and accepted.
    let err = e.execute("mix.insert", &json!({"track": t, "slot": 1, "plugin": MB, "params": {"xover_low": 1500.0}})).unwrap_err().to_string();
    assert!(err.contains("Low · Mid must be at most 1250 Hz"), "{err}");
    assert!(e.session().track(transit_model::TrackId(t)).unwrap().mixer.inserts[1].is_none());
    // Negative control: a valid pair inserts.
    e.execute("mix.insert", &json!({"track": t, "slot": 1, "plugin": MB, "params": {"xover_low": 100.0, "xover_high": 200.0}})).unwrap();
    assert!(e.session().track(transit_model::TrackId(t)).unwrap().mixer.inserts[1].is_some());
}

#[test]
fn a_fresh_insert_names_its_factory_default_preset_and_one_with_params_does_not() {
    let (mut e, t) = rig();
    let tr = e.session().track(transit_model::TrackId(t)).unwrap();
    // "Neutral" since #816 (the maintainer, 2026-12-13: "A freshly inserted instance should produce no
    // audible change until the musician adjusts a control or deliberately selects a preset."); it was
    // "Over the top", which is no longer named or applied on insert.
    assert_eq!(tr.mixer.inserts[0].as_ref().unwrap().preset, "Neutral");
    e.execute("mix.insert", &json!({"track": t, "slot": 1, "plugin": MB, "params": {"depth": 50.0}})).unwrap();
    e.execute("mix.insert", &json!({"track": t, "slot": 2, "plugin": "compressor"})).unwrap();
    let tr = e.session().track(transit_model::TrackId(t)).unwrap();
    // The model's unnamed state (`Insert::new`): what every other insert carries without a preset.
    let unnamed = Insert::new(MB).preset;
    assert_eq!(unnamed, "<factory default>");
    assert_eq!(tr.mixer.inserts[1].as_ref().unwrap().preset, unnamed, "values given: they may differ from the preset");
    assert_eq!(tr.mixer.inserts[2].as_ref().unwrap().preset, unnamed, "no other device names one");
}

#[test]
fn an_insert_of_an_unknown_built_in_id_round_trips_with_its_parameters() {
    // What an older build sees of this device: an id it does not know, with stored values.
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Bus"));
    let mut ins = Insert::new("a_device_from_a_newer_build");
    ins.params.insert("xover_low".into(), 110.0);
    ins.params.insert("xover_high".into(), 200.0);
    ins.params.insert("low_gain".into(), -3.5);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins.clone());
    let text = s.to_json().unwrap();
    let mut e = Engine::default();
    crate::io::open_session_bytes(&mut e, "newer.transit", text.as_bytes()).unwrap();
    let saved = e.session().to_json().unwrap();
    let back = Session::from_json(&saved).unwrap();
    let kept = back.track(t).unwrap().mixer.inserts[0].clone().expect("the slot keeps the insert");
    assert_eq!(kept.plugin, ins.plugin);
    assert_eq!(kept.params, ins.params, "the stored values are written back unchanged, even a pair the spacing would refuse");
}

/// A fresh insert through a save and a load (#816; ADR 0053 amendment 2026-12-13, M5's neutral table:
/// "session round trip"): the Neutral name and all 35 new-instance values come back unchanged, through
/// the session file's text and the engine's loader.
#[test]
fn a_fresh_insert_keeps_its_neutral_name_and_values_through_save_and_load() {
    let (e, t) = rig();
    let ins = e.session().track(transit_model::TrackId(t)).unwrap().mixer.inserts[0].clone().unwrap();
    assert_eq!(ins.preset, "Neutral");
    let info = &transit_dsp::plugins::multiband::MULTIBAND_INFO;
    assert_eq!(ins.params.len(), info.params.len(), "all 35 values stored");
    for p in info.params {
        assert_eq!(ins.params.get(p.id), Some(&p.default), "{}: the new-instance value", p.id);
    }
    let text = session_text(&e);
    let mut back = Engine::default();
    crate::io::open_session_bytes(&mut back, "neutral.transit", text.as_bytes()).unwrap();
    let loaded = back.session().track(transit_model::TrackId(t)).unwrap().mixer.inserts[0].clone().expect("the slot keeps the insert");
    assert_eq!((loaded.plugin.as_str(), loaded.preset.as_str()), (MB, "Neutral"));
    assert_eq!(loaded.params, ins.params, "every value back unchanged");
    // Control: a value changed before saving comes back changed, so the comparison reads the file.
    let mut s = Session::from_json(&text).unwrap();
    s.track_mut(transit_model::TrackId(t)).unwrap().mixer.inserts[0].as_mut().unwrap().params.insert("depth".into(), 12.0);
    let mut e2 = Engine::default();
    crate::io::open_session_bytes(&mut e2, "neutral.transit", s.to_json().unwrap().as_bytes()).unwrap();
    let edited = e2.session().track(transit_model::TrackId(t)).unwrap().mixer.inserts[0].clone().unwrap();
    assert_eq!(edited.params.get("depth"), Some(&12.0), "the control's edit reached the loaded session");
}
