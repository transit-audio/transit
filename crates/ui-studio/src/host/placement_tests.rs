//! ADR 0073 rule 3.1's `Auto` and the per-track setting, and rule 2.3's route rule, as resolved at
//! preparation (step S2). Each row has its control: the condition that flips it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::Services;
use transit_engine::Engine;
use transit_engine::take_placement::Reference;
use transit_model::{ChannelFormat, Placement, TrackKind};

fn app() -> StudioApp {
    let engine = Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    StudioApp::new(engine, Some(player), Services::default())
}

fn add(app: &mut StudioApp, kind: TrackKind) -> TrackId {
    let id = app.engine.session_mut().add_track(kind, ChannelFormat::Stereo, None);
    app.engine.session_mut().track_mut(id).unwrap().mixer.input = transit_model::Route::Hardware("In 1".into());
    id
}

fn reference(app: &StudioApp, id: TrackId) -> Option<Reference> {
    app.reference_of(app.engine.session().track(id).unwrap())
}

#[test]
fn auto_resolves_each_track_kind_and_the_setting_overrides_it() {
    let mut app = app();
    let audio = add(&mut app, TrackKind::Audio);
    app.engine.session_mut().track_mut(audio).unwrap().mixer.record_arm = true;
    // Not monitored: HEARD. Monitored with no latency on its own path: HEARD as well.
    app.ui.monitor_armed = false;
    assert_eq!(reference(&app, audio), Some(Reference::Heard), "monitoring off");
    app.ui.monitor_armed = true;
    assert_eq!(reference(&app, audio), Some(Reference::Heard), "monitored, own path without latency");
    // The setting decides over `Auto`.
    app.engine.session_mut().track_mut(audio).unwrap().mixer.placement = Placement::Monitored;
    assert_eq!(reference(&app, audio), Some(Reference::Monitored), "set as monitored");
    app.engine.session_mut().track_mut(audio).unwrap().mixer.placement = Placement::Heard;
    assert_eq!(reference(&app, audio), Some(Reference::Heard), "set as heard");

    let inst = add(&mut app, TrackKind::Instrument);
    assert_eq!(reference(&app, inst), Some(Reference::Monitored), "an instrument track");
    app.engine.session_mut().track_mut(inst).unwrap().mixer.placement = Placement::Heard;
    assert_eq!(reference(&app, inst), Some(Reference::Heard), "an instrument track set as heard");

    let midi = add(&mut app, TrackKind::Midi);
    // Rule 3.1 as amended 2026-12-18: a MIDI track whose output is internal reaches no instrument
    // (MIDI tracks are not route sources and hold none): MONITORED, its notes at their delivery as
    // before. The setting decides over it.
    assert_eq!(reference(&app, midi), Some(Reference::Monitored), "a MIDI track with no external destination");
    app.engine.session_mut().track_mut(midi).unwrap().mixer.placement = Placement::Heard;
    assert_eq!(reference(&app, midi), Some(Reference::Heard), "a MIDI track with no external destination set as heard");
    app.engine.session_mut().track_mut(midi).unwrap().mixer.placement = Placement::Auto;
    app.engine.session_mut().track_mut(midi).unwrap().midi_output = transit_model::MidiOutput::External {
        port: transit_model::MidiOutPort { backend: "winmm".into(), name: "Synth Out".into(), ordinal: 0, id: String::new() },
        channel: Default::default(),
        offset_ms: 0.0,
    };
    assert_eq!(reference(&app, midi), Some(Reference::Heard), "a MIDI track with an external destination");
}

/// Rule 2.3: an input that is a hardware insert's return is SENT by route, whatever the setting
/// (control: the same track on another input is HEARD).
#[test]
fn a_return_path_is_sent_by_route() {
    let mut app = app();
    let audio = add(&mut app, TrackKind::Audio);
    let other = add(&mut app, TrackKind::Audio);
    app.engine.session_mut().track_mut(other).unwrap().mixer.inserts[0] = Some(transit_model::Insert::hardware("Out 3", "In 1"));
    app.engine.session_mut().track_mut(audio).unwrap().mixer.placement = Placement::Heard;
    assert_eq!(reference(&app, audio), Some(Reference::Sent));
    app.engine.session_mut().track_mut(audio).unwrap().mixer.input = transit_model::Route::Hardware("In 2".into());
    assert_eq!(reference(&app, audio), Some(Reference::Heard), "control: another input");
}

/// Rule 3.2's sentence names the tracks, one clause per way they differ, plural when several.
#[test]
fn the_related_tracks_sentence_names_the_tracks() {
    use transit_engine::take_placement::Reference::{Heard, Monitored, Sent};
    let n = |v: &[(&str, transit_engine::take_placement::Reference)]| v.iter().map(|(s, r)| ((*s).to_string(), *r)).collect::<Vec<_>>();
    assert_eq!(
        related_timing_text(&n(&[("Keys", Heard)]), &n(&[("Vox", Monitored)])).as_deref(),
        Some("Keys records as heard and Vox as monitored; set them alike if they record one performance.")
    );
    assert_eq!(
        related_timing_text(&n(&[("Keys", Heard), ("Lead", Heard), ("Pads", Monitored)]), &n(&[("Vox", Monitored), ("Gtr", Heard)])).as_deref(),
        Some(
            "Keys and Lead record as heard and Vox as monitored; Pads records as monitored and Gtr as heard; set them alike if they record one performance."
        )
    );
    assert_eq!(related_timing_text(&n(&[("Keys", Heard)]), &n(&[("Vox", Heard), ("Ret", Sent)])), None, "alike, or SENT: nothing");
    assert_eq!(related_timing_text(&[], &n(&[("Vox", Monitored)])), None, "no external MIDI track");
}
