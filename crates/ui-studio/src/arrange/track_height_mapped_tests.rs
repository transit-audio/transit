//! Mute, Solo, Arm and the transport from a mapped controller while a height edge is dragged (ADR
//! 0044, amendment of 2026-12-22): the action happens and the drag goes on to its release.

use super::*;
use crate::midi_record_tests::{LATCH, off, on, pass};
use transit_model::{Mapping, MidiSource, SourceKind, TransportControl};

impl Rig {
    /// What a controller sends, through the MIDI transport path.
    fn send(&mut self, messages: &[&[u8]]) {
        let stamp = (self.time * 1e9) as u64;
        let events = messages.iter().map(|m| {
            let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: m.len() as u8, host_arrival_ns: stamp, seq: stamp };
            raw.bytes[..m.len()].copy_from_slice(m);
            transit_playback::ButtonEvent { device: "Controller".into(), generation: 1, raw }
        });
        let events = events.collect();
        self.app.dispatch_midi_buttons(events);
    }

    /// Maps controller button `cc` to `control`, presses it and lets it go.
    fn button(&mut self, control: TransportControl, cc: u8) {
        let source = MidiSource { port: "Controller".into(), channel: None, kind: SourceKind::Cc, number: cc };
        self.app.ui.midi_transport.entry("Controller".into()).or_default().set(Mapping::new(source, control.target())).unwrap();
        self.send(&[&[0xb0, cc, 127], &[0xb0, cc, 0]]);
    }

    /// One frame of the drag that began at `p`, the pointer `dy` below it.
    fn drag_to(&mut self, i: usize, p: Pos2, dy: f32, what: &str) {
        self.frame(vec![Event::PointerMoved(p + vec2(0.0, dy))], Modifiers::NONE, true);
        self.going(what);
        assert_eq!(self.row(i).height, 46.0 + dy, "{what}: the row follows the pointer");
    }

    /// Releases at `dy`: the exact height is committed once, as the newest undo step.
    fn drop_at(&mut self, i: usize, p: Pos2, dy: f32, what: &str) {
        let steps = self.app.engine.undo_history().len();
        self.release(p + vec2(0.0, dy), Modifiers::NONE);
        assert_eq!((self.commits(), self.stored(i).points()), (1, 46.0 + dy), "{what}");
        assert_eq!(self.app.engine.undo_history().len(), steps + 1, "{what}: one step");
    }
}

/// Mute, Solo and Record Arm from a mapped button, on the dragged track and on another.
///
/// Expected failure before the fix: the press commits the preview and ends the drag.
#[test]
fn a_mapped_mute_solo_or_arm_leaves_a_height_drag_alone() {
    for control in ["mute", "solo", "arm"] {
        for track in [0, 1] {
            let what = format!("{control} on track {track}");
            let mut r = Rig::new(&[TrackHeight::Small, TrackHeight::Small]);
            let source = json!({"port": "KeyStep", "channel": 1, "kind": "cc", "number": 74});
            let target = format!("track:{}:{control}", r.ids[track].0);
            r.app.run("midi.map", json!({"source": source, "target": target})).unwrap();
            r.frame(vec![], Modifiers::NONE, true);
            assert_eq!(r.app.midi_learn.resolved_len(), 1);
            let lit = |r: &Rig| {
                let m = &r.app.engine.session().track(r.ids[track]).unwrap().mixer;
                match control {
                    "mute" => m.mute,
                    "solo" => m.solo,
                    _ => m.record_arm,
                }
            };
            let p = r.press(0, Modifiers::NONE);
            r.drag_to(0, p, 20.0, &what);
            r.app.midi_learn_apply((0, vec![transit_playback::MapMsg::Press { epoch: 0, index: 0, set: None }]), r.time);
            assert!(lit(&r), "{what}: the button works");
            r.going(&what);
            r.drag_to(0, p, 54.0, &what);
            r.drop_at(0, p, 54.0, &what);
            r.app.run("edit.undo", json!({})).unwrap();
            assert_eq!((r.stored(0), lit(&r)), (TrackHeight::Small, true), "{what}: one Undo takes the height only");
        }
    }
}

/// Return to Zero, Play, Cycle, Locate and Stop from a controller, one after the other, during one
/// drag.
///
/// Expected failure before the fix: Return to Zero commits the preview and ends the drag.
#[test]
fn mapped_transport_buttons_leave_a_height_drag_alone() {
    let mut r = Rig::new(&[TrackHeight::Small]);
    r.app.run("transport.locate", json!({"at": 96_000})).unwrap();
    let p = r.press(0, Modifiers::NONE);
    r.drag_to(0, p, 10.0, "before");
    r.button(TransportControl::ReturnToZero, 20);
    assert_eq!(r.app.cursor(), 0);
    r.drag_to(0, p, 20.0, "Return to Zero");
    r.button(TransportControl::Play, 21);
    assert!(r.app.is_playing());
    r.drag_to(0, p, 30.0, "Play");
    let cycle = r.app.engine.session().edit.loop_playback;
    r.button(TransportControl::Cycle, 22);
    assert_ne!(r.app.engine.session().edit.loop_playback, cycle);
    r.drag_to(0, p, 34.0, "Cycle");
    // Song Position: 4 sixteenths, a beat at 120 bpm and 48 kHz.
    r.send(&[&[0xf2, 4, 0]]);
    assert_eq!(r.app.engine.session().edit.playhead, 24_000);
    r.drag_to(0, p, 40.0, "Locate");
    r.button(TransportControl::Stop, 23);
    assert!(!r.app.is_playing());
    r.drag_to(0, p, 54.0, "Stop");
    r.drop_at(0, p, 54.0, "the release");
    r.app.run("edit.undo", json!({})).unwrap();
    assert_eq!(r.stored(0), TrackHeight::Small);
    assert_ne!(r.app.engine.session().edit.loop_playback, cycle, "one Undo takes the height only");
}

/// The view pages after the playhead that a mapped Play started: that is no command of the user's
/// and leaves the drag alone too.
///
/// Expected failure before the fix: as above; with only the transport commands let through, the
/// page's `view.scroll` ends the drag.
#[test]
fn paging_after_the_playhead_leaves_a_height_drag_alone() {
    let mut r = Rig::new(&[TrackHeight::Small]);
    let scroll = |r: &Rig| r.app.engine.session().edit.zoom.scroll;
    r.app.set_cursor(100_000_000, None);
    r.frame(vec![], Modifiers::NONE, true);
    let p = r.press(0, Modifiers::NONE);
    let before = scroll(&r);
    r.button(TransportControl::Play, 21);
    r.drag_to(0, p, 30.0, "Play");
    r.drag_to(0, p, 54.0, "playing");
    assert_ne!(scroll(&r), before, "the view paged to the playhead");
    r.button(TransportControl::Stop, 23);
    r.drop_at(0, p, 54.0, "the release");
}

/// Record and Stop from a mapped button with a Player: recording starts during the drag and ends
/// during it.
///
/// Expected failure before the fix: Record commits the preview and ends the drag.
#[test]
fn a_mapped_record_starts_and_stops_during_a_height_drag() {
    let mut r = Rig::new(&[]);
    let player = transit_playback::Player::prepare_device_free(r.app.engine.session_arc()).unwrap();
    r.app = StudioApp::new(transit_engine::Engine::default(), Some(player), crate::Services::default());
    r.app.ui.show_mixer = false;
    r.app.ui.show_devices = false;
    r.app.ui.count_in = false;
    r.midi_track();
    let p = r.press(0, Modifiers::NONE);
    r.drag_to(0, p, 10.0, "before");
    r.button(TransportControl::Record, 24);
    assert!(r.app.record_engaged(), "{}", r.app.status);
    r.going("Record");
    // timing: a fixed number of device-free blocks; the drag moves on in each.
    for k in 0..10 {
        r.app.player.as_ref().unwrap().step_device_free();
        r.drag_to(0, p, 11.0 + k as f32, "recording");
    }
    assert!(r.app.record_engaged(), "{}", r.app.status);
    r.button(TransportControl::Stop, 23);
    r.going("Stop");
    // timing: a stall bound on device-free blocks; the end of the pass is required below.
    for _ in 0..40 {
        if !r.app.record_engaged() && !r.app.midi_stop_pending() {
            break;
        }
        r.app.player.as_ref().unwrap().step_device_free();
        r.drag_to(0, p, 30.0, "stopping");
    }
    assert!(!r.app.record_engaged(), "{}", r.app.status);
    r.drag_to(0, p, 54.0, "stopped");
    r.drop_at(0, p, 54.0, "the release");
    r.app.run("edit.undo", json!({})).unwrap();
    assert_eq!(r.stored(0), TrackHeight::Small);
}

/// The take a mapped Record places at its punch-out (it selects its clip) leaves the drag alone, on
/// the recorded track and on another. The take and the height are two undo steps: the first Undo
/// takes the height and leaves the take.
///
/// Expected failure before the fix: as above; with only the transport commands let through, the
/// placed take's `edit.select` ends the drag.
#[test]
fn a_take_placed_during_a_height_drag_is_a_step_of_its_own() {
    for dragged in [0, 1] {
        let what = format!("dragging track {dragged}");
        let mut r = Rig::new(&[TrackHeight::Small]);
        r.midi_track();
        let track = r.ids[1];
        let clips = |r: &Rig| r.app.engine.session().track(track).unwrap().clips().len();
        let p = r.press(dragged, Modifiers::NONE);
        r.drag_to(dragged, p, 20.0, &what);
        // A finished device capture stands in for what was played.
        r.app.record_start = 0;
        crate::host::testing::set_guard_recording(&mut r.app, true);
        r.app.start_play(24_000, None, None);
        r.app.finished_test_midi = Some(pass(track, Some(0), vec![on(LATCH, track, 60), off(LATCH + 12_000, track, 60)]));
        r.button(TransportControl::Record, 24);
        assert_eq!(clips(&r), 1, "{what}: the take is placed: {}", r.app.status);
        r.going(&what);
        r.button(TransportControl::Stop, 23);
        r.drag_to(dragged, p, 54.0, &what);
        r.drop_at(dragged, p, 54.0, &what);
        r.app.run("edit.undo", json!({})).unwrap();
        assert_eq!((r.stored(dragged), clips(&r)), (TrackHeight::Small, 1), "{what}: the first Undo takes the height only");
        r.app.run("edit.undo", json!({})).unwrap();
        assert_eq!(clips(&r), 0, "{what}: the next takes the take");
    }
}

impl Rig {
    /// A record-enabled MIDI track after the others.
    fn midi_track(&mut self) {
        let v = self.app.run("track.new", json!({"kind": "midi"})).unwrap();
        let id = TrackId(v["tracks"][0].as_u64().unwrap());
        self.app.run("mix.record_arm", json!({"tracks": [id.0], "value": true})).unwrap();
        self.ids.push(id);
        self.frame(vec![], Modifiers::NONE, true);
        self.frame(vec![], Modifiers::NONE, true);
        assert_eq!(self.stored(self.ids.len() - 1), TrackHeight::Small);
    }
}
