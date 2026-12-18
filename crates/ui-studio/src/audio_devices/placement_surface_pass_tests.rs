//! ADR 0073 rule 3.1 through a recording pass (the test seam turns the surface on; it is off in
//! every product build): the badge equals the reference the pass latched at its preparation; a
//! change of the setting during the pass shows only once the pass is over (it applies to the next).
//! The rig is the scripted native ASIO driver (48 kHz, 256-frame blocks), as
//! `heard_midi_placement_tests` drives it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use transit_audio_backend as ab;
use transit_model::TrackId;

fn new_track(t: &mut T, kind: &str, name: &str) -> TrackId {
    TrackId(t.app.run("track.new", json!({"kind": kind, "name": name})).unwrap()["tracks"][0].as_u64().unwrap())
}

fn badge(t: &T, track: TrackId) -> Option<&'static str> {
    let s = t.app.engine.session();
    crate::placement_surface::badge(&t.app, s.track(track).unwrap()).map(crate::placement_surface::letter)
}

#[test]
fn the_badge_equals_the_latched_reference() {
    let driver = scarlett_driver();
    let again = driver.clone();
    let mut t = asio_rig(&driver, move |session, cfg| transit_playback::Player::open_fake_native_asio(session, cfg, &again).unwrap());
    t.app.placement.test_apply = Some(true);
    let dir = transit_test_support::TestDir::new("placement-surface-pass");
    let _ = std::fs::remove_dir_all(&dir);
    t.app.autosave_dir = Some(dir.join("Autosave"));
    let take = new_track(&mut t, "audio", "Take");
    t.app.run("mix.record_arm", json!({"tracks": [take.0], "value": true})).unwrap();
    let pump = |t: &mut T| {
        std::thread::scope(|s| {
            s.spawn(|| {
                let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
                let data = [0.0f32; 512];
                assert!(driver.pump_capture(256, ab::Stamp::INVALID, format, &mut ab::fake::SliceSource { data: &data, channels: 2 }));
                let mut out = [0.0f32; 512];
                driver.pump_render(256, ab::Stamp::INVALID, &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
            })
            .join()
            .unwrap();
        });
        t.frames(1);
    };
    for _ in 0..10 {
        pump(&mut t);
    }
    assert_eq!(badge(&t, take), Some("H"), "before the pass: what it would latch");
    t.app.run("transport.record", json!({})).unwrap();
    transit_rt::testing::stall::until("the pass records", || {
        pump(&mut t);
        matches!(t.app.lifecycle.phase, crate::host::lifecycle::TransportPhase::Recording { .. })
    });
    assert_eq!(t.app.latched_reference(take), Some(Some(transit_engine::take_placement::Reference::Heard)), "latched as heard");
    t.app.run("mix.placement", json!({"track": take.0, "value": "monitored"})).unwrap();
    pump(&mut t);
    assert_eq!(badge(&t, take), Some("H"), "during the pass: the latched reference, not the new setting");
    t.app.run("transport.stop", json!({})).unwrap();
    for _ in 0..15 {
        pump(&mut t);
    }
    assert_eq!(badge(&t, take), Some("M"), "after the pass: the setting, for the next");
}

/// The related-tracks notices said by one pass with the switch `apply`: Keys (a MIDI track to an
/// external port, as heard under Auto) and Take (an audio track on the device input, set to
/// `take_setting`) armed together. Returns (track name, text) of each RELATED_TIMING event.
fn related(tag: &str, apply: bool, take_setting: &str) -> Vec<(String, String)> {
    let driver = scarlett_driver();
    let again = driver.clone();
    let mut t = asio_rig(&driver, move |session, cfg| transit_playback::Player::open_fake_native_asio(session, cfg, &again).unwrap());
    t.app.placement.test_apply = Some(apply);
    let dir = transit_test_support::TestDir::new(&format!("placement-related-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    t.app.autosave_dir = Some(dir.join("Autosave"));
    let keys = new_track(&mut t, "midi", "Keys");
    t.app
        .run("midi.output", json!({"track": keys.0, "port": {"backend": "fake", "name": "Synth OUT", "ordinal": 0, "id": ""}, "channel": 1}))
        .unwrap();
    let take = new_track(&mut t, "audio", "Take");
    t.app.run("mix.placement", json!({"track": take.0, "value": take_setting})).unwrap();
    t.app.run("mix.record_arm", json!({"tracks": [keys.0, take.0], "value": true})).unwrap();
    let pump = |t: &mut T| {
        std::thread::scope(|s| {
            s.spawn(|| {
                let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
                let data = [0.0f32; 512];
                assert!(driver.pump_capture(256, ab::Stamp::INVALID, format, &mut ab::fake::SliceSource { data: &data, channels: 2 }));
                let mut out = [0.0f32; 512];
                driver.pump_render(256, ab::Stamp::INVALID, &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
            })
            .join()
            .unwrap();
        });
        t.frames(1);
    };
    for _ in 0..10 {
        pump(&mut t);
    }
    t.app.run("transport.record", json!({})).unwrap();
    transit_rt::testing::stall::until("the pass records", || {
        pump(&mut t);
        matches!(t.app.lifecycle.phase, crate::host::lifecycle::TransportPhase::Recording { .. })
    });
    t.app.run("transport.stop", json!({})).unwrap();
    for _ in 0..15 {
        pump(&mut t);
    }
    let class = transit_engine::recording_notice::RELATED_TIMING.id;
    t.app
        .engine
        .notices()
        .events()
        .filter(|e| e.class.id == class)
        .map(|e| {
            let name = match &e.subject {
                transit_engine::notice::Subject::Track { name, .. } => name.clone(),
                other => format!("{other:?}"),
            };
            (name, e.reason.clone())
        })
        .collect()
}

/// Rule 3.2: Keys records as heard and Take, set by hand, as monitored: one notice for the pass,
/// on both tracks, naming them. Alike (Take as heard): nothing. Control: the switch off: nothing.
#[test]
fn related_tracks_that_differ_are_announced() {
    let text = "Keys records as heard and Take as monitored; set them alike if they record one performance.".to_string();
    assert_eq!(related("differ", true, "monitored"), vec![("Keys".to_string(), text.clone()), ("Take".to_string(), text)]);
    assert_eq!(related("alike", true, "heard"), Vec::new(), "alike: nothing said");
    assert_eq!(related("off", false, "monitored"), Vec::new(), "control: the switch off says nothing");
}
