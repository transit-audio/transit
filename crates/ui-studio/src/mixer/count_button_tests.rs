//! The short strip's count buttons (`FX n`, `Snd n`): the label and its count suffix share one
//! vertical center (their caps') and the pair is centered in the button as one group, at 1.0, 1.5 and 2.0 pixels per
//! point, in the shipped Plex fonts. Device-free: one `count_button` call in a bare egui frame,
//! its two painted galleys read back from the frame's shapes.

use super::channel::{CONTROL, SMALL_VALUE};
use super::inserts::count_button;
use egui::epaint::Shape;

/// One painted galley: where its baseline sits and the horizontal extent of its glyph advances.
struct Run {
    baseline: f32,
    left: f32,
    right: f32,
}

/// The button's rect, then the label's and the count's painted runs.
fn paint(ppp: f32, label: &str, count: usize) -> (egui::Rect, Run, Run) {
    let ctx = egui::Context::default();
    ctx.set_fonts(crate::fonts::bundled_for_tests());
    ctx.set_pixels_per_point(ppp);
    let r = egui::Rect::from_min_size(egui::pos2(100.0, 60.0), egui::vec2(60.0, 22.0));
    let mut runs = Vec::new();
    // Frames until the fonts apply and the shapes hold the two texts.
    for _ in 0..4 {
        let mut out = ctx.run_ui(
            egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0))), ..Default::default() },
            |ui| {
                crate::theme::probe_fonts(ui.ctx());
                let clip = ui.clip_rect();
                let p = ui.painter().clone();
                count_button(ui, &p, clip, r, egui::Id::new("count"), label, count);
            },
        );
        out.textures_delta.clear();
        runs = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => {
                    let row = t.galley.rows.first()?;
                    let g = row.row.glyphs.first()?;
                    let last = row.row.glyphs.last()?;
                    Some(Run {
                        baseline: t.pos.y + row.pos.y + g.pos.y,
                        left: t.pos.x + row.pos.x + g.pos.x,
                        right: t.pos.x + row.pos.x + last.pos.x + last.advance_width,
                    })
                }
                _ => None,
            })
            .collect();
    }
    assert_eq!(runs.len(), 2, "the label and the count are the two texts painted");
    let count_run = runs.pop().unwrap();
    let label_run = runs.pop().unwrap();
    (r, label_run, count_run)
}

/// Plex's cap height in ems (the font files' `sCapHeight`, 698 of 1000), the same for Sans and Mono.
const CAP: f32 = 0.698;
const CASES: [(&str, usize); 6] = [("FX", 0), ("FX", 1), ("FX", 12), ("Snd", 0), ("Snd", 2), ("Snd", 10)];
const PPPS: [f32; 3] = [1.0, 1.5, 2.0];

#[test]
fn the_count_shares_the_labels_vertical_center() {
    // The caps' centers (half the cap height above each baseline), within the half pixel a
    // whole-pixel baseline can be off by.
    for ppp in PPPS {
        for (label, count) in CASES {
            let (_, l, n) = paint(ppp, label, count);
            let (lc, nc) = (l.baseline - CAP * CONTROL.size / 2.0, n.baseline - CAP * SMALL_VALUE.size / 2.0);
            assert!((lc - nc).abs() <= 0.5 / ppp + 1e-3, "{label} {count} at {ppp} px per point: caps centers {lc} (label) vs {nc} (count)");
        }
    }
}

#[test]
fn the_label_is_centered_on_the_button_vertically() {
    for ppp in PPPS {
        for (label, count) in CASES {
            let (r, l, _) = paint(ppp, label, count);
            let lc = l.baseline - CAP * CONTROL.size / 2.0;
            assert!((lc - r.center().y).abs() <= 0.5 / ppp + 1e-3, "{label} {count} at {ppp}: caps center {lc} vs button {}", r.center().y);
            assert!(
                (l.baseline * ppp - (l.baseline * ppp).round()).abs() < 1e-3,
                "{label} {count} at {ppp}: the baseline is on a pixel ({})",
                l.baseline
            );
        }
    }
}

#[test]
fn the_pair_is_centered_as_one_group_on_whole_pixels() {
    for ppp in PPPS {
        for (label, count) in CASES {
            let (r, l, n) = paint(ppp, label, count);
            let group = (l.left + n.right) / 2.0;
            // Snapping the label's start and the count's start moves the group by at most a pixel.
            assert!((group - r.center().x).abs() <= 1.0 / ppp + 1e-3, "{label} {count} at {ppp}: group center {group} vs button {}", r.center().x);
            assert!((l.left * ppp - (l.left * ppp).round()).abs() < 1e-3, "{label} {count} at {ppp}: the label starts on a pixel ({})", l.left);
            assert!((n.left * ppp - (n.left * ppp).round()).abs() < 1e-3, "{label} {count} at {ppp}: the count starts on a pixel ({})", n.left);
        }
    }
}
