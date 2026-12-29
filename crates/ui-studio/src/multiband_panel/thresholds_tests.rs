//! The threshold handles (#448; README, Multiband Dynamics, "Threshold meter" and "Gestures, keys and
//! names"): each is driven by the pointer and the keys and its parameter read back from the engine's
//! document; where it draws is checked against the stored values and the tokens at 1 and 1.5 pixels
//! per point, crossed and at one value included.

use super::test_rig::{T, mid};
use super::{BANDS, HandleRecord};
use crate::theme::TOKENS;
use crate::tokens::multiband as mb;
use serde_json::json;
use transit_model::{AutomationMode, TrackId};

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.02
}

/// The y of `db` on the threshold meter's scale of `well`.
fn y_of(well: [f32; 4], db: f32) -> f32 {
    well[3] - (db - mb::TM_RANGE_DB[0]) * mb::METER_HEIGHT / (mb::TM_RANGE_DB[1] - mb::TM_RANGE_DB[0])
}

fn handle(t: &T, tr: TrackId, param: &str) -> HandleRecord {
    t.panel(tr).bands.iter().flat_map(|b| b.thresholds.handles.clone()).find(|h| h.param == param).unwrap_or_else(|| panic!("{param}"))
}

/// The middle of a handle's line.
fn grip(h: &HandleRecord) -> (f32, f32) {
    mid(h.line)
}

/// Every parameter of the device as stored.
fn all(t: &T, tr: TrackId) -> Vec<(&'static str, f32)> {
    super::test_rig::info().params.iter().map(|p| (p.id, t.param(tr, p.id))).collect()
}

#[test]
fn a_drag_moves_its_own_threshold_by_the_scale_in_one_undo_step() {
    for ppp in [1.0, 1.5] {
        let (mut t, tr) = T::open();
        t.ctx.set_pixels_per_point(ppp);
        t.frames(3);
        for (band, _) in BANDS {
            for (field, dy) in [("thr_down", 24.0), ("thr_up", -24.0)] {
                let id = format!("{band}_{field}");
                let (before, was, undo) = (all(&t, tr), t.param(tr, &id), t.undo_len());
                let at = grip(&handle(&t, tr, &id));
                t.drag(at, (at.0 + 5.0, at.1 + dy), false);
                let want = was - dy * mb::HANDLE_DB_PER_POINT;
                assert!((t.param(tr, &id) - want).abs() < 0.051, "{id} @{ppp}: {} after {was}, want {want}", t.param(tr, &id));
                assert!(((t.param(tr, &id) * 10.0).round() / 10.0 - t.param(tr, &id)).abs() < 1e-4, "{id}: to 0.1 dB");
                assert_eq!(t.undo_len(), undo + 1, "{id}: one undo step");
                let others: Vec<_> = all(&t, tr).into_iter().zip(before.clone()).filter(|(now, was)| now != was).map(|(now, _)| now.0).collect();
                assert_eq!(others, [id.as_str()], "nothing else moves");
                t.run("edit.undo", json!({}));
                assert_eq!(all(&t, tr), before, "{id}: undone whole");
            }
        }
    }
}

#[test]
fn shift_drags_a_tenth_as_far_and_the_ends_of_the_scale_hold() {
    let (mut t, tr) = T::open();
    t.set(tr, "mid_thr_down", -30.0);
    let at = grip(&handle(&t, tr, "mid_thr_down"));
    t.drag(at, (at.0, at.1 - 40.0), true);
    assert!((t.param(tr, "mid_thr_down") + 28.5).abs() < 0.051, "40 points at a tenth: {}", t.param(tr, "mid_thr_down"));
    for (dy, want) in [(-300.0, 0.0), (300.0, -60.0)] {
        let at = grip(&handle(&t, tr, "mid_thr_down"));
        t.drag(at, (at.0, at.1 + dy), false);
        assert_eq!(t.param(tr, "mid_thr_down"), want);
        let h = handle(&t, tr, "mid_thr_down");
        assert!(close(grip(&h).1, y_of(t.panel(tr).bands[1].threshold, want)), "the handle sits at the end of the scale");
    }
}

#[test]
fn a_handle_its_value_and_its_zone_sit_at_the_stored_value_crossed_or_not() {
    for ppp in [1.0, 1.5] {
        let (mut t, tr) = T::open();
        t.ctx.set_pixels_per_point(ppp);
        for (down, up) in [(-20.0f32, -40.0f32), (-40.0, -20.0), (-30.0, -30.0), (-30.0, -32.0), (0.0, -60.0), (-60.0, 0.0)] {
            t.set(tr, "low_thr_down", down);
            t.set(tr, "low_thr_up", up);
            let what = format!("down {down}, up {up} @{ppp}");
            let b = t.panel(tr).bands[0].clone();
            let (well, [d, u]) = (b.threshold, [b.thresholds.handles[0].clone(), b.thresholds.handles[1].clone()]);
            assert_eq!((d.param.as_str(), u.param.as_str()), ("low_thr_down", "low_thr_up"), "{what}: by identity");
            for (h, db) in [(&d, down), (&u, up)] {
                let y = y_of(well, db);
                assert!(close(mid(h.line).1, y) && close(h.line[3] - h.line[1], mb::HANDLE_WIDTH), "{what}: {:?} against {y}", h.line);
                assert!(close(h.line[0], well[0] - mb::HANDLE_OVERHANG) && close(h.line[2], well[2] + mb::HANDLE_OVERHANG), "{what}");
                assert!(close(mid(h.tab).1, y) && close(h.tab[0], h.line[2]) && close(h.tab[2] - h.tab[0], mb::HANDLE_TAB[0]), "{what}");
                let text = format!("{db:.1}").replace('-', "\u{2212}");
                assert_eq!(h.value, text, "{what}");
                assert!((h.value_rect[2] - (well[0] - mb::TM_VALUE_GAP)).abs() < 0.51, "{what}: right-aligned in the value column");
            }
            // The zones: from Down to the top, from Up to the bottom, whatever their order.
            let [dz, uz] = b.thresholds.zones;
            let (top, bottom) = (well[1] + 1.0, well[3] - 1.0);
            match dz {
                Some(z) => assert!(close(z[1], top) && close(z[3], y_of(well, down).clamp(top, bottom)), "{what}: {z:?}"),
                None => assert_eq!(down, 0.0, "{what}: only a Down Threshold at the top has no zone"),
            }
            match uz {
                Some(z) => assert!(close(z[3], bottom) && close(z[1], y_of(well, up).clamp(top, bottom)), "{what}: {z:?}"),
                None => assert_eq!(up, -60.0, "{what}: only an Up Threshold at the bottom has no zone"),
            }
            // The chevrons 7 inside their zones, where there is more than 14 of zone.
            for (c, y, inside, room) in [
                (b.thresholds.chevrons[0], y_of(well, down), -mb::ZONE_CHEVRON_INSET, y_of(well, down) - well[1]),
                (b.thresholds.chevrons[1], y_of(well, up), mb::ZONE_CHEVRON_INSET, well[3] - y_of(well, up)),
            ] {
                assert_eq!(c.is_some(), room > mb::ZONE_CHEVRON_MIN, "{what}: {room} of zone");
                assert!(c.is_none_or(|c| close(c[1], y + inside) && close(c[0], mid(well).0)), "{what}: {c:?}");
            }
            // The two values never overlap: 13 apart or more, the higher handle's above.
            let (dv, uv) = (mid(d.value_rect).1, mid(u.value_rect).1);
            assert!((dv - uv).abs() > mb::HANDLE_VALUE_MIN_PITCH - 0.7, "{what}: values at {dv} and {uv}");
            assert_eq!(dv < uv, down >= up, "{what}");
        }
    }
}

#[test]
fn a_lane_moves_the_handle_and_nothing_else_is_drawn_for_it() {
    let (mut t, tr) = T::open();
    let marks = |t: &T| (t.panel(tr).bands[1].thresholds.handles.len(), t.shapes.len());
    let before = marks(&t);
    t.app.set_automation_mode(tr, AutomationMode::Read).unwrap();
    for at in [0, 200_000] {
        t.run("automation.set_point", json!({"track": tr.0, "param": "plugin:a:mid_thr_up", "at": at, "value": -10.0}));
    }
    t.app.set_cursor(50_000, Some(tr));
    t.frames(3);
    let h = handle(&t, tr, "mid_thr_up");
    assert_eq!(h.value, "\u{2212}10.0");
    assert!(close(mid(h.line).1, y_of(t.panel(tr).bands[1].threshold, -10.0)), "the handle follows the lane");
    assert_ne!(t.param(tr, "mid_thr_up"), -10.0, "the stored value is unchanged");
    assert_eq!(marks(&t).0, before.0);
    t.app.set_automation_mode(tr, AutomationMode::Off).unwrap();
    t.frames(3);
    assert_ne!(handle(&t, tr, "mid_thr_up").value, "\u{2212}10.0", "negative control: without the lane, the stored value");
}

#[test]
fn a_press_takes_the_nearer_line_and_at_one_value_its_upper_half_is_down() {
    let (mut t, tr) = T::open();
    let press = |t: &mut T, dy: f32| {
        t.set(tr, "high_thr_down", -30.0);
        t.set(tr, "high_thr_up", -30.0);
        let at = grip(&handle(t, tr, "high_thr_down"));
        let from = (at.0, at.1 + dy);
        t.drag(from, (from.0, from.1 - 16.0), false);
        (t.param(tr, "high_thr_down"), t.param(tr, "high_thr_up"))
    };
    assert_eq!(press(&mut t, -3.0), (-24.0, -30.0), "the upper half");
    assert_eq!(press(&mut t, 3.0), (-30.0, -24.0), "the lower half");
    // Each value takes its own handle: Down's is the upper one.
    t.set(tr, "high_thr_down", -30.0);
    t.set(tr, "high_thr_up", -30.0);
    let v = mid(handle(&t, tr, "high_thr_up").value_rect);
    t.drag(v, (v.0, v.1 - 16.0), false);
    assert_eq!((t.param(tr, "high_thr_down"), t.param(tr, "high_thr_up")), (-30.0, -24.0), "by its value");
}

#[test]
fn a_press_elsewhere_in_the_well_does_nothing_and_the_clip_cell_wins_over_a_handle() {
    let (mut t, tr) = T::open();
    t.set(tr, "low_thr_down", 0.0);
    t.set(tr, "low_thr_up", -60.0);
    let (before, undo) = (all(&t, tr), t.undo_len());
    let well = t.panel(tr).bands[0].threshold;
    // On either side of the middle, toward where the nearer handle can go.
    let at = mid(well);
    for (from, by) in [(-5.0, 30.0), (5.0, -30.0)] {
        t.drag((at.0, at.1 + from), (at.0, at.1 + from + by), false);
        assert_eq!((all(&t, tr), t.undo_len()), (before.clone(), undo), "{from} from the middle");
    }
    // The clip cell is 6 above the well, where the Down Threshold would reach at 0 dB (8 above).
    let clip = t.panel(tr).bands[0].clip;
    let cell = (mid(clip).0, clip[3] - 0.5);
    assert_eq!(handle(&t, tr, "low_thr_down").hit[1], clip[3], "up to the cell");
    t.drag(cell, (cell.0, cell.1 + 30.0), false);
    assert_eq!((all(&t, tr), t.undo_len()), (before, undo));
}

#[test]
fn a_double_click_resets_the_line_and_types_into_the_value() {
    let (mut t, tr) = T::open();
    let default = super::test_rig::info().param("mid_thr_down").unwrap().default;
    t.set(tr, "mid_thr_down", -41.3);
    let undo = t.undo_len();
    let at = grip(&handle(&t, tr, "mid_thr_down"));
    t.click(at, 2);
    assert_eq!((t.param(tr, "mid_thr_down"), t.undo_len()), (default, undo + 1), "a double-click on the line resets");
    let field = |t: &T| {
        let id = super::thresholds::handle_id(t.window(tr).uid, "mid_thr_down").with("editing");
        t.ctx.data(|d| d.get_temp::<String>(id))
    };
    let open = |t: &mut T| {
        let v = mid(handle(t, tr, "mid_thr_down").value_rect);
        t.click(v, 2);
        assert!(field(t).is_some(), "a double-click on the value opens its field");
    };
    t.set(tr, "mid_thr_down", -41.3);
    open(&mut t);
    assert_eq!(field(&t).as_deref(), Some("-41.3 dB"), "on the stored value in its base unit");
    let undo = t.undo_len();
    t.key("Enter");
    assert_eq!((t.param(tr, "mid_thr_down"), t.undo_len()), (-41.3, undo), "unchanged: nothing is written");
    for (text, want) in [("-12.5", -12.5), ("\u{2212}33 dB", -33.0), ("-90", -60.0), ("6", 0.0)] {
        open(&mut t);
        let undo = t.undo_len();
        t.retype(text);
        t.key("Enter");
        assert_eq!((t.param(tr, "mid_thr_down"), t.undo_len()), (want, undo + 1), "{text:?}");
    }
    open(&mut t);
    t.retype("-5");
    t.key("Escape");
    assert_eq!((t.param(tr, "mid_thr_down"), field(&t)), (0.0, None), "Escape gives the typing up");
    assert_eq!(t.window(tr).key.0, tr, "and leaves the window open");
}

#[test]
fn the_keys_step_a_handle_with_the_focus_and_the_one_last_pressed() {
    let (mut t, tr) = T::open();
    let id = super::thresholds::handle_id(t.window(tr).uid, "low_thr_up").with("focus");
    let start = -40.0;
    t.set(tr, "low_thr_up", start);
    t.ctx.memory_mut(|m| m.request_focus(id));
    t.frames(2);
    let undo = t.undo_len();
    t.key("ArrowUp");
    assert_eq!(t.param(tr, "low_thr_up"), start + 1.0);
    t.key("ArrowDown");
    t.send("ui.key", json!({"key": "ArrowDown", "shift": true}));
    assert!((t.param(tr, "low_thr_up") - (start - 0.1)).abs() < 1e-4, "{}", t.param(tr, "low_thr_up"));
    assert_eq!(t.undo_len(), undo + 3, "a pause between presses starts a new step");
    assert_eq!(t.ctx.memory(|m| m.focused()), Some(id), "the arrows never move the focus on");
    // Presses in consecutive frames are one undo step.
    let undo = t.undo_len();
    for _ in 0..5 {
        for pressed in [true, false] {
            let key = egui::Key::ArrowUp;
            t.app.synthetic.push(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Default::default() });
        }
    }
    t.frames(12);
    assert!((t.param(tr, "low_thr_up") - (start + 4.9)).abs() < 1e-3, "{}", t.param(tr, "low_thr_up"));
    assert_eq!(t.undo_len(), undo + 1, "merged");
    // Delete resets, Enter types.
    t.key("Delete");
    assert_eq!(t.param(tr, "low_thr_up"), super::test_rig::info().param("low_thr_up").unwrap().default);
    t.key("Enter");
    t.retype("-55");
    t.key("Enter");
    assert_eq!(t.param(tr, "low_thr_up"), -55.0);
    // After a click the arrows move the handle too, without taking the keyboard focus.
    t.ctx.memory_mut(|m| m.surrender_focus(id));
    let at = grip(&handle(&t, tr, "low_thr_down"));
    let was = t.param(tr, "low_thr_down");
    t.click(at, 1);
    assert_eq!(t.ctx.memory(|m| m.focused()), None, "Space still plays");
    t.key("ArrowUp");
    assert_eq!(t.param(tr, "low_thr_down"), was + 1.0);
    // Until a press lands elsewhere.
    let header = mid(t.panel(tr).bands[0].name_rect);
    t.click(header, 1);
    t.key("ArrowUp");
    assert_eq!(t.param(tr, "low_thr_down"), was + 1.0);
}

/// The handle last pressed takes the arrow keys only while its window shows it: every way the panel
/// goes away ends that, so a panel that comes back moves nothing before a press.
#[test]
fn a_handle_gives_up_the_arrow_keys_when_its_window_closes_collapses_or_moves_on() {
    type Route = (&'static str, fn(&mut T, TrackId));
    let routes: [Route; 5] = [
        ("Escape", |t, _| {
            t.key("Escape");
            assert!(t.app.builtin_editor.windows.is_empty(), "closed");
            t.open_card(0);
        }),
        ("Close All Editors", |t, _| {
            t.run("window.close_editors", json!({}));
            assert!(t.app.builtin_editor.windows.is_empty(), "closed");
            t.open_card(0);
        }),
        ("the insert's own window closed by the app", |t, tr| {
            t.app.close_editor((tr, super::test_rig::SLOT));
            t.frames(3);
            t.open_card(0);
        }),
        ("collapse", |t, _| {
            t.run("window.collapse_editors", json!({}));
            t.run("window.expand_editors", json!({}));
        }),
        ("follow selection", |t, tr| {
            let other = t.device_track();
            assert_eq!(t.app.builtin_editor.windows[0].key.0, other, "the window went to the other track's device");
            t.app.focus(tr);
            t.frames(4);
        }),
    ];
    for (route, away_and_back) in routes {
        let (mut t, tr) = T::open();
        t.app.ui.editor_follow.push((tr, super::test_rig::SLOT));
        let at = grip(&handle(&t, tr, "low_thr_down"));
        let was = t.param(tr, "low_thr_down");
        t.click(at, 1);
        t.key("ArrowUp");
        assert_eq!(t.param(tr, "low_thr_down"), was + 1.0, "{route}: negative control: the pressed handle takes the key");
        away_and_back(&mut t, tr);
        assert_eq!(t.panel(tr).bands.len(), 3, "{route}: the panel is back");
        t.key("ArrowUp");
        assert_eq!(t.param(tr, "low_thr_down"), was + 1.0, "{route}: no press yet, so nothing moves");
    }
}

#[test]
fn a_command_wheel_steps_the_handle_under_the_pointer_and_a_plain_one_does_not() {
    let (mut t, tr) = T::open();
    let at = grip(&handle(&t, tr, "high_thr_down"));
    let was = t.param(tr, "high_thr_down");
    let undo = t.undo_len();
    let wheel = |t: &mut T, command: bool, shift: bool| {
        t.send("ui.scroll", json!({"x": at.0, "y": at.1, "dy": 1.0, "unit": "line", "steps": 1, "command": command, "shift": shift}));
    };
    wheel(&mut t, false, false);
    assert_eq!((t.param(tr, "high_thr_down"), t.undo_len()), (was, undo), "a plain wheel is not the handle's");
    wheel(&mut t, true, false);
    let coarse = t.param(tr, "high_thr_down") - was;
    assert!((coarse - mb::HANDLE_WHEEL_DB[0]).abs() < 0.011, "one notch: {coarse}");
    wheel(&mut t, true, true);
    let fine = t.param(tr, "high_thr_down") - was - coarse;
    assert!((fine - mb::HANDLE_WHEEL_DB[1]).abs() < 0.011, "one fine notch: {fine}");
}

#[test]
fn a_band_that_is_off_dims_its_handles_not_its_levels_and_they_still_move() {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    t.set(tr, "mid_on", 0.0);
    tap.push_band_meters(&transit_dsp::BandMeters { bands: [[0.0, 0.0, 0.5, 0.5]; 3], io: [[0.0; 2]; 2] });
    t.frames(1);
    let inks = |t: &T, r: [f32; 4]| {
        let mut found = Vec::new();
        t.shapes.iter().for_each(|c| fills(&c.shape, r, &mut found));
        found
    };
    let faded = |c: egui::Color32| c.gamma_multiply(crate::tokens::alpha::DISABLED_SECTION);
    let (off, on) = (handle(&t, tr, "mid_thr_down"), handle(&t, tr, "low_thr_down"));
    assert_eq!((inks(&t, off.tab), inks(&t, on.tab)), (vec![faded(TOKENS.signal)], vec![TOKENS.signal]));
    let bar = t.panel(tr).bands[1].level.output.unwrap();
    assert_eq!(inks(&t, bar), [TOKENS.meter_ok], "the level at full strength");
    let (at, was) = (grip(&off), t.param(tr, "mid_thr_down"));
    t.drag(at, (at.0, at.1 + 16.0), false);
    assert!((t.param(tr, "mid_thr_down") - (was - 6.0)).abs() < 0.051, "still editable");
    // Bypassed, the panel dims as a whole and the handle stays where it is and editable.
    t.app.toggle_bypass(tr, super::test_rig::SLOT).unwrap();
    t.frames(2);
    let h = handle(&t, tr, "low_thr_down");
    assert_eq!((inks(&t, h.tab), h.line), (vec![faded(TOKENS.signal)], on.line));
}

/// The inks of the rects painted exactly over `r`.
fn fills(s: &egui::Shape, r: [f32; 4], out: &mut Vec<egui::Color32>) {
    match s {
        egui::Shape::Rect(q) if crate::widgets::r4(q.rect).iter().zip(r).all(|(a, b)| close(*a, b)) => out.push(q.fill),
        egui::Shape::Vec(v) => v.iter().for_each(|x| fills(x, r, out)),
        _ => {}
    }
}
