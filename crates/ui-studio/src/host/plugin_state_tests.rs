use super::*;
use transit_playback::PlayerError;

#[test]
fn no_player_capture_keeps_texture_media_and_reports_the_skip() {
    let mut s = transit_model::Session::default();
    let t = s.add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Stereo, None);
    let mut ins = transit_model::Insert::new("texture");
    ins.params.insert("freeze".into(), 1.0);
    ins.frozen_recording = Some(transit_model::FrozenRecording { path: "Audio Files/Pad.wav".into(), ..Default::default() });
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
    // An unfrozen Texture and another effect are not reported.
    s.track_mut(t).unwrap().mixer.inserts[1] = Some(transit_model::Insert::new("texture"));
    let mut engine = transit_engine::Engine::default();
    engine.replace_session(s);
    let mut app = StudioApp::new(engine, None, crate::Services::default());
    let before = serde_json::to_value(app.engine.session()).unwrap();
    assert!(app.capture_plugin_states().is_ok());
    assert_eq!(serde_json::to_value(app.engine.session()).unwrap(), before);
    let notice = app.with_state_notice("Saved".into());
    assert!(notice.contains("Texture insert 1 (no audio callback)"), "{notice}");
    assert!(!notice.contains("insert 2"), "{notice}");
}

#[test]
fn failed_state_capture_aborts_save_and_preserves_document() {
    let mut app = StudioApp::new(transit_engine::Engine::default(), None, crate::Services::default());
    app.run("track.new", serde_json::json!({"name": "Unsaved", "count": 1})).unwrap();
    let before = serde_json::to_value(app.engine.session()).unwrap();
    let revision = app.engine.revision;
    let mut saved = false;
    let result = app.store_plugin_states(Err(PlayerError::SessionPending)).map(|()| {
        saved = true;
    });
    assert!(result.is_err());
    assert!(!saved);
    assert_eq!(app.status, PlayerError::SessionPending.to_string());
    assert_eq!(app.engine.revision, revision);
    assert_eq!(serde_json::to_value(app.engine.session()).unwrap(), before);
    assert!(app.engine.is_dirty());
}

/// ADR 0064 HM3: a save's capture of a hosted MIDI effect stage (its instance's slot key, as the
/// player reports it) stores the state on the stage's MIDI effect slot, and the same state again
/// stores nothing; an insert's state still goes on the insert.
#[test]
fn a_hosted_midi_stages_captured_state_goes_on_its_slot() {
    let mut app = StudioApp::new(transit_engine::Engine::default(), None, crate::Services::default());
    let t = transit_model::TrackId(app.run("track.new", serde_json::json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap());
    {
        let tr = app.engine.session_mut().track_mut(t).unwrap();
        tr.midi_effects.push(transit_model::MidiEffectSlot::new("midi_velocity"));
        tr.midi_effects.push(transit_model::MidiEffectSlot::new("clap:com.example.notes"));
        tr.mixer.inserts[0] = Some(transit_model::Insert::new("clap:com.example.fx"));
    }
    let stage = transit_mix::midi_fx_slot(1).unwrap();
    let states = vec![(t, stage, b"stage state".to_vec()), (t, 0, b"insert state".to_vec())];
    let before = app.engine.revision;
    assert!(app.store_plugin_states(Ok(states.clone())).is_ok(), "{}", app.status);
    assert_ne!(app.engine.revision, before, "storing a state changes the document");
    let tr = app.engine.session().track(t).unwrap();
    assert_eq!(tr.midi_effects[1].state_bytes().as_deref(), Some(&b"stage state"[..]));
    assert_eq!(tr.midi_effects[0].state, None);
    assert_eq!(tr.mixer.inserts[0].as_ref().unwrap().state_bytes().as_deref(), Some(&b"insert state"[..]));
    // The same states again: the document is not touched.
    let revision = app.engine.revision;
    assert!(app.store_plugin_states(Ok(states)).is_ok());
    assert_eq!(app.engine.revision, revision);
}
