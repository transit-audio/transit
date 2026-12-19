//! Instrument outputs feeding tracks (ADR 0068 decision 1.6): `track.input` with `from`,
//! `track.new_from_output` and `track.new_from_outputs`, with their refusals, and the machine's table
//! of the outputs each live instance declares.
//!
//! The engine never touches a plug-in instance: the host that makes one tells the engine what it
//! declares ([`Engine::set_plugin_outputs`]) and the instance's display name, keyed by the track
//! and the plug-in in its instrument slot, so a replaced plug-in's list never answers for the new
//! one. A route made from the table saves that name, so a replaced instrument is named by it. The table is per machine, like
//! the I/O map: setting it neither dirties the session nor makes an undo step. A slot the host has
//! not reported declares no extra output.

use super::*;
use crate::cmd;
use serde_json::json;
use transit_dsp::OutputDesc;
use transit_model::audio_from::{self, AudioFrom, OutputKey, SourceSlot};
use transit_model::{ChannelFormat, Route, Session, TrackId, TrackKind};

/// The most outputs a plug-in gives (#298: 64 buses per direction, the main one included).
pub const MAX_OUTPUT_INDEX: u32 = 63;

/// The display name and the outputs each live instance declares, by (track, plug-in id of its
/// instrument slot).
#[derive(Debug, Default, Clone)]
pub(crate) struct PluginOutputs(std::collections::BTreeMap<(TrackId, String), (String, Vec<OutputDesc>)>);

impl Engine {
    /// The host made (or re-prepared) the instance in `track`'s instrument slot, a `plugin` whose
    /// display name is `name` (the name its card shows; empty when the host has none), which
    /// declares `outputs` beyond its main one (`transit_dsp::Plugin::outputs`). An empty list
    /// forgets it. Not an edit: no undo step, the session stays as it was.
    pub fn set_plugin_outputs(&mut self, track: TrackId, plugin: &str, name: &str, outputs: Vec<OutputDesc>) {
        let key = (track, plugin.to_string());
        if outputs.is_empty() {
            self.plugin_outputs.0.remove(&key);
        } else {
            self.plugin_outputs.0.insert(key, (name.to_string(), outputs));
        }
    }

    /// The outputs the instrument in `track`'s slot declares now (empty when the host has reported
    /// none for the plug-in the slot holds), at most outputs 2 to 64 (decision 6).
    #[must_use]
    pub fn plugin_outputs(&self, track: TrackId) -> Vec<OutputDesc> {
        let Some(plugin) = self.session().track(track).and_then(|t| t.instrument.as_ref()).map(|i| i.plugin.clone()) else { return Vec::new() };
        self.plugin_outputs
            .0
            .get(&(track, plugin))
            .map_or_else(Vec::new, |(_, o)| o.iter().filter(|d| d.index <= MAX_OUTPUT_INDEX).cloned().collect())
    }

    /// The display name the host reported with the outputs of the instrument in `track`'s slot
    /// (empty when it has reported none for the plug-in the slot holds).
    fn plugin_display_name(&self, track: TrackId) -> String {
        let Some(plugin) = self.session().track(track).and_then(|t| t.instrument.as_ref()).map(|i| i.plugin.clone()) else { return String::new() };
        self.plugin_outputs.0.get(&(track, plugin)).map_or_else(String::new, |(name, _)| name.clone())
    }
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "track.new_from_output",
            "New Track from Output",
            [],
            None,
            "{track, slot?: instrument, output: number (2 to 64) or name} — an aux track after the source, named \"<source> <output>\", taking that output",
            has_tracks,
            new_from_output
        ),
        cmd!(
            "track.new_from_outputs",
            "New Tracks for All Unused Outputs",
            [],
            None,
            "{track, slot?: instrument} — one aux track per output no track takes",
            has_tracks,
            new_from_outputs
        ),
    ]
}

/// `slot`: absent or "instrument" in installments M1 to M5 (decision 1.6).
fn slot_param(cmd: &str, p: &Value) -> Result<SourceSlot> {
    match p.get("slot") {
        None | Some(Value::Null) => Ok(SourceSlot::Instrument),
        Some(Value::String(s)) if s == "instrument" => Ok(SourceSlot::Instrument),
        Some(_) => Err(bad(cmd, "`slot` must be \"instrument\"")),
    }
}

/// The source track of `from` (decision 1.4), refused with decision 1.6's reason when it has no
/// extra outputs; returns it with the outputs its instance declares.
fn source(e: &Engine, cmd: &str, v: &Value) -> Result<(TrackId, Vec<OutputDesc>)> {
    let src = track_param(e, cmd, v, "track")?.ok_or_else(|| bad(cmd, "`track` required: the source track"))?;
    let s = e.session();
    let t = s.track(src).ok_or_else(|| bad(cmd, "no track"))?;
    if let Some(reason) = audio_from::source_problem(s, t) {
        return Err(bad(cmd, audio_from::no_outputs_refusal(&t.name, reason)));
    }
    let outputs = e.plugin_outputs(src);
    if outputs.is_empty() {
        return Err(bad(cmd, audio_from::no_outputs_refusal(&t.name, audio_from::ONE_OUTPUT)));
    }
    Ok((src, outputs))
}

/// The output `output` names among `outputs`: its number as a person sees it (2 to 64), or its name.
fn output_of(s: &Session, cmd: &str, src: TrackId, outputs: &[OutputDesc], v: Option<&Value>) -> Result<OutputKey> {
    let name = s.track(src).map_or_else(String::new, |t| t.name.clone());
    let found = match v {
        Some(Value::Number(n)) => {
            let number = n.as_u64().ok_or_else(|| bad(cmd, "`output` must be a number from 2 to 64 or a name"))?;
            if number > u64::from(MAX_OUTPUT_INDEX) + 1 {
                return Err(bad(cmd, "transit takes the first 64 outputs of a plug-in"));
            }
            outputs.iter().find(|o| u64::from(o.index) + 1 == number).ok_or_else(|| bad(cmd, format!("{name} has no output {number}")))?
        }
        Some(Value::String(w)) => outputs.iter().find(|o| o.name == *w).ok_or_else(|| bad(cmd, format!("{name} has no output named `{w}`")))?,
        _ => return Err(bad(cmd, "`output` required: a number from 2 to 64 or a name")),
    };
    Ok(OutputKey { index: found.index, id: found.id, name: found.name.clone(), channels: found.channels })
}

/// The reply's account of a route: the source in full (decision 1.6).
fn reply_of(s: &Session, a: &AudioFrom) -> Value {
    json!({
        "track": a.track,
        "track_name": s.track(a.track).map(|t| t.name.clone()),
        "slot": a.slot.name(),
        "output": a.output.has_index().then(|| a.output.number()),
        "name": audio_from::output_name(&a.output),
        "channels": a.output.channels,
    })
}

/// Everything a route to `output` of `src` into `receiver` is refused for (decision 1.6): a receiver
/// that is not an aux, an output already taken by another track, a loop. The source and the output
/// were checked by [`source`] and [`output_of`].
fn refuse_route(s: &Session, cmd: &str, receiver: TrackId, src: TrackId, slot: SourceSlot, output: &OutputKey) -> Result<()> {
    let t = s.track(receiver).ok_or_else(|| bad(cmd, "no track"))?;
    if t.kind != TrackKind::Aux {
        return Err(bad(cmd, format!("{} cannot take an instrument output: it is not an aux track", t.name)));
    }
    if let Some(taker) = s.output_taker(src, slot, output).filter(|x| x.id != receiver) {
        return Err(bad(cmd, audio_from::taken_refusal(&audio_from::output_name(output), &taker.name)));
    }
    super::track::refuse_loop(s, cmd, &[transit_model::RouteChange::AudioFrom { track: receiver, from: Some(src) }])
}

/// `track.input` with `from: {track, slot?, output}` or `from: null` (decision 1.6): one undo step
/// that sets the route and clears `mixer.input` (decision 1.3), or clears the route and leaves the
/// track with no input.
pub(super) fn input_from(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "track.input";
    let tracks = tracks_required(e, CMD, p)?;
    let from = p.get("from").unwrap_or(&Value::Null);
    if from.is_null() {
        let s = e.session_mut();
        for t in &tracks {
            if let Some(tr) = s.track_mut(*t) {
                tr.audio_from = None;
            }
        }
        return Ok(json!({"from": null, "tracks": tracks}));
    }
    let [receiver] = tracks[..] else {
        return Err(bad(CMD, "an instrument output feeds one track: choose one"));
    };
    let slot = slot_param(CMD, from)?;
    let (src, outputs) = source(e, CMD, from)?;
    let output = output_of(e.session(), CMD, src, &outputs, from.get("output"))?;
    refuse_route(e.session(), CMD, receiver, src, slot, &output)?;
    let plugin = e.session().track(src).and_then(|t| t.instrument.as_ref()).map(|i| i.plugin.clone()).unwrap_or_default();
    let route = AudioFrom { track: src, slot, plugin, plugin_name: e.plugin_display_name(src), output, parked: false };
    let s = e.session_mut();
    if let Some(tr) = s.track_mut(receiver) {
        tr.audio_from = Some(route.clone());
        tr.mixer.input = Route::None;
    }
    Ok(json!({"from": reply_of(e.session(), &route), "tracks": [receiver]}))
}

/// Makes the receiving track for `output` of `src` (decision 7): an aux after the source and its
/// existing receiving tracks in output order, named "<source> <output name>", the source's color,
/// the output's width, not grouped; its route saves `plugin_name`, the instrument's display name.
/// Returns its id.
fn make_receiver(s: &mut Session, src: TrackId, slot: SourceSlot, plugin_name: &str, output: OutputKey) -> Option<TrackId> {
    let (name, color, plugin) = {
        let t = s.track(src)?;
        (format!("{} {}", t.name, audio_from::output_name(&output)), t.color, t.instrument.as_ref().map(|i| i.plugin.clone()).unwrap_or_default())
    };
    let format = ChannelFormat::for_channels(usize::from(output.channels.max(1)));
    let id = s.add_track(TrackKind::Aux, format, Some(&name));
    let index = output.index;
    if let Some(t) = s.track_mut(id) {
        t.color = color;
        t.mixer.input = Route::None;
        t.audio_from = Some(AudioFrom { track: src, slot, plugin, plugin_name: plugin_name.to_string(), output, parked: false });
    }
    // After the source and its receiving tracks of lower outputs that follow it.
    let new = s.track_index(id)?;
    let moved = s.tracks.remove(new);
    let mut at = s.track_index(src)? + 1;
    while s.tracks.get(at).is_some_and(|t| t.audio_from.as_ref().is_some_and(|a| a.source() == Some(src) && a.output.index < index)) {
        at += 1;
    }
    s.tracks.insert(at.min(s.tracks.len()), moved);
    Some(id)
}

fn new_from_output(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "track.new_from_output";
    let slot = slot_param(CMD, p)?;
    let (src, outputs) = source(e, CMD, p)?;
    let output = output_of(e.session(), CMD, src, &outputs, p.get("output"))?;
    if let Some(taker) = e.session().output_taker(src, slot, &output) {
        return Err(bad(CMD, audio_from::taken_refusal(&audio_from::output_name(&output), &taker.name)));
    }
    let plugin_name = e.plugin_display_name(src);
    let s = e.session_mut();
    let id = make_receiver(s, src, slot, &plugin_name, output).ok_or_else(|| bad(CMD, "no track"))?;
    s.edit.selected_tracks = vec![id];
    let route = e.session().track(id).and_then(|t| t.audio_from.clone()).unwrap_or_default();
    Ok(json!({"track": id, "from": reply_of(e.session(), &route)}))
}

fn new_from_outputs(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "track.new_from_outputs";
    let slot = slot_param(CMD, p)?;
    let (src, outputs) = source(e, CMD, p)?;
    let free: Vec<OutputKey> = outputs
        .iter()
        .map(|o| OutputKey { index: o.index, id: o.id, name: o.name.clone(), channels: o.channels })
        .filter(|k| e.session().output_taker(src, slot, k).is_none())
        .collect();
    if free.is_empty() {
        let name = e.session().track(src).map_or_else(String::new, |t| t.name.clone());
        return Err(bad(CMD, format!("every output of {name} already feeds a track")));
    }
    let plugin_name = e.plugin_display_name(src);
    let s = e.session_mut();
    let ids: Vec<TrackId> = free.into_iter().filter_map(|k| make_receiver(s, src, slot, &plugin_name, k)).collect();
    s.edit.selected_tracks = ids.clone();
    Ok(json!({"tracks": ids}))
}

#[cfg(test)]
#[path = "tests_track_outputs.rs"]
mod tests;
