//! The hero row's oscillator panel (README, Device anatomy B; the board's Row B left): the model
//! card, the scope well with its readouts, the Timbre/Morph pad and the model picker.
//!
//! - **Well:** one cycle of the current model rendered from the parameters (the newest voice's note
//!   and modulated values while a key holds one; a 50 ms burst for the noise and percussion group),
//!   never a live scope ([`super::wave`]): `signal` at 2 px over an 8 percent fill, stretched across
//!   the plot and scaled so its peak reaches half the height. Readouts `WAVE · <model>` (`BURST ·`)
//!   on the left; the voice count and the note it was rendered at (`C3` at rest) on the right.
//! - **Pad:** a 212 px display well; x is Timbre, y is Morph. Drag sets both (the point follows the
//!   pointer), Shift drags fine (a tenth of the pointer's travel), double-click resets both. The
//!   point is a 7 px `signal` dot with a 2 px `text` rim over a 16 px halo; a route to Timbre or
//!   Morph draws its reach as a dashed `mod` trail. T and M print below in `value`.
//! - **Model card:** the model's name and, beside it, its one-line description (326-N).
//! - **Model picker:** the 24 models numbered in the firmware's order, eight to a row, grouped
//!   Pitched (1 to 16) and Noise · Perc (17 to 24, the board's group from Swarm on); a button
//!   prints the model's short name and its tooltip the full one (326-N). The current
//!   model is outlined in `signal` on the option fill; a click selects, and with the picker
//!   focused the arrow keys move (left and right one, up and down a row).

use super::{Dev, MacroLayout, panel, section_label, wave};
use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::theme::TOKENS;
use crate::tokens::{self, alpha, layout as space};
use crate::widgets::{self, display_well, r4};
use egui::{Align2, Mesh, Rect, Shape, Stroke, Ui, pos2, vec2};
use transit_dsp::plugins::macro_osc::matrix::dst;
use transit_dsp::plugins::macro_osc::models::{ModelInfo, model_info};
use transit_dsp::plugins::macro_osc::{MODELS, preview};

use crate::instrument_editor::hero::{GROUP_GAP, MODEL_GAP, PAD_READOUT, PadSpec, PickerSpec, pad, picker};
pub use crate::instrument_editor::hero::{MODEL_H, NOISE_FROM, PAD};
#[cfg(test)]
pub use crate::instrument_editor::hero::{model_step, name_slot, pad_drag};

/// The display row: the pad column's height.
pub const DISPLAY_H: f32 = PAD + 6.0 + PAD_READOUT;
const HEADER_H: f32 = 26.0;

/// The text of a model's card: the name and the description (326-N).
pub fn card_text(info: &ModelInfo) -> (&'static str, &'static str) {
    (info.name, info.description)
}

/// The picker's height: two rows of Pitched, one of Noise · Perc.
fn picker_h() -> f32 {
    3.0 * MODEL_H + MODEL_GAP + GROUP_GAP
}

/// The hero row's height (the oscillator panel; the sections beside it share it).
pub fn height(_width: f32) -> f32 {
    space::PANEL_PADDING[0] + HEADER_H + space::PANEL_GAP + DISPLAY_H + space::PANEL_GAP + picker_h() + space::PANEL_PADDING[1]
}

/// The voices sounding, from the tap's activity bits: (held, releasing) per voice.
pub fn voice_states(activity: u32, count: usize) -> String {
    (0..count)
        .map(|i| match (activity >> (16 + i) & 1 == 1, activity >> i & 1 == 1) {
            (true, _) => 'H',
            (false, true) => 'R',
            _ => '-',
        })
        .collect()
}

/// "1 voice", "3 voices": the voices sounding (held or releasing).
pub fn voices_text(states: &str) -> String {
    let n = states.chars().filter(|c| *c != '-').count();
    if n == 1 { "1 voice".to_string() } else { format!("{n} voices") }
}

pub(crate) fn show(app: &mut StudioApp, ui: &mut Ui, dev: Dev, rect: Rect, lay: &mut EditorLayout, out: &mut MacroLayout) {
    let t = &TOKENS;
    let inner = panel(ui, rect, "oscillator", out);
    out.hero.panel = r4(rect);
    // Header: the section label and the model's name.
    let label = section_label(ui, Rect::from_min_size(inner.min + vec2(0.0, 6.0), vec2(inner.width(), HEADER_H)), "Oscillator");
    let model = dev.index(app, "model").min(MODELS.len() - 1);
    out.hero.model_name = MODELS[model].to_string();
    let r =
        widgets::role_text(ui.painter(), &tokens::LABEL_HERO, MODELS[model], t.text, Align2::LEFT_CENTER, pos2(label.max.x + 10.0, label.center().y));
    out.hero.model_rect = r4(r);
    let info = model_info(model);
    out.hero.model_desc = card_text(info).1.to_string();
    let dx = r.max.x + 14.0;
    let clip =
        ui.painter().with_clip_rect(Rect::from_min_max(pos2(dx, label.min.y), pos2(inner.max.x, label.max.y)).intersect(ui.painter().clip_rect()));
    let d = widgets::role_text(&clip, &tokens::LABEL_CONTROL, &out.hero.model_desc, t.text_muted, Align2::LEFT_CENTER, pos2(dx, label.center().y));
    out.hero.model_desc_rect = r4(d);
    let y = inner.min.y + HEADER_H + space::PANEL_GAP;
    let pad_x = inner.max.x - PAD;
    scope(app, ui, dev, Rect::from_min_max(pos2(inner.min.x, y), pos2(pad_x - space::PANEL_GAP, y + DISPLAY_H)), model, out);
    // The pad's axes carry the model's names for the two controls.
    let spec = PadSpec {
        params: ["timbre", "morph"],
        dests: [dst::TIMBRE, dst::MORPH],
        labels: [format!("{} →", info.timbre.to_uppercase()), format!("↑ {}", info.morph.to_uppercase())],
        letters: ["T", "M"],
        help: crate::help::Id::MacroOscTimbre,
        salt: "macro_osc_pad",
    };
    pad(app, ui, dev, Rect::from_min_size(pos2(pad_x, y), vec2(PAD, PAD)), &spec, out);
    let py = y + DISPLAY_H + space::PANEL_GAP;
    let names: Vec<(&str, &str)> = (0..MODELS.len()).map(|m| (model_info(m).short_name, model_info(m).name)).collect();
    let groups = [("Pitched", 0usize, 2usize), ("Noise · Perc", NOISE_FROM, 1)];
    let spec = PickerSpec { models: &names, groups: &groups, help: crate::help::Id::MacroOscModel, salt: "macro_osc_picker" };
    picker(app, ui, dev, Rect::from_min_max(pos2(inner.min.x, py), pos2(inner.max.x, py + picker_h())), model, &spec, lay, out);
}

/// The well and its readouts: one cycle of the model (a burst for the noise and percussion group)
/// rendered from the parameters, or from the newest voice while a key holds one ([`super::wave`]).
fn scope(app: &mut StudioApp, ui: &mut Ui, dev: Dev, rect: Rect, model: usize, out: &mut MacroLayout) {
    let t = &TOKENS;
    let mut c = super::child(ui, rect);
    let well = display_well::show(&mut c, egui::Id::new(("macro_osc_scope", dev.uid())), rect.size(), &display_well::Well::default());
    let plot = display_well::plot_rect(rect, true);
    let p = ui.painter().clone();
    let uid = crate::scope_strip::hub_uid(dev.key, dev.ins);
    let hub = app.scope_hub();
    let count = dev.index(app, "voices") + 1;
    let activity = hub.as_ref().map_or(0, |h| h.voice_activity(dev.key.0, uid));
    let newest = hub.as_ref().and_then(|h| h.newest_voice(dev.key.0, uid));
    let states = voice_states(activity, count);
    let knob = |id: &str| dev.value(app, id) / 100.0;
    let knobs = wave::Knobs {
        engine: model,
        harmonics: knob("harmonics"),
        timbre: knob("timbre"),
        morph: knob("morph"),
        decay: knob("decay"),
        lpg_color: knob("lpg_color"),
    };
    let req = wave::request(knobs, newest);
    let shown = app.builtin_editor.devices.wave.show(ui.ctx(), dev.uid(), req).cloned();
    let label = if preview::kind_of(model) == preview::Kind::Burst { "BURST" } else { "WAVE" };
    out.hero.readout = format!("{label} · {}", MODELS[model]);
    out.hero.voices = voices_text(&states);
    let note = shown.as_ref().map_or(req.note, |r| r.0.note);
    out.hero.wave_note = transit_midi::note_name(note.clamp(0.0, 127.0) as u8, app.ui.middle_c);
    out.hero.wave_kind = shown.as_ref().map(|r| r.1);
    let top = rect.min.y + display_well::PADDING + display_well::READOUT_H / 2.0;
    let right = format!("{} · {}", out.hero.voices, out.hero.wave_note);
    widgets::role_text(&p, &tokens::READOUT_DISPLAY, &out.hero.readout, t.text_faint, Align2::LEFT_CENTER, pos2(plot.min.x, top));
    widgets::role_text(&p, &tokens::READOUT_DISPLAY, &right, t.text_faint, Align2::RIGHT_CENTER, pos2(plot.max.x, top));
    // Grid: the center line and two verticals (the board's 40 and 80 percent).
    let mid = plot.center().y;
    p.line_segment([pos2(plot.min.x, mid), pos2(plot.max.x, mid)], Stroke::new(1.0, t.line_inset));
    for f in [0.4, 0.8] {
        let x = plot.min.x + plot.width() * f;
        p.line_segment([pos2(x, plot.min.y), pos2(x, plot.max.y)], Stroke::new(1.0, t.grid));
    }
    let points = shown.as_ref().map(|r| wave::trace(plot, &r.2)).unwrap_or_default();
    // The fill between the trace and the midline.
    let fill = t.signal.gamma_multiply(alpha::SCOPE_FILL);
    let mut mesh = Mesh::default();
    for w in points.windows(2) {
        let base = mesh.vertices.len() as u32;
        for v in [w[0], w[1], pos2(w[1].x, mid), pos2(w[0].x, mid)] {
            mesh.colored_vertex(v, fill);
        }
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    }
    p.add(Shape::mesh(mesh));
    out.hero.wave_points = points.len();
    p.add(Shape::line(points, Stroke::new(display_well::CURVE_STROKE, t.signal)));
    out.hero.scope = r4(rect);
    out.wells.push(super::WellRecord { name: "scope".into(), well: well.layout });
    out.lights = states;
}
