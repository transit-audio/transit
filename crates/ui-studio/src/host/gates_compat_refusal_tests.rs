//! S2d's activation rule for a refused compatibility start (`pass_guards=false`), in the lifecycle:
//! the refusal of the newest start ends the pass through the reducer's own cleanup (finalized once,
//! its record-off submitted and tracked, the destination by section 4), and section 3's invariants
//! hold after every admission and step (the helpers of `gates_tests.rs`). The traces a user sees,
//! pinned to the base, are `compat_play_refusal_tests.rs`.
use super::*;

/// The timeline's last position (`transit_time::MAX_POSITION`).
const LAST: i64 = 1 << 40;

fn clips(app: &StudioApp) -> usize {
    app.engine.session().tracks.iter().map(|t| t.clips().len()).sum()
}

/// While recording, Play Edit over an empty selection at the last position: the audio thread
/// refuses it; its receipt ends the pass (Playing: playback goes on), the take placed and the
/// record-off tracked until its receipt. The user's Stop then parks with no second finalization.
#[test]
fn the_newest_starts_refusal_ends_a_recording_pass_once() {
    let (mut app, _dir) = recording();
    let t = app.engine.session().tracks[0].id;
    let latch = player(&app).midi_recording_latch().unwrap().output_frame;
    player(&app).inject_midi_capture(transit_playback::midi_capture::CapturedEvent {
        frame: latch + 100,
        track: t,
        channel: 0,
        message: transit_mix::Message::NoteOn { key: 60, velocity: 100, id: transit_mix::NoteId::NONE },
        approximate: false,
    });
    steps(&mut app, 4);
    cmd(&mut app, "edit.select", json!({"start": LAST, "end": LAST})).unwrap();
    assert_eq!(cmd(&mut app, "transport.play_selection", json!({})).unwrap()["transport"], "submitted");
    assert!(matches!(app.lifecycle.phase, TransportPhase::Recording { .. }), "the compatibility start keeps the pass");
    assert!(app.admission.play_slot.is_some());
    until(&mut app, 4, |a| !matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    assert_eq!(app.lifecycle.phase, TransportPhase::Playing, "by 4: playback observed");
    assert!(app.admission.play_slot.is_none(), "the presentation slot is cleared");
    assert!(app.lifecycle.requests.tracked().record_off, "the record-off submitted and tracked");
    assert!(app.take_plan.is_none() && !app.take_resources(), "finalized");
    assert_eq!(clips(&app), 1, "the take placed");
    until(&mut app, 4, |a| !a.lifecycle.requests.tracked().record_off);
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    assert_eq!(app.lifecycle.phase, park());
    assert!(!app.lifecycle.requests.tracked().record_off, "the Stop finalizes nothing more");
    until(&mut app, 4, |a| a.lifecycle.phase == TransportPhase::Stopped);
    assert_eq!((clips(&app), app.status.as_str()), (1, "Stopped"));
}

/// The refusal reaches the host (a host step with no audio block) before the audio side takes the
/// stopped Record: the pass ends Stopped (by 4: no member outstanding, no playback), its
/// finalization's record-off cancelling the record start, so the Record is still tracked but cannot
/// execute (the invariants check it) until its own refusal retires it; nothing ever plays.
#[test]
fn the_newest_starts_refusal_before_the_record_is_taken_ends_stopped() {
    let (mut app, _dir) = armed();
    steps(&mut app, 3);
    cmd(&mut app, "transport.record", json!({})).unwrap();
    cmd(&mut app, "track.new", json!({"kind": "audio"})).unwrap();
    assert_eq!(cmd(&mut app, "transport.play", json!({"from": 96_000})).unwrap()["transport"], "submitted");
    cmd(&mut app, "options.low_latency", json!({"value": true})).unwrap();
    assert!(matches!(app.lifecycle.phase, TransportPhase::RecordPending { .. }), "{:?}", app.lifecycle.phase);
    host_only(&mut app);
    assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
    let tracked = app.lifecycle.requests.tracked();
    assert!(tracked.record && tracked.record_off && tracked.starts == 0, "{tracked:?}");
    assert!(!app.lifecycle.requests.executable_record(), "the record-off cancelled the record start");
    assert!(app.take_plan.is_none() && !app.take_resources(), "finalized");
    until(&mut app, 4, |a| a.lifecycle.requests.tracked().none());
    assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
    assert_eq!(app.status, "Recording was canceled before it could start.");
    steps(&mut app, 4);
    assert!(!app.is_playing() && app.lifecycle.phase == TransportPhase::Stopped);
}
