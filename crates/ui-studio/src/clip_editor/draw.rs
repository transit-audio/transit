//! The audio editor's pane: the header, then the waveform stack (ADR 0067 decisions 4.5, 5 and 6):
//! the brace strip, the bar ruler, the region strip, the well with one lane per channel and the
//! source ruler, the playhead over them, the status tags, and the pointer's routes (ruler click
//! locates, a vertical drag on the bar ruler zooms, the wheel scrolls and Ctrl+wheel zooms).
//!
//! The waveform is the clip's mapping drawn on the session timeline (ADR 0056 decision 2.1): the
//! region bright (`text.muted`, scaled by `Clip::gain_at` at each drawn column, a looped clip's
//! repeats as they play), the source before and after it dim (`ink.ghost`) through the unwrapped
//! mapping, past a looped clip's end too. Peaks come from the source's existing pyramid (or a
//! disk-backed source's sidecar); nothing is decoded here and nothing reaches the audio thread.

use super::geometry::{self, Stack};
use super::header::{self, Shown};
use super::view::{self, View};
use super::{Column, EMPTY_TEXT, Gesture, LaneRect, Layout, MIN_H};
use crate::StudioApp;
use crate::arrange::grid_overlay;
use crate::arrange::r4;
use crate::theme::TOKENS;
use crate::tokens::{self, alpha, clip_editor as ce};
use crate::waveform::SourceAxis;
use crate::widgets::{self, waveform_well as well};
use egui::{Align2, Color32, CursorIcon, Pos2, Rect, Sense, Stroke, Ui, WidgetInfo, WidgetType, pos2, vec2};
use transit_model::{Clip, ClipContent, ClipLoop, Session, SourceAudio};
use transit_time::Samples;

/// A status tag's face (the Sampler's): Mono 500 10.
const TAG_ROLE: tokens::TypeRole =
    tokens::TypeRole { family: tokens::Family::Mono, weight: 500, size: 10.0, tracking: 0.0, uppercase: false, ink: Some(tokens::Ink::TextMuted) };
/// The brace's range: Mono 9 (`loopbar::BRACE_TEXT`).
const BRACE_ROLE: tokens::TypeRole = tokens::TypeRole { size: crate::loopbar::BRACE_TEXT, ..TAG_ROLE };
/// How long a pending format read keeps the pane repainting (seconds of UI time).
pub const PROBE_REPAINT_SECS: f64 = 5.0;
/// Between two status tags.
const TAG_GAP: f32 = 4.0;
/// The drag strip on the pane's top edge (the piano roll's).
const HANDLE_H: f32 = 4.0;

/// The open clip and what is drawn of it.
struct Open {
    clip: Clip,
    inactive: bool,
    frozen: bool,
    source: Option<transit_model::Source>,
    audio: Option<std::sync::Arc<SourceAudio>>,
    color: Color32,
}

fn open_clip(s: &Session, clip: transit_model::ClipId) -> Option<Open> {
    let (tid, c) = s.find_clip(clip)?;
    let ClipContent::Audio { source, .. } = &c.content else { return None };
    let t = s.track(tid)?;
    Some(Open {
        clip: c.clone(),
        inactive: t.inactive,
        frozen: t.freeze.is_some(),
        source: s.source(*source).cloned(),
        audio: s.pool.get(*source).cloned(),
        color: crate::theme::rgb(c.color.unwrap_or(t.color)),
    })
}

/// The pane at the bottom of the window while the Editor shows the audio editor. Returns whether
/// it is shown (it then replaces the mixer and device chain panes). Call before the central panel.
pub fn pane(app: &mut StudioApp, ui: &mut Ui) -> bool {
    // A deleted or undone clip closes the audio editor (ADR 0056 decision 1.6).
    if let Some(c) = app.clip_editor.clip
        && !super::is_audio(app.engine.session(), c)
    {
        let shown = app.audio_editor_shown();
        app.clip_editor.clip = None;
        if shown {
            app.close_clip_editor();
        }
    }
    app.clip_editor.probes.poll();
    if !app.audio_editor_shown() {
        app.clip_editor.layout = Layout::default();
        app.clip_editor.gesture = None;
        return false;
    }
    app.mixer.layout.visible = false;
    app.mixer.devices.visible = false;
    let max_h = (ui.ctx().content_rect().height() - 200.0).max(MIN_H);
    let h = app.ui.keys.height.clamp(MIN_H, max_h);
    // No separator line: the pane's own top edge is its line, so the stack is the record's at
    // the stored height (decision 4.6).
    egui::Panel::bottom("clip_editor")
        .exact_size(h)
        .show_separator_line(false)
        .frame(egui::Frame::NONE.fill(TOKENS.panel))
        .show(ui, |ui| editor(app, ui));
    // A read on its way repaints at 20 frames a second for a bounded time only (N1): a hung file
    // (a stalled network share) must not keep the window repainting; past the bound the header
    // keeps its pending state and the answer shows at the next frame anything else draws.
    if app.clip_editor.probes.pending() {
        let now = ui.input(|i| i.time);
        let since = *app.clip_editor.probe_since.get_or_insert(now);
        let repaint = now - since < PROBE_REPAINT_SECS;
        if repaint {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
        }
        app.clip_editor.layout.probe_repaint = repaint;
    } else {
        app.clip_editor.probe_since = None;
    }
    true
}

fn editor(app: &mut StudioApp, ui: &mut Ui) {
    let area = ui.max_rect();
    let ppp = ui.ctx().pixels_per_point();
    // The pane takes the keyboard after a press inside it and gives it up after one outside.
    if let Some(p) = ui.input(|i| if i.pointer.any_pressed() { i.pointer.interact_pos() } else { None }) {
        app.clip_editor.active = area.contains(p);
    }
    let mut l = Layout { visible: true, empty: app.clip_editor.empty, ppp, pane: r4(area), ..Layout::default() };
    let header_rect = Rect::from_min_max(area.min, pos2(area.max.x, area.min.y + geometry::HEADER));
    let handle = Rect::from_min_max(area.min, pos2(area.max.x, area.min.y + HANDLE_H));
    let s = app.engine.session_arc();
    let open = app.clip_editor.clip.and_then(|c| open_clip(&s, c));
    let stack = open.as_ref().map(|o| geometry::stack(area.height(), o.source.as_ref().map_or(1, |x| usize::from(x.channels)), false));
    l.cue_hidden = stack.as_ref().is_some_and(|st| st.cue_hidden);
    let shown = open.as_ref().map(|o| Shown {
        clip: &o.clip,
        color: o.color,
        source: o.source.as_ref(),
        missing: o.audio.is_none() && !o.source.as_ref().is_some_and(|x| x.unsaved),
        disk: o.audio.as_ref().is_some_and(|a| a.is_disk()),
    });
    header::draw(app, ui, header_rect, shown, &mut l);
    pane_handle(app, ui, handle, &mut l);
    let (Some(o), Some(st)) = (open, stack) else {
        // The empty Editor (ADR 0067 decision 6.1).
        let body = Rect::from_min_max(pos2(area.min.x, header_rect.max.y), area.max);
        let r = widgets::role_text(ui.painter(), &tokens::LABEL_CAPTION, EMPTY_TEXT, TOKENS.text_faint, Align2::CENTER_CENTER, body.center());
        ui.interact(r, ui.id().with("clip_editor_empty"), Sense::hover()).widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, EMPTY_TEXT));
        l.caption = Some(r4(r));
        l.active = app.clip_editor.active;
        app.clip_editor.layout = l;
        return;
    };
    l.clip = Some(o.clip.id.0);
    stack_view(app, ui, &s, area, &o, &st, ppp, &mut l);
    l.active = app.clip_editor.active;
    app.clip_editor.layout = l;
}

/// Offsets a stack band to the pane.
fn band(area: Rect, (a, b): (f32, f32)) -> Rect {
    Rect::from_min_max(pos2(area.min.x, area.min.y + a), pos2(area.max.x, area.min.y + b))
}

#[allow(clippy::too_many_arguments)]
fn stack_view(app: &mut StudioApp, ui: &mut Ui, s: &Session, area: Rect, o: &Open, st: &Stack, ppp: f32, l: &mut Layout) {
    let t = &TOKENS;
    let c = &o.clip;
    let brace = band(area, st.brace);
    let ruler = band(area, st.ruler);
    let region_strip = band(area, st.region);
    let well_rect = band(area, st.well);
    let source_ruler = band(area, st.source);
    let stack_rect = Rect::from_min_max(brace.min, source_ruler.max);
    let width = area.width();
    let x0 = area.min.x;
    let axis = SourceAxis::of(c);
    let frames = o.source.as_ref().map_or(0, |x| x.frames);
    let disk = o.audio.as_ref().is_some_and(|a| a.is_disk());
    let source_span = (axis.pos_of(frames as f64) - axis.pos_of(0.0)).abs();
    // Wide enough for the fitted span: a cycle can be longer than what a trim left of its clip.
    let (lo, hi) = editable(c);
    let limits = view::limits(ppp, width, source_span, c.length.max(hi.saturating_sub(lo)), disk, c.rate());
    {
        let e = &mut app.clip_editor;
        if std::mem::take(&mut e.fit) {
            e.view = fitted(c, width);
            e.reveal = false;
            e.hand.resume();
        }
        if std::mem::take(&mut e.reveal) {
            e.hand.resume();
            // Back to the start of the clip's editable span with the opening margin, the zoom kept.
            // The margin is at most a tenth of the view, or a long clip seen close would come back
            // to a view that ends before it (#966).
            let (lo, hi) = editable(c);
            let margin = hi.saturating_sub(lo) as f64 * view::MARGIN;
            e.view.scroll = c.start.saturating_add(lo) as f64 - margin.min(e.view.span(width) * view::MARGIN);
        }
        e.view.spp = e.view.spp.clamp(limits.0, limits.1);
    }
    let v = app.clip_editor.view;
    l.zoom_limits = limits;
    l.brace = r4(brace);
    l.ruler = r4(ruler);
    l.cue = st.cue.map(|b| r4(band(area, b)));
    l.region_strip = r4(region_strip);
    l.well = r4(well_rect);
    l.source_ruler = r4(source_ruler);
    l.overlaid = st.overlaid;
    let (rx0, rx1) = (v.x(x0, c.start as f64), v.x(x0, c.end() as f64));
    l.region_x = (rx0, rx1);
    let p = ui.painter().with_clip_rect(stack_rect);

    // The arrangement's grid lines at this view (the same lines at the same positions).
    let base = v.scroll.floor();
    let map = crate::arrange::Map { x0: x0 - ((v.scroll - base) / v.spp) as f32, scroll: base as Samples, spp: v.spp, grid: app.arrange.grid };
    let lines = grid_overlay::lines(s, map, area.min.x, area.max.x);

    // Brace strip and bar ruler on `arrangement.ruler`.
    p.rect_filled(Rect::from_min_max(brace.min, ruler.max), 0.0, t.ruler);
    p.line_segment([pos2(ruler.min.x, ruler.max.y - 0.5), pos2(ruler.max.x, ruler.max.y - 0.5)], Stroke::new(1.0, t.line));
    let valid_loop = c.looping.filter(|lp| lp.is_valid());
    if let Some(lp) = valid_loop {
        let (a, b) = (c.start + lp.start, c.start + lp.end);
        let r =
            Rect::from_min_max(pos2(v.x(x0, a as f64), brace.min.y + 1.0), pos2(v.x(x0, b as f64).max(v.x(x0, a as f64) + 1.0), brace.max.y - 1.0));
        p.rect_filled(r, crate::theme::RADIUS_SM, t.loop_region);
        let text = crate::loopbar::range_text(s, transit_time::Range::new(a, b));
        if widgets::role_size(&p, &BRACE_ROLE, &text).x + 8.0 <= r.width() {
            widgets::role_text(&p.with_clip_rect(r.intersect(stack_rect)), &BRACE_ROLE, &text, t.ink_dark, Align2::CENTER_CENTER, r.center());
        }
        l.loop_brace = Some((r4(r), text));
    }
    let brace_resp = ui.interact(brace, ui.id().with("clip_editor_brace"), Sense::hover());
    let brace_name = l.loop_brace.as_ref().map_or_else(|| "Loop brace, no loop".to_string(), |(_, t)| format!("Loop, {t}"));
    brace_resp.widget_info(|| WidgetInfo::labeled(WidgetType::Other, true, &brace_name));
    crate::help::hover(ui, &brace_resp, crate::help::Id::ClipEditorLoopBrace);
    let rp = p.with_clip_rect(ruler);
    for line in &lines {
        match line.kind {
            grid_overlay::Kind::Bar { labeled: true } => {
                rp.line_segment([pos2(line.x, ruler.min.y + 6.0), pos2(line.x, ruler.max.y)], Stroke::new(1.0, t.text_faint));
                widgets::role_text(
                    &rp,
                    &tokens::READOUT_AXIS,
                    &line.bar.to_string(),
                    t.text_faint,
                    Align2::LEFT_CENTER,
                    pos2(line.x + 3.0, ruler.min.y + 8.0),
                );
                l.bar_labels.push((line.bar, line.x));
            }
            grid_overlay::Kind::Beat => {
                let bar_w = bar_width(s, map, line.bar);
                if bar_w >= ce::BEAT_TICK_MIN_BAR_WIDTH {
                    rp.line_segment([pos2(line.x, ruler.max.y - 5.0), pos2(line.x, ruler.max.y - 1.0)], Stroke::new(1.0, t.grid_beat));
                    l.beat_ticks += 1;
                }
            }
            _ => {}
        }
    }

    // Region strip: the region as a `signal` band, a display only until slice 5.
    p.rect_filled(region_strip, 0.0, t.panel);
    if rx1 > rx0 {
        let b = Rect::from_min_max(pos2(rx0, region_strip.min.y + 1.0), pos2(rx1, region_strip.max.y - 1.0));
        p.rect_filled(b, crate::theme::RADIUS_SM, t.signal.gamma_multiply(ce::REGION_STRIP_ALPHA));
        l.region_band = Some(r4(b.intersect(region_strip)));
    }

    // The well.
    let wp = p.with_clip_rect(well_rect);
    wp.rect_filled(well_rect, 0.0, t.surface_inset);
    for line in &lines {
        let ink = grid_overlay::translucent(grid_overlay::color(line.kind), t.lane, 1.0);
        wp.line_segment([pos2(line.x, well_rect.min.y), pos2(line.x, well_rect.max.y)], Stroke::new(1.0, ink));
    }
    if let Some(lp) = valid_loop {
        let (a, b) = (v.x(x0, (c.start + lp.start) as f64), v.x(x0, (c.start + lp.end) as f64));
        wp.rect_filled(
            Rect::from_min_max(pos2(a, well_rect.min.y), pos2(b, well_rect.max.y)),
            0.0,
            t.loop_region.gamma_multiply(tokens::sampler::WAVE_LOOP_BAND_ALPHA),
        );
        // Each later cycle's start, from the first one in view (N3).
        let (lo, hi) = ((v.scroll - c.start as f64).floor() as Samples, (v.pos(x0, well_rect.max.x) - c.start as f64).ceil() as Samples);
        for k in visible_cycle_starts(c, lo, hi) {
            let x = v.x(x0, (c.start + k) as f64);
            wp.line_segment([pos2(x, well_rect.min.y), pos2(x, well_rect.max.y)], Stroke::new(1.0, t.loop_region.gamma_multiply(alpha::LOOP_EDGE)));
            l.cycle_lines.push(x);
        }
    }
    let lanes: Vec<Rect> = st
        .lanes
        .iter()
        .map(|ln| Rect::from_min_max(pos2(area.min.x, area.min.y + ln.top), pos2(area.max.x, area.min.y + ln.top + ln.height)))
        .collect();
    let missing = o.audio.is_none();
    if let (Some(audio), false) = (&o.audio, missing) {
        let drawn = waveform(&wp, c, audio, &lanes, st.overlaid, v, x0, ppp, l);
        l.analyzing = !drawn;
    }
    let marks: Vec<well::LaneMarks<'_>> =
        lanes.iter().zip(&st.lanes).enumerate().map(|(k, (r, ln))| well::LaneMarks { rect: *r, first: k == 0, label: ln.label.as_deref() }).collect();
    well::paint_lanes(&wp, ppp, &marks);
    if missing {
        // Missing media: the well hatched, the card naming the file (ADR 0067 decision 6.1).
        l.hatched = widgets::hatch::paint(&wp, well_rect).is_some();
        let name = o.source.as_ref().map_or_else(|| "The file".to_string(), super::file_name);
        l.missing = Some(missing_card(&wp, ui, well_rect, &name));
    }
    // Region edges: 1 point `signal` at 60 percent through the well.
    for x in [rx0, rx1] {
        wp.line_segment([pos2(x, well_rect.min.y), pos2(x, well_rect.max.y)], Stroke::new(1.0, t.signal.gamma_multiply(ce::REGION_EDGE_ALPHA)));
    }

    // Source ruler: the source position in Min:Secs through the mapping.
    source_ruler_paint(&p, source_ruler, axis, o.source.as_ref(), v, x0, l);

    // Status tags and the well's accessible name.
    let tags = tags(o, l, disk && v.spp <= limits.0 * 1.0001, st.overlaid.then(|| o.source.as_ref().map_or(0, |x| x.channels)));
    paint_tags(&wp, ui, well_rect, &tags, l);
    let well_resp = ui.interact(well_rect, ui.id().with("clip_editor_well"), Sense::hover());
    let well_name = l.well_name.clone();
    well_resp.widget_info(|| WidgetInfo::labeled(WidgetType::Other, true, &well_name));
    crate::help::hover(ui, &well_resp, crate::help::Id::ClipEditorWell);
    for (k, (r, ln)) in lanes.iter().zip(&st.lanes).enumerate() {
        let resp = ui.interact(*r, ui.id().with(("clip_editor_lane", k)), Sense::hover());
        let name = ln.name.clone();
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Other, true, &name));
        let resp = resp.on_hover_text(&ln.name);
        crate::help::hover(ui, &resp, crate::help::Id::ClipEditorLane);
        l.lanes.push(LaneRect { rect: r4(*r), label: ln.label.clone(), name: ln.name.clone() });
    }

    // Playhead: moving while the transport plays the clip on an active track, unmuted; else the
    // edit cursor, standing.
    let moving = app.is_playing() && !c.muted && !o.inactive;
    // Moving, at the heard position (ADR 0072 section 3). In a loop repeat it shows where it is in
    // the cycle being edited, and dimmed in the repeat itself when that is on screen (#966).
    let at = if moving { app.heard_position() } else { app.cursor() };
    let shown = if moving { c.start.saturating_add(folded(c, at.saturating_sub(c.start))) } else { at };
    let line = |pos: Samples, ink: Color32| {
        let x = v.x(x0, pos as f64);
        (x >= stack_rect.min.x && x <= stack_rect.max.x).then(|| {
            p.line_segment([pos2(x, ruler.min.y), pos2(x, source_ruler.max.y)], Stroke::new(1.0, ink));
            x
        })
    };
    l.playhead_repeat = (shown != at).then(|| line(at, t.cursor.gamma_multiply(alpha::DISABLED_SECTION))).flatten();
    l.playhead = line(shown, t.cursor);
    l.playhead_moving = moving;

    input(app, ui, s, ruler, source_ruler, stack_rect, x0, l);
    // Following (decision 9): only while the playhead is inside the open clip, never while a
    // gesture is held, never for a muted clip, an inactive track or a stopped transport. In a
    // looped clip it stays on the cycle being edited (#966).
    // A move of the view by hand stops it, judged at the heard position whether or not the clip sounds.
    let v = app.clip_editor.view;
    let heard = app.heard_position();
    let left = crate::follow::leaves(v.scroll, v.span(width), heard as f64, follow_cycle(c, heard));
    let follows = app.clip_editor.hand.follows(app.is_playing(), left);
    if follows && moving && app.clip_editor.gesture.is_none() {
        app.clip_editor.view = v.followed(width, at as f64, (c.start as f64, c.end() as f64), follow_cycle(c, at));
    }
    if app.is_playing() {
        ui.ctx().request_repaint();
    }
    l.view = app.clip_editor.view;
}

/// A bar's width in points at `map`.
fn bar_width(s: &Session, map: crate::arrange::Map, bar: i64) -> f32 {
    let at = |b: i64| s.tempo.samples_at_bar_beat(transit_time::BarBeat { bar: b, beat: 1, tick: 0 }, s.sample_rate);
    map.x(at(bar + 1)) - map.x(at(bar))
}

/// The most cycle lines one frame draws: past it the lines would be closer than a pixel apart in
/// any pane (more than 4096 cycle starts across the well), so the rest are not drawn.
pub(super) const MAX_CYCLE_LINES: usize = 4096;

/// The cycle starts of a looped clip between clip times `lo` and `hi`, from the first one in that
/// range (not from cycle 0), at most [`MAX_CYCLE_LINES`].
pub(super) fn visible_cycle_starts(c: &Clip, lo: Samples, hi: Samples) -> Vec<Samples> {
    c.cycle_starts(lo.max(0), hi).take(MAX_CYCLE_LINES).collect()
}

/// One run of columns whose frames follow one axis: the region's (one per loop cycle) or the
/// source's outside it.
struct Run {
    first: usize,
    len: usize,
    axis: SourceAxis,
    /// The loop segment of a region run (0 for an unlooped region or a loop's first pass, `k` for
    /// its `k`-th repeat), `None` outside the region.
    seg: Option<i64>,
}

/// The cycle segment of a clip looping over `lp` that holds clip time `rel` (inside the clip):
/// `(index, clip-relative start, end, content position at its start)`, the first pass `0..loop.end`
/// being segment 0 and each later cycle the next. Computed, so a loop of any number of cycles
/// draws each one right (N3).
pub(super) fn segment_at(c: &Clip, lp: ClipLoop, rel: Samples) -> (i64, Samples, Samples, Samples) {
    if rel < lp.end {
        return (0, 0, lp.end.min(c.length), 0);
    }
    let cycle = lp.cycle().max(1);
    let k = (rel - lp.end) / cycle;
    let a = lp.end + k * cycle;
    (k + 1, a, a.saturating_add(cycle).min(c.length), lp.start)
}

/// The segment holding `rel`, the whole clip as one segment when it does not loop.
fn segment_of(c: &Clip, rel: Samples) -> (i64, Samples, Samples, Samples) {
    match c.looping.filter(|lp| lp.is_valid()) {
        Some(lp) => segment_at(c, lp, rel),
        None => (0, 0, c.length, 0),
    }
}

/// Clip time `rel` folded into the editable cycle through the segment that draws it: in a repeat,
/// the clip time whose content it plays; in the first pass and outside the clip `rel` itself.
pub(super) fn folded(c: &Clip, rel: Samples) -> Samples {
    if rel < 0 || rel >= c.length {
        return rel;
    }
    let (_, a, _, phase) = segment_of(c, rel);
    phase.saturating_add(rel - a)
}

/// The part of the clip that is edited, in clip time (#966): everything that plays outside the
/// repeats, and all of the cycle they play. In a clip with repeats that is the first pass, from the
/// clip's start to the loop's end, and the cycle's own start when a split or a start trim left it
/// before the clip's; any other clip, whole. Opening, Zoom to Clip, coming back to the clip and
/// following all keep to this span.
pub(super) fn editable(c: &Clip) -> (Samples, Samples) {
    repeating(c).map_or((0, c.length), |lp| (lp.start.min(0), lp.end))
}

/// The loop of a clip that has repeats: one whose first pass ends before the clip does.
fn repeating(c: &Clip) -> Option<ClipLoop> {
    c.looping.filter(|lp| lp.is_valid() && lp.end < c.length)
}

/// The editor's view fitted to the editable span.
pub(super) fn fitted(c: &Clip, width: f32) -> View {
    let (lo, hi) = editable(c);
    View::fit(c.start.saturating_add(lo), hi.saturating_sub(lo), width)
}

/// What following keeps to while session position `at` is inside a clip with repeats (#966).
fn follow_cycle(c: &Clip, at: Samples) -> Option<crate::follow::Cycle> {
    repeating(c)?;
    let (lo, end) = editable(c);
    let pos = |rel: Samples| c.start.saturating_add(rel) as f64;
    (at >= c.start && at < c.end()).then(|| crate::follow::Cycle { at: pos(folded(c, at - c.start)), lo: pos(lo), end: pos(end) })
}

/// The axis a cycle segment plays through: the segment as a clip of its own that reads the file
/// from its cycle phase (`anchor − phase`, ADR 0056 decision 4.4), as the arrangement draws it.
pub(super) fn segment_axis(c: &Clip, (_, a, _, phase): (i64, Samples, Samples, Samples)) -> SourceAxis {
    let mut g = c.clone();
    g.start = c.start.saturating_add(a);
    g.looping = None;
    if let ClipContent::Audio { source, offset, anchor } = c.content {
        g.content = ClipContent::Audio { source, offset, anchor: anchor.saturating_sub(phase) };
        g.normalize();
    }
    SourceAxis::of(&g)
}

/// The runs of `cols` columns from `pos0`, `step` samples each, by each column's center.
fn runs(c: &Clip, axis: SourceAxis, pos0: f64, step: f64, cols: usize) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    for col in 0..cols {
        let center = pos0 + (col as f64 + 0.5) * step;
        let rel = (center - c.start as f64).floor() as i64;
        let seg = (rel >= 0 && rel < c.length).then(|| segment_of(c, rel));
        match out.last_mut() {
            Some(r) if r.seg == seg.map(|s| s.0) => r.len += 1,
            _ => {
                let axis = seg.map_or(axis, |s| segment_axis(c, s));
                out.push(Run { first: col, len: 1, axis, seg: seg.map(|s| s.0) });
            }
        }
    }
    out
}

/// Draws the waveform into the lanes: the region bright, the rest dim, a polyline at sample zoom.
/// Returns false while the source's peaks are not there (nothing drawn; `Analyzing…`).
#[allow(clippy::too_many_arguments)]
fn waveform(p: &egui::Painter, c: &Clip, audio: &SourceAudio, lanes: &[Rect], overlaid: bool, v: View, x0: f32, ppp: f32, l: &mut Layout) -> bool {
    let t = &TOKENS;
    let Some(first) = lanes.first() else { return true };
    let cols = well::column_count(first.width(), ppp, well::Count::Floor);
    let step = v.spp / f64::from(ppp);
    let pos0 = v.pos(x0, first.min.x);
    let axis = SourceAxis::of(c);
    let region_ink = if c.muted { t.text_muted.gamma_multiply(alpha::DISABLED_SECTION) } else { t.text_muted };
    l.region_ink = region_ink.to_array();
    let outside_ink = t.ink_ghost;
    let channels = audio.buffer.channels.len().max(audio.disk.as_ref().map_or(0, |d| d.channels()));
    // The render's clip gain at the clip sample under `pos` (ADR 0058 decision 13), prepared once.
    let eval = c.gain_eval();
    let gain = |pos: f64| eval.at(((pos - c.start as f64).floor() as Samples).clamp(0, c.length.saturating_sub(1)));
    // Sample zoom: a line through the samples (in-memory sources; a disk-backed one stops above).
    if axis.frames(step) <= 1.0 && audio.disk.is_none() {
        l.polyline = true;
        for (k, lane) in lanes.iter().enumerate() {
            let chans: Vec<usize> = if overlaid { (0..channels).collect() } else { vec![k] };
            for ch in chans {
                polylines(p, c, audio, ch, *lane, v, x0, ppp, region_ink, outside_ink);
            }
        }
        return true;
    }
    let runs = runs(c, axis, pos0, step, cols);
    for (k, lane) in lanes.iter().enumerate() {
        let body = lane.shrink2(vec2(0.0, 1.0));
        let chans: Vec<usize> = if overlaid { (0..channels).collect() } else { vec![k] };
        let mut spans: Vec<well::Span> = vec![None; cols];
        let mut region: Vec<bool> = vec![false; cols];
        for ch in chans {
            for r in &runs {
                let Some(got) = well::timeline_columns(audio, ch, r.axis, pos0 + r.first as f64 * step, step, r.len) else { return false };
                for (i, sp) in got.into_iter().enumerate() {
                    let col = r.first + i;
                    region[col] = r.seg.is_some();
                    let sp = if r.seg.is_some() {
                        let g = gain(pos0 + (col as f64 + 0.5) * step);
                        sp.map(|(lo, hi)| (lo * g, hi * g))
                    } else {
                        sp
                    };
                    spans[col] = match (spans[col], sp) {
                        (Some((a, b)), Some((c2, d))) => Some((a.min(c2), b.max(d))),
                        (x, None) => x,
                        (None, y) => y,
                    };
                }
            }
        }
        well::paint(p, body, ppp, &spans, well::Mark::Bar, |col| if region[col] { region_ink } else { outside_ink });
        if k == 0 {
            l.columns = spans
                .iter()
                .enumerate()
                .filter_map(|(col, sp)| sp.map(|(lo, hi)| Column { x: well::column_center(body.min.x, col, ppp), region: region[col], lo, hi }))
                .collect();
        }
    }
    true
}

/// The polyline of one channel at sample zoom: the source before and after the region dim through
/// the unwrapped mapping, the region bright through its loop and the clip gain.
#[allow(clippy::too_many_arguments)]
fn polylines(
    p: &egui::Painter,
    c: &Clip,
    audio: &SourceAudio,
    ch: usize,
    lane: Rect,
    v: View,
    x0: f32,
    ppp: f32,
    region_ink: Color32,
    outside_ink: Color32,
) {
    let Some(samples) = audio.channel(ch) else { return };
    let (mid, half) = (lane.center().y, lane.height() / 2.0 - 1.0);
    let y = |s: f32| mid - s.clamp(-1.0, 1.0) * half;
    let axis = SourceAxis::of(c);
    let (pa, pb) = (v.pos(x0, lane.min.x), v.pos(x0, lane.max.x));
    let first = axis.frame_at(pa).floor().max(0.0) as usize;
    let last = (axis.frame_at(pb).ceil().max(0.0) as usize).saturating_add(1).min(samples.len());
    let (start, end) = (c.start as f64, c.end() as f64);
    let eval = c.gain_eval();
    let mut before = Vec::new();
    let mut after = Vec::new();
    let from = first.saturating_sub(1);
    for (i, &value) in samples.iter().enumerate().take(last).skip(from) {
        let pos = axis.pos_of(i as f64);
        let pt = pos2(v.x(x0, pos), y(value));
        if pos < start {
            before.push(pt);
        } else if pos >= end {
            after.push(pt);
        }
    }
    well::polyline(p, ppp, before, outside_ink);
    well::polyline(p, ppp, after, outside_ink);
    // The region: each segment's source frames at their mapped positions, as the arrangement
    // draws them (at any rate), through the loop wrap and the clip gain.
    let k0 = ((pa - start).floor() as Samples).clamp(0, c.length);
    let k1 = ((pb - start).ceil() as Samples + 1).clamp(0, c.length);
    let mut pts: Vec<Pos2> = Vec::new();
    let mut s = k0;
    while s < k1 {
        let seg = segment_of(c, s);
        let (a, b) = (seg.1.max(s), seg.2.min(k1));
        let ax = segment_axis(c, seg);
        let (f0, f1) = (ax.frame_at(start + a as f64), ax.frame_at(start + b as f64));
        let (lo, hi) = (f0.min(f1).floor().max(0.0) as usize, (f0.max(f1).ceil().max(0.0) as usize).min(samples.len()));
        for (i, &value) in samples.iter().enumerate().take(hi).skip(lo) {
            let pos = ax.pos_of(i as f64);
            if pos >= start + a as f64 && pos < start + b as f64 {
                let rel = ((pos - start).floor() as Samples).clamp(0, c.length.saturating_sub(1));
                pts.push(pos2(v.x(x0, pos), y(value * eval.at(rel))));
            }
        }
        s = seg.2.max(s + 1);
    }
    well::polyline(p, ppp, pts, region_ink);
}

#[cfg(test)]
#[path = "draw_tests.rs"]
mod tests;

/// The source ruler: `source` at its left, ticks and Min:Secs labels where the mapping places the
/// source's seconds (it moves with a slip and scales with the rate).
fn source_ruler_paint(p: &egui::Painter, r: Rect, axis: SourceAxis, src: Option<&transit_model::Source>, v: View, x0: f32, l: &mut Layout) {
    let t = &TOKENS;
    p.rect_filled(r, 0.0, t.bg_titlebar);
    p.line_segment([pos2(r.min.x, r.min.y + 0.5), pos2(r.max.x, r.min.y + 0.5)], Stroke::new(1.0, t.line));
    let rp = p.with_clip_rect(r);
    if let Some(src) = src.filter(|x| x.sample_rate > 0) {
        let rate = f64::from(src.sample_rate);
        let secs_per_point = v.spp * axis.frames(1.0) / rate;
        let step = [0.001, 0.002, 0.005, 0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0, 3600.0]
            .into_iter()
            .find(|s| s / secs_per_point >= 64.0)
            .unwrap_or(7200.0);
        let total = src.frames as f64 / rate;
        let (a, b) = (axis.frame_at(v.pos(x0, r.min.x)) / rate, axis.frame_at(v.pos(x0, r.max.x)) / rate);
        let (lo, hi) = (a.min(b).max(0.0), a.max(b).min(total));
        let mut k = (lo / step).floor().max(0.0) as i64;
        while (k as f64) * step <= hi && l.source_labels.len() < 512 {
            let sec = k as f64 * step;
            let x = v.x(x0, axis.pos_of(sec * rate));
            rp.line_segment([pos2(x, r.min.y + 1.0), pos2(x, r.min.y + 5.0)], Stroke::new(1.0, t.line_strong));
            let text = secs_text(sec, step);
            widgets::role_text(&rp, &tokens::READOUT_AXIS, &text, t.text_faint, Align2::LEFT_CENTER, pos2(x + 3.0, r.center().y + 1.0));
            l.source_labels.push((text, x));
            k += 1;
        }
    }
    let word = widgets::role_size(&rp, &tokens::READOUT_AXIS, "source").x + 10.0;
    rp.rect_filled(Rect::from_min_max(pos2(r.min.x, r.min.y + 1.0), pos2(r.min.x + word, r.max.y)), 0.0, t.bg_titlebar);
    widgets::role_text(&rp, &tokens::READOUT_AXIS, "source", t.text_faint, Align2::LEFT_CENTER, pos2(r.min.x + 5.0, r.center().y + 1.0));
}

/// Seconds as Min:Secs, with as many decimals as the tick step needs: `0:01`, `0:01.5`, `1:02.25`.
pub fn secs_text(sec: f64, step: f64) -> String {
    let decimals = if step >= 1.0 {
        0
    } else if step >= 0.1 {
        1
    } else if step >= 0.01 {
        2
    } else {
        3
    };
    let total_ms = (sec * 1000.0).round() as i64;
    let (m, rest) = (total_ms / 60_000, total_ms % 60_000);
    let whole = rest / 1000;
    match decimals {
        0 => format!("{m}:{whole:02}"),
        d => format!("{m}:{whole:02}.{:0width$}", (rest % 1000) / 10_i64.pow(3 - d), width = d as usize),
    }
}

/// The status tags in priority order, highest first (ADR 0067 decision 6.2), for what 3a shows.
fn tags(o: &Open, l: &mut Layout, at_disk_limit: bool, wide: Option<u16>) -> Vec<String> {
    let mut out = Vec::new();
    if o.frozen {
        out.push("frozen".to_string());
    } else if o.clip.edit_locked {
        out.push("edit-locked".to_string());
    }
    if o.inactive {
        out.push("track inactive".to_string());
    }
    if o.clip.muted {
        out.push("muted".to_string());
    }
    if l.analyzing {
        out.push("Analyzing…".to_string());
    }
    if at_disk_limit {
        out.push("disk peaks".to_string());
    }
    if let Some(n) = wide {
        out.push(format!("{n} ch"));
    }
    out
}

/// A tag's words in the well's accessible name.
fn spoken(tag: &str) -> String {
    match tag {
        "Analyzing…" => "analyzing".into(),
        t if t.ends_with(" ch") => format!("{} channels", t.trim_end_matches(" ch")),
        t => t.into(),
    }
}

/// Paints the tags at the well's top right, the highest rightmost; at most three in half the
/// well's width, the rest in one `+n` tag whose tooltip lists them.
fn paint_tags(p: &egui::Painter, ui: &mut Ui, well: Rect, tags: &[String], l: &mut Layout) {
    let size = |s: &str| widgets::role_size(p, &TAG_ROLE, s) + vec2(2.0 * tokens::sampler::TAG_PADDING_X, 0.0);
    let (drawn, folded) = geometry::fold_tags(tags, well.width() / 2.0, TAG_GAP, &|s| size(s).x);
    let mut xr = well.max.x - tokens::sampler::TAG_INSET;
    let top = well.min.y + tokens::sampler::TAG_INSET;
    let mut put = |text: &str| {
        let sz = size(text);
        let r = Rect::from_min_size(pos2(xr - sz.x, top), sz);
        p.rect(r, tokens::sampler::TAG_RADIUS, TOKENS.surface_inset, Stroke::new(1.0, TOKENS.line_strong), egui::StrokeKind::Inside);
        widgets::role_text(p, &TAG_ROLE, text, TOKENS.text_muted, Align2::CENTER_CENTER, r.center());
        xr = r.min.x - TAG_GAP;
        r
    };
    for tag in drawn {
        let r = put(tag);
        l.tags_drawn.push((tag.clone(), r4(r)));
    }
    if !folded.is_empty() {
        let r = put(&format!("+{}", folded.len()));
        let list = folded.join(", ");
        let _ = ui.interact(r, ui.id().with("clip_editor_fold_tag"), Sense::hover()).on_hover_text(list);
        l.fold_tag = Some(r4(r));
    }
    l.tags = tags.to_vec();
    l.tags_folded = folded.to_vec();
    l.well_name = std::iter::once("Waveform".to_string()).chain(tags.iter().map(|t| spoken(t))).collect::<Vec<_>>().join(", ");
}

/// The missing card over the hatched well: the error glyph and `<file> is missing` on a solid card.
fn missing_card(p: &egui::Painter, ui: &Ui, well: Rect, name: &str) -> String {
    let t = &TOKENS;
    let text = format!("{name} is missing");
    let font = tokens::LABEL_CONTROL.font_id(ui.ctx());
    let g = crate::chrome::glyph_size(font.size);
    let [pt, pr, pb, pl] = tokens::chrome::NOTICE_PADDING;
    let tw = widgets::role_size(p, &tokens::LABEL_CONTROL, &text).x;
    let card = Rect::from_center_size(well.center(), vec2(pl + g + 3.0 + tw + pr, pt + tokens::layout::DENSE_CONTROL_HEIGHT + pb));
    p.rect(
        card,
        tokens::chrome::NOTICE_RADIUS,
        t.surface_panel,
        Stroke::new(tokens::chrome::FIELD_EDGE_WIDTH, t.line_strong),
        egui::StrokeKind::Inside,
    );
    crate::chrome::status_text(p, pos2(card.min.x + pl, card.center().y), &text, font, crate::chrome::Severity::Error);
    text
}

/// The pane's top edge: drag to change the Editor's height (shared with the piano roll).
fn pane_handle(app: &mut StudioApp, ui: &mut Ui, handle: Rect, l: &mut Layout) {
    // A drag target, no Tab stop (decision 7.4 lists the stops; the keys resize the pane).
    let resp = ui.interact(handle, ui.id().with("clip_editor_handle"), Sense::DRAG);
    ui.painter().line_segment([handle.left_top(), handle.right_top()], Stroke::new(1.0, TOKENS.line));
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
        ui.painter().line_segment(
            [pos2(handle.min.x, handle.min.y + 1.0), pos2(handle.max.x, handle.min.y + 1.0)],
            Stroke::new(2.0, TOKENS.signal.gamma_multiply(0.6)),
        );
    }
    if resp.drag_started()
        && let Some(press) = ui.input(|i| i.pointer.press_origin())
    {
        app.clip_editor.gesture = Some(Gesture::Height { start: app.ui.keys.height, press_y: press.y });
    }
    if resp.dragged()
        && let Some(Gesture::Height { start, press_y }) = app.clip_editor.gesture
        && let Some(pos) = ui.input(|i| i.pointer.latest_pos())
    {
        let max_h = (ui.ctx().content_rect().height() - 200.0).max(MIN_H);
        app.ui.keys.height = (start - (pos.y - press_y)).clamp(MIN_H, max_h);
    }
    if resp.drag_stopped() {
        app.clip_editor.gesture = None;
    }
    l.handle = r4(handle);
}

/// The pointer: a click on either ruler locates (snapped to the arrangement's grid; Shift does not
/// snap); a vertical drag on the bar ruler zooms about the pointer; the wheel over the stack pans
/// time (it has no rows), Ctrl+wheel or a pinch zooms about the pointer.
#[allow(clippy::too_many_arguments)]
fn input(app: &mut StudioApp, ui: &mut Ui, s: &Session, ruler: Rect, source_ruler: Rect, stack: Rect, x0: f32, l: &Layout) {
    let v = app.clip_editor.view;
    let limits = l.zoom_limits;
    let width = stack.width();
    for (rect, id, zooms) in [(ruler, "clip_editor_ruler", true), (source_ruler, "clip_editor_source_ruler", false)] {
        // Click targets, no Tab stops (the transport's keys locate, decision 7.1).
        let sense = if zooms { Sense::CLICK | Sense::DRAG } else { Sense::CLICK };
        let resp = ui.interact(rect, ui.id().with(id), sense);
        let name = if zooms { "Bar ruler: click to locate, drag up or down to zoom" } else { "Source ruler: click to locate" };
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Other, true, name));
        crate::help::hover(ui, &resp, if zooms { crate::help::Id::ClipEditorBarRuler } else { crate::help::Id::ClipEditorSourceRuler });
        if resp.dragged() && zooms {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
        } else if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if resp.clicked()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let at = v.pos(x0, pos.x).round() as Samples;
            let shift = ui.input(|i| i.modifiers.shift);
            let at = if shift { at } else { crate::automation::snap(s, v.spp, &app.arrange.grid, at) };
            app.click_ruler(at);
        }
        if zooms {
            if resp.drag_started()
                && let Some(press) = ui.input(|i| i.pointer.press_origin())
            {
                app.clip_editor.gesture = Some(Gesture::RulerZoom { spp: v.spp, anchor: v.pos(x0, press.x), press, done: Default::default() });
            }
            if resp.dragged()
                && let Some(Gesture::RulerZoom { spp, anchor, press, done }) = &mut app.clip_editor.gesture
                && let Some(pos) = ui.input(|i| i.pointer.latest_pos())
            {
                // Down zooms in, up zooms out (the piano roll's ruler).
                let z = (*spp * (-(pos.y - press.y) * 0.01).exp() as f64).clamp(limits.0, limits.1);
                app.clip_editor.view = View { spp: z, scroll: *anchor - f64::from(pos.x - x0) * z };
                app.clip_editor.hand.dragged(done, pos.x - press.x, v.time(), app.clip_editor.view.time());
            }
            if resp.drag_stopped() {
                if let Some(Gesture::RulerZoom { done, .. }) = app.clip_editor.gesture {
                    app.clip_editor.hand.released(done);
                }
                app.clip_editor.gesture = None;
            }
        }
    }
    // The wheel over the stack.
    let Some(pos) = ui.input(|i| i.pointer.hover_pos()) else { return };
    if !stack.contains(pos) || !ui.rect_contains_pointer(stack) {
        return;
    }
    let (delta, zoom) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta()));
    if (zoom - 1.0).abs() > 1e-4 {
        app.clip_editor.view = v.zoomed(1.0 / f64::from(zoom), v.pos(x0, pos.x), pos.x - x0, limits);
        if crate::follow::changed(v.time(), app.clip_editor.view.time()) {
            app.clip_editor.hand.zoomed();
        }
        return;
    }
    let d = if delta.x.abs() > delta.y.abs() { delta.x } else { delta.y };
    if d.abs() > 0.1 {
        let by = crate::arrange::wheel_pan(ui, d) * v.span(width);
        app.clip_editor.view.scroll -= by;
        app.clip_editor.hand.scrolled();
    }
}
