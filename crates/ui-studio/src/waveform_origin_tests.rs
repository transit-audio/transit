//! Issue #793: an audio clip's waveform drawn against the view the clip itself is drawn in.
//!
//! The arrangement floors the stored scroll at the session start when it reads it (ADR 0052
//! decision 7), so a view left inside a pre-count zone that has gone shows bar 1 at the left edge.
//! The waveform must draw through that same floored view: once read from the raw stored scroll,
//! it drew every source frame one zone length to the right of the clip it belongs to, and the
//! clip's first bar showed no waveform. The sequence is the maintainer's: a MIDI clip that starts
//! in the pre-count zone, the view scrolled back to the zone, the track deleted, then a stereo
//! file of four bars at 133 BPM imported at bar 1 on a new track.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::tests::{frame_shapes, frames};
use crate::{Services, StudioApp};
use egui::Shape;
use egui::epaint::ClippedShape;
use serde_json::json;
use transit_midi::{Note, Sequence};
use transit_model::{ChannelFormat, Clip, ClipId, ClipLoop, TrackKind};
use transit_time::{Samples, TICKS_PER_QUARTER as Q};

/// One bar of 4/4 at 120 BPM and 48 kHz (the default session): the pre-count zone's length.
const BAR: Samples = 96_000;
/// Four bars of 4/4 at 133 BPM at 48 kHz, about 7.2 seconds: the file of the report.
const FRAMES: u64 = 346_466;
/// Timeline samples per point: the whole clip (about 770 points) in a 1400-point window.
const SPP: f64 = 450.0;

/// A stereo 48 kHz float WAV of `FRAMES` frames, loud everywhere, in a folder of its own.
fn file(tag: &str) -> (transit_test_support::TestDir, std::path::PathBuf) {
    let dir = transit_test_support::TestDir::created(tag);
    let path = dir.join("Melody_133.wav");
    let mut bytes = transit_audio_io::wav_float_header(2, 48_000, FRAMES).unwrap();
    for i in 0..FRAMES {
        let v = if i % 96 < 48 { 0.6f32 } else { -0.6 };
        bytes.extend(v.to_le_bytes());
        bytes.extend((-v).to_le_bytes());
    }
    std::fs::write(&path, bytes).unwrap();
    (dir, path)
}

/// A studio whose session holds a MIDI track with one clip in the pre-count zone (starting a bar
/// before bar 1, as a take recorded through the count-in leaves it), the view scrolled back to it.
fn with_zone() -> (StudioApp, egui::Context, f64, transit_model::TrackId) {
    let mut e = transit_engine::Engine::default();
    let s = e.session_mut();
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
    let id = s.new_clip_id();
    let mut seq = Sequence::default();
    seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: Q });
    assert!(transit_engine::edit::place_clip(s, t, Clip::midi(id, "Take", -BAR, 2 * BAR, seq)));
    let mut app = StudioApp::new(e, None, Services::default());
    app.ui.show_mixer = false;
    app.ui.show_devices = false;
    let (ctx, mut time) = (egui::Context::default(), 0.0);
    app.run("view.zoom_set", json!({"samples_per_px": SPP})).unwrap();
    app.run("view.scroll", json!({"to": -BAR})).unwrap();
    frames(&mut app, &ctx, 2, &mut time);
    assert_eq!(app.engine.session().start(), -BAR, "the session has a pre-count zone");
    (app, ctx, time, t)
}

/// Import the file at bar 1 on a new track (the browser drop's commit, `place_prepared`, through
/// the synchronous command, so no worker thread is waited on): the new clip.
fn import(app: &mut StudioApp, path: &std::path::Path) -> ClipId {
    let out = app.run("file.import_audio", json!({"path": path.to_string_lossy(), "at": 0})).unwrap();
    let id = ClipId(out["imported"][0]["clip"].as_u64().unwrap());
    let c = app.engine.session().find_clip(id).unwrap().1.clone();
    assert_eq!((c.start, c.length, c.source_offset(), c.anchor()), (0, FRAMES as Samples, 0, 0), "the drop's clip plays the file from its start");
    id
}

/// The horizontal extent of the waveform meshes painted inside the clip `id`'s rectangle, and how
/// many there are: (left, right, meshes).
fn waveform_extent(app: &StudioApp, shapes: &[ClippedShape], id: ClipId) -> (f32, f32, usize, [f32; 4]) {
    let r = app.arrange.layout.clips.iter().find(|c| c.id == id.0).expect("the clip is drawn").rect;
    let inside = |p: egui::Pos2| p.x >= r[0] - 1.0 && p.x <= r[2] + 1.0 && p.y >= r[1] && p.y <= r[3];
    let (mut lo, mut hi, mut n) = (f32::INFINITY, f32::NEG_INFINITY, 0);
    for s in shapes {
        if let Shape::Mesh(m) = &s.shape
            && !m.vertices.is_empty()
            && m.vertices.iter().all(|v| inside(v.pos))
        {
            n += 1;
            for v in &m.vertices {
                lo = lo.min(v.pos.x);
                hi = hi.max(v.pos.x);
            }
        }
    }
    (lo, hi, n, r)
}

fn assert_covers(app: &StudioApp, shapes: &[ClippedShape], id: ClipId, what: &str) {
    let (lo, hi, n, r) = waveform_extent(app, shapes, id);
    assert!(n >= 2, "{what}: a waveform band per channel, got {n} meshes in {r:?}");
    // One physical pixel of slack at either edge (the strip's anti-aliased ends).
    assert!(lo <= r[0] + 1.0, "{what}: the waveform starts at {lo}, the clip at {}: {:.0} points blank", r[0], lo - r[0]);
    assert!(hi >= r[2] - 1.0, "{what}: the waveform ends at {hi}, the clip at {}", r[2]);
}

/// `the_waveform_draws_through_the_floored_view_after_a_pre_count_zone_goes` (#793): with the view
/// left at the start of a pre-count zone that then goes (its track deleted), a file imported at
/// bar 1 draws its waveform over the clip's whole width at 1, 1.5 and 2 physical pixels a point,
/// plain and looped. Negative control: `Grid::new` reading `s.edit.zoom.scroll` again leaves the
/// first bar (213 points at this zoom) blank.
#[test]
fn the_waveform_draws_through_the_floored_view_after_a_pre_count_zone_goes() {
    let (_dir, path) = file("wave-origin-793");
    for ppp in [1.0, 1.5, 2.0] {
        let (mut app, ctx, mut time, midi) = with_zone();
        ctx.set_pixels_per_point(ppp);
        app.run("track.delete", json!({"tracks": [midi.0]})).unwrap();
        assert_eq!(app.engine.session().start(), 0, "the zone is gone with its track");
        assert_eq!(app.engine.session().edit.zoom.scroll, -BAR, "the stored scroll stays; it is floored on read");
        let id = import(&mut app, &path);
        frames(&mut app, &ctx, 2, &mut time);
        assert_eq!(app.arrange.layout.scroll, 0, "ppp {ppp}: the arrangement shows bar 1 at its left edge");
        let shapes = frame_shapes(&mut app, &ctx, &mut time);
        assert_eq!(ctx.pixels_per_point(), ppp);
        assert_covers(&app, &shapes, id, &format!("ppp {ppp}"));
        // A looped clip draws each cycle through the same mapping.
        let half = FRAMES as Samples / 2;
        app.engine.session_mut().find_clip_mut(id).unwrap().set_loop(Some(ClipLoop { start: 0, end: half }));
        frames(&mut app, &ctx, 1, &mut time);
        let shapes = frame_shapes(&mut app, &ctx, &mut time);
        assert_covers(&app, &shapes, id, &format!("ppp {ppp}, looped"));
    }
}

/// Sibling (#793): the take being recorded draws its live peaks through the same view, so with the
/// stored scroll left a bar before a session that starts at bar 1, a take from bar 1 draws from
/// the left edge of its strip. Negative control: as the main test's (the same `Grid::new`).
#[test]
fn the_live_take_draws_through_the_floored_view() {
    let mut s = transit_model::Session::default();
    s.edit.zoom.scroll = -BAR;
    s.edit.zoom.samples_per_px = SPP;
    assert_eq!(s.start(), 0);
    let map = crate::arrange::Map { x0: 20.0, scroll: s.start().max(s.edit.zoom.scroll), spp: SPP, grid: Default::default() };
    let body = egui::Rect::from_min_max(egui::pos2(20.0, 20.0), egui::pos2(620.0, 80.0));
    let blocks = vec![vec![(-0.5f32, 0.5f32); 4_096]; 2];
    let block_len = transit_playback::record::LIVE_BLOCK as f64;
    for ppp in [1.0, 1.5, 2.0] {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(ppp);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            crate::waveform::draw_live(&ui.painter().with_clip_rect(body), &s, map, 0.0, block_len, &blocks, body, egui::Color32::WHITE);
        });
        out.textures_delta.clear();
        let xs: Vec<f32> = out
            .shapes
            .iter()
            .filter_map(|c| if let Shape::Mesh(m) = &c.shape { Some(m) } else { None })
            .flat_map(|m| m.vertices.iter().map(|v| v.pos.x))
            .collect();
        let lo = xs.iter().copied().fold(f32::INFINITY, f32::min);
        assert!(lo <= body.min.x + 1.0, "ppp {ppp}: the live take starts at {lo}, its strip at {}", body.min.x);
    }
}

/// Siblings (#793): while the zone is there the stored scroll is the view, so a clip at bar 1 and
/// a clip that itself starts in the zone draw whole; this held before the fix too.
#[test]
fn the_waveform_covers_its_clip_while_a_pre_count_zone_is_there() {
    let (_dir, path) = file("wave-origin-793-zone");
    for ppp in [1.0, 1.5, 2.0] {
        let (mut app, ctx, mut time, _) = with_zone();
        ctx.set_pixels_per_point(ppp);
        let id = import(&mut app, &path);
        frames(&mut app, &ctx, 2, &mut time);
        assert_eq!(app.arrange.layout.scroll, -BAR);
        let shapes = frame_shapes(&mut app, &ctx, &mut time);
        assert_covers(&app, &shapes, id, &format!("ppp {ppp}, at bar 1 with the zone"));
        // The clip moved into the zone: it starts half a bar before bar 1.
        app.engine.session_mut().find_clip_mut(id).unwrap().start = -BAR / 2;
        frames(&mut app, &ctx, 1, &mut time);
        let shapes = frame_shapes(&mut app, &ctx, &mut time);
        assert_covers(&app, &shapes, id, &format!("ppp {ppp}, starting in the zone"));
    }
}
