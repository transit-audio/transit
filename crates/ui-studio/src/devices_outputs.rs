//! The hosted instrument card's Outputs button (ADR 0068 decision 7, #365): a menu button on its
//! own row under the format line, shown when the plug-in declares extra outputs (or, unavailable,
//! when tracks still wait for the outputs of a plug-in that is not loaded). Its list is New Track
//! from Output, opened upward from the bottom pane. Design language: Device chain › Outputs button;
//! Application chrome › Buttons › Menu button and On a raised surface; Menus and popups › Popup,
//! Row and Direction from the bottom pane. The words and the geometry are
//! [`crate::devices_outputs_model`]'s.
//!
//! A pick runs `track.new_from_output` through [`StudioApp::new_track_from_output`], the one command
//! the control invokes; opening, moving in and closing the list change nothing.

use crate::StudioApp;
use crate::arrange::r4;
use crate::devices_outputs_model::{self as model, ListMetrics, Outputs};
use crate::icons::Icon;
use crate::mixer::{DeviceCard, MenuItem};
use crate::theme::TOKENS;
use crate::tokens::{self, chrome as c};
use egui::{Key, Modifiers, Rect, Sense, Ui, pos2, vec2};
use transit_model::{OutputKey, SourceSlot, TrackId};

/// The button's row on the 168 card: 8 in from either side, 46 down, 22 high.
const INSET: f32 = 8.0;
const TOP: f32 = 46.0;
const HEIGHT: f32 = 22.0;
/// The text's left inset, the chevron's size and its right inset.
const TEXT_IN: f32 = 8.0;
const CHEVRON: f32 = 12.0;
const CHEVRON_IN: f32 = 5.0;
/// Between the text's room and the chevron.
const TEXT_GAP: f32 = 6.0;
/// Between a row's label and the name of the track that takes the output.
const TAKER_GAP: f32 = 6.0;
/// The list's note line: what a pick does.
pub(crate) const NOTE: &str = "New track from output";

/// One output row: its value for `ui.inspect`, its label, and the track that takes it, if any.
struct Row {
    number: u32,
    label: String,
    taker: Option<String>,
}

fn rows(app: &StudioApp, t: TrackId, outputs: &[transit_dsp::OutputDesc]) -> Vec<Row> {
    let s = app.engine.session();
    outputs
        .iter()
        .map(|o| {
            let key = OutputKey { index: o.index, id: o.id, name: o.name.clone(), channels: o.channels };
            let width = match o.channels {
                1 => "mono".to_string(),
                2 => "stereo".to_string(),
                n => format!("{n} channels"),
            };
            let number = key.number();
            Row {
                number,
                label: format!("{number} · {} ({width})", transit_model::audio_from::output_name(&key)),
                taker: s.output_taker(t, SourceSlot::Instrument, &key).map(|x| x.name.clone()),
            }
        })
        .collect()
}

/// The tracks whose route names an output of `t`'s instrument (connected or waiting), in session order.
fn receivers(app: &StudioApp, t: TrackId) -> Vec<String> {
    let s = app.engine.session();
    s.tracks
        .iter()
        .filter(|x| x.audio_from.as_ref().is_some_and(|a| a.track == t && a.slot == SourceSlot::Instrument && !a.parked))
        .map(|x| x.name.clone())
        .collect()
}

/// The list's measures in this app's chrome (a popup menu without checks).
fn metrics(ui: &Ui) -> ListMetrics {
    ListMetrics {
        row: c::ROW_HEIGHT,
        spacing: ui.spacing().item_spacing.y,
        // `chrome::menu_note` is one row of the menu's style: a row's height.
        note: c::ROW_HEIGHT,
        frame: c::POPUP_PADDING + 1.0,
        gap: c::COMBO_POPUP_GAP,
        width: model::LIST_WIDTH,
    }
}

/// The keyboard's row in the open list (an index into the output rows), kept between frames.
fn key_row_id(popup: egui::Id) -> egui::Id {
    popup.with("key_row")
}

/// The instrument card's Outputs button at its row of card `r`, and its list while open. Records
/// the button, its words, its state and the open list on `c`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn outputs_button(
    app: &mut StudioApp,
    ui: &mut Ui,
    pc: &egui::Painter,
    lane: Rect,
    t: TrackId,
    plugin: &str,
    name: &str,
    r: Rect,
    menu: &mut Vec<MenuItem>,
    c: &mut DeviceCard,
) {
    // A CLAP (M1) or VST3 (M3) instrument's extra outputs; the AU host declares none until M4.
    if !(plugin.starts_with("clap:") || plugin.starts_with("vst3:")) {
        return;
    }
    let outputs = app.engine.plugin_outputs(t);
    let rows = rows(app, t, &outputs);
    let takers: Vec<String> = rows.iter().filter_map(|x| x.taker.clone()).collect();
    let waiting = if outputs.is_empty() { receivers(app, t) } else { Vec::new() };
    let (source, frozen) = app.engine.session().track(t).map_or((String::new(), false), |x| (x.name.clone(), x.freeze.is_some()));
    let Some(face) = model::face(&Outputs { plugin: name, source: &source, total: outputs.len(), takers: &takers, frozen, receivers: &waiting })
    else {
        return;
    };
    let b = Rect::from_min_size(pos2(r.min.x + INSET, r.min.y + TOP), vec2(r.width() - 2.0 * INSET, HEIGHT));
    let id = ui.id().with(("outputs_button", t.0));
    let popup_id = id.with("popup");
    let ctx = ui.ctx().clone();
    let was_open = face.available && egui::Popup::is_id_open(&ctx, popup_id);
    let free: Vec<bool> = rows.iter().map(|x| x.taker.is_none()).collect();
    // Holding Enter or Space is one press: the OS key repeats are dropped, as the shortcuts drop them
    // (`shortcuts::edges`), before the list or the button reads the keys. The arrows may repeat.
    if face.available && (was_open || ctx.memory(|m| m.has_focus(id))) && !crate::modal::up(&ctx) {
        ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { key: Key::Enter | Key::Space, repeat: true, .. })));
    }
    // The keys of an open list, read before the button sees them (Enter on a row picks it instead of
    // closing the list from the button). Not while a dialog holds the app (#770).
    let mut key_row = if was_open { ctx.data(|d| d.get_temp::<Option<usize>>(key_row_id(popup_id))).flatten() } else { None };
    let mut moved = false;
    let mut picked = None;
    if was_open && !crate::modal::up(&ctx) {
        let (down, up) = ctx.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::ArrowDown), i.consume_key(Modifiers::NONE, Key::ArrowUp)));
        for down in [down.then_some(true), up.then_some(false)].into_iter().flatten() {
            key_row = model::key_step(&free, key_row, down);
            moved = true;
        }
        if let Some(i) = key_row
            && free.get(i) == Some(&true)
            && ctx.input_mut(|inp| inp.consume_key(Modifiers::NONE, Key::Enter))
        {
            picked = Some(rows[i].number);
            egui::Popup::close_id(&ctx, popup_id);
        }
    }
    let sense = if face.available { Sense::click() } else { Sense::hover() };
    let resp = ui.interact(b.intersect(lane), id, sense);
    let by_keyboard = resp.clicked() && crate::widgets::value_typing::holds_keyboard(&resp);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, face.available, &face.text));
    let open_now = face.available && egui::Popup::is_id_open(&ctx, popup_id) != resp.clicked() && picked.is_none();
    paint_face(&ctx, pc, b, &face, resp.hovered(), open_now);
    c.outputs_button = r4(b);
    c.outputs_text = face.text.clone();
    c.outputs_hover = face.hover.clone();
    c.outputs_available = face.available;
    c.outputs_id = Some(id);
    crate::help::hover(ui, &resp, crate::help::Id::DeviceChainOutputs);
    let resp = resp.on_hover_text(&face.hover);
    if !face.available {
        return;
    }
    if crate::widgets::value_typing::holds_keyboard(&resp) {
        // The list's keys stay with the button while it is open: the arrows do not move the focus
        // away and Escape closes the list without taking the focus off the button. Closed, the
        // button lets the keys move the focus as every button does.
        let held = egui::EventFilter { vertical_arrows: true, horizontal_arrows: true, escape: true, tab: false };
        ctx.memory_mut(|m| m.set_focus_lock_filter(id, if open_now { held } else { egui::EventFilter::default() }));
    }
    if !was_open && resp.clicked() {
        key_row = if by_keyboard { model::key_start(&free) } else { None };
        moved = key_row.is_some();
    }
    let place = model::list_place(b, ctx.content_rect(), rows.len(), &metrics(ui), ctx.pixels_per_point());
    // egui puts the list the gap from this rectangle's facing edge: the model's whole-pixel edge.
    let (align, anchor) = if place.above {
        (egui::RectAlign::TOP_START, Rect::from_min_max(pos2(b.min.x, place.rect.max.y + c::COMBO_POPUP_GAP), b.max))
    } else {
        (egui::RectAlign::BOTTOM_START, Rect::from_min_max(b.min, pos2(b.max.x, place.rect.min.y - c::COMBO_POPUP_GAP)))
    };
    let mut from_mouse = None;
    let shown = crate::chrome::popup_menu(&resp, false)
        .width(model::LIST_WIDTH)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .anchor(egui::PopupAnchor::ParentRect(anchor))
        .gap(c::COMBO_POPUP_GAP)
        .align(align)
        .align_alternatives(&[])
        .show(|ui| {
            ui.set_width(model::LIST_WIDTH - 2.0 * (c::POPUP_PADDING + 1.0));
            crate::chrome::menu_note(ui, egui::RichText::new(NOTE).font(tokens::LABEL_CAPTION.font_id(ui.ctx())).color(TOKENS.text_faint));
            let spacing = ui.spacing().item_spacing.y;
            let view = place.rows as f32 * c::ROW_HEIGHT + place.rows.saturating_sub(1) as f32 * spacing;
            let mut area = egui::ScrollArea::vertical()
                .id_salt(("outputs_list", t.0))
                .max_height(view)
                .min_scrolled_height(view)
                .auto_shrink([false, true])
                .animated(false);
            if !was_open {
                // Opens at its top (output 2 first), however it grew.
                area = area.vertical_scroll_offset(0.0);
            }
            area.show(ui, |ui| {
                for (i, row) in rows.iter().enumerate() {
                    let at = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), c::ROW_HEIGHT));
                    if key_row == Some(i) {
                        // The keyboard's row takes the hover fill.
                        ui.painter().rect_filled(at, c::RADIUS_ROW, TOKENS.button_hover);
                        if moved {
                            ui.scroll_to_rect(at, None);
                        }
                    }
                    let b = ui.add_enabled(row.taker.is_none(), crate::chrome::MenuRow::new(row.label.clone()));
                    menu.push(MenuItem::at(ui, row.label.clone(), format!("output:{}", row.number), b.rect));
                    if let Some(taker) = &row.taker {
                        // The taking track, readable on the disabled row: Sans 400 11 `text.faint`,
                        // ending 12 inside the popup (8 inside the row). Its room is what the label
                        // leaves, less 6; a name that does not fit ends in an ellipsis (Long names)
                        // and the hover below gives it whole.
                        let end = b.rect.max.x - c::ROW_PADDING[1];
                        let font = egui::TextStyle::Button.resolve(ui.style());
                        let label_end = b.rect.min.x + c::ROW_PADDING[0] + ui.painter().layout_no_wrap(row.label.clone(), font, TOKENS.text).size().x;
                        let room = end - TAKER_GAP - label_end;
                        if room > 0.0 {
                            let mut job = egui::text::LayoutJob::single_section(
                                taker.clone(),
                                egui::TextFormat::simple(tokens::LABEL_CAPTION.font_id(ui.ctx()), TOKENS.text_faint),
                            );
                            job.wrap = egui::text::TextWrapping::truncate_at_width(room);
                            let galley = ui.painter().layout_job(job);
                            let at = pos2(end - galley.size().x, b.rect.center().y - galley.size().y / 2.0);
                            ui.painter().with_clip_rect(ui.clip_rect()).galley(at, galley, TOKENS.text_faint);
                        }
                        b.on_disabled_hover_text(format!("{taker} takes this output"));
                    } else if b.clicked() {
                        from_mouse = Some(row.number);
                        ui.close();
                    }
                }
            });
        });
    let open = shown.is_some() && egui::Popup::is_id_open(&ctx, popup_id);
    c.outputs_list = shown.filter(|_| open).map_or([0.0; 4], |s| r4(s.response.rect));
    c.outputs_rows_shown = if open { place.rows } else { 0 };
    c.outputs_list_above = open && place.above;
    c.outputs_key_row = key_row.filter(|_| open).and_then(|i| rows.get(i)).map(|x| x.number);
    ctx.data_mut(|d| d.insert_temp(key_row_id(popup_id), if open { key_row } else { None }));
    if let Some(number) = picked.or(from_mouse) {
        let _ = app.new_track_from_output(t, number);
    }
}

/// The face: the raised-surface button's fill by state, the text from the left, the chevron at the
/// right. A focused button gets its ring from [`crate::chrome::focus_ring`].
fn paint_face(ctx: &egui::Context, pc: &egui::Painter, b: Rect, face: &model::Face, hovered: bool, open: bool) {
    let (fill, ink, chevron) = if !face.available {
        (TOKENS.toggle_unavailable_fill, TOKENS.ink_arrow, TOKENS.ink_arrow)
    } else if open {
        (TOKENS.surface_selected, TOKENS.text, TOKENS.text_muted)
    } else if hovered {
        (TOKENS.on_raised_button_hover, TOKENS.text, TOKENS.text_muted)
    } else {
        (TOKENS.button_hover, TOKENS.text, TOKENS.text_faint)
    };
    pc.rect_filled(b, c::RADIUS_CONTROL, fill);
    let room = b.width() - TEXT_IN - TEXT_GAP - CHEVRON - CHEVRON_IN;
    let mut job = egui::text::LayoutJob::single_section(face.text.clone(), egui::TextFormat::simple(c::BUTTON_FONT.font_id(ctx), ink));
    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
    let galley = pc.layout_job(job);
    pc.galley(pos2(b.min.x + TEXT_IN, b.center().y - galley.size().y / 2.0), galley, ink);
    crate::icons::paint(pc, pos2(b.max.x - CHEVRON_IN - CHEVRON / 2.0, b.center().y), Icon::ChevronDown, CHEVRON, chevron);
}
