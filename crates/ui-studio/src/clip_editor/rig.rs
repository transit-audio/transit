//! The audio editor's test rig: a headless app with audio clips made in code (no file is read,
//! no device opened), driven one frame at a time through the control channel's input queue, at
//! any pixels per point.

use crate::{Services, StudioApp};
use serde_json::{Value, json};
use std::sync::Arc;
use transit_audio_io::AudioBuffer;
use transit_model::{ChannelFormat, Clip, ClipId, Session, SourceAudio, SourceId, TrackId, TrackKind};

/// Session samples per bar at 120 BPM, 4/4, 48 kHz.
pub const BAR: i64 = 96_000;

pub struct R {
    pub app: StudioApp,
    pub ctx: egui::Context,
    pub time: f64,
    pub width: f32,
    pub height: f32,
    pub track: TrackId,
    pub clip: ClipId,
    pub source: SourceId,
}

/// A source of `channels` channels and `frames` frames whose frame `i` reads `i / frames` in
/// every channel (a ramp, so a drawn column's value names the frame it read), at 48 kHz.
pub fn ramp(channels: usize, frames: usize) -> AudioBuffer {
    let ch: Vec<f32> = (0..frames).map(|i| i as f32 / frames as f32).collect();
    AudioBuffer { sample_rate: 48_000, channels: vec![ch; channels.max(1)] }
}

/// Adds `buf` as a source named `name` to `s` (resampled to the session rate as an import is).
pub fn add_source(s: &mut Session, name: &str, buf: AudioBuffer) -> SourceId {
    transit_engine::io::add_source(s, name, buf, None, transit_audio_io::FileFormat::Wav)
}

impl R {
    /// An audio track with one clip: `channels` channels, a 4-bar ramp source, the clip playing
    /// frames from `offset` for `length` samples at `start`; the mixer pane shown.
    pub fn new(channels: usize, offset: i64, start: i64, length: i64) -> R {
        let mut s = Session::default();
        let track = s.add_track(TrackKind::Audio, if channels == 1 { ChannelFormat::Mono } else { ChannelFormat::Stereo }, Some("Drums"));
        let source = add_source(&mut s, "breaks_120.wav", ramp(channels, 4 * BAR as usize));
        let clip = s.new_clip_id();
        assert!(transit_engine::edit::place_clip(&mut s, track, Clip::audio(clip, "breaks_120", source, offset, start, length)));
        R::with(s, track, clip, source)
    }

    pub fn with(s: Session, track: TrackId, clip: ClipId, source: SourceId) -> R {
        let mut app = StudioApp::new(transit_engine::Engine::new(s), None, Services::default());
        app.ui.show_mixer = true;
        app.ui.show_devices = false;
        let mut r = R { app, ctx: egui::Context::default(), time: 0.0, width: 1400.0, height: 900.0, track, clip, source };
        r.frames(3);
        r
    }

    pub fn ppp(mut self, ppp: f32) -> R {
        self.ctx.set_pixels_per_point(ppp);
        self.frames(3);
        self
    }

    pub fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.time += 1.0 / 60.0;
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(self.width, self.height))),
                time: Some(self.time),
                ..Default::default()
            };
            self.app.raw_input_hook(&mut raw);
            let app = &mut self.app;
            let mut out = self.ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            // The headless rig has no renderer: the texture changes are taken and let go.
            out.textures_delta.clear();
        }
    }

    pub fn input(&mut self, method: &str, p: Value) {
        let (req, _rx) = crate::ControlRequest::new(method, p);
        let ctx = egui::Context::default();
        let _ = crate::control::handle_for_test(&mut self.app, &ctx, &req);
        self.frames(30);
    }

    pub fn click_mods(&mut self, at: (f32, f32), count: u64, mods: Value) {
        let mut p = json!({"x": at.0, "y": at.1, "count": count});
        if let (Some(o), Some(m)) = (p.as_object_mut(), mods.as_object()) {
            o.extend(m.clone());
        }
        self.input("ui.click", p);
    }

    pub fn click(&mut self, at: (f32, f32)) {
        self.click_mods(at, 1, json!({}));
    }

    pub fn key(&mut self, key: &str, mods: Value) {
        let mut p = json!({"key": key});
        if let (Some(o), Some(m)) = (p.as_object_mut(), mods.as_object()) {
            o.extend(m.clone());
        }
        self.input("ui.key", p);
    }

    /// The clip's rect in the arrangement.
    pub fn clip_rect(&self, clip: ClipId) -> [f32; 4] {
        self.app.arrange.layout.clips.iter().find(|c| c.id == clip.0).expect("the clip is drawn").rect
    }

    /// Double-click `clip`'s body in the arrangement (below its name strip), after a pause so it
    /// is not read as a triple click.
    pub fn double_click(&mut self, clip: ClipId) {
        let r = self.clip_rect(clip);
        self.frames(40);
        self.click_mods(((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0 + 6.0), 2, json!({}));
    }

    /// Opened by a double-click on the clip in the arrangement.
    pub fn open(mut self) -> R {
        let clip = self.clip;
        self.double_click(clip);
        assert!(self.app.clip_editor.layout.visible, "a double-click on the audio body opened the editor");
        self
    }

    pub fn l(&self) -> &super::Layout {
        &self.app.clip_editor.layout
    }

    /// Replaces the source's pool audio (none: the file is missing).
    pub fn set_audio(&mut self, audio: Option<AudioBuffer>) {
        let id = self.source;
        let s = self.app.engine.session_mut();
        match audio {
            Some(b) => s.pool.insert(id, Arc::new(SourceAudio::new(b))),
            None => {
                s.pool.remove(id);
            }
        }
        self.frames(2);
    }
}

pub fn mid(r: [f32; 4]) -> (f32, f32) {
    ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0)
}
