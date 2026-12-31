//! Band detail (README, Multiband Dynamics): a section bar without a switch under the hero, and the
//! panel it opens with each band's ratios and times. Collapsed, the bar sums them up; open, a legend
//! sits under the main column and a card under each band's column, at the column's own place and
//! width. Opening it is a view setting kept as the other panels keep theirs, collapsed at first; the
//! front's ratio lines open it too.

use super::{BANDS, Dev, MultibandLayout, knob_with, section_label, thresholds};
use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::device_editor::child;
use crate::theme::TOKENS;
use crate::tokens::{self, alpha, multiband as mb, radius};
use crate::widgets::{self, knob, r4, section_bar};
use egui::{Align2, Painter, Rect, Stroke, StrokeKind, Ui, pos2, vec2};
use std::sync::Arc;

/// A band's four controls in its card: parameter suffix and label. The last two are times.
pub const KNOBS: [(&str, &str); 4] = [("ratio_down", "Down Ratio"), ("ratio_up", "Up Ratio"), ("attack", "Attack"), ("release", "Release")];
const DESCRIPTION: &str = "Ratios, attack and release per band (base times; Time scales them)";
const HEADING: &str = "Reading the bands";
/// The legend's lines, each with the zone chevron it explains (pointing down, up, or none).
const LEGEND: [(Option<bool>, &str); 3] = [
    (Some(true), "above the Down Threshold: pulled down"),
    (Some(false), "below the Up Threshold: lifted up"),
    (None, "Wide ghost: band in. Narrow bar: band out."),
];
/// Between the legend's lines and after a chevron.
const LEGEND_GAP: f32 = tokens::SPACE[0];

/// Band detail as last drawn: the bar, its collapse button, the title, the text beside it and, while
/// open, the panel with its legend and the cards.
#[derive(Debug, Clone, Default)]
pub struct DetailRecord {
    pub bar: [f32; 4],
    pub button: [f32; 4],
    pub title: [f32; 4],
    pub middle: Option<(String, [f32; 4])>,
    pub open: bool,
    pub panel: [f32; 4],
    pub legend: Vec<(String, [f32; 4])>,
    pub cards: Vec<CardRecord>,
}

/// A band's card as last drawn: its rect, its opacity (dimmed while the band is off), and what its
/// Attack and Release read under their labels (empty while Time is x1.00).
#[derive(Debug, Clone, Default)]
pub struct CardRecord {
    pub rect: [f32; 4],
    pub opacity: f32,
    pub effective: [String; 2],
}

/// The shortest attack or release the device uses, in ms (ADR 0053 3.5).
const MIN_MS: f32 = 0.01;

fn section_key() -> String {
    format!("{}/detail", super::MULTIBAND)
}

/// Whether Band detail is open (collapsed until the user opens it).
pub(crate) fn open(app: &StudioApp) -> bool {
    app.ui.device_sections.get(&section_key()).copied().unwrap_or(false)
}

pub(crate) fn set_open(app: &mut StudioApp, open: bool) {
    app.ui.device_sections.insert(section_key(), open);
}

/// The collapsed summary: per band its Down and Up ratios and its base Attack and Release as their
/// knobs print them, the bands three spaces apart (`Low 8.0:1 / 3.0:1 · 35.0 ms / 120 ms   Mid …`).
pub fn summary(app: &StudioApp, dev: Dev) -> String {
    BANDS
        .iter()
        .map(|(id, name)| {
            let t = |field: &str| dev.text(app, &format!("{id}_{field}"));
            format!("{name} {} / {} · {} / {}", t("ratio_down"), t("ratio_up"), t("attack"), t("release"))
        })
        .collect::<Vec<_>>()
        .join("   ")
}

/// The time a band's Attack or Release of `ms` takes with Time at `factor`, as the sub-label prints
/// it (`→ 17.5 ms`); empty at x1.00. Not held to the parameter's range, which only the base time has.
pub fn effective_time(p: &transit_dsp::ParamInfo, ms: f32, factor: f32) -> String {
    if format!("{factor:.2}") == "1.00" {
        return String::new();
    }
    let free = transit_dsp::ParamInfo { min: 0.0, max: f32::MAX, ..p.clone() };
    format!("\u{2192} {}", free.format((ms * factor).max(MIN_MS)))
}

/// The legend's texts laid out in its column: each with its left edge in it.
fn legend(p: &Painter) -> Vec<(f32, Arc<egui::Galley>)> {
    LEGEND
        .iter()
        .map(|(mark, text)| {
            let x = if mark.is_some() { mb::ZONE_CHEVRON[0] + LEGEND_GAP } else { 0.0 };
            let mut job = tokens::LABEL_CONTROL.job(p.ctx(), text, TOKENS.text_muted);
            job.wrap.max_width = mb::DETAIL_LEGEND - x;
            (x, p.layout_job(job))
        })
        .collect()
}

fn card_height(p: &Painter) -> f32 {
    let name = widgets::role_size(p, &tokens::LABEL_SECTION, HEADING).y;
    mb::DETAIL_CARD_PADDING[0] + name + mb::DETAIL_NAME_GAP + knob::cell_with(knob::Size::S, true).y + mb::DETAIL_CARD_PADDING[1]
}

fn panel_height(p: &Painter) -> f32 {
    let heading = widgets::role_size(p, &tokens::LABEL_SECTION, HEADING).y;
    let legend = heading + legend(p).iter().map(|(_, g)| LEGEND_GAP + g.size().y).sum::<f32>();
    // Whole points, so the footer under it stands on one at every scale.
    (mb::DETAIL_PADDING[0] + card_height(p).max(legend) + mb::DETAIL_PADDING[2]).ceil()
}

/// What the open panel adds to the body's height.
pub(crate) fn height(app: &StudioApp, ctx: &egui::Context) -> f32 {
    if !open(app) {
        return 0.0;
    }
    mb::DETAIL_GAP + panel_height(&Painter::new(ctx.clone(), egui::LayerId::background(), Rect::EVERYTHING))
}

/// The bar into `rect` and, while open, the panel under it. Returns the panel's height with its gap.
pub(crate) fn show(app: &mut StudioApp, ui: &mut Ui, dev: Dev, rect: Rect, lay: &mut EditorLayout, out: &mut MultibandLayout) -> f32 {
    let was_open = open(app);
    out.summary = summary(app, dev);
    let bar = section_bar::Bar {
        title: "Band detail",
        tag: None,
        description: Some(DESCRIPTION),
        summary: Some(&out.summary),
        collapsed: !was_open,
        enabled: None,
    };
    let id = egui::Id::new(("multiband_detail", dev.uid()));
    let b = section_bar::show(&mut child(ui, rect), id, rect.width(), &bar);
    if b.toggle_collapse {
        set_open(app, !was_open);
    }
    let l = b.layout;
    out.detail = DetailRecord { bar: l.bar, button: l.button, title: l.title, middle: l.middle, open: was_open, ..Default::default() };
    if !was_open {
        return 0.0;
    }
    let h = panel_height(ui.painter());
    let panel = Rect::from_min_size(pos2(rect.min.x, rect.max.y + mb::DETAIL_GAP), vec2(rect.width(), h));
    ui.painter().rect(panel, radius::PANEL, TOKENS.surface_panel, Stroke::new(1.0, TOKENS.line), StrokeKind::Inside);
    out.detail.panel = r4(panel);
    let top = panel.min.y + mb::DETAIL_PADDING[0];
    draw_legend(ui, pos2(panel.min.x + mb::DETAIL_PADDING[1], top), out);
    let height = card_height(ui.painter());
    for (b, (_, name)) in BANDS.iter().enumerate() {
        let column = out.column(&name.to_lowercase()).unwrap_or_default();
        card(app, ui, dev, b, Rect::from_min_max(pos2(column[0], top), pos2(column[2], top + height)), lay, out);
    }
    mb::DETAIL_GAP + h
}

fn draw_legend(ui: &Ui, at: egui::Pos2, out: &mut MultibandLayout) {
    let heading = section_label(ui, at, Align2::LEFT_TOP, HEADING);
    out.detail.legend.push((HEADING.to_uppercase(), r4(heading)));
    let mut y = heading.max.y + LEGEND_GAP;
    for ((mark, text), (x, galley)) in LEGEND.iter().zip(legend(ui.painter())) {
        let r = Rect::from_min_size(pos2(at.x + x, y), galley.size());
        if let Some(down) = mark {
            let row = galley.size().y / galley.rows.len().max(1) as f32;
            let c = pos2(at.x + mb::ZONE_CHEVRON[0] / 2.0, y + row / 2.0);
            thresholds::chevron(ui, c, mb::ZONE_CHEVRON, *down, mb::ZONE_CHEVRON_STROKE, TOKENS.modulation);
        }
        ui.painter().galley(r.min, galley, TOKENS.text_muted);
        y = r.max.y + LEGEND_GAP;
        out.detail.legend.push((text.to_string(), r4(r)));
    }
}

/// Band `b`'s card into `rect`, dimmed while the band is off (the bypassed device dims the panel).
fn card(app: &mut StudioApp, ui: &mut Ui, dev: Dev, b: usize, rect: Rect, lay: &mut EditorLayout, out: &mut MultibandLayout) {
    let (id, name) = BANDS[b];
    let bypassed = super::meters::state(app, dev).bypassed;
    let opacity = if dev.on(app, &format!("{id}_on")) || bypassed { 1.0 } else { alpha::DISABLED_SECTION };
    let ui = &mut child(ui, rect);
    ui.multiply_opacity(opacity);
    ui.painter().rect_stroke(rect, mb::DETAIL_CARD_RADIUS, Stroke::new(1.0, TOKENS.line_inset), StrokeKind::Inside);
    let at = pos2(rect.min.x + mb::DETAIL_NAME_INSET, rect.min.y + mb::DETAIL_CARD_PADDING[0]);
    let top = section_label(ui, at, Align2::LEFT_TOP, name).max.y + mb::DETAIL_NAME_GAP;
    let slot = mb::DETAIL_SLOT;
    // `Down Ratio` is wider than its slot: the row stands as far right as its name needs to stay
    // inside the card's edge.
    let first = widgets::role_size(ui.painter(), &tokens::LABEL_CONTROL, KNOBS[0].1).x / 2.0 + 1.0;
    let row = rect.center().x - (KNOBS.len() - 1) as f32 / 2.0 * slot;
    let row = row.max(rect.min.x + first);
    let factor = dev.value(app, "time");
    let mut rec = CardRecord { rect: r4(rect), opacity, ..Default::default() };
    for (i, (field, label)) in KNOBS.iter().enumerate() {
        let param = format!("{id}_{field}");
        let mut sub = String::new();
        if i >= 2
            && let Some(p) = dev.param(&param)
        {
            sub = effective_time(p, dev.value(app, &param), factor);
            rec.effective[i - 2].clone_from(&sub);
        }
        let cx = row + i as f32 * slot;
        knob_with(app, ui, dev, &param, label, knob::Size::S, cx, top, Some(&sub), lay, out);
    }
    out.detail.cards.push(rec);
}
