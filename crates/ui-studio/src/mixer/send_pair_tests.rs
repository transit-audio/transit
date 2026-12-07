//! The strip's send rows: the "P" of a pre-fader send (Mono 10) and the target's name (Sans 11)
//! sit by their caps on the row's vertical center, not by their line boxes, with both baselines and
//! both starts on whole device pixels, at 1.0, 1.5 and 2.0 pixels per point in the shipped fonts.
//! A row with no "P" places its name the same way, so the names of a strip's rows line up. The
//! horizontal layout is the row's own: the "P" at the name slot's left edge, the name 4 points on.

use super::channel::{CONTROL, SMALL_VALUE};
use crate::tests::*;
use crate::widgets::caps_pair_tests::{PPPS, Run, assert_pair, caps_center, runs};

/// A full mixer with two sends on one strip, the first pre-fader, painted at `ppp`; returns the
/// two rows and the painted runs of the last frame.
fn rig(ppp: f32) -> (Vec<crate::mixer::SendRow>, Vec<Run>) {
    let (mut app, ctx, mut time, t) = mixer_app();
    ctx.set_fonts(crate::fonts::bundled_for_tests());
    ctx.set_pixels_per_point(ppp);
    app.new_fx_channel(Some(t), 0.0).unwrap();
    app.new_fx_channel(Some(t), 0.0).unwrap();
    app.set_send_pre(t, 0, true).unwrap();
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
    (strip(&app, t).sends, painted)
}

fn inside(r: &Run, row: [f32; 4]) -> bool {
    r.baseline > row[1] && r.baseline < row[3] && r.left >= row[0] && r.left < row[2]
}

#[test]
fn the_p_and_the_name_share_the_rows_caps_center_on_whole_pixels() {
    for ppp in PPPS {
        let (rows, painted) = rig(ppp);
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

#[test]
fn a_row_with_no_p_sets_its_name_by_the_caps_too() {
    for ppp in PPPS {
        let (rows, painted) = rig(ppp);
        let row = rows[1].rect;
        let name = painted.iter().find(|r| r.text == rows[1].target && inside(r, row)).expect("the name is painted in the row");
        let center = (row[1] + row[3]) / 2.0;
        assert!((caps_center(name, &CONTROL) - center).abs() <= 0.5 / ppp + 1e-3, "the name's caps center vs the row's {center} at {ppp}");
        assert!((name.baseline * ppp - (name.baseline * ppp).round()).abs() < 1e-3, "the baseline is on a pixel ({})", name.baseline);
        assert!((name.left - (row[0] + 6.0)).abs() <= 0.5 / ppp + 1e-3, "the name starts at the name slot at {ppp}");
    }
}
