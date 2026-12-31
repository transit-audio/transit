//! A track silenced by a plug-in the engine took out says so for as long as it is silenced: on its
//! mixer strip, on the failed insert's row, on its device card and on its arrange header. Stop,
//! pressed while the transport is stopped, brings the track back and the marks go. A real device-free Player, whose plug-in host makes a plug-in
//! that puts out NaN while the test's switch is on.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::player_port::stop_attempts_for_test;
use super::silenced::{SILENCED, notice, status};
use crate::host::lifecycle::TransportPhase;
use crate::{Services, StudioApp};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use transit_mix::{Contained, ContainedCause, INSTRUMENT_SLOT};
use transit_model::{Insert, TrackId};
use transit_playback::PluginTestHooks;
use transit_plugin_host::{Config, Host};

const HOSTED: &str = "clap:transit.test.silenced";

/// A gain behind a third-party id that fills its block with NaN while `fail` is set.
struct Failing(Box<dyn transit_dsp::Plugin>, Arc<AtomicBool>);

impl transit_dsp::Plugin for Failing {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.0.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.0.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.0.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.0.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        if self.1.load(Ordering::Relaxed) {
            io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = f32::NAN));
        }
    }
    fn state_reader(&mut self) -> Option<Box<dyn transit_dsp::PluginStateReader>> {
        Some(Box::new(|| Some(vec![1])))
    }
}

struct T {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    fail: Arc<AtomicBool>,
}

impl T {
    /// An inline plug-in host on a fixed clock, the mixer and the device chain open.
    fn new(pixels_per_point: f32) -> T {
        let now = Instant::now();
        let fail = Arc::new(AtomicBool::new(false));
        let engine = transit_engine::Engine::default();
        let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
        let switch = Arc::clone(&fail);
        player.set_plugin_test_hooks(PluginTestHooks {
            host: Host::new(Config { inline: true, ..Config::default() }),
            factory: Arc::new(move |spec: &transit_mix::InstanceSpec| {
                let switch = Arc::clone(&switch);
                transit_mix::create_instance("gain", None, 48_000.0, 512, spec.ch)
                    .map(|n| transit_mix::NewInstance { plugin: Box::new(Failing(n.plugin, switch)), ..n })
            }),
            deferred: Arc::new(|id: &str| id == HOSTED),
            clock: Arc::new(move || now),
            slow_after: Duration::from_secs(10),
        });
        let mut app = StudioApp::new(engine, Some(player), Services::default());
        app.ui.show_mixer = true;
        app.ui.show_devices = true;
        app.ui.mixer_height = 600.0;
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(pixels_per_point);
        let mut t = T { app, ctx, time: 0.0, fail };
        t.frames(3);
        t
    }

    /// `n` audio blocks, each followed by a frame of the interface.
    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.app.player.as_ref().unwrap().step_device_free();
            self.time += 1.0 / 60.0;
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 1300.0))),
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
        }
    }

    /// An audio track named `name`, focused, with the failing plug-in in insert 0, made and live.
    fn fx_track(&mut self, name: &str) -> TrackId {
        let r = self.app.run("track.new", json!({"kind": "audio", "name": name})).unwrap();
        let t = TrackId(r["tracks"][0].as_u64().unwrap());
        self.app.focus(t);
        self.app.engine.session_mut().track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new(HOSTED));
        self.frames(12);
        let player = self.app.player.as_ref().unwrap();
        assert!(player.slot_load(t, 0).is_none() && player.live_name(t, 0).is_some(), "the plug-in is made and in the plan");
        t
    }

    /// The plug-in fails for a few blocks, then behaves again.
    fn fail_once(&mut self) {
        self.fail.store(true, Ordering::Relaxed);
        self.frames(2);
        self.fail.store(false, Ordering::Relaxed);
        self.frames(8);
    }

    fn strip(&self, t: TrackId) -> crate::mixer::StripLayout {
        self.app.mixer.layout.strips.iter().find(|s| s.track == t.0).cloned().expect("a strip")
    }

    fn row(&self, t: TrackId) -> Option<crate::mixer::InsertRow> {
        self.strip(t).inserts.iter().find(|r| r.slot == 0).cloned()
    }

    fn card(&self) -> Option<crate::mixer::DeviceCard> {
        self.app.mixer.devices.cards.iter().find(|c| c.slot == Some(0)).cloned()
    }

    fn header(&self, t: TrackId) -> crate::arrange::TrackRow {
        self.app.arrange.layout.tracks.iter().find(|r| r.id == t.0).cloned().expect("a track row")
    }

    /// The strip's mark, the insert row's, the device card's (of the focused track) and the header's.
    fn marked(&self, t: TrackId) -> [bool; 4] {
        [
            self.strip(t).silenced != [0.0; 4],
            self.row(t).is_some_and(|r| !r.silenced.is_empty() && r.alert),
            self.card().is_some_and(|c| c.status == SILENCED),
            !self.header(t).silenced.is_empty(),
        ]
    }

    /// One more frame: what it paints wholly inside `r`, shape by shape, as text.
    fn painted_in(&mut self, r: [f32; 4]) -> Vec<String> {
        self.app.player.as_ref().unwrap().step_device_free();
        self.time += 1.0 / 60.0;
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 1300.0))),
            time: Some(self.time),
            ..Default::default()
        };
        self.app.raw_input_hook(&mut raw);
        let app = &mut self.app;
        let out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        let r = egui::Rect::from_min_max(egui::pos2(r[0], r[1]), egui::pos2(r[2], r[3]));
        out.shapes
            .iter()
            .filter(|s| {
                let seen = s.shape.visual_bounding_rect().intersect(s.clip_rect);
                seen.is_positive() && r.contains_rect(seen)
            })
            .map(|s| format!("{:?}", s.shape))
            .collect()
    }

    fn none_silenced(&self) -> bool {
        self.app.engine.session().tracks.iter().all(|x| self.app.silenced(x.id).is_none())
    }

    fn pause(&mut self) -> String {
        self.app.run("transport.pause", json!({})).unwrap()["transport"].as_str().unwrap().to_string()
    }
}

fn inside(inner: [f32; 4], outer: [f32; 4]) -> bool {
    inner[0] >= outer[0] && inner[1] >= outer[1] && inner[2] <= outer[2] && inner[3] <= outer[3] && inner[2] > inner[0] && inner[3] > inner[1]
}

fn apart(a: [f32; 4], b: [f32; 4]) -> bool {
    a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1]
}

/// The sentence for each cause.
#[test]
fn the_notice_says_what_happened_that_the_track_is_silenced_and_how_to_restore_it() {
    assert_eq!(
        notice("Tape Hiss", "Keys", ContainedCause::Invalid),
        "Tape Hiss put out invalid audio. Keys is silenced. Press Stop to restore it, or remove the plug-in."
    );
    assert_eq!(
        notice("Tape Hiss", "Keys", ContainedCause::Input),
        "Tape Hiss was fed invalid or far too loud audio. Keys is silenced. Press Stop to restore it, or remove the plug-in."
    );
    assert_eq!(
        notice("Bass Synth", "Keys", ContainedCause::Error),
        "Bass Synth reported a processing error. Keys is silenced. Press Stop to restore it, or remove the plug-in."
    );
}

/// The status line names the plug-in as the marks do, says what happened to the track, and ends
/// with the same way back; it is true whether or not the transport runs.
#[test]
fn the_status_line_names_the_plugin_and_the_way_back() {
    assert_eq!(
        status("Tape Hiss", "Keys", ContainedCause::Invalid),
        "Tape Hiss on Keys put out invalid audio, so Keys is silenced. Press Stop to restore it, or remove the plug-in."
    );
    assert_eq!(
        status("Tape Hiss", "Keys", ContainedCause::Input),
        "Tape Hiss on Keys was fed invalid or far too loud audio, so Keys is silenced. Press Stop to restore it, or remove the plug-in."
    );
    for cause in [ContainedCause::Invalid, ContainedCause::Input, ContainedCause::Error] {
        let (line, tip) = (status("A", "B", cause), notice("A", "B", cause));
        assert!(!line.contains("until playback is stopped"));
        assert_eq!(line.rsplit(". ").next(), tip.rsplit(". ").next(), "both end with the same way back");
    }
    // Two plug-ins of one strip failed: the line names the first, which silenced the strip, not
    // the one that failed last. With nothing published yet, the one the count names.
    let failures = transit_mix::PluginFailures { count: 2, last: 3, last_input: false, ..Default::default() };
    let first = Contained { slot: 1, cause: ContainedCause::Input, at: Some(0) };
    assert_eq!(super::silenced::taken_out(Some(first), &failures), (1, ContainedCause::Input));
    assert_eq!(super::silenced::taken_out(None, &failures), (3, ContainedCause::Invalid));
    // In the app: a built-in by its name, never by its id; nothing for an empty slot.
    let mut t = T::new(1.0);
    let track = t.fx_track("Keys");
    t.app.engine.session_mut().track_mut(track).unwrap().mixer.inserts[1] = Some(Insert::new("plate_reverb"));
    let name = t.app.plugin_name("plate_reverb", false);
    assert_ne!(name, "plate_reverb");
    assert_eq!(t.app.silenced_status(track, 1, ContainedCause::Invalid), Some(status(&name, "Keys", ContainedCause::Invalid)));
    assert_eq!(t.app.silenced_status_known(track, 1, ContainedCause::Invalid), Some(status(&name, "Keys", ContainedCause::Invalid)));
    assert_eq!(t.app.silenced_status(track, 2, ContainedCause::Invalid), None);
}

/// The marks appear with the failure and stay, with no playback and whatever the status line
/// says by then. Stop, pressed while the transport is stopped, brings the track back and the
/// marks go; as always when it is pressed while stopped, it also returns to the start. A second
/// failure brings the marks back. Pause while stopped still does nothing.
#[test]
fn the_marks_stay_while_the_track_is_silenced_and_stop_while_stopped_clears_them() {
    let mut t = T::new(1.0);
    let other = t.fx_track("Other");
    let track = t.fx_track("Keys");
    assert_eq!(t.marked(track), [false; 4], "nothing failed yet");
    assert_eq!(t.strip(track).silenced_tip.as_str(), "");

    t.app.run("transport.locate", json!({"at": 48_000})).unwrap();
    t.frames(3);
    t.fail_once();
    let name = t.app.plugin_name(HOSTED, false);
    let tip = notice(&name, "Keys", ContainedCause::Invalid);
    assert_eq!(t.app.silenced(track).map(|c| (c.slot, c.cause)), Some((0, ContainedCause::Invalid)));
    assert_eq!(t.marked(track), [true; 4]);
    assert_eq!((t.strip(track).silenced_tip, t.row(track).unwrap().silenced, t.header(track).silenced), (tip.clone(), tip.clone(), tip));
    // The status line has room for one of the two tracks; it names the plug-in as the marks do.
    let said = t.app.status.to_string();
    assert!(said == status(&name, "Keys", ContainedCause::Invalid) || said == status(&name, "Other", ContainedCause::Invalid), "{said}");
    // Both plug-ins failed (one switch): each track says so for itself.
    assert!(t.strip(other).silenced != [0.0; 4] && t.strip(other).silenced_tip.contains("Other is silenced"));
    // The status line moves on; the marks do not depend on it.
    t.app.status.set("something else");
    t.frames(30);
    assert_eq!(t.marked(track), [true; 4], "still silenced, still marked");
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped);

    // Pause while stopped is not the way back: it does nothing, as before.
    let stops = stop_attempts_for_test();
    assert_eq!((t.pause().as_str(), stop_attempts_for_test()), ("no_effect", stops));
    t.frames(12);
    assert_eq!(t.marked(track), [true; 4]);

    t.app.run("transport.stop", json!({})).unwrap();
    assert_eq!(stop_attempts_for_test(), stops + 1, "the Stop is sent while stopped");
    t.frames(12);
    assert_eq!(t.app.lifecycle.phase, TransportPhase::Stopped);
    assert_eq!((t.marked(track), t.app.silenced(track)), ([false; 4], None), "restored");
    assert_eq!(t.strip(other).silenced, [0.0; 4]);
    assert_eq!(t.app.engine.transport.position, 0, "Stop while stopped returns to the start, silenced or not");

    t.fail_once();
    assert_eq!(t.marked(track), [true; 4], "a second failure is marked as the first was");
}

/// Only the row of the plug-in that silenced the track carries the mark: another insert on the
/// same track keeps its ordinary row.
#[test]
fn only_the_failed_inserts_row_is_marked() {
    let mut t = T::new(1.0);
    let track = t.fx_track("Keys");
    t.app.engine.session_mut().track_mut(track).unwrap().mixer.inserts[1] = Some(Insert::new("gain"));
    t.frames(12);
    t.fail_once();
    assert_eq!(t.app.silenced(track).map(|c| (c.slot, c.cause)), Some((0, ContainedCause::Invalid)));
    let rows = t.strip(track).inserts;
    let row = |slot: usize| rows.iter().find(|r| r.slot == slot).cloned().expect("a row");
    assert!(row(0).alert && !row(0).silenced.is_empty());
    assert!(!row(1).alert && row(1).silenced.is_empty(), "the insert after it did not fail");
    assert_eq!(t.app.slot_silenced_tip(track, 1), None);
}

/// A new session starts with nothing silenced, whatever the session it replaced had.
#[test]
fn a_new_session_starts_with_no_mark() {
    let mut t = T::new(1.0);
    let track = t.fx_track("Keys");
    t.fail_once();
    assert_eq!(t.marked(track), [true; 4]);
    t.app.run("session.new", json!({})).unwrap();
    assert!(t.app.meters.is_empty(), "at once: the marks were the replaced session's");
    t.frames(12);
    assert!(t.none_silenced());
    assert!(t.app.mixer.layout.strips.iter().all(|s| s.silenced == [0.0; 4] && s.silenced_tip.is_empty()));
    // The new session's own tracks start clean and are marked when their own plug-in fails.
    let again = t.fx_track("Keys");
    assert_eq!(t.marked(again), [false; 4]);
    t.fail_once();
    assert_eq!(t.marked(again), [true; 4]);
}

/// Removing the plug-in clears the marks; undoing the removal makes a new instance, which has
/// not failed; a duplicate of a silenced track gets its own instance and is not marked; and a
/// mark never names a slot the session no longer has a plug-in in.
#[test]
fn the_marks_follow_the_plugin_through_removal_undo_and_duplication() {
    let mut t = T::new(1.0);
    let track = t.fx_track("Keys");
    t.fail_once();
    assert_eq!(t.marked(track), [true; 4]);

    let copy = TrackId(t.app.run("track.duplicate", json!({"tracks": [track.0]})).unwrap()["tracks"][0].as_u64().unwrap());
    t.app.focus(track);
    t.frames(12);
    assert_eq!(t.strip(copy).silenced, [0.0; 4], "the duplicate's own plug-in has not failed");
    assert!(t.header(copy).silenced.is_empty());
    assert_eq!(t.marked(track), [true; 4], "the original is still silenced");

    // The session is ahead of the engine for a moment: the mark goes with the plug-in at once.
    t.app.remove_device(track, 0).unwrap();
    assert_eq!(t.app.silenced(track), None, "before the engine has adopted the plan");
    t.frames(12);
    assert_eq!((t.strip(track).silenced, t.header(track).silenced.as_str()), ([0.0; 4], ""));
    assert!(t.none_silenced());

    t.app.run("edit.undo", json!({})).unwrap();
    t.frames(12);
    assert!(t.row(track).is_some(), "the plug-in is back");
    assert_eq!(t.marked(track), [false; 4], "a new instance, which has not failed");

    // A fact about a slot that holds nothing, or about the instrument of a track without one, marks nothing.
    for slot in [3, INSTRUMENT_SLOT] {
        t.app.meters.entry(track).or_default().contained = Some(Contained { slot, cause: ContainedCause::Invalid, at: Some(0) });
        assert_eq!((t.app.silenced(track), t.app.silenced_tip(track)), (None, None), "slot {slot}");
    }
}

/// At an interface scale of 1.5 the marks sit inside their rows and over nothing else: the strip's
/// mark in the name row, left of the number; the header's beside the subtitle, clear of the toggles.
#[test]
fn the_marks_fit_their_rows_at_scale_one_and_a_half() {
    for scale in [1.0, 1.5] {
        let mut t = T::new(scale);
        let track = t.fx_track("A long track name that would run under the mark");
        t.fail_once();
        let (strip, header) = (t.strip(track), t.header(track));
        assert!(inside(strip.silenced, strip.name_rect), "scale {scale}: {:?} in {:?}", strip.silenced, strip.name_rect);
        assert!(inside(strip.silenced, strip.rect), "scale {scale}");
        let row = t.row(track).unwrap();
        assert!(inside(row.power, row.rect) && apart(row.name_rect, row.power), "scale {scale}: the glyph takes the power glyph's place");
        assert!(inside(header.silenced_rect, header.header), "scale {scale}: {:?} in {:?}", header.silenced_rect, header.header);
        for (what, toggle) in [("mute", header.mute), ("solo", header.solo), ("arm", header.arm)] {
            assert!(apart(header.silenced_rect, toggle), "scale {scale}: clear of {what}");
        }
        assert!(apart(header.silenced_rect, header.name_rect), "scale {scale}: clear of the name");
    }
}

/// A compact header (under 46 points) of a silenced track shows the circle-alert where its status
/// dot goes, so the header of an armed track, of a monitored one and of a plain one all change
/// when the track is silenced: the dot that says "armed" or "input monitor on" is not what says
/// "silenced". The mark is the glyph's size, inside the header and clear of the name.
#[test]
fn a_compact_header_shows_the_mark_whether_the_track_is_armed_monitored_or_neither() {
    let size = crate::tokens::channel_strip::UNRESPONSIVE_SIZE;
    for (arm, monitor) in [(true, false), (false, true), (false, false)] {
        let what = format!("armed {arm}, monitored {monitor}");
        let mut t = T::new(1.0);
        let track = t.fx_track("Keys");
        {
            let s = t.app.engine.session_mut();
            let x = s.track_mut(track).unwrap();
            x.height = transit_model::TrackHeight::Mini;
            x.mixer.record_arm = arm;
            x.mixer.input_monitor = monitor;
        }
        t.frames(12);
        let row = t.header(track);
        assert!(row.height < 46.0 && row.silenced.is_empty(), "{what}: a compact header, not silenced");
        let before = t.painted_in(row.header);
        assert_eq!(before, t.painted_in(row.header), "{what}: the header is painted the same from frame to frame");

        t.fail_once();
        let row = t.header(track);
        assert!(row.silenced.contains("Keys is silenced"), "{what}: {:?}", row.silenced);
        let after = t.painted_in(row.header);
        assert_ne!(before, after, "{what}: the header looks different when the track is silenced");
        let m = row.silenced_rect;
        assert!((m[2] - m[0] - size).abs() < 0.01 && (m[3] - m[1] - size).abs() < 0.01, "{what}: the glyph, not the dot: {m:?}");
        assert!(m[0] >= row.header[0] && m[2] <= row.header[2] && m[1] >= row.header[1] && m[3] <= row.header[3], "{what}: inside the header");
        assert!(row.name_rect[2] <= m[0], "{what}: clear of the name");
        // What is painted there is the glyph: something, and no filled circle.
        let glyph = t.painted_in([m[0] - 2.0, m[1] - 2.0, m[2] + 2.0, m[3] + 2.0]);
        assert!(!glyph.is_empty() && glyph.iter().all(|s| !s.starts_with("Circle")), "{what}: {glyph:?}");
    }
}
