//! ADR 0043 slice 1: a nonempty restored sync configuration, one that names the button device itself
//! as the source, follows nothing (installment 1e activates output only: the input request is
//! unavailable), its output is effective but served only when connected, and the MIDI transport
//! buttons behave exactly as with no configuration.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Services, StudioApp};
use serde_json::json;

fn app(midi_sync: serde_json::Value) -> StudioApp {
    let engine = transit_engine::Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    app.ui.midi_sync = serde_json::from_value(midi_sync).unwrap();
    for _ in 0..3 {
        step(&mut app);
    }
    app
}

/// One audio block, then the host step.
fn step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
}

/// A transport message from the button device.
fn button(bytes: &[u8], seq: u64) -> transit_playback::ButtonEvent {
    let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: bytes.len() as u8, host_arrival_ns: seq, seq };
    raw.bytes[..bytes.len()].copy_from_slice(bytes);
    transit_playback::ButtonEvent { device: "Controller".into(), generation: 1, raw }
}

/// What the user sees after each step of a button script: playing, a pending Play, the retained
/// position, the cursor, the position, the status line.
fn script(app: &mut StudioApp) -> Vec<(bool, bool, i64, i64, i64, String)> {
    let messages: [&[u8]; 6] = [&[0xfb], &[0xf2, 0x10, 0x00], &[0xfc], &[0xfa], &[0xf2, 0x00, 0x01], &[0xfc]];
    let mut seen = Vec::new();
    for (seq, bytes) in messages.into_iter().enumerate() {
        app.dispatch_midi_buttons(vec![button(bytes, seq as u64 + 1)]);
        for _ in 0..4 {
            step(app);
            seen.push((app.is_playing(), app.play_pending(), app.retained(), app.cursor(), app.engine.transport.position, app.status.to_string()));
        }
    }
    seen
}

#[test]
fn a_restored_sync_configuration_follows_nothing_and_changes_no_button_behavior() {
    let port = |name: &str| json!({"backend": "winmm", "name": name, "ordinal": 0, "id": ""});
    let configured = json!({
        "inputs": [{"port": port("Controller"), "mode": "transport", "input_delay_ms": 3.0},
                   {"port": port("Other"), "mode": "off", "input_delay_ms": -4.0}],
        "outputs": [{"port": port("Controller"), "clock": true, "transport": true, "song_position": true, "idle_clock": true, "output_delay_ms": 2.0}],
    });
    let mut restored = app(configured);
    // The one requested source is the button device itself (an ambiguous file would request none).
    assert_eq!(restored.ui.midi_sync.requested_source().map(|i| i.port.name.as_str()), Some("Controller"));
    let controller = transit_model::midi_sync::SyncPort { backend: "winmm".into(), name: "Controller".into(), ..Default::default() };
    assert!(restored.ui.midi_sync.effective_source().is_none(), "no stored following: nothing is followed (state off)");
    // Output activation (installment 1e) and clock output (slice 2): the stored Transport, Song
    // Position, Clock and Idle clock act; the device-free Player has no MIDI port connected, so
    // nothing is served.
    let effective = restored.ui.midi_sync.effective_output(&controller);
    assert_eq!((effective.transport, effective.song_position, effective.clock, effective.idle_clock), (true, true, true, true));
    let world = restored.sync_world();
    assert_eq!(restored.served_sync_outputs(&world).map(|served| served.len()), Some(0), "a port that is not connected is never served");
    let mut plain = app(json!({}));
    let (with, without) = (script(&mut restored), script(&mut plain));
    assert!(with.iter().any(|s| s.0) && with.iter().any(|s| !s.0), "the script plays and stops: {with:?}");
    assert_eq!(with, without, "the buttons behave as without a sync configuration");
}
