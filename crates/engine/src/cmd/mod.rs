//! The command registry. One module per menu area; each exposes `specs()`.

use crate::{Engine, EngineError, Result};
use serde_json::Value;
use std::sync::OnceLock;
use transit_model::{ClipId, TrackId};
use transit_time::{Range, Samples};

mod audio_midi;
mod audiosuite;
mod clap;
mod clip;
pub(crate) mod clip_bounce;
mod clip_list;
mod clip_more;
mod clip_split;
pub use clip_split::split_refusal;
mod device_pages;
mod edit;
mod edit_more;
mod event;
mod event_more;
mod external_instrument;
mod file;
mod freeze;
mod health;
mod instrument;
mod midi;
mod midi_chord;
pub(crate) mod midi_effect;
pub(crate) use midi_effect::{hosted_load_notes, silent_stage_entry};
mod midi_input;
mod midi_map;
mod midi_output;
mod midi_sync;
mod midi_time;
mod mix;
mod mix_arm;
mod mix_mute;
pub use mix_mute::NO_MASTER_MUTE;
mod more_util;
#[cfg(test)]
#[path = "tests_multiband.rs"]
mod multiband_tests;
mod options;
mod plugin_presets;
mod plugin_scan;
mod plugin_state;
mod query;
mod rack;
mod realtime_render;
pub(crate) mod sampler;
mod sampler_acid;
mod sampler_groups;
mod sampler_kit;
mod sampler_kit_presets;
pub(crate) mod sampler_patch;
mod sampler_slice_detect;
mod sampler_slice_pads;
mod sampler_slices;
mod sampler_state;
mod setup_more;
mod slice_to_midi;
#[cfg(test)]
#[path = "tests_stored_values.rs"]
mod stored_values_tests;
mod surround;
mod tab;
mod takes;
pub(crate) mod track;
mod track_copy;
mod track_height;
mod track_more;
mod track_outputs;
mod track_paste;
mod track_preset_kit;
mod transport;
mod view;
mod view_more;
mod vst3;
mod zoom_toggle;

pub use external_instrument::{external_in_consolidated, external_in_render, measure_blocker as external_measure_blocker};
pub use file::{bounce_consolidated_job, bounce_job, bounce_paths_job, bounce_stems_job, dawproject_reply, export_dawproject_job, stems_reply};
pub use realtime_render::{RealtimePlan, RealtimeStem, RenderMode, realtime_plan, realtime_plan_mode};

pub(crate) use edit::remember_selection;
pub(crate) use plugin_scan::PluginDiscovery;
pub(crate) use sampler_acid::AcidCache;
pub(crate) use sampler_patch::frames_at;
pub(crate) use sampler_slice_detect::ready_sampler_patch;
pub(crate) use sampler_slices::{AtTempo, TempoOrigin, grid_tempo, usable_acid};
pub(crate) use tab::TransientCache;
pub(crate) use track_outputs::PluginOutputs;

/// Explicit targets satisfy selection predicates only; command handlers validate their values.
#[derive(Default)]
pub(crate) struct CommandTargets {
    selection: bool,
    range: bool,
    sources: bool,
}

impl CommandTargets {
    pub(crate) fn from_params(p: &Value) -> Self {
        Self {
            selection: ["track", "tracks", "clip", "clips"].iter().any(|key| p.get(key).is_some()),
            range: p.get("start").is_some() && (p.get("end").is_some() || p.get("length").is_some()),
            sources: p.get("sources").is_some(),
        }
    }
}

pub type Run = fn(&mut Engine, &Value) -> Result<Value>;
/// `Err(reason)` = disabled.
pub type Enabled = fn(&Engine) -> std::result::Result<(), String>;

/// A registered command.
pub struct CommandSpec {
    pub id: &'static str,
    pub label: &'static str,
    /// Menu path, e.g. `["Edit", "Trim"]`; empty = not in menus.
    pub menu: &'static [&'static str],
    pub shortcut: Option<&'static str>,
    /// Human/agent parameter documentation.
    pub params: &'static str,
    pub enabled: Enabled,
    pub run: Run,
    pub journal: bool,
    pub undoable: bool,
    /// Only touches `edit.zoom`, through `Engine::zoom_mut`.
    pub view: bool,
}

/// Serializable description of a command.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CommandInfo {
    pub id: String,
    pub label: String,
    pub menu: Vec<String>,
    pub shortcut: Option<String>,
    pub params: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

impl CommandSpec {
    pub fn info(&self, e: &Engine) -> CommandInfo {
        let en = (self.enabled)(e);
        CommandInfo {
            id: self.id.into(),
            label: self.label.into(),
            menu: self.menu.iter().map(|s| s.to_string()).collect(),
            shortcut: self.shortcut.map(str::to_string),
            params: self.params.into(),
            enabled: en.is_ok(),
            disabled_reason: en.err(),
        }
    }
}

/// `cmd!(id, label, [menu…], shortcut, params, enabled, run)`; `query`/`noundo`/`view` variants.
#[macro_export]
macro_rules! cmd {
    (query $($t:tt)*) => { $crate::cmd!(@spec false, false, false; $($t)*) };
    (noundo $($t:tt)*) => { $crate::cmd!(@spec true, false, false; $($t)*) };
    (view $($t:tt)*) => { $crate::cmd!(@spec false, false, true; $($t)*) };
    (@spec $journal:literal, $undoable:literal, $view:literal; $id:literal, $label:literal, [$($m:literal),*], $sc:expr, $params:literal, $en:expr, $run:expr) => {
        $crate::cmd::CommandSpec { id: $id, label: $label, menu: &[$($m),*], shortcut: $sc, params: $params, enabled: $en, run: $run, journal: $journal, undoable: $undoable, view: $view }
    };
    ($id:literal, $($t:tt)*) => { $crate::cmd!(@spec true, true, false; $id, $($t)*) };
}

pub(crate) use freeze::edits_frozen;

pub fn command_specs() -> &'static [CommandSpec] {
    static SPECS: OnceLock<Vec<CommandSpec>> = OnceLock::new();
    SPECS.get_or_init(|| {
        let mut v = Vec::new();
        v.extend(file::specs());
        v.extend(edit::specs());
        v.extend(edit_more::specs());
        v.extend(view::specs());
        v.extend(track::specs());
        v.extend(track_height::specs());
        v.extend(freeze::specs());
        v.extend(clip::specs());
        v.extend(event::specs());
        v.extend(mix::specs());
        v.extend(options::specs());
        v.extend(transport::specs());
        v.extend(tab::specs());
        v.extend(query::specs());
        v.extend(health::specs());
        v.extend(audiosuite::specs());
        v.extend(audio_midi::specs());
        v.extend(midi::specs());
        v.extend(midi_input::specs());
        v.extend(midi_effect::specs());
        v.extend(device_pages::specs());
        v.extend(midi_map::specs());
        v.extend(midi_output::specs());
        v.extend(midi_sync::specs());
        v.extend(view_more::specs());
        v.extend(track_more::specs());
        v.extend(track_outputs::specs());
        v.extend(clip_more::specs());
        v.extend(clip_bounce::specs());
        v.extend(clip_split::specs());
        v.extend(clip_list::specs());
        v.extend(event_more::specs());
        v.extend(setup_more::specs());
        v.extend(clap::specs());
        v.extend(vst3::specs());
        v.extend(surround::specs());
        v.extend(plugin_state::specs());
        v.extend(plugin_presets::specs());
        v.extend(instrument::specs());
        v.extend(external_instrument::specs());
        v.extend(sampler::specs());
        v.extend(sampler_slices::specs());
        v.extend(sampler_slice_detect::specs());
        v.extend(sampler_slice_pads::specs());
        v.extend(slice_to_midi::specs());
        v.extend(sampler_state::specs());
        v.extend(sampler_groups::specs());
        v.extend(sampler_kit::specs());
        v.extend(sampler_kit_presets::specs());
        v.extend(zoom_toggle::specs());
        v.extend(rack::specs());
        v.extend(takes::specs());
        v
    })
}

pub fn find_command(id: &str) -> Option<&'static CommandSpec> {
    static BY_ID: OnceLock<std::collections::HashMap<&'static str, &'static CommandSpec>> = OnceLock::new();
    BY_ID.get_or_init(|| command_specs().iter().map(|c| (c.id, c)).collect()).get(id).copied()
}

// ---- enablement --------------------------------------------------------------------------

pub fn always(_: &Engine) -> std::result::Result<(), String> {
    Ok(())
}

pub fn has_tracks(e: &Engine) -> std::result::Result<(), String> {
    if e.session().tracks.is_empty() { Err("the session has no tracks".into()) } else { Ok(()) }
}

pub fn has_selection(e: &Engine) -> std::result::Result<(), String> {
    let s = e.session();
    if !e.command_targets.selection && s.edit.selected_tracks.is_empty() && s.edit.selected_clips.is_empty() {
        Err("nothing is selected".into())
    } else {
        Ok(())
    }
}

pub fn has_range(e: &Engine) -> std::result::Result<(), String> {
    let s = e.session();
    if !e.command_targets.selection
        && !e.command_targets.range
        && (s.edit.selected_tracks.is_empty() || crate::zone_read::selection(s).is_empty())
        && s.edit.selected_clips.is_empty()
    {
        Err("make an edit selection first".into())
    } else {
        Ok(())
    }
}

pub fn can_undo(e: &Engine) -> std::result::Result<(), String> {
    if e.can_undo() { Ok(()) } else { Err("nothing to undo".into()) }
}

pub fn can_redo(e: &Engine) -> std::result::Result<(), String> {
    if e.can_redo() { Ok(()) } else { Err("nothing to redo".into()) }
}

pub fn has_clipboard(e: &Engine) -> std::result::Result<(), String> {
    if e.clipboard.tracks.is_empty() { Err("the clipboard is empty".into()) } else { Ok(()) }
}

// ---- params ------------------------------------------------------------------------------

pub fn bad(cmd: &str, msg: impl Into<String>) -> EngineError {
    EngineError::BadParams(cmd.to_string(), msg.into())
}

/// A refused paste as `cmd`'s error: Shuffle's reason as before, a locked destination as its notice.
pub fn paste_refused(cmd: &str, why: crate::edit::PasteRefused) -> EngineError {
    match why {
        crate::edit::PasteRefused::Shuffle(why) => bad(cmd, why),
        crate::edit::PasteRefused::Locked(why) => why.into(),
    }
}

pub fn f64_or(p: &Value, key: &str, d: f64) -> f64 {
    p.get(key).and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(d)
}

pub fn f32_or(p: &Value, key: &str, d: f32) -> f32 {
    f64_or(p, key, f64::from(d)) as f32
}

pub fn i64_or(p: &Value, key: &str, d: i64) -> i64 {
    p.get(key).and_then(|v| v.as_i64().or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f.round() as i64))).unwrap_or(d)
}

pub fn bool_or(p: &Value, key: &str, d: bool) -> bool {
    p.get(key).and_then(Value::as_bool).unwrap_or(d)
}

pub fn str_param<'a>(p: &'a Value, key: &str) -> Option<&'a str> {
    p.get(key).and_then(Value::as_str)
}

/// Resolve a track from `track` (id number or name) params.
pub fn track_param(e: &Engine, cmd: &str, p: &Value, key: &str) -> Result<Option<TrackId>> {
    let Some(v) = p.get(key) else { return Ok(None) };
    let s = e.session();
    if let Some(n) = v.as_u64() {
        return s.track(TrackId(n)).map(|t| Some(t.id)).ok_or_else(|| bad(cmd, format!("no track with id {n}")));
    }
    if let Some(name) = v.as_str() {
        return s.track_by_name(name).map(|t| Some(t.id)).ok_or_else(|| bad(cmd, format!("no track named `{name}`")));
    }
    Err(bad(cmd, format!("`{key}` must be a track id or name")))
}

/// Tracks to act on: `tracks` (array of ids/names) or `track`, else the selected tracks.
pub fn tracks_param(e: &Engine, cmd: &str, p: &Value) -> Result<Vec<TrackId>> {
    if let Some(arr) = p.get("tracks").and_then(Value::as_array) {
        let s = e.session();
        let mut out = Vec::new();
        for v in arr {
            let id = match (v.as_u64(), v.as_str()) {
                (Some(n), _) => s.track(TrackId(n)).map(|t| t.id),
                (_, Some(name)) => s.track_by_name(name).map(|t| t.id),
                _ => None,
            };
            out.push(id.ok_or_else(|| bad(cmd, format!("unknown track {v}")))?);
        }
        return Ok(out);
    }
    if let Some(t) = track_param(e, cmd, p, "track")? {
        return Ok(vec![t]);
    }
    Ok(e.target_tracks())
}

/// Like `tracks_param` but errors when empty.
pub fn tracks_required(e: &Engine, cmd: &str, p: &Value) -> Result<Vec<TrackId>> {
    let t = tracks_param(e, cmd, p)?;
    if t.is_empty() { Err(bad(cmd, "no tracks: pass `track`/`tracks` or select tracks")) } else { Ok(t) }
}

/// Fills a new insert's or instrument's parameter map with the plugin's defaults. A hosted plugin
/// (CLAP, VST3, Audio Unit) keeps its settings in its own state, so its map starts empty:
/// the defaults it reports are often 0, and pushing them would overwrite what it loads by itself
/// (Rhapsody came up with its volume and pan at minimum).
pub(crate) fn fill_default_params(ins: &mut transit_model::Insert, info: &transit_dsp::PluginInfo) {
    if transit_mix::is_third_party(info.id) {
        return;
    }
    for pi in info.params {
        ins.params.insert(pi.id.to_string(), pi.default);
    }
}

/// [`fill_default_params`] for an insert made from its id alone: a built-in's table, looked up by
/// its id, written whole (#753); a hosted plug-in or an unknown id keeps its empty map. Every
/// command or import that creates a device calls this; loading a session never does, so a map
/// stored empty stays empty.
pub(crate) fn fill_builtin_defaults(ins: &mut transit_model::Insert) {
    if let Some(info) = transit_dsp::plugin_info(&ins.plugin) {
        fill_default_params(ins, info);
    }
}

/// The whole table of the Macro Oscillator that loading put in place of the retired Subtractive
/// Synth (#234, #753): every parameter the build has and the substitute does not already store is
/// written at this build's default, so the session, once saved, no longer follows a later change
/// of a default. What the substitution stored (its level) is kept. `stored` is the session as the
/// file had it, which names the tracks that were substituted; `None` (the load changed nothing)
/// leaves `s` alone. A file that is never saved again still follows the defaults of the build that
/// opens it.
pub(crate) fn fill_substituted_defaults(s: &mut transit_model::Session, stored: Option<&transit_model::Session>) {
    let Some(stored) = stored else { return };
    for t in &stored.tracks {
        if t.instrument.as_ref().is_some_and(|i| i.plugin == transit_model::legacy_synth::RETIRED_SYNTH_ID)
            && let Some(ins) = s.track_mut(t.id).and_then(|x| x.instrument.as_mut())
        {
            fill_missing_defaults(ins);
        }
    }
}

/// [`fill_builtin_defaults`] for an insert that already stores some values: the ones it stores stay.
pub(crate) fn fill_missing_defaults(ins: &mut transit_model::Insert) {
    if let Some(info) = transit_dsp::plugin_info(&ins.plugin).filter(|i| !transit_mix::is_third_party(i.id)) {
        for pi in info.params {
            ins.params.entry(pi.id.to_string()).or_insert(pi.default);
        }
    }
}

/// Writes the whole table of every clip-effect module a clip has switched on (#753): a module runs
/// while any of its parameters is stored, and a device stores every value, so the first value set
/// brings the rest at this build's defaults and a later change of a default never moves the clip.
/// What is stored stays; a module with no stored value stays off. The clip's gain is a single
/// value, not a table, and is stored only when set.
pub(crate) fn fill_clip_fx_defaults(s: &mut transit_model::Session, clip: transit_model::ClipId) {
    let pre = format!("clip_fx.{}.", clip.0);
    for (module, info) in transit_mix::clip_fx_tables() {
        let on = format!("{pre}{module}");
        let stored = s.edit.values.range(on.clone()..).next().is_some_and(|(k, _)| k.starts_with(&on));
        if stored {
            for pi in info.params {
                s.edit.values.entry(format!("{on}{}", pi.id)).or_insert(f64::from(pi.default));
            }
        }
    }
}

pub use transit_time::MAX_POSITION;

/// Position from `key`: a number of samples, or `{"seconds": x}`, or a string in the main counter format.
/// Values are clamped to ±[`MAX_POSITION`].
pub fn position_param(e: &Engine, cmd: &str, p: &Value, key: &str) -> Result<Option<Samples>> {
    Ok(position_param_raw(e, cmd, p, key)?.map(|v| v.clamp(-MAX_POSITION, MAX_POSITION)))
}

fn position_param_raw(e: &Engine, cmd: &str, p: &Value, key: &str) -> Result<Option<Samples>> {
    let Some(v) = p.get(key) else { return Ok(None) };
    let s = e.session();
    if let Some(n) = v.as_i64() {
        return Ok(Some(n));
    }
    if let Some(f) = v.as_f64() {
        return Ok(Some(transit_time::to_samples(f)));
    }
    if let Some(secs) = v.get("seconds").and_then(Value::as_f64) {
        return Ok(Some(s.sample_rate.samples(secs)));
    }
    if let Some(text) = v.as_str() {
        // Try each format, starting with an explicit prefix like "bars_beats:5|1|000".
        let (fmt, body) = match text.split_once(':') {
            Some((f, b)) if transit_time::TimeFormat::from_id(f).is_some() => (transit_time::TimeFormat::from_id(f), b),
            _ => (None, text),
        };
        let fmts: Vec<transit_time::TimeFormat> = match fmt {
            Some(f) => vec![f],
            None => {
                let mut v = vec![s.edit.main_counter];
                v.extend(transit_time::TimeFormat::ALL);
                v
            }
        };
        for f in fmts {
            if let Ok(x) = s.parse_position(body, f) {
                return Ok(Some(x));
            }
        }
        return Err(bad(cmd, format!("cannot parse position `{text}`")));
    }
    Err(bad(cmd, format!("`{key}` must be samples, {{seconds}}, or a time string")))
}

/// Range from `start`/`end` params, else the edit selection read from the session start (ADR 0052
/// decision 7).
pub fn range_param(e: &Engine, cmd: &str, p: &Value) -> Result<Range> {
    let st = position_param(e, cmd, p, "start")?;
    let en = position_param(e, cmd, p, "end")?;
    let len = position_param(e, cmd, p, "length")?;
    match (st, en, len) {
        (Some(a), Some(b), _) => Ok(Range::new(a, b)),
        (Some(a), None, Some(l)) => Ok(Range::new(a, a.saturating_add(l))),
        (Some(a), None, None) => Ok(Range::point(a)),
        _ => Ok(crate::zone_read::selection(e.session())),
    }
}

pub fn clip_id(p: &Value, cmd: &str) -> Result<ClipId> {
    p.get("clip").and_then(Value::as_u64).map(ClipId).ok_or_else(|| bad(cmd, "`clip` id required"))
}

pub fn clip_ids_param(e: &Engine, p: &Value) -> Vec<ClipId> {
    if let Some(arr) = p.get("clips").and_then(Value::as_array) {
        return arr.iter().filter_map(Value::as_u64).map(ClipId).collect();
    }
    if let Some(n) = p.get("clip").and_then(Value::as_u64) {
        return vec![ClipId(n)];
    }
    let s = e.session();
    if !s.edit.selected_clips.is_empty() {
        return s.edit.selected_clips.clone();
    }
    // Clips touched by the edit selection on selected tracks.
    let r = s.edit.selection;
    s.tracks
        .iter()
        .filter(|t| s.edit.selected_tracks.contains(&t.id))
        .flat_map(|t| t.clips().iter().filter(move |c| if r.is_empty() { c.range().contains(r.start) } else { c.range().overlaps(&r) }).map(|c| c.id))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_parameters_do_not_bypass_non_selection_prerequisites_issue_10() {
        let mut e = Engine::default();
        for id in ["edit.undo", "edit.redo", "edit.paste"] {
            for params in [serde_json::json!({"at": 0}), serde_json::json!({"start": 0}), serde_json::json!({"track": 1})] {
                assert!(matches!(e.execute(id, &params), Err(EngineError::Disabled(..))), "{id}: {params}");
            }
        }
        let t = e.session_mut().add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Mono, None);
        e.execute("mix.volume", &serde_json::json!({"track": t.0, "db": -6.0})).unwrap();
        assert_eq!(e.session().track(t).unwrap().mixer.volume_db, -6.0);
        assert!(matches!(e.execute("mix.volume", &serde_json::json!({"at": 0, "db": 1.0})), Err(EngineError::Disabled(..))));
    }

    #[test]
    fn ids_are_unique_and_documented() {
        let mut seen = std::collections::HashSet::new();
        for c in command_specs() {
            assert!(seen.insert(c.id), "duplicate command id {}", c.id);
            assert!(!c.label.is_empty());
            assert!(c.id.contains('.'), "ids are namespaced: {}", c.id);
        }
        assert!(command_specs().len() > 150, "only {} commands", command_specs().len());
    }

    #[test]
    fn every_command_survives_empty_params() {
        // No command may panic with `{}` params on an empty or demo session.
        // Without a path the score writers put their file in the system temp folder; give them one in a guarded folder.
        let dir = transit_test_support::TestDir::created("empty-params");
        for demo in [false, true] {
            for c in command_specs() {
                if matches!(c.id, "app.quit") {
                    continue;
                }
                let mut e = if demo { crate::demo::demo_engine() } else { Engine::default() };
                let params = match c.id {
                    "file.export_sibelius" | "file.send_to_sibelius" | "file.print_score" => {
                        serde_json::json!({"path": dir.join("score.out").to_string_lossy()})
                    }
                    _ => serde_json::json!({}),
                };
                let r = e.execute(c.id, &params);
                if let Err(EngineError::Internal(id, msg)) = r {
                    panic!("{id} panicked: {msg}");
                }
            }
        }
    }
}
