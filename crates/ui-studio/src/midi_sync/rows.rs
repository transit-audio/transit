//! Audio Devices > MIDI's **Send sync to MIDI devices** group (ADR 0043 amendment 2026-12-07 (2),
//! item 5, installment 1e and slice 2): one block per output port of the current backend with
//! **Clock**, **Transport**, **Song Position on locate**, **Idle clock** and **Delay**, the caption or
//! the fault card with **Resync** under a configured sending output (Transport or Clock on). The rows
//! apply at once through the `midi.sync` commands and are disabled, with the not-exclusive reason on
//! their hover, while the host is not `exclusive_ok`; a refused row shows in the error line at the
//! top of the section's sync rows (drawn with the input rows, `crate::midi_transport::settings`).

use super::*;
use crate::midi_transport::Drawn;

/// The delay field's width (item 5: 76 points, the track MIDI output offset field's form).
const DELAY_FIELD_WIDTH: f32 = 76.0;

/// A caption line under a settings row (the design language's row caption): `label.caption`,
/// wrapped to the pane.
pub(crate) fn caption(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let font = crate::tokens::LABEL_CAPTION.font_id(ui.ctx());
    ui.add(egui::Label::new(egui::RichText::new(text).font(font).color(crate::theme::TOKENS.text_faint)).wrap())
}

/// The fault card (the warning card with an action): the triangle-alert and **MIDI sync fault:
/// resync required**, its further lines, and **Resync** (the Notice's 24 px `button.hover`
/// action) at the card's right edge. Returns the card's rect and the button's response.
fn fault_card(ui: &mut egui::Ui, lines: &[Option<&str>], resync_enabled: bool, disabled_why: &str) -> (egui::Rect, egui::Response) {
    use crate::tokens::chrome as c;
    let t = &crate::theme::TOKENS;
    let [top, right, bottom, left] = c::NOTICE_PADDING;
    let edge = c::FIELD_EDGE_WIDTH;
    let frame = egui::Frame::new()
        .fill(t.surface_raised)
        .stroke(egui::Stroke::new(edge, t.line_strong))
        .corner_radius(c::NOTICE_RADIUS)
        .inner_margin(egui::Margin { left: left as i8, right: right as i8, top: top as i8, bottom: bottom as i8 });
    let width = ui.available_width() - left - right - 2.0 * edge;
    let mut button = None;
    let card = frame
        .show(ui, |ui| {
            ui.set_width(width);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = crate::theme::SPACE;
                let (glyph, _) = ui.allocate_exact_size(egui::vec2(c::NOTICE_ICON_SIZE, c::NOTICE_ICON_SIZE), egui::Sense::hover());
                crate::icons::paint(ui.painter(), glyph.center(), crate::chrome::Severity::Warning.icon(), c::NOTICE_ICON_SIZE, t.text);
                let label = "Resync";
                let font = crate::tokens::LABEL_CONTROL.font_id(ui.ctx());
                let button_w = ui.painter().layout_no_wrap(label.into(), font.clone(), t.text).size().x + 2.0 * crate::theme::SPACE * 1.5;
                let text_w = (ui.available_width() - button_w - crate::theme::SPACE).max(40.0);
                ui.vertical(|ui| {
                    ui.set_width(text_w);
                    ui.add(egui::Label::new(egui::RichText::new(SYNC_FAULT).font(font.clone()).color(t.text)).wrap());
                    for line in lines.iter().flatten() {
                        ui.add(egui::Label::new(egui::RichText::new(*line).font(font.clone()).color(t.text)).wrap());
                    }
                });
                let b = ui.add_enabled(
                    resync_enabled,
                    egui::Button::new(egui::RichText::new(label).font(font).color(t.text))
                        .fill(t.button_hover)
                        .corner_radius(c::RADIUS_CONTROL)
                        .min_size(egui::vec2(button_w, crate::tokens::layout::DENSE_CONTROL_HEIGHT)),
                );
                button = Some(b.on_disabled_hover_text(disabled_why));
            });
        })
        .response
        .rect;
    let button = button.unwrap_or_else(|| ui.label(""));
    (card, button)
}

/// A row's change: `midi.sync_output` with `params`; a refusal (or a failed save) shows in the
/// section's error line in the command's words (item 5, Availability).
pub(crate) fn run_output_change(app: &mut StudioApp, params: Value) {
    if let Err(why) = app.run("midi.sync_output", params) {
        app.midi_sync.error = Some(why);
    }
}

/// The output group, from its heading on: what it drew, for the window's layout report.
pub(crate) fn outputs(app: &mut StudioApp, ui: &mut egui::Ui) -> Drawn {
    let mut drawn = Drawn::new();
    let world = app.sync_world();
    let view = app.sync_view(&world);
    let heading = ui.heading(HEADING);
    drawn.push((HEADING.into(), "sync_heading", heading.rect));
    // The current backend's ports, by name then ordinal; another backend's are kept, not shown.
    let mut rows: Vec<&OutputView> =
        view.outputs.iter().filter(|o| o.connected || view.backend.as_deref().is_some_and(|b| b == o.port.backend)).collect();
    rows.sort_by(|a, b| (&a.port.name, a.port.ordinal).cmp(&(&b.port.name, b.port.ordinal)));
    if rows.is_empty() {
        let none = ui.weak(NO_OUTPUTS);
        drawn.push((NO_OUTPUTS.into(), "sync_none", none.rect));
    }
    let reason = view.not_exclusive.clone().unwrap_or_default();
    let mut run: Option<Value> = None;
    let mut resync: Option<SyncPort> = None;
    for o in rows {
        let name = if o.connected { o.display.clone() } else { format!("{} (disconnected)", o.display) };
        ui.push_id(("sync_out", &o.port.backend, &o.port.name, o.port.ordinal, &o.port.id), |ui| {
            let label = ui.label(&name);
            drawn.push((name.clone(), "sync_name", label.rect));
            ui.scope(|ui| {
                ui.spacing_mut().interact_size.y = crate::tokens::chrome::CONTROL_HEIGHT;
                ui.horizontal(|ui| {
                    let mut clock = o.entry.clock;
                    let b = crate::chrome::checkbox_enabled(ui, view.exclusive_ok, &mut clock, "Clock").on_disabled_hover_text(&reason);
                    crate::help::hover(ui, &b, crate::help::Id::SyncOutClock);
                    drawn.push((name.clone(), "sync_clock", b.rect));
                    if !view.exclusive_ok {
                        drawn.push((reason.clone(), "sync_clock_hover", b.rect));
                    }
                    if b.changed() {
                        run = Some(json!({"port": port_json(&o.port), "clock": clock}));
                    }
                    let mut transport = o.entry.transport;
                    let b = crate::chrome::checkbox_enabled(ui, view.exclusive_ok, &mut transport, "Transport").on_disabled_hover_text(&reason);
                    crate::help::hover(ui, &b, crate::help::Id::SyncOutTransport);
                    drawn.push((name.clone(), "sync_transport", b.rect));
                    if !view.exclusive_ok {
                        // The layout report carries each disabled control's hover text.
                        drawn.push((reason.clone(), "sync_transport_hover", b.rect));
                    }
                    if b.changed() {
                        run = Some(json!({"port": port_json(&o.port), "transport": transport}));
                    }
                    let mut song = o.entry.song_position;
                    let enabled = view.exclusive_ok && o.entry.transport;
                    let why = if view.exclusive_ok { SONG_POSITION_NEEDS_TRANSPORT.to_owned() } else { reason.clone() };
                    let b = crate::chrome::checkbox_enabled(ui, enabled, &mut song, "Song Position on locate").on_disabled_hover_text(&why);
                    crate::help::hover(ui, &b, crate::help::Id::SyncOutSongPosition);
                    drawn.push((name.clone(), "sync_song_position", b.rect));
                    if !enabled {
                        drawn.push((why, "sync_song_position_hover", b.rect));
                    }
                    if b.changed() {
                        run = Some(json!({"port": port_json(&o.port), "song_position": song}));
                    }
                    let mut idle = o.entry.idle_clock;
                    let enabled = view.exclusive_ok && o.entry.clock;
                    let why = if view.exclusive_ok { IDLE_CLOCK_NEEDS_CLOCK.to_owned() } else { reason.clone() };
                    let b = crate::chrome::checkbox_enabled(ui, enabled, &mut idle, "Idle clock").on_disabled_hover_text(&why);
                    crate::help::hover(ui, &b, crate::help::Id::SyncOutIdleClock);
                    drawn.push((name.clone(), "sync_idle_clock", b.rect));
                    if !enabled {
                        drawn.push((why, "sync_idle_clock_hover", b.rect));
                    }
                    if b.changed() {
                        run = Some(json!({"port": port_json(&o.port), "idle_clock": idle}));
                    }
                    let label = ui.label("Delay");
                    drawn.push((name.clone(), "sync_delay_label", label.rect));
                    let stored = o.entry.output_delay_ms();
                    let id = ui.id().with("sync-delay");
                    let mut value = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(stored);
                    let response = ui
                        .add_enabled_ui(view.exclusive_ok, |ui| {
                            ui.spacing_mut().interact_size.x = DELAY_FIELD_WIDTH;
                            crate::chrome::field(ui, |ui| {
                                ui.add_sized(
                                    egui::vec2(DELAY_FIELD_WIDTH, crate::tokens::chrome::CONTROL_HEIGHT),
                                    egui::DragValue::new(&mut value)
                                        .range(-transit_model::midi_sync::MAX_SYNC_DELAY_MS..=transit_model::midi_sync::MAX_SYNC_DELAY_MS)
                                        .speed(0.1)
                                        .fixed_decimals(1)
                                        .suffix(" ms"),
                                )
                            })
                        })
                        .inner
                        .on_disabled_hover_text(&reason);
                    crate::help::hover(ui, &response, crate::help::Id::SyncOutDelay);
                    drawn.push((name.clone(), "sync_delay", response.rect));
                    if !view.exclusive_ok {
                        drawn.push((reason.clone(), "sync_delay_hover", response.rect));
                    }
                    if response.changed() {
                        ui.data_mut(|d| d.insert_temp(id, value));
                    }
                    // Committed as one transaction when the drag or the typing ends; a value equal
                    // to the stored one sends nothing.
                    if (response.drag_stopped() || response.lost_focus()) && ui.data(|d| d.get_temp::<f32>(id)).is_some() {
                        ui.data_mut(|d| d.remove::<f32>(id));
                        if (value - stored).abs() > f32::EPSILON {
                            run = Some(json!({"port": port_json(&o.port), "delay_ms": value}));
                        }
                    }
                    // How the device is connected (ADR 0071 C2): the controller chase's estimate of
                    // when a restored state reaches it. Two states; DIN unless set.
                    let usb = o.entry.wire == transit_model::midi_sync::OutputWire::Usb;
                    for (label, wire, selected) in [("DIN", "din", !usb), ("USB", "usb", usb)] {
                        let b = crate::chrome::radio_enabled(ui, view.exclusive_ok, selected, label).on_disabled_hover_text(&reason);
                        crate::help::hover(ui, &b, crate::help::Id::SyncOutWire);
                        drawn.push((name.clone(), "sync_wire", b.rect));
                        if b.clicked() && !selected {
                            run = Some(json!({"port": port_json(&o.port), "wire": wire}));
                        }
                    }
                });
            });
            match o.caption {
                Some(Caption::Text(text)) => {
                    let shown = caption(ui, text);
                    drawn.push((text.into(), "sync_caption", shown.rect));
                }
                Some(Caption::FaultCard) => {
                    let uncertain = o.last_resync.is_some_and(|r| {
                        r.result == ResyncResult::Uncertain && o.fault.is_some_and(|(worker, count)| (r.worker, r.count) == (worker, count))
                    });
                    // A Clock-only port's second line: no transport byte resets its song position.
                    let clock_only = o.entry.clock && !o.entry.transport;
                    let lines = [uncertain.then_some(CARD_UNCERTAIN), clock_only.then_some(CARD_CLOCK_ONLY)];
                    let (card, button) = fault_card(ui, &lines, !view.rendering, crate::finish::REALTIME_REFUSED_TRANSPORT);
                    crate::help::hover(ui, &button, crate::help::Id::SyncResync);
                    drawn.push((SYNC_FAULT.into(), "sync_fault_card", card));
                    drawn.push(("Resync".into(), "sync_resync", button.rect));
                    for line in lines.into_iter().flatten() {
                        drawn.push((line.into(), "sync_fault_line", card));
                    }
                    if button.clicked() {
                        resync = Some(o.port.clone());
                    }
                }
                None => {}
            }
        });
    }
    if let Some(params) = run {
        run_output_change(app, params);
    }
    if let Some(port) = resync
        && let Err(why) = app.run("midi.sync_resync", json!({"port": port_json(&port)}))
    {
        // A refused Resync shows its text in the status line as an error.
        app.status.set(why);
    }
    drawn
}

/// The input block's caption under its Transport buttons row, while the device's route is
/// `suspended` (the checkbox stays enabled and keeps its value).
pub(crate) fn input_caption(app: &StudioApp, world: &World, name: &str) -> Option<&'static str> {
    let suspended =
        world.inputs.iter().filter(|p| p.name == name).any(|p| input_route(p, true, &app.ui.midi_transport, world.guard.as_ref()) == "suspended");
    suspended.then_some(BUTTONS_SUSPENDED)
}
