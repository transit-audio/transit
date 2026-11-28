//! ADR 0064 slice HM3 in the model: a MIDI effect slot naming a hosted plug-in is listed under the
//! session's `needs` (`hosted_midi_effects`, 7.3); a session without one saves as it did before.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use transit_model::{ChannelFormat, MidiEffectSlot, Session, TrackKind};

/// The `KNOWN_NEEDS` of the last build before hosted MIDI effects.
const BEFORE_HOSTED: [&str; 9] = [
    "clip_anchor",
    "clip_loop",
    "clip_scale_mode",
    "device_pages",
    "midi_hidden_notes",
    "midi_routes",
    "pre_count",
    "sampler_patch",
    "sampler_slicing_modes",
];

fn keys() -> (Session, transit_model::TrackId) {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
    (s, t)
}

#[test]
fn a_hosted_slot_is_listed_under_needs_and_an_older_reader_warns() {
    let (mut s, t) = keys();
    s.track_mut(t).unwrap().add_midi_effect(MidiEffectSlot::new("midi_transpose"), None);
    let plain = s.to_json().unwrap();
    assert!(!plain.contains("\"needs\""), "built-ins need nothing: {plain}");
    assert!(s.needs().is_empty());
    let mut hosted = MidiEffectSlot::new("vst3:0123456789ABCDEF0123456789ABCDEF");
    hosted.set_state_bytes(b"opaque");
    hosted.params.insert("7".into(), 0.25);
    s.track_mut(t).unwrap().add_midi_effect(hosted, None);
    assert_eq!(s.needs(), vec!["hosted_midi_effects"]);
    assert!(Session::KNOWN_NEEDS.contains(&"hosted_midi_effects"));
    let text = s.to_json().unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["needs"], serde_json::json!(["hosted_midi_effects"]));
    let back = Session::from_json(&text).unwrap();
    assert!(back.load_notes.is_empty(), "this build knows the need: {:?}", back.load_notes);
    let slot = &back.track(t).unwrap().midi_effects[1];
    assert_eq!(
        (slot.plugin.as_str(), slot.state_bytes().as_deref(), slot.params.get("7")),
        ("vst3:0123456789ABCDEF0123456789ABCDEF", Some(&b"opaque"[..]), Some(&0.25))
    );
    assert_eq!(back.to_json().unwrap(), text, "a reopened session saves byte-identical");
    // The build before hosted MIDI effects warns instead of passing the notes through silently.
    let old = transit_model::unknown_needs(&v, &BEFORE_HOSTED);
    assert_eq!(old, vec!["hosted_midi_effects".to_string()]);
    // Without the hosted slot the session saves exactly as before it was added.
    s.track_mut(t).unwrap().remove_midi_effect(1);
    assert_eq!(s.to_json().unwrap(), plain);
}

#[test]
fn a_hand_edited_rack_with_a_hosted_slot_needs_it_too() {
    let mut s = Session::default();
    let r = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Rack"));
    let rack = s.track_mut(r).unwrap();
    rack.rack = Some(transit_model::Rack::default());
    rack.midi_effects.push(MidiEffectSlot::new("clap:com.example.notes"));
    assert!(s.track(r).unwrap().is_rack());
    assert_eq!(s.needs(), vec!["hosted_midi_effects"]);
}

/// Every session of the compatibility corpus (released builds, none with a hosted MIDI effect,
/// some with built-in ones) is unaffected: nothing lists the new need and the saved text is the
/// plain serialization the earlier builds wrote when they needed nothing more.
#[test]
fn no_corpus_session_needs_hosted_midi_effects() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let mut seen = 0;
    let mut with_effects = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.extension().is_none_or(|x| x != "transit") {
            continue;
        }
        let Ok(s) = Session::from_json(&std::fs::read_to_string(&p).unwrap()) else { continue };
        seen += 1;
        with_effects += usize::from(s.tracks.iter().any(|t| !t.midi_effects.is_empty()));
        assert!(!s.needs().contains(&"hosted_midi_effects"), "{}", p.display());
        assert!(!s.to_json().unwrap().contains("hosted_midi_effects"), "{}", p.display());
    }
    assert!(seen >= 20, "the corpus was read: {seen}");
    assert!(with_effects >= 2, "the corpus holds sessions with built-in MIDI effects: {with_effects}");
}
