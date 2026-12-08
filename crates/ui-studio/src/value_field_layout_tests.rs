//! The typed-value editor sizes itself the same way wherever it opens (#778, `docs/design/language`,
//! Value entry): one field line tall (`DENSE_CONTROL_HEIGHT`, or the cell when the cell is shorter),
//! centered on the readout it replaced, no wider than that readout's cell, and its text on the
//! line the closed readout's text was on. Driven like a user at 1.0, 1.5 and 2.0 pixels per point.

use crate::tests::*;
use serde_json::json;

const SCALES: [f32; 3] = [1.0, 1.5, 2.0];

/// Every text shape in `shapes` (nested ones included) as (text, center x, center y).
fn texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, f32, f32)> {
    fn walk(s: &egui::Shape, out: &mut Vec<(String, f32, f32)>) {
        match s {
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            egui::Shape::Text(t) => {
                let c = t.galley.rect.translate(t.pos.to_vec2()).center();
                out.push((t.galley.job.text.clone(), c.x, c.y));
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    shapes.iter().for_each(|s| walk(&s.shape, &mut out));
    out
}

/// The vertical center of the text `text` painted over `cell` (a little slack around it).
fn text_y(shapes: &[egui::epaint::ClippedShape], text: &str, cell: [f32; 4]) -> f32 {
    let found: Vec<f32> = texts(shapes)
        .into_iter()
        .filter(|(t, x, y)| t == text && *x >= cell[0] - 4.0 && *x <= cell[2] + 4.0 && *y >= cell[1] - 4.0 && *y <= cell[3] + 4.0)
        .map(|(_, _, y)| y)
        .collect();
    assert_eq!(found.len(), 1, "{text:?} painted once over {cell:?}: {found:?}");
    found[0]
}

/// Open the field on the readout `cell` and check its rectangle against the closed readout.
fn check(app: &mut crate::StudioApp, ctx: &egui::Context, time: &mut f64, name: &str, ppp: f32, cell: [f32; 4], closed_text: &str) {
    let closed_y = text_y(&frame_shapes(app, ctx, time), closed_text, cell);
    frames(app, ctx, 60, time);
    click_with(app, mid(cell), json!({"count": 2}));
    frames(app, ctx, 12, time);
    let open = app.inspect(ctx)["readout_edit"].clone();
    assert!(!open.is_null(), "{name} at {ppp}: the double-click opens the field");
    let rect: Vec<f32> = open["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect();
    let edit_text = open["text"].as_str().unwrap().to_string();
    let (h, cell_h) = (rect[3] - rect[1], cell[3] - cell[1]);
    let line = crate::tokens::layout::DENSE_CONTROL_HEIGHT.min(cell_h.max(16.0));
    assert!((h - line).abs() < 0.01, "{name} at {ppp}: the field is one line ({line}) tall, not {h} (the cell is {cell_h})");
    let (cy, ey) = ((cell[1] + cell[3]) / 2.0, (rect[1] + rect[3]) / 2.0);
    assert!((cy - ey).abs() <= 0.5, "{name} at {ppp}: centered where the readout was: {ey} vs {cy}");
    assert!(rect[2] - rect[0] <= cell[2] - cell[0] + 0.01, "{name} at {ppp}: no wider than the cell: {rect:?} vs {cell:?}");
    let open_y = text_y(&frame_shapes(app, ctx, time), &edit_text, [rect[0], rect[1], rect[2], rect[3]]);
    assert!((open_y - closed_y).abs() <= 1.0, "{name} at {ppp}: the text stays on its line: {open_y} vs {closed_y}");
    key(app, "Escape");
    frames(app, ctx, 6, time);
    assert!(app.mixer.edit.is_none(), "{name} at {ppp}: Escape closes the field");
}

#[test]
fn the_mixer_strips_typed_value_fields_are_one_line_tall_where_the_readout_was() {
    let (mut app, ctx, mut time, t) = mixer_app();
    app.new_fx_channel(Some(t), 0.0).unwrap();
    full_mixer(&mut app, &ctx, &mut time);
    for ppp in SCALES {
        ctx.set_pixels_per_point(ppp);
        frames(&mut app, &ctx, 4, &mut time);
        let s = strip(&app, t);
        check(&mut app, &ctx, &mut time, "pan", ppp, s.pan_readout_rect, &s.pan_text);
        check(&mut app, &ctx, &mut time, "gain", ppp, s.readout_rect, &s.volume_text);
        let row = s.sends[0].clone();
        check(&mut app, &ctx, &mut time, "strip send level", ppp, row.readout_rect, &row.level_text);
    }
}

#[test]
fn the_devices_rows_send_fields_are_one_line_tall_where_the_readout_was() {
    let (mut app, ctx, mut time, t) = mixer_app();
    app.new_fx_channel(Some(t), 0.0).unwrap();
    app.focus(t);
    app.ui.show_devices = true;
    for ppp in SCALES {
        ctx.set_pixels_per_point(ppp);
        frames(&mut app, &ctx, 4, &mut time);
        let row = app.mixer.devices.sends[0].clone();
        check(&mut app, &ctx, &mut time, "devices send level", ppp, row.readout_rect, &row.level_text);
        check(&mut app, &ctx, &mut time, "devices send pan", ppp, row.pan, &row.pan_text);
    }
}

#[test]
fn the_tempo_field_keeps_its_text_on_the_readouts_line() {
    let (mut app, ctx, mut time, _t) = mixer_app();
    for ppp in SCALES {
        ctx.set_pixels_per_point(ppp);
        frames(&mut app, &ctx, 4, &mut time);
        let cell = app.arrange.layout.transport["tempo"];
        let closed_y = text_y(&frame_shapes(&mut app, &ctx, &mut time), "120.00 BPM", cell);
        frames(&mut app, &ctx, 60, &mut time);
        click_with(&mut app, mid(cell), json!({"count": 2}));
        frames(&mut app, &ctx, 12, &mut time);
        assert!(app.tempo_ui.edit.is_some(), "{ppp}: the double-click opens the tempo field");
        let shapes = frame_shapes(&mut app, &ctx, &mut time);
        let open_y = text_y(&shapes, "120.00", cell);
        assert!((open_y - closed_y).abs() <= 1.0, "{ppp}: the tempo text stays on its line: {open_y} vs {closed_y}");
        key(&mut app, "Escape");
        frames(&mut app, &ctx, 6, &mut time);
        assert!(app.tempo_ui.edit.is_none(), "{ppp}: Escape closes the tempo field");
    }
}
