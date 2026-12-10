//! The Sampler views' waveform drawing is pixel-identical across the move onto the shared
//! waveform well (ADR 0056 slice 2, a pure move; ADR 0067 decision 12). The Slices bench and the
//! zone waveform are drawn for fixed fixtures at 1.0 and 1.5 pixels per point, and every shape
//! they paint, in paint order, is reduced to one digest: the clip rect and the shape's geometry,
//! fills and strokes exactly (`Debug` prints each `f32` in its shortest round-trip form, so two
//! values print alike only when they are bit-identical), and for text its string, position, size
//! and formats. The pinned digests were captured on the base before the move (commit 50bb27d2, in
//! a copy of the base with this file added) and proven on Linux; a deliberate change to either
//! view's drawing re-pins them, with the reason in its commit.
//!
//! The fixtures are generated here with integer arithmetic only (no `sin`), so the peaks and every
//! drawn coordinate are IEEE-exact on every platform.

use super::instrument::state::Span;
use super::instrument::zone_wave;
use super::slices::bench;
use super::slices::state::Loop;
use super::slices::{SlicesView, viewport::Viewport};
use crate::widgets::test_support::Rig;
use egui::epaint::ClippedShape;
use egui::{Rect, Shape, pos2, vec2};
use serde_json::json;
use transit_model::sampler_patch::LoopMode;
use transit_model::{SourceAudio, SourceId};

const FRAMES: usize = 4_000;

/// A stereo source of 4,000 frames at 44.1 kHz: a sawtooth that overshoots full scale on the left
/// (the drawing clamps it) and a slower triangle on the right, both from integer steps.
fn audio() -> SourceAudio {
    let left = (0..FRAMES).map(|i| ((i * 37) % 240) as f32 / 100.0 - 1.2).collect();
    let right = (0..FRAMES)
        .map(|i| {
            let k = (i % 400) as f32;
            if k < 200.0 { k / 250.0 - 0.4 } else { (400.0 - k) / 250.0 - 0.4 }
        })
        .collect();
    SourceAudio::new(transit_audio_io::AudioBuffer { sample_rate: 44_100, channels: vec![left, right] })
}

/// A Manual loop over the whole source in three slices, slice 2 selected by the view.
fn slice_loop() -> Loop {
    let slice = |id: u32, frame: u64, end: u64, pad: u8| json!({"id": id, "frame": frame, "end": end, "label": null, "pad": pad, "key": 35 + pad});
    serde_json::from_value(json!({
        "source": 1,
        "start": 0,
        "end": FRAMES,
        "rate": 44_100,
        "mode": "manual",
        "snap": true,
        "auto": [],
        "manual": [slice(1, 0, 1_000, 1), slice(2, 1_000, 2_500, 2), slice(3, 2_500, FRAMES as u64, 3)],
    }))
    .expect("a loop")
}

/// FNV-1a over the text, 64 bits.
fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

fn describe(shape: &Shape, out: &mut Vec<String>) {
    match shape {
        Shape::Vec(v) => v.iter().for_each(|s| describe(s, out)),
        Shape::Text(t) => out.push(format!(
            "Text {:?} {:?} size {:?} fallback {:?} override {:?} opacity {:?} angle {:?} underline {:?} sections {:?}",
            t.galley.text(),
            t.pos,
            t.galley.size(),
            t.fallback_color,
            t.override_text_color,
            t.opacity_factor,
            t.angle,
            t.underline,
            t.galley.job.sections,
        )),
        other => out.push(format!("{other:?}")),
    }
}

/// The digest and the count of every shape painted, in paint order.
fn digest(shapes: &[ClippedShape]) -> (u64, usize) {
    let mut lines = Vec::new();
    for s in shapes {
        let before = lines.len();
        describe(&s.shape, &mut lines);
        for line in &mut lines[before..] {
            *line = format!("clip {:?} {line}", s.clip_rect);
        }
    }
    (fnv(&lines.join("\n")), lines.len())
}

fn rig(ppp: f32) -> Rig {
    let r = Rig::new();
    r.ctx.set_pixels_per_point(ppp);
    r
}

/// The bench panel at an off-grid origin; `zoom` is the zoom level's index (0 is 1×).
fn bench_case(ppp: f32, zoom: usize, with_audio: bool) -> (u64, usize) {
    let audio = audio();
    let l = slice_loop();
    let mut view = SlicesView { selected: 1, viewport: Viewport { zoom, center: None }, ..SlicesView::default() };
    view.viewport.select(1_000, 2_500);
    let inputs = bench::Inputs::default();
    let mut r = rig(ppp);
    let (_, shapes) = r.shapes(|ui| {
        let h = bench::height(ui.painter());
        let rect = Rect::from_min_size(pos2(23.5, 31.25), vec2(613.0, h));
        bench::show(ui, 7, &mut view, Some(&l), with_audio.then_some(&audio), &inputs, transit_midi::MiddleC::C3, rect)
    });
    digest(&shapes)
}

/// The zone waveform with a forward loop and its crossfade, the region inside it.
fn zone_case(ppp: f32, with_audio: bool) -> (u64, usize) {
    let audio = audio();
    let w = zone_wave::WaveInputs {
        zone: 1,
        span: Span { source: Some(SourceId(1)), start: 500, end: 3_200, loop_start: 1_000, loop_end: 3_000 },
        frames: FRAMES as u64,
        rate: 44_100,
        loop_used: LoopMode::Forward,
        crossfade_used: 200,
        locked: false,
        audio: with_audio.then_some(&audio),
        handle_tip: "Drag to move",
        missing: None,
    };
    let mut drag = None;
    let mut r = rig(ppp);
    let (_, shapes) = r.shapes(|ui| zone_wave::show(ui, 7, &w, &mut drag, Rect::from_min_size(pos2(41.25, 57.5), vec2(437.3, 108.0))));
    digest(&shapes)
}

/// Every case's name with its digest and shape count.
fn digests() -> Vec<(String, (u64, usize))> {
    let mut out = Vec::new();
    for ppp in [1.0, 1.5] {
        out.push((format!("bench 1x at {ppp}"), bench_case(ppp, 0, true)));
        out.push((format!("bench 4x at {ppp}"), bench_case(ppp, 2, true)));
        out.push((format!("bench waiting at {ppp}"), bench_case(ppp, 0, false)));
        out.push((format!("zone at {ppp}"), zone_case(ppp, true)));
        out.push((format!("zone waiting at {ppp}"), zone_case(ppp, false)));
    }
    out
}

/// Captured on the base (50bb27d2) before the move.
const PINNED: [(&str, (u64, usize)); 10] = [
    ("bench 1x at 1", (0x7ef7_362a_a040_c7ec, 620)),
    ("bench 4x at 1", (0x824b_4537_526e_43b4, 606)),
    ("bench waiting at 1", (0x074b_d8bb_eb54_a98c, 43)),
    ("zone at 1", (0x7e64_fd21_762f_c7c8, 465)),
    ("zone waiting at 1", (0x375d_540c_fbe0_2fa4, 32)),
    ("bench 1x at 1.5", (0x4c9c_b06b_2000_8ca7, 910)),
    ("bench 4x at 1.5", (0x34f2_3977_a9c6_c9ff, 896)),
    ("bench waiting at 1.5", (0xb3ec_b6d0_7df1_b679, 43)),
    ("zone at 1.5", (0xc266_de5d_c22f_3539, 682)),
    ("zone waiting at 1.5", (0x303b_67dc_63a6_d289, 32)),
];

#[test]
fn the_sampler_views_paint_the_same_shapes_as_before_the_shared_well() {
    let got = digests();
    let want: Vec<(String, (u64, usize))> = PINNED.iter().map(|(n, d)| (n.to_string(), *d)).collect();
    assert_eq!(got, want);
}
