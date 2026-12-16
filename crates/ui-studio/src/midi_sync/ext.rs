//! EXT in the transport bar (ADR 0043 amendment 2026-12-07 (2), item 6; installment 1f): a status
//! toggle after the tempo and meter fields, shown whenever an input requests a sync source and
//! nothing otherwise (nothing when transit only sends, or is the master).
//!
//! - Anatomy: the option toggle at the bar's button height (28), radius 4, **EXT** in Sans 600 11;
//!   off `surface.raised` with a `text.muted` label and a 1 px `line`; lit, the option-on look
//!   (`toggle.option` fill, `signal` label and border); a warning puts the 11 px triangle-alert in
//!   `text` 4 px before the label; a missing source dashes the edge (3 on 2). The width is fixed at
//!   the warning form's width, so the bar never shifts between looks.
//! - Primary click: `midi.sync_follow {}` (its refusals in the click's order: ambiguous,
//!   unavailable, not `exclusive_ok`), a refusal's text on the status line as an error, a success
//!   with no status line. Right-click opens Audio Devices on MIDI, in every state.
//! - Hover: the info pane (the Popup surface, 300 wide, 4 below EXT, after the tooltip delay, not
//!   interactive). No click popover, no keyboard shortcut, no MIDI Learn target.

use super::follow::{ExtLook, Pane};
use super::*;
use crate::theme::TOKENS;
use egui::{Align2, Sense, Stroke, StrokeKind, Ui, vec2};

/// The label.
pub(crate) const LABEL: &str = "EXT";
/// The glyph's size and its gap before the label.
const GLYPH: f32 = 11.0;
const GLYPH_GAP: f32 = 4.0;
/// The padding each side.
const PADDING: f32 = 12.0;
/// The pane's width.
pub(crate) const PANE_WIDTH: f32 = 300.0;

/// EXT's fixed width: the warning form (padding, glyph, gap, label, padding).
pub(crate) fn width(ui: &Ui) -> f32 {
    let label = crate::widgets::role_size(ui.painter(), &crate::tokens::toggle::FONT, LABEL).x;
    (2.0 * PADDING + GLYPH + GLYPH_GAP + label).ceil()
}

/// What EXT drew (for the layout report and the tests).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ExtDrawn {
    pub rect: egui::Rect,
    pub look: ExtLook,
    pub fill: egui::Color32,
    pub border: egui::Color32,
    pub ink: egui::Color32,
    /// The pane, when it showed this frame.
    pub pane: Option<(egui::Rect, Pane)>,
}

/// Paints EXT in `rect` with `look`.
fn paint(p: &egui::Painter, rect: egui::Rect, look: ExtLook) -> (egui::Color32, egui::Color32, egui::Color32) {
    let (fill, ink, border) = crate::widgets::toggle::colors(crate::widgets::toggle::Role::Option, look.lit, true);
    let radius = crate::tokens::toggle::RADIUS;
    p.rect_filled(rect, radius, fill);
    if look.dashed {
        let r = rect.shrink(0.5);
        let stroke = Stroke::new(1.0, border);
        for seg in
            [[r.left_top(), r.right_top()], [r.right_top(), r.right_bottom()], [r.right_bottom(), r.left_bottom()], [r.left_bottom(), r.left_top()]]
        {
            p.extend(egui::Shape::dashed_line(&seg, stroke, 3.0, 2.0));
        }
    } else {
        p.rect_stroke(rect, radius, Stroke::new(1.0, border), StrokeKind::Inside);
    }
    let label = crate::widgets::role_size(p, &crate::tokens::toggle::FONT, LABEL).x;
    if look.warning {
        let total = GLYPH + GLYPH_GAP + label;
        let left = rect.center().x - total / 2.0;
        crate::icons::paint(p, egui::pos2(left + GLYPH / 2.0, rect.center().y), crate::icons::Icon::Warning, GLYPH, TOKENS.text);
        crate::widgets::role_text(
            p,
            &crate::tokens::toggle::FONT,
            LABEL,
            ink,
            Align2::LEFT_CENTER,
            egui::pos2(left + GLYPH + GLYPH_GAP, rect.center().y),
        );
    } else {
        crate::widgets::role_text(p, &crate::tokens::toggle::FONT, LABEL, ink, Align2::CENTER_CENTER, rect.center());
    }
    (fill, border, ink)
}

/// The hover info pane under `anchor`.
fn pane(ctx: &egui::Context, id: egui::Id, anchor: egui::Rect, pane: &Pane) -> egui::Rect {
    use crate::tokens::chrome as c;
    let t = &TOKENS;
    let font = |role: &crate::tokens::TypeRole| role.font_id(ctx);
    egui::Area::new(id)
        .order(egui::Order::Tooltip)
        .fixed_pos(anchor.left_bottom() + vec2(0.0, 4.0))
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(t.surface_raised)
                .stroke(Stroke::new(1.0, t.line_strong))
                .corner_radius(c::RADIUS_POPUP)
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(PANE_WIDTH - 2.0 * 8.0 - 2.0);
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.horizontal(|ui| {
                        if pane.warning {
                            let (glyph, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                            crate::icons::paint(ui.painter(), glyph.center(), crate::icons::Icon::Warning, 12.0, t.text);
                        }
                        ui.label(egui::RichText::new(pane.title).font(font(&c::DEFAULT_BUTTON_FONT)).color(t.text));
                    });
                    for (label, value) in &pane.rows {
                        ui.horizontal_top(|ui| {
                            let (cell, _) = ui.allocate_exact_size(vec2(64.0, 14.0), Sense::hover());
                            ui.painter().text(cell.left_center(), Align2::LEFT_CENTER, *label, font(&c::ROW_FONT), t.text_faint);
                            ui.add(egui::Label::new(egui::RichText::new(value).font(font(&c::BUTTON_FONT)).color(t.text)).wrap());
                        });
                    }
                    if let Some(todo) = pane.todo {
                        ui.add(egui::Label::new(egui::RichText::new(todo).font(font(&c::ROW_FONT)).color(t.text)).wrap());
                    }
                    super::rows::caption(ui, follow::PANE_SETUP);
                });
        })
        .response
        .rect
}

/// EXT in the transport bar, or nothing in state `none`.
pub(crate) fn button(app: &mut StudioApp, ui: &mut Ui) -> Option<ExtDrawn> {
    let world = app.sync_world();
    let follow = app.follow_view(&world);
    let look = follow.ext_look()?;
    ui.add_space(crate::theme::SPACE);
    let size = vec2(width(ui), crate::transport::BUTTON_SIZE.y);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let id = ui.id().with("sync_ext");
    let response = ui.interact(rect, id, Sense::click());
    let (fill, border, ink) = paint(ui.painter(), rect, look);
    crate::help::hover(ui, &response, crate::help::Id::SyncExt);
    app.arrange.layout.transport.insert("ext".to_string(), [rect.min.x, rect.min.y, rect.max.x, rect.max.y]);
    let delay = ui.style().interaction.tooltip_delay;
    let rested = ui.input(|i| i.pointer.time_since_last_movement());
    let mut shown = None;
    if response.hovered() {
        if rested >= delay {
            let mut content = follow.pane();
            if let Some(tempo) = app.followed_tempo() {
                content = super::clock_tempo::with_tempo(content, tempo.text());
            }
            shown = Some((pane(ui.ctx(), id.with("pane"), rect, &content), content));
        } else {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f32(delay - rested));
        }
    }
    if response.secondary_clicked() {
        open_midi_settings(app);
    } else if response.clicked()
        && let Err(why) = app.run("midi.sync_follow", json!({}))
    {
        app.status.set(why);
    }
    Some(ExtDrawn { rect, look, fill, border, ink, pane: shown })
}

/// Audio Devices, on its MIDI section.
pub(crate) fn open_midi_settings(app: &mut StudioApp) {
    app.open_audio_devices();
    app.ui.audio_devices_section = crate::audio_devices::window::Section::Midi.key().into();
}
