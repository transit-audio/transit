//! The External Instrument's card in the device chain (ADR 0020; the accepted design, design
//! language: Device chain › Settings rows in a card, Card status row, Figure in force): six rows on
//! the chain's 28 pitch in a 304 by 200 card. MIDI Out (the track header chip's setting and popup),
//! Return, Latency (the figure in use) with Measure beside it, the status row under it (where the
//! figure comes from, or what is wrong, with at most one action: Keep, Use <figure>), Gain, and
//! the device line (the echo held back, or the feedback detector's muted input with Re-enable).
//! The words and the geometry are [`crate::external_card_model`]'s; every change is one command,
//! one undo step.

use crate::StudioApp;
use crate::arrange::r4;
use crate::external_card_model::{self as model, Action, Line, Origin, Rows, Status};
use crate::icons::Icon;
use crate::mixer::{DeviceCard, MenuItem};
use crate::theme::TOKENS;
use crate::tokens::{self, chrome as c};
use egui::{Align2, Key, Modifiers, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::{Value, json};
use transit_mix::ExternalState;
use transit_model::{EXTERNAL_GAIN_DB, ExternalInstrument, ExternalSource, IoDirection, MAX_EXTERNAL_LATENCY_MS, MidiOutput, TrackId};

/// The tooltip of Measure while the port or the return is not chosen.
pub(crate) const CHOOSE_FIRST: &str = "Choose a MIDI Out port and a Return first";

/// What the card showed last frame, for tests and `ui.inspect`.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct ExternalView {
    /// The faces of MIDI Out and Return ("MODEL D · as rec"; the placeholder when nothing is
    /// chosen), and whether each shows its error look (the chosen item is missing).
    pub out_text: String,
    pub out_error: bool,
    pub ret_text: String,
    pub ret_error: bool,
    /// MIDI Out, Return and Latency are unavailable (a Measure runs).
    pub held: bool,
    /// The Latency field's text and whether the figure is in force.
    pub figure: String,
    pub in_force: bool,
    /// The status row: short form, hover, its action's label ("" for none) and rect.
    pub status: String,
    pub status_hover: String,
    pub status_action: String,
    pub status_action_rect: [f32; 4],
    /// The status row's action's widget (for the keyboard).
    #[serde(skip)]
    pub status_action_id: Option<egui::Id>,
    /// The device line: short form ("" when empty), hover, its action and rect.
    pub line: String,
    pub line_hover: String,
    pub line_action: String,
    pub line_action_rect: [f32; 4],
    /// The return level bar's fill while a Measure runs (`None`: no bar).
    pub level: Option<f32>,
    /// The Return list while open: its rect, whether it opened upward, the keyboard's row.
    pub ret_list: [f32; 4],
    pub ret_list_above: bool,
    pub ret_key_row: Option<usize>,
    /// The MIDI Out list while open.
    pub out_list: [f32; 4],
    pub out_list_above: bool,
    pub out_key_row: Option<usize>,
    /// The widgets of MIDI Out and Return (for the keyboard).
    #[serde(skip)]
    pub out_id: Option<egui::Id>,
    #[serde(skip)]
    pub ret_id: Option<egui::Id>,
}

/// Where the card keeps its Latency draft (the text typed, not yet applied).
fn latency_draft_id(ui: &Ui, t: TrackId) -> egui::Id {
    ui.id().with(("ext_latency", t.0))
}

/// Where the card keeps its Gain draft (the value dragged or typed, not yet applied).
fn gain_draft_id(ui: &Ui, t: TrackId) -> egui::Id {
    ui.id().with(("ext_gain", t.0))
}

/// Discards the card's drafts on track `t`: called by the Devices row when the card is scrolled
/// wholly out of the lane and not drawn, so a draft typed before can never be applied.
pub(crate) fn discard_drafts(ui: &Ui, t: TrackId) {
    let (latency, gain) = (latency_draft_id(ui, t), gain_draft_id(ui, t));
    ui.data_mut(|d| {
        d.remove::<String>(latency);
        d.remove::<f32>(gain);
    });
}

/// A dropdown's face (Components › Dropdown on a raised card): `surface.inset`, 1 px `line`,
/// radius 5, the text Sans 500 12 from 8 in (a placeholder Sans 400 12 `text.faint`), the chevron
/// 12 in `text.faint` 5 from the right; hover `button.hover`, open `surface.selected`; error: a
/// 1.5 `meter.hot` ring inside the bounds and a 12 circle-alert before the text; unavailable:
/// `toggle.unavailable.fill`, a `line.inset` edge, text and chevron `ink.arrow`.
struct Face<'a> {
    text: &'a str,
    placeholder: bool,
    error: bool,
    available: bool,
}

fn paint_dropdown(ctx: &egui::Context, pc: &egui::Painter, b: Rect, f: &Face<'_>, hovered: bool, open: bool) {
    let (fill, edge, ink, chevron) = if !f.available {
        (TOKENS.toggle_unavailable_fill, TOKENS.line_inset, TOKENS.ink_arrow, TOKENS.ink_arrow)
    } else if open {
        (TOKENS.surface_selected, TOKENS.line, TOKENS.text, TOKENS.text_muted)
    } else if hovered {
        (TOKENS.button_hover, TOKENS.line, TOKENS.text, TOKENS.text_muted)
    } else {
        (TOKENS.surface_inset, TOKENS.line, TOKENS.text, TOKENS.text_faint)
    };
    pc.rect_filled(b, c::RADIUS_CONTROL, fill);
    if f.error && f.available {
        pc.rect_stroke(b, c::RADIUS_CONTROL, Stroke::new(c::FOCUS_RING_WIDTH, TOKENS.meter_hot), StrokeKind::Inside);
    } else {
        pc.rect_stroke(b, c::RADIUS_CONTROL, Stroke::new(1.0, edge), StrokeKind::Inside);
    }
    let mut x = b.min.x + 8.0;
    if f.error {
        crate::icons::paint(pc, pos2(x + 6.0, b.center().y), Icon::Error, 12.0, TOKENS.meter_hot);
        x += 12.0 + 6.0;
    }
    let (font, ink) = if f.placeholder {
        (tokens::LABEL_CONTROL.font_id(ctx), if f.available { TOKENS.text_faint } else { TOKENS.ink_arrow })
    } else {
        (c::BUTTON_FONT.font_id(ctx), ink)
    };
    let room = b.max.x - 5.0 - 12.0 - 6.0 - x;
    let mut job = egui::text::LayoutJob::single_section(f.text.to_string(), egui::TextFormat::simple(font, ink));
    job.wrap = egui::text::TextWrapping::truncate_at_width(room.max(0.0));
    let galley = pc.layout_job(job);
    pc.galley(pos2(x, b.center().y - galley.size().y / 2.0), galley, ink);
    crate::icons::paint(pc, pos2(b.max.x - 5.0 - 6.0, b.center().y), Icon::ChevronDown, 12.0, chevron);
}

/// The button on a raised card (Application chrome › Buttons › On a raised surface), its label
/// centered in `font`: `button.hover`, hover `button.onRaised.hover`, pressed `surface.selected`,
/// unavailable `toggle.unavailable.fill` with `ink.arrow`.
fn paint_button(pc: &egui::Painter, b: Rect, label: &str, font: egui::FontId, resp: &egui::Response, available: bool) {
    let fill = if !available {
        TOKENS.toggle_unavailable_fill
    } else if resp.is_pointer_button_down_on() {
        TOKENS.surface_selected
    } else if resp.hovered() {
        TOKENS.on_raised_button_hover
    } else {
        TOKENS.button_hover
    };
    pc.rect_filled(b, c::RADIUS_CONTROL, fill);
    pc.text(b.center(), Align2::CENTER_CENTER, label, font, if available { TOKENS.text } else { TOKENS.ink_arrow });
}

/// A label of the label column (`label.control`; `ink.arrow` while its control is unavailable).
fn paint_label(ctx: &egui::Context, pc: &egui::Painter, r: Rect, text: &str, held: bool) {
    pc.text(r.left_center(), Align2::LEFT_CENTER, text, tokens::LABEL_CONTROL.font_id(ctx), if held { TOKENS.ink_arrow } else { TOKENS.text_muted });
}

/// The keys of an open list kept by its control (the Outputs button's rule): a held Enter or Space
/// acts once, the arrows move the marked row over `rows` (stopping at either end), Enter picks it.
/// Returns the marked row, whether it moved, and the row picked.
fn list_keys(ctx: &egui::Context, id: egui::Id, popup: egui::Id, rows: usize, open: bool) -> (Option<usize>, bool, Option<usize>) {
    if (open || ctx.memory(|m| m.has_focus(id))) && !crate::modal::up(ctx) {
        ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { key: Key::Enter | Key::Space, repeat: true, .. })));
    }
    let mut row = if open { ctx.data(|d| d.get_temp::<Option<usize>>(popup.with("key_row"))).flatten() } else { None };
    let (mut moved, mut picked) = (false, None);
    if open && !crate::modal::up(ctx) && rows > 0 {
        let free = vec![true; rows];
        let (down, up) = ctx.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::ArrowDown), i.consume_key(Modifiers::NONE, Key::ArrowUp)));
        for down in [down.then_some(true), up.then_some(false)].into_iter().flatten() {
            row = crate::devices_outputs_model::key_step(&free, row, down);
            moved = true;
        }
        if let Some(i) = row
            && ctx.input_mut(|inp| inp.consume_key(Modifiers::NONE, Key::Enter))
        {
            picked = Some(i);
            egui::Popup::close_id(ctx, popup);
        }
    }
    (row, moved, picked)
}

/// While the control has the keyboard, the list's keys stay with it while open (arrows, Escape).
fn hold_keys(ctx: &egui::Context, resp: &egui::Response, open: bool) {
    if crate::widgets::value_typing::holds_keyboard(resp) {
        let held = egui::EventFilter { vertical_arrows: true, horizontal_arrows: true, escape: true, tab: false };
        ctx.memory_mut(|m| m.set_focus_lock_filter(resp.id, if open { held } else { egui::EventFilter::default() }));
    }
}

/// A popup list opened upward from the control `b` (Menus and popups › Direction from the bottom
/// pane): its bottom edge the combo gap above the control, left edges aligned; below only when
/// there is no room above for three rows.
fn upward(
    popup: egui::Popup<'static>,
    b: Rect,
    rows: usize,
    width: f32,
    ctx: &egui::Context,
) -> (egui::Popup<'static>, crate::devices_outputs_model::ListPlace) {
    let m = crate::devices_outputs_model::ListMetrics {
        row: c::ROW_HEIGHT,
        spacing: 0.0,
        note: 0.0,
        frame: c::POPUP_PADDING + 1.0,
        gap: c::COMBO_POPUP_GAP,
        width,
    };
    let place = crate::devices_outputs_model::list_place(b, ctx.content_rect(), rows, &m, ctx.pixels_per_point());
    let (align, anchor) = if place.above {
        (egui::RectAlign::TOP_START, Rect::from_min_max(pos2(b.min.x, place.rect.max.y + c::COMBO_POPUP_GAP), b.max))
    } else {
        (egui::RectAlign::BOTTOM_START, Rect::from_min_max(b.min, pos2(b.max.x, place.rect.min.y - c::COMBO_POPUP_GAP)))
    };
    let popup = popup.anchor(egui::PopupAnchor::ParentRect(anchor)).gap(c::COMBO_POPUP_GAP).align(align).align_alternatives(&[]);
    (popup, place)
}

/// The body of an External Instrument's card under its title (rows in [`Rows`]).
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) fn card(
    app: &mut StudioApp,
    ui: &mut Ui,
    pc: &egui::Painter,
    lane: Rect,
    t: TrackId,
    e: &ExternalInstrument,
    r: Rect,
    top: f32,
    menu: &mut Vec<MenuItem>,
    c: &mut DeviceCard,
) {
    // Nothing of the card is painted outside it.
    let clip = r.intersect(lane);
    let pc = &pc.with_clip_rect(clip);
    let ctx = ui.ctx().clone();
    let rows = Rows::of(r, top);
    let mut change: Option<Value> = None;
    let mut v = ExternalView::default();
    let s = app.engine.session_arc();
    let rate = s.sample_rate.hz();
    let output = s.track(t).map_or(MidiOutput::Internal, |x| x.midi_output.clone());
    let view = crate::midi_output::OutputView::read(app.player.as_ref());
    let running = app.external_measure.running.as_ref().filter(|x| x.track == t).is_some();
    v.held = running;
    for (rect, text, held) in [
        (rows.out_label, "MIDI Out", running),
        (rows.ret_label, "Return", running),
        (rows.latency_label, "Latency", running),
        (rows.gain_label, "Gain", false),
    ] {
        paint_label(&ctx, pc, rect, text, held);
    }

    // MIDI Out: the track's port and channel, the track header chip's setting and popup.
    let b = rows.out;
    let id = ui.id().with(("ext_out", t.0));
    let chip = view.destination_face(t, &output);
    let (text, missing) = chip.clone().unwrap_or_else(|| (model::CHOOSE_PORT.to_string(), false));
    let ports = view.choice_count();
    let popup_id = id.with("popup");
    let was_open = !running && egui::Popup::is_id_open(&ctx, popup_id);
    let (key_row, moved, picked) = list_keys(&ctx, id, popup_id, ports, was_open);
    let resp = ui.interact(b.intersect(clip), id, if running { Sense::hover() } else { Sense::click() });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, !running, "MIDI Out"));
    let open = !running && egui::Popup::is_id_open(&ctx, popup_id) != resp.clicked() && picked.is_none();
    paint_dropdown(&ctx, pc, b, &Face { text: &text, placeholder: chip.is_none(), error: missing, available: !running }, resp.hovered(), open);
    c.external_out = r4(b);
    (v.out_text, v.out_error, v.out_id) = (text, missing, Some(id));
    let mut key_row = key_row;
    if running {
        resp.on_hover_text(model::CANCEL_FIRST);
    } else {
        hold_keys(&ctx, &resp, open);
        if !was_open && resp.clicked() && crate::widgets::value_typing::holds_keyboard(&resp) {
            key_row = view.current_choice(&output).or(Some(0));
        }
        let (popup, place) = upward(crate::chrome_pick::dropdown(&resp), b, ports.max(3) + 4, crate::midi_output::POPUP_WIDTH, &ctx);
        let pick = picked.and_then(|i| view.choice_params(t, i));
        let (params, shown) = view.popup_in(popup, &resp, t, &output, true, key_row, moved);
        if let Some(p) = pick.or(params) {
            let _ = app.run("midi.output", p);
        }
        let open_now = shown.is_some() && egui::Popup::is_id_open(&ctx, popup_id);
        v.out_list = shown.filter(|_| open_now).map_or([0.0; 4], r4);
        v.out_list_above = open_now && place.above;
        v.out_key_row = key_row.filter(|_| open_now);
        ctx.data_mut(|d| d.insert_temp(popup_id.with("key_row"), if open_now { key_row } else { None }));
    }

    // Return: a dropdown of the machine's input paths, by their user-set names.
    let b = rows.ret;
    let id = ui.id().with(("ext_return", t.0));
    let inputs: Vec<String> = app.engine.io_map().paths_of(IoDirection::Input).map(|p| p.name.clone()).collect();
    let report = app.external_reports().into_iter().find(|x| x.track == t);
    let ret_missing = report.as_ref().is_some_and(|x| x.state == ExternalState::MissingReturn);
    let ret_text = if e.ret.is_empty() { model::CHOOSE_RETURN.to_string() } else { e.ret.clone() };
    let popup_id = id.with("popup");
    let was_open = !running && egui::Popup::is_id_open(&ctx, popup_id);
    let (mut key_row, moved, picked) = list_keys(&ctx, id, popup_id, inputs.len(), was_open);
    let resp = ui.interact(b.intersect(clip), id, if running { Sense::hover() } else { Sense::click() });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, !running, "Return"));
    let open = !running && egui::Popup::is_id_open(&ctx, popup_id) != resp.clicked() && picked.is_none();
    let face = Face { text: &ret_text, placeholder: e.ret.is_empty(), error: ret_missing, available: !running };
    paint_dropdown(&ctx, pc, b, &face, resp.hovered(), open);
    c.external_return = r4(b);
    (v.ret_text, v.ret_error, v.ret_id) = (ret_text.clone(), ret_missing, Some(id));
    if let Some(i) = picked
        && let Some(name) = inputs.get(i)
    {
        change = Some(json!({"return": name}));
    }
    if running {
        resp.on_hover_text(model::CANCEL_FIRST);
    } else {
        hold_keys(&ctx, &resp, open);
        if !was_open && resp.clicked() && crate::widgets::value_typing::holds_keyboard(&resp) {
            key_row = inputs.iter().position(|n| n.eq_ignore_ascii_case(&e.ret)).or(Some(0)).filter(|_| !inputs.is_empty());
        }
        let resp = resp.on_hover_text("The input the synth's audio comes back on");
        let width = b.width();
        let (popup, place) = upward(crate::chrome::popup_menu(&resp, true), b, inputs.len().max(1), width, &ctx);
        let shown = popup.width(width).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.set_width(width - 2.0 * (c::POPUP_PADDING + 1.0));
            for (i, name) in inputs.iter().enumerate() {
                let at = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), c::ROW_HEIGHT));
                if key_row == Some(i) {
                    ui.painter().rect_filled(at, c::RADIUS_ROW, TOKENS.button_hover);
                    if moved {
                        ui.scroll_to_rect(at, None);
                    }
                }
                let row = ui.add(crate::chrome::MenuRow::new(name.clone()).checked(e.ret.eq_ignore_ascii_case(name)));
                menu.push(MenuItem::at(ui, name.clone(), format!("return:{name}"), row.rect));
                if row.clicked() {
                    change = Some(json!({"return": name}));
                    ui.close();
                }
            }
            if inputs.is_empty() {
                crate::chrome::menu_note(ui, "This device has no input paths (Audio Devices \u{203a} I/O paths)");
            }
        });
        let open_now = shown.is_some() && egui::Popup::is_id_open(&ctx, popup_id);
        v.ret_list = shown.filter(|_| open_now).map_or([0.0; 4], |s| r4(s.response.rect));
        v.ret_list_above = open_now && place.above;
        v.ret_key_row = key_row.filter(|_| open_now);
        ctx.data_mut(|d| d.insert_temp(popup_id.with("key_row"), if open_now { key_row } else { None }));
    }

    // What the device plays with: the state line (also the status bar's words and the hover's)
    // and the status row's model.
    let live = app.external_live();
    let port = match &output {
        MidiOutput::Internal => Some(String::new()),
        out if view.missing(t, out) => Some(view.port_label(out)),
        _ => None,
    };
    let timing = app.timing();
    let (state, stale) = crate::external_instrument::state_line(report.as_ref(), live, port.as_deref(), rate, app.device_buffer(), timing);
    let elsewhere = match (report.as_ref(), &output) {
        (Some(r), MidiOutput::External { port: p, .. })
            if r.state == ExternalState::Unmeasured && live && app.engine.io_map().external_latency_elsewhere(p, &r.ret) =>
        {
            let io = app.engine.io_map();
            let named = io.external_latency.iter().any(|m| m.chain_is(p, &r.ret) && !m.input_device.is_empty());
            let this_input = io.external_latency.iter().any(|m| m.chain_is(p, &r.ret) && io.returns_through(&m.input_device));
            Some(if this_input {
                crate::external_instrument::MEASURE_AGAIN_PORTS
            } else if named {
                crate::external_instrument::MEASURE_AGAIN_INPUT
            } else {
                crate::external_instrument::MEASURE_AGAIN_UNKNOWN
            })
        }
        _ => None,
    };
    let ready = report.as_ref().is_some_and(|x| x.state == ExternalState::Ready) && port.is_none() && live;
    let frames = report.as_ref().and_then(|x| {
        let f = x.latency?;
        Some(if timing.alignment == transit_model::Alignment::Valid { x.aligned_latency.unwrap_or(f) } else { f })
    });

    // Latency: the figure in use, typed to set it by hand, emptied to go back to the measured one.
    let figure = model::figure(e.manual_ms(), frames, rate, ready && elsewhere.is_none());
    (v.figure, v.in_force) = (figure.text.clone(), figure.in_force);
    latency_field(app, ui, pc, lane, t, e, rows.latency, &figure, running, &mut change);
    c.external_latency = r4(rows.latency);

    // Measure beside it.
    let set = matches!(output, MidiOutput::External { .. }) && !e.ret.is_empty();
    let outcome = app.external_measure.outcome.as_ref().filter(|o| o.track == t).cloned();
    measure_button(app, ui, pc, clip, t, rows.measure, set, frames.is_some() || outcome.is_some(), c);

    // The status row.
    let progress = if running { app.external_measure_progress() } else { None };
    let kept = kept_measurement(app, t, rate);
    let pending = outcome.as_ref().filter(|o| !o.stored);
    // Every status that holds; the row shows the highest (`model::rank`): a past attempt's outcome
    // never hides a warning about the present.
    let mut holding = Vec::with_capacity(6);
    if running {
        holding.push(Status::Measuring {
            note: progress.map_or(0, |p| p.note),
            of: progress.map_or(transit_playback::external_probe::NOTES as u32, |p| p.of),
        });
    }
    if !live {
        holding.push(Status::NoDevice);
    }
    match &port {
        Some(p) if p.is_empty() => holding.push(Status::NoPortChosen),
        Some(p) => holding.push(Status::PortMissing(p)),
        None => {}
    }
    if let Some(o) = pending {
        holding.push(Status::Outcome { short: &o.short, text: &o.text, error: o.error, keep: o.keep.is_some() });
    }
    holding.push(match &report {
        Some(r) => match r.state {
            ExternalState::NoReturn | ExternalState::NoPort => Status::NoReturn,
            ExternalState::MissingReturn => Status::ReturnMissing(&r.ret),
            ExternalState::NoInput => Status::NoDuplex,
            ExternalState::Unmeasured => elsewhere.map_or(Status::Unmeasured, Status::Elsewhere),
            ExternalState::Ready => match (&r.source, frames) {
                (Some(ExternalSource::Manual), Some(f)) => Status::Playing {
                    origin: Origin::Manual {
                        frames: f,
                        kept: kept.as_ref().map(|(f, m)| (*f, m)),
                        timing_changed: transit_model::manual_hint(transit_model::hint_alignment(timing.alignment, rate, timing.device_rate))
                            .is_some(),
                    },
                    rate,
                    buffer: app.device_buffer(),
                },
                (Some(ExternalSource::Measured(m)), Some(f)) => Status::Playing {
                    origin: Origin::Measured {
                        frames: f,
                        m,
                        hint: m.hint(timing.device_rate, transit_model::hint_alignment(timing.alignment, rate, timing.device_rate)),
                    },
                    rate,
                    buffer: app.device_buffer(),
                },
                (Some(ExternalSource::Stale(m)), _) => Status::Playing { origin: Origin::Stale { m }, rate, buffer: app.device_buffer() },
                _ => Status::Unmeasured,
            },
        },
        None => Status::NoReturn,
    });
    // After the return's own state: a return that is not set or not there is said first.
    holding.extend(crate::audio_devices::input_monitoring::silent_return(app).map(Status::NotMonitored));
    let status = model::pick(holding).unwrap_or(Status::NoReturn);
    let outcome_shown = matches!(status, Status::Outcome { .. });
    let line = model::status(&status);
    let level = progress.map(|p| {
        let db = if p.level > 0.0 { 20.0 * p.level.log10() } else { crate::widgets::fader::FLOOR_DB };
        crate::device_editor::title_bar::meter_fractions(db).0
    });
    v.level = level;
    let act = status_row(&ctx, ui, pc, clip, (rows.status_glyph, rows.status), &line, level, ("ext_status_action", t.0));
    (v.status, v.status_hover) = (line.short.clone(), line.hover.clone());
    (v.status_action, v.status_action_rect) = act.as_ref().map_or((String::new(), [0.0; 4]), |(l, r, _)| (l.clone(), *r));
    v.status_action_id = act.is_some().then(|| ui.id().with(("ext_status_action", t.0)));
    if matches!(line.action, Some(Action::Keep)) {
        c.external_keep = v.status_action_rect;
    }
    c.external_result = r4(rows.status);
    if act.as_ref().is_some_and(|(_, _, clicked)| *clicked) {
        match &line.action {
            Some(Action::Keep) => {
                let _ = app.keep_external_measure(t);
            }
            Some(Action::Use { .. }) => change = Some(json!({"manual_ms": Value::Null})),
            Some(Action::Dismiss) => {
                app.dismiss_external_outcome(t);
            }
            _ => {}
        }
    }
    // The full sentence goes to the status bar when a warning or an error appears. A Measure in
    // between does not count as a change: the warning it ran under is not said again over the
    // Measure's own outcome.
    let said = ui.id().with(("ext_said", t.0));
    if line.severity.is_some() && ctx.data(|d| d.get_temp::<String>(said)).as_deref() != Some(line.hover.as_str()) {
        app.status.set(&line.hover);
    }
    if !running {
        ctx.data_mut(|d| d.insert_temp(said, if line.severity.is_some() { line.hover.clone() } else { String::new() }));
    }

    // Gain on the return: edited locally, one command when the drag or typing ends.
    gain_field(ui, lane, t, e, rows.gain, &mut change);
    c.external_gain = r4(rows.gain);

    // The device line: feedback protection (#99).
    let muted = view.muted_input(t).cloned();
    let echo = (view.self_echo(t) == Some(false)).then(|| view.port_label(&output));
    if let Some(l) = model::device_line(muted.as_ref().map(|m| m.name.as_str()), echo.as_deref()) {
        let act = status_row(&ctx, ui, pc, clip, (rows.line_glyph, rows.line), &l, None, ("ext_line_action", t.0));
        (v.line, v.line_hover) = (l.short.clone(), l.hover.clone());
        (v.line_action, v.line_action_rect) = act.as_ref().map_or((String::new(), [0.0; 4]), |(l, r, _)| (l.clone(), *r));
        if act.is_some_and(|(_, _, clicked)| clicked)
            && let Some(m) = &muted
        {
            m.reenable();
        }
    }
    c.external_status = r4(rows.line);
    c.external_state = outcome.filter(|o| !o.stored && outcome_shown).map_or(state, |o| o.text);
    c.external_stale = stale || elsewhere.is_some();
    c.external_severity = line.severity;
    c.external = Some(v);
    if let Some(change) = change {
        let _ = app.edit_external_instrument(t, change);
    }
}

/// The measured figure kept behind a manual value: the lookup with the manual value cleared, at
/// the session `rate` (frames), when it is a measurement of this chain.
fn kept_measurement(app: &StudioApp, t: TrackId, rate: u32) -> Option<(u32, transit_model::ExternalLatency)> {
    let mut track = app.engine.session().track(t)?.clone();
    track.external_instrument()?.manual_ms()?;
    let mut io = app.engine.io_map().clone();
    io.buffer = app.device_buffer();
    io.device_rate = app.device_rate();
    if let Some(x) = track.instrument.as_mut().and_then(|i| i.external.as_mut()) {
        x.manual_ms = None;
    }
    let found = io.external_latency_of(&track, rate)?;
    match found.source {
        ExternalSource::Measured(m) => Some((found.frames, m)),
        _ => None,
    }
}

/// A row action's type: the button's Sans 500 at 11.
fn small_button_font(ctx: &egui::Context) -> egui::FontId {
    let mut f = c::BUTTON_FONT.font_id(ctx);
    f.size = 11.0;
    f
}

/// A status row (Card status row): the glyph hanging in the label column, the short form from the
/// control column's edge in Sans 400 11 (`text.faint` when neutral, `text` for a warning or an
/// error) on one line with an ellipsis, the whole sentence on hover; the measuring level bar after
/// it; at most one action at the right end. Returns the action's label, rect and whether it was
/// clicked.
#[allow(clippy::too_many_arguments)]
fn status_row(
    ctx: &egui::Context,
    ui: &mut Ui,
    pc: &egui::Painter,
    clip: Rect,
    (glyph, row): (Rect, Rect),
    line: &Line,
    level: Option<f32>,
    salt: (&str, u64),
) -> Option<(String, [f32; 4], bool)> {
    if let Some(sev) = line.severity {
        crate::icons::paint(pc, pos2(glyph.max.x - 6.0, glyph.center().y), sev.icon(), 12.0, sev.glyph());
    }
    let font = tokens::LABEL_CAPTION.font_id(ctx);
    let action = line.action.as_ref().map(|a| {
        let label = a.label();
        let w =
            if *a == Action::Dismiss { row.height() } else { pc.layout_no_wrap(label.clone(), small_button_font(ctx), TOKENS.text).size().x + 20.0 };
        (a, label, Rect::from_min_max(pos2(row.max.x - w, row.min.y), row.max))
    });
    let end = action.as_ref().map_or(row.max.x, |(_, _, b)| b.min.x - 8.0);
    let ink = if line.severity.is_some() { TOKENS.text } else { TOKENS.text_faint };
    let mut job = egui::text::LayoutJob::single_section(line.short.clone(), egui::TextFormat::simple(font, ink));
    let room = match level {
        Some(_) => (end - row.min.x - 6.0 - 24.0).max(0.0),
        None => (end - row.min.x).max(0.0),
    };
    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
    let galley = pc.layout_job(job);
    let text_r = Rect::from_min_size(pos2(row.min.x, row.center().y - galley.size().y / 2.0), galley.size());
    pc.galley(text_r.min, galley, ink);
    if let Some(level) = level {
        let x0 = text_r.max.x + 6.0;
        let bar = Rect::from_min_max(pos2(x0, row.center().y - 2.0), pos2((x0 + 96.0).min(end), row.center().y + 2.0));
        pc.rect_filled(bar, 2.0, TOKENS.line);
        let fill = Rect::from_min_max(bar.min, pos2(bar.min.x + bar.width() * level.clamp(0.0, 1.0), bar.max.y));
        pc.rect_filled(fill, 2.0, TOKENS.meter_ok);
    }
    ui.interact(Rect::from_min_max(row.min, pos2(end, row.max.y)).intersect(clip), ui.id().with((salt.0, "text", salt.1)), Sense::hover())
        .on_hover_text(&line.hover);
    let (a, label, b) = action?;
    let resp = ui.interact(b.intersect(clip), ui.id().with(salt), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
    if *a == Action::Dismiss {
        // Card status row › Dismiss: the Remove glyph, no face; a ring while it has the keyboard.
        if crate::widgets::value_typing::holds_keyboard(&resp) {
            pc.rect_stroke(b, c::RADIUS_CONTROL, Stroke::new(c::FOCUS_RING_WIDTH, TOKENS.signal), StrokeKind::Inside);
        }
        crate::icons::paint(pc, b.center(), Icon::Remove, 12.0, if resp.hovered() { TOKENS.text } else { TOKENS.text_dim });
    } else {
        paint_button(pc, b, &label, small_button_font(ctx), &resp, true);
    }
    let clicked = resp.on_hover_text(a.hover()).clicked();
    Some((label, r4(b), clicked))
}

/// The Latency value field (Fields and controls › Text field at 22, Figure in force): the figure
/// in use in Mono 500 11, right-aligned 8 from the edge before its unit (Sans 400 11
/// `text.faint`), `text` in force and `text.faint` not; typing sets a manual value, an empty field
/// clears it; unavailable while a Measure runs.
#[allow(clippy::too_many_arguments)]
fn latency_field(
    app: &mut StudioApp,
    ui: &mut Ui,
    pc: &egui::Painter,
    lane: Rect,
    t: TrackId,
    e: &ExternalInstrument,
    field: Rect,
    figure: &model::Figure,
    held: bool,
    change: &mut Option<Value>,
) {
    let ctx = ui.ctx().clone();
    let id = latency_draft_id(ui, t);
    // Wholly outside the Devices lane the field is not drawn (it loses the focus) and its draft is
    // discarded (`devices_row::outside_lane`); it is drawn in a child with its own id.
    if crate::devices_row::outside_lane(field, lane) {
        ui.data_mut(|d| d.remove::<String>(id));
        return;
    }
    let edit_id = id.with("edit");
    let focused = ctx.memory(|m| m.has_focus(edit_id));
    let error = ctx.data(|d| d.get_temp::<bool>(id.with("error"))).unwrap_or(false);
    let hovered = ui.rect_contains_pointer(field);
    let (fill, edge) = if held { (TOKENS.toggle_unavailable_fill, TOKENS.line_inset) } else { (TOKENS.surface_inset, TOKENS.line) };
    pc.rect_filled(field, c::RADIUS_CONTROL, fill);
    if error && !held {
        pc.rect_stroke(field, c::RADIUS_CONTROL, Stroke::new(c::FOCUS_RING_WIDTH, TOKENS.meter_hot), StrokeKind::Inside);
    } else if focused {
        pc.rect_stroke(field, c::RADIUS_CONTROL, Stroke::new(c::FOCUS_RING_WIDTH, TOKENS.signal), StrokeKind::Inside);
    } else {
        pc.rect_stroke(field, c::RADIUS_CONTROL, Stroke::new(1.0, if hovered && !held { TOKENS.line_strong } else { edge }), StrokeKind::Inside);
    }
    let unit_font = tokens::LABEL_CAPTION.font_id(&ctx);
    let unit = pc.layout_no_wrap("ms".into(), unit_font, if held { TOKENS.ink_arrow } else { TOKENS.text_faint });
    let unit_x = field.max.x - 8.0 - unit.size().x;
    if !focused {
        pc.galley(pos2(unit_x, field.center().y - unit.size().y / 2.0), unit, TOKENS.text_faint);
    }
    let ink = if held {
        TOKENS.ink_arrow
    } else if figure.in_force || focused {
        TOKENS.text
    } else {
        TOKENS.text_faint
    };
    // The text edit covers the whole field; its right margin keeps the unit's room.
    let right = if focused { 8.0 } else { field.max.x - unit_x + 4.0 };
    let mut fu = crate::devices_row::widget_ui(ui, id.with("field"), field);
    let opening = figure.text.clone();
    let mut text = fu.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| opening.clone());
    let font = tokens::VALUE.font_id(&ctx);
    let edit = egui::TextEdit::singleline(&mut text)
        .id(edit_id)
        .font(font)
        .text_color(ink)
        .frame(egui::Frame::NONE)
        .margin(egui::Margin { left: 8, right: right.round() as i8, top: 0, bottom: 0 })
        .horizontal_align(egui::Align::Max)
        .vertical_align(egui::Align::Center)
        .interactive(!held);
    let l = fu.put(field, edit);
    // A click anywhere on the field opens it with its whole text selected, so typing replaces the
    // figure.
    if l.gained_focus() {
        let n = fu.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| opening.clone()).chars().count();
        let mut st = egui::text_edit::TextEditState::load(&ctx, edit_id).unwrap_or_default();
        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
        st.store(&ctx, edit_id);
    }
    if l.changed() {
        fu.data_mut(|d| d.insert_temp(id, text));
        ctx.data_mut(|d| d.remove::<bool>(id.with("error")));
    }
    if l.lost_focus()
        && let Some(text) = fu.data_mut(|d| d.remove_temp::<String>(id))
        && text.trim() != opening
    {
        match crate::external_instrument::parse_manual(&text) {
            Some(v) if v.as_f64().map(|x| x as f32) != e.manual_ms() => *change = Some(json!({"manual_ms": v})),
            Some(_) => {}
            None => {
                ctx.data_mut(|d| d.insert_temp(id.with("error"), true));
                app.status.set(format!("Latency must be a number of ms in 0..{MAX_EXTERNAL_LATENCY_MS}, or empty"));
            }
        }
    }
    if held {
        l.on_hover_text(model::CANCEL_FIRST);
    } else {
        let exact = e.manual_ms().map(crate::fine::exact_text).filter(|x| *x != figure.text);
        l.on_hover_text(exact.map_or_else(|| model::LATENCY_TIP.to_string(), |x| format!("{x} ms\n{}", model::LATENCY_TIP)));
    }
}

/// The Gain value field: the drag value in the field's look, one command when the drag or the
/// typing ends.
fn gain_field(ui: &mut Ui, lane: Rect, t: TrackId, e: &ExternalInstrument, field: Rect, change: &mut Option<Value>) {
    let id = gain_draft_id(ui, t);
    // Wholly outside the Devices lane the field is not drawn and the draft is discarded; its own
    // child id keeps its focus, text and drag when a field or card before it is skipped.
    if crate::devices_row::outside_lane(field, lane) {
        ui.data_mut(|d| d.remove::<f32>(id));
        return;
    }
    let mut fu = crate::devices_row::widget_ui(ui, id.with("field"), field);
    let mut gain = fu.data(|d| d.get_temp::<f32>(id)).unwrap_or_else(|| e.gain_db());
    // The exact gain when it fits the field, else tenths (the maintainer's decision, 2026-12-10);
    // the rounded text it opened on reads as the gain it stands for, so leaving it writes nothing.
    let held = gain;
    let style = egui::TextStyle::resolve(&fu.style().drag_value_text_style, fu.style());
    let room = field.width() - 2.0 * fu.spacing().button_padding.x;
    let exact = format!("{} dB", crate::external_instrument::gain_text(f64::from(held)));
    let rounded = crate::widgets::value_typing::opening(ui.ctx(), exact, &format!("{held:.1} dB"), style, room).exact.map(|_| format!("{held:.1}"));
    let exact_tip = rounded.is_some();
    let shown = rounded.clone();
    let g = crate::chrome::field(&mut fu, |fu| {
        fu.put(
            field,
            egui::DragValue::new(&mut gain)
                .range(EXTERNAL_GAIN_DB.0..=EXTERNAL_GAIN_DB.1)
                .speed(0.1)
                .fixed_decimals(1)
                .custom_formatter(move |v, _| match &shown {
                    Some(r) if v as f32 == held => r.clone(),
                    _ => crate::external_instrument::gain_text(v),
                })
                .custom_parser(move |s| {
                    let s = s.trim();
                    if rounded.as_deref() == Some(s) { Some(f64::from(held)) } else { s.replace('\u{2212}', "-").parse().ok() }
                })
                .suffix(" dB"),
        )
    });
    if g.changed() {
        fu.data_mut(|d| d.insert_temp(id, gain));
    }
    if (g.drag_stopped() || g.lost_focus()) && fu.data(|d| d.get_temp::<f32>(id)).is_some() {
        fu.data_mut(|d| d.remove::<f32>(id));
        if (gain - e.gain_db()).abs() > f32::EPSILON {
            *change = Some(json!({"gain_db": gain}));
        }
    }
    let help = "Gain on the return, before the inserts";
    g.on_hover_text(if exact_tip { format!("{} dB\n{help}", crate::external_instrument::gain_text(f64::from(held))) } else { help.to_string() });
}

/// Measure, Measure again, or Cancel while it runs, 112 wide (its widest label), the button on a
/// raised card; unavailable with the reason on hover while it cannot run.
#[allow(clippy::too_many_arguments)]
fn measure_button(app: &mut StudioApp, ui: &mut Ui, pc: &egui::Painter, clip: Rect, t: TrackId, b: Rect, set: bool, again: bool, c: &mut DeviceCard) {
    let ctx = ui.ctx().clone();
    let font = c::BUTTON_FONT.font_id(&ctx);
    let running = app.external_measure.running.as_ref().is_some_and(|r| r.track == t);
    c.external_measure = r4(b);
    if running {
        let resp = ui.interact(b.intersect(clip), ui.id().with(("ext_cancel", t.0)), Sense::click());
        paint_button(pc, b, "Cancel", font, &resp, true);
        c.external_measure_text = app.external_measure_progress().map(crate::external_measure::progress_text).unwrap_or_default();
        if resp.on_hover_text("Stop measuring: the note is released and nothing is stored").clicked() {
            app.cancel_external_measure(crate::external_measure::CANCELLED);
        }
        return;
    }
    let blocked = if set { app.external_measure_blocker(t) } else { Some(CHOOSE_FIRST.to_string()) };
    app.note_external_measure_blocker(t, blocked.as_deref());
    let label = model::measure_label(false, again);
    let resp = ui.interact(b.intersect(clip), ui.id().with(("ext_measure", t.0)), Sense::click());
    paint_button(pc, b, label, font, &resp, blocked.is_none());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, blocked.is_none(), label));
    let resp = resp.on_hover_text(blocked.clone().unwrap_or_else(|| model::MEASURE_TIP.into()));
    c.external_measure_text = label.into();
    c.external_measure_blocked = blocked.clone().unwrap_or_default();
    if resp.clicked() {
        match blocked {
            Some(why) => app.status.set(why),
            None => {
                if let Err(why) = app.start_external_measure(t) {
                    app.status.set(why);
                }
            }
        }
    }
}
