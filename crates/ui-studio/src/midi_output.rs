//! MIDI output destination picker (#61), using only the Player's cached output status and the
//! `midi.output` command. Drawn as the small "Out" button at the end of a MIDI strip's input row;
//! it turns red with a warning when the destination's device is missing.
//! The arranger track header shows the same state as a compact chip (#69) and opens this picker.

use serde_json::{Value, json};
use transit_model::{MAX_MIDI_OUT_OFFSET_MS, MidiOutChannel, MidiOutPort, MidiOutput, TrackId};
use transit_playback::Player;
use transit_playback::player::midi_out::DestinationState;

/// What the picker knows about one track's destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum State {
    /// Internal, or the output thread has not reported it yet.
    Unknown,
    Connected,
    Missing,
    Failed(String),
}

/// What the track header draws for an external destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeaderChip {
    pub(crate) text: String,
    pub(crate) missing: bool,
}

/// An input port the feedback storm detector muted (#99), with its re-enable.
#[derive(Clone)]
pub(crate) struct MutedPort {
    pub(crate) name: String,
    pub(crate) tracks: Vec<TrackId>,
    reenable: std::rc::Rc<dyn Fn()>,
}

impl MutedPort {
    pub(crate) fn of(m: transit_playback::player::MutedMidiInput) -> Self {
        Self { name: m.name.clone(), tracks: m.tracks.clone(), reenable: std::rc::Rc::new(move || m.reenable()) }
    }

    pub(crate) fn reenable(&self) {
        (self.reenable)();
    }

    /// What the card and the input menu say about it.
    pub(crate) fn text(&self) -> String {
        format!("{} muted: feedback storm detected (recording from it stops too); click to re-enable", self.name)
    }
}

/// The opt-in on the Out menu for echoing to the input's own device (#99).
pub(crate) const ALLOW_ECHO: &str = "Allow echo to this device";

#[derive(Default)]
pub(crate) struct OutputView {
    ports: Vec<(MidiOutPort, String)>,
    states: Vec<(TrackId, State)>,
    status: String,
    /// Tracks whose input and destination are one device, and whether they allow the echo (#99).
    self_echo: Vec<(TrackId, bool)>,
    muted: Vec<MutedPort>,
}

impl OutputView {
    pub(crate) fn read(player: Option<&Player>) -> Self {
        if let Some(player) = player {
            return match player.midi_status() {
                Ok(status) => {
                    let out = status.output;
                    let ports = out
                        .ports
                        .iter()
                        .map(|p| {
                            (
                                MidiOutPort {
                                    backend: p.key.backend.as_str().into(),
                                    name: p.key.name.clone(),
                                    ordinal: p.key.ordinal,
                                    id: p.key.id.clone(),
                                },
                                p.display_name.clone(),
                            )
                        })
                        .collect();
                    let states = out
                        .tracks
                        .iter()
                        .map(|t| {
                            let state = match &t.state {
                                DestinationState::Pending => State::Unknown,
                                DestinationState::Connected => State::Connected,
                                DestinationState::Missing => State::Missing,
                                DestinationState::Failed(why) => State::Failed(why.clone()),
                            };
                            (t.track, state)
                        })
                        .collect();
                    let mut detail = format!(
                        "MIDI output: {} sent · {} late (max {:.1} ms) · {} dropped · {} not sent (device missing)",
                        out.sent,
                        out.late,
                        out.max_late_ns as f64 / 1e6,
                        out.dropped,
                        out.unsent
                    );
                    // The controller chase (ADR 0071 C2): notes sent late within the bound while the
                    // synth's state was restored, and notes withheld beyond it.
                    if out.restore_late > 0 || out.withheld > 0 {
                        detail.push_str(&format!(
                            "\nRestoring synth state: {} late (max {:.1} ms) · {} withheld",
                            out.restore_late,
                            out.max_restore_late_ns as f64 / 1e6,
                            out.withheld
                        ));
                    }
                    if let Some(error) = out.error {
                        detail.push_str(&format!("\nLast MIDI output error: {error}"));
                    }
                    let muted = status.muted_inputs.into_iter().map(MutedPort::of).collect();
                    Self { ports, states, status: detail, self_echo: status.self_echo, muted }
                }
                Err(error) => Self { status: format!("MIDI status unavailable: {error}"), ..Self::default() },
            };
        }
        let _ = player;
        let status = "MIDI output is unavailable without an active audio device.";
        Self { status: status.into(), ..Self::default() }
    }

    /// Whether `track`'s input and destination are one device, and if so whether it allows the
    /// echo there (#99).
    pub(crate) fn self_echo(&self, track: TrackId) -> Option<bool> {
        self.self_echo.iter().find(|(t, _)| *t == track).map(|(_, allowed)| *allowed)
    }

    /// Why live input is not echoed to `track`'s destination, when that is the input's own device.
    pub(crate) fn echo_note(&self, track: TrackId, output: &MidiOutput) -> Option<String> {
        (self.self_echo(track) == Some(false)).then(|| format!("Echo back to {} is off to prevent a feedback loop", self.port_label(output)))
    }

    /// The muted input port `track` listens to, if any (#99).
    pub(crate) fn muted_input(&self, track: TrackId) -> Option<&MutedPort> {
        self.muted.iter().find(|m| m.tracks.contains(&track))
    }

    pub(crate) fn state(&self, track: TrackId) -> State {
        self.states.iter().find(|(t, _)| *t == track).map_or(State::Unknown, |(_, s)| s.clone())
    }

    /// The destination is external and its device is not usable now.
    pub(crate) fn missing(&self, track: TrackId, output: &MidiOutput) -> bool {
        output.is_external() && matches!(self.state(track), State::Missing | State::Failed(_))
    }

    /// The status text for `track` when its device is missing (the strip button's label now,
    /// the track header's once the TODO above lands); `None` when there is nothing to say.
    pub(crate) fn header_badge(&self, track: TrackId, output: &MidiOutput) -> Option<String> {
        self.missing(track, output).then(|| format!("{} (device missing)", self.port_label(output)))
    }

    /// The compact destination chip for the arranger track header (#69): port short name and
    /// channel, and whether the device is missing. `None` for Internal tracks.
    pub(crate) fn header_chip(&self, track: TrackId, output: &MidiOutput) -> Option<HeaderChip> {
        let (text, missing) = self.destination_face(track, output)?;
        // Feedback protection (#99): the input's own device gets no echo; the tooltip says why.
        let echo = if self.self_echo(track) == Some(false) { " · echo off" } else { "" };
        Some(HeaderChip { text: format!("{text}{echo}"), missing })
    }

    /// The destination as a face reads it, "MODEL D · as rec" or "MODEL D · Ch 2" (the port's name
    /// cut at 16 characters), and whether its device is missing; `None` for Internal. The External
    /// Instrument's MIDI Out face is this; the header chip adds the echo note.
    pub(crate) fn destination_face(&self, track: TrackId, output: &MidiOutput) -> Option<(String, bool)> {
        let MidiOutput::External { channel, .. } = output else { return None };
        let name = self.port_label(output);
        let name = if name.chars().count() > 16 { format!("{}…", name.chars().take(15).collect::<String>()) } else { name };
        let channel = match channel {
            MidiOutChannel::AsRecorded => "as rec".to_string(),
            MidiOutChannel::Channel(c) => format!("Ch {}", c + 1),
        };
        Some((format!("{name} · {channel}"), self.missing(track, output)))
    }

    /// The destinations the popup lists as choice rows, in order: the track's instrument, then each
    /// port. The keyboard moves over these.
    pub(crate) fn choice_count(&self) -> usize {
        1 + self.ports.len()
    }

    /// The choice row of `output` (0: the instrument), `None` for a missing port.
    pub(crate) fn current_choice(&self, output: &MidiOutput) -> Option<usize> {
        match output {
            MidiOutput::Internal => Some(0),
            MidiOutput::External { port, .. } => self.ports.iter().position(|(p, _)| same_port(port, p, &self.ports)).map(|i| i + 1),
        }
    }

    /// The `midi.output` change choice row `i` makes for `track`.
    pub(crate) fn choice_params(&self, track: TrackId, i: usize) -> Option<Value> {
        if i == 0 {
            return Some(json!({"track": track.0, "port": "internal"}));
        }
        let (port, _) = self.ports.get(i - 1)?;
        Some(json!({"track": track.0, "port": {"backend": port.backend, "name": port.name, "ordinal": port.ordinal, "id": port.id}}))
    }

    pub(crate) fn port_label(&self, output: &MidiOutput) -> String {
        match output {
            MidiOutput::Internal => "Instrument".into(),
            MidiOutput::External { port, .. } => {
                if let Some((_, label)) = self.ports.iter().find(|(p, _)| same_port(port, p, &self.ports)) {
                    return label.clone();
                }
                if port.ordinal == 0 { port.name.clone() } else { format!("{} #{}", port.name, u64::from(port.ordinal) + 1) }
            }
        }
    }

    pub(crate) fn label(&self, track: TrackId, output: &MidiOutput) -> String {
        match output {
            MidiOutput::Internal => "MIDI to the track's instrument".into(),
            MidiOutput::External { channel, .. } => {
                let channel = match channel {
                    MidiOutChannel::AsRecorded => "channels as recorded".to_string(),
                    MidiOutChannel::Channel(c) => format!("Ch {}", c + 1),
                };
                let offset = output.offset_ms();
                let offset = if offset == 0.0 { String::new() } else { format!(" · {offset:+.1} ms") };
                let state = match self.state(track) {
                    State::Missing => " (device missing)".to_string(),
                    State::Failed(why) => format!(" (cannot open: {why})"),
                    State::Connected | State::Unknown => String::new(),
                };
                let echo = self.echo_note(track, output).map_or_else(String::new, |note| format!("\n{note}"));
                format!("MIDI to {} · {channel}{offset}{state}{echo}", self.port_label(output))
            }
        }
    }

    /// Returns only the changed field, so choosing a port keeps the channel and offset. On a track
    /// with an External Instrument (`external`) the offset is held at 0: its latency is set on the
    /// device (ADR 0020 decision 1), and the offset row says so.
    pub(crate) fn popup(&self, response: &egui::Response, track: TrackId, output: &MidiOutput, external: bool) -> Option<Value> {
        self.popup_in(crate::chrome_pick::dropdown(response), response, track, output, external, None, false).0
    }

    /// [`Self::popup`] in `popup` (placed by the caller: the External Instrument's card opens it
    /// upward), with the keyboard's choice row `key_row` taking the hover fill (`moved`: scrolled
    /// into view). Returns the change and the list's rect while it is shown.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn popup_in(
        &self,
        popup: egui::Popup<'static>,
        response: &egui::Response,
        track: TrackId,
        output: &MidiOutput,
        external: bool,
        key_row: Option<usize>,
        moved: bool,
    ) -> (Option<Value>, Option<egui::Rect>) {
        response.clone().on_hover_text(format!("{}\n{}", self.label(track, output), self.status));
        let mut change = None;
        let marked = |ui: &mut egui::Ui, i: usize| {
            if key_row == Some(i) {
                let at = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), crate::tokens::chrome::ROW_HEIGHT));
                ui.painter().rect_filled(at, crate::tokens::chrome::RADIUS_ROW, crate::theme::TOKENS.button_hover);
                if moved {
                    ui.scroll_to_rect(at, None);
                }
            }
        };
        let shown = popup.width(POPUP_WIDTH).show(|ui| {
            ui.label("MIDI output");
            marked(ui, 0);
            if crate::chrome_pick::choice_label(ui, output.is_internal(), "Instrument (internal)").clicked() {
                change = Some(json!({"track": track.0, "port": "internal"}));
                ui.close();
            }
            ui.separator();
            if let MidiOutput::External { port, .. } = output
                && !self.ports.iter().any(|(p, _)| same_port(port, p, &self.ports))
            {
                ui.add_enabled(false, egui::Button::new(format!("{} (device missing)", self.port_label(output))).selected(true));
            }
            egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                for (i, (port, label)) in self.ports.iter().enumerate() {
                    marked(ui, i + 1);
                    let selected = matches!(output, MidiOutput::External { port: current, .. } if same_port(current, port, &self.ports));
                    if crate::chrome_pick::choice_label(ui, selected, label).clicked() {
                        change = Some(
                            json!({"track": track.0, "port": {"backend": port.backend, "name": port.name, "ordinal": port.ordinal, "id": port.id}}),
                        );
                        ui.close();
                    }
                }
            });
            if self.ports.is_empty() {
                ui.weak("No MIDI outputs available");
            }
            if let MidiOutput::External { channel, .. } = output {
                ui.separator();
                ui.menu_button("Channel", |ui| {
                    if crate::chrome_pick::choice_label(ui, *channel == MidiOutChannel::AsRecorded, "As recorded").clicked() {
                        change = Some(json!({"track": track.0, "channel": "as_recorded"}));
                        ui.close();
                    }
                    for c in 1u8..=16 {
                        if crate::chrome_pick::choice_label(ui, *channel == MidiOutChannel::Channel(c - 1), format!("Channel {c}")).clicked() {
                            change = Some(json!({"track": track.0, "channel": c}));
                            ui.close();
                        }
                    }
                });
                if external {
                    ui.horizontal(|ui| {
                        ui.label("Offset");
                        ui.weak(EXTERNAL_OFFSET);
                    });
                } else {
                    ui.horizontal(|ui| {
                        ui.label("Offset");
                        // Edited locally; one command (one undo step) when the drag or typing ends.
                        let id = ui.id().with(("midi-out-offset", track.0));
                        let mut value = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or_else(|| output.offset_ms());
                        let response = crate::chrome::field(ui, |ui| ui.add(
                            egui::DragValue::new(&mut value)
                                .range(-MAX_MIDI_OUT_OFFSET_MS..=MAX_MIDI_OUT_OFFSET_MS)
                                .speed(0.1)
                                .fixed_decimals(1)
                                .suffix(" ms"),
                        ));
                        if response.changed() {
                            ui.data_mut(|d| d.insert_temp(id, value));
                        }
                        if (response.drag_stopped() || response.lost_focus()) && ui.data(|d| d.get_temp::<f32>(id)).is_some() {
                            ui.data_mut(|d| d.remove::<f32>(id));
                            if (value - output.offset_ms()).abs() > f32::EPSILON {
                                change = Some(json!({"track": track.0, "offset_ms": value}));
                            }
                        }
                    });
                    ui.weak("Positive sends later, negative earlier, than the audio.");
                }
                // The input is this device too (#99): the echo is off unless allowed here.
                if let Some(allowed) = self.self_echo(track) {
                    ui.separator();
                    if let Some(note) = self.echo_note(track, output) {
                        ui.add(egui::Label::new(egui::RichText::new(note).weak()).wrap());
                    }
                    let mut allow = allowed;
                    if crate::chrome::checkbox(
                        ui, &mut allow, ALLOW_ECHO)
                        .on_hover_text("A device that passes its MIDI In to its Out sends the echo straight back. The feedback storm detector still mutes a looping input.")
                        .changed()
                    {
                        change = Some(json!({"track": track.0, "allow_echo_to_device": allow}));
                    }
                }
            }
            ui.separator();
            ui.add(egui::Label::new(egui::RichText::new(&self.status).weak()).wrap());
        });
        (change, shown.map(|s| s.response.rect))
    }
}

/// The width of the MIDI output popup.
pub(crate) const POPUP_WIDTH: f32 = 260.0;

/// What the Out button's offset row reads on an External Instrument track.
pub(crate) const EXTERNAL_OFFSET: &str = "Latency is set on the External Instrument";

/// The same identity rule as MIDI inputs: a nonempty id decides; otherwise name and ordinal,
/// where an anonymous port of that name takes precedence over identified namesakes.
fn same_port(selected: &MidiOutPort, available: &MidiOutPort, ports: &[(MidiOutPort, String)]) -> bool {
    if selected.backend != available.backend {
        return false;
    }
    if !selected.id.is_empty() {
        return selected.id == available.id;
    }
    let anonymous = ports.iter().any(|(p, _)| p.backend == selected.backend && p.name == selected.name && p.id.is_empty());
    selected.name == available.name && selected.ordinal == available.ordinal && (available.id.is_empty() || !anonymous)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn external(id: &str) -> MidiOutput {
        MidiOutput::External {
            port: MidiOutPort { backend: "fake".into(), name: "Synth OUT".into(), ordinal: 0, id: id.into() },
            channel: MidiOutChannel::Channel(1),
            offset_ms: 2.5,
        }
    }

    #[test]
    fn a_missing_device_shows_in_the_label_and_the_header_badge() {
        let view = OutputView { states: vec![(TrackId(3), State::Missing)], ..OutputView::default() };
        let out = external("usb");
        assert!(view.missing(TrackId(3), &out));
        assert_eq!(view.label(TrackId(3), &out), "MIDI to Synth OUT · Ch 2 · +2.5 ms (device missing)");
        assert_eq!(view.header_badge(TrackId(3), &out).as_deref(), Some("Synth OUT (device missing)"));
        assert!(!view.missing(TrackId(3), &MidiOutput::Internal));
        assert_eq!(view.header_badge(TrackId(4), &out), None);
        assert!(OutputView::read(None).ports.is_empty());
    }

    #[test]
    fn the_header_chip_names_external_destinations_only() {
        let view = OutputView { states: vec![(TrackId(3), State::Missing), (TrackId(4), State::Connected)], ..OutputView::default() };
        let out = external("usb");
        assert_eq!(view.header_chip(TrackId(4), &out), Some(HeaderChip { text: "Synth OUT · Ch 2".into(), missing: false }));
        assert_eq!(view.header_chip(TrackId(3), &out), Some(HeaderChip { text: "Synth OUT · Ch 2".into(), missing: true }));
        assert_eq!(view.header_chip(TrackId(3), &MidiOutput::Internal), None);
        let long = MidiOutput::External {
            port: MidiOutPort { backend: "fake".into(), name: "A Very Long Port Name Indeed".into(), ordinal: 0, id: String::new() },
            channel: MidiOutChannel::AsRecorded,
            offset_ms: 0.0,
        };
        assert_eq!(view.header_chip(TrackId(4), &long).unwrap().text, "A Very Long Por… · as rec");
    }

    #[test]
    fn the_menu_picks_a_port_by_identity_and_the_command_keeps_channel_and_offset() {
        let port = MidiOutPort { backend: "fake".into(), name: "Synth OUT".into(), ordinal: 0, id: "two".into() };
        let view = OutputView { ports: vec![(port.clone(), "Synth OUT".into())], status: "Test".into(), ..OutputView::default() };
        let output = external("one");
        let ctx = egui::Context::default();
        let mut frame = 0u32;
        let mut draw = |events| {
            frame += 1;
            let mut changed = None;
            let mut button = egui::Rect::NOTHING;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 700.0))),
                    time: Some(f64::from(frame) / 4.0),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response = ui.button("Out");
                    button = response.rect;
                    changed = view.popup(&response, TrackId(1), &output, false);
                },
            );
            out.textures_delta.clear();
            (button, changed, out)
        };
        let click = |pos| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
            ]
        };
        let (button, _, _) = draw(Vec::new());
        draw(Vec::new());
        draw(click(button.center()));
        let (_, _, shown) = draw(Vec::new());
        let texts: Vec<String> = shown
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t == "Synth OUT (device missing)"), "the selected but absent port stays visible: {texts:?}");
        let pos = shown
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Synth OUT" => Some(t.pos + t.galley.rect.center().to_vec2()),
                _ => None,
            })
            .expect("the listed port");
        let (_, changed, _) = draw(click(pos));
        let mut params = changed.expect("a port choice");
        assert_eq!(params["port"]["id"], "two");
        assert!(params.get("channel").is_none() && params.get("offset_ms").is_none());
        let mut engine = transit_engine::Engine::default();
        let track = engine.session_mut().add_track(transit_model::TrackKind::Midi, transit_model::ChannelFormat::Mono, None);
        engine.session_mut().track_mut(track).unwrap().midi_output = output.clone();
        params["track"] = json!(track.0);
        engine.execute("midi.output", &params).unwrap();
        assert_eq!(
            engine.session().track(track).unwrap().midi_output,
            MidiOutput::External { port, channel: MidiOutChannel::Channel(1), offset_ms: 2.5 }
        );
    }
    #[test]
    fn on_an_external_instrument_track_the_offset_row_says_where_the_latency_is_set() {
        let view = OutputView::default();
        let output = external("one");
        let texts = |external: bool| {
            let ctx = egui::Context::default();
            let mut button = egui::Rect::NOTHING;
            let mut texts = Vec::new();
            for frame in 0..4u32 {
                let pos = button.center();
                let events = if frame == 1 {
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
                        egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
                    ]
                } else {
                    Vec::new()
                };
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 700.0))),
                        time: Some(f64::from(frame) / 4.0),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        let response = ui.button("Out");
                        button = response.rect;
                        let _ = view.popup(&response, TrackId(1), &output, external);
                    },
                );
                out.textures_delta.clear();
                texts = out
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
            }
            texts
        };
        let held = texts(true);
        assert!(held.iter().any(|t| t == EXTERNAL_OFFSET), "{held:?}");
        assert!(!held.iter().any(|t| t.starts_with("Positive sends later")), "{held:?}");
        let free = texts(false);
        assert!(free.iter().any(|t| t.starts_with("Positive sends later")) && !free.iter().any(|t| t == EXTERNAL_OFFSET), "{free:?}");
    }

    /// #99: a track whose input is the destination's own device says why it does not echo there,
    /// on the route's tooltip and in the menu, and the menu's opt-in is one `midi.output` change.
    #[test]
    fn the_out_menu_says_the_echo_to_the_inputs_own_device_is_off_and_offers_the_opt_in() {
        let output = external("one");
        let view = OutputView { self_echo: vec![(TrackId(1), false)], ..OutputView::default() };
        assert_eq!(view.label(TrackId(1), &output), "MIDI to Synth OUT · Ch 2 · +2.5 ms\nEcho back to Synth OUT is off to prevent a feedback loop");
        assert_eq!(view.header_chip(TrackId(1), &output).unwrap().text, "Synth OUT · Ch 2 · echo off");
        let allowed = OutputView { self_echo: vec![(TrackId(1), true)], ..OutputView::default() };
        assert_eq!(allowed.echo_note(TrackId(1), &output), None);
        assert_eq!(allowed.header_chip(TrackId(1), &output).unwrap().text, "Synth OUT · Ch 2");
        assert_eq!(OutputView::default().self_echo(TrackId(1)), None);
        let ctx = egui::Context::default();
        let mut frame = 0u32;
        let mut draw = |events| {
            frame += 1;
            let mut changed = None;
            let mut button = egui::Rect::NOTHING;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 700.0))),
                    time: Some(f64::from(frame) / 4.0),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response = ui.button("Out");
                    button = response.rect;
                    changed = view.popup(&response, TrackId(1), &output, true);
                },
            );
            out.textures_delta.clear();
            (button, changed, out)
        };
        let click = |pos| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
            ]
        };
        let (button, _, _) = draw(Vec::new());
        draw(Vec::new());
        draw(click(button.center()));
        let (_, _, shown) = draw(Vec::new());
        let text_at = |needle: &str| {
            shown.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == needle => Some(t.pos + t.galley.rect.center().to_vec2()),
                _ => None,
            })
        };
        assert!(text_at("Echo back to Synth OUT is off to prevent a feedback loop").is_some());
        let pos = text_at(ALLOW_ECHO).expect("the opt-in");
        let (_, changed, _) = draw(click(pos));
        assert_eq!(changed, Some(json!({"track": 1, "allow_echo_to_device": true})));
    }

    #[test]
    fn a_muted_port_names_itself_and_re_enables_on_click() {
        let hits = std::rc::Rc::new(std::cell::Cell::new(0));
        let counter = std::rc::Rc::clone(&hits);
        let muted =
            MutedPort { name: "KeyStep Pro".into(), tracks: vec![TrackId(4)], reenable: std::rc::Rc::new(move || counter.set(counter.get() + 1)) };
        assert_eq!(muted.text(), "KeyStep Pro muted: feedback storm detected (recording from it stops too); click to re-enable");
        let view = OutputView { muted: vec![muted], ..OutputView::default() };
        assert!(view.muted_input(TrackId(3)).is_none());
        view.muted_input(TrackId(4)).unwrap().reenable();
        assert_eq!(hits.get(), 1);
    }
}
