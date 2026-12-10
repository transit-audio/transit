//! The Texture Synth laid out at its design width and at its minimum, at 1 and 1.5 pixels per point
//! (#778; the Macro Oscillator's 326-X rule), in the shipped fonts (IBM Plex, installed as the app
//! installs them: `crate::fonts::bundled_for_tests`): both extension sections open, every knob at
//! the widest value it prints, then every state a derived text follows: every bank and every line
//! between two banks (the header and the wave readout), every kind of grain stream free and latched
//! (with Seed and Freeze, and every division boundary: the description, Density's sub-label, Seed's
//! line, the lane's readouts), and the grain settings' extremes (the sub-labels and the wave and
//! envelope readouts). No text painted in the window is cut by its clip rectangle, the texts the
//! panel derives are painted, no two texts in the hero row or the footer meet, no knob's label,
//! sub-label or value meets its neighbor or leaves its panel, the toggles' lines stay in Play and off
//! the toggles, the header hint and Mono Grains clear their section labels, the wells' readouts do
//! not meet, every picker text fits its button, and the footer's lines clear the credit and the load.

use super::sections::{HINT, MONO};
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

fn r4(r: egui::Rect) -> [f32; 4] {
    [r.min.x, r.min.y, r.max.x, r.max.y]
}

/// The text the editor's window painted reading exactly `want`, the first (its galley's box).
fn painted_rect(t: &T, tr: TrackId, want: &str) -> Option<[f32; 4]> {
    window_texts(t, tr, [f32::MIN, f32::MIN, f32::MAX, f32::MAX]).into_iter().find(|x| x.0 == want).map(|x| r4(x.3))
}

/// The value of `param` whose printed text is the widest (the Macro Oscillator's width test's rule).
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

/// Sets parameters through the command a control sends, then draws.
fn set_all(t: &mut T, tr: TrackId, values: &[(&str, f32)]) {
    for (id, v) in values {
        t.app.run("mix.instrument_param", serde_json::json!({"track": tr.0, "param": id, "value": v})).unwrap();
    }
    t.frames(3);
}

/// Opens the panel at window width `width` and `ppp` pixels per point (a lower minimum `min` lets it
/// go under [`super::MIN_WIDTH`]) with every knob at its widest value.
pub fn open_at(width: f32, ppp: f32, min: Option<f32>) -> (T, TrackId) {
    let (mut t, tr) = T::open();
    t.ctx.set_pixels_per_point(ppp);
    t.app.builtin_editor.devices.min_override = min;
    t.screen = egui::vec2(width + 2.0 * crate::device_window::SCREEN_MARGIN, 2400.0);
    t.frames(3);
    set_all(&mut t, tr, &[("shaper", 1.0), ("mod1_source", 1.0), ("mod1_dest", 2.0)]);
    t.expand(tr);
    let p = painter(&t);
    let info = super::test_rig::info();
    let widest: Vec<(String, f32)> = t.panel(tr).base.knobs.iter().map(|k| (k.param.clone(), widest(&p, info.param(&k.param).unwrap()).0)).collect();
    let values: Vec<(&str, f32)> = widest.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    set_all(&mut t, tr, &values);
    (t, tr)
}

/// The states a derived text follows, each a label and the values that make it.
pub fn states() -> Vec<(String, Vec<(&'static str, f32)>)> {
    let mut out = Vec::new();
    // Every bank and every line between two banks.
    for k in 0..12 {
        out.push((format!("bank {}", k + 1), vec![("feedback", (k as f32 + 0.5) / 12.0 * 100.0)]));
    }
    for k in 1..12 {
        out.push((format!("line {k}/{}", k + 1), vec![("feedback", k as f32 / 12.0 * 100.0)]));
    }
    // Every kind of stream: free with Seed and Freeze, latched with Freeze and at every division
    // boundary; with the longest bank text in the header.
    let bank = ("feedback", 11.0 / 12.0 * 100.0);
    for d in [0.0, 20.0, 47.9, 50.0, 52.1, 80.0, 100.0] {
        for seed in [0.0, 1.0] {
            for freeze in [0.0, 1.0] {
                out.push((
                    format!("density {d} seed {seed} freeze {freeze}"),
                    vec![bank, ("seed_latch", 0.0), ("density", d), ("seed", seed), ("freeze", freeze)],
                ));
            }
        }
    }
    let boundaries = (1..=8).map(|k| k as f32 / 17.2 * 100.0);
    for d in [0.0, 20.0, 28.0, 47.9, 50.0, 52.1, 70.0, 100.0].into_iter().chain(boundaries) {
        for freeze in [0.0, 1.0] {
            out.push((
                format!("latched density {d} freeze {freeze}"),
                vec![bank, ("seed_latch", 1.0), ("density", d), ("seed", 0.0), ("freeze", freeze)],
            ));
        }
    }
    // The grain settings' extremes: hold and rise shares, the shortest and longest grains, every
    // Random kind, Pitch's ends, Time's ends.
    for (shape, size, random, pitch, time) in [
        (0.0, 100.0 / 3.0, -100.0, -24.0, 0.0),
        (15.0, 0.0, 30.0, 24.0, 100.0),
        (100.0 / 3.0, 100.0, 0.0, 0.0, 0.0),
        (60.0, 75.0, -40.0, 12.0, 100.0),
        (100.0, 50.0, 100.0, -12.0, 50.0),
    ] {
        out.push((
            format!("shape {shape} size {size} random {random}"),
            vec![
                ("shape", shape),
                ("size", size),
                ("time_random", random),
                ("size_random", random),
                ("shape_random", random),
                ("pitch_random", random),
                ("pitch", pitch),
                ("time", time),
            ],
        ));
    }
    out
}

/// Every state in turn: calls `check` with its label after drawing it.
pub fn each_state(t: &mut T, tr: TrackId, mut check: impl FnMut(&T, String)) {
    for (label, values) in states() {
        set_all(t, tr, &values);
        check(t, label);
    }
}

/// Every text painted in `area` (its center inside): the text, the bounds of the glyphs it painted
/// (the galley's mesh bounds), the clip rectangle it was painted with and its galley's box.
fn painted_texts(shapes: &[egui::epaint::ClippedShape], area: [f32; 4]) -> Vec<(String, egui::Rect, egui::Rect, egui::Rect)> {
    fn walk(shape: &egui::Shape, clip: egui::Rect, out: &mut Vec<(String, egui::Rect, egui::Rect, egui::Rect)>) {
        match shape {
            egui::Shape::Text(s) => out.push((
                s.galley.text().to_string(),
                s.galley.mesh_bounds.translate(s.pos.to_vec2()),
                clip,
                egui::Rect::from_min_size(s.pos, s.galley.size()),
            )),
            egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, clip, out)),
            _ => {}
        }
    }
    let mut all = Vec::new();
    shapes.iter().for_each(|c| walk(&c.shape, c.clip_rect, &mut all));
    let a = egui::Rect::from_min_max(egui::pos2(area[0], area[1]), egui::pos2(area[2], area[3]));
    all.retain(|(text, r, _, _)| !text.trim().is_empty() && r.is_positive() && a.contains(r.center()));
    all
}

/// The shapes the editor's window painted: from its frame (the first rect shape on the window's
/// rect) on. The app behind the floating window paints before it, under it.
fn window_shapes(t: &T, tr: TrackId) -> &[egui::epaint::ClippedShape] {
    let w = t.panel(tr).base.window;
    let near = |a: f32, b: f32| (a - b).abs() < 1.5;
    let at = t.shapes.iter().position(|c| {
        matches!(&c.shape, egui::Shape::Rect(r) if near(r.rect.min.x, w[0]) && near(r.rect.min.y, w[1]) && near(r.rect.max.x, w[2]) && near(r.rect.max.y, w[3]))
    });
    &t.shapes[at.expect("the window's frame is painted")..]
}

/// The texts the editor's window painted in `area`, their clip inside the window.
fn window_texts(t: &T, tr: TrackId, area: [f32; 4]) -> Vec<(String, egui::Rect, egui::Rect, egui::Rect)> {
    let w = t.panel(tr).base.window;
    let mut v = painted_texts(window_shapes(t, tr), area);
    v.retain(|x| inside(r4(x.2), w));
    v
}

/// Texts the clip rectangle they were painted with cuts, and expected texts not painted at all.
pub fn clipped(t: &T, tr: TrackId) -> Vec<String> {
    let p = t.panel(tr);
    let texts = window_texts(t, tr, p.base.window);
    let mut out: Vec<String> = texts
        .iter()
        .filter(|(_, r, clip, _)| !clip.expand(0.01).contains_rect(*r))
        .map(|(text, r, clip, _)| format!("{text:?} cut by its clip: {r:?} in {clip:?}"))
        .collect();
    let mut want: Vec<String> = vec![p.base.hero.model_name.clone(), p.base.hero.model_desc.clone()];
    want.extend(p.base.knobs.iter().filter(|k| !k.sub.is_empty()).map(|k| k.sub.clone()));
    want.extend(p.base.captions.iter().flat_map(|c| c.lines.iter().map(|l| l.0.clone())));
    let c = &p.cloud;
    want.extend([
        c.wave.readout.clone(),
        c.wave.right.clone(),
        c.lane.readout.clone(),
        c.lane.right.clone(),
        c.envelope.readout.clone(),
        c.envelope.right.clone(),
    ]);
    want.extend(c.lane.ticks.iter().map(|x| x.0.clone()));
    want.extend(c.banks.iter().chain(&c.qualities).flat_map(|b| [b.tag.clone(), b.name.clone()]).filter(|s| !s.is_empty()));
    want.extend(p.footer_lines.iter().map(|l| l.0.clone()));
    for w in want {
        if !texts.iter().any(|(text, ..)| *text == w) {
            out.push(format!("{w:?} not painted"));
        }
    }
    // Each toggle's line reads its whole text.
    for cap in &p.base.captions {
        let joined: Vec<&str> = cap.lines.iter().map(|l| l.0.as_str()).collect();
        if joined.join(" ") != cap.text {
            out.push(format!("the {} line reads {joined:?}, not {:?}", cap.owner, cap.text));
        }
    }
    if overlaps(p.base.hero.model_desc_rect, p.base.hero.model_rect) {
        out.push("the description meets the bank's name".into());
    }
    out
}

/// Every crowding fault of the panel as last drawn.
pub fn faults(t: &T, tr: TrackId) -> Vec<String> {
    let panel = t.panel(tr);
    let base = &panel.base;
    let p = painter(t);
    let mut out = Vec::new();
    struct K {
        param: String,
        y: f32,
        texts: Vec<(&'static str, [f32; 4])>,
        cx: f32,
        cy: f32,
    }
    let ks: Vec<K> = base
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
        let card = base.panels.iter().find(|(_, r)| a.cx > r[0] && a.cx < r[2] && a.cy > r[1] && a.cy < r[3]);
        if let Some((name, r)) = card {
            for (what, ra) in &a.texts {
                if !inside(*ra, *r) {
                    out.push(format!("{what} {} leaves {name}", a.param));
                }
            }
        }
    }
    let card = |name: &str| base.panels.iter().find(|x| x.0 == name).map(|x| x.1).unwrap_or_default();
    // No two texts in the hero row or the footer meet (painted glyphs).
    let hero = [card("cloud")[0], card("cloud")[1], card("mix")[2], card("mix")[3]];
    let footer = [base.window[0], base.window[3] - super::FOOTER_H, base.window[2], base.window[3]];
    for area in [hero, footer] {
        let texts = window_texts(t, tr, area);
        for (i, a) in texts.iter().enumerate() {
            for b in &texts[i + 1..] {
                if overlaps(r4(a.1), r4(b.1)) {
                    out.push(format!("{:?} meets {:?}", a.0, b.0));
                }
            }
        }
    }
    // The toggles' lines: in Play, off every toggle, clear of each other.
    let toggles: Vec<[f32; 4]> =
        base.toggles.iter().filter(|x| ["seed", "seed_latch", "freeze"].contains(&x.param.as_str())).map(|x| x.toggle.rect).collect();
    for c in &base.captions {
        if !inside(c.rect, card("play")) {
            out.push(format!("the {} line leaves Play", c.owner));
        }
        for tg in &toggles {
            if overlaps(c.rect, *tg) {
                out.push(format!("the {} line meets a toggle", c.owner));
            }
        }
        for d in &base.captions {
            if c.owner < d.owner && overlaps(c.rect, d.rect) {
                out.push(format!("the {} and {} lines meet", c.owner, d.owner));
            }
        }
    }
    for tg in &toggles {
        if !inside(*tg, card("play")) {
            out.push("a toggle leaves Play".into());
        }
    }
    // The hint clears PLAY and Mono Grains clears GRAINS by 8.
    for (label, other, what) in [
        ("PLAY", base.hints.iter().find(|h| h.owner == "play").map(|h| h.rect), HINT),
        ("GRAINS", base.toggles.iter().find(|x| x.param == "mono_grains").map(|x| x.toggle.rect), MONO),
    ] {
        match (painted_rect(t, tr, label), other) {
            (Some(l), Some(o)) if l[2] + 8.0 <= o[0] => {}
            (Some(l), Some(o)) => out.push(format!("{what} meets {label} ({:.1} px)", l[2] + 8.0 - o[0])),
            x => out.push(format!("{label} or {what} not painted: {x:?}")),
        }
    }
    // The wells' readouts do not meet.
    let c = &panel.cloud;
    for (l, r) in [(&c.wave.readout, &c.wave.right), (&c.lane.readout, &c.lane.right), (&c.envelope.readout, &c.envelope.right)] {
        match (painted_rect(t, tr, l), painted_rect(t, tr, r)) {
            (Some(a), Some(b)) if a[2] + 8.0 <= b[0] => {}
            (Some(a), Some(b)) => out.push(format!("{l:?} meets {r:?} ({:.1} px)", a[2] + 8.0 - b[0])),
            x => out.push(format!("{l:?} or {r:?} not painted: {x:?}")),
        }
    }
    if let [a, b] = &c.lane.ticks[..]
        && a.1[2] + 8.0 > b.1[0]
    {
        out.push(format!("the lane's axis texts meet ({:.1} px)", a.1[2] + 8.0 - b.1[0]));
    }
    for (text, r) in &c.lane.ticks {
        if !inside(*r, c.lane.well) {
            out.push(format!("the lane's {text:?} leaves its well"));
        }
    }
    // Every picker text fits its button (inside its 2 px clip).
    for b in c.banks.iter().chain(&c.qualities) {
        let slot = [b.rect[0] + 2.0, b.rect[1] + 2.0, b.rect[2] - 2.0, b.rect[3] - 2.0];
        let mut parts = vec![b.name_rect];
        if !b.tag.is_empty() {
            parts.push(b.tag_rect);
        }
        if parts.iter().any(|r| !inside(*r, slot)) {
            out.push(format!("picker button {} {} does not fit", b.tag, b.name));
        }
    }
    // The footer's lines clear the credit and the load by 24, and stay in the window.
    let load = painted_rect(t, tr, &base.load);
    for (text, r) in &panel.footer_lines {
        if r[0] < base.credit_rect[2] + 24.0 - 0.01 {
            out.push(format!("the footer line {text:?} meets the credit"));
        }
        if let Some(l) = load
            && r[2] > l[0] - 24.0 + 0.01
        {
            out.push(format!("the footer line {text:?} meets the load"));
        }
        if !inside(*r, base.window) {
            out.push(format!("the footer line {text:?} leaves the window"));
        }
    }
    // Every segment's text fits its segment (the Shaper's).
    for s in &base.segments {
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
/// of the Texture Synth's own layout: in the shipped fonts at the 1192 minimum the `Key track` and
/// `Env amt` labels' text boxes meet by 0.3 px. The Resonator's width test carries the same
/// exception; only this exact fault is excused, overlap included.
const SHAPER_KNOWN: &str = "label key_track meets filter_env_amount (0.3 px)";

#[test]
fn nothing_crowds_or_clips_at_the_design_width_and_the_minimum_at_both_scales() {
    let mut all = Vec::new();
    let mut known = 0;
    let n = states().len();
    for ppp in [1.0, 1.5] {
        for width in [super::DESIGN_WIDTH, super::MIN_WIDTH] {
            let (mut t, tr) = open_at(width, ppp, None);
            let w = t.panel(tr).base.window;
            assert_eq!(w[2] - w[0], width, "@{ppp}");
            let mut seen = 0;
            each_state(&mut t, tr, |t, state| {
                seen += 1;
                for f in faults(t, tr).into_iter().chain(clipped(t, tr)) {
                    if width == super::MIN_WIDTH && f == SHAPER_KNOWN {
                        known += 1;
                        continue;
                    }
                    all.push(format!("{state}, {width} @{ppp}: {f}"));
                }
            });
            assert_eq!(seen, n);
        }
    }
    assert_eq!(all, Vec::<String>::new());
    // The shared Shaper's crowding at the minimum is seen in every state at both scales (when it is
    // fixed, this count drops and the exception must go).
    assert_eq!(known, 2 * n, "the known Shaper fault at the minimum");
}

#[test]
fn the_plex_fonts_are_the_ones_measured() {
    // The rig installs the shipped faces: the caption role resolves to Plex Sans, and Latch's line
    // measures what Plex's advance widths give (about 107 pt at 11 pt), not a fallback's.
    let (t, _) = open_at(super::DESIGN_WIDTH, 1.0, None);
    let sans = egui::FontFamily::Name(crate::tokens::FAMILY_SANS.into());
    assert!(crate::theme::has_family(&t.ctx, crate::tokens::FAMILY_SANS), "Plex Sans is installed");
    assert_eq!(tokens::LABEL_CAPTION.font_id(&t.ctx).family, sans);
    let w = text_w(&painter(&t), &tokens::LABEL_CAPTION, super::sections::LATCH_LINE);
    assert!((w - 107.0).abs() < 3.0, "Latch's line in Plex Sans 11 is about 107 pt: {w}");
}

#[test]
fn the_check_finds_crowding_when_the_window_is_too_narrow() {
    // Negative control: 200 under the minimum the sections crowd.
    let narrow = super::MIN_WIDTH - 200.0;
    let (mut t, tr) = open_at(narrow, 1.0, Some(narrow));
    set_all(&mut t, tr, &[("feedback", 11.0 / 12.0 * 100.0), ("seed_latch", 1.0), ("density", 300.0 / 17.2), ("freeze", 1.0)]);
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
            let b = t.panel(tr).base.title;
            assert_eq!(b.device, "Texture Synth");
            assert_eq!(title_faults(&t, &b), Vec::<String>::new(), "at {width} @{ppp}");
        }
    }
    // Negative control: a bar whose save button is moved onto the preset field fails.
    let (t, tr) = open_at(super::MIN_WIDTH, 1.0, None);
    let mut b = t.panel(tr).base.title;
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
        let w = t.panel(tr).base.window;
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
    let knobs = t.panel(tr).base.knobs;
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
