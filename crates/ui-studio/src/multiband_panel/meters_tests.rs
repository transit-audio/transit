//! What each meter draws for what the device publishes (#448, ADR 0053 slice 4), with known values
//! pushed into the insert's scope tap: the fills against the tokens' scales at 1 and 1.5 pixels per
//! point, the holds, the readouts, the band and device states, the fall to empty when nothing plays,
//! and when the next frame is asked for. Each frame is a fixed step, 1/60 s where no rate is named.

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

/// The y of `db` on the threshold meter's scale of `well`.
fn level_y(well: R4, db: f32) -> f32 {
    well[3] - (db - mb::TM_RANGE_DB[0]) * mb::METER_HEIGHT / (mb::TM_RANGE_DB[1] - mb::TM_RANGE_DB[0])
}

/// A level in dBFS as a linear peak.
fn peak(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

#[test]
fn each_band_draws_its_input_as_a_ghost_and_its_output_as_a_bar_on_the_60_db_scale() {
    for ppp in [1.0, 1.5] {
        let (mut t, tr) = T::open();
        t.ctx.set_pixels_per_point(ppp);
        let tap = t.tap(tr);
        for db in [-54.0f32, -36.0, -12.0, -1.0] {
            // Another pair in each band: pulled down, lifted, unchanged.
            let pairs = [[db, db - 4.0], [db - 3.0, db], [db, db]];
            let mut m = bands([0.0; 4]);
            for (b, [input, output]) in m.bands.iter_mut().zip(pairs) {
                (b[2], b[3]) = (peak(input), peak(output));
            }
            tap.push_band_meters(&m);
            t.frames(1);
            for (b, [input, output]) in t.panel(tr).bands.iter().zip(pairs) {
                let what = format!("{} in {input}, out {output}, @{ppp}", b.name);
                let (well, mid_x) = (b.threshold, (b.threshold[0] + b.threshold[2]) / 2.0);
                let near = |got: R4, want: R4| got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.02);
                let ghost = b.level.input.unwrap_or_else(|| panic!("{what}: the input draws"));
                assert!(near(ghost, [well[0] + 1.0, level_y(well, input), well[2] - 1.0, well[3] - 1.0]), "{what}: {ghost:?} in {well:?}");
                let bar = b.level.output.unwrap_or_else(|| panic!("{what}: the output draws"));
                assert!(near(bar, [mid_x - 5.0, level_y(well, output), mid_x + 5.0, well[3] - 1.0]), "{what}: {bar:?} in {well:?}");
                let hold = b.level.hold.unwrap_or_else(|| panic!("{what}: the hold draws"));
                assert!(((hold[1] + hold[3]) / 2.0 - level_y(well, output)).abs() < 0.02, "{what}: the hold at the output");
                assert!(close(hold[3] - hold[1], mb::TM_HOLD_HEIGHT) && close(hold[2] - hold[0], mb::TM_WIDTH - 2.0), "{what}: {hold:?}");
                assert_eq!(painted(&t, well, TOKENS.meter_ok).len(), 1, "{what}: the bar in `meter.ok`");
                assert_eq!(painted(&t, well, TOKENS.ink_ghost.gamma_multiply(mb::TM_INPUT_ALPHA)).len(), 1, "{what}: the ghost under it");
                assert!(!b.level.clip, "{what}");
            }
            t.frames(120);
        }
        // Under the scale's bottom nothing draws.
        tap.push_band_meters(&bands([0.0, 0.0, peak(-61.0), peak(-61.0)]));
        t.frames(1);
        assert!(empty(&t, tr), "-61 dBFS is off the scale");
    }
}

#[test]
fn a_band_over_0_dbfs_fills_to_the_top_and_latches_its_clip_cell_until_clicked() {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    let cell_ink = |t: &T, b: usize| {
        let cell = t.panel(tr).bands[b].clip;
        [TOKENS.line, TOKENS.meter_hot].map(|c| painted(t, cell, c).len())
    };
    // Exactly 0 dBFS fills to the top and latches nothing; the band's input never latches.
    tap.push_band_meters(&bands([0.0, 0.0, 2.0, 1.0]));
    t.frames(1);
    for b in 0..3 {
        let r = &t.panel(tr).bands[b];
        assert!(close(r.level.output.unwrap()[1], r.threshold[1] + 1.0) && close(r.level.input.unwrap()[1], r.threshold[1] + 1.0));
        assert_eq!((r.level.clip, cell_ink(&t, b)), (false, [1, 0]), "{}", r.name);
    }
    let mut m = bands([0.0; 4]);
    m.bands[1][3] = 1.1;
    tap.push_band_meters(&m);
    t.frames(1);
    t.frames(200);
    assert_eq!([0, 1, 2].map(|b| t.panel(tr).bands[b].level.clip), [false, true, false], "Mid's latch stands after its level is gone");
    assert_eq!(cell_ink(&t, 1), [0, 1], "drawn in `meter.hot`");
    let at = mid(t.panel(tr).bands[1].clip);
    t.click(at, 1);
    assert!(!t.panel(tr).bands[1].level.clip, "a click clears it");
    assert_eq!(cell_ink(&t, 1), [1, 0]);
}

#[test]
fn a_band_switched_off_keeps_its_levels_running() {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    t.set(tr, "low_on", 0.0);
    tap.push_band_meters(&bands([0.0, 0.0, 0.5, 0.5]));
    t.frames(1);
    let l = &t.panel(tr).bands[0].level;
    assert!(l.input.is_some() && l.output.is_some() && l.hold.is_some());
}

#[test]
fn an_output_hold_stands_for_a_second_then_drops_to_the_bar() {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    tap.push_band_meters(&bands([0.0, 0.0, 0.0, peak(-6.0)]));
    t.frames(1);
    let first = t.panel(tr).bands[2].level.hold;
    // A steady quieter level under the hold.
    for frame in 1..70 {
        tap.push_band_meters(&bands([0.0, 0.0, 0.0, peak(-30.0)]));
        t.frames(1);
        let b = &t.panel(tr).bands[2];
        if frame < 59 {
            assert_eq!(b.level.hold, first, "held at frame {frame}");
        } else if frame > 62 {
            let (h, bar) = (b.level.hold.unwrap(), b.level.output.unwrap());
            assert!(close((h[1] + h[3]) / 2.0, bar[1]) && (bar[1] - level_y(b.threshold, -30.0)).abs() < 0.05, "at the bar at frame {frame}");
        }
    }
}

#[test]
fn in_and_out_draw_each_channels_level_on_the_60_db_scale() {
    for ppp in [1.0, 1.5] {
        let (mut t, tr) = T::open();
        t.ctx.set_pixels_per_point(ppp);
        let tap = t.tap(tr);
        for db in [-48.0f32, -18.0, -3.0] {
            let want = [[db, db - 2.0], [db - 4.0, db - 6.0]];
            tap.push_band_meters(&BandMeters { bands: [[0.0; 4]; 3], io: want.map(|ch| ch.map(peak)) });
            t.frames(1);
            let p = t.panel(tr);
            assert_eq!(p.io.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["IN", "OUT"]);
            for (io, want) in p.io.iter().zip(want) {
                for (c, want) in want.into_iter().enumerate() {
                    let what = format!("{} {c} at {want} @{ppp}", io.name);
                    let (well, bar) = (io.wells[c], io.levels[c].unwrap_or_else(|| panic!("{what}: draws")));
                    let near = |a: f32, b: f32| (a - b).abs() < 0.02;
                    assert!(near(bar[1], level_y(well, want)) && near(bar[3], well[3] - 1.0), "{what}: {bar:?} in {well:?}");
                    assert!(near(bar[0], well[0] + 1.0) && near(bar[2], well[2] - 1.0), "{what}: across the well");
                    assert_eq!(painted(&t, well, TOKENS.meter_ok).len(), 1, "{what}: in `meter.ok`");
                }
            }
            t.frames(60);
            assert!(empty(&t, tr), "In and Out hold nothing: a second later they are empty");
        }
    }
}

/// The cells take a click and no more (README, Multiband Dynamics): none is a stop for the Tab key.
#[test]
fn no_clip_cell_is_a_keyboard_focus_stop() {
    let (t, tr) = T::open();
    let uid = t.window(tr).uid;
    for name in ["low", "mid", "high", "In.0", "In.1", "Out.0", "Out.1"] {
        let r = t.ctx.read_response(egui::Id::new(("multiband_clip", uid, name))).unwrap_or_else(|| panic!("{name}: a cell"));
        assert!(r.sense.senses_click() && !r.sense.is_focusable(), "{name}: {:?}", r.sense);
    }
}

#[test]
fn in_and_out_over_0_dbfs_fill_to_the_top_and_latch_each_channels_clip_until_clicked() {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    tap.push_band_meters(&BandMeters { bands: [[0.0; 4]; 3], io: [[1.0, 1.2], [1.3, 0.9]] });
    t.frames(1);
    let p = t.panel(tr);
    for (io, full) in p.io.iter().zip([[true, true], [true, false]]) {
        for ((level, well), full) in io.levels.iter().zip(io.wells).zip(full) {
            let top = level.unwrap()[1];
            assert_eq!(close(top, well[1] + 1.0), full, "{}: 0 dBFS and over fill to the top: {top} in {well:?}", io.name);
        }
    }
    t.frames(60);
    let clipped = |t: &T| t.panel(tr).io.iter().map(|i| i.clipped).collect::<Vec<_>>();
    assert_eq!(clipped(&t), [[false, true], [true, false]], "past 0 dBFS only");
    let cell = t.panel(tr).io[1].clips[0];
    assert_eq!(painted(&t, cell, TOKENS.meter_hot).len(), 1);
    t.click(mid(cell), 1);
    assert_eq!(clipped(&t), [[false, true], [false, false]], "a click clears its own cell alone");
}

/// The device's ends at these levels in dBFS: In left and right, Out left and right.
fn ends(io: [[f32; 2]; 2]) -> BandMeters {
    BandMeters { bands: [[0.0; 4]; 3], io: io.map(|ch| ch.map(peak)) }
}

#[test]
fn the_total_gain_change_compares_the_loudest_channels_and_smooths_what_follows() {
    for ppp in [1.0, 1.5] {
        // Each case is a panel of its own: the first reading after a blank shows as it is.
        for (io, want) in [
            ([[-12.0, -12.0], [-9.9, -9.9]], "\u{394} +2.1 dB"),
            ([[-12.0, -20.0], [-20.0, -15.0]], "\u{394} \u{2212}3.0 dB"),
            ([[-6.0, -30.0], [-30.0, -6.0]], "\u{394} 0.0 dB"),
            ([[-59.9, -59.9], [-23.8, -23.8]], "\u{394} +36.1 dB"),
        ] {
            let (mut t, tr) = T::open();
            t.ctx.set_pixels_per_point(ppp);
            let tap = t.tap(tr);
            assert_eq!(t.panel(tr).total, None, "silence: nothing to compare");
            tap.push_band_meters(&ends(io));
            t.frames(1);
            let p = t.panel(tr);
            let (text, r) = p.total.clone().expect("the readout shows");
            assert_eq!(text, want, "@{ppp}");
            let (out, col) = (p.io[1].clone(), p.column("out").unwrap());
            let row = p.bands[0].group[3] + mb::TOTAL_GAP;
            assert!(((r[1] + r[3]) / 2.0 - (row + mb::TOTAL_HEIGHT / 2.0)).abs() < 0.6, "2 under the meters: {r:?}");
            assert!((r[0] + r[2] - col[0] - col[2]).abs() < 0.1 && r[0] >= col[0] && r[2] <= col[2], "{want}: {r:?} centered in {col:?}");
            assert!(out.labels.iter().all(|(_, l)| l[3] <= r[1] + 0.5), "clear of the scale's last label");
        }
    }
    // A change of 10 dB reads 63.2 percent of the way after 300 ms.
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    tap.push_band_meters(&ends([[-20.0; 2]; 2]));
    t.frames(1);
    for _ in 0..18 {
        tap.push_band_meters(&ends([[-20.0; 2], [-10.0; 2]]));
        t.frames(1);
    }
    assert_eq!(t.panel(tr).total.unwrap().0, "\u{394} +6.3 dB");
}

#[test]
fn the_total_gain_change_is_blank_when_in_is_under_60_dbfs_and_restarts_after() {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    tap.push_band_meters(&ends([[-20.0; 2], [-10.0; 2]]));
    t.frames(1);
    assert_eq!(t.panel(tr).total.unwrap().0, "\u{394} +10.0 dB");
    t.frames(60);
    tap.push_band_meters(&ends([[-60.5; 2], [-10.0; 2]]));
    t.frames(1);
    assert_eq!(t.panel(tr).total, None, "-60.5 dBFS in: blank, whatever Out reads");
    tap.push_band_meters(&ends([[-20.0; 2], [-25.0; 2]]));
    t.frames(1);
    // One frame into its fall, Out shows -13.4: +6.6 as it is, where a reading smoothed on from the
    // +10.0 before the blank would print +9.8.
    assert_eq!(t.panel(tr).total.unwrap().0, "\u{394} +6.6 dB", "restarted from the first value");
}

#[test]
fn avg_averages_every_meter_and_hides_the_holds_for_this_panel_alone() {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    let pick = |t: &mut T, i: usize| {
        let at = mid(t.panel(tr).choice.unwrap().segments[i]);
        t.click(at, 1);
        assert_eq!(t.panel(tr).choice.unwrap().selected, i);
    };
    assert_eq!(t.panel(tr).choice.unwrap().selected, 0, "PEAK to begin with");
    let undo = t.undo_len();
    pick(&mut t, 1);
    assert_eq!(t.undo_len(), undo, "a view choice, not an edit");
    let m = BandMeters { bands: [[12.0, 6.0, peak(-10.0), peak(-20.0)]; 3], io: [[peak(-10.0); 2], [peak(-20.0); 2]] };
    // One frame up: a sixtieth of a second is far from the 300 ms the average takes.
    tap.push_band_meters(&m);
    t.frames(1);
    let g = t.panel(tr).bands[0].gain.clone();
    let boost = |t: &T| t.panel(tr).bands[0].gain.fills[0].map_or(0.0, |r| (r[3] - r[1]) / (mb::METER_HEIGHT / 2.0) * mb::GC_RANGE_DB);
    assert!(boost(&t) > 1.0 && boost(&t) < 4.0, "the average has only begun to rise: {}", boost(&t));
    assert_eq!(g.holds, [None; 2]);
    // A second of the same: every meter is there, and still no hold.
    for _ in 0..60 {
        tap.push_band_meters(&m);
        t.frames(1);
    }
    let p = t.panel(tr);
    for b in &p.bands {
        assert!((b.level.input.unwrap()[1] - level_y(b.threshold, -10.0)).abs() < 0.05, "{}", b.name);
        assert!((b.level.output.unwrap()[1] - level_y(b.threshold, -20.0)).abs() < 0.05, "{}", b.name);
        assert_eq!((b.gain.holds, b.level.hold), ([None; 2], None), "{}: no holds", b.name);
        let texts: Vec<&str> = b.gain.readouts.iter().map(|r| r.0.as_str()).collect();
        assert_eq!(texts, ["+12.0", "\u{2212}6.0"], "{}", b.name);
    }
    for (io, db) in p.io.iter().zip([-10.0, -20.0]) {
        assert!(io.levels.iter().zip(io.wells).all(|(l, w)| (l.unwrap()[1] - level_y(w, db)).abs() < 0.05), "{}", io.name);
    }
    // Back to PEAK: the holds were kept meanwhile.
    pick(&mut t, 0);
    assert!(t.panel(tr).bands[0].gain.holds[0].is_some() && t.panel(tr).bands[0].level.hold.is_some());
    // The choice outlives a bypass, and a window opened again starts at PEAK.
    pick(&mut t, 1);
    t.app.toggle_bypass(tr, SLOT).unwrap();
    t.frames(2);
    assert_eq!(t.panel(tr).choice.unwrap().selected, 1);
    t.open_card(0);
    t.open_card(0);
    assert_eq!(t.panel(tr).choice.unwrap().selected, 0);
}

#[test]
fn the_ballistics_choice_ends_the_label_row_clear_of_the_hint_down_to_the_minimum_width() {
    for (width, ppp) in [(1400.0, 1.0), (1400.0, 1.5), (super::MIN_WIDTH, 1.0), (super::MIN_WIDTH, 1.5)] {
        let (mut t, tr) = T::open();
        t.screen.x = width;
        t.ctx.set_pixels_per_point(ppp);
        t.frames(3);
        let p = t.panel(tr);
        let track = p.choice.clone().unwrap().track;
        let (_, label) = p.labels.iter().find(|l| l.0 == "Meters").unwrap();
        assert!(close(track[2], p.hero[2] - crate::tokens::layout::PANEL_PADDING[1]), "right-aligned in the hero: {track:?}");
        assert!(close(track[0] - label[2], mb::METERS_LABEL_GAP));
        let (_, bands) = p.labels.iter().find(|l| l.0 == "BANDS").unwrap();
        assert!(close((track[1] + track[3]) / 2.0, p.hero[1] + crate::tokens::layout::PANEL_PADDING[0] + mb::LABEL_ROW / 2.0));
        assert!(((label[1] + label[3]) - (bands[1] + bands[3])).abs() < 2.0, "on the row's center line");
        let hint = p.neutral_hint.unwrap().1;
        assert!(hint[2] + 8.0 < label[0], "clear of the hint at {width}: {hint:?} {label:?}");
    }
}

#[test]
fn every_meter_has_its_help_and_the_gain_change_reads_out_its_name() {
    use crate::help::Id;
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    t.app.help.open = true;
    t.frames(2);
    tap.push_band_meters(&BandMeters { bands: [[7.4, 3.1, 0.5, 0.5]; 3], io: [[0.5; 2]; 2] });
    t.frames(1);
    let p = t.panel(tr);
    let hot = |t: &mut T, r: R4| {
        t.send("ui.move", serde_json::json!({"x": mid(r).0, "y": mid(r).1}));
        tap.push_band_meters(&BandMeters { bands: [[0.0; 4]; 3], io: [[0.5; 2]; 2] });
        t.frames(2);
        t.app.help.shown
    };
    for b in &p.bands {
        assert_eq!(hot(&mut t, b.gain_change), Some(Id::MultibandGainChange), "{}", b.name);
        assert_eq!(hot(&mut t, b.threshold), Some(Id::MultibandBandLevel), "{}", b.name);
        assert_eq!(super::meters::gain_label(&b.name, &b.gain), format!("{} gain change: +7.4 dB, \u{2212}3.1 dB", b.name));
    }
    for io in &p.io {
        assert_eq!(hot(&mut t, io.wells[0]), Some(Id::MultibandIoLevel), "{}", io.name);
    }
    assert_eq!(hot(&mut t, p.total.unwrap().1), Some(Id::MultibandTotalGain));
    assert_eq!(hot(&mut t, p.choice.unwrap().segments[1]), Some(Id::MultibandBallistics));
}

#[test]
fn the_shipped_fonts_have_every_mark_the_readouts_print() {
    let t = T::new();
    for (role, marks) in [(crate::tokens::LABEL_CAPTION, "\u{394}"), (crate::tokens::VALUE, "+\u{2212}\u{2013}0123456789. dBof")] {
        let font = role.font_id(&t.ctx);
        assert!(t.ctx.fonts_mut(|f| f.has_glyphs(&font, marks)), "{marks}");
    }
}

/// Nothing any meter draws: no fill, hold or cap in any well.
fn empty(t: &T, tr: transit_model::TrackId) -> bool {
    let p = t.panel(tr);
    p.total.is_none()
        && p.wells.iter().all(|w| w.fills == 0)
        && p.bands.iter().all(|b| b.gain.holds == [None; 2] && b.gain.caps == [None; 2] && b.level.hold.is_none())
}

/// Values that draw in every meter, every hold and every cap.
const LOUD: BandMeters = BandMeters { bands: [[30.0, 30.0, 1.5, 1.5]; 3], io: [[1.5; 2]; 2] };

/// Whether band `b`'s output bar is painted dimmed, and whether its Gain is.
fn dimmed(t: &T, tr: transit_model::TrackId, b: usize) -> (bool, bool) {
    let p = t.panel(tr);
    let faded = TOKENS.meter_ok.gamma_multiply(crate::tokens::alpha::DISABLED_SECTION);
    let [full, low] = [TOKENS.meter_ok, faded].map(|c| painted(t, p.bands[b].threshold, c).len());
    assert_eq!(full + low, 1, "{}: the level is painted once", p.bands[b].name);
    (low == 1, p.bands[b].gain_opacity < 1.0)
}

#[test]
fn a_solo_dims_the_bands_it_leaves_out_and_a_band_off_dims_its_gain_alone() {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    let run = |t: &mut T| {
        tap.push_band_meters(&bands([6.0, 0.0, 0.5, 0.5]));
        t.frames(1);
        [0, 1, 2].map(|b| dimmed(t, tr, b))
    };
    assert_eq!(run(&mut t), [(false, false); 3]);
    t.set(tr, "mid_solo", 1.0);
    assert_eq!(run(&mut t), [(true, false), (false, false), (true, false)], "Mid soloed: the others dim, their meters running");
    t.set(tr, "high_solo", 1.0);
    assert_eq!(run(&mut t), [(true, false), (false, false), (false, false)], "two bands soloed");
    t.set(tr, "mid_solo", 0.0);
    t.set(tr, "high_solo", 0.0);
    t.set(tr, "low_on", 0.0);
    assert_eq!(run(&mut t), [(false, true), (false, false), (false, false)], "Low off: its levels at full strength, its Gain dimmed");
    t.set(tr, "high_solo", 1.0);
    assert_eq!(run(&mut t)[0], (true, false), "off and left out: dimmed once");
    // A dimmed control still takes a click.
    let at = mid(t.panel(tr).button("low_solo").unwrap().rect);
    t.click(at, 1);
    assert_eq!(t.param(tr, "low_solo"), 1.0);
}

#[test]
fn a_bypassed_device_dims_its_panel_once_and_stays_editable() {
    let (mut t, tr) = T::open();
    t.tap(tr);
    t.set(tr, "mid_solo", 1.0);
    assert_eq!(t.panel(tr).opacity, 1.0);
    t.app.toggle_bypass(tr, SLOT).unwrap();
    t.frames(1);
    let p = t.panel(tr);
    assert_eq!(p.opacity, crate::tokens::alpha::DISABLED_SECTION);
    assert!(p.bands.iter().all(|b| b.opacity == 1.0 && b.gain_opacity == 1.0), "never dimmed twice");
    let at = mid(p.button("mid_solo").unwrap().rect);
    t.click(at, 1);
    assert_eq!(t.param(tr, "mid_solo"), 0.0);
}

#[test]
fn the_title_bars_power_glyph_shows_a_bypass_by_low_latency_and_says_so_on_hover() {
    const TIP: &str = "bypassed by Low Latency";
    // The ink of the image painted in the middle of the bypass button.
    let ink = |t: &T, tr| {
        let at = mid(t.panel(tr).title.bypass);
        let inks: Vec<egui::Color32> = t
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Mesh(m) if m.calc_bounds().center().distance(at.into()) < 1.0 => Some(m.vertices[0].color),
                _ => None,
            })
            .collect();
        assert_eq!(inks.len(), 1, "the power glyph");
        inks[0]
    };
    let (mut t, tr) = T::open();
    let at = mid(t.panel(tr).title.bypass);
    t.move_to(at);
    t.frames(60);
    assert!(t.panel(tr).title.bypass_on);
    assert_eq!(ink(&t, tr), crate::theme::TOKENS.signal);
    assert!(t.painted(TIP).is_empty(), "negative control: no tooltip while the device runs");
    t.low_latency = vec![t.window(tr).uid];
    t.frames(60);
    assert!(!t.panel(tr).title.bypass_on);
    assert_eq!(ink(&t, tr), crate::theme::TOKENS.text_faint);
    assert_eq!(t.painted(TIP).len(), 1, "the tooltip says why");
    // The mode's bypass is not the user's: the click still sets only that one.
    assert!(!t.app.builtin_at((tr, SLOT)).unwrap().bypass);
    t.low_latency.clear();
    t.frames(1);
    assert!(t.panel(tr).title.bypass_on, "on again when the mode releases it");
}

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
                assert!(!b.level.clip, "{}: the latch is cleared", b.name);
                let texts: Vec<&str> = b.gain.readouts.iter().map(|r| r.0.as_str()).collect();
                assert_eq!(texts, ["\u{2013}", "\u{2013}"], "{}", b.name);
            }
            assert!(t.panel(tr).io.iter().all(|i| i.clipped == [false; 2]), "In's and Out's latches are cleared");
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

/// The seconds after a block of +20 dB until its fill is at half its height, until the fill is gone,
/// and until its hold line is, at `rate` frames per second.
fn fall_times(rate: f64) -> [f64; 3] {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    // A meter at rest asks for nothing, and egui then predicts the next frame's time: one frame
    // moving first, so every measured frame has its own time.
    t.dt = 1.0 / rate;
    tap.push_band_meters(&bands([1.0, 0.0, 0.0, 0.0]));
    t.frames(1);
    tap.push_band_meters(&bands([20.0, 0.0, 0.0, 0.0]));
    t.frames(1);
    let gain = |t: &T| t.panel(tr).bands[0].gain.clone();
    let height = |t: &T| gain(t).fills[0].map_or(0.0, |r| r[3] - r[1]);
    let (full, start) = (height(&t), t.time);
    let mut at = [None; 3];
    while at[2].is_none() {
        t.frames(1);
        let now = t.time - start;
        for (mark, passed) in at.iter_mut().zip([height(&t) <= full / 2.0, height(&t) == 0.0, gain(&t).holds[0].is_none()]) {
            if passed && mark.is_none() {
                *mark = Some(now);
            }
        }
        assert!(now < 3.0, "at {rate} Hz the meter comes to rest: {at:?}");
    }
    at.map(Option::unwrap)
}

#[test]
fn a_fill_falls_and_a_hold_stands_as_long_at_30_hz_as_at_144_hz() {
    let slow = fall_times(30.0);
    let frame = 1.0 / 30.0 + 1e-6;
    for rate in [60.0, 144.0] {
        let fast = fall_times(rate);
        assert!(slow.iter().zip(fast).all(|(s, f)| (s - f).abs() <= frame), "within one frame at 30 Hz: {slow:?}, at {rate}: {fast:?}");
        assert!((fast[2] - 1.0).abs() <= 1.0 / rate + 1e-6, "the hold stands a second at {rate} Hz: {fast:?}");
    }
}

#[test]
fn a_noise_floor_under_the_scales_draws_nothing_and_asks_for_no_frame() {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    let at = |db: f32| {
        let peak = 10.0f32.powf(db / 20.0);
        BandMeters { bands: [[0.0, 0.0, peak, peak]; 3], io: [[peak; 2]; 2] }
    };
    for avg in [false, true] {
        let segment = mid(t.panel(tr).choice.unwrap().segments[usize::from(avg)]);
        t.click(segment, 1);
        for _ in 0..90 {
            tap.push_band_meters(&at(-80.0));
            t.frames(1);
        }
        assert!(empty(&t, tr), "20 dB under the scale's bottom nothing draws");
        assert!(t.repaint > Duration::ZERO, "and the window asks for no frame (AVG: {avg})");
        for _ in 0..90 {
            tap.push_band_meters(&at(-55.0));
            t.frames(1);
        }
        assert!(!empty(&t, tr) && t.repaint == Duration::ZERO, "negative control: a level on the scale does (AVG: {avg})");
        t.frames(90);
    }
}

#[test]
fn a_collapsed_window_reads_no_meter_and_asks_for_no_frame_and_expands_empty() {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    let uid = t.window(tr).uid;
    tap.push_band_meters(&LOUD);
    t.frames(1);
    t.app.builtin_editor.devices.collapsed.insert(uid);
    t.frames(1);
    tap.push_band_meters(&LOUD);
    for _ in 0..30 {
        t.frames(1);
        assert!(t.repaint > Duration::ZERO, "collapsed: no frame is asked for");
    }
    assert!(tap.take_band_meters().io[0][0] > 0.0, "nor are the cells read");
    tap.push_band_meters(&LOUD);
    t.app.builtin_editor.devices.collapsed.remove(&uid);
    t.frames(1);
    assert!(empty(&t, tr), "expanded: neither what showed before nor what played meanwhile");
    assert!(t.panel(tr).bands.iter().all(|b| b.level.clip), "a latch stays until it is clicked");
    tap.push_band_meters(&bands([6.0, 0.0, 0.0, 0.0]));
    t.frames(1);
    assert!(!empty(&t, tr), "and the meters run again");
}

#[test]
fn a_reopened_window_starts_with_empty_meters() {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    // Closed with the meters up, then opened again: nothing of the old showing.
    tap.push_band_meters(&LOUD);
    t.frames(1);
    assert!(!empty(&t, tr), "negative control: the meters are up");
    t.open_card(0);
    assert!(!tap.enabled(), "closed");
    t.open_card(0);
    assert!(empty(&t, tr), "opened again: no reading and no hold");
}
