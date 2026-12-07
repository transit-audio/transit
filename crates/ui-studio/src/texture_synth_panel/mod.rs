//! The Texture Synth's editor in the design language (#778): the maintainer's mockup drawn from the
//! family's shared pieces ([`crate::instrument_editor`]) in the device window, the anatomy of the
//! Macro Oscillator's.
//!
//! Anatomy (README, Device anatomy): A, the shared title bar; B, the hero row: the Cloud panel
//! (the bank and what the notes do, the wave well with its strip of the bank's waves, the grain
//! lane, the Time/Size pad, the grain envelope well, the Bank and Quality pickers; [`hero`])
//! beside the module's own sections Grains (Time, Size, Shape and Pitch, each over its Random
//! knob, Mono Grains in the header), Play (Density, Velocity, Bend, then Seed, Latch and Freeze)
//! and Mix · Output (Dry/Wet, Reverb, Level; [`sections`]); C, the Shaper and D, the Modulation
//! section, the family's, with this instrument's destinations; then the footer with the credit,
//! the notes and rate lines and the load readout.
//!
//! Every control writes through `StudioApp::set_builtin_param`, takes MIDI Learn and its help entry
//! and records a [`crate::builtin_editor::RowLayout`]; the record is a [`TextureLayout`] in
//! `EditorLayout::texture_synth`. Parameter ids, defaults, sessions, presets, automation and routes
//! are the instrument's own, unchanged. The hero draws the parameters through the synth's own
//! rules (`transit_dsp::plugins::texture_synth::view`): nothing here is a live view of the notes.

mod hero;
mod pickers;
mod sections;
pub mod text;
mod wells;
pub mod window;

#[cfg(test)]
mod hero_tests;
#[cfg(test)]
mod picker_pair_tests;
#[cfg(test)]
mod sections_tests;
#[cfg(test)]
mod test_rig;
#[cfg(test)]
mod text_tests;
#[cfg(test)]
mod width_tests;
#[cfg(test)]
mod window_tests;

use crate::StudioApp;
use crate::builtin_editor::EditorLayout;
use crate::help::Id;
use crate::instrument_editor::{self, Dev, Family, InstrumentLayout};
use crate::theme::TOKENS;
use crate::tokens::{self, layout as space};
use crate::widgets::{self, r4};
use egui::{Align2, Rect, Sense, Ui, pos2, vec2};
use transit_dsp::plugins::macro_osc::matrix::{ROWS, dst};
use transit_model::TrackId;

pub use pickers::ButtonState;

/// Drops the data editor `uid` kept for its displays; called with the shared window cleanup when an
/// editor closes (a no-op for any other instrument's editor).
pub(crate) fn forget_editor(ctx: &egui::Context, uid: u64) {
    wells::forget(ctx, uid);
}

/// The Texture Synth's id (#241).
pub const TEXTURE_SYNTH: &str = "texture_synth";

/// The credit line in the footer (ADR 0033: credit in the instrument's help and panel).
pub const CREDIT: &str = "A port of the synth in Émilie Gillet's open-source texture synthesizer (MIT)";

/// The line on how notes play it.
pub const NOTES: &str = "One pitch at a time: a key holds the seed gate, grains play out after it ·";

/// The line on the rate.
pub const RATE: &str = "Runs at 48 kHz in 12-frame blocks, converted at other session rates";

/// The formula over the routing rows: the Texture Synth's matrix runs once for the instrument
/// (one matrix on the module's controls, its sources the instrument's: `TextureSynth::sums`).
pub const FORMULA: &str = "out = amount × curve(source) × via";

/// The board's width and the narrowest the content lays out (the Macro Oscillator's: the Shaper
/// and Modulation rows are the same; `width_tests` checks the Texture Synth's own sections fit).
pub const DESIGN_WIDTH: f32 = 1440.0;
pub const MIN_WIDTH: f32 = 1192.0;
/// The footer under the content.
pub const FOOTER_H: f32 = 32.0;
/// The least room between the footer's lines and the credit or the load.
const FOOTER_GAP: f32 = 24.0;

/// What the family's shared sections need to know about the Texture Synth.
pub(crate) static FAMILY: Family = Family {
    help,
    destination_of,
    group_of,
    destinations: &transit_dsp::plugins::texture_synth::DESTINATIONS,
    formula: FORMULA,
    formula_help: Id::TextureSynthMatrix,
    addition_help: Id::MacroOscAddition,
};

/// The Cloud panel's displays and pickers as last drawn.
#[derive(Debug, Clone, Default)]
pub struct CloudLayout {
    /// The header's bank name (`Bank 3`, or `Bank 3 or 4` on a boundary).
    pub bank_text: String,
    pub wave: wells::WaveRecord,
    pub lane: wells::LaneRecord,
    pub envelope: wells::EnvelopeRecord,
    /// The pickers' row labels (`BANK`, `QUALITY`) and where they sit.
    pub row_labels: Vec<(String, [f32; 4])>,
    /// The Bank and Quality buttons: index, rect, state, the texts printed (tag and name).
    pub banks: Vec<pickers::ButtonRecord>,
    pub qualities: Vec<pickers::ButtonRecord>,
    /// The grains' random range on the pad (`None` while neither Time's nor Size's Random is set).
    pub pad_band: Option<[f32; 4]>,
}

/// The Texture Synth's sections as last drawn, beyond the family's record.
#[derive(Debug, Clone, Default)]
pub struct SectionsLayout {
    /// Density's zone marks (each mark's two ends on screen).
    pub zones: Vec<[f32; 4]>,
    /// The Seed toggle: its rect and whether it was lit.
    pub seed: Option<([f32; 4], bool)>,
}

/// The whole panel as last drawn: the family's record plus the Cloud panel's and the footer's.
#[derive(Debug, Clone, Default)]
pub struct TextureLayout {
    pub base: InstrumentLayout,
    pub cloud: CloudLayout,
    pub sections: SectionsLayout,
    /// The footer's notes and rate lines and where they sit.
    pub footer_lines: Vec<(String, [f32; 4])>,
}

/// Whether `plugin`'s editor is this panel.
pub fn handles(plugin: &str) -> bool {
    plugin == TEXTURE_SYNTH
}

/// The help entry of a Texture Synth control: its own for the module's controls and for the
/// shaper's and matrix's entries that say something different here, the Macro Oscillator's for the
/// rest (the same controls doing the same thing).
pub fn help(param: &str) -> Option<Id> {
    Some(match param {
        "time" => Id::TextureSynthTime,
        "size" => Id::TextureSynthSize,
        "shape" => Id::TextureSynthShape,
        "pitch" => Id::TextureSynthPitch,
        "time_random" | "size_random" | "shape_random" | "pitch_random" => Id::TextureSynthRandom,
        "density" => Id::TextureSynthDensity,
        "feedback" => Id::TextureSynthBank,
        "dry_wet" => Id::TextureSynthDryWet,
        "reverb" => Id::TextureSynthReverb,
        "freeze" => Id::TextureSynthFreeze,
        "seed" => Id::TextureSynthSeed,
        "seed_latch" => Id::TextureSynthSeedLatch,
        "quality" => Id::TextureSynthQuality,
        "mono_grains" => Id::TextureSynthMonoGrains,
        "velocity" => Id::TextureSynthVelocity,
        "level" => Id::TextureSynthLevel,
        "bend_range" => Id::TextureSynthBendRange,
        "shaper" => Id::TextureSynthShaper,
        "amp_attack" | "amp_decay" | "amp_sustain" | "amp_release" => Id::TextureSynthAmpAdsr,
        "amp_velocity" => Id::MacroOscAmpVelocity,
        "filter_mode" => Id::TextureSynthFilterMode,
        "filter_slope" => Id::MacroOscFilterSlope,
        "cutoff" => Id::MacroOscCutoff,
        "resonance" => Id::MacroOscResonance,
        "drive" => Id::MacroOscDrive,
        "key_track" => Id::MacroOscKeyTrack,
        "filter_env_amount" => Id::MacroOscFilterEnvAmount,
        "filter_attack" | "filter_decay" | "filter_sustain" | "filter_release" => Id::TextureSynthFilterAdsr,
        _ => return numbered_help(param),
    })
}

/// The help entry of an LFO control (`lfo<n>_<field>`) or a matrix row's (`mod<n>_<field>`).
fn numbered_help(param: &str) -> Option<Id> {
    let (head, field) = param.split_once('_')?;
    if head.strip_prefix("lfo").is_some_and(|n| n == "1" || n == "2") {
        return Some(match field {
            "shape" => Id::TextureSynthLfoShape,
            "rate" => Id::MacroOscLfoRate,
            "sync" => Id::MacroOscLfoSync,
            "division" => Id::MacroOscLfoDivision,
            "retrigger" => Id::MacroOscLfoRetrigger,
            "fade" => Id::MacroOscLfoFade,
            "amount" => Id::MacroOscLfoAmount,
            _ => return None,
        });
    }
    head.strip_prefix("mod")?.parse::<usize>().ok().filter(|n| (1..=ROWS).contains(n))?;
    Some(match field {
        "source" => Id::MacroOscMatrixSource,
        "via" => Id::MacroOscMatrixVia,
        "dest" => Id::TextureSynthMatrixDest,
        "amount" => Id::MacroOscMatrixAmount,
        "curve" => Id::MacroOscMatrixCurve,
        _ => return None,
    })
}

/// The matrix destination a control's parameter is (`None`: no destination modulates it). The
/// module's Time, Size, Shape and Density take the Macro Oscillator's Harmonics, Timbre, Morph and
/// Decay slots, Bank, Dry/Wet and Reverb the three past Pan
/// (`transit_dsp::plugins::texture_synth::DESTINATIONS`).
pub fn destination_of(param: &str) -> Option<usize> {
    Some(match param {
        "pitch" => dst::PITCH,
        "time" => dst::HARMONICS,
        "size" => dst::TIMBRE,
        "shape" => dst::MORPH,
        "density" => dst::DECAY,
        "level" => dst::LEVEL,
        "feedback" => dst::EXTRA1,
        "dry_wet" => dst::EXTRA2,
        "reverb" => dst::EXTRA3,
        "cutoff" => dst::CUTOFF,
        "resonance" => dst::RESONANCE,
        "filter_env_amount" => dst::ENV_AMOUNT,
        "lfo1_rate" => dst::LFO1_RATE,
        "lfo2_rate" => dst::LFO2_RATE,
        "lfo1_amount" => dst::LFO1_AMOUNT,
        "lfo2_amount" => dst::LFO2_AMOUNT,
        _ => return None,
    })
}

/// A destination's group (the routing row's prefix) and its name without the group, as the panel
/// groups them: Pitch, Time, Size and Shape under Grains, Density under Play, Bank under Cloud.
pub fn group_of(dest: usize) -> (&'static str, &'static str) {
    let name = transit_dsp::plugins::texture_synth::DESTINATIONS.get(dest).copied().unwrap_or("Off");
    match dest {
        dst::PITCH | dst::HARMONICS | dst::TIMBRE | dst::MORPH => ("Grains", name),
        dst::DECAY => ("Play", name),
        dst::EXTRA1 => ("Cloud", name),
        dst::LEVEL | dst::PAN | dst::EXTRA2 | dst::EXTRA3 => ("Output", name),
        dst::CUTOFF | dst::RESONANCE => ("Filter", name),
        dst::ENV_AMOUNT => ("Filter", "Env amount"),
        dst::LFO1_RATE | dst::LFO1_AMOUNT => ("LFO 1", name.strip_prefix("LFO 1 ").unwrap_or(name)),
        dst::LFO2_RATE | dst::LFO2_AMOUNT => ("LFO 2", name.strip_prefix("LFO 2 ").unwrap_or(name)),
        _ => ("", name),
    }
}

/// The panel's content height at `width` (the window's inside).
pub fn content_height(app: &StudioApp, ctx: &egui::Context, key: (TrackId, usize), width: f32) -> f32 {
    let Some(ins) = app.builtin_at(key) else { return 0.0 };
    let Some(info) = transit_dsp::plugin_info(&ins.plugin) else { return 0.0 };
    let dev = Dev { key, ins: &ins, info };
    let w = width.max(window::min_width(app) - crate::device_window::edge().x) - 2.0 * space::WINDOW_PADDING;
    let mut h = 2.0 * space::WINDOW_PADDING;
    h += hero_height();
    h += space::PANEL_GAP + instrument_editor::shaper::height(app, dev, w);
    h += space::PANEL_GAP + instrument_editor::modulation::height(app, ctx, dev, w);
    h
}

/// The hero row's height: the taller of the Cloud panel and the sections column.
pub fn hero_height() -> f32 {
    hero::height().max(sections::height())
}

/// Draws the panel's body (below the title bar, above the footer).
pub(crate) fn body(app: &mut StudioApp, ui: &mut Ui, dev: Dev, lay: &mut EditorLayout, out: &mut TextureLayout) {
    let width = ui.available_width().max(window::min_width(app) - crate::device_window::edge().x);
    let origin = ui.cursor().min;
    let w = width - 2.0 * space::WINDOW_PADDING;
    let mut y = origin.y + space::WINDOW_PADDING;
    let x = origin.x + space::WINDOW_PADDING;
    let hero_h = hero_height();
    let left_w = (w - space::PANEL_GAP) * 2.0 / 3.0;
    hero::show(app, ui, dev, Rect::from_min_size(pos2(x, y), vec2(left_w, hero_h)), lay, out);
    let right = Rect::from_min_size(pos2(x + left_w + space::PANEL_GAP, y), vec2(w - left_w - space::PANEL_GAP, hero_h));
    sections::show(app, ui, dev, right, lay, out);
    y += hero_h + space::PANEL_GAP;
    let base = &mut out.base;
    y += instrument_editor::shaper::show(app, ui, dev, Rect::from_min_size(pos2(x, y), vec2(w, 0.0)), lay, base) + space::PANEL_GAP;
    y += instrument_editor::modulation::show(app, ui, dev, Rect::from_min_size(pos2(x, y), vec2(w, 0.0)), lay, base);
    y += space::WINDOW_PADDING;
    ui.allocate_rect(Rect::from_min_max(origin, pos2(origin.x + width, y)), Sense::hover());
}

/// The footer: the credit on the left, the notes and rate lines (each with its help entry), the
/// audio load on the right. The two lines sit side by side in `label.control`, centered in the
/// window as drawn and kept at least 24 from the credit and the load; where they do not fit in one
/// row (the minimum width), they stack, one over the other, in `label.caption`, centered between
/// the credit and the load.
pub(crate) fn footer(app: &StudioApp, ui: &mut Ui, rect: Rect, lay: &mut EditorLayout, out: &mut TextureLayout) {
    instrument_editor::footer(app, ui, rect, CREDIT, Id::TextureSynthCredits, lay, &mut out.base);
    let t = &TOKENS;
    let p = ui.painter().clone();
    let lines = [(NOTES, Id::TextureSynthNotes), (RATE, Id::TextureSynthRate)];
    let credit_end = out.base.credit_rect[2] + FOOTER_GAP;
    let load_w = widgets::role_size(&p, &tokens::READOUT_DISPLAY, &out.base.load).x;
    let load_start = rect.max.x - space::WINDOW_PADDING - load_w - FOOTER_GAP;
    let size = |role: &tokens::TypeRole, s: &str| widgets::role_size(&p, role, s).x;
    let gap = size(&tokens::LABEL_CONTROL, " ");
    let total = size(&tokens::LABEL_CONTROL, NOTES) + gap + size(&tokens::LABEL_CONTROL, RATE);
    let mut placed = Vec::new();
    if credit_end + total <= load_start {
        let mut x = (rect.center().x - total / 2.0).clamp(credit_end, load_start - total);
        for (line, id) in lines {
            let r = widgets::role_text(&p, &tokens::LABEL_CONTROL, line, t.text_faint, Align2::LEFT_CENTER, pos2(x, rect.center().y));
            placed.push((line, id, r));
            x = r.max.x + gap;
        }
    } else {
        let w = lines.iter().map(|(l, _)| size(&tokens::LABEL_CAPTION, l)).fold(0.0, f32::max);
        let x = ((credit_end + load_start) / 2.0 - w / 2.0).max(credit_end);
        let h = instrument_editor::caption_line_h(ui);
        for (i, (line, id)) in lines.into_iter().enumerate() {
            let y = rect.center().y + (i as f32 - 0.5) * h;
            let r = widgets::role_text(&p, &tokens::LABEL_CAPTION, line, t.text_faint, Align2::LEFT_CENTER, pos2(x, y));
            placed.push((line, id, r));
        }
    }
    for (line, id, r) in placed {
        let resp = ui.interact(r, egui::Id::new(("texture_synth_line", out.base.title.uid, line)), Sense::hover());
        crate::help::hover(ui, &resp, id);
        out.footer_lines.push((line.to_string(), r4(r)));
    }
}
