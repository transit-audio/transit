//! The MIDI effect slot of a track (#201, ADR 0036): built-in MIDI effects ahead of the
//! instrument, in processing order, each bypassable (Ableton's MIDI effects before the
//! instrument, Logic's MIDI FX above it). Every edit is one undo step. The mix ends the notes the
//! chain started when an effect is added, removed, moved, replaced or bypassed (`transit_mix`
//! `midi_fx`). Hosted VST3 and CLAP MIDI effects (ADR 0064) are reached through these commands
//! only (the control channel and headless scripts) until the visibility slice: no menu or listing
//! offers one.

use super::*;
use crate::cmd;
use serde_json::json;
use transit_dsp::PluginInfo;
use transit_model::{MAX_MIDI_EFFECTS, MidiEffectSlot, Session, Track};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "engine.midi_effects", "List MIDI Effects", [], None, "{}", always, |_, _| {
            Ok(Value::Array(
                transit_dsp::midi_fx::REGISTRY
                    .iter()
                    .map(|i| {
                        json!({
                            "id": i.id,
                            "name": i.name,
                            "params": i.params.iter().map(|p| json!({"id": p.id, "name": p.name, "min": p.min, "max": p.max, "default": p.default})).collect::<Vec<_>>(),
                        })
                    })
                    .collect(),
            ))
        }),
        cmd!(
            "mix.midi_effect",
            "Add MIDI Effect",
            [],
            None,
            "{track?, plugin: id (engine.midi_effects), at?: index (default: the end), params?: {id: value}} — an instrument track or a rack, at most 8",
            has_selection,
            add
        ),
        cmd!(
            "mix.midi_effect_replace",
            "Replace MIDI Effect",
            [],
            None,
            "{track?, index, plugin: id (engine.midi_effects)} — another effect in the slot, keeping the slot's automation lanes",
            has_selection,
            replace
        ),
        cmd!("mix.midi_effect_remove", "Remove MIDI Effect", [], None, "{track?, index}", has_selection, remove),
        cmd!("mix.midi_effect_move", "Move MIDI Effect", [], None, "{track?, from, to}", has_selection, move_fx),
        cmd!("mix.midi_effect_bypass", "Bypass MIDI Effect", [], None, "{track?, index, value?: bool (default: toggle)}", has_selection, bypass),
        cmd!(
            "mix.midi_effect_param",
            "Set MIDI Effect Parameter",
            [],
            None,
            "{track?, index, param, value} (clamped into range)",
            has_selection,
            param
        ),
        cmd!(
            "mix.midi_effect_params",
            "Set MIDI Effect Parameters",
            [],
            None,
            "{track?, index, params: {id: value}} (each clamped into range; one undo step, as a preset recall)",
            has_selection,
            params
        ),
    ]
}

fn track_of<'a>(e: &'a mut Engine, cmd: &str, p: &Value) -> Result<&'a mut Track> {
    let t = tracks_required(e, cmd, p)?.first().copied().ok_or_else(|| bad(cmd, "no track"))?;
    let tr = e.session_mut().track_mut(t).ok_or_else(|| bad(cmd, "no track"))?;
    // The chain feeds the instrument: a MIDI track's external output (#61) does not go through it.
    // A rack's chain feeds every member (ADR 0036).
    if tr.kind != transit_model::TrackKind::Instrument && !tr.is_rack() {
        return Err(bad(cmd, "MIDI effects go on an instrument track or a rack"));
    }
    Ok(tr)
}

fn index_of(p: &Value, key: &str, cmd: &str, len: usize) -> Result<usize> {
    let i = p.get(key).and_then(Value::as_u64).ok_or_else(|| bad(cmd, format!("`{key}` must be an index")))?;
    usize::try_from(i).ok().filter(|i| *i < len).ok_or_else(|| bad(cmd, format!("`{key}` {i} is not a MIDI effect of the track ({len})")))
}

/// A fresh built-in MIDI effect `plugin` with its default values, for command `cmd`.
fn builtin(cmd: &str, plugin: &str) -> Result<(MidiEffectSlot, &'static PluginInfo)> {
    let info = transit_dsp::midi_fx::info(plugin).ok_or_else(|| {
        let ids: Vec<&str> = transit_dsp::midi_fx::REGISTRY.iter().map(|i| i.id).collect();
        bad(cmd, format!("`{plugin}` is not a MIDI effect (built-ins: {})", ids.join(", ")))
    })?;
    let mut fx = MidiEffectSlot::new(info.id);
    for pi in info.params {
        fx.params.insert(pi.id.to_string(), pi.default);
    }
    Ok((fx, info))
}

fn add(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.midi_effect";
    let plugin = str_param(p, "plugin").ok_or_else(|| bad(CMD, "`plugin` required"))?;
    if transit_mix::is_third_party(plugin) {
        return add_hosted(e, p, plugin.to_string());
    }
    let (mut fx, info) = builtin(CMD, plugin)?;
    if let Some(obj) = p.get("params").and_then(Value::as_object) {
        for (k, v) in obj {
            let pi = info.param(k).ok_or_else(|| bad(CMD, format!("`{}` has no parameter `{k}`", info.id)))?;
            let v = v.as_f64().filter(|f| f.is_finite()).ok_or_else(|| bad(CMD, format!("`{k}` needs a number")))?;
            fx.params.insert(k.clone(), pi.clamp(v as f32));
        }
    }
    let at = p.get("at").and_then(Value::as_u64).map(|i| usize::try_from(i).unwrap_or(usize::MAX));
    let tr = track_of(e, CMD, p)?;
    let index = tr.add_midi_effect(fx, at).ok_or_else(|| bad(CMD, format!("the track has {MAX_MIDI_EFFECTS} MIDI effects, the most it holds")))?;
    Ok(json!({"track": tr.id, "index": index, "plugin": info.id}))
}

/// A hosted MIDI effect (ADR 0064, 2.6 and decision 12): accepted only when the scan's probe found
/// a note output transit reads (`note_output == Some(true)` in its cached descriptor), never on a
/// rack (10.2). Until the visibility slice this command, through the control channel and headless
/// scripts, is the only way in: no menu or listing offers a hosted id (`engine.midi_effects` lists
/// the built-ins only). It is added with no parameter values set (its plug-in's own defaults and
/// state); `mix.midi_effect_param(s)` set them afterwards (HM3).
fn add_hosted(e: &mut Engine, p: &Value, plugin: String) -> Result<Value> {
    const CMD: &str = "mix.midi_effect";
    if !hosted_qualifies(&plugin) {
        return Err(bad(CMD, format!("`{plugin}` has no note output transit reads (or the plug-in scan has not probed it)")));
    }
    if p.get("params").is_some() {
        return Err(bad(CMD, "a hosted MIDI effect takes no `params` here"));
    }
    let at = p.get("at").and_then(Value::as_u64).map(|i| usize::try_from(i).unwrap_or(usize::MAX));
    let tr = track_of(e, CMD, p)?;
    if tr.is_rack() {
        return Err(bad(CMD, ON_RACK));
    }
    let index = tr
        .add_midi_effect(MidiEffectSlot::new(plugin.clone()), at)
        .ok_or_else(|| bad(CMD, format!("the track has {MAX_MIDI_EFFECTS} MIDI effects, the most it holds")))?;
    Ok(json!({"track": tr.id, "index": index, "plugin": plugin}))
}

/// Why a hosted MIDI effect is refused on a rack (ADR 0064, 10.2).
const ON_RACK: &str = "Hosted MIDI effects go on an instrument track until racks run one chain for all members";

/// `mix.midi_effect_replace` (ADR 0064, 8.4): another effect, hosted or built-in, in an existing slot
/// in one undo step. The slot's automation lanes stay: a lane naming a parameter the new effect
/// lacks is inert, and works again if an effect that has it returns. The new effect starts as `add`
/// makes it (a built-in at its defaults, a hosted one with no values set, neither bypassed), and
/// takes the slot's place as a new stage (the mix ends the chain's notes, an edit). A hosted id
/// qualifies as for `add` and is refused on a rack.
fn replace(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.midi_effect_replace";
    let plugin = str_param(p, "plugin").ok_or_else(|| bad(CMD, "`plugin` required"))?.to_string();
    let fx = if transit_mix::is_third_party(&plugin) {
        if !hosted_qualifies(&plugin) {
            return Err(bad(CMD, format!("`{plugin}` has no note output transit reads (or the plug-in scan has not probed it)")));
        }
        MidiEffectSlot::new(plugin.clone())
    } else {
        builtin(CMD, &plugin)?.0
    };
    let tr = track_of(e, CMD, p)?;
    if fx.is_hosted() && tr.is_rack() {
        return Err(bad(CMD, ON_RACK));
    }
    let i = index_of(p, "index", CMD, tr.midi_effects.len())?;
    let id = fx.plugin.clone();
    let old = tr.replace_midi_effect(i, fx).ok_or_else(|| bad(CMD, "no such MIDI effect"))?;
    Ok(json!({"track": tr.id, "index": i, "plugin": id, "replaced": old.plugin}))
}

/// Whether the scan's probe found a readable note output for the hosted id `id` (2.6).
fn hosted_qualifies(id: &str) -> bool {
    #[cfg(test)]
    {
        tests::QUALIFIED.with(|q| q.borrow().iter().any(|x| x == id))
    }
    #[cfg(not(test))]
    {
        qualifies(id, transit_vst3_host::cached().as_deref(), transit_clap_host::cached().as_deref())
    }
}

/// [`hosted_qualifies`] over the scan's descriptors: the class with that id has a probe outcome
/// that answered with a note output. A class whose probe failed, or that no scan listed, does not.
fn qualifies(id: &str, vst3: Option<&[transit_vst3_host::Vst3Descriptor]>, clap: Option<&[transit_clap_host::ClapDescriptor]>) -> bool {
    let yes = |o: &transit_clap_host::ProbeOutcome| o.note_output == Some(true);
    vst3.is_some_and(|all| all.iter().any(|d| d.id == id && yes(&d.probe))) || clap.is_some_and(|all| all.iter().any(|d| d.id == id && yes(&d.probe)))
}

fn remove(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.midi_effect_remove";
    let tr = track_of(e, CMD, p)?;
    let i = index_of(p, "index", CMD, tr.midi_effects.len())?;
    let fx = tr.remove_midi_effect(i).ok_or_else(|| bad(CMD, "no such MIDI effect"))?;
    Ok(json!({"track": tr.id, "removed": fx.plugin}))
}

fn move_fx(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.midi_effect_move";
    let tr = track_of(e, CMD, p)?;
    let n = tr.midi_effects.len();
    let (from, to) = (index_of(p, "from", CMD, n)?, index_of(p, "to", CMD, n)?);
    if !tr.move_midi_effect(from, to) {
        return Err(bad(CMD, "`from` and `to` are the same place"));
    }
    Ok(json!({"track": tr.id, "from": from, "to": to}))
}

fn bypass(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.midi_effect_bypass";
    let value = p.get("value").and_then(Value::as_bool);
    let tr = track_of(e, CMD, p)?;
    let i = index_of(p, "index", CMD, tr.midi_effects.len())?;
    let fx = tr.midi_effects.get_mut(i).ok_or_else(|| bad(CMD, "no such MIDI effect"))?;
    fx.bypass = value.unwrap_or(!fx.bypass);
    Ok(json!({"bypass": fx.bypass}))
}

/// The parameter table of MIDI effect `plugin` and how a value is clamped by it: a built-in's
/// registry entry (its own rule), or a hosted plug-in's registry table (ADR 0064, decision 12: the
/// parameters its instance reports, hidden and read-only ones left out), clamped into each
/// parameter's range as a hosted insert's values are.
fn param_table(cmd: &str, plugin: &str) -> Result<(&'static PluginInfo, bool)> {
    if transit_mix::is_third_party(plugin) {
        return Ok((hosted_table(cmd, plugin)?, true));
    }
    let info = transit_dsp::midi_fx::info(plugin).ok_or_else(|| bad(cmd, format!("`{plugin}` is not a MIDI effect this build knows")))?;
    Ok((info, false))
}

/// `value` for parameter `k` of `info` (see [`param_table`]); `None` when the table lacks it.
fn clamped(info: &PluginInfo, hosted: bool, k: &str, value: f32) -> Option<f32> {
    let pi = info.param(k)?;
    Some(if hosted { value.clamp(pi.min, pi.max) } else { pi.clamp(value) })
}

/// A hosted plug-in's registry table ([`super::clap::require_info`]: from the hosts' caches, else
/// read on the plug-in host thread; "loading" while that read runs).
fn hosted_table(cmd: &str, plugin: &str) -> Result<&'static PluginInfo> {
    #[cfg(test)]
    {
        tests::TABLES.with(|t| t.borrow().iter().find(|(id, _)| id == plugin).map(|(_, info)| *info)).ok_or_else(|| super::clap::unknown(cmd, plugin))
    }
    #[cfg(not(test))]
    {
        super::clap::require_info(cmd, plugin)
    }
}

fn param(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.midi_effect_param";
    let id = str_param(p, "param").ok_or_else(|| bad(CMD, "`param` required"))?.to_string();
    let value = p.get("value").and_then(Value::as_f64).filter(|v| v.is_finite()).ok_or_else(|| bad(CMD, "`value` must be a number"))? as f32;
    let tr = track_of(e, CMD, p)?;
    let i = index_of(p, "index", CMD, tr.midi_effects.len())?;
    let plugin = tr.midi_effects.get(i).ok_or_else(|| bad(CMD, "no such MIDI effect"))?.plugin.clone();
    let (info, hosted) = param_table(CMD, &plugin)?;
    let v = clamped(info, hosted, &id, value).ok_or_else(|| bad(CMD, format!("`{}` has no parameter `{id}`", info.id)))?;
    let tr = track_of(e, CMD, p)?;
    let fx = tr.midi_effects.get_mut(i).ok_or_else(|| bad(CMD, "no such MIDI effect"))?;
    fx.params.insert(id, v);
    Ok(json!({"value": v}))
}

fn params(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.midi_effect_params";
    let obj = p.get("params").and_then(Value::as_object).ok_or_else(|| bad(CMD, "`params` must be an object"))?.clone();
    let tr = track_of(e, CMD, p)?;
    let i = index_of(p, "index", CMD, tr.midi_effects.len())?;
    let plugin = tr.midi_effects.get(i).ok_or_else(|| bad(CMD, "no such MIDI effect"))?.plugin.clone();
    let (info, hosted) = param_table(CMD, &plugin)?;
    // Check every value before writing any, so a bad one changes nothing.
    let mut values = Vec::with_capacity(obj.len());
    for (k, v) in &obj {
        if info.param(k).is_none() {
            return Err(bad(CMD, format!("`{}` has no parameter `{k}`", info.id)));
        }
        let v = v.as_f64().filter(|f| f.is_finite()).ok_or_else(|| bad(CMD, format!("`{k}` needs a number")))?;
        values.push((k.clone(), clamped(info, hosted, k, v as f32).unwrap_or(v as f32)));
    }
    let tr = track_of(e, CMD, p)?;
    let fx = tr.midi_effects.get_mut(i).ok_or_else(|| bad(CMD, "no such MIDI effect"))?;
    for (k, v) in &values {
        fx.params.insert(k.clone(), *v);
    }
    Ok(json!({"set": values.len()}))
}

/// Whether the plug-in scan lists the hosted id `id`: `Some(true)` when a scanned file has that
/// class, `Some(false)` when its format's scan has published and lists no such class, `None` before
/// that format's scan has published anything (nothing can be said yet). With the class's name when
/// it is listed.
pub(crate) fn listed(id: &str) -> Option<Option<String>> {
    #[cfg(test)]
    {
        tests::LISTED.with(|l| l.borrow().as_ref().map(|all| all.iter().find(|(x, _)| x == id).map(|(_, name)| name.clone())))
    }
    #[cfg(not(test))]
    {
        if id.starts_with(transit_vst3_host::ID_PREFIX) {
            transit_vst3_host::cached().map(|all| all.into_iter().find(|d| d.id == id).map(|d| d.name))
        } else if id.starts_with(transit_clap_host::ID_PREFIX) {
            transit_clap_host::cached().map(|all| all.into_iter().find(|d| d.id == id).map(|d| d.name))
        } else {
            None
        }
    }
}

/// Test seam: what [`listed`] reads on this thread (`None`: no scan has published; `Some` lists
/// (id, name) pairs), for tests outside this module (the offline render's not-installed report).
#[cfg(test)]
pub(crate) fn set_listed_for_test(listed: Option<Vec<(String, String)>>) {
    tests::LISTED.with(|l| *l.borrow_mut() = listed);
}

/// What a note calls hosted plug-in `id`: its scanned name, else its id (a plug-in that is not
/// installed has no name this build knows).
pub(crate) fn hosted_name(id: &str) -> String {
    listed(id).flatten().unwrap_or_else(|| id.to_string())
}

/// The load notes for a session's hosted MIDI effects (ADR 0064): a stage whose plug-in the scan
/// does not list (7.3), and a stage on a rack's chain, which is silent until the rack stage (10.2).
/// The slots stay as they were read (id, parameters, state, pages). A bypassed stage is not silent,
/// so it gets no note; a stage whose plug-in a scan has not looked for yet gets none either.
pub(crate) fn hosted_load_notes(s: &Session) -> Vec<String> {
    let mut out = Vec::new();
    for t in &s.tracks {
        for fx in t.midi_effects.iter().filter(|fx| fx.is_hosted() && !fx.bypass) {
            let name = hosted_name(&fx.plugin);
            if t.is_rack() {
                out.push(format!(
                    "{name} (MIDI effect on {}) is not available on a rack. The stage is silent; bypass it to hear the notes without it.",
                    t.name
                ));
            } else if listed(&fx.plugin) == Some(None) {
                out.push(format!(
                    "{name} (MIDI effect on {}) is not installed. The stage is silent; bypass it to hear the track's notes without it.",
                    t.name
                ));
            }
        }
    }
    out
}

/// An offline render's entry for a hosted MIDI effect stage that was silent for part of it (ADR
/// 0064, 7.5): "Keys: <name> (MIDI effect) is not installed; the export has no notes from it." A
/// stage with no instance is "not installed" when the scan lists no such plug-in, else it "could
/// not be created".
pub(crate) fn silent_stage_entry(s: &Session, stage: &transit_mix::SilentStage) -> String {
    use transit_mix::StageSilence as S;
    let track = s.track(stage.track).map_or("A track", |t| t.name.as_str());
    let state = match stage.silence {
        S::NoInstance if listed(&stage.plugin) == Some(None) => "is not installed",
        S::NoInstance => "could not be created",
        S::OnRack => "is not available on a rack",
        S::NoNotes => "does not write notes",
        S::CouldNotRestart => "could not restart",
        S::Failed => "reported a processing error",
    };
    format!("{track}: {} (MIDI effect) {state}; the export has no notes from it.", hosted_name(&stage.plugin))
}

#[cfg(test)]
#[path = "midi_effect_tests.rs"]
mod tests;
