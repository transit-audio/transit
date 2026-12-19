//! An instrument track's instrument (`mix.instrument`): the plugin that turns the track's MIDI
//! into audio, built in or hosted (CLAP, VST3, Audio Units). The mixer plays `Track::instrument`;
//! the instrument is otherwise only set when the track is created (`track.new`).

use super::*;
use crate::cmd;
use serde_json::json;
use transit_model::{Insert, TrackKind};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "mix.instrument",
            "Set Instrument",
            [],
            None,
            "{track?, plugin: id, params?: {id: value}} — an instrument track's instrument: built-in, `clap:`, `vst3:` or `au:` id; `params` sets built-in parameters (clamped into range; unknown ids and other fields are errors)",
            has_selection,
            set_instrument
        ),
        cmd!(
            "mix.instrument_param",
            "Set Instrument Parameter",
            [],
            None,
            "{track?, param, value, preset?}: one parameter of an instrument track's instrument, built in or hosted (clamped into range); `preset` records the recalled preset name",
            has_selection,
            set_instrument_param
        ),
    ]
}

/// Fields `mix.instrument` reads. Anything else (a parameter written beside `plugin`, say) used to
/// be accepted and ignored, so a synth's settings looked set while the render never changed.
const FIELDS: [&str; 4] = ["track", "tracks", "plugin", "params"];

fn set_instrument(e: &mut Engine, p: &Value) -> Result<Value> {
    if let Some(k) = p.as_object().and_then(|o| o.keys().find(|k| !FIELDS.contains(&k.as_str()))) {
        return Err(bad(
            "mix.instrument",
            format!("unknown field `{k}`: an instrument's parameters go in `params` ({{id: value}}), or one at a time in mix.instrument_param"),
        ));
    }
    let plugin = str_param(p, "plugin").ok_or_else(|| bad("mix.instrument", "`plugin` required"))?;
    let (plugin_id, is_instrument, info) =
        super::clap::plugin_head(plugin, p.get("params").is_some()).ok_or_else(|| super::clap::unknown("mix.instrument", plugin))?;
    if !is_instrument {
        return Err(bad("mix.instrument", format!("`{plugin}` is not an instrument")));
    }
    let t = tracks_required(e, "mix.instrument", p)?.first().copied().ok_or_else(|| bad("mix.instrument", "no track"))?;
    if e.session().track(t).map(|tr| tr.kind) != Some(TrackKind::Instrument) {
        return Err(bad("mix.instrument", "only instrument tracks have an instrument"));
    }
    // Validate the parameters before touching the session.
    let mut values = Vec::new();
    if let Some(v) = p.get("params") {
        let obj = v.as_object().ok_or_else(|| bad("mix.instrument", "`params` must be an object"))?;
        let info = info.ok_or_else(|| bad("mix.instrument", format!("`{plugin}` has no parameter list")))?;
        for (k, v) in obj {
            let pi = info.params.iter().find(|pi| pi.id == k).ok_or_else(|| bad("mix.instrument", format!("`{plugin}` has no parameter `{k}`")))?;
            let x = v.as_f64().filter(|x| x.is_finite()).ok_or_else(|| bad("mix.instrument", format!("`{k}` must be a number")))?;
            values.push((k.clone(), pi.clamp(x as f32)));
        }
    }
    let mut ins = Insert::new(plugin_id.as_str());
    if let Some(info) = info {
        fill_default_params(&mut ins, info);
    }
    for (k, v) in values {
        ins.params.insert(k, v);
    }
    super::sampler_patch::new_instance(&mut ins);
    if let Some(tr) = e.session_mut().track_mut(t) {
        tr.instrument = Some(ins);
    }
    Ok(json!({"track": t, "plugin": plugin_id}))
}

fn set_instrument_param(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "mix.instrument_param";
    let param = str_param(p, "param").ok_or_else(|| bad(id, "`param` required"))?.to_string();
    let value = p.get("value").and_then(Value::as_f64).filter(|v| v.is_finite()).ok_or_else(|| bad(id, "`value` must be a number"))? as f32;
    let t = tracks_required(e, id, p)?.first().copied().ok_or_else(|| bad(id, "no track"))?;
    let plugin =
        e.session().track(t).and_then(|tr| tr.instrument.as_ref()).map(|i| i.plugin.clone()).ok_or_else(|| bad(id, "the track has no instrument"))?;
    // A hosted instrument's parameter is stored like a hosted insert's: the mix hands a changed
    // value to the plug-in (which tells its editor), so an editor, a mapped controller and
    // automation all reach it. Its own state still holds everything the table does not list.
    let info = super::clap::require_info(id, &plugin)?;
    let pi = info.param(&param).ok_or_else(|| bad(id, format!("`{}` has no parameter `{param}`", info.id)))?;
    let v = pi.clamp(value);
    let ins = e.session_mut().track_mut(t).and_then(|tr| tr.instrument.as_mut()).ok_or_else(|| bad(id, "the track has no instrument"))?;
    ins.params.insert(param.clone(), v);
    if let Some(name) = str_param(p, "preset") {
        ins.preset = name.to_string();
    }
    Ok(json!({"track": t, "param": param, "value": v}))
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use serde_json::json;
    use transit_midi::{Note, Sequence};
    use transit_model::{Clip, TrackId};
    use transit_time::{Range, TICKS_PER_QUARTER};

    #[test]
    fn hosted_plugins_start_with_an_empty_parameter_map() {
        use transit_dsp::{Category, ParamInfo, PluginInfo, Taper, Unit};
        use transit_model::Insert;
        static PARAMS: [ParamInfo; 1] = [ParamInfo {
            id: "volume",
            name: "Volume",
            min: 0.0,
            max: 1.0,
            default: 0.0,
            unit: Unit::None,
            taper: Taper::Linear,
            choices: &[],
            group: "",
            note_labels: None,
        }];
        let hosted = PluginInfo {
            id: "vst3:00000000000000000000000000000003",
            name: "Hosted",
            short_name: "Hosted",
            category: Category::Instrument,
            params: &PARAMS,
            is_instrument: true,
            audiosuite: false,
            pages: &[],
        };
        let builtin = PluginInfo { id: "builtin", ..hosted.clone() };
        // The default a hosted plugin reports (often 0) is not its real setting: pushing it would
        // overwrite what the plugin loads by itself.
        let mut a = Insert::new(hosted.id);
        super::fill_default_params(&mut a, &hosted);
        assert!(a.params.is_empty());
        let mut b = Insert::new(builtin.id);
        super::fill_default_params(&mut b, &builtin);
        assert_eq!(b.params.get("volume"), Some(&0.0));
    }

    fn track(e: &mut Engine, kind: &str) -> TrackId {
        e.execute("track.new", &json!({"kind": kind})).unwrap();
        e.session().tracks.last().unwrap().id
    }

    fn instrument_of(e: &Engine, t: TrackId) -> Option<String> {
        e.session().track(t).and_then(|tr| tr.instrument.as_ref()).map(|i| i.plugin.clone())
    }

    #[test]
    fn sets_an_instrument_tracks_instrument_with_defaults_and_undoes() {
        let mut e = Engine::default();
        let t = track(&mut e, "instrument");
        assert_eq!(instrument_of(&e, t).as_deref(), Some("macro_oscillator"));
        let r = e.execute("mix.instrument", &json!({"track": t.0, "plugin": "sampler"})).unwrap();
        assert_eq!(r["plugin"], "sampler");
        assert_eq!(instrument_of(&e, t).as_deref(), Some("sampler"));
        let params = e.session().track(t).and_then(|tr| tr.instrument.as_ref()).map(|i| i.params.len());
        assert_eq!(params, transit_dsp::plugin_info("sampler").map(|p| p.params.len()), "every parameter at its default");
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(instrument_of(&e, t).as_deref(), Some("macro_oscillator"));
    }

    #[test]
    fn a_sampler_made_by_a_command_starts_as_an_empty_kit_in_the_same_step() {
        let kit = |e: &Engine, t: TrackId| {
            let ins = e.session().track(t).and_then(|tr| tr.instrument.clone()).unwrap();
            (ins.sample.is_none(), ins.sampler_patch.and_then(|p| p.ready().cloned()))
        };
        let empty = transit_model::sampler_patch::PatchV1 { seed: 1, ..Default::default() };
        let mut e = Engine::default();
        let t = track(&mut e, "instrument");
        let undo = e.execute("engine.history", &json!({})).unwrap()["undo"].as_array().unwrap().len();
        e.execute("mix.instrument", &json!({"track": t.0, "plugin": "sampler"})).unwrap();
        assert_eq!(kit(&e, t), (true, Some(empty.clone())), "an empty kit, as mix.sampler_new_patch makes");
        assert_eq!(e.execute("engine.history", &json!({})).unwrap()["undo"].as_array().unwrap().len(), undo + 1, "one step");
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(instrument_of(&e, t).as_deref(), Some("macro_oscillator"), "one undo takes it away");
        // A new track given a Sampler: the same.
        let r = e.execute("track.new", &json!({"kind": "instrument", "instrument": "sampler"})).unwrap();
        let t2 = TrackId(r["tracks"][0].as_u64().unwrap());
        assert_eq!(kit(&e, t2), (true, Some(empty)));
        // Another instrument stays as it was made.
        assert!(e.session().track(t).and_then(|tr| tr.instrument.as_ref()).is_some_and(|i| i.sampler_patch.is_none()));
    }

    #[test]
    fn sets_a_built_in_instruments_parameters() {
        let mut e = Engine::default();
        let t = track(&mut e, "instrument");
        let r = e.execute("mix.instrument_param", &json!({"track": t.0, "param": "level", "value": -20})).unwrap();
        assert_eq!(r["value"], -20.0);
        let r = e.execute("mix.instrument_param", &json!({"track": t.0, "param": "level", "value": 1.0e9})).unwrap();
        assert_eq!(r["value"], 6.0, "clamped");
        let v = e.session().track(t).and_then(|tr| tr.instrument.as_ref()).and_then(|i| i.params.get("level").copied());
        assert_eq!(v, Some(6.0));
        assert!(e.execute("mix.instrument_param", &json!({"track": t.0, "param": "nope", "value": 1})).is_err());
        assert!(e.execute("mix.instrument_param", &json!({"track": t.0, "param": "level"})).is_err());
        assert!(e.execute("mix.instrument_param", &json!({"track": t.0, "param": "level", "value": "loud"})).is_err());
        let audio = track(&mut e, "audio");
        assert!(e.execute("mix.instrument_param", &json!({"track": audio.0, "param": "level", "value": 1})).is_err());
        e.execute("edit.undo", &json!({})).unwrap();
    }

    /// One note of 440 Hz (A4) on the track, `secs` of render, and the RMS of the result.
    fn rms_of_a_note(e: &mut Engine, t: TrackId, secs: i64) -> f32 {
        let q = TICKS_PER_QUARTER;
        let mut seq = Sequence::default();
        seq.notes.push(Note { pitch: 93, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 2 * q });
        let s = e.session_mut();
        let cid = s.new_clip_id();
        assert!(crate::edit::place_clip(s, t, Clip::midi(cid, "note", 0, 48_000 * 4, seq)));
        let out = transit_mix::render_range(e.session(), Range::new(0, 48_000 * secs), 512);
        let n = out[0].len().max(1) as f32;
        (out[0].iter().map(|x| x * x).sum::<f32>() / n).sqrt()
    }

    #[test]
    fn parameters_given_with_the_instrument_reach_the_render_and_unknown_fields_are_refused() {
        // One note at -40 dB and at 0 dB: the level given with the instrument has to change the render.
        let mut closed = Engine::default();
        let t = track(&mut closed, "instrument");
        let r = closed.execute("mix.instrument", &json!({"track": t.0, "plugin": "macro_oscillator", "params": {"level": -40}})).unwrap();
        assert_eq!(r["plugin"], "macro_oscillator");
        let stored = closed.session().track(t).and_then(|tr| tr.instrument.as_ref()).and_then(|i| i.params.get("level").copied());
        assert_eq!(stored, Some(-40.0));
        let mut open = Engine::default();
        let o = track(&mut open, "instrument");
        open.execute("mix.instrument", &json!({"track": o.0, "plugin": "macro_oscillator", "params": {"level": 0}})).unwrap();
        let (quiet, loud) = (rms_of_a_note(&mut closed, t, 2), rms_of_a_note(&mut open, o, 2));
        assert!(loud > quiet * 3.0, "level 0 dB plays a note much louder than -40 dB: {loud} vs {quiet}");
        // Values are clamped into range; the instrument starts from its defaults for the rest.
        let mut e = Engine::default();
        let t = track(&mut e, "instrument");
        e.execute("mix.instrument", &json!({"track": t.0, "plugin": "macro_oscillator", "params": {"level": 1.0e9}})).unwrap();
        let ins = e.session().track(t).and_then(|tr| tr.instrument.clone()).unwrap();
        assert_eq!(ins.params.get("level"), Some(&6.0));
        assert_eq!(ins.params.len(), transit_dsp::plugin_info("macro_oscillator").map(|p| p.params.len()).unwrap());

        // Nothing is accepted and then ignored: a parameter beside `plugin`, an unknown id, a value
        // that is not a number and a `params` that is not an object are errors, and change nothing.
        let mut e = Engine::default();
        let t = track(&mut e, "instrument");
        e.execute("mix.instrument_param", &json!({"track": t.0, "param": "level", "value": -12})).unwrap();
        let before = e.session().track(t).and_then(|tr| tr.instrument.clone());
        let depth = e.revision;
        for bad in [
            json!({"track": t.0, "plugin": "macro_oscillator", "cutoff": 200}),
            json!({"track": t.0, "plugin": "macro_oscillator", "params": {"nope": 1}}),
            json!({"track": t.0, "plugin": "macro_oscillator", "params": {"decay": "long"}}),
            json!({"track": t.0, "plugin": "macro_oscillator", "params": 3}),
        ] {
            let err = e.execute("mix.instrument", &bad).unwrap_err().to_string();
            assert!(!err.is_empty(), "{bad}");
            assert_eq!(e.session().track(t).and_then(|tr| tr.instrument.clone()), before, "{bad}: the instrument is untouched");
            assert_eq!(e.revision, depth, "{bad}: nothing was recorded");
        }
        let err = e.execute("mix.instrument", &json!({"track": t.0, "plugin": "macro_oscillator", "cutoff": 200})).unwrap_err().to_string();
        assert!(err.contains("cutoff") && err.contains("params"), "{err}");
    }

    #[test]
    fn refuses_effects_unknown_plugins_and_other_track_kinds() {
        let mut e = Engine::default();
        let inst = track(&mut e, "instrument");
        let audio = track(&mut e, "audio");
        assert!(e.execute("mix.instrument", &json!({"track": inst.0, "plugin": "eq_7band"})).is_err(), "an effect");
        assert!(e.execute("mix.instrument", &json!({"track": inst.0, "plugin": "vst3:00000000000000000000000000000000"})).is_err());
        assert!(e.execute("mix.instrument", &json!({"track": inst.0})).is_err(), "no plugin");
        assert!(e.execute("mix.instrument", &json!({"track": audio.0, "plugin": "macro_oscillator"})).is_err(), "an audio track");
        assert_eq!(instrument_of(&e, inst).as_deref(), Some("macro_oscillator"));
        assert_eq!(instrument_of(&e, audio), None);
    }
}

#[cfg(test)]
#[path = "tests_instrument_defaults.rs"]
mod defaults_tests;
