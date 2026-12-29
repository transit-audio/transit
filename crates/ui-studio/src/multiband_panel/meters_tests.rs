//! What each meter draws for what the device publishes (#448, ADR 0053 slice 4), with known values
//! pushed into the insert's scope tap: the fills against the tokens' scales at 1 and 1.5 pixels per
//! point, the holds, the readouts, the band and device states, the fall to empty when nothing plays,
//! and when the next frame is asked for. Each frame is a fixed 1/60 s.

use super::test_rig::{SLOT, T, mid};
use crate::theme::TOKENS;
use crate::tokens::multiband as mb;
use std::time::Duration;
use transit_dsp::BandMeters;

type R4 = [f32; 4];

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.01
}

/// Meter values with every band `band` (boost and reduction in dB, input and output peak) and the
/// device silent at its ends.
fn bands(band: [f32; 4]) -> BandMeters {
    BandMeters { bands: [band; 3], io: [[0.0; 2]; 2] }
}

/// The rects painted in `color` whose center lies in `well`, as the last frame painted them.
fn painted(t: &T, well: R4, color: egui::Color32) -> Vec<egui::Rect> {
    fn walk(s: &egui::Shape, well: egui::Rect, color: egui::Color32, out: &mut Vec<egui::Rect>) {
        match s {
            egui::Shape::Rect(r) if r.fill == color && well.contains(r.rect.center()) => out.push(r.rect),
            egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, well, color, out)),
            _ => {}
        }
    }
    let well = egui::Rect::from_min_max(egui::pos2(well[0], well[1]), egui::pos2(well[2], well[3]));
    let mut out = Vec::new();
    t.shapes.iter().for_each(|c| walk(&c.shape, well, color, &mut out));
    out
}

#[test]
fn each_band_draws_its_boost_up_and_its_reduction_down_on_the_24_db_scale() {
    for ppp in [1.0, 1.5] {
        let (mut t, tr) = T::open();
        t.ctx.set_pixels_per_point(ppp);
        let tap = t.tap(tr);
        for db in [1.0f32, 6.0, 12.0, 18.0, 23.0] {
            // Another value in each band and half, so no meter can show its neighbor's.
            let [low, mid_, high] = [[db, db / 2.0], [db / 2.0, db], [db / 4.0, db / 3.0]];
            let mut m = bands([0.0; 4]);
            for (b, [up, down]) in m.bands.iter_mut().zip([low, mid_, high]) {
                (b[0], b[1]) = (up, down);
            }
            tap.push_band_meters(&m);
            t.frames(1);
            for (b, [up, down]) in t.panel(tr).bands.iter().zip([low, mid_, high]) {
                let what = format!("{} at {up} up, {down} down, @{ppp}", b.name);
                let well = b.gain_change;
                let center = (well[1] + well[3]) / 2.0;
                let per_db = mb::METER_HEIGHT / 2.0 / mb::GC_RANGE_DB;
                let [Some(boost), Some(reduction)] = b.gain.fills else { panic!("{what}: both halves draw") };
                assert!(close(boost[3], center) && close(boost[1], center - up * per_db), "{what}: {boost:?} in {well:?}");
                assert!(close(reduction[1], center) && close(reduction[3], center + down * per_db), "{what}: {reduction:?} in {well:?}");
                for f in [boost, reduction] {
                    assert!(close(f[0], well[0] + 1.0) && close(f[2], well[2] - 1.0), "{what}: 1 px inside the well");
                }
                assert_eq!(painted(&t, well, TOKENS.modulation).len(), 2, "{what}: both fills are painted in `mod`");
                assert_eq!(b.gain.caps, [None; 2], "{what}: inside the range");
                let texts: Vec<&str> = b.gain.readouts.iter().map(|r| r.0.as_str()).collect();
                assert_eq!(texts, [format!("+{up:.1}"), format!("\u{2212}{down:.1}")], "{what}");
                // Right-aligned 4 before the labels, centered at a quarter and three quarters.
                for ((_, r), y) in b.gain.readouts.iter().zip([0.25, 0.75]) {
                    assert!(close(r[2], b.group[0] + mb::GC_READOUT_COLUMN - mb::GC_READOUT_GAP), "{what}");
                    assert!(((r[1] + r[3]) / 2.0 - (well[1] + y * mb::METER_HEIGHT)).abs() < 0.51, "{what}: {r:?}");
                }
            }
            t.frames(120);
        }
    }
}

#[test]
fn a_gain_change_past_the_range_pins_under_a_cap_and_prints_its_true_value() {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    tap.push_band_meters(&bands([31.4, 24.0, 0.0, 0.0]));
    t.frames(1);
    for b in &t.panel(tr).bands {
        let well = b.gain_change;
        assert!(close(b.gain.fills[0].unwrap()[1], well[1] + 1.0), "{}: pinned at the well's inner top", b.name);
        let cap = b.gain.caps[0].expect("a cap past the range");
        assert!(close(cap[1], well[1] + 1.0) && close(cap[3] - cap[1], mb::GC_OVER_RANGE_HEIGHT), "{}: {cap:?}", b.name);
        assert_eq!(b.gain.caps[1], None, "negative control: 24 dB is the range's end, not past it");
        assert_eq!(b.gain.readouts[0].0, "+31.4");
        assert_eq!(b.gain.readouts[1].0, "\u{2212}24.0");
    }
}

#[test]
fn a_gain_change_holds_for_a_second_while_its_fill_falls_then_both_go() {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    tap.push_band_meters(&bands([12.0, 9.0, 0.0, 0.0]));
    t.frames(1);
    let at = |t: &T| t.panel(tr).bands[1].gain.clone();
    let first = at(&t);
    let texts = |g: &super::GainRecord| g.readouts.iter().map(|r| r.0.clone()).collect::<Vec<_>>();
    // 0.9 s on: the fills have fallen off (300 ms), the holds and the readouts stand.
    let mut last = first.fills;
    for _ in 0..54 {
        t.frames(1);
        let g = at(&t);
        assert_eq!((g.holds, texts(&g)), (first.holds, texts(&first)), "held");
        let height = |f: Option<R4>| f.map_or(0.0, |r| r[3] - r[1]);
        assert!(g.fills.iter().zip(last).all(|(now, was)| height(*now) <= height(was)), "the fills only fall");
        last = g.fills;
    }
    assert_eq!(last, [None; 2], "0.9 s on, nothing is left of the fills");
    let well = t.panel(tr).bands[1].gain_change;
    let y = |r: Option<R4>| r.map(|r| (r[1] + r[3]) / 2.0).unwrap();
    let center = (well[1] + well[3]) / 2.0;
    assert!(close(y(first.holds[0]), center - 40.0) && close(y(first.holds[1]), center + 30.0), "the holds sit at 12 up and 9 down");
    // Past the second the hold falls to the bar, which is empty.
    t.frames(8);
    let g = at(&t);
    assert_eq!(g.holds, [None; 2]);
    assert_eq!(texts(&g), ["0.0", "0.0"], "idle halves");
}

#[test]
fn a_louder_moment_moves_the_hold_and_starts_its_second_again() {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    tap.push_band_meters(&bands([6.0, 0.0, 0.0, 0.0]));
    t.frames(50);
    tap.push_band_meters(&bands([8.0, 0.0, 0.0, 0.0]));
    t.frames(1);
    t.frames(50);
    assert_eq!(t.panel(tr).bands[0].gain.readouts[0].0, "+8.0", "0.83 s after the louder moment, 1.7 s after the first");
    // Negative control: a quieter one leaves the hold and its time alone.
    tap.push_band_meters(&bands([7.0, 0.0, 0.0, 0.0]));
    t.frames(1);
    assert_eq!(t.panel(tr).bands[0].gain.readouts[0].0, "+8.0");
}

#[test]
fn a_band_switched_off_reads_off_and_draws_no_gain_change() {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    let b = t.panel(tr).button("mid_on").unwrap().rect;
    t.click(mid(b), 1);
    assert_eq!(t.param(tr, "mid_on"), 0.0, "the click switched Mid off");
    tap.push_band_meters(&bands([6.0, 6.0, 0.0, 0.0]));
    t.frames(1);
    let p = t.panel(tr);
    let g = &p.bands[1].gain;
    assert_eq!((g.fills, g.holds), ([None; 2], [None; 2]));
    assert_eq!(g.readouts.len(), 1);
    assert_eq!(g.readouts[0].0, "off");
    let well = p.bands[1].gain_change;
    assert!(((g.readouts[0].1[1] + g.readouts[0].1[3]) / 2.0 - (well[1] + well[3]) / 2.0).abs() < 0.51, "at the center");
    assert!(p.bands[0].gain.fills[0].is_some() && p.bands[2].gain.fills[0].is_some(), "negative control: the others run");
}

/// Nothing any meter draws: no fill, hold or cap in any well.
fn empty(t: &T, tr: transit_model::TrackId) -> bool {
    let p = t.panel(tr);
    p.wells.iter().all(|w| w.fills == 0) && p.bands.iter().all(|b| b.gain.holds == [None; 2] && b.gain.caps == [None; 2])
}

/// Values that draw in every meter, every hold and every cap.
const LOUD: BandMeters = BandMeters { bands: [[30.0, 30.0, 1.5, 1.5]; 3], io: [[1.5; 2]; 2] };

#[test]
fn a_bypass_by_the_button_or_by_low_latency_empties_every_meter_at_once() {
    for by_mode in [false, true] {
        let (mut t, tr) = T::open();
        let tap = t.tap(tr);
        tap.push_band_meters(&LOUD);
        t.frames(1);
        assert!(!empty(&t, tr), "negative control: the meters run (Low Latency: {by_mode})");
        if by_mode {
            t.low_latency = vec![t.window(tr).uid];
        } else {
            t.app.toggle_bypass(tr, SLOT).unwrap();
        }
        // The render may push a block or two more before the plan with the bypass is adopted.
        for _ in 0..3 {
            tap.push_band_meters(&LOUD);
            t.frames(1);
            assert!(empty(&t, tr), "bypassed (Low Latency: {by_mode})");
            assert!(!t.panel(tr).meters_read);
            for b in &t.panel(tr).bands {
                let texts: Vec<&str> = b.gain.readouts.iter().map(|r| r.0.as_str()).collect();
                assert_eq!(texts, ["\u{2013}", "\u{2013}"], "{}", b.name);
            }
        }
        assert!(t.repaint > Duration::ZERO, "a bypassed panel asks for no frame of its own");
        // Released: what the cells kept from before the bypass is never shown.
        if by_mode {
            t.low_latency.clear();
        } else {
            t.app.toggle_bypass(tr, SLOT).unwrap();
        }
        t.frames(3);
        assert!(empty(&t, tr), "released: nothing old shows (Low Latency: {by_mode})");
        tap.push_band_meters(&LOUD);
        t.frames(1);
        assert!(!empty(&t, tr), "the meters run again (Low Latency: {by_mode})");
    }
}

#[test]
fn the_meters_ask_for_the_next_frame_while_they_move_and_come_to_rest_when_nothing_plays() {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    t.frames(60);
    assert!(empty(&t, tr) && t.repaint > Duration::ZERO, "at rest: {:?}", t.repaint);
    tap.push_band_meters(&LOUD);
    t.frames(1);
    assert_eq!(t.repaint, Duration::ZERO, "a moving meter asks for the next frame");
    // Stopped: the cells read zero from here on.
    let mut frames = 0;
    while !empty(&t, tr) {
        assert_eq!(t.repaint, Duration::ZERO, "frame {frames}");
        t.frames(1);
        frames += 1;
        assert!(frames < 120, "the meters come to rest");
    }
    assert_eq!(frames, 60, "the holds stand their second");
    t.frames(2);
    assert!(t.repaint > Duration::ZERO, "at rest again: {:?}", t.repaint);
}

#[test]
fn a_collapsed_window_keeps_its_meters_running_and_a_reopened_one_starts_empty() {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    let uid = t.window(tr).uid;
    tap.push_band_meters(&LOUD);
    t.frames(1);
    t.app.builtin_editor.devices.collapsed.insert(uid);
    t.frames(120);
    t.app.builtin_editor.devices.collapsed.remove(&uid);
    t.frames(1);
    assert!(empty(&t, tr), "two seconds collapsed: the meters fell meanwhile");
    // Closed with the meters up, then opened again: nothing of the old showing.
    tap.push_band_meters(&LOUD);
    t.frames(1);
    assert!(!empty(&t, tr), "negative control: the meters are up");
    t.open_card(0);
    assert!(!tap.enabled(), "closed");
    t.open_card(0);
    assert!(empty(&t, tr), "opened again: no reading and no hold");
}
