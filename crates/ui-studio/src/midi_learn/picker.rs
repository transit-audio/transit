//! The MIDI Mappings window's target picker (#142): the automation lane picker's device sections
//! (grouped, searchable, with Recent) behind Mixer, Devices and Transport groups, every target
//! that already has a mapping marked with the link glyph. Rack macros are not offered.

use super::edit::PickerFor;
use super::*;
use crate::automation::Lane;
use crate::automation_picker::{DeviceView, device, row};
use transit_model::TransportControl;

/// What the picker lists: a stored transport row picks only among transport targets, any other
/// stored row only among the rest; the draft offers everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Offer {
    All,
    Tracks,
    Transport,
}

/// The popup's width.
pub(crate) const WIDTH: f32 = 300.0;

/// The mixer controls of a track, as (control, target text tail). The Master has no mute, so none
/// is offered for it.
fn mixer_controls(t: &transit_model::Track) -> Vec<Control> {
    let mut v = vec![Control::Volume, Control::Pan, Control::Mute, Control::Solo, Control::Arm];
    v.retain(|c| *c != Control::Mute || t.can_mute());
    for (i, s) in t.mixer.sends.iter().enumerate() {
        if s.is_some()
            && let Ok(n) = u8::try_from(i)
        {
            v.push(Control::Send(n));
        }
    }
    v
}

fn track_target(t: TrackId, control: Control) -> ControlTarget {
    ControlTarget { strip: Strip::Track(t), control }
}

/// A lane id the device sections return, as a target of track `t`.
fn lane_target(t: TrackId, lane: &str) -> Option<ControlTarget> {
    format!("track:{}:{lane}", t.0).parse().ok()
}

/// The picker's body: the search field, then the groups (or the matches while searching).
/// `current` is the target in session form the row has now (checked); `device_only` narrows the
/// list to one track's device (stay on this device). Returns the chosen target.
pub(crate) fn body(
    app: &mut StudioApp,
    ui: &mut egui::Ui,
    offer: Offer,
    current: Option<&ControlTarget>,
    device_only: Option<(TrackId, u8)>,
) -> Option<ControlTarget> {
    let mut query = std::mem::take(&mut app.midi_learn.edit.query);
    let focus = std::mem::take(&mut app.midi_learn.edit.picker_focus);
    let te = crate::chrome::text_field(ui, egui::TextEdit::singleline(&mut query).hint_text("Search targets").desired_width(f32::INFINITY));
    if focus {
        te.request_focus();
    }
    let enter = te.lost_focus() && crate::modal::reaches(ui) && ui.input(|i| crate::shortcuts::hit(i, crate::shortcuts::Action::MappingApply));
    let searching = !query.trim().is_empty();
    let words: Vec<String> = query.to_lowercase().split_whitespace().map(String::from).collect();
    let matches = |label: &str| words.iter().all(|w| label.to_lowercase().contains(w));
    let mapped = app.mapped_sources();
    let current_text = current.map(ToString::to_string).unwrap_or_default();
    let s = app.engine.session_arc();
    let mut menu = std::mem::take(&mut app.midi_learn.edit.menu);
    let mut picked: Option<ControlTarget> = None;
    let mut first: Option<ControlTarget> = None;
    let dim = TOKENS.text_dim;
    let header = |ui: &mut egui::Ui, text: &str| {
        ui.label(egui::RichText::new(text).small().color(dim));
    };
    // One target row: checked when it is the row's own, marked when it has a mapping.
    let target_row = |ui: &mut egui::Ui, label: &str, target: ControlTarget, menu: &mut Vec<MenuItem>| -> Option<ControlTarget> {
        let id = target.to_string();
        let src = mapped.get(&id).map(String::as_str);
        row(ui, id == current_text, label, &id, src, menu).then_some(target)
    };
    // The device sections, through the lane picker's own drawing.
    let devices: Vec<(TrackId, String, u8, String, std::sync::Arc<crate::automation_picker::DeviceModel>)> = s
        .tracks
        .iter()
        .flat_map(|t| crate::automation::devices_of(t).map(move |(slot, ins)| (t, slot, ins)))
        .filter(|(t, slot, _)| device_only.is_none_or(|d| d == (t.id, *slot)))
        .map(|(t, slot, ins)| {
            let name = format!("{}: {}", t.name, app.plugin_name(&ins.plugin, slot == transit_model::AutoParam::INSTRUMENT_SLOT));
            (t.id, name, slot, ins.plugin.clone(), crate::automation::device_model(app, ins))
        })
        .collect();
    let lane_mapped = |t: TrackId| {
        let mapped = &mapped;
        move |lane: &str| lane_target(t, lane).and_then(|x| mapped.get(&x.to_string()).cloned())
    };
    let current_lane = |t: TrackId| match current {
        Some(c) if c.strip == Strip::Track(t) => c.to_string().splitn(3, ':').nth(2).unwrap_or_default().to_string(),
        _ => String::new(),
    };
    egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
        let tracks_offered = offer != Offer::Transport;
        let transport_offered = offer != Offer::Tracks && device_only.is_none();
        if let Some(only) = device_only.filter(|_| tracks_offered) {
            for (t, name, slot, plugin, model) in devices.iter().filter(|d| (d.0, d.2) == only) {
                let recent = app.auto.picker.recent.get(plugin).map_or(&[][..], Vec::as_slice);
                let marks = lane_mapped(*t);
                let v = DeviceView { name, slot: *slot, model, recent, mapped: Some(&marks) };
                let found = searching.then(|| model.search(&query));
                if let Some(lane) = device(ui, &v, found.as_deref(), &current_lane(*t), &mut menu) {
                    picked = picked.take().or_else(|| lane_target(*t, &lane));
                }
                if let Some(&i) = found.as_ref().and_then(|f| f.first()) {
                    first = first.take().or_else(|| lane_target(*t, &Lane::Plugin { slot: *slot, param: model.entries[i].id.clone() }.id()));
                }
            }
        } else if searching {
            if tracks_offered {
                let hits: Vec<(String, ControlTarget)> = s
                    .tracks
                    .iter()
                    .flat_map(|t| mixer_controls(t).into_iter().map(move |c| (format!("{}: {}", t.name, c.label()), track_target(t.id, c))))
                    .filter(|(label, _)| matches(label))
                    .collect();
                if !hits.is_empty() {
                    header(ui, "Mixer");
                }
                for (label, target) in hits {
                    first = first.take().or_else(|| Some(target.clone()));
                    picked = picked.take().or_else(|| target_row(ui, &label, target, &mut menu));
                }
                for (t, name, slot, plugin, model) in &devices {
                    let recent = app.auto.picker.recent.get(plugin).map_or(&[][..], Vec::as_slice);
                    let marks = lane_mapped(*t);
                    let v = DeviceView { name, slot: *slot, model, recent, mapped: Some(&marks) };
                    let found = model.search(&query);
                    if let Some(lane) = device(ui, &v, Some(&found), &current_lane(*t), &mut menu) {
                        picked = picked.take().or_else(|| lane_target(*t, &lane));
                    }
                    if let Some(&i) = found.first() {
                        first = first.take().or_else(|| lane_target(*t, &Lane::Plugin { slot: *slot, param: model.entries[i].id.clone() }.id()));
                    }
                }
            }
            if transport_offered {
                let hits: Vec<TransportControl> = TransportControl::ALL.into_iter().filter(|c| matches(c.label())).collect();
                if !hits.is_empty() {
                    header(ui, "Transport");
                }
                for c in hits {
                    first = first.take().or_else(|| Some(c.target()));
                    picked = picked.take().or_else(|| target_row(ui, c.label(), c.target(), &mut menu));
                }
            }
        } else {
            let recent: Vec<ControlTarget> = app
                .midi_learn
                .edit
                .recent
                .iter()
                .filter(|t| match (&t.control, t.strip) {
                    (Control::Transport(_), _) => transport_offered,
                    (Control::Plugin { slot, .. }, Strip::Track(id)) => tracks_offered && app.plugin_device(id, *slot).is_some(),
                    (_, Strip::Track(id)) => tracks_offered && s.track(id).is_some(),
                    _ => false,
                })
                .cloned()
                .collect();
            if !recent.is_empty() {
                header(ui, "Recent");
                for t in recent {
                    let label = app.draft_target_text(&t, Scope::Session);
                    picked = picked.take().or_else(|| target_row(ui, &label, t, &mut menu));
                }
                ui.separator();
            }
            if tracks_offered {
                header(ui, "Mixer");
                for t in &s.tracks {
                    let r = ui.menu_button(crate::menus::menu_contents(t.name.as_str()), |ui| {
                        let mut p = None;
                        for c in mixer_controls(t) {
                            p = p.take().or_else(|| target_row(ui, &c.label(), track_target(t.id, c), &mut menu));
                        }
                        if p.is_some() {
                            ui.close();
                        }
                        p
                    });
                    menu.push(MenuItem::at(ui, format!("Mixer > {}", t.name), format!("mixer:{}", t.id.0), r.response.rect));
                    if let Some(Some(p)) = r.inner {
                        picked = Some(p);
                    }
                }
                if !devices.is_empty() {
                    ui.separator();
                    header(ui, "Devices");
                }
                for t in s.tracks.iter().filter(|t| devices.iter().any(|d| d.0 == t.id)) {
                    let r = ui.menu_button(crate::menus::menu_contents(t.name.as_str()), |ui| {
                        let mut p = None;
                        for (id, name, slot, plugin, model) in devices.iter().filter(|d| d.0 == t.id) {
                            let recent = app.auto.picker.recent.get(plugin).map_or(&[][..], Vec::as_slice);
                            let marks = lane_mapped(*id);
                            let v = DeviceView { name, slot: *slot, model, recent, mapped: Some(&marks) };
                            if let Some(lane) = device(ui, &v, None, &current_lane(*id), &mut menu) {
                                p = p.take().or_else(|| lane_target(*id, &lane));
                            }
                        }
                        if p.is_some() {
                            ui.close();
                        }
                        p
                    });
                    menu.push(MenuItem::at(ui, format!("Devices > {}", t.name), format!("devices:{}", t.id.0), r.response.rect));
                    if let Some(Some(p)) = r.inner {
                        picked = Some(p);
                    }
                }
            }
            if transport_offered {
                if tracks_offered {
                    ui.separator();
                }
                header(ui, "Transport");
                for c in TransportControl::ALL {
                    picked = picked.take().or_else(|| target_row(ui, c.label(), c.target(), &mut menu));
                }
            }
        }
    });
    app.midi_learn.edit.query = query;
    app.midi_learn.edit.menu = menu;
    if picked.is_none() && enter && searching {
        picked = first;
    }
    if picked.is_some() {
        ui.close();
    }
    picked
}

impl StudioApp {
    /// Draw the open picker for `target_cell` (the Target cell or field it hangs under) and apply
    /// a choice. `open_now` opens it this frame.
    pub(crate) fn mapping_picker(&mut self, ui: &egui::Ui, anchor: &egui::Response, for_: PickerFor, open_now: bool) {
        let popup = crate::chrome::popup_menu(anchor, true)
            .open_memory(open_now.then_some(egui::SetOpenCommand::Bool(true)))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .gap(crate::tokens::chrome::COMBO_POPUP_GAP)
            .width(WIDTH);
        let popup_id = popup.get_id();
        let (offer, current, device_only) = match &for_ {
            PickerFor::Draft => {
                let d = self.midi_learn.edit.draft.as_ref();
                (Offer::All, d.and_then(|d| d.target.clone()), d.and_then(|d| d.device))
            }
            PickerFor::Row(k) => {
                let transport = k.target.starts_with("transport:");
                let current = k.target.parse().ok().and_then(|t| self.session_form(&t));
                (if transport { Offer::Transport } else { Offer::Tracks }, current, None)
            }
        };
        let picked = popup.show(|ui| body(self, ui, offer, current.as_ref(), device_only)).and_then(|r| r.inner);
        if !egui::Popup::is_id_open(ui.ctx(), popup_id) && self.midi_learn.edit.picker.as_ref() == Some(&for_) && picked.is_none() && !open_now {
            self.midi_learn.edit.picker = None;
            // Escape closed the picker: the draft's Target field takes the keyboard back, so a
            // second Escape discards an empty draft.
            let escape = ui.input(|i| crate::shortcuts::hit_raw(i, crate::shortcuts::Action::MappingCancel));
            if for_ == PickerFor::Draft
                && escape
                && let Some(d) = self.midi_learn.edit.draft.as_mut()
            {
                d.focus = true;
            }
        }
        let Some(target) = picked else { return };
        egui::Popup::close_id(ui.ctx(), popup_id);
        self.midi_learn.edit.picker = None;
        let r = match for_ {
            PickerFor::Draft => self.draft_pick(target),
            PickerFor::Row(k) => self.row_retarget(&k, target),
        };
        if let Err(e) = r {
            self.status.set(e);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use transit_model::{ChannelFormat, Session, TrackKind};

    /// The Master has no mute (#944): the picker lists none for it, and a track's as before.
    #[test]
    fn the_picker_offers_no_mute_for_the_master() {
        let mut s = Session::default();
        let a = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Gtr"));
        let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, Some("Master"));
        assert_eq!(mixer_controls(s.track(m).unwrap()), [Control::Volume, Control::Pan, Control::Solo, Control::Arm]);
        assert_eq!(mixer_controls(s.track(a).unwrap()), [Control::Volume, Control::Pan, Control::Mute, Control::Solo, Control::Arm]);
    }
}
