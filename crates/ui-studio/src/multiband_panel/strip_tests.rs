//! The frequency strip in the panel (#448; README, Frequency strip and "The crossover spacing"): the
//! crossover handles driven by the pointer, the keys and typing, read back from the engine's document;
//! the spacing stop, the repair of a stored pair that breaks the spacing, the refusal in the note
//! row; where everything draws at 1 and 1.5 pixels per point, and when the responses are computed.

use super::test_rig::{SLOT, T, mid};
use super::{CrossoverRecord, StripRecord};
use crate::theme::TOKENS;
use crate::tokens::{frequency::strip as s, multiband as mb};
use crate::widgets::frequency_axis as axis;
use serde_json::json;
use transit_model::{AutomationMode, TrackId};

const LOW: usize = 0;
const HIGH: usize = 1;
const IDS: [&str; 2] = ["xover_low", "xover_high"];

fn strip(t: &T, tr: TrackId) -> StripRecord {
    t.panel(tr).crossovers
}

fn handle(t: &T, tr: TrackId, which: usize) -> CrossoverRecord {
    strip(t, tr).handles[which].clone()
}

fn plot(t: &T, tr: TrackId) -> egui::Rect {
    let r = t.panel(tr).strip;
    egui::Rect::from_min_max(egui::pos2(r[0], r[1]), egui::pos2(r[2], r[3]))
}

/// Both crossovers as stored.
fn stored(t: &T, tr: TrackId) -> [f32; 2] {
    IDS.map(|id| t.param(tr, id))
}

/// The frequencies the handles sit at.
fn shown(t: &T, tr: TrackId) -> [f32; 2] {
    [LOW, HIGH].map(|i| axis::hz_at(plot(t, tr), mid(handle(t, tr, i).line).0))
}

/// Within a thousandth.
fn near(a: f32, b: f32) -> bool {
    (a / b - 1.0).abs() < 1e-3
}

fn both_near(a: [f32; 2], b: [f32; 2]) -> bool {
    near(a[0], b[0]) && near(a[1], b[1])
}

/// A stored pair no command would accept, as a session file or a rack macro may leave it.
fn store(t: &mut T, tr: TrackId, pair: [f32; 2]) {
    let ins = t.app.engine.session_mut().track_mut(tr).unwrap().mixer.inserts[SLOT].as_mut().unwrap();
    for (id, v) in IDS.iter().zip(pair) {
        ins.params.insert((*id).into(), v);
    }
    t.frames(3);
}

/// Drags handle `which` to `hz`, and holds it there while `held` looks.
fn drag_to(t: &mut T, tr: TrackId, which: usize, hz: f32, held: impl FnOnce(&T)) {
    let from = mid(handle(t, tr, which).line);
    let to = axis::x_of(plot(t, tr), hz);
    t.press(from);
    for i in 1..=4 {
        t.move_to((from.0 + (to - from.0) * i as f32 / 4.0, from.1));
    }
    held(t);
    t.release((to, from.1));
}

#[test]
fn a_drag_follows_the_pointer_on_the_log_axis_and_moves_its_own_crossover() {
    for ppp in [1.0, 1.5] {
        let (mut t, tr) = T::open();
        t.ctx.set_pixels_per_point(ppp);
        t.frames(3);
        assert!(both_near(shown(&t, tr), [90.0, 2_500.0]), "at the defaults: {:?}", shown(&t, tr));
        for (which, hz) in [(LOW, 300.0), (HIGH, 7_000.0), (LOW, 40.0), (HIGH, 900.0)] {
            let (before, undo) = (stored(&t, tr), t.undo_len());
            drag_to(&mut t, tr, which, hz, |t| assert_eq!(strip(t, tr).stop, None, "no stop inside the range"));
            let now = stored(&t, tr);
            assert!(near(now[which], hz), "{} @{ppp}: {} for {hz}", IDS[which], now[which]);
            assert_eq!(now[1 - which], before[1 - which], "the other is left alone");
            assert!(both_near(shown(&t, tr), now), "the handles sit at the stored pair");
            assert_eq!(t.undo_len(), undo + 1, "one undo step");
            t.run("edit.undo", json!({}));
            assert_eq!(stored(&t, tr), before);
            t.run("edit.redo", json!({}));
        }
        // The band headers follow.
        assert_eq!(t.panel(tr).range_of("Mid"), super::hero::range_text(t.param(tr, "xover_low"), t.param(tr, "xover_high")));
    }
}

#[test]
fn shift_drags_a_tenth_as_far() {
    let (mut t, tr) = T::open();
    let x = mid(handle(&t, tr, HIGH).line);
    t.drag(x, (x.0 + 80.0, x.1), true);
    let want = axis::hz_at(plot(&t, tr), x.0 + 8.0);
    assert!(near(t.param(tr, "xover_high"), want), "{} for {want}", t.param(tr, "xover_high"));
}

#[test]
fn a_drag_stops_an_octave_from_the_other_handle_and_shows_the_stop_while_held() {
    let (mut t, tr) = T::open();
    t.set(tr, "xover_high", 1_000.0);
    drag_to(&mut t, tr, LOW, 900.0, |t| {
        assert_eq!(stored(t, tr), [500.0, 1_000.0], "half of Mid · High, which stays");
        let [line, words] = strip(t, tr).stop.expect("the stop shows while the drag is held at it");
        let (p, x) = (plot(t, tr), [LOW, HIGH].map(|i| mid(handle(t, tr, i).line).0));
        assert!((line[0] - x[0]).abs() < 0.01 && (line[2] - x[1]).abs() < 0.01, "it joins the handles");
        assert!((mid(line).1 - (p.max.y - s::STOP_FROM_BOTTOM)).abs() < 1.0);
        assert!(words[0] > x[0] && words[2] < x[1], "its words fit between them");
        assert_eq!(t.painted(mb::STOP_LABEL).len(), 1);
    });
    assert_eq!(strip(&t, tr).stop, None, "gone with the drag");
    drag_to(&mut t, tr, HIGH, 200.0, |t| {
        assert_eq!(stored(t, tr), [500.0, 1_000.0], "at twice Low · Mid already: nothing moves");
        assert!(strip(t, tr).stop.is_some());
    });
    // The ends of the parameters' own ranges are no spacing: no stop is drawn.
    t.set(tr, "xover_high", 12_000.0);
    drag_to(&mut t, tr, LOW, 5_000.0, |t| assert_eq!((stored(t, tr)[LOW], strip(t, tr).stop), (2_000.0, None)));
    drag_to(&mut t, tr, HIGH, 19_000.0, |t| assert_eq!((stored(t, tr)[HIGH], strip(t, tr).stop), (16_000.0, None)));
}

/// The README's worked examples: over a stored pair that breaks the spacing, the gesture's first write
/// sets both crossovers to what is shown, and the other handle never moves.
#[test]
fn a_gesture_over_an_invalid_stored_pair_repairs_it_without_moving_the_other_handle() {
    for (pair, which, hz, want) in [
        ([110.0, 200.0], LOW, 100.0, [100.0, 220.0]),
        ([2_000.0, 200.0], LOW, 1_500.0, [1_500.0, 4_000.0]),
        ([2_000.0, 200.0], HIGH, 5_000.0, [2_000.0, 5_000.0]),
    ] {
        let (mut t, tr) = T::open();
        store(&mut t, tr, pair);
        let (undo, other) = (t.undo_len(), handle(&t, tr, 1 - which).line);
        drag_to(&mut t, tr, which, hz, |t| assert_eq!(handle(t, tr, 1 - which).line, other, "{pair:?}: the other handle stays"));
        assert!(both_near(stored(&t, tr), want), "{pair:?}: {:?}", stored(&t, tr));
        assert_eq!(handle(&t, tr, 1 - which).line, other, "{pair:?}");
        assert_eq!(t.undo_len(), undo + 1, "{pair:?}: one undo step");
        assert_eq!(t.panel(tr).note, None, "{pair:?}: nothing was refused");
        t.run("edit.undo", json!({}));
        assert_eq!(stored(&t, tr), pair, "undone whole");
    }
    // The whole drag stops against where the other handle was: 110 Hz is half of the shown 220.
    let (mut t, tr) = T::open();
    store(&mut t, tr, [110.0, 200.0]);
    let from = mid(handle(&t, tr, LOW).line);
    let x = |t: &T, hz| axis::x_of(plot(t, tr), hz);
    t.press(from);
    let to = (x(&t, 100.0), from.1);
    t.move_to(to);
    assert!(both_near(stored(&t, tr), [100.0, 220.0]), "{:?}", stored(&t, tr));
    let to = (x(&t, 105.0), from.1);
    t.move_to(to);
    assert!(both_near(stored(&t, tr), [105.0, 220.0]), "{:?}", stored(&t, tr));
    let to = (x(&t, 180.0), from.1);
    t.move_to(to);
    assert!(both_near(stored(&t, tr), [110.0, 220.0]), "{:?}", stored(&t, tr));
    t.release(to);
}

/// Types `text` into the tag of handle `which`.
fn type_into(t: &mut T, tr: TrackId, which: usize, text: &str) {
    let tag = mid(handle(t, tr, which).tag);
    t.click(tag, 2);
    t.retype(text);
    t.key("Enter");
}

#[test]
fn a_typed_value_is_one_write_and_a_refusal_shows_the_engines_words_in_the_note_row() {
    let (mut t, tr) = T::open();
    let tag = mid(handle(&t, tr, HIGH).tag);
    t.click(tag, 2);
    let field = super::strip::handle_id(t.window(tr).uid, "xover_high").with("editing");
    assert_eq!(t.ctx.data(|d| d.get_temp::<String>(field)).as_deref(), Some("2500 Hz"), "on the stored value in its base unit");
    let undo = t.undo_len();
    t.key("Enter");
    assert_eq!((stored(&t, tr), t.undo_len()), ([90.0, 2_500.0], undo), "unchanged: nothing is written");
    type_into(&mut t, tr, HIGH, "3.2 kHz");
    assert_eq!((stored(&t, tr), t.undo_len()), ([90.0, 3_200.0], undo + 1));
    // Refused: the spacing against the stored other crossover.
    let tall = |t: &T| t.panel(tr).window[3] - t.panel(tr).window[1];
    let (height, detail) = (tall(&t), t.panel(tr).detail.bar[1]);
    type_into(&mut t, tr, LOW, "1700");
    assert_eq!((stored(&t, tr), t.undo_len()), ([90.0, 3_200.0], undo + 1), "nothing is written");
    let engine = t.app.run("mix.insert_param", json!({"track": tr.0, "slot": SLOT, "param": "xover_low", "value": 1700.0})).unwrap_err().to_string();
    let (words, r) = t.panel(tr).note.expect("the note row");
    assert!(engine.ends_with(&words) && words.contains("1600 Hz"), "{words:?} of {engine:?}");
    let row = crate::tokens::layout::PANEL_GAP + mb::NOTE_ROW;
    assert_eq!((tall(&t), t.panel(tr).detail.bar[1]), (height + row, detail + row), "the window takes the row in");
    let hero = t.panel(tr).hero;
    assert!(r[1] >= hero[3] && r[3] <= t.panel(tr).detail.bar[1] && r[0] >= hero[0] && r[2] <= hero[2], "between the hero and Band detail: {r:?}");
    // It stands until the next accepted edit on the panel.
    t.frames(200);
    assert!(t.panel(tr).note.is_some());
    type_into(&mut t, tr, LOW, "1500");
    assert_eq!((stored(&t, tr)[LOW], t.panel(tr).note, tall(&t)), (1_500.0, None, height));
    // Or until the window closes: opened again, it is gone.
    type_into(&mut t, tr, LOW, "1900");
    assert!(t.panel(tr).note.is_some());
    t.open_card(0);
    t.open_card(0);
    assert_eq!(t.panel(tr).note, None);
}

#[test]
fn a_reset_is_one_write_the_engine_may_refuse() {
    let (mut t, tr) = T::open();
    t.set(tr, "xover_low", 400.0);
    let line = mid(handle(&t, tr, LOW).line);
    t.click(line, 2);
    assert_eq!(stored(&t, tr), [90.0, 2_500.0]);
    t.set(tr, "xover_high", 4_000.0);
    t.set(tr, "xover_low", 2_000.0);
    let line = mid(handle(&t, tr, HIGH).line);
    t.click(line, 2);
    assert_eq!(stored(&t, tr), [2_000.0, 4_000.0], "2,500 Hz would sit within an octave of 2,000");
    assert!(t.panel(tr).note.unwrap().0.contains("4000 Hz"));
    // Accepted over an invalid stored pair, the other keeps its stored value and its handle goes there.
    store(&mut t, tr, [110.0, 200.0]);
    assert!(both_near(shown(&t, tr), [110.0, 220.0]));
    type_into(&mut t, tr, LOW, "100");
    assert_eq!(stored(&t, tr), [100.0, 200.0]);
    assert!(both_near(shown(&t, tr), [100.0, 200.0]));
}

#[test]
fn the_keys_and_the_wheel_step_a_part_of_an_octave_and_stop_at_the_spacing() {
    let (mut t, tr) = T::open();
    let id = super::strip::handle_id(t.window(tr).uid, "xover_low").with("focus");
    t.ctx.memory_mut(|m| m.request_focus(id));
    t.frames(2);
    t.key("ArrowRight");
    assert!(near(t.param(tr, "xover_low"), 90.0 * 2f32.powf(1.0 / 12.0)), "{}", t.param(tr, "xover_low"));
    t.key("ArrowLeft");
    t.send("ui.key", json!({"key": "ArrowLeft", "shift": true}));
    assert!(near(t.param(tr, "xover_low"), 90.0 * 2f32.powf(-1.0 / 96.0)), "{}", t.param(tr, "xover_low"));
    t.key("Delete");
    assert_eq!(t.param(tr, "xover_low"), 90.0);
    let line = mid(handle(&t, tr, LOW).line);
    t.send("ui.scroll", json!({"x": line.0, "y": line.1, "dy": -1.0, "unit": "line", "steps": 1, "command": true}));
    assert!(near(t.param(tr, "xover_low"), 90.0 * 2f32.powf(-1.0 / 12.0)), "{}", t.param(tr, "xover_low"));
    // A step past the stop lands on it, one at the stop does nothing, neither is refused.
    t.set(tr, "xover_high", 200.0);
    t.set(tr, "xover_low", 97.0);
    t.key("ArrowRight");
    let undo = t.undo_len();
    assert_eq!(stored(&t, tr), [100.0, 200.0]);
    t.key("ArrowRight");
    assert_eq!((stored(&t, tr), t.undo_len(), t.panel(tr).note), ([100.0, 200.0], undo, None));
    // A step over an invalid stored pair repairs it as a drag does.
    store(&mut t, tr, [110.0, 200.0]);
    t.key("ArrowLeft");
    assert!(both_near(stored(&t, tr), [110.0 * 2f32.powf(-1.0 / 12.0), 220.0]), "{:?}", stored(&t, tr));
    // After a click the arrows move the handle without the keyboard focus.
    t.ctx.memory_mut(|m| m.surrender_focus(id));
    let line = mid(handle(&t, tr, HIGH).line);
    t.click(line, 1);
    assert_eq!(t.ctx.memory(|m| m.focused()), None);
    t.key("ArrowRight");
    assert!(near(t.param(tr, "xover_high"), 220.0 * 2f32.powf(1.0 / 12.0)), "{}", t.param(tr, "xover_high"));
}

#[test]
fn a_lane_moves_the_handle_and_a_shown_value_not_used_keeps_an_outline() {
    let (mut t, tr) = T::open();
    assert!(strip(&t, tr).handles.iter().all(|h| h.ghost.is_none()), "a valid pair has none");
    t.app.set_automation_mode(tr, AutomationMode::Read).unwrap();
    for at in [0, 200_000] {
        t.run("automation.set_point", json!({"track": tr.0, "param": "plugin:a:xover_low", "at": at, "value": 1_800.0}));
    }
    t.app.set_cursor(50_000, Some(tr));
    t.frames(3);
    assert!(both_near(shown(&t, tr), [1_800.0, 3_600.0]), "{:?}", shown(&t, tr));
    assert_eq!(stored(&t, tr), [90.0, 2_500.0], "the stored pair is unchanged");
    let [low, high] = [handle(&t, tr, LOW), handle(&t, tr, HIGH)];
    assert_eq!((low.ghost, low.value.as_str(), high.value.as_str()), (None, "1.80 kHz", "3.60 kHz"));
    let g = high.ghost.expect("2.5 kHz is set and not used");
    assert!((mid(g).0 - axis::x_of(plot(&t, tr), 2_500.0)).abs() < 0.01 && (g[2] - g[0] - s::GHOST_WIDTH).abs() < 0.01, "{g:?}");
}

#[test]
fn the_strip_draws_its_axis_names_tags_and_handles_in_place_down_to_the_minimum_width() {
    for (width, ppp) in [(1400.0, 1.0), (1400.0, 1.5), (super::MIN_WIDTH + 16.0, 1.0), (super::MIN_WIDTH + 16.0, 1.5)] {
        let (mut t, tr) = T::open();
        t.screen.x = width;
        t.ctx.set_pixels_per_point(ppp);
        t.frames(3);
        for pair in [[90.0f32, 2_500.0f32], [30.0, 200.0], [100.0, 200.0], [2_000.0, 4_000.0], [2_000.0, 16_000.0], [30.0, 16_000.0]] {
            store(&mut t, tr, pair);
            let (r, p) = (strip(&t, tr), plot(&t, tr));
            let what = format!("{pair:?} at {width} @{ppp}");
            let texts: Vec<&str> = r.labels.iter().map(|l| l.0.as_str()).collect();
            assert_eq!(texts, ["20", "50", "100", "200", "500", "1k", "2k", "5k", "10k", "20k"]);
            assert!(r.labels.windows(2).all(|w| w[0].1[2] < w[1].1[0]), "{what}: the labels keep apart");
            assert!((r.labels[0].1[0] - p.min.x).abs() < 0.51 && (r.labels[9].1[2] - p.max.x).abs() < 0.51, "{what}: the ends align with the plot");
            assert!(r.labels.iter().all(|l| l.1[1] >= p.max.y && l.1[3] <= p.max.y + s::LABEL_ROW), "{what}: in their row");
            assert_eq!(r.names.iter().map(|n| n.0.as_str()).collect::<Vec<_>>(), ["LOW", "MID", "HIGH"]);
            assert!(r.names.iter().all(|n| n.1[0] > p.min.x && n.1[2] < p.max.x), "{what}: {:?}", r.names);
            let x = pair.map(|hz| axis::x_of(p, hz));
            for (i, h) in r.handles.iter().enumerate() {
                assert!((mid(h.line).0 - x[i]).abs() < 0.01 && h.line[1] > p.min.y && h.line[3] < p.max.y, "{what}: {:?}", h.line);
                assert!((mid(h.tab).0 - x[i]).abs() < 0.01 && h.tab[1] == p.min.y, "{what}");
                assert!(h.tag[2] <= p.max.x - s::TAG_EDGE + 0.01 && h.tag[0] >= p.min.x, "{what}: inside the plot: {:?}", h.tag);
                assert!((h.tag[0] - x[i] - s::TAG_GAP).abs() < 0.01 || (x[i] - h.tag[2] - s::TAG_GAP).abs() < 0.01, "{what}: 6 beside its line");
            }
            let [low, high] = [r.handles[0].tag, r.handles[1].tag];
            assert!(low[2] <= x[1] - s::TAG_NEIGHBOR && (low[2] <= high[0] || high[2] <= low[0]), "{what}: {low:?} {high:?}");
        }
    }
}

/// The strokes of the paths painted inside `r`, by color, with how many.
fn strokes(t: &T, r: egui::Rect) -> Vec<(egui::Color32, usize)> {
    fn walk(s: &egui::Shape, r: egui::Rect, out: &mut Vec<(egui::Color32, usize)>) {
        let mut note = |c: egui::Color32| match out.iter_mut().find(|o| o.0 == c) {
            Some(o) => o.1 += 1,
            None => out.push((c, 1)),
        };
        match s {
            egui::Shape::Path(p) if p.points.len() > 100 && p.points.iter().all(|q| r.x_range().contains(q.x)) => {
                if let egui::epaint::ColorMode::Solid(c) = p.stroke.color {
                    note(c);
                }
            }
            egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, r, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    t.shapes.iter().for_each(|c| walk(&c.shape, r, &mut out));
    out
}

#[test]
fn a_solo_and_a_band_that_is_off_show_in_the_responses() {
    let (mut t, tr) = T::open();
    let p = plot(&t, tr);
    let faded = |c: egui::Color32| c.gamma_multiply(crate::tokens::alpha::DISABLED_SECTION);
    // The opened window has faded in.
    t.frames(30);
    assert_eq!(strokes(&t, p), [(TOKENS.text_faint, 3)], "three lines alike");
    t.set(tr, "mid_solo", 1.0);
    assert_eq!(strokes(&t, p), [(faded(TOKENS.text_faint), 2), (TOKENS.text, 1)], "the soloed one in `text`, the others dimmed");
    t.set(tr, "mid_solo", 0.0);
    t.set(tr, "high_on", 0.0);
    assert_eq!(strokes(&t, p), [(TOKENS.text_faint, 2)], "a band that is off is no unbroken line");
}

#[test]
fn the_responses_are_the_engines_own_and_computed_only_when_they_change() {
    let (mut t, tr) = T::open();
    let r = strip(&t, tr);
    let p = plot(&t, tr);
    let rate = t.app.engine.session().sample_rate.as_f64() as f32;
    let (y0, y1) = (p.max.y - s::RESPONSE_INSET, p.min.y + s::RESPONSE_INSET);
    for (b, points) in r.responses.iter().enumerate() {
        assert!((points.len() as f32 - (p.width() - 1.0)).abs() <= 1.0, "one point per point of the width: {}", points.len());
        for q in points {
            let db = transit_dsp::plugins::multiband::band_response_db(90.0, 2_500.0, rate, axis::hz_at(p, q.x))[b];
            let y = y0 + (db - s::RESPONSE_DB[0]) / (s::RESPONSE_DB[1] - s::RESPONSE_DB[0]) * (y1 - y0);
            assert!(db < -59.0 || (q.y - y).abs() < 0.05, "band {b} at {}: {} for {y}", q.x, q.y);
        }
    }
    let first = r.computed;
    t.frames(30);
    t.set(tr, "low_thr_down", -11.0);
    t.set(tr, "low_solo", 1.0);
    assert_eq!(strip(&t, tr).computed, first, "nothing they depend on has changed");
    t.set(tr, "xover_low", 200.0);
    assert_eq!(strip(&t, tr).computed, first + 1, "a crossover");
    t.ctx.set_pixels_per_point(1.5);
    t.frames(4);
    let scaled = strip(&t, tr).computed;
    assert!(scaled > first + 1, "another scale");
    t.screen.x = super::MIN_WIDTH + 16.0;
    t.frames(4);
    assert!(super::MIN_WIDTH >= super::DESIGN_WIDTH || strip(&t, tr).computed > scaled, "another width");
}
