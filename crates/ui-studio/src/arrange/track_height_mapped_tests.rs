//! Mute, Solo, Arm and the transport from a mapped controller while a height edge is dragged (ADR
//! 0044, amendment of 2026-12-22): the action happens and the drag goes on to its release.

use super::*;
use crate::midi_record_tests::{LATCH, off, on, pass, record_counted};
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

    /// One request on the control channel, answered in a frame of the drag that began at `p`.
    fn request(&mut self, p: Pos2, dy: f32, method: &str, params: serde_json::Value) -> serde_json::Value {
        let (tx, rx) = std::sync::mpsc::channel();
        self.app.control_rx = Some(rx);
        let (request, reply) = crate::ControlRequest::new(method, params);
        tx.send(request).unwrap();
        self.frame(vec![Event::PointerMoved(p + vec2(0.0, dy))], Modifiers::NONE, true);
        reply.try_recv().unwrap()
    }

    /// A range selected between a marker at 24,000 and one at 96,000.
    fn select_a_range_between_markers(&mut self) {
        for at in [24_000, 96_000] {
            self.app.run("markers.add", json!({"at": at})).unwrap();
        }
        let track = self.ids[0].0;
        self.app.run("edit.select", json!({"tracks": [track], "start": 48_000, "end": 72_000})).unwrap();
        assert_eq!(self.app.engine.session().edit.selection, transit_time::Range::new(48_000, 72_000));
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

/// Pan, a send and a rack macro from a mapped knob, as the fader's
/// (`a_learned_fader_move_leaves_a_height_drag_alone`).
///
/// Negative control: the control's command taken out of `value_change`: the first move commits the
/// preview and ends the drag.
#[test]
fn a_mapped_pan_send_or_macro_leaves_a_height_drag_alone() {
    for control in ["pan", "send:0", "macro:1"] {
        let mut r = Rig::new(&[TrackHeight::Small]);
        let mut target = r.ids[0];
        if control == "send:0" {
            r.app.new_fx_channel(Some(target), 0.0).unwrap();
        } else if control == "macro:1" {
            let v = r.app.run("track.new", json!({"kind": "instrument"})).unwrap();
            target = r.app.group_into_rack(&[TrackId(v["tracks"][0].as_u64().unwrap())]).unwrap();
        }
        r.app.ui.show_mixer = false;
        r.app.ui.show_devices = false;
        let source = json!({"port": "KeyStep", "channel": 1, "kind": "cc", "number": 74});
        r.app.run("midi.map", json!({"source": source, "target": format!("track:{}:{control}", target.0), "mode": "jump"})).unwrap();
        r.frame(vec![], Modifiers::NONE, true);
        r.frame(vec![], Modifiers::NONE, true);
        assert_eq!(r.app.midi_learn.resolved_len(), 1, "{control}");
        let value = |r: &Rig| {
            let t = r.app.engine.session().track(target).unwrap();
            match control {
                "pan" => crate::mixer::balance_of(&t.mixer.pan),
                "send:0" => t.mixer.sends[0].as_ref().unwrap().level_db,
                _ => t.rack.as_ref().unwrap().macros[0].value,
            }
        };
        let p = r.press(0, Modifiers::NONE);
        r.drag_to(0, p, 20.0, control);
        let mut last = value(&r);
        for (seq, knob, dy) in [(1, 0.3, 30.0), (2, 0.6, 54.0)] {
            let msg = transit_playback::MapMsg::Move { epoch: 0, index: 0, value: knob, seq };
            r.app.midi_learn_apply((0, vec![msg]), r.time);
            assert_ne!(value(&r), last, "{control}: it follows the knob: {}", r.app.status);
            last = value(&r);
            r.going(control);
            r.drag_to(0, p, dy, control);
        }
        r.drop_at(0, p, 54.0, control);
        r.app.run("edit.undo", json!({})).unwrap();
        assert_eq!((r.stored(0), value(&r)), (TrackHeight::Small, last), "{control}: one Undo takes the height only");
    }
}

/// Pause from a mapped button, Fast Forward and Rewind from a machine-control message.
///
/// Negative control: `transport.` taken out of `performance`: Play commits the preview and ends the
/// drag.
#[test]
fn pause_fast_forward_and_rewind_leave_a_height_drag_alone() {
    let mut r = Rig::new(&[TrackHeight::Small]);
    let p = r.press(0, Modifiers::NONE);
    r.drag_to(0, p, 10.0, "before");
    r.button(TransportControl::Play, 21);
    assert!(r.app.is_playing());
    r.drag_to(0, p, 20.0, "Play");
    r.button(TransportControl::Pause, 25);
    assert!(!r.app.is_playing());
    r.drag_to(0, p, 30.0, "Pause");
    let playhead = |r: &Rig| r.app.engine.session().edit.playhead;
    let before = playhead(&r);
    r.send(&[&[0xf0, 0x7f, 0x7f, 6, 4, 0xf7]]);
    let ahead = playhead(&r);
    assert!(ahead > before, "a second ahead: {before} to {ahead}");
    r.drag_to(0, p, 40.0, "Fast Forward");
    r.send(&[&[0xf0, 0x7f, 0x7f, 6, 5, 0xf7]]);
    assert_eq!(playhead(&r), ahead - 48_000);
    r.drag_to(0, p, 54.0, "Rewind");
    r.drop_at(0, p, 54.0, "the release");
}

/// What still ends the drag: the automation mode, and zoom and scroll by the user. The height is
/// committed once, before the command.
///
/// Negative control: the command added to `performance`: the drag goes on.
#[test]
fn the_automation_mode_and_the_users_zoom_and_scroll_commit_a_height_drag_first() {
    for command in ["mix.automation_mode", "view.zoom_in", "view.zoom_by", "view.scroll"] {
        let mut r = Rig::new(&[TrackHeight::Small]);
        let p = r.press(0, Modifiers::NONE);
        r.drag_to(0, p, 54.0, command);
        let view = |r: &Rig| (r.app.engine.session().edit.zoom.samples_per_px, r.app.engine.session().edit.zoom.scroll);
        let before = view(&r);
        let params = match command {
            "mix.automation_mode" => json!({"tracks": [r.ids[0].0], "mode": "latch"}),
            "view.zoom_by" => json!({"factor": 2.0, "x": 100.0}),
            "view.scroll" => json!({"by_px": 100.0}),
            _ => json!({}),
        };
        r.app.run(command, params).unwrap();
        assert!(r.app.arrange.height_gesture.is_none(), "{command}: the drag ended");
        assert_eq!((r.commits(), r.stored(0).points()), (1, 100.0), "{command}");
        if command == "mix.automation_mode" {
            let journal = &r.app.engine.journal;
            let i = journal.iter().position(|(id, _)| id == "track.height").unwrap();
            assert_eq!(journal[i + 1].0, command, "the height first");
        } else {
            assert_ne!(view(&r), before, "{command}: it ran");
        }
        r.release(p + vec2(0.0, 80.0), Modifiers::NONE);
        assert_eq!((r.commits(), r.stored(0).points()), (1, 100.0), "{command}: the release adds nothing");
    }
}

/// A take whose count-in pickups start before the view's left edge scrolls the view back to them
/// (#707). That is no command of the user's: the drag goes on.
///
/// Negative control: `scroll_back_to` through `execute_ui`: its `view.scroll` ends the drag.
#[test]
fn the_view_showing_a_takes_pickups_leaves_a_height_drag_alone() {
    let mut r = Rig::new(&[TrackHeight::Small]);
    r.midi_track();
    let t = r.ids[1];
    r.app.run("view.scroll", json!({"to": 90_000})).unwrap();
    r.frame(vec![], Modifiers::NONE, true);
    let scroll = |r: &Rig| r.app.engine.session().edit.zoom.scroll;
    assert_eq!(scroll(&r), 90_000);
    let p = r.press(0, Modifiers::NONE);
    r.drag_to(0, p, 20.0, "before");
    // Recorded from 96,000 after a one-beat count-in with a key pressed in it.
    let events = vec![on(500, t, 48), off(900, t, 48), on(LATCH + 12_000, t, 60), off(LATCH + 24_000, t, 60)];
    record_counted(&mut r.app, 96_000, 24_000, None, 192_000, pass(t, Some(96_000), events));
    assert_eq!(r.app.engine.session().track(t).unwrap().clips()[0].start, 72_000, "the clip starts with the count-in");
    assert_eq!(scroll(&r), 72_000, "the view shows it");
    r.going("the scroll back");
    r.drag_to(0, p, 54.0, "after");
    r.drop_at(0, p, 54.0, "the release");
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

/// A script that asks for state while a height edge is dragged only reads: the drag goes on. The
/// MIDI sync state is asked for by its own method and as a command, the preview's as a command.
///
/// Expected failure before the fix: the first request commits the preview and ends the drag.
#[test]
fn a_control_channel_query_leaves_a_height_drag_alone() {
    for (method, params, key) in [
        ("midi.sync", json!({}), "outputs"),
        ("engine.execute", json!({"command": "midi.sync", "params": {}}), "outputs"),
        ("engine.execute", json!({"command": "preview.status", "params": {}}), "state"),
    ] {
        let what = format!("{method} {params}");
        let mut r = Rig::new(&[TrackHeight::Small]);
        let p = r.press(0, Modifiers::NONE);
        r.drag_to(0, p, 20.0, &what);
        let reply = r.request(p, 30.0, method, params);
        assert!(reply["ok"] == true && reply["result"].get(key).is_some(), "{what}: {reply}");
        r.going(&what);
        r.drag_to(0, p, 54.0, &what);
        r.drop_at(0, p, 54.0, &what);
    }
}

/// Commands outside `transport.` that only play or silence, from the control channel: the drag goes
/// on, and the selected range, the selected tracks and the zoom stay as they were. It runs every
/// command of the list, so one that changes the selection cannot join it. Without an audio device
/// `preview.play` is refused; what it does to the drag is the same.
///
/// Expected failure before the fix: Play Timeline commits the preview and ends the drag.
/// Negative control: `markers.next` put in the list: the selection changes.
#[test]
fn playback_commands_outside_the_transport_leave_a_height_drag_and_the_selection_alone() {
    for command in PLAYBACK {
        let mut r = Rig::new(&[TrackHeight::Small]);
        r.select_a_range_between_markers();
        let kept = |r: &Rig| {
            let e = &r.app.engine.session().edit;
            json!([e.selection, e.timeline_selection, e.selected_tracks, e.selected_clips, e.zoom])
        };
        let before = kept(&r);
        let p = r.press(0, Modifiers::NONE);
        r.drag_to(0, p, 20.0, command);
        let reply = r.request(p, 30.0, "engine.execute", json!({"command": command, "params": {"path": "a.wav"}}));
        assert_eq!(reply["ok"], command != "preview.play", "{command}: {reply}");
        assert_eq!(kept(&r), before, "{command}: the selection and the view stay");
        assert_eq!(r.app.is_playing(), command == "edit.play_timeline", "{command}");
        r.going(command);
        r.drag_to(0, p, 54.0, command);
        r.drop_at(0, p, 54.0, command);
    }
}

/// Going to a marker replaces the selection, so it commits the height first, as any selection does.
///
/// Negative control: the commands taken for playback ones: the drag goes on.
#[test]
fn going_to_a_marker_commits_a_height_drag_first() {
    for (command, at) in [("markers.next", 96_000), ("markers.previous", 24_000), ("markers.recall", 24_000)] {
        let mut r = Rig::new(&[TrackHeight::Small]);
        r.select_a_range_between_markers();
        let p = r.press(0, Modifiers::NONE);
        r.drag_to(0, p, 20.0, command);
        let params = if command == "markers.recall" { json!({"number": 1}) } else { json!({}) };
        let reply = r.request(p, 30.0, "engine.execute", json!({"command": command, "params": params}));
        assert_eq!(reply["ok"], true, "{command}: {reply}");
        assert_eq!(r.app.engine.session().edit.selection, transit_time::Range::point(at), "{command}: the range is gone");
        assert!(r.app.arrange.height_gesture.is_none(), "{command}: the drag ended");
        assert_eq!(r.commits(), 1, "{command}: the height first");
    }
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
