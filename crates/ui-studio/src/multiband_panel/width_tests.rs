//! Multiband Dynamics laid out at its design width and at its minimum, at 1 and 1.5 pixels per
//! point (the 326-X method, the designed editors' width tests), in the shipped fonts: every knob at
//! the widest value it prints, Band detail open, and the crossovers where the band headers' ranges print widest
//! (`999 Hz–15.9 kHz` in Mid). No knob label or readout meets its neighbor on its row or leaves its
//! column, no band header's range is cut or meets the solo button, the solo and power buttons stay
//! in their column, the scales stay in their meter group, and the title bar holds.

use super::test_rig::T;
use crate::tokens::{self, TypeRole};
use transit_model::TrackId;

fn painter(t: &T) -> egui::Painter {
    egui::Painter::new(t.ctx.clone(), egui::LayerId::background(), egui::Rect::EVERYTHING)
}

fn text_w(p: &egui::Painter, role: &TypeRole, text: &str) -> f32 {
    crate::widgets::role_size(p, role, text).x
}

fn inside(r: [f32; 4], o: [f32; 4]) -> bool {
    r[0] >= o[0] - 0.01 && r[2] <= o[2] + 0.01
}

/// The value of `param` whose printed text is the widest (the designed editors' rule: sampled over
/// the knob's travel and just above the floor).
fn widest(t: &T, p: &egui::Painter, param: &transit_dsp::ParamInfo) -> f32 {
    let travel = (0..=2000).map(|i| crate::device_editor::value_at(param, i as f32 / 2000.0));
    let above = [0.0, 1e-9, 1e-6, 1e-3].map(|f| param.clamp(param.min + f * (param.max - param.min)));
    let text = |v: f32| super::value_text(&t.app, param, v);
    let mut best = param.min;
    for v in travel.chain(above) {
        if text_w(p, &tokens::VALUE, &text(v)) > text_w(p, &tokens::VALUE, &text(best)) {
            best = v;
        }
    }
    best
}

/// Opens the panel at window width `width` and `ppp` pixels per point (a lower minimum `min` lets it
/// go under [`super::MIN_WIDTH`]) with the widest values and the widest ranges.
pub fn open_at(width: f32, ppp: f32, min: Option<f32>) -> (T, TrackId) {
    let (mut t, tr) = T::open();
    super::detail::set_open(&mut t.app, true);
    t.ctx.set_pixels_per_point(ppp);
    t.app.builtin_editor.devices.min_override = min;
    t.screen = egui::vec2(width + 2.0 * crate::device_window::SCREEN_MARGIN, 1600.0);
    t.frames(3);
    let p = painter(&t);
    let info = super::test_rig::info();
    for k in t.panel(tr).knobs {
        let param = info.param(&k.param).unwrap();
        let v = widest(&t, &p, param);
        t.set(tr, &k.param, v);
    }
    // The widest band ranges: Low · Mid just under 1 kHz, Mid · High just under 16 kHz.
    t.set(tr, "xover_high", 15_940.0);
    t.set(tr, "xover_low", 999.0);
    t.frames(3);
    (t, tr)
}

/// Every crowding fault of the panel as last drawn.
pub fn faults(t: &T, tr: TrackId) -> Vec<String> {
    let panel = t.panel(tr);
    let p = painter(t);
    let mut out = Vec::new();
    struct K {
        param: String,
        y: f32,
        texts: Vec<(&'static str, [f32; 4])>,
        cx: f32,
    }
    let centered = |r: [f32; 4], w: f32| {
        let c = (r[0] + r[2]) / 2.0;
        [c - w / 2.0, r[1], c + w / 2.0, r[3]]
    };
    let ks: Vec<K> = panel
        .knobs
        .iter()
        .map(|k| {
            let role = if k.knob.size == crate::widgets::knob::Size::L { tokens::LABEL_HERO } else { tokens::LABEL_CONTROL };
            let value = t.row(tr, &k.param).value;
            K {
                param: k.param.clone(),
                y: k.knob.label[1],
                texts: vec![
                    ("label", centered(k.knob.label, text_w(&p, &role, &k.label))),
                    ("value", centered(k.knob.value, text_w(&p, &tokens::VALUE, &value))),
                ],
                cx: (k.knob.dial[0] + k.knob.dial[2]) / 2.0,
            }
        })
        .collect();
    for a in &ks {
        if let Some(b) = ks.iter().filter(|b| (b.y - a.y).abs() < 0.5 && b.cx > a.cx).min_by(|x, y| x.cx.total_cmp(&y.cx)) {
            for ((what, ra), (_, rb)) in a.texts.iter().zip(&b.texts) {
                if ra[2] > rb[0] {
                    out.push(format!("{what} {} meets {} ({:.1} px)", a.param, b.param, ra[2] - rb[0]));
                }
            }
        }
        // Inside the column its dial sits in.
        match panel.columns.iter().find(|(_, r)| a.cx > r[0] && a.cx < r[2]) {
            Some((name, r)) => {
                for (what, ra) in &a.texts {
                    if !inside(*ra, *r) {
                        out.push(format!("{what} {} leaves column {name}", a.param));
                    }
                }
            }
            None => out.push(format!("knob {} outside every column", a.param)),
        }
    }
    for b in &panel.bands {
        // The range prints whole: its full width fits before the solo button.
        let full = text_w(&p, &tokens::READOUT_DISPLAY, &b.range);
        let room = b.solo[0] - tokens::multiband::HEADER_GAP - b.range_rect[0];
        if full > room + 0.01 {
            out.push(format!("{} range {:?} is cut ({:.1} > {:.1})", b.name, b.range, full, room));
        }
        if b.name_rect[2] + tokens::multiband::HEADER_GAP > b.range_rect[0] + 0.01 {
            out.push(format!("{} name meets its range", b.name));
        }
        for (what, r) in [("solo", b.solo), ("power", b.power), ("group", b.group)] {
            if !inside(r, b.column) {
                out.push(format!("{} {what} leaves its column", b.name));
            }
        }
        for (text, r) in b.gc_labels.iter().chain(&b.tm_labels) {
            if !inside(*r, b.group) {
                out.push(format!("{} scale label {text} leaves its meter group", b.name));
            }
        }
    }
    for io in &panel.io {
        let col = panel.column(&io.name.to_lowercase()).unwrap_or_default();
        for (text, r) in &io.labels {
            if !inside(*r, col) {
                out.push(format!("{} scale label {text} leaves its column", io.name));
            }
        }
    }
    out
}

#[test]
fn nothing_crowds_at_the_design_width_and_the_minimum_at_both_scales() {
    let mut all = Vec::new();
    for ppp in [1.0, 1.5] {
        for width in [super::DESIGN_WIDTH, super::MIN_WIDTH] {
            let (t, tr) = open_at(width, ppp, None);
            let w = t.panel(tr).window;
            assert_eq!(w[2] - w[0], width, "@{ppp}");
            assert_eq!(t.panel(tr).range_of("Mid"), "999 Hz\u{2013}15.9 kHz", "the widest range is the one measured");
            all.extend(faults(&t, tr).into_iter().map(|f| format!("{width} @{ppp}: {f}")));
        }
    }
    assert_eq!(all, Vec::<String>::new());
}

#[test]
fn the_check_finds_crowding_when_the_window_is_too_narrow() {
    // The minimum is the narrowest multiple of 8 that passes: one step narrower already crowds.
    for ppp in [1.0, 1.5] {
        let narrow = super::MIN_WIDTH - 8.0;
        let (t, tr) = open_at(narrow, ppp, Some(narrow));
        assert!(!faults(&t, tr).is_empty(), "at {narrow} @{ppp}");
    }
}

/// The title bar's faults at a width: rects that meet or leave the bar, a preset field outside its
/// range, a device title cut (the designed editors' title bar check).
fn title_faults(t: &T, b: &crate::device_editor::title_bar::TitleLayout) -> Vec<String> {
    use crate::device_editor::title_bar::{FIELD_MIN, FIELD_W};
    let r = [
        ("track", b.track_rect),
        ("device", b.device_rect),
        ("prev", b.prev),
        ("field", b.field),
        ("next", b.next),
        ("save", b.save),
        ("meter", b.meter),
        ("readout", b.readout_rect),
        ("follow", b.follow),
        ("bypass", b.bypass),
        ("menu", b.menu),
        ("close", b.close),
    ];
    let meet = |a: [f32; 4], c: [f32; 4]| a[0] < c[2] && c[0] < a[2] && a[1] < c[3] && c[1] < a[3];
    let mut out = Vec::new();
    for (i, (n, a)) in r.iter().enumerate() {
        if a[0] < b.bar[0] || a[2] > b.bar[2] || a[1] < b.bar[1] || a[3] > b.bar[3] {
            out.push(format!("{n} outside the bar"));
        }
        for (m, c) in &r[i + 1..] {
            if meet(*a, *c) {
                out.push(format!("{n} meets {m}"));
            }
        }
    }
    let field = b.field[2] - b.field[0];
    if !(FIELD_MIN - 0.01..=FIELD_W + 0.01).contains(&field) {
        out.push(format!("the preset field is {field} wide"));
    }
    let full = text_w(&painter(t), &tokens::TITLE_DEVICE, &b.device);
    if (b.device_rect[2] - b.device_rect[0] - full).abs() >= 0.01 {
        out.push(format!("the device title is cut: {:?}", b.device_rect));
    }
    out
}

#[test]
fn the_title_bar_holds_at_the_design_width_and_the_minimum_at_both_scales() {
    for ppp in [1.0, 1.5] {
        for width in [super::DESIGN_WIDTH, super::MIN_WIDTH] {
            let (t, tr) = open_at(width, ppp, None);
            let b = t.panel(tr).title;
            assert_eq!(b.device, "Multiband Dynamics");
            assert_eq!(title_faults(&t, &b), Vec::<String>::new(), "at {width} @{ppp}");
        }
    }
    // Negative control: a bar whose save button is moved onto the preset field fails.
    let (t, tr) = open_at(super::MIN_WIDTH, 1.0, None);
    let mut b = t.panel(tr).title;
    b.save = b.field;
    assert!(!title_faults(&t, &b).is_empty());
}

#[test]
fn the_minimum_is_a_multiple_of_8_and_the_window_opens_at_it_at_both_scales() {
    let min = super::MIN_WIDTH;
    assert_eq!(min % 8.0, 0.0);
    for ppp in [1.0, 1.5] {
        let (t, tr) = open_at(min, ppp, None);
        let w = t.panel(tr).window;
        assert_eq!(w[2] - w[0], min, "@{ppp}");
    }
}

/// The floor case at 150% scaling: each knob at its floor dragged up by one physical pixel and back
/// (2/3 pt each way, coarse and fine, through the knob's own drag and the parameter's taper) reads
/// as the floor does.
#[test]
fn a_drag_up_and_back_by_a_pixel_leaves_every_knobs_floor_readout() {
    use crate::device_editor::value_at;
    use crate::widgets::knob::dragged;
    let (t, tr) = open_at(super::DESIGN_WIDTH, 1.5, None);
    let info = super::test_rig::info();
    let round_trip = |param: &transit_dsp::ParamInfo, fine: bool| {
        let up = value_at(param, dragged(param.to_normalized(param.min), -2.0 / 3.0, fine));
        value_at(param, dragged(param.to_normalized(up), 2.0 / 3.0, fine))
    };
    let knobs = t.panel(tr).knobs;
    assert_eq!(knobs.len(), 21, "the front's nine and Band detail's four per band");
    let text = |p: &transit_dsp::ParamInfo, v: f32| super::value_text(&t.app, p, v);
    let mut bad = Vec::new();
    for k in &knobs {
        let param = info.param(&k.param).unwrap();
        for fine in [false, true] {
            let v = round_trip(param, fine);
            if text(param, v) != text(param, param.min) {
                bad.push(format!("{} fine {fine}: {v} reads {}", k.param, text(param, v)));
            }
        }
    }
    assert_eq!(bad, Vec::<String>::new());
}
