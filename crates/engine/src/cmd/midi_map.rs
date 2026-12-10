//! MIDI Learn commands (ADR 0028): arm a learn, map and unmap controls, list mappings.
//!
//! `midi.map` and `midi.unmap` change the session's mappings (one undo step) or, with
//! `scope: "profile"`, this machine's controller profile (no undo step, like the I/O map). A
//! `midi.map` with `from` moves a mapping: one command, so a move between the session and the
//! profile is one undo step that restores both stores (`crate::midi_undo`).

use super::*;
use crate::cmd;
use crate::{Engine, LearnArm};
use serde_json::json;
use transit_model::{AutoParam, Control, ControlTarget, MapMode, Mapping, MappingSet, MidiSource, Scope, SourceKind, Strip};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            query "midi.learn",
            "MIDI Learn",
            [],
            None,
            "{target: \"track:<id>:volume|pan|mute|solo|arm|send:<slot>|plugin:<slot a..j|instrument>:<param id>\", scope?: session|profile} — the next controller message maps it",
            always,
            learn
        ),
        cmd!(query "midi.learn_cancel", "Cancel MIDI Learn", [], None, "{}", always, |e, _| {
            let was = e.learn.take().is_some();
            e.midi_profile_revision = e.midi_profile_revision.wrapping_add(1);
            Ok(json!({"cancelled": was}))
        }),
        cmd!(
            "midi.map",
            "Map MIDI Control",
            [],
            None,
            "{source: {port, channel?: 1..16|any, kind: cc|note, number: 0..127}, target, mode?: pickup|jump|scaled, range?: [min, max] (0..1), toggle?: bool, pass_through?: bool (also reach the track's routes; default false), scope?: session|profile, from?: {target, scope?, port? (a transport target's port)} (move: that mapping goes in the same step)}",
            always,
            map
        ),
        cmd!(
            "midi.unmap",
            "Forget MIDI Mapping",
            [],
            None,
            "{target, scope?: session|profile, port?} — without scope the session's mapping goes first, then the profile's; a transport target goes from every port's profile, or with `port` from that port's only",
            always,
            unmap
        ),
        cmd!(query "midi.mappings", "MIDI Mappings", [], None, "{} — session and profile mappings, the one armed to learn, and which are overridden", always, mappings),
    ]
}

fn scope_of(p: &Value, id: &str) -> Result<Option<Scope>> {
    match p.get("scope") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_str() {
            Some("session") => Ok(Some(Scope::Session)),
            Some("profile") => Ok(Some(Scope::Profile)),
            _ => Err(bad(id, "`scope` must be session or profile")),
        },
    }
}

/// The target as the scope stores it: a session mapping names a track by id, the profile by position.
fn normalize(e: &Engine, id: &str, target: ControlTarget, scope: Scope) -> Result<ControlTarget> {
    if let Control::Transport(t) = target.control {
        return if scope == Scope::Profile { Ok(t.target()) } else { Err(bad(id, transit_model::midi_transport::MACHINE_ONLY)) };
    }
    let tracks = &e.session().tracks;
    let strip = match (scope, target.strip) {
        (Scope::Session, Strip::Position(n)) => {
            let t = tracks.get(usize::from(n).wrapping_sub(1)).ok_or_else(|| bad(id, format!("no track at position {n}")))?;
            Strip::Track(t.id)
        }
        (Scope::Session, Strip::Track(t)) => {
            if e.session().track(t).is_none() {
                return Err(bad(id, format!("no track with id {}", t.0)));
            }
            Strip::Track(t)
        }
        (Scope::Profile, Strip::Track(t)) => {
            let at = tracks.iter().position(|x| x.id == t).ok_or_else(|| bad(id, format!("no track with id {}", t.0)))?;
            Strip::Position(u16::try_from(at + 1).map_err(|_| bad(id, "too many tracks"))?)
        }
        (Scope::Profile, Strip::Position(n)) => Strip::Position(n),
    };
    Ok(ControlTarget { strip, control: target.control })
}

fn target_param(p: &Value, id: &str) -> Result<ControlTarget> {
    str_param(p, "target").ok_or_else(|| bad(id, "`target` required"))?.parse().map_err(|m: String| bad(id, m))
}

/// A plug-in target must name a device the track has, and a built-in device's parameter must
/// exist. (A hosted plug-in's table lives in the host registries, so the UI checks that a
/// hosted parameter is one the picker offers: not hidden, not read-only.)
fn check_device(e: &Engine, id: &str, target: &ControlTarget) -> Result<()> {
    if let (Control::Macro(_), Strip::Track(t)) = (&target.control, target.strip)
        && !e.session().track(t).is_some_and(transit_model::Track::is_rack)
    {
        return Err(bad(id, "a macro target must name a rack"));
    }
    let Control::Plugin { slot, param } = &target.control else { return Ok(()) };
    let Strip::Track(t) = target.strip else { return Ok(()) };
    let track = e.session().track(t).ok_or_else(|| bad(id, format!("no track with id {}", t.0)))?;
    let device = if *slot == AutoParam::INSTRUMENT_SLOT {
        track.instrument.as_ref()
    } else {
        track.mixer.inserts.get(usize::from(*slot)).and_then(Option::as_ref)
    };
    let device = device.ok_or_else(|| bad(id, "that slot has no plug-in"))?;
    if let Some(info) = transit_dsp::plugin_info(&device.plugin)
        && info.param(param).is_none()
    {
        return Err(bad(id, format!("{} has no parameter `{param}`", info.name)));
    }
    Ok(())
}

fn learn(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "midi.learn";
    let scope = scope_of(p, id)?.unwrap_or(Scope::Session);
    let target = normalize(e, id, target_param(p, id)?, scope)?;
    check_device(e, id, &target)?;
    e.learn = Some(LearnArm { target: target.clone(), scope });
    e.midi_profile_revision = e.midi_profile_revision.wrapping_add(1);
    Ok(json!({"armed": target.to_string(), "scope": scope}))
}

fn source_param(p: &Value, id: &str) -> Result<MidiSource> {
    let s = p.get("source").filter(|v| v.is_object()).ok_or_else(|| bad(id, "`source` required"))?;
    let port = str_param(s, "port").filter(|x| !x.is_empty() && x.len() <= 1024).ok_or_else(|| bad(id, "source `port` required"))?.to_string();
    let channel = match s.get("channel") {
        None | Some(Value::Null) => None,
        Some(v) if v.as_str() == Some("any") => None,
        Some(v) => Some(v.as_u64().filter(|c| (1..=16).contains(c)).ok_or_else(|| bad(id, "source `channel` must be any or 1..16"))? as u8 - 1),
    };
    let kind = match str_param(s, "kind") {
        Some("cc") => SourceKind::Cc,
        Some("note") => SourceKind::Note,
        _ => return Err(bad(id, "source `kind` must be cc or note")),
    };
    let number = s.get("number").and_then(Value::as_u64).filter(|n| *n < 128).ok_or_else(|| bad(id, "source `number` must be 0..127"))? as u8;
    Ok(MidiSource { port, channel, kind, number })
}

fn map(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "midi.map";
    let scope = scope_of(p, id)?.unwrap_or(Scope::Session);
    let target = normalize(e, id, target_param(p, id)?, scope)?;
    check_device(e, id, &target)?;
    let mut m = Mapping::new(source_param(p, id)?, target.clone());
    m.mode = match str_param(p, "mode") {
        None | Some("pickup") => MapMode::Pickup,
        Some("jump") => MapMode::Jump,
        Some("scaled") => MapMode::Scaled,
        Some(_) => return Err(bad(id, "`mode` must be pickup, jump or scaled")),
    };
    if let Some(r) = p.get("range") {
        let r = r.as_array().filter(|a| a.len() == 2).ok_or_else(|| bad(id, "`range` must be [min, max]"))?;
        let n = |v: &Value| v.as_f64().filter(|x| x.is_finite()).map(|x| x as f32).ok_or_else(|| bad(id, "`range` must be numbers"));
        m.min = n(&r[0])?;
        m.max = n(&r[1])?;
    }
    if let Some(t) = p.get("toggle") {
        m.toggle = t.as_bool().ok_or_else(|| bad(id, "`toggle` must be a boolean"))?;
    }
    if let Some(t) = p.get("pass_through") {
        m.pass_through = t.as_bool().ok_or_else(|| bad(id, "`pass_through` must be a boolean"))?;
    }
    m.validate().map_err(|why| bad(id, why))?;
    // A move: the mapping it moves must be there; it goes once the new one is stored.
    let from = match p.get("from") {
        None | Some(Value::Null) => None,
        Some(f) => Some(moved(e, id, f)?),
    };
    let Some(from) = from else { return store_mapping(e, id, scope, &target, m) };
    // ADR 0028 decision 20: the undo record holds the strip profile, not the transport profiles.
    if matches!(target.control, Control::Transport(_)) != matches!(from.target.control, Control::Transport(_)) {
        return Err(bad(id, "A transport button can only move to another transport button."));
    }
    let port = m.source.port.clone();
    let before = e.midi_profile.clone();
    let r = store_mapping(e, id, scope, &target, m)?;
    let same = from.scope == scope && from.target == target && from.port.as_ref().is_none_or(|p| *p == port);
    if !same {
        remove(e, &from.target, from.scope, from.port.as_deref());
    }
    e.note_profile_edit(&before);
    Ok(r)
}

/// The mapping a move takes away: its target as its scope stores it, the scope, and a transport
/// target's port.
struct Moved {
    target: ControlTarget,
    scope: Scope,
    port: Option<String>,
}

fn moved(e: &Engine, id: &str, f: &Value) -> Result<Moved> {
    let scope = scope_of(f, id)?.unwrap_or(Scope::Session);
    let target = normalize(e, id, target_param(f, id).map_err(|_| bad(id, "`from` needs a `target`"))?, scope)?;
    let port = str_param(f, "port").map(str::to_string);
    let transport = matches!(target.control, Control::Transport(_));
    if transport != port.is_some() {
        return Err(bad(id, "`from.port` names a transport target's port, and only that"));
    }
    let there = match (&port, scope) {
        (Some(p), _) => e.midi_transport.get(p).is_some_and(|x| x.mappings.iter().any(|m| m.target == target)),
        (None, Scope::Session) if matches!(target.control, Control::Macro(_)) => macro_source(e, &target).is_some(),
        (None, Scope::Session) => e.session().midi_mappings.for_target(&target).is_some(),
        (None, Scope::Profile) => e.midi_profile.for_target(&target).is_some(),
    };
    if !there {
        return Err(bad(id, "the mapping to move is gone"));
    }
    Ok(Moved { target, scope, port })
}

/// A rack macro's stored source.
fn macro_source<'a>(e: &'a Engine, t: &ControlTarget) -> Option<&'a MidiSource> {
    let (Strip::Track(rack), Control::Macro(n)) = (t.strip, &t.control) else { return None };
    e.session().track(rack)?.rack.as_ref()?.macros.get(usize::from(*n))?.midi.as_ref()
}

/// Store a validated mapping of `target` (as `scope` stores it).
fn store_mapping(e: &mut Engine, id: &str, scope: Scope, target: &ControlTarget, m: Mapping) -> Result<Value> {
    if matches!(target.control, Control::Transport(_)) {
        let replaced = e.midi_transport.entry(m.source.port.clone()).or_default().set(m).map_err(|why| bad(id, why))?;
        e.learn = None;
        e.midi_profile_revision = e.midi_profile_revision.wrapping_add(1);
        return Ok(json!({"target": target.to_string(), "scope": scope, "replaced": replaced}));
    }
    if let Control::Macro(n) = target.control {
        return map_macro(e, id, scope, target, usize::from(n), m.source);
    }
    let replaced = match scope {
        Scope::Session => store(&mut e.session_mut().midi_mappings, m.clone()),
        Scope::Profile => {
            let was = store(&mut e.midi_profile, m.clone());
            e.midi_profile_revision = e.midi_profile_revision.wrapping_add(1);
            was
        }
    };
    if e.learn.as_ref().is_some_and(|l| l.target == *target && l.scope == scope) {
        e.learn = None;
        e.midi_profile_revision = e.midi_profile_revision.wrapping_add(1);
    }
    Ok(json!({"target": target.to_string(), "scope": scope, "replaced": replaced}))
}

/// A rack macro's source is stored on the rack (ADR 0034), so a build that predates racks still
/// opens the file: `Session::midi_mappings` never holds a macro target. One source drives one
/// target, so a session mapping or another macro on the same source lets go of it.
fn map_macro(e: &mut Engine, id: &str, scope: Scope, target: &ControlTarget, n: usize, source: MidiSource) -> Result<Value> {
    let (Scope::Session, Strip::Track(rack)) = (scope, target.strip) else {
        return Err(bad(id, "a macro is mapped in the session only"));
    };
    let s = e.session_mut();
    let stale: Vec<ControlTarget> = s.midi_mappings.iter().filter(|m| m.source.overlaps(&source)).map(|m| m.target.clone()).collect();
    for t in &stale {
        s.midi_mappings.remove(t);
    }
    for t in s.tracks.iter_mut() {
        for m in t.rack.iter_mut().flat_map(|r| r.macros.iter_mut()) {
            if m.midi.as_ref().is_some_and(|x| x.overlaps(&source)) {
                m.midi = None;
            }
        }
    }
    let m = s
        .track_mut(rack)
        .and_then(|t| t.rack.as_mut())
        .and_then(|r| r.macros.get_mut(n))
        .ok_or_else(|| bad(id, "a macro target must name a rack"))?;
    m.midi = Some(source);
    if e.learn.as_ref().is_some_and(|l| l.target == *target) {
        e.learn = None;
        e.midi_profile_revision = e.midi_profile_revision.wrapping_add(1);
    }
    Ok(json!({"target": target.to_string(), "scope": scope, "replaced": stale.len()}))
}

/// Store `m`; how many mappings it displaced.
fn store(set: &mut MappingSet, m: Mapping) -> usize {
    let before = set.len();
    // `m` is validated by the caller.
    let _ = set.set(m);
    before + 1 - set.len()
}

/// Remove the mapping of `t` (as `scope` stores it); a transport target from `port`'s profile,
/// or from every port's without one. Whether one went.
fn remove(e: &mut Engine, t: &ControlTarget, scope: Scope, port: Option<&str>) -> bool {
    if matches!(t.control, Control::Transport(_)) {
        let mut removed = false;
        for (name, profile) in e.midi_transport.iter_mut() {
            if port.is_some_and(|p| p != name) {
                continue;
            }
            let before = profile.mappings.len();
            profile.mappings.retain(|m| m.target != *t);
            removed |= before != profile.mappings.len();
        }
        e.midi_profile_revision = e.midi_profile_revision.wrapping_add(1);
        return removed;
    }
    match scope {
        Scope::Session if matches!(t.control, Control::Macro(_)) => {
            if macro_source(e, t).is_none() {
                return false;
            }
            let (Strip::Track(rack), Control::Macro(n)) = (t.strip, &t.control) else { return false };
            if let Some(m) = e.session_mut().track_mut(rack).and_then(|r| r.rack.as_mut()).and_then(|r| r.macros.get_mut(usize::from(*n))) {
                m.midi = None;
            }
            true
        }
        Scope::Session => e.session().midi_mappings.for_target(t).is_some() && e.session_mut().midi_mappings.remove(t),
        Scope::Profile => {
            let removed = e.midi_profile.remove(t);
            if removed {
                e.midi_profile_revision = e.midi_profile_revision.wrapping_add(1);
            }
            removed
        }
    }
}

fn unmap(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "midi.unmap";
    let target = target_param(p, id)?;
    let port = str_param(p, "port");
    if port.is_some() && !matches!(target.control, Control::Transport(_)) {
        return Err(bad(id, "`port` names a transport target's port"));
    }
    let scopes: Vec<Scope> = match scope_of(p, id)? {
        Some(s) => vec![s],
        None => vec![Scope::Session, Scope::Profile],
    };
    for scope in scopes {
        let t = normalize(e, id, target.clone(), scope)?;
        if matches!(t.control, Control::Transport(_)) {
            let removed = remove(e, &t, scope, port);
            return Ok(json!({"removed": removed}));
        }
        if remove(e, &t, scope, None) {
            return Ok(json!({"target": t.to_string(), "scope": scope}));
        }
    }
    Err(bad(id, "that control has no mapping"))
}

fn describe(m: &Mapping, scope: Scope, overridden: bool) -> Value {
    let channel = m.source.channel.map(|c| c + 1);
    json!({
        "scope": scope,
        "target": m.target.to_string(),
        "source": {"port": m.source.port, "channel": channel, "kind": m.source.kind, "number": m.source.number},
        "text": m.source.describe(),
        "mode": m.mode,
        "range": [m.min, m.max],
        "toggle": m.toggle,
        "pass_through": m.pass_through,
        "overridden": overridden,
    })
}

fn mappings(e: &mut Engine, _: &Value) -> Result<Value> {
    let ids: Vec<_> = e.session().tracks.iter().map(|t| t.id).collect();
    let in_force = e.session().midi_mappings.with_racks(e.session());
    let resolved = transit_model::resolve(&ids, &in_force, &e.midi_profile);
    let session: Vec<Value> = in_force.iter().map(|m| describe(m, Scope::Session, false)).collect();
    let profile: Vec<Value> = e
        .midi_profile
        .iter()
        .map(|m| {
            let over = resolved.iter().any(|r| r.scope == Scope::Profile && r.mapping == *m && r.overridden);
            describe(m, Scope::Profile, over)
        })
        .collect();
    let learn = e.learn.as_ref().map(|l| json!({"target": l.target.to_string(), "scope": l.scope}));
    Ok(json!({"session": session, "profile": profile, "learn": learn, "active": resolved.iter().filter(|r| !r.overridden).count()}))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::demo::demo_engine;

    fn first_two(e: &Engine) -> (u64, u64) {
        let t = &e.session().tracks;
        (t[0].id.0, t[1].id.0)
    }
    fn src(cc: u8) -> Value {
        json!({"port": "KeyStep", "channel": 1, "kind": "cc", "number": cc})
    }

    #[test]
    fn map_and_unmap_a_session_control_are_one_undo_step_each() {
        let mut e = demo_engine();
        let (a, _) = first_two(&e);
        let target = format!("track:{a}:volume");
        e.execute("midi.map", &json!({"source": src(74), "target": target})).unwrap();
        assert_eq!(e.session().midi_mappings.len(), 1);
        assert!(e.is_dirty());
        e.execute("midi.unmap", &json!({"target": target})).unwrap();
        assert!(e.session().midi_mappings.is_empty());
        assert!(e.undo(), "forget undoes");
        assert_eq!(e.session().midi_mappings.len(), 1);
        assert!(e.undo(), "learn undoes");
        assert!(e.session().midi_mappings.is_empty());
        assert!(e.execute("midi.unmap", &json!({"target": target})).is_err(), "nothing to forget");
    }

    #[test]
    fn profile_mappings_are_per_machine_and_make_no_undo_step() {
        let mut e = demo_engine();
        let (a, _) = first_two(&e);
        let pushes = e.undo_pushes();
        let r = e.execute("midi.map", &json!({"source": src(21), "target": format!("track:{a}:pan"), "scope": "profile"})).unwrap();
        assert_eq!(r["target"], "strip:1:pan", "the profile names strips by position");
        assert_eq!(e.undo_pushes(), pushes);
        assert!(!e.is_dirty());
        assert_eq!(e.midi_profile().len(), 1);
        assert!(e.session().midi_mappings.is_empty());
        e.execute("midi.unmap", &json!({"target": "strip:1:pan"})).unwrap();
        assert!(e.midi_profile().is_empty());
    }

    #[test]
    fn learn_arms_and_the_mapping_disarms_it() {
        let mut e = demo_engine();
        let (a, b) = first_two(&e);
        e.execute("midi.learn", &json!({"target": format!("track:{a}:mute")})).unwrap();
        assert_eq!(e.learn().unwrap().target.to_string(), format!("track:{a}:mute"));
        e.execute("midi.learn", &json!({"target": format!("track:{b}:volume")})).unwrap();
        assert_eq!(e.learn().unwrap().target.to_string(), format!("track:{b}:volume"), "arming again replaces");
        assert!(!e.is_dirty(), "arming is not an edit");
        e.execute("midi.map", &json!({"source": src(7), "target": format!("track:{b}:volume")})).unwrap();
        assert!(e.learn().is_none());
        e.execute("midi.learn", &json!({"target": format!("track:{a}:solo")})).unwrap();
        e.execute("midi.learn_cancel", &json!({})).unwrap();
        assert!(e.learn().is_none());
    }

    #[test]
    fn map_validates_and_mappings_lists_everything() {
        let mut e = demo_engine();
        let (a, b) = first_two(&e);
        let t = format!("track:{a}:volume");
        for bad in [
            json!({"source": src(74), "target": "track:9999:volume"}),
            json!({"source": src(74), "target": t, "mode": "sideways"}),
            json!({"source": src(74), "target": t, "range": [0.5, 0.5]}),
            json!({"source": {"port": "K", "kind": "cc", "number": 200}, "target": t}),
            json!({"source": {"port": "K", "kind": "cc", "number": 1, "channel": 17}, "target": t}),
            json!({"target": t}),
            json!({"source": src(74), "target": t, "scope": "everywhere"}),
        ] {
            assert!(e.execute("midi.map", &bad).is_err(), "{bad}");
        }
        assert!(e.session().midi_mappings.is_empty() && !e.is_dirty());
        e.execute("midi.map", &json!({"source": src(74), "target": t, "mode": "jump", "range": [0.2, 0.8]})).unwrap();
        e.execute("midi.map", &json!({"source": src(74), "target": "strip:2:pan", "scope": "profile"})).unwrap();
        e.execute("midi.map", &json!({"source": src(20), "target": format!("track:{b}:send:1"), "scope": "profile"})).unwrap();
        let r = e.execute("midi.mappings", &json!({})).unwrap();
        assert_eq!(r["session"][0]["mode"], "jump");
        assert_eq!(r["session"][0]["range"], json!([0.2f32, 0.8f32]));
        assert_eq!(r["profile"].as_array().unwrap().len(), 2);
        assert_eq!(r["profile"][0]["overridden"], true, "the session owns CC 74 on that port and channel");
        assert_eq!(r["profile"][1]["overridden"], false);
        assert_eq!(r["active"], 2);
    }

    #[test]
    fn plug_in_parameters_map_by_stable_id_and_are_checked_against_the_device() {
        let mut e = demo_engine();
        let (a, _) = first_two(&e);
        e.execute("mix.insert", &json!({"track": a, "slot": 0, "plugin": "eq_7band"})).unwrap();
        let ok = format!("track:{a}:plugin:a:mid_gain");
        e.execute("midi.map", &json!({"source": src(74), "target": ok})).unwrap();
        let m = e.session().midi_mappings.iter().next().unwrap().clone();
        assert_eq!(m.target.to_string(), ok);
        // Serde: the session file carries the text form and loads back.
        let text = serde_json::to_string(&m).unwrap();
        assert!(text.contains(&format!("\"track:{a}:plugin:a:mid_gain\"")), "{text}");
        assert_eq!(serde_json::from_str::<Mapping>(&text).unwrap(), m);
        for bad in [
            format!("track:{a}:plugin:a:no_such_param"),
            format!("track:{a}:plugin:b:mid_gain"),
            format!("track:{a}:plugin:instrument:mid_gain"),
            format!("track:{a}:plugin:a"),
        ] {
            assert!(e.execute("midi.map", &json!({"source": src(75), "target": bad})).is_err(), "{bad}");
            assert!(e.execute("midi.learn", &json!({"target": bad})).is_err(), "{bad}");
        }
        assert_eq!(e.session().midi_mappings.len(), 1);
        // The profile names the strip by position and keeps the parameter id.
        let r = e.execute("midi.map", &json!({"source": src(76), "target": ok, "scope": "profile"})).unwrap();
        assert_eq!(r["target"], "strip:1:plugin:a:mid_gain");
        e.execute("midi.learn", &json!({"target": ok})).unwrap();
        assert_eq!(e.learn().unwrap().target.to_string(), ok);
        e.execute("midi.unmap", &json!({"target": ok})).unwrap();
        assert!(e.session().midi_mappings.is_empty());
    }

    #[test]
    fn a_dangling_session_mapping_is_listed_but_does_not_resolve() {
        let mut e = demo_engine();
        let (a, _) = first_two(&e);
        e.execute("midi.map", &json!({"source": src(1), "target": format!("track:{a}:mute")})).unwrap();
        e.execute("track.delete", &json!({"tracks": [a]})).unwrap();
        let r = e.execute("midi.mappings", &json!({})).unwrap();
        assert_eq!(r["session"].as_array().unwrap().len(), 1);
        assert_eq!(r["active"], 0);
    }
}

#[cfg(test)]
mod replace_tests {
    #![allow(clippy::unwrap_used)]
    use crate::demo::demo_engine;
    use serde_json::json;

    #[test]
    fn an_armed_learn_does_not_survive_a_new_session() {
        let mut e = demo_engine();
        let t = e.session().tracks[0].id.0;
        e.execute("midi.learn", &json!({"target": format!("track:{t}:volume")})).unwrap();
        let rev = e.midi_profile_revision();
        e.replace_session(transit_model::Session::default());
        assert!(e.learn().is_none(), "the armed control belongs to the old session");
        assert_ne!(e.midi_profile_revision(), rev, "the host is told to disarm the worker");
    }

    #[test]
    fn pass_through_is_a_mapping_option_that_defaults_off() {
        let mut e = demo_engine();
        let t = e.session().tracks[0].id.0;
        let src = json!({"port": "K", "channel": 1, "kind": "cc", "number": 1});
        e.execute("midi.map", &json!({"source": src, "target": format!("track:{t}:volume")})).unwrap();
        assert!(!e.session().midi_mappings.iter().next().unwrap().pass_through);
        e.execute("midi.map", &json!({"source": src, "target": format!("track:{t}:volume"), "pass_through": true})).unwrap();
        assert!(e.session().midi_mappings.iter().next().unwrap().pass_through);
        assert!(e.execute("midi.map", &json!({"source": src, "target": format!("track:{t}:volume"), "pass_through": 3})).is_err());
    }
}

#[cfg(test)]
mod move_tests {
    #![allow(clippy::unwrap_used)]
    use crate::demo::demo_engine;
    use serde_json::{Value, json};
    use transit_model::Mapping;

    fn src(port: &str, cc: u8) -> Value {
        json!({"port": port, "channel": 1, "kind": "cc", "number": cc})
    }

    fn ports_with(e: &crate::Engine, target: &str) -> Vec<String> {
        e.midi_transport().iter().filter(|(_, p)| p.mappings.iter().any(|m| m.target.to_string() == target)).map(|(n, _)| n.clone()).collect()
    }

    #[test]
    fn unmap_with_a_port_removes_that_ports_transport_target_only() {
        let mut e = demo_engine();
        for port in ["Port A", "Port B"] {
            e.execute("midi.map", &json!({"source": src(port, 20), "target": "transport:play", "scope": "profile"})).unwrap();
        }
        let r = e.execute("midi.unmap", &json!({"target": "transport:play", "scope": "profile", "port": "Port A"})).unwrap();
        assert_eq!(r["removed"], true);
        assert_eq!(ports_with(&e, "transport:play"), ["Port B"]);
        let r = e.execute("midi.unmap", &json!({"target": "transport:play", "scope": "profile", "port": "Port A"})).unwrap();
        assert_eq!(r["removed"], false, "nothing left on that port");
        // Without a port, as before: every port's.
        e.execute("midi.map", &json!({"source": src("Port A", 20), "target": "transport:play", "scope": "profile"})).unwrap();
        e.execute("midi.unmap", &json!({"target": "transport:play", "scope": "profile"})).unwrap();
        assert!(ports_with(&e, "transport:play").is_empty());
        let t = e.session().tracks[0].id.0;
        assert!(e.execute("midi.unmap", &json!({"target": format!("track:{t}:volume"), "port": "Port A"})).is_err(), "a port names a transport port");
    }

    #[test]
    fn a_move_between_the_session_and_the_profile_is_one_undo_step_for_both_stores() {
        let mut e = demo_engine();
        let t = e.session().tracks[0].id.0;
        let vol = format!("track:{t}:volume");
        // Every field away from its default, so a move that dropped one would show.
        let knobs = json!({"mode": "scaled", "range": [0.1, 0.9], "toggle": false, "pass_through": true});
        let mut with = json!({"source": src("K", 7), "target": vol, "scope": "profile"});
        with.as_object_mut().unwrap().extend(knobs.as_object().unwrap().clone());
        e.execute("midi.map", &with).unwrap();
        let profile_mapping = e.midi_profile().iter().next().cloned().unwrap();
        assert!(profile_mapping.pass_through && !profile_mapping.toggle && profile_mapping.max == 0.9, "the fields are set");
        let session_mapping = Mapping { target: vol.parse().unwrap(), ..profile_mapping.clone() };
        let pushes = e.undo_pushes();
        // Profile to session.
        let mut go = json!({"source": src("K", 7), "target": vol, "from": {"target": "strip:1:volume", "scope": "profile"}});
        go.as_object_mut().unwrap().extend(knobs.as_object().unwrap().clone());
        e.execute("midi.map", &go).unwrap();
        assert_eq!(e.session().midi_mappings.iter().next(), Some(&session_mapping), "the move keeps every field");
        assert_eq!(e.undo_pushes(), pushes + 1);
        assert!(e.midi_profile().is_empty());
        assert_eq!(e.session().midi_mappings.len(), 1);
        let rev = e.midi_profile_revision();
        assert!(e.undo());
        assert!(e.session().midi_mappings.is_empty());
        assert_eq!(e.midi_profile().iter().collect::<Vec<_>>(), [&profile_mapping], "undo puts the profile mapping back whole");
        assert_ne!(e.midi_profile_revision(), rev, "the host is told");
        assert!(e.redo());
        assert!(e.midi_profile().is_empty());
        assert_eq!(e.session().midi_mappings.iter().collect::<Vec<_>>(), [&session_mapping], "redo moves it whole");
        // Session to profile, then undo: one mapping, not two.
        let mut back = json!({"source": src("K", 7), "target": vol, "scope": "profile", "from": {"target": vol, "scope": "session"}});
        back.as_object_mut().unwrap().extend(knobs.as_object().unwrap().clone());
        e.execute("midi.map", &back).unwrap();
        assert!(e.session().midi_mappings.is_empty());
        assert_eq!(e.midi_profile().iter().collect::<Vec<_>>(), [&profile_mapping], "the move keeps every field");
        assert!(e.undo());
        assert_eq!(e.session().midi_mappings.iter().collect::<Vec<_>>(), [&session_mapping], "undo puts it back whole");
        assert!(e.midi_profile().is_empty());
        // A profile-only change still makes no undo step.
        let pushes = e.undo_pushes();
        e.execute("midi.map", &json!({"source": src("K", 9), "target": "strip:2:pan", "scope": "profile"})).unwrap();
        e.execute(
            "midi.map",
            &json!({"source": src("K", 9), "target": "strip:2:volume", "scope": "profile", "from": {"target": "strip:2:pan", "scope": "profile"}}),
        )
        .unwrap();
        assert_eq!(e.undo_pushes(), pushes);
        assert_eq!(e.midi_profile().iter().map(|m| m.target.to_string()).collect::<Vec<_>>(), ["strip:2:volume"]);
    }

    fn profile_view(e: &crate::Engine) -> Vec<(String, u8, f32, f32)> {
        e.midi_profile().iter().map(|m| (m.target.to_string(), m.source.number, m.min, m.max)).collect()
    }

    /// Known edge, pinned as it behaves: undoing a Controller-to-Session move puts its profile
    /// mapping back with `MappingSet::set`, which replaces a profile mapping made since on the
    /// same source (or target); redo takes the moved mapping out again and the replaced one stays gone.
    #[test]
    fn undoing_a_move_to_the_session_replaces_a_profile_mapping_made_since() {
        let mut e = demo_engine();
        let t = e.session().tracks[0].id.0;
        let vol = format!("track:{t}:volume");
        e.execute("midi.map", &json!({"source": src("K", 7), "target": "strip:1:volume", "scope": "profile", "range": [0.1, 0.9]})).unwrap();
        e.execute(
            "midi.map",
            &json!({"source": src("K", 7), "target": vol, "range": [0.1, 0.9], "from": {"target": "strip:1:volume", "scope": "profile"}}),
        )
        .unwrap();
        assert!(e.midi_profile().is_empty());
        // A profile mapping made since, on the same source (no undo step of its own).
        e.execute("midi.map", &json!({"source": src("K", 7), "target": "strip:2:volume", "scope": "profile"})).unwrap();
        assert_eq!(profile_view(&e), [("strip:2:volume".to_string(), 7, 0.0, 1.0)]);
        assert!(e.undo());
        assert!(e.session().midi_mappings.is_empty());
        assert_eq!(profile_view(&e), [("strip:1:volume".to_string(), 7, 0.1, 0.9)], "the moved mapping is back and the newer one is gone");
        assert!(e.redo());
        assert_eq!(e.session().midi_mappings.len(), 1);
        assert!(e.midi_profile().is_empty(), "redo does not bring the replaced mapping back");
    }

    /// Known edge, pinned as it behaves: undo of a Session-to-Controller move removes the profile
    /// mapping by target, so a range change made on the moved row since goes with it; redo stores
    /// the mapping as the move made it.
    #[test]
    fn undoing_a_move_to_the_profile_takes_a_range_change_made_since_with_it() {
        let mut e = demo_engine();
        let t = e.session().tracks[0].id.0;
        let vol = format!("track:{t}:volume");
        e.execute("midi.map", &json!({"source": src("K", 7), "target": vol})).unwrap();
        e.execute("midi.map", &json!({"source": src("K", 7), "target": vol, "scope": "profile", "from": {"target": vol, "scope": "session"}}))
            .unwrap();
        assert_eq!(profile_view(&e), [("strip:1:volume".to_string(), 7, 0.0, 1.0)]);
        // A range change since, on the moved row (no undo step of its own).
        e.execute("midi.map", &json!({"source": src("K", 7), "target": "strip:1:volume", "scope": "profile", "range": [0.3, 0.6]})).unwrap();
        assert_eq!(profile_view(&e), [("strip:1:volume".to_string(), 7, 0.3, 0.6)]);
        assert!(e.undo());
        assert_eq!(e.session().midi_mappings.len(), 1);
        assert!(e.midi_profile().is_empty(), "the moved row and its newer range are gone");
        assert!(e.redo());
        assert!(e.session().midi_mappings.is_empty());
        assert_eq!(profile_view(&e), [("strip:1:volume".to_string(), 7, 0.0, 1.0)], "redo stores the mapping as moved, not as edited");
    }

    #[test]
    fn a_refused_move_changes_nothing() {
        let mut e = demo_engine();
        e.execute("midi.map", &json!({"source": src("K", 74), "target": "strip:1:plugin:j:mid_gain", "scope": "profile"})).unwrap();
        let t = e.session().tracks[0].id.0;
        let pushes = e.undo_pushes();
        let moved = json!({"source": src("K", 74), "target": format!("track:{t}:plugin:j:mid_gain"), "from": {"target": "strip:1:plugin:j:mid_gain", "scope": "profile"}});
        let err = e.execute("midi.map", &moved).unwrap_err().to_string();
        assert!(err.contains("no plug-in"), "{err}");
        assert_eq!(e.midi_profile().len(), 1, "the profile keeps it");
        assert!(e.session().midi_mappings.is_empty());
        assert_eq!(e.undo_pushes(), pushes);
        // A move whose mapping is gone is refused too.
        let gone = json!({"source": src("K", 75), "target": format!("track:{t}:pan"), "from": {"target": "strip:3:pan", "scope": "profile"}});
        assert!(e.execute("midi.map", &gone).is_err());
        assert!(e.session().midi_mappings.is_empty());
    }

    #[test]
    fn a_transport_move_between_ports_leaves_other_ports_alone() {
        let mut e = demo_engine();
        for port in ["Port A", "Port C"] {
            e.execute("midi.map", &json!({"source": src(port, 20), "target": "transport:play", "scope": "profile"})).unwrap();
        }
        e.execute("midi.map", &json!({"source": src("Port B", 20), "target": "transport:play", "scope": "profile", "from": {"target": "transport:play", "scope": "profile", "port": "Port A"}}))
            .unwrap();
        assert_eq!(ports_with(&e, "transport:play"), ["Port B", "Port C"]);
        e.execute("midi.map", &json!({"source": src("Port B", 20), "target": "transport:stop", "scope": "profile", "from": {"target": "transport:play", "scope": "profile", "port": "Port B"}}))
            .unwrap();
        assert_eq!(ports_with(&e, "transport:play"), ["Port C"]);
        assert_eq!(ports_with(&e, "transport:stop"), ["Port B"]);
        let bad = json!({"source": src("Port B", 21), "target": "transport:cycle", "scope": "profile", "from": {"target": "transport:play", "scope": "profile"}});
        assert!(e.execute("midi.map", &bad).is_err(), "a transport move names its port");
    }

    /// ADR 0028 decision 16: a squashed step keeps every profile record in the order the commands
    /// made them; Undo applies them last first, Redo first to last. Here the order decides the
    /// result: the second move takes out the mapping the first one stored.
    #[test]
    fn squashed_moves_undo_last_first_and_redo_first_to_last() {
        let mut e = demo_engine();
        let (t1, t2) = (e.session().tracks[0].id.0, e.session().tracks[1].id.0);
        let (vol1, vol2) = (format!("track:{t1}:volume"), format!("track:{t2}:volume"));
        e.execute("midi.map", &json!({"source": src("K", 7), "target": vol1})).unwrap();
        // Session to Controller (record 1 adds Strip 1: Volume), then Controller to the second
        // track's volume (record 2 removes it).
        e.execute("midi.map", &json!({"source": src("K", 7), "target": vol1, "scope": "profile", "from": {"target": vol1, "scope": "session"}}))
            .unwrap();
        e.execute("midi.map", &json!({"source": src("K", 7), "target": vol2, "from": {"target": "strip:1:volume", "scope": "profile"}})).unwrap();
        let targets = |e: &crate::Engine| {
            let session: Vec<String> = e.session().midi_mappings.iter().map(|m| m.target.to_string()).collect();
            let profile: Vec<String> = e.midi_profile().iter().map(|m| m.target.to_string()).collect();
            (session, profile)
        };
        assert_eq!(targets(&e), (vec![vol2.clone()], vec![]));
        e.execute("edit.squash_undo", &json!({"n": 2, "label": "Moves"})).unwrap();
        assert_eq!(e.undo_label(), Some("Moves"));
        assert!(e.undo());
        // Last first: record 2 stores Strip 1: Volume, then record 1 removes it. First to last
        // would remove nothing, then store it, and leave it in the profile.
        assert_eq!(targets(&e), (vec![vol1.clone()], vec![]), "undo applies the records last first");
        assert!(e.redo());
        // First to last: record 1 stores Strip 1: Volume, then record 2 removes it.
        assert_eq!(targets(&e), (vec![vol2.clone()], vec![]), "redo applies the records first to last");
        assert!(e.undo());
        assert_eq!(targets(&e), (vec![vol1], vec![]), "and undo again");
    }

    /// ADR 0028 decision 20: the undo record covers the strip profile only, so a transport button
    /// moves only to another transport button; the other four directions change nothing.
    #[test]
    fn a_move_between_a_transport_button_and_another_target_is_refused() {
        let mut e = demo_engine();
        let t = e.session().tracks[0].id.0;
        let vol = format!("track:{t}:volume");
        e.execute("midi.map", &json!({"source": src("K", 7), "target": vol})).unwrap();
        e.execute("midi.map", &json!({"source": src("K", 8), "target": "strip:2:pan", "scope": "profile"})).unwrap();
        e.execute("midi.map", &json!({"source": src("P", 20), "target": "transport:play", "scope": "profile"})).unwrap();
        let moves = [
            ("session to transport", json!({"source": src("P", 7), "target": "transport:stop", "scope": "profile", "from": {"target": vol, "scope": "session"}})),
            ("transport to session", json!({"source": src("P", 20), "target": vol, "from": {"target": "transport:play", "scope": "profile", "port": "P"}})),
            (
                "controller strip to transport",
                json!({"source": src("P", 8), "target": "transport:stop", "scope": "profile", "from": {"target": "strip:2:pan", "scope": "profile"}}),
            ),
            (
                "transport to controller strip",
                json!({"source": src("P", 20), "target": "strip:2:volume", "scope": "profile", "from": {"target": "transport:play", "scope": "profile", "port": "P"}}),
            ),
        ];
        let session = e.session().midi_mappings.clone();
        let profile = e.midi_profile().clone();
        let transport = e.midi_transport().clone();
        let (pushes, rev, profile_rev, dirty) = (e.undo_pushes(), e.revision, e.midi_profile_revision(), e.is_dirty());
        for (what, m) in moves {
            match e.execute("midi.map", &m) {
                Err(crate::EngineError::BadParams(_, why)) => assert_eq!(why, "A transport button can only move to another transport button.", "{what}"),
                other => panic!("{what}: {other:?}"),
            }
            assert_eq!(e.session().midi_mappings, session, "{what}: the session is unchanged");
            assert_eq!(*e.midi_profile(), profile, "{what}: the profile is unchanged");
            assert_eq!(*e.midi_transport(), transport, "{what}: the transport buttons are unchanged");
            assert_eq!((e.undo_pushes(), e.revision, e.midi_profile_revision(), e.is_dirty()), (pushes, rev, profile_rev, dirty), "{what}: no step");
        }
    }
}
