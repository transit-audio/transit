//! "Also in this clip" (#676): a small chip at the top right of the piano roll's lane that names
//! the performance data the clip holds and no lane shows (pitch bend while the lane shows something
//! else, channel aftertouch, poly aftertouch, program change), each with its count. Its list deletes
//! a kind from the clip (`midi.ctrl_clear`, one undo step each) or, for pitch bend, shows it in the
//! lane, so nothing recorded is invisible or undeletable.
use super::*;
use transit_midi::{CtrlEvent, CtrlKind};

/// The kinds the chip can name, in its order, with the short word on the chip.
const KINDS: [(CtrlKind, &str); 4] = [
    (CtrlKind::PitchBend, "Bend"),
    (CtrlKind::ChannelPressure, "Aftertouch"),
    (CtrlKind::PolyPressure(0), "Poly AT"),
    (CtrlKind::Program, "Program"),
];

/// The chip's height and its inset from the lane's top right corner.
pub const CHIP_H: f32 = 18.0;
const CHIP_INSET: f32 = 4.0;

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Layout {
    /// Each kind named: its command name (`CtrlKind::name`) and its count.
    pub kinds: Vec<(&'static str, usize)>,
    /// The chip, when the clip holds anything no lane shows.
    pub chip: Option<R4>,
    pub text: String,
    /// The list's Delete buttons and the Show button, by kind name, while the list is open.
    pub delete: Vec<(&'static str, R4)>,
    pub show: Option<R4>,
}

/// What `ctrls` hold that the lane showing `lane` does not, with counts, in the chip's order.
pub fn unshown(ctrls: &[CtrlEvent], lane: LaneKind) -> Vec<(CtrlKind, &'static str, usize)> {
    KINDS
        .iter()
        .filter(|(kind, _)| lane.ctrl() != Some(*kind))
        .filter_map(|(kind, word)| {
            let n = ctrls.iter().filter(|c| c.kind.name() == kind.name()).count();
            (n > 0).then_some((*kind, *word, n))
        })
        .collect()
}

pub(super) fn chip(app: &mut StudioApp, ui: &mut Ui, lane: Rect, cv: &ClipView, layout: &mut Layout) {
    let Some(clip) = app.keys.clip else { return };
    let kinds = unshown(&cv.ctrls, app.keys.cc.kind);
    layout.kinds = kinds.iter().map(|(k, _, n)| (k.name(), *n)).collect();
    if kinds.is_empty() {
        return;
    }
    let text = format!("Also: {}", kinds.iter().map(|(_, word, n)| format!("{word} {n}")).collect::<Vec<_>>().join(" · "));
    let font = egui::TextStyle::Small.resolve(ui.style());
    let font_id = font.clone();
    let width = ui.fonts_mut(|f| f.layout_no_wrap(text.clone(), font, TOKENS.text).size().x) + 14.0;
    let rect = Rect::from_min_size(pos2(lane.max.x - CHIP_INSET - width, lane.min.y + CHIP_INSET), vec2(width, CHIP_H));
    // Drawn by hand so it is exactly `CHIP_H` high at every scale (a small button sizes to its text).
    let resp = ui.interact(rect, ui.id().with("keys_also"), Sense::click());
    let fill = if resp.hovered() { TOKENS.button_hover } else { TOKENS.button };
    let painter = ui.painter();
    painter.rect(rect, crate::theme::RADIUS_SM, fill, Stroke::new(1.0, TOKENS.line), StrokeKind::Inside);
    painter.text(pos2(rect.min.x + 7.0, rect.center().y), Align2::LEFT_CENTER, &text, font_id, TOKENS.text_dim);
    layout.chip = Some(r4(resp.rect));
    layout.text = text;
    let resp = resp.on_hover_text("Performance data in this clip that the lane does not show. Click to show or delete it.");
    crate::chrome_pick::dropdown(&resp).show(|ui| {
        crate::chrome::menu_note(ui, "Also in this clip, on every channel");
        for (kind, _, n) in &kinds {
            ui.horizontal(|ui| {
                ui.label(format!("{} · {n}", cc::kind_label(*kind)));
                if *kind == CtrlKind::PitchBend {
                    let show = ui.small_button("Show");
                    layout.show = Some(r4(show.rect));
                    if show.clicked() {
                        cc::choose(app, LaneKind::Ctrl(CtrlKind::PitchBend), &cv.ctrls);
                        ui.close();
                    }
                }
                let delete = ui.small_button("Delete");
                layout.delete.push((kind.name(), r4(delete.rect)));
                if delete.clicked() {
                    let _ = app.run("midi.ctrl_clear", json!({"clip": clip.0, "kind": kind.name()}));
                    ui.close();
                }
            });
        }
    });
}
