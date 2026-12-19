//! Audio Devices > MIDI's input sync rows (ADR 0043 amendment 2026-12-07 (2), item 5; installment
//! 1f): under **Transport from MIDI devices**, the **Sync source:** line and, in state `ambiguous`,
//! its warning card; in each input block, under the Transport buttons row, one **Follow** row per
//! port of that name (Off / Transport) with at most one caption; and after the current backend's
//! blocks, a block for each stored request of another backend, so it can be seen and set Off. The
//! Follow control applies at once through `midi.sync_input` (a click on a segment, the selected one
//! included, is an explicit choice that repairs the port's duplicate entries) and is disabled, with
//! the not-exclusive reason on its hover, while the host is not `exclusive_ok`. A stored mode this
//! build does not offer (Transport and Clock) selects no segment; the Transport and Clock segment
//! and the input Delay are not drawn before slice 3.

use super::follow::FollowView;
use super::*;
use crate::midi_transport::Drawn;

/// The Follow row's segments; Transport and Clock is drawn only where it is available (a rig
/// build, clock follow slice 1).
const SEGMENTS: [&str; 3] = ["Off", "Transport", "Transport and Clock"];

fn segments() -> &'static [&'static str] {
    if transit_model::midi_sync::clock_follow_available() { &SEGMENTS } else { &SEGMENTS[..2] }
}

/// The sync source line and, in state `ambiguous`, the warning card under it.
pub(crate) fn source_line(ui: &mut egui::Ui, follow: &FollowView) -> Drawn {
    let mut drawn = Drawn::new();
    let line = follow.source_line();
    let shown = ui.label(&line);
    drawn.push((line, "sync_source_line", shown.rect));
    if follow.state == "ambiguous" {
        let card = warning_card(ui, follow::WARNING_AMBIGUOUS);
        drawn.push((follow::WARNING_AMBIGUOUS.into(), "sync_source_warning", card));
    }
    drawn
}

/// The design language's warning card: the triangle-alert and the text in `text`, on
/// `surface.raised` with a 1 px `line.strong` edge.
fn warning_card(ui: &mut egui::Ui, text: &str) -> egui::Rect {
    use crate::tokens::chrome as c;
    let t = &crate::theme::TOKENS;
    let [top, right, bottom, left] = c::NOTICE_PADDING;
    let edge = c::FIELD_EDGE_WIDTH;
    let width = ui.available_width() - left - right - 2.0 * edge;
    egui::Frame::new()
        .fill(t.surface_raised)
        .stroke(egui::Stroke::new(edge, t.line_strong))
        .corner_radius(c::NOTICE_RADIUS)
        .inner_margin(egui::Margin { left: left as i8, right: right as i8, top: top as i8, bottom: bottom as i8 })
        .show(ui, |ui| {
            ui.set_width(width);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = crate::theme::SPACE;
                let (glyph, _) = ui.allocate_exact_size(egui::vec2(c::NOTICE_ICON_SIZE, c::NOTICE_ICON_SIZE), egui::Sense::hover());
                crate::icons::paint(ui.painter(), glyph.center(), crate::chrome::Severity::Warning.icon(), c::NOTICE_ICON_SIZE, t.text);
                let font = crate::tokens::LABEL_CONTROL.font_id(ui.ctx());
                ui.add(egui::Label::new(egui::RichText::new(text).font(font).color(t.text)).wrap());
            });
        })
        .response
        .rect
}

/// One port's Follow row and its caption. Returns the `midi.sync_input` parameters of a click.
pub(crate) fn follow_row(
    ui: &mut egui::Ui,
    input: &InputView,
    display: &str,
    follow: &FollowView,
    exclusive_ok: bool,
    reason: &str,
    drawn: &mut Drawn,
) -> Option<Value> {
    let mut run = None;
    ui.push_id(("sync_follow", &input.port.backend, &input.port.name, input.port.ordinal, &input.port.id), |ui| {
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = crate::tokens::chrome::CONTROL_HEIGHT;
            ui.horizontal(|ui| {
                let label = ui.label("Follow");
                drawn.push((display.to_owned(), "sync_follow_label", label.rect));
                let selected = match input.mode {
                    SyncMode::Off => 0,
                    SyncMode::Transport => 1,
                    SyncMode::TransportAndClock if transit_model::midi_sync::clock_follow_available() => 2,
                    // Not offered in this build: no segment is selected.
                    SyncMode::TransportAndClock => usize::MAX,
                };
                let out = ui
                    .add_enabled_ui(exclusive_ok, |ui| crate::widgets::segmented::show(ui, ui.id().with("segments"), segments(), selected, None))
                    .inner;
                let [x0, y0, x1, y1] = out.layout.track;
                let track = egui::Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(x1, y1));
                let response = ui.interact(track, ui.id().with("follow_hover"), egui::Sense::hover());
                if exclusive_ok {
                    crate::help::hover(ui, &response, crate::help::Id::SyncFollow);
                } else {
                    // A disabled control's hover shows its disabled reason.
                    response.on_hover_text(reason);
                    drawn.push((reason.to_owned(), "sync_follow_hover", track));
                }
                drawn.push((display.to_owned(), "sync_follow", track));
                if exclusive_ok && let Some(i) = out.clicked {
                    let mode = match i {
                        0 => "off",
                        1 => "transport",
                        _ => "transport_and_clock",
                    };
                    run = Some(json!({"port": port_json(&input.port), "mode": mode}));
                }
            });
        });
        if let Some(text) = follow.input_caption(&input.port, input.mode, input.connected) {
            let shown = super::rows::caption(ui, text);
            drawn.push((text.into(), "sync_follow_caption", shown.rect));
        }
    });
    run
}

/// A Follow row's change: `midi.sync_input` with `params`; a refusal (or a failed save) shows in
/// the section's error line in the command's words.
pub(crate) fn run_input_change(app: &mut StudioApp, params: Value) {
    if let Err(why) = app.run("midi.sync_input", params) {
        app.midi_sync.error = Some(why);
    }
}
