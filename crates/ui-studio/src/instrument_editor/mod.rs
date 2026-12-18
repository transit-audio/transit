//! What the family of instrument editors in the design language shares (#326, #778): the
//! records a panel keeps of what it drew ([`InstrumentLayout`] and its parts), the controls every
//! panel draws through (a knob, a row of knobs, a panel card, a section label, the write and
//! record of a control: [`knob_at`], [`knob_row`], [`panel`], [`section_label`], [`finish`]), the
//! modulation matrix's reading (a [`Route`], a knob's ring and marker scale: [`reach`]), the footer, the Shaper
//! ([`shaper`]) and Modulation ([`modulation`]) sections, the hero's pad and model picker
//! ([`hero`]), the marks drawn on and between controls ([`marks`]: the range map, the knob scale
//! mark, the flow arrow) and the worker that renders a hero well's picture ([`preview`]).
//!
//! The family's instruments share the Shaper's and the matrix's parameter ids (#243); what differs
//! by instrument (the help entries, which knob a destination is, the destinations' names and
//! groups, the formula) is its [`Family`], found by plug-in id ([`family`]). The Macro Oscillator
//! was the first of the family (326-M), the Resonator the second (#778).

pub(crate) mod hero;
pub mod marks;
pub(crate) mod modulation;
pub(crate) mod preview;
#[cfg(test)]
mod preview_tests;
pub(crate) mod reach;
pub(crate) mod shaper;
pub(crate) mod strike_well;
#[cfg(test)]
mod strike_well_tests;

use crate::StudioApp;
use crate::builtin_editor::{EditorLayout, RowLayout};
use crate::device_editor::title_bar::TitleLayout;
pub(crate) use crate::device_editor::{Dev, Lead, bipolar, child, dropdown, set, value_at};
use crate::theme::TOKENS;
use crate::tokens::{self, layout as space, radius};
use crate::widgets::{self, knob, r4};
use egui::{Align2, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use transit_dsp::plugins::macro_osc::matrix::ROWS;
use transit_dsp::plugins::macro_osc::row_param;

pub use modulation::{ChipRecord, RouteRecord};
pub(crate) use shaper::segments;

/// What a family member tells the shared sections about itself.
pub(crate) struct Family {
    /// The help entry of a control, by parameter id.
    pub help: fn(&str) -> Option<crate::help::Id>,
    /// The matrix destination a knob's parameter is (`None`: no destination modulates it).
    pub destination_of: fn(&str) -> Option<usize>,
    /// A destination's group (the routing row's prefix) and its name without the group.
    pub group_of: fn(usize) -> (&'static str, &'static str),
    /// The destinations' names, in the order of the `mod<n>_dest` choices.
    pub destinations: &'static [&'static str],
    /// The formula over the routing rows and its help entry.
    pub formula: &'static str,
    pub formula_help: crate::help::Id,
    /// The help entry of the sections' TRANSIT EXTENSION tag.
    pub addition_help: crate::help::Id,
}

/// The family member `plugin` is (the Macro Oscillator for any other id).
pub(crate) fn family(plugin: &str) -> &'static Family {
    match plugin {
        crate::resonator_panel::RESONATOR => &crate::resonator_panel::FAMILY,
        crate::texture_synth_panel::TEXTURE_SYNTH => &crate::texture_synth_panel::FAMILY,
        crate::modal_voice_panel::MODAL_VOICE => &crate::modal_voice_panel::FAMILY,
        _ => &crate::macro_osc_panel::FAMILY,
    }
}

/// One knob as last drawn: the parameter it reads, the text it printed and the kit's record.
#[derive(Debug, Clone)]
pub struct KnobRecord {
    pub param: String,
    pub label: String,
    /// The context sub-label it printed (empty without one).
    pub sub: String,
    pub knob: knob::KnobLayout,
}

/// A segmented control as last drawn, by the parameter it sets.
#[derive(Debug, Clone)]
pub struct SegmentRecord {
    pub param: String,
    pub options: Vec<String>,
    pub segmented: widgets::segmented::SegmentedLayout,
}

/// A toggle as last drawn, by the parameter it sets (`lfo1_sync` for SYNC; HZ is `lfo1_sync`
/// off, recorded as `lfo1_sync:hz`).
#[derive(Debug, Clone)]
pub struct ToggleRecord {
    pub param: String,
    pub toggle: widgets::toggle::ToggleLayout,
}

/// A display well as last drawn: `scope`, `pad`, `amp_env`, `filter`, `lfo1`, `lfo2`.
#[derive(Debug, Clone)]
pub struct WellRecord {
    pub name: String,
    pub well: widgets::display_well::WellLayout,
}

/// A strike well as last drawn ([`strike_well`]).
#[derive(Debug, Clone, Default)]
pub struct StrikeLayout {
    pub well: [f32; 4],
    pub plot: [f32; 4],
    pub strip: [f32; 4],
    /// The readouts as printed: what is drawn, and the note and the window.
    pub readout: String,
    pub right: String,
    /// The outline's pixel columns, and its highest and lowest screen y.
    pub columns: usize,
    pub outline: [f32; 2],
    /// The seconds under the plot and where they sit.
    pub ticks: Vec<(String, [f32; 4])>,
    /// The partials' bars.
    pub bars: Vec<[f32; 4]>,
}

/// A line of text a panel derived and where it sits: a caption under a control (by the parameter
/// it explains) or a section header's hint (by its panel).
#[derive(Debug, Clone, Default)]
pub struct CaptionRecord {
    pub owner: String,
    /// The whole text, and the rect of all its lines.
    pub text: String,
    pub rect: [f32; 4],
    /// Each painted line and its rect (one for a text that fits its width; a caption wraps).
    pub lines: Vec<(String, [f32; 4])>,
}

/// The hero row's oscillator panel as last drawn.
#[derive(Debug, Clone, Default)]
pub struct HeroLayout {
    pub panel: [f32; 4],
    /// The model card's name and where it sits.
    pub model_name: String,
    pub model_rect: [f32; 4],
    /// The card's one-line description and where it sits.
    pub model_desc: String,
    pub model_desc_rect: [f32; 4],
    /// The pad's axis labels (the model's Timbre and Morph names).
    pub pad_labels: [String; 2],
    /// The well's readouts: `WAVE · <model>` (`BURST · <model>` for the noise and percussion
    /// group) on the left, the voice count on the right.
    pub readout: String,
    pub voices: String,
    pub scope: [f32; 4],
    /// The rendered picture the well draws (`None` before the first render lands), the note it
    /// was rendered at (`C3` at rest) and the points of its trace.
    pub wave_kind: Option<transit_dsp::plugins::macro_osc::preview::Kind>,
    pub wave_note: String,
    pub wave_points: usize,
    /// The Timbre/Morph pad, its point and its T and M readouts.
    pub pad: [f32; 4],
    pub pad_point: [f32; 2],
    pub pad_trails: Vec<[f32; 4]>,
    pub timbre_text: String,
    pub morph_text: String,
    /// The model picker: model index, button rect, selected; and its group labels.
    pub picker: Vec<(usize, [f32; 4], bool)>,
    /// Each picker button's short name and where it was drawn.
    pub picker_names: Vec<(String, [f32; 4])>,
    pub groups: Vec<(String, [f32; 4])>,
}

/// The whole panel as last drawn, for `ui.inspect`-style checks and the tests.
#[derive(Debug, Clone, Default)]
pub struct InstrumentLayout {
    pub window: [f32; 4],
    pub title: TitleLayout,
    pub hero: HeroLayout,
    /// Every panel the board draws: its name and rect.
    pub panels: Vec<(String, [f32; 4])>,
    pub knobs: Vec<KnobRecord>,
    pub segments: Vec<SegmentRecord>,
    pub toggles: Vec<ToggleRecord>,
    pub wells: Vec<WellRecord>,
    /// Dropdowns: the parameter, the rect, the text shown.
    pub dropdowns: Vec<(String, [f32; 4], String)>,
    /// The voice lights, one character per voice (`H` held, `R` releasing, `-` free), their rect,
    /// and the readout ("3 voices").
    pub lights: String,
    pub lights_rect: [f32; 4],
    pub shaper_bar: Option<widgets::section_bar::SectionBarLayout>,
    /// The Shaper's body (`None` while collapsed) and the opacity it drew at.
    pub shaper_body: Option<[f32; 4]>,
    pub shaper_opacity: f32,
    /// The filter well's modulation reach: the screen x of the lowest and the highest cutoff the
    /// modulation reaches (`None` when nothing modulates the cutoff, 326-X).
    pub filter_reach: Option<[f32; 2]>,
    /// The filter row's divider and the `FILTER ENV` caption over the envelope's knobs (326-X).
    pub filter_divider: [f32; 4],
    pub filter_env_caption: [f32; 4],
    pub modulation_bar: Option<widgets::section_bar::SectionBarLayout>,
    pub modulation_body: Option<[f32; 4]>,
    pub formula: String,
    pub chips: Vec<ChipRecord>,
    pub routes: Vec<RouteRecord>,
    pub add_route: Option<[f32; 4]>,
    pub credit: String,
    pub credit_rect: [f32; 4],
    pub load: String,
    /// The hero's strike well (`None` for a panel without one).
    pub strike: Option<StrikeLayout>,
    /// Captions under controls and hints in section headers.
    pub captions: Vec<CaptionRecord>,
    pub hints: Vec<CaptionRecord>,
    /// Lines of text in the hero (the Resonator's strums and rate) and where they sit.
    pub notes: Vec<(String, [f32; 4])>,
    /// The live modulation the panel read this frame for its knob markers (#653): the newest
    /// sounding voice's matrix sums; `None` with no voice, no route, a bypassed device or an
    /// inactive track, and on a panel that does not show markers yet.
    pub live: Option<transit_mix::LiveReading>,
}

impl InstrumentLayout {
    /// The knob that reads `param`.
    pub fn knob(&self, param: &str) -> Option<&KnobRecord> {
        self.knobs.iter().find(|k| k.param == param)
    }
}

/// A matrix row's fields as numbers: source, via, destination, amount (percent), curve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Route {
    pub source: usize,
    pub via: usize,
    pub dest: usize,
    pub amount: f32,
    pub curve: usize,
}

/// Matrix row `row` (0-based) of the device.
pub(crate) fn route(app: &StudioApp, dev: Dev, row: usize) -> Route {
    let f = |field: usize| row_param(row, field).map_or(0.0, |id| dev.value(app, id));
    let i = |field: usize| f(field).round().max(0.0) as usize;
    Route { source: i(0), via: i(1), dest: i(2), amount: f(3), curve: i(4) }
}

/// A row is in use (shown) when its source or its destination is set.
pub fn active(r: &Route) -> bool {
    r.source != 0 || r.dest != 0
}

/// The span of sums the rows that route a source to destination `dest` can add (the knob's
/// modulation ring, [`reach`]): each row's reach by its source's polarity and its amount's sign,
/// added per side. `None` when no row routes to it.
pub(crate) fn ring_span(app: &StudioApp, dev: Dev, dest: usize) -> Option<[f32; 2]> {
    reach::span((0..ROWS).map(|row| route(app, dev, row)), dest)
}

/// The signed sum of the amounts of the rows that route a source to destination `dest` (normalized:
/// 100% is a full amount), for the hero wells' and the pad's one-sided route trails. `None` when no
/// row routes to it. A knob's ring is [`ring_span`].
pub(crate) fn ring_depth(app: &StudioApp, dev: Dev, dest: usize) -> Option<f32> {
    let mut depth = None;
    for row in 0..ROWS {
        let r = route(app, dev, row);
        if r.source != 0 && r.dest == dest {
            *depth.get_or_insert(0.0) += r.amount / 100.0;
        }
    }
    depth
}

/// The device's live modulation for its knob markers (#653), read from its scope tap once a frame
/// (the read ends the span the markers sweep). `None` while the device is bypassed or its track is
/// inactive, so a bypassed device shows no moving marker, as it shows no moving meter.
pub(crate) fn live_reading(app: &StudioApp, dev: Dev) -> Option<transit_mix::LiveReading> {
    let hub = app.scope_hub()?;
    let reading = hub.take_live(dev.key.0, crate::scope_strip::hub_uid(dev.key, dev.ins));
    let inactive = app.engine.session().track(dev.key.0).is_none_or(|t| t.inactive);
    reading.filter(|_| !dev.ins.bypass && !inactive)
}

/// Writes parameters together into the gesture in progress under one merge key (the pad's Timbre
/// and Morph), so a drag is one undo step that ends on release.
pub(crate) fn set_together(app: &mut StudioApp, dev: Dev, values: &[(&str, f32)], merge: &str) {
    let (t, slot) = dev.key;
    let changed: Vec<(&str, f32)> = values
        .iter()
        .filter_map(|(id, v)| dev.param(id).map(|p| (p.id, p.clamp(*v))))
        .filter(|(id, v)| (v - dev.value(app, id)).abs() > f32::EPSILON)
        .collect();
    if changed.is_empty() {
        return;
    }
    // Refused beside a take that may be shifted before anything changes (ADR 0073 Part 4).
    if changed.iter().any(|(id, _)| app.refuse_shifted_param(t, slot, id)) {
        return;
    }
    app.builtin_editor.gesture = true;
    let merge = format!("{merge}:{}:{slot}", t.0);
    for (id, v) in changed {
        app.touch_param(t, slot, id, false);
        let r = if slot == transit_mix::INSTRUMENT_SLOT {
            app.execute_ui_merged("mix.instrument_param", &serde_json::json!({"track": t.0, "param": id, "value": v}), &merge)
        } else {
            app.execute_ui_merged("mix.insert_param", &serde_json::json!({"track": t.0, "slot": slot, "param": id, "value": v}), &merge)
        };
        if let Err(e) = r {
            app.status.set(e.to_string());
        }
    }
}

/// Writes several parameters as one undo step (a route made or removed).
pub(crate) fn set_many(app: &mut StudioApp, dev: Dev, values: &[(&str, f32)]) {
    let (t, slot) = dev.key;
    // Refused beside a take that may be shifted before anything changes (ADR 0073 Part 4).
    if values.iter().any(|(id, _)| app.refuse_shifted_param(t, slot, id)) {
        return;
    }
    app.engine.end_merge();
    let merge = format!("macro_osc_route:{}:{slot}", t.0);
    for (id, v) in values {
        let Some(p) = dev.param(id) else { continue };
        app.touch_param(t, slot, id, false);
        let v = p.clamp(*v);
        let r = if slot == transit_mix::INSTRUMENT_SLOT {
            app.execute_ui_merged("mix.instrument_param", &serde_json::json!({"track": t.0, "param": id, "value": v}), &merge)
        } else {
            app.execute_ui_merged("mix.insert_param", &serde_json::json!({"track": t.0, "slot": slot, "param": id, "value": v}), &merge)
        };
        if let Err(e) = r {
            app.status.set(e.to_string());
        }
    }
    app.engine.end_merge();
}

/// What every control does after drawing: its help entry, its MIDI Learn menu and mark, the value
/// it set, and its row in the window's record.
#[allow(clippy::too_many_arguments)]
pub(crate) fn finish(app: &mut StudioApp, ui: &Ui, dev: Dev, id: &str, resp: &egui::Response, new: Option<f32>, lay: &mut EditorLayout) {
    let Some(p) = dev.param(id) else { return };
    if let Some(h) = (family(dev.info.id).help)(id) {
        crate::help::hover(ui, resp, h);
    }
    if let Some(control) = crate::midi_learn::plugin_control(dev.key.1, p.id) {
        crate::chrome::context_menu(resp, app.learn_checks(dev.key.0, &control))
            .id(resp.id.with("learn_ctx"))
            .show(|ui| app.midi_learn_menu(ui, dev.key.0, control.clone()));
        crate::midi_learn::mark(app, ui.painter(), resp.rect, dev.key.0, control);
    }
    if let Some(v) = new {
        set(app, dev, p.id, v);
    }
    let shown = crate::middle_c::param_text(p, new.map_or_else(|| dev.value(app, p.id), |v| p.clamp(v)), app.ui.middle_c);
    lay.rows.push(RowLayout { param: p.id.to_string(), control: r4(resp.rect), value: shown });
}

/// A panel card: `surface.panel`, 1 px `line`, the panel radius. Returns the inner rect (the
/// panel padding, 14 by 16, inside).
pub(crate) fn panel(ui: &Ui, rect: Rect, name: &str, out: &mut InstrumentLayout) -> Rect {
    let t = &TOKENS;
    ui.painter().rect(rect, radius::PANEL, t.surface_panel, Stroke::new(1.0, t.line), StrokeKind::Inside);
    out.panels.push((name.to_string(), r4(rect)));
    rect.shrink2(vec2(space::PANEL_PADDING[1], space::PANEL_PADDING[0]))
}

/// A section label (`label.section`) at the top left of `inner`; returns its rect.
pub(crate) fn section_label(ui: &Ui, inner: Rect, text: &str) -> Rect {
    widgets::role_text(ui.painter(), &tokens::LABEL_SECTION, text, TOKENS.text_muted, Align2::LEFT_TOP, inner.min)
}

/// Whether `id` is a LFO's sync division (a Choice whose table order is not the order of time).
pub(crate) fn division_param(id: &str) -> bool {
    matches!(id, "lfo1_division" | "lfo2_division")
}

/// The division table's indices from the longest cycle to the shortest, triplets and dotted
/// values where their durations fall (the order the sync-rate lists of Ableton and Logic use).
/// A display and drag mapping only: the stored index and saved sessions keep the table's order.
pub fn division_order() -> Vec<usize> {
    use transit_dsp::plugins::lfo::{DIVISIONS, division_quarters};
    let mut order: Vec<usize> = (0..DIVISIONS.len()).collect();
    order.sort_by(|a, b| division_quarters(*b, 4.0).total_cmp(&division_quarters(*a, 4.0)));
    order
}

/// The knob position (0..1) of the stored division index `v`.
pub(crate) fn division_norm(v: f32) -> f32 {
    let order = division_order();
    let rank = order.iter().position(|i| *i == v.round() as usize).unwrap_or(0);
    rank as f32 / (order.len() - 1) as f32
}

/// The stored division index at knob position `norm`.
fn division_at(norm: f32) -> f32 {
    let order = division_order();
    let rank = (norm.clamp(0.0, 1.0) * (order.len() - 1) as f32).round() as usize;
    order[rank] as f32
}

/// A knob for parameter `id` at `at` (the top left of its cell), mapped through the parameter's
/// range and taper; a source chip dropped on it makes a route to its destination.
#[allow(clippy::too_many_arguments)]
pub(crate) fn knob_at(
    app: &mut StudioApp,
    ui: &mut Ui,
    dev: Dev,
    id: &str,
    label: &str,
    size: knob::Size,
    at: Pos2,
    lay: &mut EditorLayout,
    out: &mut InstrumentLayout,
) -> Rect {
    knob_at_sub(app, ui, dev, (id, label, None), size, at, lay, out)
}

/// [`knob_at`] with a context sub-label under the label (`item`: parameter, label, sub-label).
#[allow(clippy::too_many_arguments)]
pub(crate) fn knob_at_sub(
    app: &mut StudioApp,
    ui: &mut Ui,
    dev: Dev,
    item: (&str, &str, Option<&str>),
    size: knob::Size,
    at: Pos2,
    lay: &mut EditorLayout,
    out: &mut InstrumentLayout,
) -> Rect {
    knob_at_shown(app, ui, dev, item, None, size, at, lay, out)
}

/// [`knob_at_sub`] printing `shown_text` in place of the parameter's value text when given: a value
/// the instrument derives from the parameter for the current model (the Modal Voice's FM Pair
/// prints its quantized ratio). The control's row records the text printed.
///
/// The printed text is for display only. Its value field opens on the parameter's own value
/// ([`exact_entry`]: it reads back to the stored value bit for bit, so an unchanged Enter or a
/// click elsewhere writes nothing and adds no undo step), and accepts only a plain number in the
/// parameter's unit ([`strict_entry`]): a derived syntax typed there (`3:1`) is refused, never read
/// as its leading number.
#[allow(clippy::too_many_arguments)]
pub(crate) fn knob_at_shown(
    app: &mut StudioApp,
    ui: &mut Ui,
    dev: Dev,
    item: (&str, &str, Option<&str>),
    shown_text: Option<&str>,
    size: knob::Size,
    at: Pos2,
    lay: &mut EditorLayout,
    out: &mut InstrumentLayout,
) -> Rect {
    let (id, label, sub) = item;
    let cell = Rect::from_min_size(at, knob::cell_with(size, sub.is_some()));
    let Some(p) = dev.param(id) else { return cell };
    let v = dev.value(app, id);
    let text = shown_text.map_or_else(|| crate::middle_c::param_text(p, v, app.ui.middle_c), str::to_string);
    // The field opens on the exact value (#778), a derived text's on the parameter's own value.
    let entry = shown_text.map_or_else(|| crate::device_editor::entry_text(p, v, app.ui.middle_c), |_| exact_entry(p, v));
    // Where the exact text does not fit, a derived text's field opens on the parameter's own
    // rounded text (a plain number the field takes), not the derived one.
    let round = shown_text.map(|_| crate::middle_c::param_text(p, v, app.ui.middle_c));
    let dest = (family(dev.info.id).destination_of)(id);
    let synced = division_param(id);
    let value = if synced { division_norm(v) } else { p.to_normalized(v) };
    // The ring (#653): every value the routes can reach, both sides for a source that swings both
    // ways; the marker: the newest voice's sum, around the value. Both on the destination's own
    // scale (`reach::travel`).
    let along = |d: usize, sum: f32| reach::travel(p, v, d, sum);
    let modulation = dest.and_then(|d| ring_span(app, dev, d).map(|[lo, hi]| [along(d, lo), along(d, hi)]));
    let live = dest
        .zip(out.live.as_ref())
        .and_then(|(d, r)| r.get(d).map(|(now, lo, hi)| knob::Live::from_sums(value, along(d, now), along(d, lo.min(now)), along(d, hi.max(now)))));
    let k = knob::Knob {
        size,
        label,
        value_text: &text,
        edit_text: Some(&entry),
        round_text: round.as_deref(),
        value,
        default: p.to_normalized(p.default),
        bipolar: bipolar(p),
        modulation,
        disabled: false,
        sub,
        live,
    };
    let mut c = child(ui, cell);
    let shown = knob::show(&mut c, egui::Id::new(("macro_osc_knob", dev.uid(), p.id)), &k);
    let new = match shown.value {
        // A sync division's knob travels the divisions in duration order, not table order.
        Some(n) if synced && !shown.reset => Some(division_at(n)),
        // A derived text's field takes a plain number only.
        None if shown_text.is_some() => shown.typed.as_deref().and_then(|t| strict_entry(p, t)),
        _ => crate::device_editor::knob_value(p, &shown, app.ui.middle_c),
    };
    if shown.wheeled {
        // A wheel gesture's nudges merge into one undo step while the wheel keeps coming.
        app.builtin_editor.devices.wheel_now = true;
    }
    if let (Some(d), Some(chip)) = (dest, shown.response.dnd_release_payload::<modulation::Chip>()) {
        modulation::drop_route(app, dev, chip.0, d);
    }
    finish(app, &c, dev, p.id, &shown.response, new, lay);
    if let (Some(text), Some(row)) = (shown_text, lay.rows.last_mut()) {
        row.value = text.to_string();
    }
    out.knobs.push(KnobRecord { param: p.id.to_string(), label: label.to_string(), sub: sub.unwrap_or_default().to_string(), knob: shown.layout });
    cell
}

/// The text a derived-value knob's field opens with: the stored value `v` in the parameter's unit,
/// written in the shortest form that reads back to the same `f32` (`46.875%`, where the knob's own
/// text rounds to `46.9%`).
pub(crate) fn exact_entry(p: &transit_dsp::ParamInfo, v: f32) -> String {
    if p.unit == transit_dsp::Unit::Percent { format!("{v}%") } else { format!("{v}") }
}

/// A number typed into a derived-value knob's field: the whole text, after an optional `%` on a
/// percentage, must be a number; anything else (a ratio `3:1`, a unit the parameter does not have)
/// is refused rather than read as its leading number.
pub(crate) fn strict_entry(p: &transit_dsp::ParamInfo, text: &str) -> Option<f32> {
    let t = text.trim();
    let t = if p.unit == transit_dsp::Unit::Percent { t.strip_suffix('%').map_or(t, str::trim_end) } else { t };
    t.parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| p.clamp(v))
}

/// Knobs spread across `rect` (centered in equal slots, the board's `space-around`), from its top.
#[allow(clippy::too_many_arguments)]
pub(crate) fn knob_row(
    app: &mut StudioApp,
    ui: &mut Ui,
    dev: Dev,
    rect: Rect,
    items: &[(&str, &str)],
    size: knob::Size,
    lay: &mut EditorLayout,
    out: &mut InstrumentLayout,
) -> f32 {
    let cell = knob::cell(size);
    let slot = rect.width() / items.len().max(1) as f32;
    for (i, (id, label)) in items.iter().enumerate() {
        let x = rect.min.x + slot * i as f32 + (slot - cell.x) / 2.0;
        knob_at(app, ui, dev, id, label, size, pos2(x, rect.min.y), lay, out);
    }
    cell.y
}

/// Knobs with context sub-labels spread across `rect` as [`knob_row`] spreads them (`items`:
/// parameter, label, sub-label).
#[allow(clippy::too_many_arguments)]
pub(crate) fn knob_row_with(
    app: &mut StudioApp,
    ui: &mut Ui,
    dev: Dev,
    rect: Rect,
    items: &[(&str, &str, &str)],
    size: knob::Size,
    lay: &mut EditorLayout,
    out: &mut InstrumentLayout,
) -> f32 {
    let cell = knob::cell_with(size, true);
    let slot = rect.width() / items.len().max(1) as f32;
    for (i, (id, label, sub)) in items.iter().enumerate() {
        let x = rect.min.x + slot * i as f32 + (slot - cell.x) / 2.0;
        knob_at_sub(app, ui, dev, (id, label, Some(sub)), size, pos2(x, rect.min.y), lay, out);
    }
    cell.y
}

/// A derived caption under a control (README, Derived caption): what the control's current
/// choice does, in `label.caption`, its right edge and top at `right_top`, with the control's
/// help entry, wrapped at spaces to lines no wider than `max_w` (right-aligned, one under the
/// other; [`caption_lines`]). Recorded by the parameter it explains, with each line.
#[allow(clippy::too_many_arguments)]
pub(crate) fn caption(
    ui: &Ui,
    right_top: Pos2,
    max_w: f32,
    text: &str,
    param: &str,
    help: crate::help::Id,
    dev: Dev,
    out: &mut InstrumentLayout,
) -> Rect {
    let line_h = caption_line_h(ui);
    let mut all = Rect::NOTHING;
    let mut lines = Vec::new();
    for (i, line) in caption_lines(ui, text, max_w).into_iter().enumerate() {
        let at = right_top + egui::vec2(0.0, i as f32 * line_h);
        let r = widgets::role_text(ui.painter(), &tokens::LABEL_CAPTION, line, TOKENS.text_faint, Align2::RIGHT_TOP, at);
        all = all.union(r);
        lines.push((line.to_string(), r4(r)));
    }
    let resp = ui.interact(all, egui::Id::new(("instrument_caption", dev.uid(), param)), Sense::hover());
    crate::help::hover(ui, &resp, help);
    out.captions.push(CaptionRecord { owner: param.to_string(), text: text.to_string(), rect: r4(all), lines });
    all
}

/// A caption's line height (`label.caption`).
pub fn caption_line_h(ui: &Ui) -> f32 {
    widgets::role_size(ui.painter(), &tokens::LABEL_CAPTION, "Hg").y
}

/// `text` broken at spaces into the fewest lines no wider than `max_w` in `label.caption`, filled
/// greedily (a single word wider than `max_w` keeps a line to itself).
pub fn caption_lines<'a>(ui: &Ui, text: &'a str, max_w: f32) -> Vec<&'a str> {
    let width = |s: &str| widgets::role_size(ui.painter(), &tokens::LABEL_CAPTION, s).x;
    let mut lines = Vec::new();
    let mut start = 0;
    let mut end = 0;
    for (i, _) in text.match_indices(' ').chain(std::iter::once((text.len(), ""))) {
        if end > start && width(&text[start..i]) > max_w {
            lines.push(&text[start..end]);
            start = end + 1;
        }
        end = i;
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// A section header's hint (README, Section header hint): a short line on what the section does,
/// in `label.caption`, right-aligned in the header row `head` (vertically on the section label
/// `label`), with a help entry. Recorded by its panel.
#[allow(clippy::too_many_arguments)]
pub(crate) fn section_hint(
    ui: &Ui,
    head: Rect,
    label: Rect,
    text: &str,
    panel: &str,
    help: crate::help::Id,
    dev: Dev,
    out: &mut InstrumentLayout,
) -> Rect {
    let r =
        widgets::role_text(ui.painter(), &tokens::LABEL_CAPTION, text, TOKENS.text_faint, Align2::RIGHT_CENTER, pos2(head.max.x, label.center().y));
    let resp = ui.interact(r, egui::Id::new(("instrument_hint", dev.uid(), panel)), Sense::hover());
    crate::help::hover(ui, &resp, help);
    out.hints.push(CaptionRecord { owner: panel.to_string(), text: text.to_string(), rect: r4(r), lines: vec![(text.to_string(), r4(r))] });
    r
}

/// The footer: the credit on the left (with its help entry), the audio load on the right
/// (`text.faint`, 11).
#[allow(clippy::too_many_arguments)]
pub(crate) fn footer(
    app: &StudioApp,
    ui: &mut Ui,
    rect: Rect,
    credit: &str,
    help: crate::help::Id,
    lay: &mut EditorLayout,
    out: &mut InstrumentLayout,
) {
    let t = &TOKENS;
    let p = ui.painter();
    p.line_segment([rect.left_top(), rect.right_top()], Stroke::new(1.0, t.line));
    let at = pos2(rect.min.x + space::WINDOW_PADDING, rect.center().y);
    let r = widgets::role_text(p, &tokens::LABEL_CONTROL, credit, t.text_faint, Align2::LEFT_CENTER, at);
    let resp = ui.interact(r, egui::Id::new(("macro_osc_credit", out.title.uid)), Sense::hover());
    crate::help::hover(ui, &resp, help);
    out.credit = credit.to_string();
    out.credit_rect = r4(r);
    lay.credit = credit.to_string();
    out.load = format!("Audio load {}", crate::load_readout::percent_text(app.telemetry.snap.current_load_ppm));
    widgets::role_text(
        p,
        &tokens::READOUT_DISPLAY,
        &out.load,
        t.text_faint,
        Align2::RIGHT_CENTER,
        pos2(rect.max.x - space::WINDOW_PADDING, rect.center().y),
    );
}
