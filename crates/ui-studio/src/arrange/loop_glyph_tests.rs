//! The loop glyph as pixels: its shapes tessellated as the app's are, then sampled at pixel centers
//! as the renderer samples them (no window, no graphics device).
use super::*;
use egui::epaint::{ClippedPrimitive, Primitive};

/// A square picture, `side` pixels wide: premultiplied color and alpha, 0 to 1, in rows.
struct Canvas {
    side: usize,
    px: Vec<[f32; 4]>,
}

/// Twice the signed area of `a`, `b`, `p`: which side of the edge `p` is on.
fn edge(a: Pos2, b: Pos2, p: Pos2) -> f32 {
    (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)
}

/// What `paint` draws on a clear canvas `side` points square at `ppp` pixels per point.
fn render(side: f32, ppp: f32, paint: impl Fn(&egui::Painter)) -> Canvas {
    let ctx = egui::Context::default();
    let input = || egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(side, side))),
        viewports: std::iter::once((egui::ViewportId::ROOT, egui::ViewportInfo { native_pixels_per_point: Some(ppp), ..Default::default() }))
            .collect(),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input(), |ui| {
        paint(&ui.ctx().layer_painter(LayerId::new(Order::Foreground, Id::new("canvas"))));
    });
    out.textures_delta.clear();
    assert_eq!(out.pixels_per_point, ppp);
    let n = (side * ppp).round() as usize;
    let mut px = vec![[0.0_f32; 4]; n * n];
    for ClippedPrimitive { primitive, .. } in ctx.tessellate(out.shapes, ppp) {
        let Primitive::Mesh(mesh) = primitive else { continue };
        for t in mesh.indices.as_chunks::<3>().0 {
            let v = [0, 1, 2].map(|i| mesh.vertices[t[i] as usize]);
            let area = edge(v[0].pos, v[1].pos, v[2].pos);
            if area == 0.0 {
                continue;
            }
            for (i, dst) in px.iter_mut().enumerate() {
                // A hair off the center, so a center on a shared edge belongs to one triangle only.
                let p = pos2(((i % n) as f32 + 0.5003) / ppp, ((i / n) as f32 + 0.5007) / ppp);
                let w = [edge(v[1].pos, v[2].pos, p) / area, edge(v[2].pos, v[0].pos, p) / area, edge(v[0].pos, v[1].pos, p) / area];
                if w.iter().any(|w| *w < 0.0) {
                    continue;
                }
                let src: [f32; 4] = std::array::from_fn(|k| (0..3).map(|j| w[j] * f32::from(v[j].color.to_array()[k]) / 255.0).sum());
                for k in 0..4 {
                    dst[k] = src[k] + dst[k] * (1.0 - src[3]);
                }
            }
        }
    }
    Canvas { side: n, px }
}

/// The glyph at `size` points and half strength, off the pixel grid as a scrolled clip is: each
/// pixel's coverage of the color, over the glyph's box in pixels (left, top, right, bottom).
fn glyph(size: f32, ppp: f32) -> (Canvas, [f32; 4]) {
    let r = Rect::from_center_size(pos2(15.3, 14.8), vec2(size, size));
    let canvas = render(30.0, ppp, |p| draw_loop_corner(p, r, Color32::WHITE.gamma_multiply(0.5)));
    (canvas, r4(r).map(|v| v * ppp))
}

const SCALES: [f32; 4] = [1.0, 1.25, 1.5, 2.0];
const HALF: f32 = 128.0 / 255.0;

#[test]
fn a_dim_loop_glyph_is_one_even_tone_inside_its_box() {
    for size in [LOOP_GLYPH, LOOP_BADGE] {
        for ppp in SCALES {
            let (c, b) = glyph(size, ppp);
            let strongest = c.px.iter().map(|p| p[3]).fold(0.0, f32::max);
            assert!((strongest - HALF).abs() < 0.01, "{size} at {ppp}x: strokes add up where they overlap: {strongest}");
            for (i, _) in c.px.iter().enumerate().filter(|(_, p)| p[3] > 0.02) {
                let (x, y) = ((i % c.side) as f32, (i / c.side) as f32);
                assert!(
                    x >= b[0].floor() && y >= b[1].floor() && x < b[2].ceil() && y < b[3].ceil(),
                    "{size} at {ppp}x: ink at {x}, {y} outside {b:?}"
                );
            }
        }
    }
}

#[test]
fn the_loop_glyph_ring_ends_on_whole_pixels() {
    for size in [LOOP_GLYPH, LOOP_BADGE] {
        for ppp in SCALES {
            let (c, _) = glyph(size, ppp);
            // The strongest pixel of each column and row: the outermost inked ones are near full strength.
            let column = |x: usize| (0..c.side).map(|y| c.px[y * c.side + x][3]).fold(0.0, f32::max);
            let row = |y: usize| (0..c.side).map(|x| c.px[y * c.side + x][3]).fold(0.0, f32::max);
            let inked = |v: &f32| *v > 0.02;
            let left = (0..c.side).map(column).find(inked).expect("ink");
            let right = (0..c.side).rev().map(column).find(inked).expect("ink");
            let bottom = (0..c.side).rev().map(row).find(inked).expect("ink");
            for (side, v) in [("left", left), ("right", right), ("bottom", bottom)] {
                assert!(v > 0.9 * HALF, "{size} at {ppp}x: the ring's {side} edge is blurred: {v} of {HALF}");
            }
        }
    }
}
