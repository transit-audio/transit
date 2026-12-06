//! The hero row's Cloud panel (README, Device anatomy B): the bank and what the notes do, the wave
//! well with the bank's strip, the grain lane, the Time/Size pad, the grain envelope well, and the
//! Bank and Quality pickers.
//!
//! - **Header:** `CLOUD`, the bank the value selects (`Bank 3`, or `Bank 3 or 4` on the line
//!   between two banks: the synth keeps the one it came from), and a line on what the gate does at
//!   the current Density, Seed and Latch ([`super::text::description`]).
//! - **Displays** ([`super::wells`]): the wave well over the grain lane on the left; on the right
//!   the family's XY pad on Time (across) and Size (up), the same parameters as their knobs, with
//!   routes as trails and the grains' random range as a `mod` band box (the random spread band),
//!   and under it the grain envelope well.
//! - **Pickers** ([`super::pickers`]): Bank, twelve number-only buttons, a click writing that
//!   bank's center; Quality, four buttons with their resolution tags.

use super::pickers::{self, ButtonState, Row};
use super::wells::{self, LANE_H, WAVE_H};
use super::{TextureLayout, text};
use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::help::Id;
use crate::instrument_editor::hero::{self as shared, MODEL_GAP, PAD, PAD_READOUT, PadSpec};
use crate::instrument_editor::{Dev, panel, ring_depth, section_label};
use crate::theme::TOKENS;
use crate::tokens::{self, alpha, layout as space};
use crate::widgets::{self, display_well, r4};
use egui::{Align2, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};
use transit_dsp::plugins::macro_osc::matrix::dst;
use transit_dsp::plugins::texture_synth::QUALITIES;

const HEADER_H: f32 = 26.0;
/// The gap between the wave well and the grain lane.
const WELL_GAP: f32 = 8.0;
/// The random band box's least thickness on the pad.
const BAND_MIN: f32 = 4.0;

/// The Bank buttons: no tag, the number, the tooltip.
pub const BANK_BUTTONS: [(&str, &str, &str); 12] = [
    ("", "01", "Bank 1"),
    ("", "02", "Bank 2"),
    ("", "03", "Bank 3"),
    ("", "04", "Bank 4"),
    ("", "05", "Bank 5"),
    ("", "06", "Bank 6"),
    ("", "07", "Bank 7"),
    ("", "08", "Bank 8"),
    ("", "09", "Bank 9"),
    ("", "10", "Bank 10"),
    ("", "11", "Bank 11"),
    ("", "12", "Bank 12"),
];

/// The Quality buttons: the resolution tag, the name, the tooltip (the oscillator's and the grains'
/// resolution, `Synth::render_block`).
pub const QUALITY_BUTTONS: [(&str, &str, &str); 4] = [
    (text::QUALITY_TAGS[0], QUALITIES[0], "Dirty Tape: a 4-bit oscillator and 4-bit grains"),
    (text::QUALITY_TAGS[1], QUALITIES[1], "Clean Tape: a 16-bit oscillator and 6-bit grains"),
    (text::QUALITY_TAGS[2], QUALITIES[2], "Vintage Digital: a 7-bit oscillator and 7-bit grains"),
    (text::QUALITY_TAGS[3], QUALITIES[3], "Digital: a 16-bit oscillator and 16-bit grains"),
];

/// The display row: the wave well over the grain lane.
pub fn display_h() -> f32 {
    WAVE_H + WELL_GAP + LANE_H
}

/// The Cloud panel's height.
pub fn height() -> f32 {
    space::PANEL_PADDING[0]
        + HEADER_H
        + space::PANEL_GAP
        + display_h()
        + space::PANEL_GAP
        + 2.0 * pickers::height()
        + 2.0 * MODEL_GAP
        + space::PANEL_PADDING[0]
}

/// Each Bank button's state at Bank `percent`: the bank it selects lit, or the two on its line.
pub fn bank_states(percent: f32) -> [ButtonState; 12] {
    let (lo, hi) = text::banks(percent);
    std::array::from_fn(|k| match (k == lo, k == hi) {
        (true, true) => ButtonState::On,
        (true, false) | (false, true) => ButtonState::Either,
        _ => ButtonState::Off,
    })
}

pub(crate) fn show(app: &mut StudioApp, ui: &mut Ui, dev: Dev, rect: Rect, lay: &mut EditorLayout, out: &mut TextureLayout) {
    let t = &TOKENS;
    let inner = panel(ui, rect, "cloud", &mut out.base);
    out.base.hero.panel = r4(rect);
    let label = section_label(ui, Rect::from_min_size(inner.min + vec2(0.0, 6.0), vec2(inner.width(), HEADER_H)), "Cloud");
    let bank = dev.value(app, "feedback");
    let latched = dev.on(app, "seed_latch");
    let stream = text::stream(dev.value(app, "density"), latched);
    // The header: the bank and what the gate does.
    out.cloud.bank_text = text::bank_text(bank);
    out.base.hero.model_name = out.cloud.bank_text.clone();
    let r = widgets::role_text(
        ui.painter(),
        &tokens::LABEL_HERO,
        &out.cloud.bank_text,
        t.text,
        Align2::LEFT_CENTER,
        pos2(label.max.x + 10.0, label.center().y),
    );
    out.base.hero.model_rect = r4(r);
    let desc = text::description(stream, dev.on(app, "seed") && !latched);
    let dx = r.max.x + 14.0;
    let clip =
        ui.painter().with_clip_rect(Rect::from_min_max(pos2(dx, label.min.y), pos2(inner.max.x, label.max.y)).intersect(ui.painter().clip_rect()));
    let d = widgets::role_text(&clip, &tokens::LABEL_CONTROL, &desc, t.text_muted, Align2::LEFT_CENTER, pos2(dx, label.center().y));
    out.base.hero.model_desc = desc;
    out.base.hero.model_desc_rect = r4(d);
    // The displays.
    let y = inner.min.y + HEADER_H + space::PANEL_GAP;
    let pad_x = inner.max.x - PAD;
    let left = Rect::from_min_max(pos2(inner.min.x, y), pos2(pad_x - space::PANEL_GAP, y + display_h()));
    let (size, shape, density, time, random) =
        (dev.value(app, "size"), dev.value(app, "shape"), dev.value(app, "density"), dev.value(app, "time"), dev.value(app, "time_random"));
    let cloud = wells::cloud(ui.ctx(), dev.uid(), size, shape, density, latched);
    let p = ui.painter().clone();
    let wave_r = Rect::from_min_size(left.min, vec2(left.width(), WAVE_H));
    let w = wells::Wave { bank, drawn: text::banks(bank).0, time, random, route: ring_depth(app, dev, dst::HARMONICS) };
    out.cloud.wave = wells::wave(&p, wave_r, &w);
    hover(ui, dev, wave_r, "wave", Id::TextureSynthWaveWell);
    let lane_r = Rect::from_min_size(pos2(left.min.x, wave_r.max.y + WELL_GAP), vec2(left.width(), LANE_H));
    out.cloud.lane = wells::lane(&p, lane_r, &cloud, stream, latched, dev.on(app, "freeze"));
    hover(ui, dev, lane_r, "lane", Id::TextureSynthGrainLane);
    let pad_r = Rect::from_min_size(pos2(pad_x, y), vec2(PAD, PAD));
    let spec = PadSpec {
        params: ["time", "size"],
        dests: [dst::HARMONICS, dst::TIMBRE],
        labels: ["TIME →".to_string(), "↑ SIZE".to_string()],
        letters: ["T", "S"],
        help: Id::TextureSynthPad,
        salt: "texture_synth_pad",
    };
    shared::pad(app, ui, dev, pad_r, spec, &mut out.base);
    out.cloud.pad_band = pad_band(&p, pad_r, (time, random), (size, dev.value(app, "size_random")));
    let env_r = Rect::from_min_max(pos2(pad_x, pad_r.max.y + 6.0 + PAD_READOUT + space::PANEL_GAP), pos2(inner.max.x, y + display_h()));
    out.cloud.envelope = wells::envelope(&p, env_r, &cloud, shape);
    hover(ui, dev, env_r, "envelope", Id::TextureSynthEnvelopeWell);
    // The pickers.
    let py = y + display_h() + space::PANEL_GAP;
    let states = bank_states(bank);
    let bank_row = Row {
        label: "Bank",
        param: "feedback",
        buttons: &BANK_BUTTONS,
        states: &states,
        write: text::bank_center,
        help: Id::TextureSynthBank,
        salt: "texture_synth_bank",
    };
    let (l, b) = pickers::row(app, ui, dev, Rect::from_min_size(pos2(inner.min.x, py), vec2(inner.width(), pickers::height())), &bank_row, lay);
    out.cloud.row_labels.push(l);
    out.cloud.banks = b;
    let quality = dev.index(app, "quality");
    let qstates: [ButtonState; 4] = std::array::from_fn(|k| if k == quality { ButtonState::On } else { ButtonState::Off });
    let quality_row = Row {
        label: "Quality",
        param: "quality",
        buttons: &QUALITY_BUTTONS,
        states: &qstates,
        write: |k| k as f32,
        help: Id::TextureSynthQuality,
        salt: "texture_synth_quality",
    };
    let qy = py + pickers::height() + 2.0 * MODEL_GAP;
    let (l, q) = pickers::row(app, ui, dev, Rect::from_min_size(pos2(inner.min.x, qy), vec2(inner.width(), pickers::height())), &quality_row, lay);
    out.cloud.row_labels.push(l);
    out.cloud.qualities = q;
}

/// A display's help entry.
fn hover(ui: &mut Ui, dev: Dev, rect: Rect, name: &str, id: Id) {
    let resp = ui.interact(rect, egui::Id::new(("texture_synth_well", dev.uid(), name)), Sense::hover());
    crate::help::hover(ui, &resp, id);
}

/// The grains' random range on the pad: Time's across and Size's up (each knob and its Random, in
/// percent) as a `mod` band at `alpha.modBand` with a dashed edge, at least [`BAND_MIN`] thick;
/// `None` when neither Random is set.
fn pad_band(p: &egui::Painter, pad: Rect, time: (f32, f32), size: (f32, f32)) -> Option<[f32; 4]> {
    let t = &TOKENS;
    let (tl, th) = transit_dsp::plugins::texture_synth::view::spread(time.0 / 100.0, time.1 / 100.0);
    let (sl, sh) = transit_dsp::plugins::texture_synth::view::spread(size.0 / 100.0, size.1 / 100.0);
    if th - tl < 1e-3 && sh - sl < 1e-3 {
        return None;
    }
    let plot = pad.shrink(1.0);
    let a = display_well::to_screen(plot, [tl, sl]);
    let b = display_well::to_screen(plot, [th, sh]);
    let mut r = Rect::from_two_pos(a, b);
    if r.width() < BAND_MIN {
        r = r.expand2(vec2((BAND_MIN - r.width()) / 2.0, 0.0));
    }
    if r.height() < BAND_MIN {
        r = r.expand2(vec2(0.0, (BAND_MIN - r.height()) / 2.0));
    }
    let r = r.intersect(plot);
    p.rect_filled(r, 0.0, t.modulation.gamma_multiply(alpha::MOD_BAND));
    let e = r.shrink(0.5);
    p.extend(Shape::dashed_line(
        &[e.left_top(), e.right_top(), e.right_bottom(), e.left_bottom(), e.left_top()],
        Stroke::new(1.0, t.modulation.gamma_multiply(wells::RANDOM_EDGE)),
        2.0,
        2.0,
    ));
    Some(r4(r))
}
