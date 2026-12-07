//! The strip's send rows: the "P" of a pre-fader send (Mono 10) and the target's name (Sans 11)
//! sit by their caps on the row's vertical center, not by their line boxes, with both baselines and
//! both starts on whole device pixels, at 1.0, 1.5 and 2.0 pixels per point in the shipped fonts.
//! A row with no "P" places its name the same way, so the names of a strip's rows line up. The
//! horizontal layout is the row's own: the "P" at the name slot's left edge, the name 4 points on.

use super::channel::{CONTROL, SMALL_VALUE};
use crate::tests::*;
use crate::widgets::caps_pair_tests::{PPPS, Run, assert_pair, caps_center, runs};

/// A full mixer with two sends on each of two strips (the strips sit at different x, so a start
/// that is not snapped lands off a pixel on one of them), the first pre-fader, painted at `ppp`;
/// returns each strip's send rows and the painted runs of the last frame.
fn rig(ppp: f32) -> (Vec<Vec<crate::mixer::SendRow>>, Vec<Run>) {
    let (mut app, ctx, mut time, t) = mixer_app();
    ctx.set_fonts(crate::fonts::bundled_for_tests());
    ctx.set_pixels_per_point(ppp);
    let t2 = new_track(&mut app, json!({"kind": "audio", "format": "stereo", "name": "Vox"}));
    for t in [t, t2] {
        app.new_fx_channel(Some(t), 0.0).unwrap();
        app.new_fx_channel(Some(t), 0.0).unwrap();
        app.set_send_pre(t, 0, true).unwrap();
    }
    app.focus(t);
    full_mixer(&mut app, &ctx, &mut time);
    let mut painted = Vec::new();
    for _ in 0..4 {
        time += 1.0 / 60.0;
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 800.0))),
            time: Some(time),
            ..Default::default()
        };
        let mut raw = raw;
        app.raw_input_hook(&mut raw);
        let mut out = ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        painted = runs(&out.shapes);
    }
    (vec![strip(&app, t).sends, strip(&app, t2).sends], painted)
}

fn inside(r: &Run, row: [f32; 4]) -> bool {
    r.baseline > row[1] && r.baseline < row[3] && r.left >= row[0] && r.left < row[2]
}

#[test]
fn the_p_and_the_name_share_the_rows_caps_center_on_whole_pixels() {
    for ppp in PPPS {
        let (strips, painted) = rig(ppp);
        for rows in strips {
            assert!(rows.len() >= 2 && rows[0].pre_fader && !rows[1].pre_fader, "a pre-fader send, then a post-fader one");
            let row = rows[0].rect;
            let p = painted.iter().find(|r| r.text == "P" && inside(r, row)).expect("the P is painted in the pre-fader row");
            let name = painted.iter().find(|r| r.text == rows[0].target && inside(r, row)).expect("the name is painted in the row");
            assert_pair("pre-fader send", ppp, (row[1] + row[3]) / 2.0, (name, &CONTROL), (p, &SMALL_VALUE));
            // The row's own horizontal layout: the P at the name slot (6 points in), the name one
            // 4 point gap after it.
            assert!((p.left - (row[0] + 6.0)).abs() <= 0.5 / ppp + 1e-3, "the P starts at the name slot: {} vs {}", p.left, row[0] + 6.0);
            let gap = name.left - p.right;
            assert!((gap - 4.0).abs() <= 1.0 / ppp + 0.05, "the name follows the P by {gap} at {ppp}");
        }
    }
}

#[test]
fn a_row_with_no_p_sets_its_name_by_the_caps_too() {
    for ppp in PPPS {
        let (strips, painted) = rig(ppp);
        for rows in strips {
            let row = rows[1].rect;
            let name = painted.iter().find(|r| r.text == rows[1].target && inside(r, row)).expect("the name is painted in the row");
            let center = (row[1] + row[3]) / 2.0;
            assert!((caps_center(name, &CONTROL) - center).abs() <= 0.5 / ppp + 1e-3, "the name's caps center vs the row's {center} at {ppp}");
            assert!((name.baseline * ppp - (name.baseline * ppp).round()).abs() < 1e-3, "the baseline is on a pixel ({})", name.baseline);
            assert!((name.left - (row[0] + 6.0)).abs() <= 0.5 / ppp + 1e-3, "the name starts at the name slot at {ppp}");
            assert!((name.left * ppp - (name.left * ppp).round()).abs() < 1e-3, "the name starts on a pixel ({}) at {ppp}", name.left);
        }
    }
}

#[test]
fn a_text_set_at_a_baseline_starts_on_a_whole_pixel_wherever_its_slot_starts() {
    // One `text_in_at_baseline` call in a bare frame, its slot starting at fractional x (and at odd
    // whole x, which is half a pixel at 1.5 pixels per point).
    for ppp in PPPS {
        for x in [10.0, 11.0, 10.3, 12.7] {
            let ctx = egui::Context::default();
            ctx.set_fonts(crate::fonts::bundled_for_tests());
            ctx.set_pixels_per_point(ppp);
            let mut painted = Vec::new();
            for _ in 0..4 {
                let mut out = ctx.run_ui(
                    egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0))), ..Default::default() },
                    |ui| {
                        crate::theme::probe_fonts(ui.ctx());
                        let p = ui.painter().clone();
                        let slot = egui::Rect::from_min_size(egui::pos2(x, 20.0), egui::vec2(80.0, 22.0));
                        super::channel::text_in_at_baseline(&p, &CONTROL, "FX 1", egui::Color32::WHITE, slot, 33.0);
                    },
                );
                out.textures_delta.clear();
                painted = runs(&out.shapes);
            }
            let r = painted.iter().find(|r| r.text == "FX 1").expect("the text is painted");
            assert!((r.left * ppp - (r.left * ppp).round()).abs() < 1e-3, "slot at {x}, {ppp} px per point: the start is on a pixel ({})", r.left);
            assert!((r.left - x).abs() <= 0.5 / ppp + 1e-3, "slot at {x}, {ppp} px per point: the start {} stays by the slot's edge", r.left);
            assert!((r.baseline - 33.0).abs() < 1e-3, "the baseline is where it was put ({})", r.baseline);
        }
    }
}
