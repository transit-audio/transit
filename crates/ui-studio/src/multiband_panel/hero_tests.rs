//! The panel's layout against the `multibandDynamics` tokens at 1 and 1.5 pixels per point (ADR 0053
//! slice 3a: "panel layout against tokens at 1 and 1.5 pixels per point"): the window, the columns,
//! the strip's place, the band headers with their ranges from the used crossovers, the meter group
//! and its wells, the knob row, the gutters' dividers, In and Out, the Band detail bar and its
//! summary; and every meter drawing what the device publishes, none while bypassed (ADR 0053 6.5;
//! what each one draws is `meters_tests`').

use super::test_rig::{SLOT, T, mid};
use crate::tokens::{self, layout as space, multiband as mb};
use crate::widgets::knob;

fn w(r: [f32; 4]) -> f32 {
    r[2] - r[0]
}

fn h(r: [f32; 4]) -> f32 {
    r[3] - r[1]
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.01
}

#[test]
fn the_window_is_the_device_window_at_the_design_width_and_content_sized() {
    let (t, tr) = T::open();
    let p = t.panel(tr);
    let win = p.window;
    assert_eq!(w(win), super::DESIGN_WIDTH, "the design width on a screen wider than it");
    assert_eq!((p.title.bar[0], p.title.bar[1], p.title.bar[2]), (win[0] + 1.0, win[1] + 1.0, win[2] - 1.0), "the shared A bar");
    assert_eq!(p.title.device, "Multiband Dynamics");
    // The fresh insert names its factory default preset in the title bar: Neutral since #816 (it named
    // Over the top, which is no longer applied on insert).
    assert_eq!((p.title.preset_group.as_str(), p.title.preset_name.as_str()), ("Factory", tokens::multiband::DEFAULT_PRESET));
    // Content-sized: the title bar, the body (paddings, the hero, the gap and the collapsed Band
    // detail bar), the footer and the frame's edge.
    let hero = 2.0 * space::PANEL_PADDING[0] + mb::LABEL_ROW + mb::LABEL_ROW_GAP + 60.0 + mb::STRIP_GAP + 244.0 + knob::cell(knob::Size::M).y;
    assert_eq!(h(p.hero), hero);
    assert_eq!(hero, 447.0, "the hero at the tokens' values");
    let body = 2.0 * space::WINDOW_PADDING + hero + space::PANEL_GAP + crate::widgets::section_bar::HEIGHT;
    let want = space::TITLE_BAR_HEIGHT + body + super::FOOTER_H + crate::device_window::edge().y;
    assert_eq!(h(win), want);
    assert_eq!(h(win), 609.0, "the window's height with Band detail collapsed");
    // Negative control: a generic built-in still opens without this panel.
    let mut g = T::new();
    let gt = g.device_track();
    g.app.add_device(gt, "gain").unwrap();
    g.frames(4);
    g.open_card(1);
    let gw = g.app.builtin_editor.windows.iter().find(|w| w.key == (gt, 1)).cloned().unwrap();
    assert!(gw.multiband.is_none());
}

#[test]
fn the_layout_follows_the_tokens_at_both_scales() {
    for ppp in [1.0, 1.5] {
        let (mut t, tr) = T::open();
        t.ctx.set_pixels_per_point(ppp);
        t.frames(3);
        let p = t.panel(tr);
        let col = |n: &str| p.column(n).unwrap_or_else(|| panic!("column {n}"));
        // The columns at the design width (Out the rest: 68 inside the frame's edge).
        let widths: Vec<(String, f32)> = p.columns.iter().map(|(n, r)| (n.clone(), w(*r))).collect();
        let want = [
            ("main", mb::MAIN),
            ("in", mb::IO),
            ("low", mb::BAND),
            ("gutter.0", mb::CROSSOVER),
            ("mid", mb::BAND),
            ("gutter.1", mb::CROSSOVER),
            ("high", mb::BAND),
            ("out", 68.0),
        ];
        // Within the 0.01 the designed panels' layout tests allow (the columns are summed from the
        // window's float rect, which is not exact at 1.5).
        let names: Vec<&str> = widths.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, want.map(|(n, _)| n).to_vec());
        for ((n, got), (_, x)) in widths.iter().zip(want) {
            assert!(close(*got, x), "{n} @{ppp}: {got} against {x}");
        }
        assert!(close(col("in")[0] - col("main")[2], mb::MAIN_GAP), "@{ppp}");
        let inner_top = p.hero[1] + space::PANEL_PADDING[0];
        let body_top = inner_top + mb::LABEL_ROW + mb::LABEL_ROW_GAP;
        // The label row.
        let labels: Vec<&str> = p.labels.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(labels, ["MAIN", "BANDS", "Meters"]);
        assert!(close(p.labels[1].1[0], col("in")[0]), "BANDS over In's left edge");
        // The strip's place spans Low's left to High's right, plot and label row.
        assert_eq!((p.strip[0], p.strip[2]), (col("low")[0], col("high")[2]), "@{ppp}");
        assert!(close(p.strip[1], body_top) && close(h(p.strip), tokens::frequency::strip::PLOT_HEIGHT));
        assert!(close(h(p.strip_labels), tokens::frequency::strip::LABEL_ROW));
        let band_top = p.strip_labels[3] + mb::STRIP_GAP;
        for b in &p.bands {
            assert!(close(b.header[1], band_top), "{} header @{ppp}", b.name);
            assert!(close(h(b.header), mb::HEADER));
            // Solo and power right-aligned, 24 square, 8 apart.
            assert!(close(b.power[2], b.column[2]) && close(w(b.power), mb::POWER) && close(h(b.solo), mb::SOLO), "{}", b.name);
            assert!(close(b.power[0] - b.solo[2], mb::HEADER_GAP));
            // The meter group, centered, and its wells.
            assert!(close(w(b.group), mb::GROUP_W) && close(h(b.group), mb::GROUP_H));
            assert!(close(b.group[0] - b.column[0], (mb::BAND - mb::GROUP_W) / 2.0), "13.5 either side at 226");
            assert!(close(b.group[1], band_top + mb::METER_TOP));
            assert!(close(b.gain_change[0], b.group[0] + 66.0) && close(w(b.gain_change), mb::GC_WIDTH), "{}", b.name);
            assert!(close(b.threshold[0], b.group[0] + 91.0 + 44.0) && close(w(b.threshold), mb::TM_WIDTH), "{}", b.name);
            for well in [b.gain_change, b.threshold] {
                assert!(close(well[1], b.group[1] + mb::WELL_TOP) && close(h(well), mb::METER_HEIGHT));
            }
            assert!(close(b.clip[1], b.group[1] + mb::CLIP_TOP) && close(h(b.clip), mb::TM_CLIP_CELL) && close(w(b.clip), mb::TM_WIDTH));
            // The scales as the design prints them.
            let gc: Vec<&str> = b.gc_labels.iter().map(|(s, _)| s.as_str()).collect();
            assert_eq!(gc, ["+24", "+12", "0", "\u{2212}12", "\u{2212}24"]);
            let tm: Vec<&str> = b.tm_labels.iter().map(|(s, _)| s.as_str()).collect();
            assert_eq!(tm, ["0", "\u{2212}12", "\u{2212}24", "\u{2212}36", "\u{2212}48", "\u{2212}60"]);
            // The ratio line's row is reserved under the group.
            assert!(close(b.ratio_row[1], b.group[3] + mb::RATIO_GAP) && close(h(b.ratio_row), mb::RATIO_HEIGHT));
        }
        // The knob row: every M knob on it at the same top, 12 under the ratio line.
        let row_top = band_top + 244.0;
        for id in ["downward", "upward", "input", "low_gain", "mid_gain", "high_gain", "output"] {
            let k = p.knob(id).unwrap_or_else(|| panic!("{id}"));
            assert!(close(k.knob.rect[1], row_top), "{id} @{ppp}: {}", k.knob.rect[1]);
        }
        // Depth (L) and Time (M) bottom-aligned, 40 below the column's top.
        let (d, tk) = (p.knob("depth").unwrap(), p.knob("time").unwrap());
        assert!(close(d.knob.rect[1], body_top + mb::MAIN_FIRST_ROW_TOP));
        assert!(close(d.knob.rect[3], tk.knob.rect[3]), "bottom-aligned");
        assert_eq!(d.knob.size, knob::Size::L);
        // The gutters' dividers: centered, from the band headers' top to 4 above the inner bottom.
        assert_eq!(p.dividers.len(), 2);
        for (dv, g) in p.dividers.iter().zip(["gutter.0", "gutter.1"]) {
            assert!((dv[0] + 0.5 - (col(g)[0] + col(g)[2]) / 2.0).abs() <= 0.5 / ppp + 0.01, "{g} @{ppp}");
            assert!(close(dv[1], band_top) && close(dv[3], p.hero[3] - space::PANEL_PADDING[0] - mb::DIVIDER_BOTTOM_INSET));
        }
        // In and Out: a stereo pair 10 wide and 3 apart, the scale outside.
        for io in &p.io {
            assert!(close(w(io.wells[0]), mb::IO_WIDTH) && close(io.wells[1][0] - io.wells[0][2], mb::IO_GAP), "{}", io.name);
            let outside = if io.name == "IN" {
                io.labels.iter().all(|(_, r)| r[2] <= io.wells[0][0])
            } else {
                io.labels.iter().all(|(_, r)| r[0] >= io.wells[1][2])
            };
            assert!(outside, "{} labels outside the pair", io.name);
        }
        // The Band detail row under the hero, the kit's bar height.
        assert!(close(p.detail.bar[1], p.hero[3] + space::PANEL_GAP));
        assert!(close(h(p.detail.bar), crate::widgets::section_bar::HEIGHT));
    }
}

#[test]
fn the_band_headers_print_the_ranges_of_the_used_crossovers() {
    let (mut t, tr) = T::open();
    let ranges = |t: &T| ["Low", "Mid", "High"].map(|b| t.panel(tr).range_of(b));
    assert_eq!(ranges(&t), ["20\u{2013}90 Hz", "90 Hz\u{2013}2.5 kHz", "2.5\u{2013}20 kHz"]);
    for (name, range) in [("LOW", "20\u{2013}90 Hz"), ("MID", "90 Hz\u{2013}2.5 kHz"), ("HIGH", "2.5\u{2013}20 kHz")] {
        // The strip above names the bands too.
        let under = t.panel(tr).strip[3];
        let painted = |s: &str| t.painted(s).iter().filter(|r| r.min.y > under).count();
        assert_eq!((painted(name), painted(range)), (1, 1), "{name} and its range painted once");
    }
    t.set(tr, "xover_low", 1250.0);
    t.set(tr, "xover_high", 12_500.0);
    assert_eq!(ranges(&t), ["20 Hz\u{2013}1.25 kHz", "1.25\u{2013}12.5 kHz", "12.5\u{2013}20 kHz"]);
    // A stored pair the spacing does not allow (a session or a lane): the headers show the used
    // pair, Mid · High lifted to an octave above Low · Mid (the stored values are kept).
    let s = t.app.engine.session_mut();
    let ins = s.track_mut(tr).unwrap().mixer.inserts[SLOT].as_mut().unwrap();
    ins.params.insert("xover_low".into(), 1000.0);
    ins.params.insert("xover_high".into(), 1200.0);
    t.frames(3);
    assert_eq!(ranges(&t), ["20 Hz\u{2013}1 kHz", "1\u{2013}2 kHz", "2\u{2013}20 kHz"]);
    assert_eq!(t.param(tr, "xover_high"), 1200.0, "the stored value is kept");
}

#[test]
fn the_band_detail_bar_summarizes_ratios_and_base_times_and_takes_no_input_until_it_can_open() {
    let (mut t, tr) = T::open();
    // A fresh insert's ratios are 2:1 down and 1:1 up since #816 (the maintainer, 2026-12-13: "A freshly
    // inserted instance should produce no audible change until the musician adjusts a control or
    // deliberately selects a preset."); they were Over the top's 8:1 and 3:1.
    assert_eq!(
        t.panel(tr).summary,
        "Low 2.0:1 / 1.0:1 · 35.0 ms / 120 ms   Mid 2.0:1 / 1.0:1 · 15.0 ms / 80.0 ms   High 2.0:1 / 1.0:1 · 5.00 ms / 40.0 ms"
    );
    t.set(tr, "mid_ratio_down", 4.0);
    assert!(t.panel(tr).summary.contains("Mid 4.0:1 / 1.0:1"), "{}", t.panel(tr).summary);
    // Nothing about the row suggests it opens until slice 5: no chevron is drawn (no line shape in
    // the room the kit's chevron takes), a click on its title changes nothing and takes no focus,
    // and it is not in the keyboard focus order.
    let d = t.panel(tr).detail;
    let chevron_room = egui::Rect::from_min_max(egui::pos2(d.bar[0], d.bar[1]), egui::pos2(d.title[0], d.bar[3]));
    let lines_in_room = |t: &T| {
        fn walk(s: &egui::Shape, room: egui::Rect, n: &mut usize) {
            match s {
                egui::Shape::Path(p) if p.points.iter().all(|q| room.contains(*q)) => *n += 1,
                egui::Shape::LineSegment { points, .. } if points.iter().all(|q| room.contains(*q)) => *n += 1,
                egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, room, n)),
                _ => {}
            }
        }
        let mut n = 0;
        t.shapes.iter().for_each(|c| walk(&c.shape, chevron_room, &mut n));
        n
    };
    assert_eq!(lines_in_room(&t), 0, "no chevron");
    let before = (t.panel(tr).window, t.undo_len());
    t.click(mid(d.title), 1);
    assert_eq!((t.panel(tr).window, t.undo_len()), before, "a click changes nothing");
    assert_eq!(t.ctx.memory(|m| m.focused()), None, "and takes no focus");
    // Tab through every focus stop of the window: the kit's collapse button id never takes focus.
    let kit_button = egui::Id::new(("multiband_detail", t.window(tr).uid)).with("collapse");
    let mut seen = Vec::new();
    for _ in 0..40 {
        t.key("Tab");
        if let Some(f) = t.ctx.memory(|m| m.focused()) {
            let rect = t.ctx.read_response(f).map(|r| r.rect);
            seen.push(f);
            let row = egui::Rect::from_min_max(egui::pos2(d.bar[0], d.bar[1]), egui::pos2(d.bar[2], d.bar[3]));
            // A stop inside the row would be the row's own (an area spanning the screen is not).
            assert!(rect.is_none_or(|r| !row.expand(0.5).contains_rect(r)), "a focus stop in the Band detail row: {rect:?}");
        }
    }
    assert!(!seen.is_empty(), "negative control: Tab does move focus through the window's controls");
    assert!(!seen.contains(&kit_button), "the Band detail row is not a focus stop");
}

/// Every meter reads the device (#448): silence draws nothing in any well, a loud block draws in all
/// ten, and a bypassed device draws nothing and reads nothing (ADR 0053 6.5).
#[test]
fn every_meter_draws_what_the_device_publishes_and_none_moves_while_bypassed() {
    let (mut t, tr) = T::open();
    let tap = t.tap(tr);
    let wells = |t: &T| t.panel(tr).wells.iter().map(|w| (w.name.clone(), w.fills)).collect::<Vec<_>>();
    let names: Vec<String> = wells(&t).into_iter().map(|(n, _)| n).collect();
    assert_eq!(
        names,
        [
            "in.0",
            "in.1",
            "low.gain_change",
            "low.threshold",
            "mid.gain_change",
            "mid.threshold",
            "high.gain_change",
            "high.threshold",
            "out.0",
            "out.1"
        ]
    );
    let loud = transit_dsp::BandMeters { bands: [[6.0, 3.0, 0.5, 0.25]; 3], io: [[0.5; 2]; 2] };
    assert!(wells(&t).iter().all(|(_, f)| *f == 0), "silence draws nothing: {:?}", wells(&t));
    tap.push_band_meters(&loud);
    t.frames(1);
    assert!(wells(&t).iter().all(|(_, f)| *f > 0), "every meter draws: {:?}", wells(&t));
    assert!(t.panel(tr).meters_read, "the panel reads the cells every frame");
    // Bypassed (the title bar's power): nothing drawn and nothing read, whatever the cells hold.
    let b = t.panel(tr).title.bypass;
    t.click(mid(b), 1);
    assert!(t.app.builtin_at((tr, SLOT)).unwrap().bypass, "negative control: the click did bypass the device");
    tap.push_band_meters(&loud);
    t.frames(1);
    assert!(wells(&t).iter().all(|(_, f)| *f == 0), "bypassed: {:?}", wells(&t));
    assert!(!t.panel(tr).meters_read);
    // The settings stay drawn: the headers and every knob.
    assert_eq!(t.panel(tr).knobs.len(), 9);
    assert_eq!(t.panel(tr).bands.len(), 3);
}

#[test]
fn both_token_sets_draw_the_panel() {
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        let (mut t, tr) = T::open();
        crate::theme::apply_pinned(&t.ctx, theme);
        t.frames(3);
        let tokens = if theme == egui::Theme::Light { &crate::theme::LIGHT } else { &crate::theme::DARK };
        let p = t.panel(tr);
        assert_eq!(p.knob("depth").unwrap().knob.arc, tokens.signal, "{theme:?}: the value arc");
        assert_eq!(p.button("low_on").unwrap().ink, tokens.signal, "{theme:?}: a running band's power glyph");
    }
    assert_ne!(crate::theme::DARK.signal, crate::theme::LIGHT.signal, "negative control: the sets differ");
}

/// The neutral hint (#816; ADR 0053 amendment 2026-12-13, M1): a fresh insert's label row says the
/// device applies no dynamics and that raising Depth begins, 12 after `BANDS` on the label row's
/// center line and inside the hero, at both scales; it goes once Depth is up,
/// comes back when Depth returns to 0 %, and stays away while raising Depth would do nothing.
#[test]
fn the_neutral_hint_shows_while_raising_depth_would_begin_and_only_then() {
    for ppp in [1.0, 1.5] {
        let (mut t, tr) = T::open();
        t.ctx.set_pixels_per_point(ppp);
        t.frames(3);
        let p = t.panel(tr);
        let (text, r) = p.neutral_hint.clone().expect("a fresh insert shows the hint");
        assert_eq!(text, "No dynamics applied \u{b7} Raise Depth to begin");
        let bands = p.labels.iter().find(|l| l.0 == "BANDS").unwrap().1;
        assert!(close(r[0], bands[2] + mb::NEUTRAL_HINT_GAP), "12 after BANDS: {r:?} {bands:?}");
        assert!(close((r[1] + r[3]) / 2.0, (bands[1] + bands[3]) / 2.0), "on the label row's center line");
        assert!(r[2] <= p.hero[2] - space::PANEL_PADDING[1], "inside the hero: {r:?}");
    }
    let (mut t, tr) = T::open();
    t.set(tr, "depth", 20.0);
    assert!(t.panel(tr).neutral_hint.is_none(), "Depth up: processing is requested");
    t.set(tr, "depth", 0.0);
    assert!(t.panel(tr).neutral_hint.is_some(), "back at 0 %");
    for b in ["low", "mid", "high"] {
        t.set(tr, &format!("{b}_ratio_down"), 1.0);
    }
    assert!(t.panel(tr).neutral_hint.is_none(), "every ratio 1:1: raising Depth would do nothing");
}

/// A bypassed device shows nothing that invites action on its dynamics (#816 review): the neutral hint
/// is gone while the insert is bypassed and back when the bypass is released. Control: the same fresh
/// insert shows it before the click.
#[test]
fn the_neutral_hint_is_hidden_while_the_insert_is_bypassed() {
    let (mut t, tr) = T::open();
    assert!(t.panel(tr).neutral_hint.is_some(), "control: a fresh, enabled insert shows the hint");
    let b = t.panel(tr).title.bypass;
    t.click(mid(b), 1);
    assert!(t.app.builtin_at((tr, SLOT)).unwrap().bypass, "the click bypassed the device");
    assert!(t.panel(tr).neutral_hint.is_none(), "no hint while bypassed");
    let b = t.panel(tr).title.bypass;
    t.click(mid(b), 1);
    assert!(!t.app.builtin_at((tr, SLOT)).unwrap().bypass);
    assert!(t.panel(tr).neutral_hint.is_some(), "back once the bypass is released");
}
