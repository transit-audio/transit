//! The frequency strip in this device (README, "Frequency strip in this device"; ADR 0053 amendment
//! 2026-12-10, D3 to D5): the split's three band responses and the two crossover handles on the
//! shared axis across the band columns.
//!
//! The handles sit at the used crossovers ([`transit_dsp::plugins::multiband::used_crossovers`]). A
//! drag, a key and a wheel notch start from the used value and stop at the one-octave spacing, so
//! the engine refuses none and the other handle never moves; over a stored pair that breaks the
//! spacing their first write sets both crossovers to what is shown. A typed value and a reset are one
//! write of one crossover, which the engine may refuse: its words go to the note row ([`super::note`]).

use super::handle::{self, Axis, Gesture, Handle};
use super::{BANDS, Dev, MultibandLayout, finish, note};
use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::theme::TOKENS;
use crate::tokens::{self, frequency::strip as s, multiband as mb};
use crate::widgets::{self, caps_pair, frequency_axis as axis, r4};
use egui::{Align2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use std::sync::Arc;
use transit_dsp::plugins::multiband::{band_response_db, used_crossovers};

/// The two crossovers from left to right: parameter and name.
pub const CROSSOVERS: [(&str, &str); 2] = [("xover_low", "Low \u{b7} Mid crossover"), ("xover_high", "Mid \u{b7} High crossover")];

/// A crossover handle as last drawn.
#[derive(Debug, Clone, Default)]
pub struct CrossoverRecord {
    pub param: String,
    /// The used value as its tag prints it, and the tag's box.
    pub value: String,
    pub tag: [f32; 4],
    /// The line (as wide as it draws), its tab, and where a press takes the handle.
    pub line: [f32; 4],
    pub tab: [f32; 4],
    pub hit: [f32; 4],
    /// The outline at the shown value while it is not the used one.
    pub ghost: Option<[f32; 4]>,
}

/// The strip as last drawn.
#[derive(Debug, Clone, Default)]
pub struct StripRecord {
    pub handles: Vec<CrossoverRecord>,
    /// The band names and the axis labels as printed and where they sit.
    pub names: Vec<(String, [f32; 4])>,
    pub labels: Vec<(String, [f32; 4])>,
    /// The spacing stop between the handles, while a drag is held at it: its line and its words' box.
    pub stop: Option<[[f32; 4]; 2]>,
    /// The band responses' points in the plot, and how often they have been computed.
    pub responses: Vec<Vec<egui::Pos2>>,
    pub computed: u32,
}

/// The id of a crossover's handle on the insert `uid` (its field is `id.with("editing")`).
pub fn handle_id(uid: u64, param: &str) -> egui::Id {
    egui::Id::new(("multiband_crossover", uid, param))
}

/// What the band responses depend on.
#[derive(Clone, Copy, PartialEq)]
struct Inputs {
    used: [f32; 2],
    rate: f32,
    width: f32,
    ppp: f32,
}

/// The band responses in dB, one value per point of the plot's width.
#[derive(Clone)]
struct Responses {
    inputs: Inputs,
    points: Arc<Vec<[f32; 3]>>,
    computed: u32,
}

/// The responses for `inputs`: the kept ones while nothing they depend on has changed.
fn responses(ui: &Ui, dev: Dev, plot: Rect, inputs: Inputs) -> Responses {
    let id = egui::Id::new(("multiband_responses", dev.uid()));
    let kept = ui.data(|d| d.get_temp::<Responses>(id));
    if let Some(r) = kept.as_ref().filter(|r| r.inputs == inputs) {
        return r.clone();
    }
    let inner = plot.shrink(1.0);
    let points = (0..=inner.width().round() as usize)
        .map(|i| band_response_db(inputs.used[0], inputs.used[1], inputs.rate, axis::hz_at(plot, inner.min.x + i as f32)))
        .collect();
    let new = Responses { inputs, points: Arc::new(points), computed: kept.map_or(0, |r| r.computed) + 1 };
    ui.data_mut(|d| d.insert_temp(id, new.clone()));
    new
}

/// The lowest and the highest value a drag, a key or a wheel notch of crossover `which` reaches
/// while the other handle sits at `other`, and whether each end is the one-octave spacing (else it
/// is the parameter's own range).
fn stops(dev: Dev, which: usize, other: f32) -> [(f32, bool); 2] {
    let (lo, hi) = dev.param(CROSSOVERS[which].0).map_or((0.0, f32::MAX), |p| (p.min, p.max));
    if which == 0 {
        [(lo, false), if other / 2.0 <= hi { ((other / 2.0).max(lo), true) } else { (hi, false) }]
    } else {
        [if other * 2.0 >= lo { ((other * 2.0).min(hi), true) } else { (lo, false) }, (hi, false)]
    }
}

/// Writes `params` as one step of the gesture on `moved`; `Err` with the engine's words when it
/// refuses them.
fn write(app: &mut StudioApp, dev: Dev, moved: &str, params: &[(&str, f32)]) -> Result<(), String> {
    let (t, slot) = dev.key;
    // Refused beside a take that may be shifted before anything changes; it says so itself.
    if params.iter().any(|(id, _)| app.refuse_shifted_param(t, slot, id)) {
        return Ok(());
    }
    app.builtin_editor.gesture = true;
    for (id, _) in params {
        app.touch_param(t, slot, id, false);
    }
    let (command, args) = if let [(id, v)] = params {
        ("mix.insert_param", json!({"track": t.0, "slot": slot, "param": id, "value": v}))
    } else {
        let all: serde_json::Map<String, serde_json::Value> = params.iter().map(|(id, v)| (id.to_string(), json!(v))).collect();
        ("mix.insert_params", json!({"track": t.0, "slot": slot, "params": all}))
    };
    // One key for the whole gesture, so its first write and the later ones are one undo step.
    match app.execute_ui_merged(command, &args, &format!("param:{}:{slot}:{moved}", t.0)) {
        Ok(_) => Ok(()),
        Err(transit_engine::EngineError::BadParams(_, words)) => Err(words),
        Err(e) => Err(e.to_string()),
    }
}

/// The crossovers as the panel shows them: the shown pair (the lane's value where one plays), and
/// the used pair, where the handles sit.
#[derive(Clone, Copy)]
struct Pair {
    shown: [f32; 2],
    used: [f32; 2],
}

fn pair(shown: [f32; 2], rate: f32) -> Pair {
    let (low, high) = used_crossovers(shown[0], shown[1], rate);
    Pair { shown, used: [low, high] }
}

/// Applies a gesture on crossover `which`; returns the pair shown after it, and whether a drag is
/// held at the spacing.
fn apply(app: &mut StudioApp, ui: &Ui, dev: Dev, which: usize, plot: Rect, now: Pair, g: &Gesture) -> (Option<[f32; 2]>, bool) {
    let id = CROSSOVERS[which].0;
    let Some(p) = dev.param(id) else { return (None, false) };
    let result = |app: &mut StudioApp, params: &[(&str, f32)]| match write(app, dev, id, params) {
        Ok(()) => {
            let mut shown = now.shown;
            for (id, v) in params {
                shown[usize::from(*id == CROSSOVERS[1].0)] = *v;
            }
            Some(shown)
        }
        Err(words) => {
            note::refused(app, dev, words);
            None
        }
    };
    // Where the other handle was when the drag began: what the whole drag stops against.
    let captured = handle_id(dev.uid(), id).with("other");
    let mut other = now.used[1 - which];
    let (target, dragged) = match g {
        Gesture::Reset => return (result(app, &[(id, p.default)]), false),
        Gesture::Typed(text) => {
            let v = crate::device_editor::parse(p, text, app.ui.middle_c);
            return (v.and_then(|v| result(app, &[(id, v)])), false);
        }
        Gesture::Step { by, fine, .. } => (now.used[which] * (by * s::KEY_OCTAVES[usize::from(*fine)]).exp2(), false),
        Gesture::Drag { at, started } => {
            if *started {
                ui.data_mut(|d| d.insert_temp(captured, other));
            } else {
                other = ui.data(|d| d.get_temp(captured)).unwrap_or(other);
            }
            (axis::hz_at(plot, *at), true)
        }
    };
    let [(lo, lo_spacing), (hi, hi_spacing)] = stops(dev, which, other);
    let v = target.clamp(lo, hi);
    let held = dragged && ((lo_spacing && target <= lo) || (hi_spacing && target >= hi));
    if v == now.used[which] {
        return (None, held);
    }
    // A pair the engine would refuse, or one that is not what the handles show, is set whole: the
    // other crossover to where its handle already sits.
    let refused = transit_dsp::builtin_check_param(super::MULTIBAND, &dev.ins.params, id, v).is_err();
    let shown = if now.shown != now.used || refused { result(app, &[(id, v), (CROSSOVERS[1 - which].0, other)]) } else { result(app, &[(id, v)]) };
    (shown, held)
}

/// A crossover's line, tab, hit area and tag at the used pair.
struct Place {
    line_x: f32,
    tab: Rect,
    hit: Rect,
    text: String,
    tag: Rect,
}

/// Both handles' places in `plot` for the used pair, the tags on the side the README's rule puts
/// them on.
fn places(app: &StudioApp, ui: &Ui, dev: Dev, plot: Rect, used: [f32; 2]) -> [Place; 2] {
    let x = used.map(|hz| axis::x_of(plot, hz));
    let halfway = (x[0] + x[1]) / 2.0;
    [0, 1].map(|i| {
        let text = dev.param(CROSSOVERS[i].0).map(|p| super::value_text(app, p, used[i])).unwrap_or_default();
        let w = widgets::role_size(ui.painter(), &tokens::VALUE, &text).x + 2.0 * s::TAG_PADDING;
        let mut hit = Rect::from_x_y_ranges(x[i] - s::HANDLE_HIT..=x[i] + s::HANDLE_HIT, plot.y_range());
        let mut limit = plot.max.x - s::TAG_EDGE;
        if i == 0 {
            hit.max.x = hit.max.x.min(halfway);
            limit = limit.min(x[1] - s::HANDLE_WIDTH / 2.0 - s::TAG_NEIGHBOR);
        } else {
            hit.min.x = hit.min.x.max(halfway.next_up());
        }
        let right = x[i] + s::TAG_GAP;
        let left = if right + w > limit { x[i] - s::TAG_GAP - w } else { right };
        Place {
            line_x: x[i],
            tab: Rect::from_min_size(pos2(x[i] - s::HANDLE_TAB[0] / 2.0, plot.min.y), vec2(s::HANDLE_TAB[0], s::HANDLE_TAB[1])),
            hit,
            text,
            tag: Rect::from_min_size(pos2(left, plot.min.y + s::TAG_TOP), vec2(w, s::TAG_HEIGHT)),
        }
    })
}

/// A handle's line `width` wide at `x`, the plot's full height inside its edge.
fn line(plot: Rect, x: f32, width: f32) -> Rect {
    Rect::from_x_y_ranges(x - width / 2.0..=x + width / 2.0, plot.min.y + 1.0..=plot.max.y - 1.0)
}

/// Draws the strip into `plot` (its labels in the row under it) and runs its handles. `dims` is
/// each band's opacity. Returns the used crossovers after the frame's gestures.
pub(crate) fn show(
    app: &mut StudioApp,
    ui: &mut Ui,
    dev: Dev,
    plot: Rect,
    dims: [f32; 3],
    lay: &mut EditorLayout,
    out: &mut MultibandLayout,
) -> (f32, f32) {
    let t = &TOKENS;
    let rate = app.engine.session().sample_rate.as_f64() as f32;
    let mut now = pair(CROSSOVERS.map(|(id, _)| dev.value(app, id)), rate);
    let well = ui.interact(plot, egui::Id::new(("multiband_strip", dev.uid())), Sense::hover());
    crate::help::hover(ui, &well, crate::help::Id::MultibandStrip);
    // The gestures first, so everything below draws what they set.
    let before = places(app, ui, dev, plot, now.used);
    let (mut states, mut stop) = (Vec::new(), false);
    for (i, place) in before.iter().enumerate() {
        let (id, name) = CROSSOVERS[i];
        let entry = dev.param(id).map(|p| crate::device_editor::entry_text(p, dev.value(app, id), app.ui.middle_c)).unwrap_or_default();
        let h = Handle {
            uid: dev.uid(),
            id: handle_id(dev.uid(), id),
            axis: Axis::X,
            at: place.line_x,
            mark: line(plot, place.line_x, s::HANDLE_WIDTH).union(place.tab),
            hit: place.hit,
            label: place.tag,
            field: place.tag,
            name,
            value: now.used[i],
            text: &place.text,
            entry: &entry,
            fine: s::HANDLE_FINE,
        };
        let got = handle::interact(app, ui, &h);
        if let Some(g) = &got.gesture {
            let (shown, held) = apply(app, ui, dev, i, plot, now, g);
            stop |= held;
            if let Some(shown) = shown {
                now = pair(shown, rate);
            }
        }
        finish(app, ui, dev, id, &got.response, h.hit, None, lay);
        if got.editing {
            out.typing = Some(h.id);
        }
        states.push((got.active, got.editing));
    }
    let mut rec = StripRecord::default();
    // The plot and its grid.
    ui.painter().rect(plot, s::RADIUS, t.surface_inset, Stroke::new(1.0, t.line_inset), StrokeKind::Inside);
    axis::grid(ui.painter(), plot);
    rec.labels = axis::labels(ui.painter(), plot);
    // The responses, clipped at the scale's low end, then the band names.
    let inner = plot.shrink(1.0);
    let [low_db, high_db] = s::RESPONSE_DB;
    let (y0, y1) = (plot.max.y - s::RESPONSE_INSET, plot.min.y + s::RESPONSE_INSET);
    let y_of = |db: f32| y0 + (db - low_db) / (high_db - low_db) * (y1 - y0);
    let inputs = Inputs { used: now.used, rate, width: plot.width(), ppp: ui.ctx().pixels_per_point() };
    let curves = responses(ui, dev, plot, inputs);
    rec.computed = curves.computed;
    let clipped = ui.painter().with_clip_rect(Rect::from_x_y_ranges(inner.x_range(), inner.min.y..=y0).intersect(ui.painter().clip_rect()));
    let edges = [(tokens::frequency::axis::MIN_HZ, now.used[0]), (now.used[0], now.used[1]), (now.used[1], tokens::frequency::axis::MAX_HZ)];
    for (b, (id, name)) in BANDS.iter().enumerate() {
        let ink = if dev.on(app, &format!("{id}_solo")) { t.text } else { t.text_faint };
        let stroke = Stroke::new(s::RESPONSE_WIDTH, ink.gamma_multiply(dims[b]));
        let points: Vec<egui::Pos2> = curves
            .points
            .iter()
            .enumerate()
            // Well below the clip there is nothing to see: the line only keeps its direction.
            .map(|(i, db)| pos2(inner.min.x + i as f32, y_of(db[b].max(2.0 * low_db))))
            .collect();
        if dev.on(app, &format!("{id}_on")) {
            clipped.add(Shape::line(points.clone(), stroke));
        } else {
            clipped.extend(Shape::dashed_line(&points, stroke, mb::STRIP_DASH[0], mb::STRIP_DASH[1]));
        }
        rec.responses.push(points);
        // The name at the band's geometric center between its used edges.
        let text = name.to_uppercase();
        let w = widgets::role_size(ui.painter(), &mb::STRIP_NAME, &text).x;
        let center = axis::x_of(plot, (edges[b].0 * edges[b].1).sqrt());
        let center = center.clamp(plot.min.x + mb::STRIP_NAME_EDGES[0], plot.max.x - mb::STRIP_NAME_EDGES[1]);
        let r = caps_pair::role_text_at_baseline(
            ui.painter(),
            &mb::STRIP_NAME,
            &text,
            t.text_muted.gamma_multiply(dims[b]),
            center - w / 2.0,
            plot.max.y - mb::STRIP_NAME_BASELINE,
        );
        rec.names.push((text, r4(r)));
    }
    let after = places(app, ui, dev, plot, now.used);
    if stop {
        rec.stop = Some(draw_stop(ui, plot, [after[0].line_x, after[1].line_x]));
    }
    for (i, place) in after.into_iter().enumerate() {
        let (active, editing) = states[i];
        let p = ui.painter();
        // A shown value the device does not use keeps an outline where it is set.
        let ghost = (now.shown[i] != now.used[i]).then(|| {
            let r = Rect::from_x_y_ranges(
                axis::x_of(plot, now.shown[i]) - s::GHOST_WIDTH / 2.0..=axis::x_of(plot, now.shown[i]) + s::GHOST_WIDTH / 2.0,
                plot.y_range(),
            );
            p.rect_stroke(r, 0.0, Stroke::new(s::GHOST_STROKE, t.text_faint), StrokeKind::Inside);
            r4(r)
        });
        let l = line(plot, place.line_x, if active { s::HANDLE_HOVER_WIDTH } else { s::HANDLE_WIDTH });
        p.rect_filled(l, 0.0, t.signal);
        p.rect_filled(place.tab, s::HANDLE_TAB_RADIUS, t.signal);
        if !editing {
            p.rect_filled(place.tag, s::TAG_RADIUS, t.surface_inset);
            widgets::role_text(p, &tokens::VALUE, &place.text, t.text, Align2::CENTER_CENTER, place.tag.center());
        }
        rec.handles.push(CrossoverRecord {
            param: CROSSOVERS[i].0.to_string(),
            value: place.text,
            tag: r4(place.tag),
            line: r4(l),
            tab: r4(place.tab),
            hit: r4(place.hit),
            ghost,
        });
    }
    out.strip = r4(plot);
    out.strip_labels = [plot.min.x, plot.max.y, plot.max.x, plot.max.y + s::LABEL_ROW];
    out.crossovers = rec;
    (now.used[0], now.used[1])
}

/// The spacing stop between the handles at `x`: the dashed line with its end ticks, the words
/// knocked out of its middle. Returns the line's and the box's rects.
fn draw_stop(ui: &Ui, plot: Rect, x: [f32; 2]) -> [[f32; 4]; 2] {
    let t = &TOKENS;
    let p = ui.painter();
    let y = p.round_to_pixel_center(plot.max.y - s::STOP_FROM_BOTTOM);
    let stroke = Stroke::new(s::STOP_WIDTH, t.text_faint);
    p.extend(Shape::dashed_line(&[pos2(x[0], y), pos2(x[1], y)], stroke, s::STOP_DASH[0], s::STOP_DASH[1]));
    for x in x {
        p.line_segment([pos2(x, y - s::STOP_TICK / 2.0), pos2(x, y + s::STOP_TICK / 2.0)], stroke);
    }
    let words = Rect::from_center_size(pos2((x[0] + x[1]) / 2.0, y), vec2(mb::STOP_KNOCKOUT[0], mb::STOP_KNOCKOUT[1]));
    p.rect_filled(words, 0.0, t.surface_inset);
    widgets::role_text(p, &tokens::READOUT_AXIS, mb::STOP_LABEL, t.text_faint, Align2::CENTER_CENTER, words.center());
    [[x[0], y - s::STOP_TICK / 2.0, x[1], y + s::STOP_TICK / 2.0], r4(words)]
}
