//! ADR 0073 step S1 in the model: a track's recording timing (`Mixer.placement`, rule 3.1) is a
//! document field written only when it is not `Auto`, so every existing session loads as `Auto`
//! and saves as before, byte for byte; a track off `Auto` lists the need `placement` (rule 3.12),
//! so an older build warns that it does not know the setting before it drops it on save.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use transit_model::{ChannelFormat, Placement, Session, TrackKind};

/// The `KNOWN_NEEDS` of the last build before the recording timing.
const BEFORE_PLACEMENT: [&str; 12] = [
    "audio_pre_count",
    "clip_anchor",
    "clip_loop",
    "clip_scale_mode",
    "device_pages",
    "hosted_midi_effects",
    "midi_hidden_notes",
    "midi_routes",
    "plugin_outputs",
    "pre_count",
    "sampler_patch",
    "sampler_slicing_modes",
];

fn corpus() -> Vec<(String, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let mut files: Vec<(String, String)> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "transit"))
        .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read_to_string(&p).unwrap()))
        .collect();
    files.sort();
    assert!(files.len() >= 2, "the corpus is there");
    files
}

/// Every key named `placement` anywhere in a saved session.
fn placement_keys(v: &serde_json::Value, path: &str, out: &mut Vec<String>) {
    match v {
        serde_json::Value::Object(m) => {
            for (k, x) in m {
                if k == "placement" {
                    out.push(format!("{path}/{k}"));
                }
                placement_keys(x, &format!("{path}/{k}"), out);
            }
        }
        serde_json::Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                placement_keys(x, &format!("{path}/{i}"), out);
            }
        }
        _ => {}
    }
}

/// Every corpus session loads with every track on `Auto` and saves with no `placement` key and no
/// new need: the only change S1 makes to the session writer is a field skipped when `Auto`, so the
/// saved bytes are the base's (the save of a save is the same bytes, too). Negative control:
/// `skip_serializing_if` removed from `Mixer.placement` writes `"placement":"auto"` on every track.
#[test]
fn existing_sessions_load_as_auto_and_save_without_the_field() {
    let files = corpus();
    assert!(files.len() >= 20, "the corpus is there: {} files", files.len());
    for (name, text) in files {
        let s = Session::from_json(&text).unwrap_or_else(|e| panic!("{name} no longer loads: {e}"));
        assert!(s.tracks.iter().all(|t| t.mixer.placement == Placement::Auto), "{name}: a track not on Auto");
        let saved = s.to_json().unwrap();
        let mut keys = Vec::new();
        placement_keys(&serde_json::from_str(&saved).unwrap(), "", &mut keys);
        assert!(keys.is_empty(), "{name}: the save writes {keys:?}");
        assert!(!s.needs().contains(&"placement"), "{name}: lists the need");
        let again = Session::from_json(&saved).unwrap().to_json().unwrap();
        assert_eq!(again, saved, "{name}: a reopened save saves byte-identical");
    }
}

/// A track off `Auto` writes its setting and the need, reads back as set, and an older build (its
/// known needs without `placement`) is told it does not know the setting. Negative control: the
/// `needs` entry removed, the older reader gets no note.
#[test]
fn a_track_off_auto_writes_its_setting_and_the_need() {
    let mut s = Session::default();
    let voice = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Voice"));
    let keys = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
    assert!(!s.to_json().unwrap().contains("placement"));
    s.track_mut(voice).unwrap().mixer.placement = Placement::Heard;
    s.track_mut(keys).unwrap().mixer.placement = Placement::Monitored;
    assert_eq!(s.needs(), vec!["placement"]);
    assert!(Session::KNOWN_NEEDS.contains(&"placement"));
    let text = s.to_json().unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["needs"], serde_json::json!(["placement"]));
    let mut keys_found = Vec::new();
    placement_keys(&v, "", &mut keys_found);
    assert_eq!(keys_found.len(), 2, "{keys_found:?}");
    let written: Vec<&serde_json::Value> = v["tracks"].as_array().unwrap().iter().filter_map(|t| t["mixer"].get("placement")).collect();
    assert_eq!(written, vec![&serde_json::json!("heard"), &serde_json::json!("monitored")]);
    let back = Session::from_json(&text).unwrap();
    assert!(back.load_notes.is_empty(), "this build knows the need: {:?}", back.load_notes);
    assert_eq!(back.track(voice).unwrap().mixer.placement, Placement::Heard);
    assert_eq!(back.track(keys).unwrap().mixer.placement, Placement::Monitored);
    assert_eq!(back.to_json().unwrap(), text, "a reopened session saves byte-identical");
    let unknown = transit_model::unknown_needs(&v, &BEFORE_PLACEMENT);
    assert_eq!(unknown, vec!["placement".to_string()], "an older build is told");
    // Back on Auto, the field and the need are gone again.
    s.track_mut(voice).unwrap().mixer.placement = Placement::Auto;
    s.track_mut(keys).unwrap().mixer.placement = Placement::Auto;
    let plain = s.to_json().unwrap();
    assert!(!plain.contains("placement") && !plain.contains("\"needs\""), "{plain}");
}

/// An unknown value is refused as a document error is, never read as another reference.
#[test]
fn the_setting_reads_only_its_three_values() {
    for (text, want) in [
        ("\"auto\"", Some(Placement::Auto)),
        ("\"heard\"", Some(Placement::Heard)),
        ("\"monitored\"", Some(Placement::Monitored)),
        ("\"sent\"", None),
    ] {
        assert_eq!(serde_json::from_str::<Placement>(text).ok(), want, "{text}");
    }
}
