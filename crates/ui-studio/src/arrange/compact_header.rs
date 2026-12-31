//! Compact track headers have no hidden interactive controls.

use super::*;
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
    // A track's row is never under 24 points (#516), so the one-row header always has its toggles.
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
        ("M", own(t.muted()), TOKENS.mute, "mix.mute", true),
    ] {
        if !applicable {
            continue;
        }
        let on = lit == Lit::On;
        let b = Rect::from_min_size(pos2(right - 19.0, content.center().y - 8.0), vec2(19.0, 16.0));
        right -= 22.0;
        if command == "mix.mute" {
            (row.mute_lit, row.mute_available) = (lit, t.can_mute());
        }
        if command == "mix.mute" && !t.can_mute() {
            // The Master has no mute (ADR 0058 decision 12): its M keeps its place as a ghost,
            // painted as the taller header paints an unavailable toggle, and takes no click.
            let response = ui.interact(b.intersect(clip), ui.id().with((command, t.id.0)), Sense::hover());
            crate::help::hover(ui, &response, crate::help::Id::ArrangeHeaderMasterMute);
            p.rect_filled(b, crate::theme::RADIUS_SM, TOKENS.button);
            p.text(b.center(), Align2::CENTER_CENTER, label, FontId::proportional(11.0), TOKENS.text_dim.gamma_multiply(0.5));
            row.mute = r4(b);
            continue;
        }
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
            (None, "mix.input_monitor") => match crate::system_audio_monitor::tip(app, t) {
                Some(tip) => response.on_hover_text(tip),
                None => response,
            },
            _ => response,
        };
        // Recording timing (ADR 0073 rule 3.1): the input-monitor control's context menu.
        if command == "mix.input_monitor" && group.is_none() && t.can_record_arm() {
            let mut log = Vec::new();
            crate::placement_surface::context_menu(app, &response, t.id, &mut log);
            app.arrange.menu.extend(log);
        }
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
    // The recording timing badge beside R (ADR 0073 rule 3.1).
    if group.is_none() && t.can_record_arm() {
        let header = if selected { TOKENS.header_selected } else { TOKENS.header };
        row.placement = crate::placement_surface::paint(app, ui, &p, t, crate::placement_surface::rect(row.arm), header, clip);
        row.not_monitored = crate::system_audio_monitor::paint(app, ui, &p, t, crate::placement_surface::rect(row.monitor), header, clip);
    }
    // A writing automation mode: the letter chip left of the leftmost toggle (#516; no A here).
    right = super::mode_chip::compact(app, ui, &p, t, right, content.center().y, clip, row);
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
    if let Some(tip) = app.silenced_tip(t.id) {
        status.push(tip.clone());
        row.silenced = tip;
    }
    // The status dot is for arm, monitor and a hang; a writing automation mode has its letter
    // chip. A silenced track has the circle-alert in the dot's place, armed or monitored or not,
    // so it cannot be taken for either (a plug-in that does not answer is said first).
    let dotted = t.mixer.record_arm || t.mixer.input_monitor || !row.unresponsive.is_empty() || !row.silenced.is_empty();
    if dotted {
        let alert = row.unresponsive.is_empty() && !row.silenced.is_empty();
        let size = if alert { crate::tokens::channel_strip::UNRESPONSIVE_SIZE } else { 6.0 };
        let dot = Rect::from_center_size(pos2(right - 1.0 - size / 2.0, content.center().y), vec2(size, size));
        if alert {
            crate::host::silenced::paint_mark(&p, dot.center());
        } else {
            p.circle_filled(dot.center(), 3.0, if t.mixer.record_arm { TOKENS.record } else { TOKENS.solo });
        }
        if !row.unresponsive.is_empty() {
            row.unresponsive_rect = r4(dot);
        }
        if !row.silenced.is_empty() {
            row.silenced_rect = r4(dot);
        }
        let tip = status.join("\n");
        let resp = ui.interact(dot.intersect(clip), ui.id().with(("track_status", t.id.0)), Sense::hover());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &tip));
        resp.on_hover_text(tip.clone());
        right = dot.min.x - 5.0;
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
