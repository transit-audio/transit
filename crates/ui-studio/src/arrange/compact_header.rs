//! Compact track headers have no hidden interactive controls.

use super::*;
use crate::tokens::track_header as th;
use crate::widgets::toggle::Lit;

#[allow(clippy::too_many_arguments)]
pub(super) fn show(app: &mut StudioApp, ui: &mut Ui, t: &Track, r: Rect, list: Rect, selected: bool, row: &mut TrackRow) {
    let content = Rect::from_min_max(r.min, pos2(r.max.x, r.max.y - super::track_height::HANDLE_H));
    let clip = content.intersect(list);
    let p = ui.painter().with_clip_rect(clip);
    p.rect_filled(r, 0.0, if selected { TOKENS.header_selected } else { TOKENS.header });
    if t.inactive {
        // An inactive track is hatched at every height (#326; only slivers skip it).
        row.hatch_header = crate::widgets::hatch::paint(&p, r);
    }
    let x = r.min.x + row.depth as f32 * crate::groups::INDENT;
    row.color_bar = super::tracks::stripe_color(t);
    p.rect_filled(Rect::from_min_max(pos2(x, r.min.y), pos2(x + 5.0, r.max.y)), 0.0, row.color_bar);
    let mut right = r.max.x - 8.0;
    if r.height() >= 24.0 {
        // A group's R and I stand for its members (#779).
        let group = crate::group_arm::of(app.engine.session(), t);
        let own = |on: bool| Lit::of(usize::from(on), 1);
        let (arm, monitor, can_arm, can_monitor) = match group {
            Some(g) => (g.arm, g.monitor, g.can_arm, g.can_monitor),
            None => (own(t.mixer.record_arm), own(t.mixer.input_monitor), t.can_record_arm(), t.can_input_monitor()),
        };
        (row.arm_lit, row.monitor_lit) = (arm, monitor);
        for (label, lit, color, command, applicable) in [
            ("I", monitor, TOKENS.monitor, "mix.input_monitor", can_monitor),
            ("R", arm, TOKENS.record, "mix.record_arm", can_arm),
            ("S", own(t.mixer.solo), TOKENS.solo, "mix.solo", true),
            ("M", own(t.mixer.mute), TOKENS.mute, "mix.mute", true),
        ] {
            if !applicable {
                continue;
            }
            let on = lit == Lit::On;
            let b = Rect::from_min_size(pos2(right - 19.0, content.center().y - 8.0), vec2(19.0, 16.0));
            right -= 22.0;
            let response = ui.interact(b.intersect(clip), ui.id().with((command, t.id.0)), Sense::click());
            let response = match (&group, command) {
                (Some(g), "mix.record_arm" | "mix.input_monitor") => {
                    let arm = command == "mix.record_arm";
                    crate::help::hover(ui, &response, if arm { crate::help::Id::ArrangeGroupArm } else { crate::help::Id::ArrangeGroupMonitor });
                    response.on_hover_text(g.tip(arm))
                }
                (None, "mix.record_arm") => match crate::group_arm::frozen_arm_tip(t) {
                    Some(tip) => response.on_hover_text(tip),
                    None => response,
                },
                _ => response,
            };
            p.rect_filled(b, crate::theme::RADIUS_SM, if on { color } else { TOKENS.button });
            p.text(b.center(), Align2::CENTER_CENTER, label, FontId::proportional(11.0), if on { theme::text_on(color) } else { TOKENS.text });
            if lit == Lit::Partial {
                crate::widgets::toggle::partial_bar(&p, b, color);
            }
            match command {
                "mix.input_monitor" => row.monitor = r4(b),
                "mix.record_arm" => row.arm = r4(b),
                "mix.solo" => row.solo = r4(b),
                _ => row.mute = r4(b),
            }
            if response.clicked() {
                let _ = app.run(command, json!({"tracks": [t.id.0], "value": lit.press()}));
            }
        }
        // A writing automation mode: the letter chip left of the leftmost toggle (#516; no A here).
        right = super::mode_chip::compact(app, ui, &p, t, right, content.center().y, clip, row);
    }
    let mut status = Vec::new();
    if super::mode_chip::writing(t.mixer.automation_mode) {
        status.push(format!("Automation: {}", crate::automation::mode_label(t.mixer.automation_mode)));
    }
    if t.mixer.record_arm {
        status.push("Armed for recording".to_string());
    }
    if t.mixer.input_monitor {
        status.push("Input monitor on".to_string());
    }
    if let Some((plugin, hang)) = app.track_hang(t) {
        row.unresponsive = crate::devices::UNRESPONSIVE.into();
        let name = app.plugin_name(&plugin, false);
        status.push(app.hang_tip(hang, &name));
    }
    // The status dot is for arm, monitor and a hang. The automation mode has its chip from 24
    // points; under that there is no room for it, so a writing mode rings the dot's place in the
    // Record color (#516): the ring says the track will write, the dot's fill keeps its meaning.
    let ring = row.mode_form == ChipForm::None && super::mode_chip::writing(t.mixer.automation_mode);
    let dotted = t.mixer.record_arm || t.mixer.input_monitor || !row.unresponsive.is_empty();
    if dotted || ring {
        let reach = if ring { th::STATUS_RING + th::STATUS_RING_STROKE / 2.0 } else { 3.0 };
        let c = pos2(right - 1.0 - reach, content.center().y);
        let mark = Rect::from_center_size(c, vec2(2.0 * reach, 2.0 * reach));
        if dotted {
            p.circle_filled(c, 3.0, if t.mixer.record_arm { TOKENS.record } else { TOKENS.solo });
            if !row.unresponsive.is_empty() {
                row.unresponsive_rect = r4(Rect::from_center_size(c, vec2(6.0, 6.0)));
            }
        }
        if ring {
            p.circle_stroke(c, th::STATUS_RING, Stroke::new(th::STATUS_RING_STROKE, TOKENS.record));
            row.mode_form = ChipForm::Ring;
            row.mode_chip = r4(mark);
            row.mode_text = crate::automation::mode_label(t.mixer.automation_mode).into();
        }
        let tip = status.join("\n");
        let resp = ui.interact(mark.intersect(clip), ui.id().with(("track_status", t.id.0)), Sense::hover());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &tip));
        resp.on_hover_text(tip.clone());
        right = mark.min.x - 5.0;
    }
    let left = x + if t.is_folder() { 24.0 } else { 12.0 };
    let name = Rect::from_min_max(pos2(left, content.min.y), pos2(right.max(left), content.max.y));
    row.name_rect = r4(name);
    row.name_elided = super::tracks::paint_name(&p, &t.name, name, clip, TOKENS.text);
    let response = ui.interact(name.intersect(clip), ui.id().with(("hdr", t.id.0)), Sense::click_and_drag());
    crate::help::hover(ui, &response, crate::help::Id::ArrangeHeaderName);
    let response =
        response.on_hover_text(format!("{}{}", t.name, if status.is_empty() { String::new() } else { format!("\n{}", status.join("\n")) }));
    if response.clicked() {
        let m = ui.input(|i| i.modifiers);
        app.click_header(t.id, m.shift, m.command || m.ctrl);
    }
    if response.double_clicked() {
        app.start_rename(crate::finish::RenameTarget::Track(t.id), row.name_rect);
    }
    if response.drag_started() && app.arrange.height_gesture.is_none() && t.kind != TrackKind::Master {
        app.arrange.header_drag = Some(crate::groups::HeaderDrag { track: t.id, drop: None });
    }
    if t.is_folder() {
        let triangle = Rect::from_center_size(pos2(x + 15.0, content.center().y), vec2(12.0, content.height().min(14.0)));
        super::tracks::disclosure(app, ui, t, triangle, clip, row);
    }
    crate::chrome::context_menu(&response, false).show(|ui| super::tracks::track_menu(app, ui, t.id, t.kind, t.instrument.is_some()));
}
