//! The sections row (README, Device anatomy C): the selected pad's zone basics, which ADR 0041's
//! panel note puts in the Pads view ("the selected pad's waveform and six controls beside it";
//! a pad edits its bound zone). Two panels named from the README's Sampler row:
//!
//! - **Playback:** Level and Pan (the zone slot's `zoneNNN_level` and `zoneNNN_pan`, through
//!   `mix.sampler_control`), Tune and Fine (the zone's transpose and cents), size M in knob slots
//!   of up to 84 px 8 apart (the Compressor's), then a 1 px `line` divider with 8 either side and a
//!   column with the trigger mode as a segmented control (One-shot, Gate) and Reverse and Key track
//!   as option toggles (through `mix.sampler_zone_edit`).
//! - **Amp Envelope:** Attack, Decay, Sustain, Release (`mix.sampler_zone_edit`).
//! - **Output** (#753): the instrument-wide Output level (the Sampler's table parameter `output`,
//!   -48 to 12 dB, default -12 dB, applied after the zones are summed), one size M knob in the same
//!   slot, last in the row. It edits the instrument, not the selection: it stays live with an empty
//!   pad or no zone, follows its automation lane, and writes through the built-in parameter path
//!   (one undo step per gesture, MIDI Learn on its context menu) as every device knob does. The
//!   row is shared by the three views, so Output shows on every one of them.
//!
//! The ranges are ADR 0041's; the time knobs take the legacy Sampler's log tapers (their floors,
//! 0.1 ms and 1 ms, are the knobs'; a zone's zero is set by the command). A knob's drag or wheel
//! gesture is one undo step. With an empty pad selected the row is at 40 % (`alpha.disabledSection`)
//! and takes no input: there is no zone to edit until a sample is dropped on the pad.
//!
//! The waveform with start and end handles (the README's Sampler hero) waits for its board; so do
//! the shaper's filter and LFOs (the slot controls behind `zoneNNN_`).

use super::{KnobRecord, PadData, SamplerLayout, behavior, panel, section_label};
use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::device_editor::{Dev, bipolar, child, knob_value};
use crate::theme::TOKENS;
use crate::tokens::{self, layout as space};
use crate::widgets::{knob, r4, segmented, toggle};
use egui::{Rect, Stroke, Ui, pos2, vec2};
use transit_dsp::{ParamInfo, Taper, Unit};
use transit_model::sampler_patch::{PatchV1, PlayMode, ZoneEntry};

/// A knob's slot at the design width and the gap between slots (the Compressor's 84 and 8).
pub const SLOT: f32 = 84.0;
pub const SLOT_GAP: f32 = 8.0;
/// The divider and the room either side of it (the Macro Oscillator's Filter card's).
pub const DIVIDER_GAP: f32 = 8.0;
/// The Playback column's least width (the trigger segments at their text and the two toggles).
pub const COLUMN_MIN: f32 = 128.0;
/// The label above a knob row and the gap under it (the Macro Oscillator's sections).
pub const LABEL_GAP: f32 = 10.0;
/// The column's rows' gap.
pub const ROW_GAP: f32 = 8.0;
/// The trigger modes in the order of the ADR's mockup.
pub const MODES: [&str; 2] = ["One-shot", "Gate"];

const fn param(id: &'static str, name: &'static str, min: f32, max: f32, default: f32, unit: Unit, taper: Taper) -> ParamInfo {
    ParamInfo { id, name, min, max, default, unit, taper, choices: &[], group: "", note_labels: None }
}

/// The zone fields the knobs edit (ADR 0041's ranges and new-pad defaults).
pub static TRANSPOSE: ParamInfo = param("transpose", "Tune", -48.0, 48.0, 0.0, Unit::Semitones, Taper::Linear);
pub static CENTS: ParamInfo = param("cents", "Fine", -100.0, 100.0, 0.0, Unit::Cents, Taper::Linear);
pub static ATTACK: ParamInfo = param("attack_ms", "Attack", 0.1, 5000.0, 1.0, Unit::Ms, Taper::Log);
pub static DECAY: ParamInfo = param("decay_ms", "Decay", 1.0, 10_000.0, 300.0, Unit::Ms, Taper::Log);
pub static SUSTAIN: ParamInfo = param("sustain", "Sustain", 0.0, 100.0, 100.0, Unit::Percent, Taper::Linear);
pub static RELEASE: ParamInfo = param("release_ms", "Release", 1.0, 10_000.0, 150.0, Unit::Ms, Taper::Log);

/// Every field a zone knob edits (the entry tests read each one's value field).
#[cfg(test)]
pub(crate) fn knob_fields() -> Vec<&'static ParamInfo> {
    playback_fields().iter().chain(amp_fields().iter()).map(|f| f.info).collect()
}

/// Which store a knob writes.
#[derive(Clone, Copy)]
enum Store {
    /// A slot control (`zoneNNN_<id>`), by its dsp field.
    Slot(usize),
    /// A zone playback field.
    Playback,
}

struct Field {
    info: &'static ParamInfo,
    label: &'static str,
    store: Store,
}

fn playback_fields() -> [Field; 4] {
    use transit_dsp::plugins::sampler::{FIELD_LEVEL, FIELD_PAN, field_info};
    let level = field_info(FIELD_LEVEL).unwrap_or(&TRANSPOSE);
    let pan = field_info(FIELD_PAN).unwrap_or(&TRANSPOSE);
    [
        Field { info: level, label: "Level", store: Store::Slot(FIELD_LEVEL) },
        Field { info: pan, label: "Pan", store: Store::Slot(FIELD_PAN) },
        Field { info: &TRANSPOSE, label: "Tune", store: Store::Playback },
        Field { info: &CENTS, label: "Fine", store: Store::Playback },
    ]
}

fn amp_fields() -> [Field; 4] {
    [
        Field { info: &ATTACK, label: "Attack", store: Store::Playback },
        Field { info: &DECAY, label: "Decay", store: Store::Playback },
        Field { info: &SUSTAIN, label: "Sustain", store: Store::Playback },
        Field { info: &RELEASE, label: "Release", store: Store::Playback },
    ]
}

/// The value a field reads from the zone (or its slot control in the patch).
fn read(patch: &PatchV1, zone: &ZoneEntry, f: &Field) -> f32 {
    let v = match f.store {
        Store::Slot(field) => {
            let id = transit_dsp::plugins::sampler::slot_id(usize::from(zone.id), field).unwrap_or_default();
            patch.controls.get(&id).copied().unwrap_or(f.info.default)
        }
        Store::Playback => match f.info.id {
            "transpose" => zone.transpose,
            "cents" => zone.cents,
            "attack_ms" => zone.attack_ms,
            "decay_ms" => zone.decay_ms,
            "sustain" => zone.sustain * 100.0,
            "release_ms" => zone.release_ms,
            _ => f.info.default,
        },
    };
    f.info.clamp(v)
}

/// The row's height.
pub fn height(p: &egui::Painter) -> f32 {
    2.0 * space::PANEL_PADDING[0] + super::line_h(p, &tokens::LABEL_SECTION) + LABEL_GAP + knob::cell(knob::Size::M).y
}

/// The knob slot at row width `w`: up to [`SLOT`], shrinking with the row once the column is at its
/// least. Nine slots: Playback's four, Amp Envelope's four and Output's one.
pub fn slot_at(w: f32) -> f32 {
    let fixed = 2.0 * space::PANEL_GAP + 6.0 * space::PANEL_PADDING[1] + 2.0 * DIVIDER_GAP + 1.0 + COLUMN_MIN + 6.0 * SLOT_GAP;
    ((w - fixed) / 9.0).min(SLOT)
}

/// The row's split at width `w`: the knob slot and the Playback, Amp Envelope and Output panels'
/// widths (Playback takes what the other two leave).
pub fn widths(w: f32) -> (f32, f32, f32, f32) {
    let slot = slot_at(w);
    let amp = 4.0 * slot + 3.0 * SLOT_GAP + 2.0 * space::PANEL_PADDING[1];
    let output = slot + 2.0 * space::PANEL_PADDING[1];
    (slot, w - 2.0 * space::PANEL_GAP - amp - output, amp, output)
}

/// Draws the row into `rect`; returns its height.
pub(crate) fn show(
    app: &mut StudioApp,
    ui: &mut Ui,
    dev: Dev,
    patch: &PatchV1,
    pad: Option<&PadData>,
    rect: Rect,
    lay: &mut EditorLayout,
    out: &mut SamplerLayout,
) -> f32 {
    show_zone(app, ui, dev, patch, pad.and_then(|d| d.zone.as_ref()), rect, lay, out)
}

/// Draws the row for `zone` (the Instrument view's selected zone; `None`: the row at 40 percent,
/// inert) into `rect`; returns its height.
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_zone(
    app: &mut StudioApp,
    ui: &mut Ui,
    dev: Dev,
    patch: &PatchV1,
    zone: Option<&ZoneEntry>,
    rect: Rect,
    lay: &mut EditorLayout,
    out: &mut SamplerLayout,
) -> f32 {
    let t = &TOKENS;
    let zone = zone.cloned();
    let (slot, play_w, amp_w, out_w) = widths(rect.width());
    let knobs_w = 4.0 * slot + 3.0 * SLOT_GAP;
    let play_r = Rect::from_min_size(rect.min, vec2(play_w, rect.height()));
    let amp_r = Rect::from_min_size(pos2(play_r.max.x + space::PANEL_GAP, rect.min.y), vec2(amp_w, rect.height()));
    let out_r = Rect::from_min_size(pos2(amp_r.max.x + space::PANEL_GAP, rect.min.y), vec2(out_w, rect.height()));
    let play_in = panel(ui, play_r, "playback", out);
    let amp_in = panel(ui, amp_r, "amp", out);
    let out_in = panel(ui, out_r, "output", out);
    out.knobs.clear();
    // Output edits the instrument, not the selection: drawn outside the dimmed body.
    {
        let p = ui.painter().clone();
        section_label(&p, out_in.min, "Output");
        let row_y = out_in.min.y + super::line_h(&p, &tokens::LABEL_SECTION) + LABEL_GAP;
        output_knob(app, ui, dev, pos2(out_in.min.x, row_y), slot, lay, out);
    }
    let mut body = child(ui, rect);
    if zone.is_none() {
        body.multiply_opacity(tokens::alpha::DISABLED_SECTION);
        body.disable();
    }
    let p = body.painter().clone();
    let label_h = super::line_h(&p, &tokens::LABEL_SECTION);
    section_label(&p, play_in.min, "Playback");
    section_label(&p, amp_in.min, "Amp Envelope");
    let row_y = play_in.min.y + label_h + LABEL_GAP;
    let shown = zone.clone().unwrap_or_default();
    for (row_x, fields) in [(play_in.min.x, playback_fields()), (amp_in.min.x, amp_fields())] {
        for (i, f) in fields.iter().enumerate() {
            let at = pos2(row_x + i as f32 * (slot + SLOT_GAP), row_y);
            knob_at(app, &mut body, dev, patch, &shown, zone.is_some(), f, at, slot, lay, out);
        }
    }
    // The divider and the column.
    let dx = play_in.min.x + knobs_w + DIVIDER_GAP;
    let cell_h = knob::cell(knob::Size::M).y;
    p.line_segment([pos2(dx + 0.5, row_y), pos2(dx + 0.5, row_y + cell_h)], Stroke::new(1.0, t.line));
    out.divider = r4(Rect::from_min_size(pos2(dx, row_y), vec2(1.0, cell_h)));
    let cx = dx + 1.0 + DIVIDER_GAP;
    let col_w = (play_in.max.x - cx).max(0.0);
    let mut c = child(&mut body, Rect::from_min_size(pos2(cx, row_y), vec2(col_w, segmented::HEIGHT)));
    let mode = segmented::show(&mut c, egui::Id::new(("sampler_mode", dev.uid())), &MODES, usize::from(shown.mode == PlayMode::Gate), Some(col_w));
    let ty = row_y + segmented::HEIGHT + ROW_GAP;
    let rw = toggle::width(&body, "Reverse");
    let mut c = child(&mut body, Rect::from_min_size(pos2(cx, ty), vec2(rw, tokens::toggle::HEIGHT)));
    let rev =
        toggle::show(&mut c, egui::Id::new(("sampler_reverse", dev.uid())), "Reverse", toggle::Role::Option, shown.reverse, zone.is_some(), None);
    let kw = toggle::width(&body, "Key track");
    let mut c = child(&mut body, Rect::from_min_size(pos2(cx + rw + SLOT_GAP, ty), vec2(kw, tokens::toggle::HEIGHT)));
    let key = toggle::show(
        &mut c,
        egui::Id::new(("sampler_key_track", dev.uid())),
        "Key track",
        toggle::Role::Option,
        shown.key_tracking,
        zone.is_some(),
        None,
    );
    out.mode = Some(mode.layout);
    out.reverse = Some(rev.layout);
    out.key_track = Some(key.layout);
    if let Some(z) = &zone {
        if let Some(m) = mode.picked {
            behavior::zone_once(app, dev, z.id, serde_json::json!({"playback": {"mode": if m == 1 { "gate" } else { "one_shot" }}}));
        }
        if rev.toggled {
            behavior::zone_once(app, dev, z.id, serde_json::json!({"playback": {"reverse": !z.reverse}}));
        }
        if key.toggled {
            behavior::zone_once(app, dev, z.id, serde_json::json!({"playback": {"key_tracking": !z.key_tracking}}));
        }
    }
    rect.height()
}

/// The id of zone field `field`'s knob on the insert `uid` (its value field is `id.with("editing")`).
pub fn knob_id(uid: u64, field: &str) -> egui::Id {
    egui::Id::new(("sampler_knob", uid, field))
}

/// The id of the Output knob on the insert `uid` (its value field is `id.with("editing")`).
pub fn output_knob_id(uid: u64) -> egui::Id {
    egui::Id::new(("sampler_output_knob", uid))
}

/// The Output knob (size M) centered in its slot at `at`: the instrument's table parameter, read
/// and written as every device knob is (its automation, else the insert's value, else -12 dB).
fn output_knob(app: &mut StudioApp, ui: &mut Ui, dev: Dev, at: egui::Pos2, slot: f32, lay: &mut EditorLayout, out: &mut SamplerLayout) {
    use transit_dsp::plugins::sampler::OUTPUT_PARAM;
    let size = knob::Size::M;
    let cw = knob::cell(size).x;
    let cell = Rect::from_min_size(pos2(at.x + (slot - cw) / 2.0, at.y), knob::cell(size));
    let Some(p) = dev.param(OUTPUT_PARAM) else { return };
    let v = dev.value(app, OUTPUT_PARAM);
    let text = crate::middle_c::param_text(p, v, app.ui.middle_c);
    let entry = crate::device_editor::entry_text(p, v, app.ui.middle_c);
    let k = knob::Knob {
        size,
        label: p.name,
        value_text: &text,
        edit_text: Some(&entry),
        round_text: None,
        value: p.to_normalized(v),
        default: p.to_normalized(p.default),
        bipolar: bipolar(p),
        modulation: None,
        disabled: false,
        sub: None,
        live: None,
    };
    let mut c = child(ui, cell);
    let shown = knob::show(&mut c, output_knob_id(dev.uid()), &k);
    let new = knob_value(p, &shown, app.ui.middle_c);
    if shown.wheeled {
        app.builtin_editor.devices.wheel_now = true;
    }
    if let Some(ctl) = crate::midi_learn::plugin_control(dev.key.1, p.id) {
        let resp = &shown.response;
        crate::chrome::context_menu(resp, app.learn_checks(dev.key.0, &ctl))
            .id(resp.id.with("learn_ctx"))
            .show(|ui| app.midi_learn_menu(ui, dev.key.0, ctl.clone()));
        crate::midi_learn::mark(app, c.painter(), resp.rect, dev.key.0, ctl);
    }
    crate::help::hover(&c, &shown.response, crate::help::Id::SamplerOutput);
    if let Some(n) = new {
        crate::device_editor::set(app, dev, p.id, n);
    }
    let value = crate::middle_c::param_text(p, new.map_or(v, |n| p.clamp(n)), app.ui.middle_c);
    lay.rows.push(crate::builtin_editor::RowLayout { param: p.id.to_string(), control: r4(cell), value: value.clone() });
    out.knobs.push(KnobRecord { field: p.id.to_string(), label: p.name.to_string(), value, knob: shown.layout });
}

/// One knob (size M) centered in its slot at `at`.
#[allow(clippy::too_many_arguments)]
fn knob_at(
    app: &mut StudioApp,
    ui: &mut Ui,
    dev: Dev,
    patch: &PatchV1,
    zone: &ZoneEntry,
    live: bool,
    f: &Field,
    at: egui::Pos2,
    slot: f32,
    lay: &mut EditorLayout,
    out: &mut SamplerLayout,
) {
    let size = knob::Size::M;
    let cw = knob::cell(size).x;
    let cell = Rect::from_min_size(pos2(at.x + (slot - cw) / 2.0, at.y), knob::cell(size));
    let p = f.info;
    let v = read(patch, zone, f);
    let text = crate::middle_c::param_text(p, v, app.ui.middle_c);
    let entry = crate::device_editor::entry_text(p, v, app.ui.middle_c);
    let k = knob::Knob {
        size,
        label: f.label,
        value_text: &text,
        edit_text: Some(&entry),
        round_text: None,
        value: p.to_normalized(v),
        default: p.to_normalized(p.default),
        bipolar: bipolar(p),
        modulation: None,
        disabled: !live,
        sub: None,
        live: None,
    };
    let id = knob_id(dev.uid(), p.id);
    // A value typed for another zone (the selected pad or slice changed while it was typed) is
    // dropped: a knob's value field commits on Enter or a click elsewhere (#484), and never to a
    // zone it was not typed for.
    let typed_for = id.with("zone");
    let now = live.then_some(zone.id);
    ui.data_mut(|d| {
        if d.get_temp::<Option<u16>>(typed_for) != Some(now) {
            d.remove::<String>(id.with("editing"));
        }
        d.insert_temp(typed_for, now);
    });
    let mut c = child(ui, cell);
    let shown = knob::show(&mut c, id, &k);
    let new = if live { knob_value(p, &shown, app.ui.middle_c) } else { None };
    if shown.wheeled {
        app.builtin_editor.devices.wheel_now = true;
    }
    let mut value = text.clone();
    if let Some(n) = new.map(|n| p.clamp(n)).filter(|n| (n - v).abs() > f32::EPSILON) {
        match f.store {
            Store::Slot(field) => {
                if let Some(id) = transit_dsp::plugins::sampler::slot_id(usize::from(zone.id), field) {
                    behavior::control(app, dev, &id, n);
                }
            }
            Store::Playback => {
                let x = if p.id == "sustain" { n / 100.0 } else { n };
                let mut fields = serde_json::Map::new();
                fields.insert(p.id.to_string(), serde_json::json!(x));
                behavior::zone_merged(app, dev, zone.id, p.id, serde_json::json!({ "playback": fields }));
            }
        }
        value = crate::middle_c::param_text(p, n, app.ui.middle_c);
    }
    lay.rows.push(crate::builtin_editor::RowLayout { param: format!("zone{:03}_{}", zone.id + 1, p.id), control: r4(cell), value: value.clone() });
    out.knobs.push(KnobRecord { field: p.id.to_string(), label: f.label.to_string(), value, knob: shown.layout });
}
