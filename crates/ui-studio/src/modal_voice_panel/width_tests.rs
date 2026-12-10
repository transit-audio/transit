//! The Modal Voice laid out at its design width and at its minimum, at 1 and 1.5 pixels per point
//! (#778; the Macro Oscillator's 326-X rule), in the shipped fonts (IBM Plex, installed as the app
//! installs them: `crate::fonts::bundled_for_tests`): both extension sections open, every knob at
//! the widest value it prints, then every model in turn with every setting a derived text follows
//! (each region of Contour, Blow, Strike, Mallet and Space; on String every dispersion name; on
//! Chord Strings every chord; on the FM Pair the ratio knobs at their widest ratio). No text painted
//! in the window is cut by its clip rectangle, the texts the state calls for are painted, no label,
//! sub-label or value meets its neighbor or leaves its panel, the hints clear their section labels,
//! the gate line stays beside Contour, the wells' readouts and axis labels do not meet, the footer's
//! lines do not meet, and every picker name fits its button.

use super::models::{self, CHORD_STRINGS, FM_PAIR, model_text};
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

/// The value of `param` whose printed text is the widest (sampled over the knob's travel and just
/// above the floor).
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

/// The ratio knobs' widest printed ratio on the FM Pair (over their travel).
fn widest_ratio(p: &egui::Painter) -> f32 {
    let mut best = (0.0f32, String::new());
    for i in 0..=1000 {
        let v = i as f32 / 10.0;
        let s = models::ratio_text(v);
        if text_w(p, &tokens::VALUE, &s) > text_w(p, &tokens::VALUE, &best.1) {
            best = (v, s);
        }
    }
    best.0
}

/// Opens the panel at window width `width` and `ppp` pixels per point (a lower minimum `min` lets it
/// go under [`super::MIN_WIDTH`]) with the widest values.
pub fn open_at(width: f32, ppp: f32, min: Option<f32>) -> (T, TrackId) {
    let (mut t, tr) = T::open();
    t.ctx.set_pixels_per_point(ppp);
    t.app.builtin_editor.devices.min_override = min;
    t.screen = egui::vec2(width + 2.0 * crate::device_window::SCREEN_MARGIN, 2400.0);
    t.frames(3);
    t.set(tr, "shaper", 1.0);
    t.set(tr, "mod1_source", 1.0);
    t.set(tr, "mod1_dest", 3.0);
    t.expand(tr);
    let p = painter(&t);
    let info = super::test_rig::info();
    for k in t.panel(tr).ins.knobs {
        let param = info.param(&k.param).unwrap();
        let (v, _) = widest(&p, param);
        t.set(tr, &k.param, v);
    }
    t.frames(3);
    (t, tr)
}

/// Every model with every setting a derived text follows, in turn: calls `check` with a label of
/// the state after drawing it. Returns how many states it drew.
pub fn each_state(t: &mut T, tr: TrackId, mut check: impl FnMut(&T, String)) -> usize {
    let mut n = 0;
    let regions: [(&str, &[f32]); 5] = [
        ("contour", &[30.0, 50.0, 100.0]),
        ("blow_level", &[50.0, 100.0]),
        ("strike_level", &[50.0, 100.0]),
        ("mallet", &[20.0, 50.0, 70.0, 100.0]),
        ("space", &[5.0, 50.0, 100.0, 200.0]),
    ];
    let ratio = widest_ratio(&painter(t));
    for (m, text) in models::MODEL_TEXT.iter().enumerate() {
        t.set(tr, "model", m as f32);
        if m == FM_PAIR {
            t.set(tr, "flow", ratio);
            t.set(tr, "mallet", ratio);
        }
        check(t, text.name.to_string());
        n += 1;
        for (id, values) in regions {
            for v in values {
                t.set(tr, id, *v);
                check(t, format!("{} with {id} at {v}", text.name));
                n += 1;
            }
        }
        let sweep: &[f32] = match m {
            1 => &[10.0, 25.0, 50.0, 90.0],
            CHORD_STRINGS => &[0.0, 10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0, 90.0, 100.0],
            _ => &[],
        };
        for g in sweep {
            t.set(tr, "geometry", *g);
            check(t, format!("{} with geometry at {g}", text.name));
            n += 1;
        }
    }
    n
}

/// Every text painted in `area` (its center inside): the text, the bounds of the glyphs it painted
/// (the galley's mesh bounds) and the clip rectangle it was painted with.
fn painted_texts(t: &T, area: [f32; 4]) -> Vec<(String, egui::Rect, egui::Rect)> {
    fn walk(shape: &egui::Shape, clip: egui::Rect, out: &mut Vec<(String, egui::Rect, egui::Rect)>) {
        match shape {
            egui::Shape::Text(s) => out.push((s.galley.text().to_string(), s.galley.mesh_bounds.translate(s.pos.to_vec2()), clip)),
            egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, clip, out)),
            _ => {}
        }
    }
    let mut all = Vec::new();
    t.shapes.iter().for_each(|c| walk(&c.shape, c.clip_rect, &mut all));
    let a = egui::Rect::from_min_max(egui::pos2(area[0], area[1]), egui::pos2(area[2], area[3]));
    all.retain(|(text, r, _)| !text.trim().is_empty() && r.is_positive() && a.contains(r.center()));
    all
}

/// Texts the clip rectangle they were painted with cuts (any part outside it), and expected texts
/// not painted at all.
pub fn clipped(t: &T, tr: TrackId) -> Vec<String> {
    let p = t.panel(tr);
    let texts = painted_texts(t, p.ins.window);
    let mut out: Vec<String> = texts
        .iter()
        .filter(|(_, r, clip)| !clip.expand(0.01).contains_rect(*r))
        .map(|(text, r, clip)| format!("{text:?} cut by its clip: {r:?} in {clip:?}"))
        .collect();
    let model = t.param(tr, "model") as usize;
    let m = model_text(model);
    let mut want: Vec<String> = vec![m.description.to_string()];
    for id in ["geometry", "brightness", "damping", "position", "contour", "blow_level", "strike_level", "mallet", "space", "bow_level"] {
        let k = p.ins.knob(id).unwrap();
        want.push(k.label.clone());
        if !k.sub.is_empty() {
            want.push(k.sub.clone());
        }
    }
    want.extend(p.ins.hints.iter().map(|h| h.text.clone()));
    want.push(p.gate.text.clone());
    want.extend(p.excite.readouts.iter().chain(&p.spectrum.readouts).chain(&p.excite.axis).chain(&p.spectrum.axis).map(|r| r.0.clone()));
    if let Some(map) = &p.range_map {
        want.extend(map.zones.iter().map(|z| z.0.clone()));
    }
    for w in want {
        if !texts.iter().any(|(text, _, _)| *text == w || *text == w.to_uppercase()) {
            out.push(format!("{w:?} not painted"));
        }
    }
    if overlaps(p.ins.hero.model_desc_rect, p.ins.hero.model_rect) {
        out.push("the description meets the model's name".into());
    }
    out
}

/// Every crowding fault of the panel as last drawn.
pub fn faults(t: &T, tr: TrackId) -> Vec<String> {
    let panel = t.panel(tr);
    let ins = &panel.ins;
    let p = painter(t);
    let mut out = Vec::new();
    struct K {
        param: String,
        y: f32,
        texts: Vec<(&'static str, [f32; 4])>,
        cx: f32,
        cy: f32,
    }
    let ks: Vec<K> = ins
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
        let card = ins.panels.iter().find(|(_, r)| a.cx > r[0] && a.cx < r[2] && a.cy > r[1] && a.cy < r[3]);
        if let Some((name, r)) = card {
            for (what, ra) in &a.texts {
                if !inside(*ra, *r) {
                    out.push(format!("{what} {} leaves {name}", a.param));
                }
            }
        }
        // The gate line clears Contour's texts.
        if a.param == "contour" {
            for (what, ra) in &a.texts {
                if overlaps(*ra, panel.gate.rect) {
                    out.push(format!("the gate line meets Contour's {what}"));
                }
            }
        }
    }
    let card = |name: &str| ins.panels.iter().find(|x| x.0 == name).map(|x| x.1).unwrap_or_default();
    // Each hint clears its section's title by 8 px and stays in its panel.
    for h in &ins.hints {
        let title = panel.titles.iter().find(|x| x.0 == h.owner).map(|x| x.2);
        match title {
            Some(s) if s[2] + 8.0 <= h.rect[0] => {}
            Some(s) => out.push(format!("the hint {:?} meets its title ({:.1} px)", h.text, s[2] + 8.0 - h.rect[0])),
            None => out.push(format!("no title for the hint {:?}", h.text)),
        }
        if !inside(h.rect, card(&h.owner)) {
            out.push(format!("the hint {:?} leaves {}", h.text, h.owner));
        }
    }
    // The gate line stays in Contour, its lines apart.
    if !inside(panel.gate.rect, card("contour")) {
        out.push("the gate line leaves Contour".into());
    }
    // The wells' readouts in a row do not meet; their axis labels do not meet; all stay in the well.
    for (well, rows) in [(panel.excite.well, &panel.excite.readouts), (panel.spectrum.well, &panel.spectrum.readouts)] {
        for (i, a) in rows.iter().enumerate() {
            if !inside(a.1, well) {
                out.push(format!("readout {:?} leaves its well", a.0));
            }
            for b in &rows[i + 1..] {
                if (a.1[1] - b.1[1]).abs() < 0.5 && a.1[2] + 8.0 > b.1[0] && b.1[2] + 8.0 > a.1[0] {
                    out.push(format!("readouts {:?} and {:?} meet", a.0, b.0));
                }
            }
        }
    }
    for (well, axis) in [(panel.excite.well, &panel.excite.axis), (panel.spectrum.well, &panel.spectrum.axis)] {
        for (i, a) in axis.iter().enumerate() {
            if !inside(a.1, well) {
                out.push(format!("axis label {:?} leaves its well", a.0));
            }
            for b in &axis[i + 1..] {
                if overlaps(a.1, b.1) {
                    out.push(format!("axis labels {:?} and {:?} meet", a.0, b.0));
                }
            }
        }
    }
    // The flow arrow sits between the wells; the wells and the pad do not meet.
    if panel.arrow[0] < panel.excite.well[2] || panel.arrow[2] > panel.spectrum.well[0] {
        out.push("the flow arrow meets a well".into());
    }
    if panel.spectrum.well[2] > ins.hero.pad[0] - 1.0 {
        out.push("the modes well meets the pad".into());
    }
    // The footer: the credit, the rate line and the load readout apart.
    let rate = ins.notes.iter().find(|n| n.0 == super::RATE).map(|n| n.1).unwrap_or_default();
    let load = painted_rect(t, &ins.load).unwrap_or_default();
    if ins.credit_rect[2] + 16.0 > rate[0] {
        out.push(format!("the credit meets the rate line ({:.1} px)", ins.credit_rect[2] + 16.0 - rate[0]));
    }
    if rate[2] + 16.0 > load[0] {
        out.push(format!("the rate line meets the load ({:.1} px)", rate[2] + 16.0 - load[0]));
    }
    // Every picker name fits its button's slot (the short-name rule).
    for ((_, b, _), (name, _)) in ins.hero.picker.iter().zip(&ins.hero.picker_names) {
        let nw = text_w(&p, &tokens::TAG, "04");
        let slot = crate::instrument_editor::hero::name_slot(b[2] - b[0], nw);
        if text_w(&p, &tokens::chrome::BUTTON_FONT, name) > slot {
            out.push(format!("picker name {name} clips"));
        }
    }
    // The picker's group labels clear the buttons.
    for (g, r) in &ins.hero.groups {
        if ins.hero.picker.iter().any(|b| overlaps(*r, b.1)) {
            out.push(format!("group label {g} meets a button"));
        }
    }
    // Every segment's text fits its segment.
    for s in &ins.segments {
        for (o, r) in s.options.iter().zip(&s.segmented.segments) {
            let need = text_w(&p, &tokens::VALUE, o);
            if r[2] - r[0] + 0.01 < need {
                out.push(format!("segment {} {o}: {:.1} < {:.1}", s.param, r[2] - r[0], need));
            }
        }
    }
    out
}

/// A fault of the family's shared Shaper row (the Macro Oscillator's and the Resonator's too), not
/// of the Modal Voice's own layout: in the shipped fonts at the 1192 minimum the `Key track` and
/// `Env amt` labels' text boxes meet by 0.3 px (the Resonator's width test carries the same
/// exception). Only this exact fault is excused, overlap included: the same labels meeting by more
/// fail the test.
const SHAPER_KNOWN: &str = "label key_track meets filter_env_amount (0.3 px)";

#[test]
fn nothing_crowds_or_clips_at_the_design_width_and_the_minimum_at_both_scales() {
    let mut all = Vec::new();
    let mut known = 0;
    let mut total = 0;
    for ppp in [1.0, 1.5] {
        for width in [super::DESIGN_WIDTH, super::MIN_WIDTH] {
            let (mut t, tr) = open_at(width, ppp, None);
            let w = t.panel(tr).ins.window;
            assert_eq!(w[2] - w[0], width, "@{ppp}");
            let states = each_state(&mut t, tr, |t, state| {
                for f in faults(t, tr).into_iter().chain(clipped(t, tr)) {
                    if width == super::MIN_WIDTH && f == SHAPER_KNOWN {
                        known += 1;
                        continue;
                    }
                    all.push(format!("{state}, {width} @{ppp}: {f}"));
                }
            });
            assert_eq!(states, STATES, "every model with every derived text");
            total += states;
        }
    }
    assert_eq!(all, Vec::<String>::new());
    // The shared Shaper's crowding at the minimum is seen in every state at both scales (when it is
    // fixed, this count drops and the exception must go).
    assert_eq!(known, total / 2, "the known Shaper fault at the minimum");
}

/// The states [`each_state`] draws: per model the base and fifteen region settings, then the four
/// dispersions on String and the eleven chords on Chord Strings.
const STATES: usize = 4 * 16 + 4 + 11;

#[test]
fn the_plex_fonts_are_the_ones_measured() {
    let (t, _) = open_at(super::DESIGN_WIDTH, 1.0, None);
    let sans = egui::FontFamily::Name(crate::tokens::FAMILY_SANS.into());
    assert!(crate::theme::has_family(&t.ctx, crate::tokens::FAMILY_SANS), "Plex Sans is installed");
    assert_eq!(tokens::LABEL_CAPTION.font_id(&t.ctx).family, sans, "the caption role draws in Plex Sans");
    // Negative control: without the rig's fonts the role falls back to egui's default family.
    let plain = egui::Context::default();
    for _ in 0..2 {
        let mut o = plain.run_ui(egui::RawInput::default(), |ui| crate::theme::probe_fonts(ui.ctx()));
        o.textures_delta.clear();
    }
    assert!(!crate::theme::has_family(&plain, crate::tokens::FAMILY_SANS));
    assert_ne!(tokens::LABEL_CAPTION.font_id(&plain).family, sans);
}

#[test]
fn the_check_finds_crowding_when_the_window_is_too_narrow() {
    // Negative control: 200 under the minimum the exciter row and the wells crowd.
    let narrow = super::MIN_WIDTH - 200.0;
    let (mut t, tr) = open_at(narrow, 1.0, Some(narrow));
    t.set(tr, "model", CHORD_STRINGS as f32);
    t.set(tr, "geometry", 40.0);
    t.set(tr, "contour", 50.0);
    let f: Vec<String> = faults(&t, tr).into_iter().chain(clipped(&t, tr)).collect();
    assert!(!f.is_empty(), "at {narrow}");
}

/// The title bar's faults at a width: rects that meet or leave the bar (the Macro Oscillator's
/// title bar test's list), a preset field outside its range, a device title cut.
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
            let b = t.panel(tr).ins.title;
            assert_eq!(b.device, "Modal Voice");
            assert_eq!(title_faults(&t, &b), Vec::<String>::new(), "at {width} @{ppp}");
        }
    }
    // Negative control: a bar whose save button is moved onto the preset field fails.
    let (t, tr) = open_at(super::MIN_WIDTH, 1.0, None);
    let mut b = t.panel(tr).ins.title;
    b.save = b.field;
    assert!(!title_faults(&t, &b).is_empty());
}

#[test]
fn the_minimum_is_a_multiple_of_8_and_the_window_opens_at_it_at_both_scales() {
    let min = super::MIN_WIDTH;
    assert_eq!(min % 8.0, 0.0);
    for ppp in [1.0, 1.5] {
        // A screen just wide enough for the minimum and its margins opens the window at it.
        let (t, tr) = open_at(min, ppp, None);
        let w = t.panel(tr).ins.window;
        assert_eq!(w[2] - w[0], min, "@{ppp}");
    }
}

/// The Macro Oscillator's floor case at 150% scaling: each knob at its floor dragged up by one
/// physical pixel and back (2/3 pt each way, coarse and fine, through the knob's own drag and the
/// parameter's taper) reads as the floor does.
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
    let knobs = t.panel(tr).ins.knobs;
    assert!(knobs.len() > 20, "{} knobs", knobs.len());
    let mut bad = Vec::new();
    for k in &knobs {
        let param = info.param(&k.param).unwrap();
        for fine in [false, true] {
            let v = round_trip(param, fine);
            if param.format(v) != param.format(param.min) {
                bad.push(format!("{} fine {fine}: {v} reads {}", k.param, param.format(v)));
            }
        }
    }
    assert_eq!(bad, Vec::<String>::new());
}
