//! The External Instrument in the device chain (ADR 0020): picked from the instrument menu, it is
//! the instrument card of a track that plays a hardware synth. The card chooses the return input
//! path, its gain and the latency set by hand, measures the latency (slice 2,
//! [`crate::external_measure`]), and its bottom line says what the device is doing and where its
//! latency comes from (decisions 4 and 7). The MIDI port and channel stay on the mixer strip's Out
//! button (#61). Every change is one `instrument.external` command, one undo step.

use crate::StudioApp;
use crate::mixer::{DeviceCard, MenuItem};
use crate::theme::TOKENS;
use egui::{Align2, FontId, Rect, Sense, Ui, pos2, vec2};
use serde_json::{Value, json};
use transit_mix::{ExternalReport, ExternalState};
use transit_model::{EXTERNAL_GAIN_DB, ExternalInstrument, IoDirection, MAX_EXTERNAL_LATENCY_MS, MidiOutput, TrackId};

/// What the instrument menu's entry reads.
pub const MENU_LABEL: &str = "External Instrument";

/// What the device card's state line says for `report` (the plan's view of the device),
/// `live` (an audio device is open), and `port` (`None`: a port is chosen and present; else its
/// label when missing, or an empty string when none is chosen), and whether it is a warning (a
/// measurement of another rate or buffer in use). `rate` converts frames to ms and `buffer` is
/// the open device's, against which a measurement is "measure again"; `timing` the rate the device
/// runs at and the input's alignment, against which a measurement is "measure again at this rate"
/// or "timing changed" (#709). While the term is in force the line shows the term figure.
#[must_use]
pub fn state_line(
    report: Option<&ExternalReport>,
    live: bool,
    port: Option<&str>,
    rate: u32,
    buffer: Option<u32>,
    timing: crate::hardware_ui::Timing,
) -> (String, bool) {
    if !live {
        return ("No audio device".into(), false);
    }
    if let Some(r) = report
        && r.state == ExternalState::Ready
        && port.is_none()
        && let (Some(frames), Some(source)) = (r.latency, r.source.as_ref())
    {
        let frames = if timing.alignment == transit_model::Alignment::Valid { r.aligned_latency.unwrap_or(frames) } else { frames };
        return crate::external_measure::latency_text(frames, source, rate, buffer, timing);
    }
    (plain_state(report, port, rate), false)
}

/// The card's state when the chain was measured only through another input than the one open
/// (or one whose identity is not established): the figure is not used.
pub const MEASURE_AGAIN_INPUT: &str = "Measure again: measured through another input";
/// The same when the figure was stored before inputs were recorded (its input is unknown).
pub const MEASURE_AGAIN_UNKNOWN: &str = "Measure again: measured through an unknown input";
/// The same, measured through this JACK virtual input over other ports than it has now.
pub const MEASURE_AGAIN_PORTS: &str = "Measure again: measured through other ports of this input";

fn plain_state(report: Option<&ExternalReport>, port: Option<&str>, rate: u32) -> String {
    match port {
        Some("") => return "No MIDI port: choose one on the Out button".into(),
        Some(name) => return format!("{name} missing: notes are not sent"),
        None => {}
    }
    let Some(r) = report else { return String::new() };
    match r.state {
        ExternalState::NoReturn => "Choose the return input".into(),
        ExternalState::MissingReturn => format!("Return {} is not on this interface", r.ret),
        // The input opens whenever a return path is set, so this is a device with no input, a failed open or one still in flight.
        ExternalState::NoInput => "No audio input open: needs a duplex device".into(),
        ExternalState::Unmeasured => "Not measured: notes sound late by the round trip".into(),
        // The port state comes from the output thread, not the plan.
        ExternalState::NoPort => "No MIDI port: choose one on the Out button".into(),
        ExternalState::Ready => r.latency.map_or_else(String::new, |f| format!("Manual: {:.1} ms", crate::hardware_ui::ms(f, rate))),
    }
}

/// The text of the manual latency field for `e`: the value in ms, written exactly (`12.34`, where
/// one decimal would read `12.3`), empty when unset (#778).
#[must_use]
pub fn manual_text(e: &ExternalInstrument) -> String {
    e.manual_ms().map_or_else(String::new, crate::fine::exact_text)
}

/// The text of the Gain field for a gain of `db` (the drag value's own `f64`, which holds the
/// stored `f32`): written exactly (`-12.34`, where the field's one decimal would read `-12.3` and
/// write that back when the field was left without typing) (#778).
#[must_use]
pub fn gain_text(db: f64) -> String {
    crate::fine::exact_text(db as f32)
}

/// The `manual_ms` a typed field means: empty clears it, a number in range sets it; `None` for text
/// that is neither (nothing is sent).
#[must_use]
pub fn parse_manual(text: &str) -> Option<Value> {
    let t = text.trim().trim_end_matches("ms").trim();
    if t.is_empty() {
        return Some(Value::Null);
    }
    t.parse::<f32>().ok().filter(|ms| ms.is_finite() && (0.0..=MAX_EXTERNAL_LATENCY_MS).contains(ms)).map(|ms| json!(ms))
}

impl StudioApp {
    /// Every External Instrument of the session as this machine and device see it, with the ports
    /// the MIDI output thread reports missing.
    pub fn external_reports(&self) -> Vec<ExternalReport> {
        // The table as the plan reads it: with the buffer the open device runs, which picks the
        // measurement of this key (ADR 0020 decision 5).
        let mut io = self.engine.io_map().clone();
        io.buffer = self.device_buffer();
        // And the rate the device runs at: a figure with term provenance gets its running term.
        io.device_rate = self.device_rate();
        #[cfg(test)]
        let duplex = self.external_measure.fake.is_some() || self.player.as_ref().is_some_and(|p| p.duplex());
        #[cfg(not(test))]
        let duplex = self.player.as_ref().is_some_and(|p| p.duplex());
        let view = crate::midi_output::OutputView::read(self.player.as_ref());
        let s = self.engine.session();
        let missing: Vec<TrackId> = s.tracks.iter().filter(|t| view.missing(t.id, &t.midi_output)).map(|t| t.id).collect();
        transit_mix::external_report(s, &io, io.inputs, duplex, s.sample_rate.hz(), &missing)
    }

    /// Put an External Instrument in `t`'s instrument slot, returning on the machine's first input
    /// path. The port and channel the track already sends to stay.
    pub fn set_external_instrument(&mut self, t: TrackId) -> Result<Value, String> {
        if self.engine.session().track(t).is_some_and(|tr| tr.external_instrument().is_some()) {
            return Ok(json!({"unchanged": true}));
        }
        let key = (t, transit_mix::INSTRUMENT_SLOT);
        if let Some(p) = &self.player {
            self.player_requests.result(&mut self.status, p.close_editor(key.0, key.1)).ok_or_else(|| self.status.last_text())?;
        }
        self.ui.plugin_windows.retain(|k| *k != key);
        self.editors.retain(|e| e.key != key);
        let ret = self.engine.io_map().paths_of(IoDirection::Input).next().map(|p| p.name.clone()).unwrap_or_default();
        let r = self.run("instrument.external", json!({"track": t.0, "return": ret}));
        if r.is_ok() {
            self.reveal_device(t, crate::devices_row::Reveal::Instrument);
        }
        r
    }

    /// Change one or more of the device's fields (`return`, `gain_db`, `manual_ms`).
    pub fn edit_external_instrument(&mut self, t: TrackId, mut change: Value) -> Result<Value, String> {
        change["track"] = json!(t.0);
        self.run("instrument.external", change)
    }
}

/// Where the card keeps its Latency draft (the text typed, not yet applied), under the Devices
/// row's Ui `ui`.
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

/// The card's width and height: it asks for the rows below and never less than the width at which
/// the Latency field and the Measure button sit side by side (the Devices row follows the tallest
/// card, issue #96).
pub(crate) const CARD_W: f32 = 272.0;
pub(crate) const CARD_H: f32 = 171.0;
/// The tooltip of Measure while the port or the return is not chosen.
pub(crate) const CHOOSE_FIRST: &str = "Choose a MIDI Out port and a Return first";

/// Where each widget of the card sits: Out, Return, Latency (label, field, Measure), the result
/// line under it (with Keep at its right end), Gain and the status row last. No two overlap, at
/// any card width from [`CARD_W`] up.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Rows {
    pub out: Rect,
    pub ret: Rect,
    pub latency_label: Rect,
    pub latency: Rect,
    pub measure: Rect,
    pub result: Rect,
    pub keep: Rect,
    pub gain_label: Rect,
    pub gain: Rect,
    pub status: Rect,
}

impl Rows {
    /// The rows of the card in `r`, whose title ends at `top`.
    pub(crate) fn of(r: Rect, top: f32) -> Self {
        const LABEL: f32 = 48.0;
        const MEASURE: f32 = 100.0;
        const KEEP: f32 = 44.0;
        let (x0, x1) = (r.min.x + 8.0, r.max.x - 8.0);
        let y = |dy: f32, h: f32| (top + 3.0 + dy, top + 3.0 + dy + h);
        let band = |(y0, y1): (f32, f32), a: f32, b: f32| Rect::from_min_max(pos2(a, y0), pos2(b, y1));
        let (lat, res, gain) = (y(40.0, 18.0), y(60.0, 14.0), y(78.0, 18.0));
        Self {
            out: band(y(0.0, 18.0), x0, x1),
            ret: band(y(20.0, 18.0), x0, x1),
            latency_label: band(lat, x0, x0 + LABEL),
            latency: band(lat, x0 + LABEL, x1 - MEASURE - 4.0),
            measure: band(lat, x1 - MEASURE, x1),
            result: band(res, x0, x1 - KEEP - 4.0),
            keep: band(res, x1 - KEEP, x1),
            gain_label: band(gain, x0, x0 + LABEL),
            gain: band(gain, x0 + LABEL, x1),
            status: band(y(100.0, 40.0), x0, x1),
        }
    }

    #[cfg(test)]
    pub(crate) fn all(&self) -> [Rect; 10] {
        [self.out, self.ret, self.latency_label, self.latency, self.measure, self.result, self.keep, self.gain_label, self.gain, self.status]
    }
}

/// The body of an External Instrument's card under its title (rows in [`Rows`]): the MIDI Out
/// selector, the return dropdown, the latency field with Measure, the result line, the gain, and
/// the status row (a refusal or a notice; nothing else is ever drawn there).
#[allow(clippy::too_many_arguments)]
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
    let rows = Rows::of(r, top);
    let font = FontId::proportional(10.5);
    let mut change: Option<Value> = None;
    let s = app.engine.session_arc();
    let output = s.track(t).map_or(MidiOutput::Internal, |x| x.midi_output.clone());
    let view = crate::midi_output::OutputView::read(app.player.as_ref());
    let say = |text: &str, rect: Rect, color: egui::Color32| {
        pc.with_clip_rect(rect.intersect(clip)).text(pos2(rect.min.x, rect.center().y), Align2::LEFT_CENTER, text, font.clone(), color);
    };
    // Out: the track's MIDI port and channel, the same setting and the same popup as the chip on
    // its header (`arrange::midi_output_chip`).
    let rb = rows.out;
    let resp = ui.interact(rb.intersect(clip), ui.id().with(("ext_out", t.0)), Sense::click());
    pc.rect_filled(rb, crate::theme::RADIUS, if resp.hovered() { TOKENS.button_hover } else { TOKENS.button });
    let chip = view.header_chip(t, &output);
    let label = match &chip {
        Some(chip) => format!("Out: {}", chip.text),
        None => "Out: None".to_string(),
    };
    let ink = if chip.as_ref().is_some_and(|c| c.missing) { TOKENS.record } else { TOKENS.text };
    pc.with_clip_rect(rb.shrink2(vec2(6.0, 0.0)).intersect(clip)).text(
        pos2(rb.min.x + 6.0, rb.center().y),
        Align2::LEFT_CENTER,
        &label,
        font.clone(),
        ink,
    );
    crate::icons::paint(pc, pos2(rb.max.x - 10.0, rb.center().y), crate::icons::Icon::ChevronDown, 12.0, TOKENS.text_dim);
    c.external_out = crate::arrange::r4(rb);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, true, "MIDI output"));
    if let Some(params) = view.popup(&resp, t, &output, true) {
        let _ = app.run("midi.output", params);
    }
    // Return: a dropdown of the machine's input paths.
    let rb = rows.ret;
    let resp = ui.interact(rb.intersect(clip), ui.id().with(("ext_return", t.0)), Sense::click());
    pc.rect_filled(rb, crate::theme::RADIUS, if resp.hovered() { TOKENS.button_hover } else { TOKENS.button });
    let label = if e.ret.is_empty() { "Return: None".to_string() } else { format!("Return: {}", e.ret) };
    pc.with_clip_rect(rb.shrink2(vec2(6.0, 0.0)).intersect(clip)).text(
        pos2(rb.min.x + 6.0, rb.center().y),
        Align2::LEFT_CENTER,
        &label,
        font.clone(),
        TOKENS.text,
    );
    crate::icons::paint(pc, pos2(rb.max.x - 10.0, rb.center().y), crate::icons::Icon::ChevronDown, 12.0, TOKENS.text_dim);
    c.external_return = crate::arrange::r4(rb);
    let resp = resp.on_hover_text("The input the synth's audio comes back on");
    let inputs: Vec<String> = app.engine.io_map().paths_of(IoDirection::Input).map(|p| p.name.clone()).collect();
    crate::chrome_pick::dropdown(&resp).width(180.0).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        for name in &inputs {
            let b = crate::menus::check_button(ui, e.ret.eq_ignore_ascii_case(name), name);
            menu.push(MenuItem::at(ui, name.clone(), format!("return:{name}"), b.rect));
            if b.clicked() {
                change = Some(json!({"return": name}));
                ui.close();
            }
        }
        if inputs.is_empty() {
            ui.weak("This device has no input paths (Audio Devices \u{203a} I/O paths)");
        }
    });
    // Latency set by hand, in ms; empty clears it. Measure sits beside it.
    say("Latency", rows.latency_label, TOKENS.text_dim);
    let field = rows.latency;
    let id = latency_draft_id(ui, t);
    // Wholly outside the Devices lane (by scrolling or a narrower window) the field is not drawn
    // (it loses the focus) and its draft is discarded (`devices_row::outside_lane`); it is drawn in a child with its own id, so its id
    // never depends on what was drawn before it.
    if crate::devices_row::outside_lane(field, lane) {
        ui.data_mut(|d| d.remove::<String>(id));
    } else {
        let mut fu = crate::devices_row::widget_ui(ui, id.with("field"), field);
        // The exact value when it fits the field (less its 4-point margins), else tenths of a ms
        // (the maintainer's decision, 2026-12-10); with no draft nothing is written on leaving.
        let rounded = e.manual_ms().map_or_else(String::new, |ms| format!("{ms:.1}"));
        let o = crate::widgets::value_typing::opening(ui.ctx(), manual_text(e), &rounded, font.clone(), field.width() - 8.0);
        let mut text = fu.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| o.text.clone());
        let l = fu.put(
            field,
            egui::TextEdit::singleline(&mut text)
                .id(id.with("edit"))
                .hint_text("Set manually\u{2026} ms")
                .font(font.clone())
                .margin(egui::vec2(4.0, 2.0)),
        );
        if l.changed() {
            fu.data_mut(|d| d.insert_temp(id, text));
        }
        if l.lost_focus()
            && let Some(text) = fu.data_mut(|d| d.remove_temp::<String>(id))
        {
            match parse_manual(&text) {
                Some(v) if v.as_f64().map(|x| x as f32) != e.manual_ms() => change = Some(json!({"manual_ms": v})),
                Some(_) => {}
                None => app.status.set(format!("Latency must be a number of ms in 0..{MAX_EXTERNAL_LATENCY_MS}, or empty")),
            }
        }
        let help = "The synth's latency in ms: from the note to its sound on the return. Notes are not sent early; the rest of the mix waits.";
        l.on_hover_text(o.exact.map_or_else(|| help.to_string(), |x| format!("{x} ms\n{help}")));
    }
    c.external_latency = crate::arrange::r4(field);
    let set = matches!(output, MidiOutput::External { .. }) && !e.ret.is_empty();
    measure_button(app, ui, pc, clip, t, &rows, &font, set, c);
    // Gain on the return: edited locally, one command when the drag or typing ends.
    say("Gain", rows.gain_label, TOKENS.text_dim);
    let field = rows.gain;
    let id = gain_draft_id(ui, t);
    // The value being dragged or typed is a draft, one command when the drag or the typing ends.
    // Wholly outside the Devices lane (by scrolling or a narrower window) the field is not drawn
    // and the draft is discarded; its own
    // child id keeps its focus, text and drag when a field or card before it is skipped.
    if crate::devices_row::outside_lane(field, lane) {
        ui.data_mut(|d| d.remove::<f32>(id));
    } else {
        let mut fu = crate::devices_row::widget_ui(ui, id.with("field"), field);
        let mut gain = fu.data(|d| d.get_temp::<f32>(id)).unwrap_or_else(|| e.gain_db());
        // The exact gain when it fits the field, else tenths (the maintainer's decision,
        // 2026-12-10). The drag value writes back the text it holds when it loses the keyboard,
        // so the rounded text it opened on reads as the gain it stands for: leaving it writes
        // nothing.
        let held = gain;
        let style = egui::TextStyle::resolve(&fu.style().drag_value_text_style, fu.style());
        let room = field.width() - 2.0 * fu.spacing().button_padding.x;
        let exact = format!("{} dB", gain_text(f64::from(held)));
        let rounded =
            crate::widgets::value_typing::opening(ui.ctx(), exact, &format!("{held:.1} dB"), style, room).exact.map(|_| format!("{held:.1}"));
        let exact_tip = rounded.is_some();
        let shown = rounded.clone();
        let g = fu.put(
            field,
            egui::DragValue::new(&mut gain)
                .range(EXTERNAL_GAIN_DB.0..=EXTERNAL_GAIN_DB.1)
                .speed(0.1)
                .fixed_decimals(1)
                .custom_formatter(move |v, _| match &shown {
                    Some(r) if v as f32 == held => r.clone(),
                    _ => gain_text(v),
                })
                .custom_parser(move |s| {
                    let s = s.trim();
                    if rounded.as_deref() == Some(s) { Some(f64::from(held)) } else { s.replace('\u{2212}', "-").parse().ok() }
                })
                .suffix(" dB"),
        );
        if g.changed() {
            fu.data_mut(|d| d.insert_temp(id, gain));
        }
        if (g.drag_stopped() || g.lost_focus()) && fu.data(|d| d.get_temp::<f32>(id)).is_some() {
            fu.data_mut(|d| d.remove::<f32>(id));
            if (gain - e.gain_db()).abs() > f32::EPSILON {
                change = Some(json!({"gain_db": gain}));
            }
        }
        let help = "Gain on the return, before the inserts";
        g.on_hover_text(if exact_tip {
            format!(
                "{} dB
{help}",
                gain_text(f64::from(held))
            )
        } else {
            help.to_string()
        });
    }
    c.external_gain = crate::arrange::r4(field);
    // The state: a result line under Latency, or a refusal or notice in the status row.
    let live = app.external_live();
    let port = match &output {
        MidiOutput::Internal => Some(String::new()),
        out if view.missing(t, out) => Some(view.port_label(out)),
        _ => None,
    };
    let report = app.external_reports().into_iter().find(|x| x.track == t);
    let (mut state, mut stale) = state_line(report.as_ref(), live, port.as_deref(), s.sample_rate.hz(), app.device_buffer(), app.timing());
    // A figure measured through another input is not used (ADR 0015, amendment for #431, rule 13).
    if let (Some(r), MidiOutput::External { port: p, .. }) = (report.as_ref(), &output)
        && r.state == ExternalState::Unmeasured
        && live
        && app.engine.io_map().external_latency_elsewhere(p, &r.ret)
    {
        let io = app.engine.io_map();
        let named = io.external_latency.iter().any(|m| m.chain_is(p, &r.ret) && !m.input_device.is_empty());
        // Through this input, over other ports of a JACK virtual device (amendment for #431, rule 13).
        let this_input = io.external_latency.iter().any(|m| m.chain_is(p, &r.ret) && io.returns_through(&m.input_device));
        let text = if this_input {
            MEASURE_AGAIN_PORTS
        } else if named {
            MEASURE_AGAIN_INPUT
        } else {
            MEASURE_AGAIN_UNKNOWN
        };
        (state, stale) = (text.to_string(), true);
    }
    let ok = report.as_ref().is_some_and(|x| x.state == ExternalState::Ready) && port.is_none() && live;
    // A refusal or a result waiting for Keep is said where the state is, until the next Measure.
    let said = app.external_measure.outcome.as_ref().filter(|o| o.track == t && !o.stored).map(|o| o.text.clone());
    let running = app.external_measure.running.as_ref().is_some_and(|x| x.track == t);
    // A result waiting for Keep and a measurement of another rate or buffer are warnings; a
    // refusal or a failed measurement is an error (#326: `text`, and a triangle that is
    // `meter.hot` for an error).
    let keep_pending = app.external_measure.outcome.as_ref().is_some_and(|o| o.track == t && o.keep.is_some());
    let severity = match &said {
        Some(_) if keep_pending => Some(crate::chrome::Severity::Warning),
        Some(_) => Some(crate::chrome::Severity::Error),
        None if stale => Some(crate::chrome::Severity::Warning),
        None => None,
    };
    let (line, ink) = match &said {
        Some(text) => (text.clone(), TOKENS.text),
        None if stale => (state.clone(), TOKENS.text),
        None => (state.clone(), if ok { TOKENS.text } else { TOKENS.text_dim }),
    };
    // Where the latency comes from (manual or measured) is the result; the rest is status.
    let is_result = said.is_none() && ok;
    let result = if running {
        c.external_measure_text.clone()
    } else if is_result {
        line.clone()
    } else {
        String::new()
    };
    c.external_result = crate::arrange::r4(rows.result);
    match severity.filter(|_| !running && !result.is_empty()) {
        Some(sev) => {
            crate::chrome::status_text(&pc.with_clip_rect(rows.result.intersect(clip)), rows.result.left_center(), &result, font.clone(), sev);
        }
        None => say(&result, rows.result, if running { TOKENS.text } else { ink }),
    }
    if !running && app.external_measure.outcome.as_ref().is_some_and(|o| o.track == t && o.keep.is_some()) {
        let resp = ui.interact(rows.keep.intersect(clip), ui.id().with(("ext_keep", t.0)), Sense::click());
        pc.rect_filled(rows.keep, crate::theme::RADIUS, if resp.hovered() { TOKENS.button_hover } else { TOKENS.button });
        pc.with_clip_rect(rows.keep.intersect(clip)).text(rows.keep.center(), Align2::CENTER_CENTER, "Keep", font.clone(), TOKENS.text);
        c.external_keep = crate::arrange::r4(rows.keep);
        if resp.on_hover_text("Store this measurement although its spread is high").clicked() {
            let _ = app.keep_external_measure(t);
        }
    }
    let status = if is_result { String::new() } else { line };
    // Feedback protection (#99): a muted input that feeds the track (click to re-enable it), or the
    // echo held back from the input's own device.
    let muted = view.muted_input(t).cloned();
    let (status, ink) = status_line(muted.as_ref().map(crate::midi_output::MutedPort::text), view.echo_note(t, &output), status, ink);
    let area = rows.status;
    c.external_status = crate::arrange::r4(area);
    let resp = ui.interact(area.intersect(clip), ui.id().with(("ext_state", t.0)), if muted.is_some() { Sense::click() } else { Sense::hover() });
    if let Some(m) = &muted
        && resp.clicked()
    {
        m.reenable();
    }
    pc.rect_filled(area, crate::theme::RADIUS, TOKENS.button);
    if !status.is_empty() {
        // A warning or an error keeps its triangle left of the text (#326).
        let sev = severity.filter(|_| muted.is_none() && said.is_some());
        let size = crate::chrome::glyph_size(10.0);
        let g = sev.map_or(0.0, |_| size + 3.0);
        let galley = pc.layout(status, FontId::proportional(10.0), ink, area.width() - 10.0 - g);
        let at = pos2(area.center().x - (galley.size().x - g) / 2.0, area.center().y - galley.size().y / 2.0);
        let painter = pc.with_clip_rect(area.intersect(clip));
        if let Some(sev) = sev {
            crate::icons::paint(&painter, pos2(at.x - g + size / 2.0, at.y + size / 2.0), sev.icon(), size, sev.glyph());
        }
        painter.galley(at, galley, ink);
    }
    resp.on_hover_text(format!("{}\n{state}", view.label(t, &output)));
    c.external_state = said.unwrap_or(state);
    c.external_stale = stale;
    c.external_severity = severity;
    if let Some(change) = change {
        let _ = app.edit_external_instrument(t, change);
    }
}

/// The card's status area: feedback protection's muted input first (`text`: a state the user set
/// back with a click, not a failure, #326), else the echo note under the status line.
pub(crate) fn status_line(muted: Option<String>, note: Option<String>, status: String, ink: egui::Color32) -> (String, egui::Color32) {
    match (muted, note) {
        (Some(m), _) => (m, TOKENS.text),
        (None, Some(note)) if status.is_empty() => (note, TOKENS.text_dim),
        (None, Some(note)) => (format!("{status}\n{note}"), ink),
        (None, None) => (status, ink),
    }
}

impl StudioApp {
    /// An audio device is open (a test's fake Measure counts as one).
    pub(crate) fn external_live(&self) -> bool {
        #[cfg(test)]
        if self.external_measure.fake.is_some() {
            return true;
        }
        self.player.as_ref().is_some_and(|p| !p.silent)
    }
}

/// The card's Measure button beside the latency field: Measure (off with the reason as its tooltip
/// while it cannot run, "Choose a MIDI Out port and a Return first" while either is unset), or
/// Cancel while it runs (its progress is the result line).
#[allow(clippy::too_many_arguments)]
fn measure_button(
    app: &mut StudioApp,
    ui: &mut Ui,
    pc: &egui::Painter,
    clip: Rect,
    t: TrackId,
    rows: &Rows,
    font: &FontId,
    set: bool,
    c: &mut DeviceCard,
) {
    let running = app.external_measure.running.as_ref().is_some_and(|r| r.track == t);
    let button = |ui: &mut Ui, r: Rect, salt: &str, label: &str, enabled: bool| {
        let resp = ui.interact(r.intersect(clip), ui.id().with((salt, t.0)), Sense::click());
        let fill = if resp.hovered() && enabled { TOKENS.button_hover } else { TOKENS.button };
        pc.rect_filled(r, crate::theme::RADIUS, fill);
        let ink = if enabled { TOKENS.text } else { TOKENS.text_dim.gamma_multiply(0.6) };
        pc.with_clip_rect(r.intersect(clip)).text(r.center(), Align2::CENTER_CENTER, label, font.clone(), ink);
        resp
    };
    let rb = rows.measure;
    if running {
        let progress = app.external_measure_progress().map(crate::external_measure::progress_text).unwrap_or_default();
        let resp = button(ui, rb, "ext_cancel", "Cancel", true).on_hover_text("Stop measuring: the note is released and nothing is stored");
        c.external_measure = crate::arrange::r4(rb);
        c.external_measure_text = progress;
        if resp.clicked() {
            app.cancel_external_measure(crate::external_measure::CANCELLED);
        }
        return;
    }
    let blocked = if set { app.external_measure_blocker(t) } else { Some(CHOOSE_FIRST.to_string()) };
    let label = if app.external_measure.outcome.as_ref().is_some_and(|o| o.track == t) { "Measure again" } else { "Measure" };
    let resp = button(ui, rb, "ext_measure", label, blocked.is_none());
    let resp = resp.on_hover_text(blocked.clone().unwrap_or_else(|| {
        "Play a warm-up note and 8 notes (MIDI note 60, velocity 100) to the synth and time their sound on the return: about 13 s".into()
    }));
    c.external_measure = crate::arrange::r4(rb);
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

#[cfg(test)]
mod tests {
    use super::*;

    /// #326: a muted input is a state the user can undo with a click, not a failure: its line is
    /// `text` (it used to be `meter.hot`).
    #[test]
    fn the_muted_input_line_reads_text() {
        let d = &crate::theme::DARK;
        let (line, ink) = status_line(Some("KeyStep muted: feedback storm detected".into()), Some("echo held".into()), String::new(), d.text_dim);
        assert_eq!((line.as_str(), ink), ("KeyStep muted: feedback storm detected", d.text));
        assert_ne!(ink, d.record, "negative control: not the error color");
        // The echo note alone stays dim.
        assert_eq!(status_line(None, Some("echo held".into()), String::new(), d.text), ("echo held".to_string(), d.text_dim));
    }

    fn state_text(report: Option<&ExternalReport>, live: bool, port: Option<&str>, rate: u32, buffer: Option<u32>) -> String {
        state_line(report, live, port, rate, buffer, crate::hardware_ui::Timing::default()).0
    }

    fn report(state: ExternalState, latency: Option<u32>) -> ExternalReport {
        let source = latency.map(|_| transit_model::ExternalSource::Manual);
        ExternalReport { track: TrackId(1), ret: "In 1".into(), state, latency, aligned_latency: latency, source }
    }

    #[test]
    fn the_state_line_names_each_missing_part_first_the_device_then_the_port_then_the_return() {
        let ready = report(ExternalState::Ready, Some(936));
        assert_eq!(state_text(Some(&ready), true, None, 48_000, Some(64)), "Manual: 19.5 ms");
        assert_eq!(state_text(Some(&ready), false, None, 48_000, Some(64)), "No audio device");
        assert_eq!(state_text(Some(&ready), true, Some("MODEL D"), 48_000, Some(64)), "MODEL D missing: notes are not sent");
        assert_eq!(state_text(Some(&ready), true, Some(""), 48_000, Some(64)), "No MIDI port: choose one on the Out button");
        assert_eq!(
            state_text(Some(&report(ExternalState::MissingReturn, None)), true, None, 48_000, Some(64)),
            "Return In 1 is not on this interface"
        );
        assert_eq!(
            state_text(Some(&report(ExternalState::NoInput, None)), true, None, 48_000, Some(64)),
            "No audio input open: needs a duplex device"
        );
        assert_eq!(
            state_text(Some(&report(ExternalState::Unmeasured, None)), true, None, 48_000, Some(64)),
            "Not measured: notes sound late by the round trip"
        );
    }

    #[test]
    fn the_latency_field_clears_on_empty_and_refuses_what_is_not_a_latency() {
        assert_eq!(parse_manual(""), Some(Value::Null));
        assert_eq!(parse_manual(" 19.5 ms"), Some(json!(19.5)));
        assert_eq!(parse_manual("20"), Some(json!(20.0)));
        assert_eq!(parse_manual("600"), None);
        assert_eq!(parse_manual("-1"), None);
        assert_eq!(parse_manual("abc"), None);
        let e = ExternalInstrument { ret: "In 1".into(), gain_db: 0.0, manual_ms: Some(19.5) };
        assert_eq!(manual_text(&e), "19.5");
        assert_eq!(manual_text(&ExternalInstrument::default()), "");
    }
}
