//! The hero row's Voice panel (README, Device anatomy B): the model card, the exciter well, the flow
//! arrow, the modes well (the FM Pair's filter well), the Brightness/Damping pad and the model
//! picker.
//!
//! - **Model card:** `VOICE`, the model's name and its one-line description ([`super::models`]).
//! - **Wells** ([`super::wells`]): what excites the resonator (the gate envelope, the strike) and
//!   what rings (the modes, partials or strings), from the parameters at the key C3 (with Tune)
//!   and the matrix's sources at rest, never from the played notes (the instrument publishes no
//!   voice activity). The FM Pair draws its own envelope and its filter.
//! - **Pad:** the family's XY pad on Brightness (across) and Damping (up), the same parameters as
//!   their knobs (on the FM Pair the cutoff and the envelope's depth), with the routes to them as
//!   trails.
//! - **Model picker:** the three resonators in one row, the module's hidden voice in a row of its
//!   own, each group labelled in the 92 px column; the short names from [`super::models`], the
//!   full name as the tooltip.

use super::ModalVoiceLayout;
use super::models::{self, CHORD_STRINGS, FM_PAIR, knob, model_text};
use super::wells::{self, EXCITE_W};
use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::help::Id;
use crate::instrument_editor::hero::{self as shared, GROUP_GAP, MODEL_GAP, MODEL_H, PAD, PAD_READOUT, PadSpec, PickerSpec};
use crate::instrument_editor::{Dev, marks, panel, ring_depth, section_label};
use crate::theme::TOKENS;
use crate::tokens::{self, layout as space};
use crate::widgets::{self, r4};
use egui::{Align2, Rect, Ui, pos2, vec2};
use transit_dsp::plugins::macro_osc::matrix::dst;
use transit_dsp::plugins::modal_voice::{CONTROL_MAX, display};

const HEADER_H: f32 = 26.0;
/// The space between the two wells, the flow arrow centered in it.
pub const ARROW_SPACE: f32 = 32.0;
/// The key the wells are drawn at: C3 (MIDI 60, the Resonator's preview key).
pub const NOTE: u8 = 60;

/// The display row: the pad's column (the wells are as tall).
pub fn display_h() -> f32 {
    PAD + 6.0 + PAD_READOUT
}

/// The picker's height: one row per group.
pub fn picker_h() -> f32 {
    let rows = models::GROUPS.iter().map(|g| g.2).sum::<usize>();
    rows as f32 * MODEL_H + (rows - models::GROUPS.len()) as f32 * MODEL_GAP + (models::GROUPS.len() - 1) as f32 * GROUP_GAP
}

/// The Voice panel's height.
pub fn height() -> f32 {
    2.0 * space::PANEL_PADDING[0] + HEADER_H + space::PANEL_GAP + display_h() + space::PANEL_GAP + picker_h()
}

pub(crate) fn show(app: &mut StudioApp, ui: &mut Ui, dev: Dev, rect: Rect, lay: &mut EditorLayout, out: &mut ModalVoiceLayout) {
    let t = &TOKENS;
    let inner = panel(ui, rect, "voice", &mut out.ins);
    out.ins.hero.panel = r4(rect);
    let label = section_label(ui, Rect::from_min_size(inner.min + vec2(0.0, 6.0), vec2(inner.width(), HEADER_H)), "Voice");
    let model = dev.index(app, "model").min(models::MODEL_TEXT.len() - 1);
    let text = model_text(model);
    out.ins.hero.model_name = text.name.to_string();
    let r = widgets::role_text(ui.painter(), &tokens::LABEL_HERO, text.name, t.text, Align2::LEFT_CENTER, pos2(label.max.x + 10.0, label.center().y));
    out.ins.hero.model_rect = r4(r);
    out.ins.hero.model_desc = text.description.to_string();
    let dx = r.max.x + 14.0;
    let clip =
        ui.painter().with_clip_rect(Rect::from_min_max(pos2(dx, label.min.y), pos2(inner.max.x, label.max.y)).intersect(ui.painter().clip_rect()));
    let d = widgets::role_text(&clip, &tokens::LABEL_CONTROL, text.description, t.text_muted, Align2::LEFT_CENTER, pos2(dx, label.center().y));
    out.ins.hero.model_desc_rect = r4(d);
    // The displays: the exciter well, the arrow, the modes or filter well, the pad.
    let y = inner.min.y + HEADER_H + space::PANEL_GAP;
    let dh = display_h();
    let ex = Rect::from_min_size(pos2(inner.min.x, y), vec2(EXCITE_W, dh));
    let pad_x = inner.max.x - PAD;
    let modes = Rect::from_min_max(pos2(ex.max.x + ARROW_SPACE, y), pos2(pad_x - space::PANEL_GAP, y + dh));
    excite(app, ui, dev, ex, model, out);
    out.arrow = marks::flow_arrow(ui.painter(), pos2(ex.max.x + ARROW_SPACE / 2.0, y + dh / 2.0));
    spectrum(app, ui, dev, modes, model, out);
    let fm = model == FM_PAIR;
    let spec = PadSpec {
        params: ["brightness", "damping"],
        dests: [dst::TIMBRE, dst::MORPH],
        labels: if fm { ["CUTOFF →".to_string(), "↑ ENV DEPTH".to_string()] } else { ["BRIGHTNESS →".to_string(), "↑ DAMPING".to_string()] },
        letters: if fm { ["C", "E"] } else { ["B", "D"] },
        help: Id::ModalVoicePad,
        salt: "modal_voice_pad",
    };
    shared::pad(app, ui, dev, Rect::from_min_size(pos2(pad_x, y), vec2(PAD, PAD)), spec, &mut out.ins);
    let py = y + dh + space::PANEL_GAP;
    let picker = PickerSpec {
        count: models::MODEL_TEXT.len(),
        names: models::picker_name,
        groups: &models::GROUPS,
        help: Id::ModalVoiceModel,
        salt: "modal_voice_picker",
    };
    shared::picker(app, ui, dev, Rect::from_min_max(pos2(inner.min.x, py), pos2(inner.max.x, py + picker_h())), model, &picker, lay, &mut out.ins);
}

/// The key the wells are drawn at with Tune applied (MIDI semitones).
pub fn pitch(app: &StudioApp, dev: Dev) -> f32 {
    f32::from(NOTE) + dev.value(app, "tune")
}

/// A knob's value as the part reads it (0..0.9995).
fn k(app: &StudioApp, dev: Dev, id: &str) -> f32 {
    knob(dev.value(app, id))
}

/// The exciter well's readouts and picture.
fn excite(app: &StudioApp, ui: &mut Ui, dev: Dev, rect: Rect, model: usize, out: &mut ModalVoiceLayout) {
    let fm = model == FM_PAIR;
    let block = display::BLOCK_SECONDS;
    let held = (wells::HELD_S / block).round() as usize;
    let blocks = display::contour(k(app, dev, "contour"), fm, held, ((wells::WINDOW_S - wells::KEY_DOWN_S) / block).round() as usize);
    let contour = dev.text(app, "contour");
    let top0 = if fm { format!("ENVELOPE · Contour {contour}") } else { format!("EXCITE · Contour {contour}") };
    let top1 = format!("held {} s", wells::HELD_S);
    let (b0, b1) = if fm {
        ("opens filter and VCA".to_string(), String::new())
    } else {
        (format!("STRIKE {}", dev.text(app, "strike_level")), format!("BOW {} · BLOW {}", dev.text(app, "bow_level"), dev.text(app, "blow_level")))
    };
    let live = fm || dev.value(app, "bow_level") > 0.0 || dev.value(app, "blow_level") > 0.0;
    let strike = (!fm).then(|| dev.value(app, "strike_level") / 100.0);
    let w = wells::Excite { top: [&top0, &top1], bottom: [&b0, &b1], blocks: &blocks, live, strike };
    out.excite = wells::excite(ui, rect, &w, Id::ModalVoiceExciteWell, egui::Id::new(("modal_voice_excite", dev.uid())));
}

/// The string's dispersion as the modes well names it (`KarplusString::set_dispersion`): a curved
/// bridge below 24%, plain to 26%, stiff, and noisy past 81.5% (where the dispersion passes 0.75).
pub fn dispersion_name(geometry: f32) -> &'static str {
    if geometry < 0.24 {
        "bridge"
    } else if geometry <= 0.26 {
        "plain"
    } else if (geometry - 0.26) * 1.35135 > 0.75 {
        "noisy"
    } else {
        "stiff"
    }
}

/// The note the wells are drawn at, in the Middle C setting.
fn note_name(app: &StudioApp) -> String {
    transit_midi::note_name(NOTE, app.ui.middle_c)
}

/// The modes, partials or strings well (the FM Pair's filter well).
fn spectrum(app: &StudioApp, ui: &mut Ui, dev: Dev, rect: Rect, model: usize, out: &mut ModalVoiceLayout) {
    let note = pitch(app, dev);
    let (g, b, d, p) = (k(app, dev, "geometry"), k(app, dev, "brightness"), k(app, dev, "damping"), k(app, dev, "position"));
    let right = format!("{} · at rest", note_name(app));
    let id = egui::Id::new(("modal_voice_spectrum", dev.uid()));
    if model == FM_PAIR {
        let closed = display::fm_filter(note, g, b, d, 0.0);
        let open = display::fm_filter(note, g, b, d, 1.0);
        let left = format!("FILTER · {}", hz_text(closed.cutoff * transit_dsp::plugins::modal_voice::ENGINE_RATE as f32));
        out.spectrum = wells::filter(ui, rect, [&left, &right], &closed, &open, Id::ModalVoiceFilterWell, id);
        return;
    }
    let frequency = display::note_frequency(note);
    let (left, low, bars, ghost, reach) = match model {
        0 => {
            let m = display::modes(note, g, b, d, p);
            let ring0 = m.modes[0].ring_s;
            let modes = &m.modes[..m.count];
            let bars: Vec<[f32; 2]> = modes.iter().map(|x| [x.ratio, x.weight * x.ring_s / ring0]).collect();
            let ghost: Vec<[f32; 2]> = modes.iter().map(|x| [x.ratio, x.ring_s / ring0]).collect();
            // A route to Brightness: the relative ring times at its reach.
            let reach = ring_depth(app, dev, dst::TIMBRE).map(|depth| {
                let m2 = display::modes(note, g, (dev.value(app, "brightness") / 100.0 + depth).clamp(0.0, CONTROL_MAX), d, p);
                m2.modes[..m.count].iter().zip(modes).map(|(y, x)| [x.ratio, y.ring_s / m2.modes[0].ring_s]).collect::<Vec<_>>()
            });
            (format!("MODES · {}", m.count), 1.0, bars, ghost, reach)
        }
        CHORD_STRINGS => {
            let chord = display::chord_index(g);
            let mut bars = Vec::new();
            for t in display::chord(chord) {
                let r = display::transposition_ratio(t);
                bars.extend(harmonics(frequency, r).map(|k| [k as f32 * r, display::string_weight(p, k)]));
            }
            (format!("STRINGS · {}", display::chord_name(chord)), 0.5, bars, Vec::new(), None)
        }
        _ => {
            let bars = harmonics(frequency, 1.0).map(|k| [k as f32, display::string_weight(p, k)]).collect();
            (format!("PARTIALS · {}", dispersion_name(g)), 1.0, bars, Vec::new(), None)
        }
    };
    let w = wells::Spectrum { top: [&left, &right], low, bars: &bars, ghost: &ghost, reach: reach.as_deref() };
    out.spectrum = wells::spectrum(ui, rect, &w, Id::ModalVoiceModesWell, id);
}

/// A string's harmonics (1, 2, ...) at `ratio` times the key's `frequency` that sound (below 0.49 of
/// the rate, as the modal bank's modes) and sit on the axis.
pub fn harmonics(frequency: f32, ratio: f32) -> impl Iterator<Item = u32> {
    (1..).take_while(move |k| (*k as f32) * ratio * frequency < 0.49 && (*k as f32) * ratio <= wells::RATIO_HIGH)
}

/// A frequency as the filter well's readout prints it.
pub fn hz_text(hz: f32) -> String {
    if hz < 1000.0 { format!("{hz:.0} Hz") } else { format!("{:.1} kHz", hz / 1000.0) }
}
