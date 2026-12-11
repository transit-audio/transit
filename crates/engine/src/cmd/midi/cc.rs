//! Undoable controller point operations: the piano roll's controller lane (#29) and its pitch bend
//! lane (#676). Every command names the kind it addresses (`kind`, default `cc`); a point of another
//! kind is never addressed, so a caller that only knows control changes cannot touch a bend.
use super::*;
use transit_midi::{CtrlEvent, CtrlKind};

fn ranged(p: &Value, key: &str, range: std::ops::RangeInclusive<i64>, default: Option<i64>, cmd: &str) -> Result<i64> {
    let value = match p.get(key) {
        Some(v) => v.as_i64(),
        None => default,
    };
    value.filter(|v| range.contains(v)).ok_or_else(|| bad(cmd, format!("{key} must be {}..{}", range.start(), range.end())))
}

fn number(p: &Value, key: &str, max: i64, default: Option<i64>, cmd: &str) -> Result<i64> {
    ranged(p, key, 0..=max, default, cmd)
}

/// The kind name the command addresses: `kind`, `cc` when absent.
fn kind_name<'a>(p: &'a Value, cmd: &str) -> Result<&'a str> {
    match p.get("kind") {
        None => Ok("cc"),
        Some(v) => {
            v.as_str().filter(|k| CtrlKind::NAMES.contains(k)).ok_or_else(|| bad(cmd, format!("kind must be one of {}", CtrlKind::NAMES.join(", "))))
        }
    }
}

/// The kind a new point gets: `cc` takes `controller`, `poly_pressure` takes `key`.
fn new_kind(p: &Value, cmd: &str) -> Result<CtrlKind> {
    Ok(match kind_name(p, cmd)? {
        "cc" => CtrlKind::Cc(number(p, "controller", 127, None, cmd)? as u8),
        "pitch_bend" => CtrlKind::PitchBend,
        "channel_pressure" => CtrlKind::ChannelPressure,
        "poly_pressure" => CtrlKind::PolyPressure(number(p, "key", 127, None, cmd)? as u8),
        _ => CtrlKind::Program,
    })
}

/// `value` within the kind's range ([`CtrlKind::values`]), or `default` when absent.
fn value(p: &Value, kind: CtrlKind, default: Option<i32>, cmd: &str) -> Result<i32> {
    let range = kind.values();
    ranged(p, "value", i64::from(*range.start())..=i64::from(*range.end()), default.map(i64::from), cmd).map(|v| v as i32)
}

/// What a refusal calls a point of the kind `name`.
fn noun(name: &str) -> &'static str {
    match name {
        "cc" => "a CC point",
        "pitch_bend" => "a pitch bend point",
        "channel_pressure" => "a channel aftertouch point",
        "poly_pressure" => "a poly aftertouch point",
        _ => "a program change",
    }
}

/// Whether point `index` of the clip is hidden by its left edge ([`transit_mix::left_hidden`], ADR
/// 0052 decision 17): like a point of another kind, it is never addressed here.
fn hidden(e: &Engine, id: ClipId, index: usize) -> bool {
    e.session().find_clip(id).is_some_and(|(_, c)| match &c.content {
        ClipContent::Midi { sequence } => sequence.ctrls.get(index).is_some_and(|p| transit_mix::left_hidden(c, p.tick)),
        ClipContent::Audio { .. } => false,
    })
}

pub(super) fn add(e: &mut Engine, p: &Value) -> Result<Value> {
    let cmd = "midi.cc_add";
    let id = clip_id(p, cmd)?;
    let kind = new_kind(p, cmd)?;
    let point = CtrlEvent {
        tick: number(p, "tick", i64::MAX, None, cmd)?,
        channel: number(p, "channel", 15, Some(0), cmd)? as u8,
        kind,
        value: value(p, kind, None, cmd)?,
    };
    let seq = seq_mut(e, id, cmd)?;
    seq.ctrls.push(point);
    seq.sort();
    Ok(json!({"point": point}))
}

pub(super) fn edit(e: &mut Engine, p: &Value) -> Result<Value> {
    let cmd = "midi.cc_edit";
    let id = clip_id(p, cmd)?;
    let name = kind_name(p, cmd)?;
    let index = usize::try_from(number(p, "index", i64::MAX, None, cmd)?).map_err(|_| bad(cmd, "index out of range"))?;
    let old = *seq_mut(e, id, cmd)?.ctrls.get(index).ok_or_else(|| bad(cmd, "index out of range"))?;
    if old.kind.name() != name {
        return Err(bad(cmd, format!("not {}", noun(name))));
    }
    if hidden(e, id, index) {
        return Err(bad(cmd, "the point is hidden by the clip's left edge"));
    }
    let point = CtrlEvent { tick: number(p, "tick", i64::MAX, Some(old.tick), cmd)?, value: value(p, old.kind, Some(old.value), cmd)?, ..old };
    let seq = seq_mut(e, id, cmd)?;
    seq.ctrls[index] = point;
    seq.sort();
    Ok(json!({"point": point}))
}

pub(super) fn delete(e: &mut Engine, p: &Value) -> Result<Value> {
    let cmd = "midi.cc_delete";
    let id = clip_id(p, cmd)?;
    let name = kind_name(p, cmd)?;
    let index = usize::try_from(number(p, "index", i64::MAX, None, cmd)?).map_err(|_| bad(cmd, "index out of range"))?;
    let seq = seq_mut(e, id, cmd)?;
    if !seq.ctrls.get(index).is_some_and(|c| c.kind.name() == name) {
        return Err(bad(cmd, format!("index is not {}", noun(name))));
    }
    if hidden(e, id, index) {
        return Err(bad(cmd, "the point is hidden by the clip's left edge"));
    }
    let seq = seq_mut(e, id, cmd)?;
    seq.ctrls.remove(index);
    Ok(json!({"deleted": 1}))
}

/// Deletes every event of one kind the clip shows (#676: data no lane shows must still be
/// deletable). `kind` is required; `channel` narrows to one channel. Events the left edge hides stay,
/// as every walker leaves them (ADR 0052 decision 17). Refused when nothing matches, so it never
/// leaves an empty undo step.
pub(super) fn clear(e: &mut Engine, p: &Value) -> Result<Value> {
    let cmd = "midi.ctrl_clear";
    let id = clip_id(p, cmd)?;
    if p.get("kind").is_none() {
        return Err(bad(cmd, "`kind` required"));
    }
    let name = kind_name(p, cmd)?;
    let channel = match p.get("channel") {
        None => None,
        Some(_) => Some(number(p, "channel", 15, None, cmd)? as u8),
    };
    seq_mut(e, id, cmd)?;
    let Some((_, clip)) = e.session().find_clip(id) else { return Err(bad(cmd, "no such clip")) };
    let ClipContent::Midi { sequence } = &clip.content else { return Err(bad(cmd, "not a MIDI clip")) };
    let gone = |c: &CtrlEvent| c.kind.name() == name && channel.is_none_or(|ch| c.channel == ch) && !transit_mix::left_hidden(clip, c.tick);
    let count = sequence.ctrls.iter().filter(|c| gone(c)).count();
    if count == 0 {
        return Err(bad(cmd, format!("the clip holds no {name} events to delete")));
    }
    let kept: Vec<CtrlEvent> = sequence.ctrls.iter().filter(|c| !gone(c)).copied().collect();
    seq_mut(e, id, cmd)?.ctrls = kept;
    Ok(json!({"deleted": count}))
}
