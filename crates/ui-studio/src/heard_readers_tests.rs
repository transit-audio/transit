//! ADR 0072 installment H2: while playing, the playhead, its paging, the position readouts, a
//! control's automation value and its lane marker, and every command at the playhead read the
//! heard position; every other reader keeps the render position (section 3, rules 2.12 to 2.14).
//!
//! The rig is the device-free Player playing, with a scripted heard record
//! (`Player::script_heard_for_test`): the render position is wherever the Player's transport is,
//! in bar 2, and the heard position is [`HEARD`], in bar 1, about 76 ms of plug-in latency plus
//! the output delay behind it, as with a latent instrument. Each drawing test runs at 1.0, 1.5 and
//! 2.0 pixels per point.
//!
//! Base failure of every heard assertion: on the base each site reads `engine.transport.position`
//! or `StudioApp::position`, the render position. Negative control of the file: `heard_position`
//! returning `self.position()` (the render position) fails every heard assertion, and no
//! render-position assertion.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::automation::Lane;
use crate::{Services, StudioApp};
use serde_json::json;
use transit_model::{ChannelFormat, Clip, ClipId, Session, TrackId, TrackKind};
use transit_playback::heard::{HeardPublication, HeardRecord};
use transit_playback::timeline_map::Position;
use transit_time::{Range, Samples};

const PPPS: [f32; 3] = [1.0, 1.5, 2.0];
/// Session samples per bar at 120 BPM, 4/4, 48 kHz.
const BAR: Samples = 96_000;
/// The scripted heard position: bar 1, 3,760 ticks (25 samples a tick at 120 BPM), whose sixteenth
/// (3,600) is not the render position's (3,840 or later, from 96,000 + 1,500 samples).
const HEARD: Samples = 94_000;

struct Rig {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    shapes: Vec<egui::epaint::ClippedShape>,
    instrument: TrackId,
    midi: ClipId,
    audio: ClipId,
}

impl Rig {
    /// An audio track with a four-bar clip and an instrument track with a four-bar MIDI clip, both
    /// from bar 1, on the device-free Player, playing from just after bar 2 with the render
    /// position in bar 2 and the heard record scripted at [`HEARD`].
    fn new(ppp: f32) -> Rig {
        let mut s = Session::default();
        let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Drums"));
        let silence = transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 4 * BAR as usize]; 2] };
        let src = transit_engine::io::add_source(&mut s, "breaks_120.wav", silence, None, transit_audio_io::FileFormat::Wav);
        let audio = s.new_clip_id();
        assert!(transit_engine::edit::place_clip(&mut s, track, Clip::audio(audio, "breaks_120", src, 0, 0, 4 * BAR)));
        let engine = transit_engine::Engine::new(s);
        let player = transit_playback::Player::prepare_device_free(engine.session_arc()).expect("the device-free Player");
        let mut app = StudioApp::new(engine, Some(player), Services::default());
        app.test_watch = Some(crate::host::testing::WatchClock::default());
        let r = app.run("track.new", json!({"kind": "instrument"})).unwrap();
        let instrument = TrackId(r["tracks"][0].as_u64().unwrap());
        let c = app.run("midi.new_clip", json!({"tracks": [instrument.0], "start": 0, "end": 4 * BAR})).unwrap();
        let midi = ClipId(c["clip"].as_u64().unwrap());
        app.ui.show_mixer = false;
        app.ui.show_devices = false;
        app.run("view.zoom_set", json!({"samples_per_px": 50.0})).unwrap();
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(ppp);
        let mut r = Rig { app, ctx, time: 0.0, shapes: Vec::new(), instrument, midi, audio };
        r.app.run("transport.play", json!({"from": BAR + 1_000})).unwrap();
        for _ in 0..200 {
            if r.app.is_playing() && r.render() > BAR + 1_500 {
                break;
            }
            r.app.player.as_ref().unwrap().step_device_free();
            r.app.step_host(0.0, 0.0, std::time::Duration::ZERO);
        }
        assert!(r.app.is_playing() && (BAR + 1_500..BAR + 4_000).contains(&r.render()), "playing in bar 2: {}", r.render());
        r.script(HEARD, true);
        r.frames(2);
        r
    }

    /// The published render position (B9).
    fn render(&self) -> Samples {
        self.app.engine.transport.position
    }

    /// The heard record from now on: at `at`, with the record's play state `playing`, naming the
    /// plan the book holds newest (the session's own map).
    fn script(&mut self, at: Samples, playing: bool) {
        let p = self.app.player.as_ref().unwrap();
        let plan = p.heard_newest_plan_for_test().expect("a plan in the map book");
        let record = HeardRecord {
            position: Position { sample: at, fraction: 0, denominator: 1 },
            plan,
            frame: 1,
            playing,
            approximate: false,
            generation: 1,
            output_delay_ns: Some(5_000_000),
            ordinal: None,
        };
        p.script_heard_for_test(HeardPublication { record, ..HeardPublication::none() }, None);
    }

    /// One frame of the running UI (the host step included; the device-free Player is not
    /// stepped, so the render position stays where it is).
    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.time += 1.0 / 60.0;
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))),
                time: Some(self.time),
                ..Default::default()
            };
            self.app.raw_input_hook(&mut raw);
            let app = &mut self.app;
            let mut out = self.ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            out.textures_delta.clear();
            self.shapes = out.shapes;
        }
    }

    fn painted(&self, text: &str) -> bool {
        self.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == text))
    }

    /// Where the arrangement draws `at`.
    fn arrange_x(&self, at: Samples) -> f32 {
        let l = &self.app.arrange.layout;
        l.timeline[0] + ((at - l.scroll) as f64 / l.samples_per_px) as f32
    }

    /// Where the piano roll draws `at`.
    fn keys_x(&self, at: Samples) -> f32 {
        let l = &self.app.keys.layout;
        let s = self.app.engine.session();
        let rel = s.tempo.samples_to_ticks_f(at, s.sample_rate) - l.clip_start_ticks as f64;
        l.grid[0] + ((rel - l.scroll_ticks) * l.px_per_tick) as f32
    }

    /// Where the audio editor draws `at`, in the view as drawn last.
    fn editor_x(&self, at: Samples) -> f32 {
        let l = &self.app.clip_editor.layout;
        l.view.x(l.well[0], at as f64)
    }

    /// Where the audio editor's current view puts `at` (a zoom changes the view at once; the
    /// layout has it from the next frame).
    fn editor_view_x(&self, at: Samples) -> f32 {
        self.app.clip_editor.view.x(self.app.clip_editor.layout.well[0], at as f64)
    }
}

/// `the_playhead_and_position_readouts_read_the_heard_record`: the arrangement's playhead line and
/// its paging, the piano roll's and the audio editor's playheads, Bars-Beats and Min:Secs, a
/// control's automation value and the lane's value marker all use the heard position.
#[test]
fn the_playhead_and_position_readouts_read_the_heard_record() {
    for ppp in PPPS {
        let mut r = Rig::new(ppp);
        let render = r.render();
        assert_eq!(r.app.engine.transport.heard, Some(HEARD), "{ppp}x: the host publishes the heard position");
        assert_eq!((r.app.heard_position(), r.app.position()), (HEARD, render), "{ppp}x: heard beside render");
        let px = 0.5 / ppp;

        // The arrangement's playhead, and its paging.
        let drawn = r.app.arrange.layout.playhead.expect("a moving playhead");
        assert!((drawn - r.arrange_x(HEARD)).abs() <= px, "{ppp}x: the playhead at the heard position: {drawn} vs {}", r.arrange_x(HEARD));
        assert!((r.arrange_x(render) - drawn).abs() > 10.0, "{ppp}x: not at the render position");
        r.app.run("view.scroll", json!({"to": HEARD + 1_000})).unwrap();
        // The paging is issued at the end of one frame and drawn in the next.
        r.frames(2);
        let l = &r.app.arrange.layout;
        assert!(l.scroll <= HEARD, "{ppp}x: paging follows the drawn playhead back into view: scroll {}", l.scroll);

        // Bars-Beats and Min:Secs.
        let (bb, ms) = (crate::transport::bars_beats(&r.app, HEARD), crate::transport::min_sec(&r.app, HEARD));
        assert!(r.painted(&bb) && r.painted(&ms), "{ppp}x: the readouts show {bb} and {ms}");
        let (bb_r, ms_r) = (crate::transport::bars_beats(&r.app, render), crate::transport::min_sec(&r.app, render));
        assert!(!r.painted(&bb_r) && !r.painted(&ms_r), "{ppp}x: not the render position's {bb_r} {ms_r}");

        // A control's automation value and the lane's value marker.
        let t = r.instrument;
        r.app.run("automation.set_point", json!({"track": t.0, "param": "volume", "at": 0, "value": 0.0})).unwrap();
        r.app.run("automation.set_point", json!({"track": t.0, "param": "volume", "at": 2 * BAR, "value": -48.0})).unwrap();
        r.app.toggle_automation(t);
        r.frames(2);
        let track = r.app.engine.session().track(t).unwrap().clone();
        let want = Lane::Volume.value_at(&track, HEARD);
        assert!((want - Lane::Volume.value_at(&track, render)).abs() > 0.5, "the ramp tells the two apart");
        assert_eq!(r.app.followed(&track, &Lane::Volume), Some(want), "{ppp}x: the control shows the value being heard");
        let row = r.app.auto.layout.lanes.iter().find(|l| l.track == t.0).expect("the volume lane is shown");
        assert_eq!(row.value, want, "{ppp}x: the lane readout");
        assert!((row.marker[0] - r.arrange_x(HEARD)).abs() <= px, "{ppp}x: the marker sits on the drawn playhead");

        // The piano roll's playhead.
        assert!(r.app.open_keys(r.midi));
        r.frames(3);
        assert!(r.app.keys.layout.visible, "{ppp}x: the piano roll is shown");
        let drawn = r.app.keys.layout.playhead.expect("the piano roll's moving playhead");
        assert!((drawn - r.keys_x(HEARD)).abs() <= 1.0, "{ppp}x: piano roll playhead {drawn} vs {}", r.keys_x(HEARD));
        assert!((r.keys_x(render) - drawn).abs() > 2.0, "{ppp}x: not at the render position");

        // The audio editor's playhead.
        assert!(r.app.open_clip(r.audio));
        r.frames(3);
        assert!(r.app.clip_editor.layout.visible, "{ppp}x: the audio editor is shown");
        let drawn = r.app.clip_editor.layout.playhead.expect("the audio editor's moving playhead");
        assert!((drawn - r.editor_x(HEARD)).abs() <= px, "{ppp}x: audio editor playhead {drawn} vs {}", r.editor_x(HEARD));
        assert!((r.editor_x(render) - drawn).abs() > 2.0, "{ppp}x: not at the render position");
    }
}

/// `clip_editor_zoom_anchors_on_the_drawn_playhead`: + zooms about the drawn line, so it stays put.
/// Base failure: the anchor is the render position, and the drawn line moves by half its distance
/// from it.
#[test]
fn clip_editor_zoom_anchors_on_the_drawn_playhead() {
    for ppp in PPPS {
        let mut r = Rig::new(ppp);
        assert!(r.app.open_clip(r.audio));
        r.frames(3);
        let (before, render) = (r.editor_view_x(HEARD), r.editor_view_x(r.render()));
        assert!(render - before > 2.0, "{ppp}x: both in view, apart");
        let spp = r.app.clip_editor.view.spp;
        r.app.clip_editor_zoom(0.5);
        assert!((r.app.clip_editor.view.spp - spp / 2.0).abs() < 1e-9, "{ppp}x: zoomed in");
        assert!((r.editor_view_x(HEARD) - before).abs() < 0.01, "{ppp}x: the drawn playhead stays under the zoom");
    }
}

/// `tempo_edit_at_the_playhead_edits_the_event_under_the_drawn_playhead`: with a tempo event at
/// bar 2, between the heard position (bar 1) and the render position (bar 2), the field shows and
/// the wheel nudges bar 1's tempo. Base failure: the governing event is bar 2's.
#[test]
fn tempo_edit_at_the_playhead_edits_the_event_under_the_drawn_playhead() {
    let mut r = Rig::new(1.0);
    let bar2 = r.app.engine.session().tempo.bar_start_tick(2);
    r.app.engine.session_mut().tempo.set_tempo(bar2, 90.0).unwrap();
    let g = crate::tempo_edit::governing_tempo(&r.app);
    assert_eq!((g.tick, g.bpm), (0, 120.0), "the tempo in effect at the drawn playhead");
    r.app.wheel_tempo(1.0, false, false, egui::Rect::NOTHING, 0.0);
    let s = r.app.engine.session();
    assert_eq!((s.tempo.tempo_at_tick(0), s.tempo.tempo_at_tick(bar2)), (121.0, 90.0), "the nudge changed bar 1's event only");
}

/// `meter_edit_at_the_playhead_reads_the_heard_position`: a 3/4 meter at bar 2; the meter field
/// and its popup read bar 1's 4/4. Base failure: they read bar 2's 3/4.
#[test]
fn meter_edit_at_the_playhead_reads_the_heard_position() {
    let mut r = Rig::new(1.0);
    let bar2 = r.app.engine.session().tempo.bar_start_tick(2);
    r.app.engine.session_mut().tempo.set_meter(bar2, 3, 4).unwrap();
    assert_eq!(crate::tempo_edit::governing_meter(&r.app), (0, 4, 4));
}

/// `cycle_on_while_playing_makes_its_region_at_the_heard_position`, through the interface: Cycle
/// on with nothing selected makes four bars from the bar the playhead is drawn in (bar 1). Base
/// failure: from bar 2.
#[test]
fn cycle_on_while_playing_makes_its_region_at_the_heard_position_from_the_interface() {
    let mut r = Rig::new(1.0);
    {
        let edit = &mut r.app.engine.session_mut().edit;
        edit.selection = Range::default();
        edit.selected_clips.clear();
        edit.loop_range = Range::default();
    }
    r.app.run("options.loop_playback", json!({"value": true})).unwrap();
    assert_eq!(r.app.engine.session().edit.loop_range, Range::new(0, 4 * BAR));
}

/// `step_entry_starts_at_the_heard_position`: Step on, no selection in the clip and no grid click:
/// it starts at the drawn playhead inside the clip (3,760 ticks). Base failure: at the render
/// position's tick (3,900 or later).
#[test]
fn step_entry_starts_at_the_heard_position() {
    let mut r = Rig::new(1.0);
    assert!(r.app.open_keys(r.midi));
    r.frames(2);
    r.app.engine.session_mut().edit.selection = Range::default();
    r.app.step_toggle();
    assert_eq!(r.app.keys.step.cursor, 3_760);
}

/// `slice_placement_at_the_playhead_uses_the_heard_position`: placed at the sixteenth the user
/// sees (3,600 ticks, the heard position's). Base failure: the render position's sixteenth (3,840
/// or later).
#[test]
fn slice_placement_at_the_playhead_uses_the_heard_position() {
    let mut r = Rig::new(1.0);
    {
        let edit = &mut r.app.engine.session_mut().edit;
        edit.selection = Range::new(10, 20);
        edit.selected_tracks.clear();
        edit.selected_clips.clear();
    }
    let p = crate::sampler_panel::slices::placement::of(&r.app, r.instrument);
    assert_eq!((p.tick, p.origin), (3_600, crate::sampler_panel::slices::placement::Origin::Playhead));
}

/// `every_other_reader_keeps_the_render_position`: the recording preview, punch on the fly and
/// the MIDI take's end read `StudioApp::position`; the write pass's step positions, the sync source
/// check and the live record clock read `engine.transport.position`; the metronome pulse and the
/// step light (`beat_phase`), the MIDI Monitor's time column and `transport.status`'s `position`
/// read the render position too. Meters read the Player's meter snapshot and no transport
/// position at all. Negative control: `StudioApp::position` returning `heard_position()`: the
/// pulse, `position` and the write pass assertions fail.
#[test]
fn every_other_reader_keeps_the_render_position() {
    let mut r = Rig::new(1.0);
    let render = r.render();
    assert_eq!(r.app.position(), render, "preview, punch on the fly and the MIDI take's end read the render position");
    let s = r.app.engine.session();
    let tick = s.tempo.samples_to_ticks(render, s.sample_rate);
    let bb = s.tempo.bar_beat_at_tick(tick);
    let per_beat = s.tempo.meter_at_tick(tick).ticks_per_beat();
    assert_eq!(r.app.beat_phase(), Some((bb.tick as f32 / per_beat as f32, bb.beat == 1)), "the metronome pulse and the step light");
    let seconds = r.app.monitor_transport_seconds().unwrap();
    assert!((seconds - render as f64 / 48_000.0).abs() < 1e-9, "the MIDI Monitor's time column");
    let status = r.app.run("transport.status", json!({})).unwrap();
    assert_eq!((status["position"].as_i64(), status["heard_position"].as_i64()), (Some(render), Some(HEARD)), "transport.status");
    let inspect = r.app.inspect(&r.ctx);
    assert_eq!((inspect["position"].as_i64(), inspect["heard_position"].as_i64()), (Some(render), Some(HEARD)), "the app state");
    // The write pass writes the lanes not stamped yet at its step positions on the render position
    // (ADR 0058 owns them; ADR 0072 section 3: "the write pass's step positions for lanes not stamped
    // yet"). With a Player open, installment A1 stamps Volume at the mix's reports instead, so the
    // pass writes a pan held in Write here.
    let t = r.instrument;
    r.app.set_automation_mode(t, transit_model::AutomationMode::Write).unwrap();
    r.app.auto.stamps.seam_touch.push((t, crate::automation::Lane::Pan));
    crate::automation::write_pass(&mut r.app, false, 0.0);
    let track = r.app.engine.session().track(t).unwrap().clone();
    let lane = track.lane(&transit_model::AutoParam::Pan(0)).expect("the pass wrote the pan lane");
    assert!(lane.points.iter().any(|p| p.at == render), "a point at the render position: {:?}", lane.points);
    assert!(lane.points.iter().all(|p| p.at != HEARD), "none at the heard position");
}

/// `the_host_shows_the_render_position_until_a_playing_heard_record_arrives` (rule 2.14): in the
/// step a start straddles, B9 says playing and the record does not: the render position is shown
/// and nothing is published as heard. Base failure: no heard position at all (the second half).
#[test]
fn the_host_shows_the_render_position_until_a_playing_heard_record_arrives() {
    let mut r = Rig::new(1.0);
    r.script(HEARD, false);
    r.frames(1);
    assert_eq!((r.app.engine.transport.heard, r.app.heard_position()), (None, r.render()));
    r.script(HEARD, true);
    r.frames(1);
    assert_eq!((r.app.engine.transport.heard, r.app.heard_position()), (Some(HEARD), HEARD));
}

/// `a_stop_and_a_natural_end_show_the_cursor_at_once` (rule 2.14), the Stop half: from the step in
/// which B9 publishes stopped, the drawn playhead is the cursor and no heard position is published,
/// while the newest record still says playing (the last `A` plus output delay of audio is not
/// followed). Negative control: `heard_shown` ignoring B9's playing: `transport.heard` stays set.
#[test]
fn a_stop_shows_the_cursor_at_once() {
    let mut r = Rig::new(1.0);
    r.app.run("transport.stop", json!({})).unwrap();
    for _ in 0..40 {
        if !r.app.is_playing() {
            break;
        }
        r.app.player.as_ref().unwrap().step_device_free();
        r.app.step_host(0.0, 0.0, std::time::Duration::ZERO);
    }
    assert!(!r.app.is_playing());
    assert_eq!((r.app.engine.transport.heard, r.app.heard_position()), (None, r.app.cursor()));
    assert_eq!(r.app.heard_time(), r.app.cursor(), "Min:Secs too");
}
