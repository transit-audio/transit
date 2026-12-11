//! Multiband Dynamics registered (ADR 0053, the panel's first installment, slice 3a): a fresh insert
//! names the device's factory default preset (decision 9).

use crate::Engine;
use serde_json::json;
use transit_model::Insert;

const MB: &str = "multiband_dynamics";

/// An engine with one audio track holding Multiband Dynamics in slot 0 (a fresh insert).
fn rig() -> (Engine, u64) {
    let mut e = Engine::default();
    let r = e.execute("track.new", &json!({"kind": "audio"})).unwrap();
    let t = r["tracks"][0].as_u64().unwrap();
    e.execute("mix.insert", &json!({"track": t, "slot": 0, "plugin": MB})).unwrap();
    (e, t)
}

#[test]
fn a_fresh_insert_names_its_factory_default_preset_and_one_with_params_does_not() {
    let (mut e, t) = rig();
    let tr = e.session().track(transit_model::TrackId(t)).unwrap();
    assert_eq!(tr.mixer.inserts[0].as_ref().unwrap().preset, "Over the top");
    e.execute("mix.insert", &json!({"track": t, "slot": 1, "plugin": MB, "params": {"depth": 50.0}})).unwrap();
    e.execute("mix.insert", &json!({"track": t, "slot": 2, "plugin": "compressor"})).unwrap();
    let tr = e.session().track(transit_model::TrackId(t)).unwrap();
    // The model's unnamed state (`Insert::new`): what every other insert carries without a preset.
    let unnamed = Insert::new(MB).preset;
    assert_eq!(unnamed, "<factory default>");
    assert_eq!(tr.mixer.inserts[1].as_ref().unwrap().preset, unnamed, "values given: they may differ from the preset");
    assert_eq!(tr.mixer.inserts[2].as_ref().unwrap().preset, unnamed, "no other device names one");
}
