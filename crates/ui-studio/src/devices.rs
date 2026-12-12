//! The device chain of the focused track, under the arrangement (Ableton's detail view): on
//! instrument tracks the MIDI effects group first (`midi_fx_panel`, #201), then the
//! instrument (its name opens the instrument menu; "Choose…" when
//! there is none), then the occupied insert slots as cards in slot order, then "+", which lists
//! the built-in effects and the scanned VST3 and CLAP effects, then the track's sends.
//!
//! Plan 06 leaks: inserts are ten fixed slots (L1), so the chain shows only the occupied ones and
//! "+" puts the new device in the slot after the last occupied one, so it lands at the end of the
//! chain; an eleventh device is refused. Dragging a device's title reorders the chain
//! (`mix.insert_move`; Alt-drag copies it with `mix.insert_copy`): the drop position is among the
//! occupied devices, so the chain stays packed ([`crate::devices_row::drop_pos`],
//! [`crate::devices_row::drop_target`]). Plug-in
//! automation lanes and live instances follow their insert; open editors are re-keyed by
//! `Insert.uid` ([`StudioApp::reorder_device`]).

use crate::StudioApp;
use crate::devices_row::DeviceDrag;
use crate::icons::Icon;
use crate::mixer::{DeviceCard, MenuItem, PluginEntry};
use crate::theme::TOKENS;
use egui::{Align2, FontId, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::Value;
use std::time::Duration;
use transit_model::{Insert, KeyFrom, Tap, TrackId, TrackKind};
use transit_playback::LoadPhase;
use transit_playback::SlotLoad;

fn r4(r: Rect) -> crate::arrange::R4 {
    [r.min.x, r.min.y, r.max.x, r.max.y]
}

/// Whether `id` names a hosted (third-party) plug-in.
pub(crate) fn hosted(id: &str) -> bool {
    id.starts_with("vst3:") || id.starts_with("clap:") || id.starts_with("au:")
}

impl StudioApp {
    /// The built-in plug-ins (`engine.plugins`, a query: no undo step, no document change).
    pub fn builtin_plugins(&mut self) -> Vec<PluginEntry> {
        if self.mixer.builtin.is_none() {
            let list = self.execute_ui("engine.plugins", &serde_json::json!({})).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default();
            let entries = list
                .iter()
                .map(|p| PluginEntry {
                    id: p.get("id").and_then(Value::as_str).unwrap_or_default().to_string(),
                    name: p.get("name").and_then(Value::as_str).unwrap_or_default().to_string(),
                    category: p.get("category").map(|c| c.as_str().map_or_else(|| c.to_string(), str::to_string)).unwrap_or_default(),
                    instrument: p.get("instrument").and_then(Value::as_bool).unwrap_or(false),
                })
                .filter(|p| !p.id.is_empty())
                .collect();
            self.mixer.builtin = Some(entries);
        }
        self.mixer.builtin.clone().unwrap_or_default()
    }

    /// A plug-in's display name: built-in names, hosted names from the scan caches, and for a
    /// hosted plug-in the cache does not know, "Scanning…" while a scan runs or a generic label
    /// ([`hosted_label`]). Reads the caches only; never scans or loads anything.
    pub fn plugin_name(&mut self, id: &str, instrument: bool) -> String {
        if id == transit_model::EXTERNAL_INSTRUMENT_PLUGIN {
            return crate::external_instrument::MENU_LABEL.to_string();
        }
        if self.mixer.builtin.is_none() {
            self.builtin_plugins();
        }
        if let Some(n) = self.mixer.builtin.iter().flatten().find(|p| p.id == id).map(|p| p.name.clone()) {
            return n;
        }
        if let Some(n) = self.mixer.names.get(id).cloned() {
            return n;
        }
        if hosted(id) {
            let found = crate::plugin_scan::cached_vst3()
                .into_iter()
                .flatten()
                .map(|d| (d.id, d.name))
                .chain(crate::plugin_scan::cached_clap().into_iter().flatten().map(|d| (d.id, d.name)))
                .find(|(i, _)| i == id)
                .map(|(_, n)| n);
            if let Some(n) = &found {
                self.mixer.names.insert(id.to_string(), n.clone());
            }
            return hosted_label(id, instrument, found.as_deref(), crate::plugin_scan::state() == "running");
        }
        id.rsplit(':').next().unwrap_or(id).to_string()
    }
}

/// What a hosted plug-in reads as: its cached name, else "Scanning…" while a scan runs, else
/// "VST3 instrument" / "CLAP effect" and so on (never the raw class id).
pub fn hosted_label(id: &str, instrument: bool, cached_name: Option<&str>, scanning: bool) -> String {
    if let Some(n) = cached_name {
        return n.to_string();
    }
    if scanning {
        return "Scanning…".to_string();
    }
    let format = match id.split(':').next() {
        Some("vst3") => "VST3",
        Some("clap") => "CLAP",
        _ => "Audio Unit",
    };
    format!("{format} {}", if instrument { "instrument" } else { "effect" })
}

/// The "+" menu of a device list, on `resp`: the same shape as the instrument menu, with
/// built-in effects, then the scanned VST3 and CLAP effects grouped by vendor, a filter box above
/// [`FILTER_OVER`] entries, and every row and the filter rect published for `ui.inspect`. A pick
/// adds the device to the end of `tid`'s chain. Shared by the device chain and the mixer strips,
/// so a strip adds to its own track whichever one is focused.
pub(crate) fn add_device_menu(app: &mut StudioApp, resp: &egui::Response, tid: TrackId, menu: &mut Vec<MenuItem>) {
    let mut picked: Option<String> = None;
    let mut hardware = false;
    let mut filter = std::mem::take(&mut app.mixer.effect_filter);
    let mut filter_rect = app.mixer.filter_rect;
    // No device is current in an add menu: its rows carry no check, so no gutter.
    crate::chrome::popup_menu(resp, false).width(260.0).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        // A hardware insert (ADR 0015 section 5): the signal leaves on one path and returns on another.
        let b = ui.add(crate::chrome::MenuRow::new("Hardware Insert…")).on_hover_text("Send the signal through outboard gear on the audio interface");
        crate::help::hover(ui, &b, crate::help::Id::DeviceChainHardwareInsert);
        menu.push(MenuItem::at(ui, "Hardware Insert…".into(), "hardware_insert".into(), b.rect));
        if b.clicked() {
            hardware = true;
            ui.close();
        }
        ui.separator();
        let lists = app.effect_lists();
        picked = plugin_menu(ui, &lists, "effects", None, &mut filter, &mut filter_rect, menu);
    });
    app.mixer.effect_filter = filter;
    app.mixer.filter_rect = filter_rect;
    if hardware {
        app.mixer.hw_picker = Some(tid);
    }
    if let Some(id) = picked {
        app.mixer.effect_filter.clear();
        let _ = app.add_device(tid, &id);
    }
}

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
fn outputs_chip(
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

/// One device card: bypass (power), name, remove; kind; "Open editor". The instrument card has
/// no bypass or remove (plan 06, L17); its name opens the instrument menu, and with no
/// instrument it offers "Choose…".
#[allow(clippy::too_many_arguments)]
pub(crate) fn card(
    app: &mut StudioApp,
    ui: &mut Ui,
    p: &egui::Painter,
    lane: Rect,
    t: TrackId,
    slot: Option<usize>,
    ins: Option<&Insert>,
    r: Rect,
    menu: &mut Vec<MenuItem>,
) -> DeviceCard {
    let mut c = card_body(app, ui, p, lane, t, slot, ins, r, menu);
    // A frozen track plays its render: the card is greyed, its plug-in is off.
    if app.engine.session().track(t).is_some_and(|x| x.freeze.is_some()) {
        p.with_clip_rect(lane).rect_filled(r, crate::theme::RADIUS, TOKENS.bg.gamma_multiply(0.6));
        c.frozen = true;
    }
    c
}

#[allow(clippy::too_many_arguments)]
fn card_body(
    app: &mut StudioApp,
    ui: &mut Ui,
    p: &egui::Painter,
    lane: Rect,
    t: TrackId,
    slot: Option<usize>,
    ins: Option<&Insert>,
    r: Rect,
    menu: &mut Vec<MenuItem>,
) -> DeviceCard {
    let pc = p.with_clip_rect(lane);
    let mode_bypass = slot.is_some() && ins.is_some_and(|i| app.mode_bypassed(i.uid.get()));
    let on = ins.is_some_and(|i| !i.bypass) && !mode_bypass;
    if let Some(tip) = ins.filter(|_| mode_bypass).and_then(|i| app.mode_bypass_tip(i.uid.get())) {
        let hover = ui.interact(r.intersect(lane), ui.id().with(("low_latency", t.0, slot)), Sense::hover());
        crate::help::hover(ui, &hover, crate::help::Id::DeviceLowLatencyBypass);
        hover.on_hover_text(tip);
    }
    pc.rect_filled(r, crate::theme::RADIUS, TOKENS.panel_raised);
    let title = Rect::from_min_size(r.min, vec2(r.width(), 22.0));
    pc.rect_filled(title, crate::theme::top_corners(), if on { TOKENS.button } else { TOKENS.bg });
    let plugin = ins.map(|i| i.plugin.clone()).unwrap_or_default();
    let hw = ins.and_then(|i| i.hardware.clone());
    // An External Instrument (ADR 0020) only in the instrument slot.
    let ext = ins.filter(|_| slot.is_none()).and_then(Insert::external_instrument).cloned();
    let name = if hw.is_some() {
        "Hardware Insert".to_string()
    } else if plugin.is_empty() {
        "No instrument".to_string()
    } else {
        app.plugin_name(&plugin, slot.is_none())
    };
    let mut c = DeviceCard {
        low_latency_bypass: mode_bypass,
        slot,
        plugin: plugin.clone(),
        name: name.clone(),
        bypass: ins.is_some_and(|i| i.bypass),
        rect: r4(r),
        ..DeviceCard::default()
    };
    let salt = slot.map_or(u64::MAX, |s| s as u64);
    let key_slot = slot.unwrap_or(transit_mix::INSTRUMENT_SLOT);
    // The plug-in is still being made (a heavy library can take seconds): say so until it is
    // bound, slow past the display budget, and "Not responding" once the plug-in host gives up
    // waiting (ADR 0018, issue #82).
    let load = if ins.is_some() { app.player.as_ref().and_then(|pl| pl.slot_load(t, key_slot)) } else { None };
    let stuck = matches!(load, Some(SlotLoad::NotResponding { .. }));
    let loading = load.is_some() && !stuck;
    // A plug-in that does not answer (stuck loading, or loaded and hung) cannot take input: the
    // hatch fills the card's body and the reason and the way out sit on a solid card (#326).
    let hung = load.is_none() && ins.is_some() && app.slot_hang(t, key_slot, &plugin).is_some();
    if stuck || hung {
        let body = Rect::from_min_max(pos2(r.min.x, title.max.y), r.max);
        c.hatch = crate::widgets::hatch::paint(&pc, body);
        let note = Rect::from_min_max(pos2(r.min.x + 4.0, title.max.y + 3.0), pos2(r.max.x - 4.0, title.max.y + 21.0));
        pc.rect_filled(note, crate::tokens::radius::DISPLAY, TOKENS.surface_panel);
        pc.rect_stroke(note, crate::tokens::radius::DISPLAY, Stroke::new(1.0, TOKENS.line_strong), egui::StrokeKind::Inside);
        c.suspended_note = r4(note);
    }
    // Power button (bypass) on inserts; the instrument has none (no instrument bypass command).
    let mut name_x = r.min.x + 8.0;
    if let Some(slot) = slot {
        let pb = Rect::from_min_size(pos2(r.min.x + 4.0, r.min.y + 3.0), vec2(16.0, 16.0));
        let resp = ui.interact(pb.intersect(lane), ui.id().with(("bypass", t.0, salt)), Sense::click());
        let ink = if on {
            TOKENS.accent
        } else if resp.hovered() {
            TOKENS.text
        } else {
            TOKENS.text_dim
        };
        crate::icons::paint(&pc, pb.center(), Icon::Power, 14.0, ink);
        crate::help::hover(ui, &resp, crate::help::Id::DeviceChainBypass);
        if resp.on_hover_text(if on { "Bypass" } else { "Turn on" }).clicked() {
            let _ = app.toggle_bypass(t, slot);
        }
        c.bypass_button = r4(pb);
        name_x = pb.max.x + 5.0;
        let xb = Rect::from_min_size(pos2(r.max.x - 20.0, r.min.y + 3.0), vec2(16.0, 16.0));
        let resp = ui.interact(xb.intersect(lane), ui.id().with(("remove", t.0, salt)), Sense::click());
        crate::icons::paint(&pc, xb.center(), Icon::Remove, 14.0, if resp.hovered() { TOKENS.record } else { TOKENS.text_dim });
        crate::help::hover(ui, &resp, crate::help::Id::DeviceChainRemove);
        if resp.on_hover_text("Remove").clicked() {
            let _ = app.remove_device(t, slot);
        }
        c.remove_button = r4(xb);
    }
    let name_r = Rect::from_min_max(pos2(name_x, title.min.y), pos2(r.max.x - 22.0, title.max.y));
    let mut title_double = false;
    if let Some(slot) = slot {
        // Press-and-drag on the title reorders (Alt: copies); the chain handles the drop.
        let grip = ui.interact(name_r.intersect(lane), ui.id().with(("drag_device", t.0, salt)), Sense::click_and_drag());
        title_double = grip.double_clicked();
        c.drag_handle = r4(name_r);
        if grip.drag_started() {
            app.mixer.device_drag = Some(DeviceDrag { track: t, slot });
        }
        if grip.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if grip.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        crate::help::hover(ui, &grip, crate::help::Id::DeviceChainTitle);
        grip.on_hover_text("Drag to reorder; Alt-drag to copy; double-click to edit");
    }
    pc.with_clip_rect(name_r.intersect(lane)).text(
        name_r.left_center(),
        Align2::LEFT_CENTER,
        &name,
        FontId::proportional(13.0),
        if on { TOKENS.text } else { TOKENS.text_dim },
    );
    let kind = match (slot, plugin.split(':').next()) {
        _ if hw.is_some() => hw.as_ref().map_or_else(String::new, |h| crate::hardware_ui::card_line(&h.send, &h.ret)),
        // The card's own rows say what it does.
        _ if ext.is_some() => String::new(),
        (None, Some("vst3")) => "VST3 instrument".to_string(),
        (None, Some("clap")) => "CLAP instrument".into(),
        (None, _) => "Instrument".into(),
        (_, Some("vst3")) => "VST3 effect".into(),
        (_, Some("clap")) => "CLAP effect".into(),
        (_, Some("au")) => "Audio Unit".into(),
        _ => app.builtin_plugins().iter().find(|p| p.id == plugin).map_or("Built-in".into(), |p| format!("Built-in · {}", p.category)),
    };
    let last = app.last_load_time(&plugin);
    let behind = app.stuck_plugin();
    let kind = load.map_or(kind, |l| load_text(l, last, behind.as_deref()));
    // A loaded plug-in that does not answer (#213): the same marker and hover as the insert row.
    let hang = if load.is_none() { app.slot_hang(t, key_slot, &plugin) } else { None };
    // A live plug-in that refused to activate when it was made (ADR 0018 E.4): silent, and said.
    let refused = load.is_none() && hang.is_none() && ins.is_some() && app.player.as_ref().is_some_and(|pl| pl.could_not_start(t, key_slot));
    let kind = if hang.is_some() {
        UNRESPONSIVE.to_string()
    } else if refused {
        COULD_NOT_START.to_string()
    } else {
        kind
    };
    // Unresponsive and Could not start are errors (#326): the message in `text` after a
    // `meter.hot` triangle.
    let kind_at = pos2(r.min.x + 8.0, title.max.y + 12.0);
    let kind_r = if hang.is_some() || refused {
        crate::chrome::status_text(&pc, kind_at, &kind, FontId::proportional(10.0), crate::chrome::Severity::Error)
    } else {
        pc.text(kind_at, Align2::LEFT_CENTER, &kind, FontId::proportional(10.0), TOKENS.text_dim)
    };
    if let Some(hang) = hang {
        ui.interact(kind_r.intersect(lane), ui.id().with(("unresponsive", t.0, salt)), Sense::hover()).on_hover_text(app.hang_tip(hang, &name));
    }
    if refused {
        ui.interact(kind_r.intersect(lane), ui.id().with(("could_not_start", t.0, salt)), Sense::hover()).on_hover_text(could_not_start_tip(&name));
    }
    if let Some(load) = load {
        // How long so far, the phase and how long it took last time (#67), on the status text itself.
        let phase = app.player.as_ref().and_then(|pl| pl.slot_phase(t, key_slot));
        ui.interact(kind_r.intersect(lane), ui.id().with(("load_status", t.0, salt)), Sense::hover()).on_hover_text(load_tip(
            load,
            &name,
            phase,
            last,
            behind.as_deref(),
        ));
    }
    if slot.is_none() && ins.is_some() && ext.is_none() && load.is_none() && !stuck {
        outputs_chip(app, ui, &pc, lane, t, &plugin, r, kind_r, menu, &mut c);
    }
    c.status = kind;
    if c.bypass {
        pc.text(pos2(r.min.x + 8.0, title.max.y + 28.0), Align2::LEFT_CENTER, "Bypassed", FontId::proportional(10.0), TOKENS.text_faint);
    }
    let eb = Rect::from_min_size(pos2(r.min.x + 8.0, r.max.y - 26.0), vec2(r.width() - 16.0, 20.0));
    if slot.is_none() {
        // The instrument menu: from the name, or from "Choose…" when there is no instrument.
        let pick = if ins.is_some() { Rect::from_min_max(title.min, pos2(r.max.x, title.max.y)) } else { eb };
        let resp = ui.interact(pick.intersect(lane), ui.id().with(("pick_instrument", t.0)), Sense::click());
        if ins.is_some() {
            if resp.hovered() {
                pc.rect_filled(pick, crate::theme::top_corners(), TOKENS.button_hover);
                pc.with_clip_rect(name_r.intersect(lane)).text(
                    name_r.left_center(),
                    Align2::LEFT_CENTER,
                    &name,
                    FontId::proportional(13.0),
                    TOKENS.text,
                );
            }
            crate::icons::paint(&pc, pos2(pick.max.x - 10.0, pick.center().y), Icon::ChevronDown, 12.0, TOKENS.text_dim);
        } else {
            pc.rect_filled(eb, crate::theme::RADIUS, if resp.hovered() { TOKENS.button_hover } else { TOKENS.button });
            pc.text(eb.center(), Align2::CENTER_CENTER, "Choose…", FontId::proportional(10.5), TOKENS.text);
        }
        c.pick_button = r4(pick);
        crate::help::hover(ui, &resp, crate::help::Id::DeviceChainInstrument);
        let resp = resp.on_hover_text(if ins.is_some() { "Replace the instrument" } else { "Choose an instrument" });
        let mut filter = std::mem::take(&mut app.mixer.instrument_filter);
        let mut filter_rect = app.mixer.filter_rect;
        let mut picked = None;
        let mut external = false;
        crate::chrome::popup_menu(&resp, true).width(260.0).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            // A hardware synth (ADR 0020): MIDI out to its port, its audio back on an input path.
            let label = crate::external_instrument::MENU_LABEL;
            let b = ui
                .add(crate::chrome::MenuRow::new(label).checked(ext.is_some()))
                .on_hover_text("Play a hardware synth: the track's MIDI goes to its port and its audio comes back on an input");
            crate::help::hover(ui, &b, crate::help::Id::DeviceChainHardwareSynth);
            menu.push(MenuItem::at(ui, label.to_string(), transit_model::EXTERNAL_INSTRUMENT_PLUGIN.to_string(), b.rect));
            if b.clicked() {
                external = true;
                ui.close();
            }
            ui.separator();
            let lists = app.instrument_lists();
            picked = instrument_menu(ui, &lists, ins.map(|i| i.plugin.as_str()), &mut filter, &mut filter_rect, menu);
        });
        app.mixer.instrument_filter = filter;
        app.mixer.filter_rect = filter_rect;
        if external {
            let _ = app.set_external_instrument(t);
        }
        if let Some(id) = picked {
            app.mixer.instrument_filter.clear();
            let _ = app.set_instrument(t, &id);
        }
        if ins.is_none() {
            return c;
        }
        if let Some(e) = &ext {
            crate::external_instrument::card(app, ui, &pc, lane, t, e, r, title.max.y, menu, &mut c);
            return c;
        }
    }
    if let (Some(slot), Some(h)) = (slot, hw.as_ref()) {
        hardware_state(app, ui, &pc, lane, t, slot, h, eb, &mut c);
        return c;
    }
    if let Some(slot) = slot {
        key_control(app, ui, p, lane, t, slot, &plugin, r, menu, &mut c);
    }
    // Open editor: the plug-in's own window, through the same path as `ui.set {plugin_windows}`.
    // A built-in's editor is our own window, so it needs no player and no loaded instance.
    let builtin = app.builtin_at((t, key_slot)).is_some();
    let enabled = builtin || (!loading && !stuck && app.player.as_ref().is_some_and(|pl| pl.has_gui(t, key_slot)));
    let open = app.ui.plugin_windows.contains(&(t, key_slot));
    let resp = ui.interact(eb.intersect(lane), ui.id().with(("editor", t.0, salt)), Sense::click());
    pc.rect_filled(eb, crate::theme::RADIUS, if resp.hovered() && enabled { TOKENS.button_hover } else { TOKENS.button });
    // An editor still being opened counts up (issue #67: a heavy instrument takes seconds).
    let opening = app.player.as_ref().and_then(|pl| pl.editor_opening(t, key_slot));
    let label = if stuck && !builtin {
        NOT_RESPONDING.to_string()
    } else if loading && !builtin {
        LOADING.to_string()
    } else if let Some(took) = opening {
        crate::plugin_header::opening_text(took)
    } else if open {
        "Close".to_string()
    } else {
        "Edit".to_string()
    };
    let ink = if enabled { TOKENS.text } else { TOKENS.text_dim.gamma_multiply(0.6) };
    let font = FontId::proportional(10.5);
    let w = pc.layout_no_wrap(label.clone(), font.clone(), ink).size().x + 12.0 + 4.0;
    let x0 = eb.center().x - w / 2.0;
    crate::icons::paint(&pc, pos2(x0 + 6.0, eb.center().y), Icon::OpenEditor, 12.0, ink);
    pc.text(pos2(x0 + 16.0, eb.center().y), Align2::LEFT_CENTER, &label, font, ink);
    let tip = if stuck && !builtin {
        "The plug-in is not responding; it loads when the plug-in host returns".to_string()
    } else if loading && !builtin {
        "The plug-in is still loading; its editor opens when it is ready".to_string()
    } else if !enabled && app.player.is_some() {
        "This plug-in has no editor".to_string()
    } else if !enabled {
        "No editor window (no audio device)".to_string()
    } else if open {
        format!("Close the window of {name}")
    } else {
        format!("Edit {name}: open its window")
    };
    let opened = if resp.on_hover_text(tip).clicked() && enabled {
        app.toggle_editor((t, key_slot));
        !open
    } else if title_double && enabled {
        // Opens the editor, or raises the one already open (#173).
        app.show_editor((t, key_slot));
        true
    } else {
        false
    };
    // The card whose editor was opened from it is scrolled into view (ADR 0057 14.7).
    if opened {
        let what = match (slot, ins) {
            (Some(_), Some(i)) => crate::devices_row::Reveal::Insert(i.uid.get()),
            _ => crate::devices_row::Reveal::Instrument,
        };
        app.reveal_device(t, what);
    }
    c.editor_button = r4(eb);
    c.editor_open = open;
    c.editor_enabled = enabled;
    c
}

/// A hardware insert's state in the place of the editor button: the measured latency, or why the
/// slot passes the signal through (ADR 0015 section 5). A disabled insert is made again, and so
/// enabled when nothing conflicts, by pressing it.
#[allow(clippy::too_many_arguments)]
fn hardware_state(
    app: &mut StudioApp,
    ui: &mut Ui,
    pc: &egui::Painter,
    lane: Rect,
    t: TrackId,
    slot: usize,
    h: &transit_model::HardwareInsert,
    eb: Rect,
    c: &mut DeviceCard,
) {
    let rate = app.engine.session().sample_rate.hz();
    let report = app.hardware_reports().into_iter().find(|r| r.track == t && r.slot == slot);
    let text = report.as_ref().map_or_else(String::new, |r| {
        // A round trip measured through another input is not used (amendment for #431, rule 13).
        if r.state == transit_mix::HardwareState::Unmeasured && app.engine.io_map().hardware_latency_elsewhere(&r.send, &r.ret, rate) {
            crate::hardware_ui::MEASURE_AGAIN.to_string()
        } else {
            // A figure from another device rate, or stored without one, is used with the hint (#709).
            crate::hardware_ui::card_text(&r.state, app.shown_latency(r.latency, r.aligned_latency), rate, app.hardware_hint(&r.send, &r.ret))
        }
    });
    let disabled = h.disabled.is_some();
    let resp = ui.interact(eb.intersect(lane), ui.id().with(("hardware_state", t.0, slot)), Sense::click());
    pc.rect_filled(eb, crate::theme::RADIUS, if resp.hovered() && disabled { TOKENS.button_hover } else { TOKENS.button });
    let ink = if disabled || report.as_ref().is_some_and(|r| r.state != transit_mix::HardwareState::Ready) { TOKENS.text_dim } else { TOKENS.text };
    pc.with_clip_rect(eb.intersect(lane)).text(eb.center(), Align2::CENTER_CENTER, &text, FontId::proportional(10.5), ink);
    let resp = resp.on_hover_text(if disabled {
        "Make the insert again to switch it on"
    } else if text.ends_with(crate::hardware_ui::MEASURE_AGAIN_RATE) {
        crate::hardware_ui::RATE_HINT_TIP
    } else if text.ends_with(crate::hardware_ui::TIMING_CHANGED) {
        crate::hardware_ui::TIMING_TIP
    } else {
        "The round trip through the hardware, measured in Audio Devices"
    });
    if resp.clicked() && disabled {
        let _ = app.add_hardware_device_at(t, slot, &h.send, &h.ret);
    }
    c.hardware = crate::hardware_ui::card_line(&h.send, &h.ret);
    c.hardware_state = text;
    c.hardware_button = r4(eb);
}

/// What a device card and an insert slot say while the plug-in is being made.
pub(crate) const LOADING: &str = "Loading…";

/// What they say once it has been loading for longer than the display budget (10 s), followed by
/// the seconds so far (issue #82). The session plays on without it; it joins when it is ready.
pub(crate) const SLOW: &str = "Loading… (slow)";

/// What a device card and an insert slot say when the plug-in's creation ran past the plug-in
/// host's creation budget (ADR 0018): the slot is empty; when the creation returns, the plug-in is
/// taken after all (there is no Retry, amendment D.2).
pub(crate) const NOT_RESPONDING: &str = "Not responding";

/// What a device card and an insert slot say about a live plug-in that refused to activate when it
/// was made (VST3 `setActive` or `setupProcessing` failed, CLAP `activate` returned false, an Audio
/// Unit failed to initialize, or its port layout was refused): its slot is silent (ADR 0018 E.4).
pub(crate) const COULD_NOT_START: &str = "Could not start";

/// The hover text of [`COULD_NOT_START`] for the plug-in `name`.
pub(crate) fn could_not_start_tip(name: &str) -> String {
    format!("{name} could not start: it refused to activate, so its slot renders silent. Remove or replace it, or reopen the session to try again.")
}

/// What the mixer insert row, the device card and the arrange track header say about a loaded
/// plug-in that does not answer: its host thread is stuck or given up on (#205), or a render
/// worker is hung inside it (#190). The hover text is [`crate::unresponsive::tip`] (#213).
pub(crate) const UNRESPONSIVE: &str = "Unresponsive";

/// The slot's text while its plug-in is on its way: "Loading…", "Loading… (slow) 12 s",
/// "Not responding".
/// With `last`, how long this plug-in took the last time follows ("Loading… · last time 12 s").
/// `stuck`: the plug-in the plug-in main thread is stuck in, for [`SlotLoad::Behind`].
pub(crate) fn load_text(load: SlotLoad, last: Option<Duration>, stuck: Option<&str>) -> String {
    let last = last.map_or(String::new(), |d| format!(" · {}", crate::plugin_header::last_time_text(d)));
    match load {
        SlotLoad::Loading { .. } => format!("{LOADING}{last}"),
        SlotLoad::Slow { elapsed } => format!("{SLOW} {} s{last}", elapsed.as_secs()),
        SlotLoad::NotResponding { .. } => NOT_RESPONDING.to_string(),
        SlotLoad::Behind { .. } => format!("Waiting: {} is not responding", stuck.unwrap_or("a plug-in")),
    }
}

/// The tooltip of that text: how long so far and what happens next (#67).
pub(crate) fn load_tip(load: SlotLoad, name: &str, phase: Option<LoadPhase>, last: Option<Duration>, stuck: Option<&str>) -> String {
    let in_phase = phase.map_or(String::new(), |p| format!(", {}", p.label()));
    let last = last.map_or(String::new(), |d| format!("; {}", crate::plugin_header::last_time_text(d)));
    match load {
        SlotLoad::Loading { elapsed } => {
            let head = match phase {
                Some(p) => transit_playback::loading_text(name, elapsed, p),
                None => format!("Loading {name}… {}", transit_playback::seconds_text(elapsed)),
            };
            format!("{head}{last}")
        }
        SlotLoad::Slow { elapsed } => {
            format!(
                "{name} is slow to load ({} s so far{in_phase}{last}). The session plays on without it; it joins as soon as it is ready",
                elapsed.as_secs()
            )
        }
        SlotLoad::NotResponding { elapsed } => format!(
            "{name} has not finished loading after {} s and the plug-in host is not responding. It loads by itself when the call returns; every plug-in waits meanwhile",
            elapsed.as_secs()
        ),
        SlotLoad::Behind { elapsed } => format!(
            "{name} waits behind {}, which is not responding ({} s so far); it loads when that call returns",
            stuck.unwrap_or("a plug-in"),
            elapsed.as_secs()
        ),
    }
}

/// What an insert's key dropdown reads: "Key: None", or "Key: Kick (post)" naming the source
/// track or bus and the tap (a bus key is always post-fader).
pub(crate) fn key_label(s: &transit_model::Session, ins: &Insert) -> String {
    let Some(k) = ins.key else { return "Key: None".to_string() };
    let (name, tap) = match k.from {
        KeyFrom::Track(id) => (s.track(id).map_or("?".to_string(), |t| t.name.clone()), if k.tap == Tap::Pre { "pre" } else { "post" }),
        KeyFrom::Bus(id) => (s.busses.iter().find(|b| b.id == id).map_or("?".to_string(), |b| b.name.clone()), "post"),
    };
    format!("Key: {name} ({tap})")
}

/// The sources an insert on track `t` can take a key from: every other track that carries audio
/// (an aux or folder only for an aux or folder track, which render after the audio tracks), then,
/// for an aux or folder track, every bus. The engine refuses what remains impossible, a loop.
pub(crate) fn key_sources(s: &transit_model::Session, t: TrackId) -> (Vec<(TrackId, String)>, Vec<(transit_model::BusId, String)>) {
    let late = s.track(t).is_some_and(|x| matches!(x.kind, TrackKind::Aux | TrackKind::Folder));
    let tracks = s
        .tracks
        .iter()
        .filter(|x| x.id != t && !matches!(x.kind, TrackKind::Master | TrackKind::Vca))
        .filter(|x| late || !matches!(x.kind, TrackKind::Aux | TrackKind::Folder))
        .map(|x| (x.id, x.name.clone()))
        .collect();
    let busses = if late { s.busses.iter().map(|b| (b.id, b.name.clone())).collect() } else { Vec::new() };
    (tracks, busses)
}

/// The "Key" dropdown on an insert that takes a sidechain key: the built-in compressor and gate,
/// and a hosted plug-in whose live instance reports a sidechain input. It reads the current key
/// ("Key: Kick (post)") and lists None, a Post/Pre-fader choice, the other tracks and the busses;
/// a pick runs one `mix.insert_key` ([`StudioApp::set_insert_key`]), and a refusal (a loop) is in
/// the status line.
#[allow(clippy::too_many_arguments)]
fn key_control(
    app: &mut StudioApp,
    ui: &mut Ui,
    p: &egui::Painter,
    lane: Rect,
    t: TrackId,
    slot: usize,
    plugin: &str,
    r: Rect,
    menu: &mut Vec<MenuItem>,
    c: &mut DeviceCard,
) {
    let takes = transit_dsp::builtin_takes_key(plugin) || (hosted(plugin) && app.player.as_ref().is_some_and(|pl| pl.has_key_input(t, slot)));
    if !takes {
        return;
    }
    let s = app.engine.session_arc();
    let Some(ins) = s.track(t).and_then(|x| x.mixer.inserts.get(slot)).and_then(Option::as_ref) else { return };
    let label = key_label(&s, ins);
    let kb = Rect::from_min_size(pos2(r.min.x + 8.0, r.max.y - 52.0), vec2(r.width() - 16.0, 20.0));
    let resp = ui.interact(kb.intersect(lane), ui.id().with(("key", t.0, slot as u64)), Sense::click());
    let pc = p.with_clip_rect(lane);
    pc.rect_filled(kb, crate::theme::RADIUS, if resp.hovered() { TOKENS.button_hover } else { TOKENS.button });
    pc.with_clip_rect(kb.shrink2(vec2(6.0, 0.0)).intersect(lane)).text(
        pos2(kb.min.x + 6.0, kb.center().y),
        Align2::LEFT_CENTER,
        &label,
        FontId::proportional(10.5),
        TOKENS.text,
    );
    crate::icons::paint(&pc, pos2(kb.max.x - 10.0, kb.center().y), Icon::ChevronDown, 12.0, TOKENS.text_dim);
    c.key_button = r4(kb);
    c.key_label = label;
    crate::help::hover(ui, &resp, crate::help::Id::DeviceChainSidechain);
    let tip = if plugin == crate::modulator_panel::CROSS_MODULATOR {
        "Sidechain key: the carrier this track is combined with (another track or bus)"
    } else {
        "Sidechain key: detect on another track or bus instead of this track"
    };
    let resp = resp.on_hover_text(tip);
    let current = ins.key;
    let pre = current.map_or(app.mixer.key_pre, |k| k.tap == Tap::Pre);
    let (tracks, busses) = key_sources(&s, t);
    let mut pick: Option<KeyPick> = None;
    crate::chrome::popup_menu(&resp, true).width(200.0).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        let mut item = |ui: &mut Ui, on: bool, label: &str, value: String, to: KeyPick| {
            let b = ui.add(crate::chrome::MenuRow::new(label).checked(on));
            menu.push(MenuItem::at(ui, label.to_string(), value, b.rect));
            if b.clicked() {
                pick = Some(to);
                ui.close();
            }
        };
        item(ui, current.is_none(), "None", "key:none".into(), KeyPick::Clear);
        ui.separator();
        // A tap change keeps the source; with no key yet it is what the next pick will use.
        item(ui, !pre, "Post-fader", "tap:post".into(), KeyPick::Tap(false));
        item(ui, pre, "Pre-fader", "tap:pre".into(), KeyPick::Tap(true));
        ui.separator();
        crate::chrome::menu_note(ui, egui::RichText::new("Tracks").color(TOKENS.text_dim).size(10.5));
        for (id, name) in &tracks {
            let on = current.is_some_and(|k| k.from == KeyFrom::Track(*id));
            item(ui, on, name, format!("track:{}", id.0), KeyPick::Source(KeyFrom::Track(*id)));
        }
        if tracks.is_empty() {
            crate::chrome::menu_note(ui, egui::RichText::new("No other tracks").weak());
        }
        if !busses.is_empty() {
            ui.separator();
            crate::chrome::menu_note(ui, egui::RichText::new("Busses").color(TOKENS.text_dim).size(10.5));
            for (id, name) in &busses {
                let on = current.is_some_and(|k| k.from == KeyFrom::Bus(*id));
                item(ui, on, name, format!("bus:{}", id.0), KeyPick::Source(KeyFrom::Bus(*id)));
            }
        }
    });
    match pick {
        None => {}
        Some(KeyPick::Clear) => {
            let _ = app.set_insert_key(t, slot, None, pre);
        }
        Some(KeyPick::Tap(pre)) => {
            app.mixer.key_pre = pre;
            // With a key, the same source at the other tap; without one, only the choice is kept.
            if let Some(k) = current {
                let _ = app.set_insert_key(t, slot, Some(k.from), pre);
            }
        }
        Some(KeyPick::Source(from)) => {
            let _ = app.set_insert_key(t, slot, Some(from), pre);
        }
    }
}

/// A choice in the key dropdown.
enum KeyPick {
    Clear,
    Tap(bool),
    Source(KeyFrom),
}

/// A hosted plug-in the instrument menu offers.
#[derive(Debug, Clone)]
pub struct HostedEntry {
    pub id: String,
    pub name: String,
    pub vendor: String,
}

/// What the instrument menu lists: built-in instruments, then the scanned VST3 and CLAP
/// instruments (`None` while a format has no scan result). `vst3_none_loaded` and
/// `clap_none_loaded` say why a format's list is empty when its scan found plug-in files and none
/// of them loaded (#659).
#[derive(Debug, Clone, Default)]
pub struct InstrumentLists {
    pub builtin: Vec<PluginEntry>,
    pub vst3: Option<Vec<HostedEntry>>,
    pub clap: Option<Vec<HostedEntry>>,
    pub vst3_none_loaded: Option<String>,
    pub clap_none_loaded: Option<String>,
}

/// More entries than this and the instrument menu gets a filter box.
pub(crate) const FILTER_OVER: usize = 15;

impl StudioApp {
    /// The instruments to offer, read from `engine.plugins` and the scan caches (never a scan).
    pub fn instrument_lists(&mut self) -> InstrumentLists {
        let hosted = |list: Vec<crate::plugin_scan::CachedPlugin>| -> Vec<HostedEntry> {
            let mut v: Vec<HostedEntry> =
                list.into_iter().filter(|d| d.instrument).map(|d| HostedEntry { id: d.id, name: d.name, vendor: d.vendor }).collect();
            v.sort_by_key(|e| (e.vendor.to_lowercase(), e.name.to_lowercase()));
            v
        };
        InstrumentLists {
            builtin: self.builtin_plugins().into_iter().filter(|p| p.instrument).collect(),
            vst3: crate::plugin_scan::cached_vst3().map(hosted),
            clap: crate::plugin_scan::cached_clap().map(hosted),
            vst3_none_loaded: crate::plugin_scan::none_loaded_vst3(),
            clap_none_loaded: crate::plugin_scan::none_loaded_clap(),
        }
    }
}

impl StudioApp {
    /// The effects to offer in a "+" menu: the same lists as [`Self::instrument_lists`] but with
    /// the non-instruments (hosted names come from `cached()`, never a scan).
    pub fn effect_lists(&mut self) -> InstrumentLists {
        let hosted = |list: Vec<crate::plugin_scan::CachedPlugin>| -> Vec<HostedEntry> {
            let mut v: Vec<HostedEntry> =
                list.into_iter().filter(|d| !d.instrument).map(|d| HostedEntry { id: d.id, name: d.name, vendor: d.vendor }).collect();
            v.sort_by_key(|e| (e.vendor.to_lowercase(), e.name.to_lowercase()));
            v
        };
        InstrumentLists {
            builtin: self.builtin_plugins().into_iter().filter(|p| !p.instrument).collect(),
            vst3: crate::plugin_scan::cached_vst3().map(hosted),
            clap: crate::plugin_scan::cached_clap().map(hosted),
            vst3_none_loaded: crate::plugin_scan::none_loaded_vst3(),
            clap_none_loaded: crate::plugin_scan::none_loaded_clap(),
        }
    }
}

/// The instrument menu's contents (see [`plugin_menu`]). The caller runs `mix.instrument` through
/// [`StudioApp::set_instrument`] for the id picked.
pub fn instrument_menu(
    ui: &mut Ui,
    lists: &InstrumentLists,
    current: Option<&str>,
    filter: &mut String,
    filter_rect: &mut crate::arrange::R4,
    menu: &mut Vec<MenuItem>,
) -> Option<String> {
    plugin_menu(ui, lists, "instruments", current, filter, filter_rect, menu)
}

/// A plug-in menu's contents: a filter box when the list is long, built-in entries, then VST3 and
/// CLAP entries grouped by vendor. Returns the id picked. Entries (with `visible` flags) and the
/// filter rect go to `menu` and `filter_rect` for `ui.inspect`; `noun` words the empty lists.
pub fn plugin_menu(
    ui: &mut Ui,
    lists: &InstrumentLists,
    noun: &str,
    current: Option<&str>,
    filter: &mut String,
    filter_rect: &mut crate::arrange::R4,
    menu: &mut Vec<MenuItem>,
) -> Option<String> {
    let mut picked = None;
    let total = lists.builtin.len() + lists.vst3.as_ref().map_or(0, Vec::len) + lists.clap.as_ref().map_or(0, Vec::len);
    if total > FILTER_OVER {
        *filter_rect = r4(ui
            .horizontal(|ui| {
                crate::icons::icon(ui, Icon::Filter);
                ui.add(egui::TextEdit::singleline(filter).hint_text("Filter").desired_width(f32::INFINITY)).rect
            })
            .inner);
    } else {
        *filter_rect = Default::default();
    }
    let f = filter.trim().to_lowercase();
    let keep = |name: &str, vendor: &str| f.is_empty() || name.to_lowercase().contains(&f) || vendor.to_lowercase().contains(&f);
    let heading = |ui: &mut Ui, text: &str| {
        crate::chrome::menu_note(ui, egui::RichText::new(text).color(TOKENS.text_dim).size(10.5));
    };
    let mut item = |ui: &mut Ui, id: &str, label: &str, picked: &mut Option<String>| {
        // Only a menu with a current device carries checks (the caller declares the same).
        let row = crate::chrome::MenuRow::new(label);
        let b = ui.add(if current.is_some() { row.checked(current == Some(id)) } else { row });
        menu.push(MenuItem::at(ui, label.to_string(), id.to_string(), b.rect));
        if b.clicked() {
            *picked = Some(id.to_string());
            ui.close();
        }
    };
    egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
        heading(ui, "Built-in");
        for e in lists.builtin.iter().filter(|e| keep(&e.name, "")) {
            item(ui, &e.id, &e.name, &mut picked);
        }
        for (format, list, none_loaded) in [("VST3", &lists.vst3, &lists.vst3_none_loaded), ("CLAP", &lists.clap, &lists.clap_none_loaded)] {
            ui.separator();
            heading(ui, format);
            match list {
                None => match crate::plugin_scan::scanning_label() {
                    Some(text) => {
                        crate::chrome::menu_note(ui, egui::RichText::new(text).weak());
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
                    }
                    None => {
                        crate::chrome::menu_note(ui, egui::RichText::new("Not scanned yet (Audio › Scan Plug-ins)").weak());
                    }
                },
                Some(l) if l.is_empty() => {
                    crate::chrome::menu_note(ui, egui::RichText::new(empty_list_note(format, noun, none_loaded.as_deref())).weak());
                }
                Some(l) => {
                    let mut vendor: Option<&str> = None;
                    let mut any = false;
                    for e in l.iter().filter(|e| keep(&e.name, &e.vendor)) {
                        let v = if e.vendor.is_empty() { "Other" } else { e.vendor.as_str() };
                        if vendor != Some(v) {
                            crate::chrome::menu_note(ui, egui::RichText::new(v).color(TOKENS.text_dim).size(10.0));
                            vendor = Some(v);
                        }
                        item(ui, &e.id, &e.name, &mut picked);
                        any = true;
                    }
                    if !any {
                        crate::chrome::menu_note(ui, egui::RichText::new("No match").weak());
                    }
                }
            }
        }
    });
    picked
}

/// What a plug-in menu says under a format whose list is empty: "No VST3 effects found", unless
/// its scan found plug-in files and none of them loaded (`none_loaded`, #659), which it says
/// instead, with the first loader error.
pub(crate) fn empty_list_note(format: &str, noun: &str, none_loaded: Option<&str>) -> String {
    match none_loaded {
        Some(why) => why.to_string(),
        None => format!("No {format} {noun} found"),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use transit_model::{AudioFrom, ChannelFormat, OutputKey, Route, Session, SourceSlot};

    /// ADR 0068 decision 1.3 with the key dropdown: a receiving track is an aux, so the Key list of an
    /// insert on an FX channel (an aux) offers it, by its name; an insert on an audio track does not
    /// (an aux renders after the audio tracks, ADR 0015 section 4).
    #[test]
    fn a_receiving_track_is_a_key_source_for_an_fx_channel() {
        let mut s = Session::default();
        let drums = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Drums"));
        s.track_mut(drums).unwrap().instrument = Some(Insert::new("clap:x.drums"));
        let kick = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Drums Kick"));
        s.track_mut(kick).unwrap().audio_from = Some(AudioFrom {
            track: drums,
            slot: SourceSlot::Instrument,
            plugin: "clap:x.drums".into(),
            output: OutputKey { index: 1, id: Some(2), name: "Kick".into(), channels: 1 },
            parked: false,
        });
        let fx = s.add_bus("FX", ChannelFormat::Stereo);
        let comp = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Bass Comp"));
        s.track_mut(comp).unwrap().mixer.input = Route::Bus(fx);
        let bass = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Bass"));
        let (tracks, _) = key_sources(&s, comp);
        assert!(tracks.contains(&(kick, "Drums Kick".to_string())), "{tracks:?}");
        let (tracks, _) = key_sources(&s, bass);
        assert!(!tracks.iter().any(|(t, _)| *t == kick), "{tracks:?}");
    }
}
