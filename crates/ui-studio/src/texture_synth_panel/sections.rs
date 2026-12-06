//! The module's own sections (README, Device anatomy C; the hero row's right column):
//!
//! - **Grains:** what each grain is. Time, Size, Shape and Pitch at size M, each with its derived
//!   sub-label ([`super::text`]), over its Random knob at size S (sub-label `spread`, `jumps` or
//!   `off`); MONO GRAINS, an option toggle, in the header.
//! - **Play:** how notes start grains (the header hint). Density at size M with its zone marks at
//!   48% and 52% (the trigger generator's three regions) and its stream as the sub-label,
//!   Velocity and Bend; then SEED (a momentary toggle: lit and on only while the pointer holds it),
//!   LATCH and FREEZE, each with a line on what it does (Seed's follows Density and Latch: with
//!   Latch on the Seed button does nothing). The lines wrap to their room.
//! - **Mix · Output:** Dry/Wet (`osc ↔ grains`), Reverb and Level at size M.

use super::{TextureLayout, text};
use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::help::Id;
use crate::instrument_editor::{self, CaptionRecord, Dev, ToggleRecord, finish, knob_at_sub, knob_row_with, panel, section_hint, section_label};
use crate::theme::TOKENS;
use crate::tokens::{self, knob as geo, layout as space};
use crate::widgets::{self, knob, r4, toggle};
use egui::{Align2, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};
use transit_dsp::plugins::texture_synth::view::{RANDOM_FROM, REGULAR_BELOW, Stream};

/// The header row of a section with a control in it (the dense height).
const HEADER_H: f32 = space::DENSE_CONTROL_HEIGHT;
const LABEL_GAP: f32 = 10.0;
/// The gap between the Grains rows, and the side insets of the Play and Mix panels.
const ROW_GAP: f32 = 8.0;
const INSET: f32 = 12.0;
/// The Play panel's knob slots: Density's holds its longest sub-label, Velocity's and Bend's
/// their label and value.
pub const DENSITY_SLOT: f32 = 88.0;
pub const VELOCITY_SLOT: f32 = 56.0;
pub const BEND_SLOT: f32 = 50.0;
/// The gap between a toggle and its line, and between the knobs and the toggles.
const LINE_GAP: f32 = 6.0;
const TOGGLES_GAP: f32 = 8.0;
/// Extra room in the Play panel for the toggles' lines when they wrap to two lines.
const PLAY_EXTRA: f32 = 6.0;
/// The Play section's hint.
pub const HINT: &str = "How notes start grains";
/// The toggles' labels.
pub const SEED: &str = "SEED";
pub const LATCH: &str = "LATCH";
pub const FREEZE: &str = "FREEZE";
pub const MONO: &str = "MONO GRAINS";
/// Latch's and Freeze's lines.
pub const LATCH_LINE: &str = "notes clock the grains";
pub const FREEZE_LINE: &str = "hold the cloud";

/// Density's zone marks: where the regular stream ends and the random one starts (percent of the
/// travel; the trigger generator's 0.48 and 0.52).
pub const ZONES: [f32; 2] = [REGULAR_BELOW, RANDOM_FROM];

fn grains_h() -> f32 {
    2.0 * space::PANEL_PADDING[0] + HEADER_H + LABEL_GAP + knob::cell_with(knob::Size::M, true).y + ROW_GAP + knob::cell_with(knob::Size::S, true).y
}

fn play_h() -> f32 {
    2.0 * space::PANEL_PADDING[0] + HEADER_H + ROW_GAP + knob::cell_with(knob::Size::M, true).y + PLAY_EXTRA
}

fn mix_h() -> f32 {
    2.0 * space::PANEL_PADDING[0] + HEADER_H + ROW_GAP + knob::cell_with(knob::Size::M, true).y
}

/// The column's least height.
pub fn height() -> f32 {
    grains_h() + space::PANEL_GAP + play_h() + space::PANEL_GAP + mix_h()
}

/// Seed's line: what holding the button does now (nothing with Latch on: the latch replaces it).
pub fn seed_line(stream: Stream, latched: bool) -> &'static str {
    if latched {
        "no effect with Latch on"
    } else if stream == Stream::OnePerNote {
        "press: one grain"
    } else {
        "held: grains flow"
    }
}

pub(crate) fn show(app: &mut StudioApp, ui: &mut Ui, dev: Dev, rect: Rect, lay: &mut EditorLayout, out: &mut TextureLayout) {
    let base = &mut out.base;
    // Grains.
    let gr = Rect::from_min_size(rect.min, vec2(rect.width(), grains_h()));
    let inner = panel(ui, gr, "grains", base);
    let head = Rect::from_min_size(inner.min, vec2(inner.width(), HEADER_H));
    section_label(ui, Rect::from_min_size(head.min + vec2(0.0, 5.0), head.size()), "Grains");
    let mw = toggle::width(ui, MONO);
    option(app, ui, dev, "mono_grains", MONO, Rect::from_min_size(pos2(head.max.x - mw, head.min.y), vec2(mw, HEADER_H)), lay, base);
    let (time, size, shape, pitch) = (dev.value(app, "time"), dev.value(app, "size"), dev.value(app, "shape"), dev.value(app, "pitch"));
    // The grain length is the displays' kept one (the hero drew them with the same values this frame).
    let (density, latched) = (dev.value(app, "density"), dev.on(app, "seed_latch"));
    let seconds = super::wells::cloud(ui.ctx(), dev.uid(), size, shape, density, latched).seconds;
    let subs = [text::time_sub(time), text::size_sub(seconds), text::shape_sub(shape), text::pitch_sub(pitch, app.ui.middle_c)];
    let row = Rect::from_min_max(pos2(inner.min.x, head.max.y + LABEL_GAP), inner.max);
    let items = [
        ("time", "Time", subs[0].as_str()),
        ("size", "Size", subs[1].as_str()),
        ("shape", "Shape", subs[2].as_str()),
        ("pitch", "Pitch", subs[3].as_str()),
    ];
    let h = knob_row_with(app, ui, dev, row, &items, knob::Size::M, lay, base);
    let randoms: Vec<String> =
        ["time_random", "size_random", "shape_random", "pitch_random"].iter().map(|p| text::random_sub(p, dev.value(app, p))).collect();
    let items = [
        ("time_random", "Random", randoms[0].as_str()),
        ("size_random", "Random", randoms[1].as_str()),
        ("shape_random", "Random", randoms[2].as_str()),
        ("pitch_random", "Random", randoms[3].as_str()),
    ];
    let row = Rect::from_min_max(pos2(inner.min.x, row.min.y + h + ROW_GAP), inner.max);
    knob_row_with(app, ui, dev, row, &items, knob::Size::S, lay, base);
    // Play.
    let pr = Rect::from_min_size(pos2(rect.min.x, gr.max.y + space::PANEL_GAP), vec2(rect.width(), play_h()));
    let inner = panel(ui, pr, "play", base);
    let inner = Rect::from_min_max(pos2(pr.min.x + INSET, inner.min.y), pos2(pr.max.x - INSET, inner.max.y));
    let head = Rect::from_min_size(inner.min, vec2(inner.width(), HEADER_H));
    let label = section_label(ui, Rect::from_min_size(head.min + vec2(0.0, 5.0), head.size()), "Play");
    section_hint(ui, head, label, HINT, "play", Id::TextureSynthNotes, dev, base);
    let latched = dev.on(app, "seed_latch");
    let stream = text::stream(dev.value(app, "density"), latched);
    let density_sub = text::density_sub(stream);
    let ky = head.max.y + ROW_GAP;
    let cell = knob::cell_with(knob::Size::M, true);
    let mut x = inner.min.x;
    for (param, label, sub, slot) in [
        ("density", "Density", density_sub.as_str(), DENSITY_SLOT),
        ("velocity", "Velocity", "sets level", VELOCITY_SLOT),
        ("bend_range", "Bend", "", BEND_SLOT),
    ] {
        knob_at_sub(app, ui, dev, (param, label, Some(sub)), knob::Size::M, pos2(x + (slot - cell.x) / 2.0, ky), lay, base);
        x += slot + 4.0;
    }
    if let Some(k) = base.knob("density") {
        out.sections.zones = zones(ui, k.knob.dial);
    }
    let col = Rect::from_min_max(pos2(x - 4.0 + TOGGLES_GAP, ky), pos2(inner.max.x, inner.max.y));
    toggles(app, ui, dev, col, seed_line(stream, latched), lay, out);
    // Mix · Output.
    let base = &mut out.base;
    let mr = Rect::from_min_max(pos2(rect.min.x, pr.max.y + space::PANEL_GAP), rect.max);
    let inner = panel(ui, mr, "mix", base);
    let inner = Rect::from_min_max(pos2(mr.min.x + INSET, inner.min.y), pos2(mr.max.x - INSET, inner.max.y));
    let head = Rect::from_min_size(inner.min, vec2(inner.width(), HEADER_H));
    section_label(ui, Rect::from_min_size(head.min + vec2(0.0, 5.0), head.size()), "Mix · Output");
    let row = Rect::from_min_max(pos2(inner.min.x, head.max.y + ROW_GAP), inner.max);
    knob_row_with(
        app,
        ui,
        dev,
        row,
        &[("dry_wet", "Dry/Wet", "osc ↔ grains"), ("reverb", "Reverb", ""), ("level", "Level", "")],
        knob::Size::M,
        lay,
        base,
    );
}

/// Density's zone marks on its dial (README, Knob: zone marks): `knob.zoneMark`, 2 px `text.faint`
/// ticks across the track at [`ZONES`], from radius 35 to 45 of the 100-unit box. Returns each
/// mark's ends.
fn zones(ui: &Ui, dial: [f32; 4]) -> Vec<[f32; 4]> {
    let t = &TOKENS;
    let d = Rect::from_min_max(pos2(dial[0], dial[1]), pos2(dial[2], dial[3]));
    let scale = d.width() / geo::BOX;
    let c = d.center();
    let at = |r: f32, deg: f32| -> Pos2 {
        let a = (deg - 90.0).to_radians();
        c + vec2(a.cos(), a.sin()) * r * scale
    };
    ZONES
        .iter()
        .map(|z| {
            let deg = knob::angle(*z);
            let (a, b) = (at(geo::ZONE_MARK_FROM, deg), at(geo::ZONE_MARK_TO, deg));
            ui.painter().line_segment([a, b], Stroke::new(geo::ZONE_MARK_STROKE, t.text_faint));
            [a.x, a.y, b.x, b.y]
        })
        .collect()
}

/// An option toggle that flips its parameter, with its help entry and MIDI Learn.
#[allow(clippy::too_many_arguments)]
fn option(
    app: &mut StudioApp,
    ui: &mut Ui,
    dev: Dev,
    id: &str,
    text: &str,
    at: Rect,
    lay: &mut EditorLayout,
    out: &mut instrument_editor::InstrumentLayout,
) {
    let on = dev.on(app, id);
    let mut c = instrument_editor::child(ui, at);
    let tg = toggle::show(&mut c, egui::Id::new(("texture_synth_toggle", dev.uid(), id)), text, toggle::Role::Option, on, true, Some(at.width()));
    finish(app, ui, dev, id, &tg.response, tg.toggled.then_some(if on { 0.0 } else { 1.0 }), lay);
    out.toggles.push(ToggleRecord { param: id.to_string(), toggle: tg.layout });
}

/// The Seed button (README, Momentary toggle): an option toggle that is on only while the pointer
/// that pressed it is held. A press writes Seed on and the release writes it off (wherever the
/// pointer is then); a value set by automation or MIDI shows lit and is left alone.
fn momentary(app: &mut StudioApp, ui: &mut Ui, dev: Dev, at: Rect, lay: &mut EditorLayout, out: &mut TextureLayout) {
    let id = egui::Id::new(("texture_synth_seed", dev.uid()));
    // It senses drags as well, so the press survives the pointer leaving it.
    let resp = ui.interact(at, id, Sense::click_and_drag());
    let held = id.with("held");
    let was = ui.data(|d| d.get_temp::<bool>(held)).unwrap_or(false);
    let down = resp.is_pointer_button_down_on();
    ui.data_mut(|d| d.insert_temp(held, down));
    let new = match (was, down) {
        (false, true) => Some(1.0),
        (true, false) => Some(0.0),
        _ => None,
    };
    let lit = new.map_or_else(|| dev.on(app, "seed"), |v| v >= 0.5);
    let layout = toggle::paint(ui.painter(), at, SEED, toggle::Role::Option, lit, true);
    finish(app, ui, dev, "seed", &resp, new, lay);
    out.base.toggles.push(ToggleRecord { param: "seed".to_string(), toggle: layout });
    out.sections.seed = Some((r4(at), lit));
}

/// SEED, LATCH and FREEZE stacked in `col`, each with its line on the right (wrapped to the room
/// left, left-aligned, centered on its toggle), the rows spread over the column's height.
fn toggles(app: &mut StudioApp, ui: &mut Ui, dev: Dev, col: Rect, seed: &str, lay: &mut EditorLayout, out: &mut TextureLayout) {
    let t = &TOKENS;
    let tw = [SEED, LATCH, FREEZE].iter().map(|s| toggle::width(ui, s)).fold(0.0, f32::max);
    let pitch = col.height() / 3.0;
    let line_h = instrument_editor::caption_line_h(ui);
    let room = col.width() - tw - LINE_GAP;
    for (i, (label, param, line)) in
        [(SEED, "seed", seed), (LATCH, "seed_latch", LATCH_LINE), (FREEZE, "freeze", FREEZE_LINE)].into_iter().enumerate()
    {
        let cy = col.min.y + pitch * (i as f32 + 0.5);
        let at = Rect::from_min_size(pos2(col.min.x, cy - tokens::toggle::HEIGHT / 2.0), vec2(tw, tokens::toggle::HEIGHT));
        if param == "seed" {
            momentary(app, ui, dev, at, lay, out);
        } else {
            option(app, ui, dev, param, label, at, lay, &mut out.base);
        }
        let lines = instrument_editor::caption_lines(ui, line, room);
        let top = cy - lines.len() as f32 * line_h / 2.0;
        let mut all = Rect::NOTHING;
        let mut rec = Vec::new();
        for (k, l) in lines.iter().enumerate() {
            let r = widgets::role_text(
                ui.painter(),
                &tokens::LABEL_CAPTION,
                l,
                t.text_faint,
                Align2::LEFT_TOP,
                pos2(at.max.x + LINE_GAP, top + k as f32 * line_h),
            );
            all = all.union(r);
            rec.push((l.to_string(), r4(r)));
        }
        let resp = ui.interact(all, egui::Id::new(("texture_synth_line", dev.uid(), param)), Sense::hover());
        if let Some(h) = super::help(param) {
            crate::help::hover(ui, &resp, h);
        }
        out.base.captions.push(CaptionRecord { owner: param.to_string(), text: line.to_string(), rect: r4(all), lines: rec });
    }
}
