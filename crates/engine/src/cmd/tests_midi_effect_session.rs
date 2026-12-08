//! ADR 0064 slice HM3 in the engine: `mix.midi_effect_replace` keeps the slot's lanes in one undo
//! step; `mix.midi_effect_param(s)` take a hosted stage's parameters by its registry table; a hosted
//! stage's state goes on its slot (`mix.insert_state` with `midi<n>`); a session naming a hosted
//! MIDI effect that is not installed, or one on a rack, opens with a load note the caller receives
//! and saves byte-identical; a bounce of it names the silent stage in its result.

use super::{LISTED, QUALIFIED, TABLES};
use crate::Engine;
use serde_json::{Value, json};
use transit_dsp::{Category, ParamInfo, PluginInfo, Taper, Unit};
use transit_model::{AutoParam, MidiEffectSlot, TrackId};

const NOTES: &str = "vst3:0123456789ABCDEF0123456789ABCDEF";
/// A CLAP id no scan lists. Its creation in a render looks in the test's folders only (none).
const MISSING: &str = "clap:com.transit.test.not.installed";

static PARAMS: [ParamInfo; 2] = [
    ParamInfo {
        id: "7",
        name: "Level",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        unit: Unit::None,
        taper: Taper::Linear,
        choices: &[],
        group: "",
        note_labels: None,
    },
    ParamInfo {
        id: "3",
        name: "Mode",
        min: 0.0,
        max: 2.0,
        default: 0.0,
        unit: Unit::Choice,
        taper: Taper::Linear,
        choices: &["A", "B", "C"],
        group: "",
        note_labels: None,
    },
];

static TABLE: PluginInfo = PluginInfo {
    id: NOTES,
    name: "Fixture Notes",
    short_name: "Notes",
    category: Category::Instrument,
    params: &PARAMS,
    is_instrument: true,
    audiosuite: false,
    pages: &[],
};

/// An engine with an instrument track "Keys" playing the Macro Oscillator; `NOTES` qualifies, its
/// registry table is `TABLE`, and the scan lists it (and nothing else).
fn keys() -> (Engine, TrackId) {
    QUALIFIED.with(|q| *q.borrow_mut() = vec![NOTES.to_string()]);
    TABLES.with(|t| *t.borrow_mut() = vec![(NOTES.to_string(), &TABLE)]);
    LISTED.with(|l| *l.borrow_mut() = Some(vec![(NOTES.to_string(), "Fixture Notes".to_string())]));
    let mut e = Engine::default();
    let t = e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap();
    e.execute("mix.instrument", &json!({"track": t, "plugin": "macro_oscillator"})).unwrap();
    (e, TrackId(t))
}

fn lane(index: usize, param: &str) -> AutoParam {
    AutoParam::Plugin { slot: AutoParam::midi_effect_slot(index).unwrap(), param: param.into() }
}

#[test]
fn replace_keeps_the_slots_lanes_in_one_undo_step() {
    let (mut e, t) = keys();
    e.execute("mix.midi_effect", &json!({"track": t.0, "plugin": NOTES})).unwrap();
    e.execute("mix.midi_effect", &json!({"track": t.0, "plugin": "midi_velocity"})).unwrap();
    e.execute("mix.midi_effect_param", &json!({"track": t.0, "index": 0, "param": "7", "value": 0.5})).unwrap();
    e.execute("mix.insert_state", &json!({"track": t.0, "slot": "midi1", "state": transit_model::b64::encode(b"live")})).unwrap();
    {
        let tr = e.session_mut().track_mut(t).unwrap();
        tr.lane_mut(&lane(0, "7")).set_point(0, 0.25);
        tr.lane_mut(&lane(1, "scale")).set_point(0, 50.0);
    }
    let before = e.session().track(t).unwrap().clone();
    let r = e.execute("mix.midi_effect_replace", &json!({"track": t.0, "index": 0, "plugin": "midi_transpose"})).unwrap();
    assert_eq!((r["index"].as_u64(), r["plugin"].as_str(), r["replaced"].as_str()), (Some(0), Some("midi_transpose"), Some(NOTES)));
    let tr = e.session().track(t).unwrap();
    assert_eq!(tr.midi_effects.iter().map(|f| f.plugin.as_str()).collect::<Vec<_>>(), ["midi_transpose", "midi_velocity"]);
    assert_eq!(tr.midi_effects[0].params.get("semitones"), Some(&0.0), "a built-in starts at its defaults");
    assert!(tr.midi_effects[0].state.is_none() && !tr.midi_effects[0].bypass);
    assert_eq!(tr.automation, before.automation, "every lane stays, the one naming `7` included");
    // One undo step brings the hosted stage back as it was, its state and value included.
    e.execute("edit.undo", &json!({})).unwrap();
    let tr = e.session().track(t).unwrap();
    assert_eq!(tr.midi_effects, before.midi_effects);
    assert_eq!(tr.automation, before.automation);
    assert_eq!(tr.midi_effects[0].state_bytes().as_deref(), Some(&b"live"[..]));
    e.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(e.session().track(t).unwrap().midi_effects[0].plugin, "midi_transpose");
    // Replacing back with the hosted plug-in: a fresh stage, the lane naming `7` in place for it.
    e.execute("mix.midi_effect_replace", &json!({"track": t.0, "index": 0, "plugin": NOTES})).unwrap();
    let tr = e.session().track(t).unwrap();
    assert_eq!(tr.midi_effects[0].plugin, NOTES);
    assert!(tr.midi_effects[0].params.is_empty() && tr.midi_effects[0].state.is_none());
    assert_eq!(tr.lane(&lane(0, "7")).map(|l| l.points[0].value), Some(0.25));
}

#[test]
fn replace_refuses_what_add_refuses_and_changes_nothing() {
    let (mut e, t) = keys();
    e.execute("mix.midi_effect", &json!({"track": t.0, "plugin": "midi_velocity"})).unwrap();
    let before = e.session().track(t).unwrap().midi_effects.clone();
    for (plugin, why) in [("clap:test.notes.silent", "no note output transit reads"), ("eq7", "is not a MIDI effect")] {
        let err = e.execute("mix.midi_effect_replace", &json!({"track": t.0, "index": 0, "plugin": plugin})).unwrap_err().to_string();
        assert!(err.contains(why), "{plugin}: {err}");
    }
    let err = e.execute("mix.midi_effect_replace", &json!({"track": t.0, "index": 1, "plugin": "midi_transpose"})).unwrap_err().to_string();
    assert!(err.contains("is not a MIDI effect of the track"), "{err}");
    let rack = e.execute("rack.new", &json!({"tracks": [t.0]})).unwrap()["rack"].as_u64().unwrap();
    e.execute("mix.midi_effect", &json!({"track": rack, "plugin": "midi_transpose"})).unwrap();
    let err = e.execute("mix.midi_effect_replace", &json!({"track": rack, "index": 0, "plugin": NOTES})).unwrap_err().to_string();
    assert!(err.contains("Hosted MIDI effects go on an instrument track until racks run one chain for all members"), "{err}");
    assert_eq!(e.session().track(t).unwrap().midi_effects, before);
    assert_eq!(e.session().track(TrackId(rack)).unwrap().midi_effects[0].plugin, "midi_transpose");
}

#[test]
fn param_and_params_take_a_hosted_stages_parameters_clamped_by_its_table() {
    let (mut e, t) = keys();
    e.execute("mix.midi_effect", &json!({"track": t.0, "plugin": NOTES})).unwrap();
    let r = e.execute("mix.midi_effect_param", &json!({"track": t.0, "index": 0, "param": "7", "value": 5.0})).unwrap();
    assert_eq!(r["value"].as_f64(), Some(1.0), "clamped into the table's range");
    let r = e.execute("mix.midi_effect_param", &json!({"track": t.0, "index": 0, "param": "3", "value": -4.0})).unwrap();
    assert_eq!(r["value"].as_f64(), Some(0.0));
    let err = e.execute("mix.midi_effect_param", &json!({"track": t.0, "index": 0, "param": "99", "value": 0.5})).unwrap_err().to_string();
    assert!(err.contains(&format!("`{NOTES}` has no parameter `99`")), "{err}");
    let r = e.execute("mix.midi_effect_params", &json!({"track": t.0, "index": 0, "params": {"7": 0.25, "3": 1.5}})).unwrap();
    assert_eq!(r["set"].as_u64(), Some(2));
    let stored = |e: &Engine| e.session().track(t).unwrap().midi_effects[0].params.clone();
    assert_eq!(stored(&e).into_iter().collect::<Vec<_>>(), vec![("3".to_string(), 1.5), ("7".to_string(), 0.25)]);
    // An id the table lacks refuses the whole set: nothing changes.
    let err = e.execute("mix.midi_effect_params", &json!({"track": t.0, "index": 0, "params": {"7": 0.75, "99": 1}})).unwrap_err().to_string();
    assert!(err.contains("has no parameter `99`"), "{err}");
    assert_eq!(stored(&e).get("7"), Some(&0.25));
    // A table the host cannot give refuses (an unknown plug-in), as for a hosted insert.
    TABLES.with(|t| t.borrow_mut().clear());
    let err = e.execute("mix.midi_effect_param", &json!({"track": t.0, "index": 0, "param": "7", "value": 0.5})).unwrap_err().to_string();
    assert!(err.contains(&format!("unknown plugin `{NOTES}`")), "{err}");
}

#[test]
fn a_hosted_stages_state_goes_on_its_slot_and_a_built_in_keeps_none() {
    let (mut e, t) = keys();
    e.execute("mix.midi_effect", &json!({"track": t.0, "plugin": NOTES})).unwrap();
    e.execute("mix.midi_effect", &json!({"track": t.0, "plugin": "midi_velocity"})).unwrap();
    let r = e.execute("mix.insert_state", &json!({"track": t.0, "slot": "MIDI1", "state": transit_model::b64::encode(b"abc")})).unwrap();
    assert_eq!(r["bytes"].as_u64(), Some(3));
    assert_eq!(e.session().track(t).unwrap().midi_effects[0].state_bytes().as_deref(), Some(&b"abc"[..]));
    let err = e.execute("mix.insert_state", &json!({"track": t.0, "slot": "midi2", "state": transit_model::b64::encode(b"x")})).unwrap_err();
    assert!(err.to_string().contains("a built-in MIDI effect keeps no state"), "{err}");
    let err = e.execute("mix.insert_state", &json!({"track": t.0, "slot": "midi3", "state": null})).unwrap_err();
    assert!(err.to_string().contains("empty slot"), "{err}");
    e.execute("mix.insert_state", &json!({"track": t.0, "slot": "midi1", "state": null})).unwrap();
    assert!(e.session().track(t).unwrap().midi_effects[0].state.is_none());
    assert!(e.session().track(t).unwrap().mixer.inserts.iter().all(Option::is_none), "no insert was touched");
}

fn save(e: &mut Engine, path: &str) -> String {
    // Saved as the same document each time: Save As would give the file a new session identity
    // (ADR 0039 amendment 2026-12-08, O.4.6), and a document made here has none until it is given one.
    crate::io::give_identity(e.session_mut());
    e.execute("session.save", &json!({"path": path, "replace": true})).unwrap();
    std::fs::read_to_string(crate::io::session_file(path)).unwrap()
}

/// Opens `path` in a fresh engine: the engine and the messages the open gave its caller.
fn open(path: &str) -> (Engine, Vec<String>) {
    let mut e = Engine::default();
    let mark = e.message_pushes();
    e.execute("session.open", &json!({"path": path})).unwrap();
    let said = e.messages_since(mark).to_vec();
    (e, said)
}

#[test]
fn a_session_naming_a_hosted_midi_effect_that_is_not_installed_opens_with_its_note_and_saves_byte_identical() {
    let (mut e, t) = keys();
    let mut fx = MidiEffectSlot::new(MISSING);
    fx.params.insert("3".into(), 0.5);
    fx.set_state_bytes(b"opaque state");
    let mut page = transit_model::UserPage::named("Mine");
    page.slots[0] = Some("3".into());
    fx.pages = vec![page.clone()];
    let installed = MidiEffectSlot::new(NOTES);
    let mut bypassed = MidiEffectSlot::new("vst3:FEDCBA9876543210FEDCBA9876543210");
    bypassed.bypass = true;
    {
        let tr = e.session_mut().track_mut(t).unwrap();
        tr.midi_effects = vec![fx, installed, bypassed];
        tr.lane_mut(&lane(0, "3")).set_point(0, 0.75);
    }
    let dir = transit_test_support::TestDir::new("hm3-missing-midi-fx");
    let path = dir.join("Missing.transit").to_string_lossy().into_owned();
    let text = save(&mut e, &path);
    let v: Value = serde_json::from_str(&text).unwrap();
    // The slot's user page lists its own need (ADR 0047).
    assert_eq!(v["needs"], json!(["device_pages", "hosted_midi_effects"]));
    let (mut opened, said) = open(&path);
    let want = format!("{MISSING} (MIDI effect on Keys) is not installed. The stage is silent; bypass it to hear the track's notes without it.");
    let notes: Vec<&String> = said.iter().filter(|m| m.contains("(MIDI effect on")).collect();
    assert_eq!(notes, vec![&want], "one note, for the stage that is not installed and not bypassed: {said:?}");
    // The slot is unchanged, and the session saves byte-identical.
    let back = opened.session().tracks.iter().find(|x| x.name == "Keys").unwrap().clone();
    assert_eq!(back.midi_effects[0].plugin, MISSING);
    assert_eq!(back.midi_effects[0].state_bytes().as_deref(), Some(&b"opaque state"[..]));
    assert_eq!(back.midi_effects[0].params.get("3"), Some(&0.5));
    assert_eq!(back.midi_effects[0].pages, vec![page]);
    assert_eq!(save(&mut opened, &path), text, "saved byte-identical");
    // The open from bytes (a bundle's or an autosave's path) gives the caller the same note.
    let mut from_bytes = Engine::default();
    let mark = from_bytes.message_pushes();
    crate::io::open_session_bytes(&mut from_bytes, "Missing.transit", text.as_bytes()).unwrap();
    let said_bytes: Vec<&String> = from_bytes.messages_since(mark).iter().filter(|m| m.contains("(MIDI effect on")).collect();
    assert_eq!(said_bytes, vec![&want], "the open from bytes");
    // Before a scan has published anything, nothing can be said: no note.
    LISTED.with(|l| *l.borrow_mut() = None);
    let (_, said) = open(&path);
    assert!(!said.iter().any(|m| m.contains("(MIDI effect on")), "{said:?}");
}

#[test]
fn a_hand_edited_rack_with_a_hosted_stage_opens_with_its_note() {
    let (mut e, t) = keys();
    let rack = e.execute("rack.new", &json!({"tracks": [t.0]})).unwrap()["rack"].as_u64().unwrap();
    let rack_name = e.session().track(TrackId(rack)).unwrap().name.clone();
    e.session_mut().track_mut(TrackId(rack)).unwrap().midi_effects.push(MidiEffectSlot::new(NOTES));
    // The member plays a note from 0.1 s for 0.5 s.
    let mut seq = transit_midi::Sequence::default();
    seq.notes.push(transit_midi::Note { pitch: 60, velocity: 100, release_velocity: 0, channel: 0, start: 4, length: 20 });
    let cid = e.session_mut().new_clip_id();
    e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips.push(transit_model::Clip::midi(cid, "notes", 0, 48_000, seq));
    let dir = transit_test_support::TestDir::new("hm3-rack-midi-fx");
    let path = dir.join("Rack.transit").to_string_lossy().into_owned();
    let text = save(&mut e, &path);
    let (mut opened, said) = open(&path);
    let want = format!(
        "Fixture Notes (MIDI effect on {rack_name}) is not available on a rack. The stage is silent; bypass it to hear the notes without it."
    );
    assert_eq!(said.iter().filter(|m| m.contains("(MIDI effect on")).collect::<Vec<_>>(), vec![&want], "{said:?}");
    assert_eq!(save(&mut opened, &path), text);
    // Silent downstream: the loaded session's member instrument hears nothing; bypassed, the note.
    let peak = |s: &transit_model::Session| {
        transit_mix::render_range(s, transit_time::Range::new(0, 48_000), 512).iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()))
    };
    let loaded = opened.session().clone();
    assert_eq!(peak(&loaded), 0.0, "the rack's hosted stage passes nothing");
    let mut bypassed = loaded;
    bypassed.track_mut(TrackId(rack)).unwrap().midi_effects[0].bypass = true;
    assert!(peak(&bypassed) > 0.0, "bypassed, the member plays its note");
}

/// The keys of a `file.bounce_mix` result before ADR 0064 HM3: a bounce with nothing to report
/// returns exactly these.
const BOUNCE_KEYS: [&str; 7] = ["bytes", "left_out", "lufs", "path", "peak_db", "seconds", "true_peak_db"];

/// Bounces `0..48000` of `e`'s session; the result's entries for silent stages, `None` when the
/// result has no such key (and so exactly the keys it had before HM3).
fn bounce(e: &mut Engine, dir: &std::path::Path) -> Option<Vec<String>> {
    transit_clap_host::set_scan_extra_dirs_only(true);
    let path = dir.join("mix.wav").to_string_lossy().into_owned();
    let r = e.execute("file.bounce_mix", &json!({"path": path, "start": 0, "end": 48_000})).unwrap();
    assert!(std::fs::metadata(&path).unwrap().len() > 44, "the bounce completed: {r}");
    let mut keys: Vec<&str> = r.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    let entries = r.get("silent_midi_effects").map(|v| v.as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect::<Vec<_>>());
    match &entries {
        None => assert_eq!(keys, BOUNCE_KEYS, "nothing to report: the result is the object it was"),
        Some(list) => assert!(!list.is_empty(), "the key is written only with an entry: {r}"),
    }
    entries
}

#[test]
fn a_bounce_without_a_hosted_stage_returns_the_same_keys_as_before() {
    let (mut e, t) = keys();
    e.execute("mix.midi_effect", &json!({"track": t.0, "plugin": "midi_velocity"})).unwrap();
    let dir = transit_test_support::TestDir::new("hm3-bounce-plain");
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(bounce(&mut e, &dir), None);
}

#[test]
fn a_bounce_names_a_stage_that_is_not_installed_and_a_bypassed_one_gives_none() {
    let (mut e, t) = keys();
    let dir = transit_test_support::TestDir::new("hm3-bounce-midi-fx");
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(bounce(&mut e, &dir), None, "no hosted stage: no key");
    e.session_mut().track_mut(t).unwrap().midi_effects.push(MidiEffectSlot::new(MISSING));
    assert_eq!(bounce(&mut e, &dir), Some(vec![format!("Keys: {MISSING} (MIDI effect) is not installed; the export has no notes from it.")]));
    // A scan that has not published says only that it could not be created.
    LISTED.with(|l| *l.borrow_mut() = None);
    assert_eq!(bounce(&mut e, &dir), Some(vec![format!("Keys: {MISSING} (MIDI effect) could not be created; the export has no notes from it.")]));
    e.session_mut().track_mut(t).unwrap().midi_effects[0].bypass = true;
    assert_eq!(bounce(&mut e, &dir), None, "a bypassed stage is not reported: no key");
}

#[test]
fn a_bounce_names_a_hosted_stage_on_a_rack() {
    let (mut e, t) = keys();
    let rack = e.execute("rack.new", &json!({"tracks": [t.0]})).unwrap()["rack"].as_u64().unwrap();
    let rack_name = e.session().track(TrackId(rack)).unwrap().name.clone();
    e.session_mut().track_mut(TrackId(rack)).unwrap().midi_effects.push(MidiEffectSlot::new(NOTES));
    let dir = transit_test_support::TestDir::new("hm3-bounce-rack-midi-fx");
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(
        bounce(&mut e, &dir),
        Some(vec![format!("{rack_name}: Fixture Notes (MIDI effect) is not available on a rack; the export has no notes from it.")])
    );
}
