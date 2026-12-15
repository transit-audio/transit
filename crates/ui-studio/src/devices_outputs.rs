//! The instrument card's outputs chip (ADR 0068 decision 7, #365) and its New Track from Output list.

use crate::StudioApp;
use crate::arrange::r4;
use crate::mixer::{DeviceCard, MenuItem};
use crate::theme::TOKENS;
use egui::{Align2, FontId, Rect, Sense, Stroke, Ui, pos2, vec2};
use transit_model::TrackId;

/// The rows of the instrument card's New Track from Output list (ADR 0068 decision 7): "2 · Snare
/// (stereo)" per output; an output already taken shows the track it feeds and is disabled. The output
/// number picked, if any.
fn output_rows(app: &StudioApp, ui: &mut Ui, t: TrackId, outputs: &[transit_dsp::OutputDesc], menu: &mut Vec<MenuItem>) -> Option<u32> {
    let s = app.engine.session();
    let mut picked = None;
    for o in outputs {
        let key = transit_model::OutputKey { index: o.index, id: o.id, name: o.name.clone(), channels: o.channels };
        let number = key.number();
        let width = match o.channels {
            1 => "mono".to_string(),
            2 => "stereo".to_string(),
            n => format!("{n} channels"),
        };
        let label = format!("{number} · {} ({width})", transit_model::audio_from::output_name(&key));
        let taker = s.output_taker(t, transit_model::SourceSlot::Instrument, &key).map(|x| x.name.clone());
        let row = crate::chrome::MenuRow::new(label.clone());
        let row = match &taker {
            Some(name) => row.right_text(name.clone()),
            None => row,
        };
        let b = ui.add_enabled(taker.is_none(), row);
        menu.push(MenuItem::at(ui, label, format!("output:{number}"), b.rect));
        if b.clicked() {
            picked = Some(number);
            ui.close();
        }
    }
    picked
}

/// The chip text: "+9 outputs" while none is routed, "3 of 9 outputs" once some are taken.
pub(crate) fn outputs_chip_text(total: usize, taken: usize) -> String {
    let noun = if total == 1 { "output" } else { "outputs" };
    if taken == 0 { format!("+{total} {noun}") } else { format!("{taken} of {total} {noun}") }
}

/// The instrument card's outputs chip (ADR 0068 decision 7): drawn only when the plug-in declares
/// extra outputs, right-aligned beside the format line (under it when the words do not fit there). A click opens the New Track from Output list.
#[allow(clippy::too_many_arguments)]
pub(crate) fn outputs_chip(
    app: &mut StudioApp,
    ui: &mut Ui,
    pc: &egui::Painter,
    lane: Rect,
    t: TrackId,
    plugin: &str,
    r: Rect,
    kind_r: Rect,
    menu: &mut Vec<MenuItem>,
    c: &mut DeviceCard,
) {
    // A CLAP (M1) or VST3 (M3) instrument's extra outputs; the AU host declares none until M4.
    if !(plugin.starts_with("clap:") || plugin.starts_with("vst3:")) {
        return;
    }
    let outputs = app.engine.plugin_outputs(t);
    if outputs.is_empty() {
        return;
    }
    let taken = {
        let s = app.engine.session();
        outputs
            .iter()
            .filter(|o| {
                let key = transit_model::OutputKey { index: o.index, id: o.id, name: o.name.clone(), channels: o.channels };
                s.output_taker(t, transit_model::SourceSlot::Instrument, &key).is_some()
            })
            .count()
    };
    let font = FontId::proportional(10.0);
    let (height, pad) = (16.0, 6.0);
    let right = r.max.x - 8.0;
    let room = right - (kind_r.max.x + 6.0);
    let width_of = |text: &str| pc.layout_no_wrap(text.to_string(), font.clone(), TOKENS.text).size().x + 2.0 * pad;
    let text = outputs_chip_text(outputs.len(), taken);
    let w = width_of(&text);
    // Beside the format line when the words fit there, else on the free line under it, left-aligned
    // with it; the card's height does not change.
    let b = if w <= room {
        Rect::from_min_size(pos2(right - w, kind_r.center().y - height / 2.0), vec2(w, height))
    } else {
        Rect::from_min_size(pos2(r.min.x + 8.0, kind_r.center().y + 12.0 - height / 2.0), vec2(w, height))
    };
    let resp = ui.interact(b.intersect(lane), ui.id().with(("outputs_chip", t.0)), Sense::click());
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let fill = if open {
        TOKENS.surface_selected
    } else if resp.hovered() {
        TOKENS.button_hover
    } else {
        TOKENS.surface_raised
    };
    pc.rect_filled(b, b.height() / 2.0, fill);
    pc.rect_stroke(b, b.height() / 2.0, Stroke::new(1.0, TOKENS.line_strong), egui::StrokeKind::Inside);
    pc.text(b.center(), Align2::CENTER_CENTER, &text, font, TOKENS.text);
    c.outputs_chip = r4(b);
    c.outputs_text = text;
    let resp = resp.on_hover_text("This instrument has more outputs. Give one its own track.");
    let mut from_output = None;
    crate::chrome::popup_menu(&resp, true).width(260.0).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        from_output = output_rows(app, ui, t, &outputs, menu);
    });
    if let Some(number) = from_output {
        let _ = app.new_track_from_output(t, number);
    }
}
