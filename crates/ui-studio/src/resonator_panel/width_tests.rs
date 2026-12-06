//! The Resonator laid out at its design width and at its minimum, at 1 and 1.5 pixels per point
//! (#778; the Macro Oscillator's 326-X rule): both extension sections open, every knob at the widest
//! value it prints, the longest readouts and captions showing; no label, sub-label, readout or
//! caption meets its neighbor or leaves its panel, Tonic's and Voices' labels clear their controls,
//! the hint clears its section label, and every picker name fits its button.

use super::test_rig::T;
use crate::tokens::{self, TypeRole};
use transit_model::TrackId;

fn painter(t: &T) -> egui::Painter {
    egui::Painter::new(t.ctx.clone(), egui::LayerId::background(), egui::Rect::EVERYTHING)
}

fn text_w(p: &egui::Painter, role: &TypeRole, text: &str) -> f32 {
    crate::widgets::role_size(p, role, text).x
}

fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[2] - 0.01 && b[0] < a[2] - 0.01 && a[1] < b[3] - 0.01 && b[1] < a[3] - 0.01
}

fn inside(r: [f32; 4], o: [f32; 4]) -> bool {
    r[0] >= o[0] - 0.01 && r[2] <= o[2] + 0.01 && r[1] >= o[1] - 0.01 && r[3] <= o[3] + 0.01
}

/// The painted text reading exactly `want`, the first.
fn painted_rect(t: &T, want: &str) -> Option<[f32; 4]> {
    fn walk(shape: &egui::Shape, want: &str, out: &mut Option<[f32; 4]>) {
        match shape {
            egui::Shape::Text(s) if s.galley.text() == want && out.is_none() => {
                let r = egui::Rect::from_min_size(s.pos, s.galley.size());
                *out = Some([r.min.x, r.min.y, r.max.x, r.max.y]);
            }
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, want, out)),
            _ => {}
        }
    }
    let mut found = None;
    t.shapes.iter().for_each(|s| walk(&s.shape, want, &mut found));
    found
}

/// The value of `param` whose printed text is the widest (the Macro Oscillator's width test's rule:
/// sampled over the knob's travel and just above the floor).
fn widest(p: &egui::Painter, param: &transit_dsp::ParamInfo) -> (f32, String) {
    let travel = (0..=2000).map(|i| crate::device_editor::value_at(param, i as f32 / 2000.0));
    let above = [0.0, 1e-9, 1e-6, 1e-3].map(|f| param.clamp(param.min + f * (param.max - param.min)));
    let mut best = (param.min, param.format(param.min));
    for v in travel.chain(above) {
        let s = param.format(v);
        if text_w(p, &tokens::VALUE, &s) > text_w(p, &tokens::VALUE, &best.1) {
            best = (v, s);
        }
    }
    best
}

/// Opens the panel at window width `width` and `ppp` pixels per point (a lower minimum `min` lets it
/// go under [`super::MIN_WIDTH`]) with the widest values, Chord Strings at 4 voices (the longest
/// readout and its interval name) and the longest model text.
pub fn open_at(width: f32, ppp: f32, min: Option<f32>) -> (T, TrackId) {
    let (mut t, tr) = T::open();
    t.ctx.set_pixels_per_point(ppp);
    t.app.builtin_editor.devices.min_override = min;
    t.screen = egui::vec2(width + 2.0 * crate::device_window::SCREEN_MARGIN, 2400.0);
    t.frames(3);
    t.set(tr, "shaper", 1.0);
    t.set(tr, "mod1_source", 1.0);
    t.set(tr, "mod1_dest", 2.0);
    t.expand(tr);
    let p = painter(&t);
    let info = super::test_rig::info();
    for k in t.panel(tr).knobs {
        let param = info.param(&k.param).unwrap();
        let (v, _) = widest(&p, param);
        t.set(tr, &k.param, v);
    }
    t.set(tr, "model", super::models::CHORD_STRINGS as f32);
    t.set(tr, "structure", 0.0);
    t.set(tr, "polyphony", 2.0);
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
        cy: f32,
    }
    let ks: Vec<K> = panel
        .knobs
        .iter()
        .map(|k| {
            let role = if k.knob.size == crate::widgets::knob::Size::L { tokens::LABEL_HERO } else { tokens::LABEL_CONTROL };
            let value = t.row(tr, &k.param).value;
            let centered = |r: [f32; 4], w: f32| {
                let c = (r[0] + r[2]) / 2.0;
                [c - w / 2.0, r[1], c + w / 2.0, r[3]]
            };
            let mut texts = vec![
                ("label", centered(k.knob.label, text_w(&p, &role, &k.label))),
                ("value", centered(k.knob.value, text_w(&p, &tokens::VALUE, &value))),
            ];
            if let Some(s) = k.knob.sub {
                texts.push(("sub-label", centered(s, text_w(&p, &tokens::LABEL_CAPTION, &k.sub))));
            }
            K {
                param: k.param.clone(),
                y: k.knob.label[1],
                texts,
                cx: (k.knob.dial[0] + k.knob.dial[2]) / 2.0,
                cy: (k.knob.dial[1] + k.knob.dial[3]) / 2.0,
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
        let card = panel.panels.iter().find(|(_, r)| a.cx > r[0] && a.cx < r[2] && a.cy > r[1] && a.cy < r[3]);
        if let Some((name, r)) = card {
            for (what, ra) in &a.texts {
                if !inside(*ra, *r) {
                    out.push(format!("{what} {} leaves {name}", a.param));
                }
            }
        }
    }
    let card = |name: &str| panel.panels.iter().find(|x| x.0 == name).map(|x| x.1).unwrap_or_default();
    // Tonic: its label clears the section label and its dropdown.
    let tonic = panel.dropdowns.iter().find(|d| d.0 == "tonic").unwrap().1;
    match (painted_rect(t, "Tonic"), painted_rect(t, "RESONATOR")) {
        (Some(l), Some(s)) => {
            if l[2] + 4.0 > tonic[0] {
                out.push(format!("Tonic meets its dropdown ({:.1} px)", l[2] + 4.0 - tonic[0]));
            }
            if s[2] + 8.0 > l[0] {
                out.push(format!("Tonic meets the section label ({:.1} px)", s[2] + 8.0 - l[0]));
            }
        }
        x => out.push(format!("Tonic or the section label not painted: {x:?}")),
    }
    if !inside(tonic, card("resonator")) {
        out.push("Tonic's dropdown leaves the Resonator panel".into());
    }
    // Voices: the label clears the segments; the caption stays in Output and off the segments.
    let seg = panel.segments.iter().find(|s| s.param == "polyphony").unwrap().segmented.track;
    match painted_rect(t, "Voices") {
        Some(l) if l[2] + 4.0 <= seg[0] => {}
        Some(l) => out.push(format!("Voices meets its segments ({:.1} px)", l[2] + 4.0 - seg[0])),
        None => out.push("Voices not painted".into()),
    }
    for c in &panel.captions {
        if !inside(c.rect, card("output")) {
            out.push(format!("caption {:?} leaves Output", c.text));
        }
        if overlaps(c.rect, seg) {
            out.push("the caption meets the Voices segments".into());
        }
        // The divider at the column's left.
        if panel.knobs.iter().filter(|k| k.param == "level").any(|k| c.rect[0] < k.knob.rect[2]) {
            out.push(format!("caption {:?} reaches over Level", c.text));
        }
    }
    // The hint clears its section label.
    for h in &panel.hints {
        match painted_rect(t, "STRIKE") {
            Some(s) if s[2] + 8.0 <= h.rect[0] => {}
            Some(s) => out.push(format!("the hint meets STRIKE ({:.1} px)", s[2] + 8.0 - h.rect[0])),
            None => out.push("STRIKE not painted".into()),
        }
        if !inside(h.rect, card(&h.owner)) {
            out.push(format!("the hint leaves {}", h.owner));
        }
    }
    // The strike well's readouts do not meet; the notes stay in the hero.
    if let Some(s) = &panel.strike {
        match (painted_rect(t, &s.readout), painted_rect(t, &s.right)) {
            (Some(l), Some(r)) if l[2] + 8.0 <= r[0] => {}
            (Some(l), Some(r)) => out.push(format!("the well's readouts meet ({:.1} px)", l[2] + 8.0 - r[0])),
            x => out.push(format!("the well's readouts not painted: {x:?}")),
        }
    }
    for (text, r) in &panel.notes {
        if !inside(*r, panel.hero.panel) {
            out.push(format!("the line {text:?} leaves the hero"));
        }
    }
    // Every picker name fits its button's slot (the short-name rule).
    for ((_, b, _), (name, _)) in panel.hero.picker.iter().zip(&panel.hero.picker_names) {
        let nw = text_w(&p, &tokens::TAG, "06");
        let slot = crate::instrument_editor::hero::name_slot(b[2] - b[0], nw);
        if text_w(&p, &tokens::chrome::BUTTON_FONT, name) > slot {
            out.push(format!("picker name {name} clips"));
        }
    }
    // Every segment's text fits its segment.
    for s in &panel.segments {
        for (o, r) in s.options.iter().zip(&s.segmented.segments) {
            let need = text_w(&p, &tokens::VALUE, o);
            if r[2] - r[0] + 0.01 < need {
                out.push(format!("segment {} {o}: {:.1} < {:.1}", s.param, r[2] - r[0], need));
            }
        }
    }
    out
}

#[test]
fn nothing_crowds_at_the_design_width_and_the_minimum_at_both_scales() {
    for ppp in [1.0, 1.5] {
        for width in [super::DESIGN_WIDTH, super::MIN_WIDTH] {
            let (t, tr) = open_at(width, ppp, None);
            let w = t.panel(tr).window;
            assert_eq!(w[2] - w[0], width, "@{ppp}");
            assert_eq!(faults(&t, tr), Vec::<String>::new(), "at {width} @{ppp}");
        }
    }
}

#[test]
fn the_check_finds_crowding_when_the_window_is_too_narrow() {
    // Negative control: 200 under the minimum the macros' sub-labels and the Output column crowd.
    let narrow = super::MIN_WIDTH - 200.0;
    let (t, tr) = open_at(narrow, 1.0, Some(narrow));
    assert!(!faults(&t, tr).is_empty(), "at {narrow}");
}
