//! Options menu toggles and Setup › Session settings.

use super::*;
use crate::cmd;
use serde_json::json;
use transit_model::{BitDepthSetting, EditState, Session};
use transit_time::FrameRate;

macro_rules! toggle {
    ($id:literal, $label:literal, [$($m:literal),*], $sc:expr, $field:ident) => {
        cmd!(noundo $id, $label, [$($m),*], $sc, "{value?: bool}", always, |e, p| {
            let s = e.session_mut();
            s.edit.$field = p.get("value").and_then(Value::as_bool).unwrap_or(!s.edit.$field);
            Ok(json!({"value": s.edit.$field}))
        })
    };
}

/// Cycle on/off. Toggling never moves an existing region (Ableton and Logic agree; #164). Only
/// when no region exists does turning Cycle on derive one: the span of the selected clips, else the
/// time selection (see [`selection_span`]), else four bars from the bar containing `at` (default:
/// the playhead), cut at the end of the content when that lies past `at`. A derived region and the
/// switch land as one undo step; turning Cycle off leaves the region, so the next toggle restores
/// it. `transport.cycle_to_selection` is the explicit way to move the region.
fn loop_playback(e: &mut Engine, p: &Value) -> Result<Value> {
    let on = p.get("value").and_then(Value::as_bool).unwrap_or(!e.session().edit.loop_playback);
    let at = position_param(e, "options.loop_playback", p, "at")?;
    let before = e.session_arc();
    let region = if !on || !e.session().edit.loop_range.is_empty() {
        None
    } else {
        Some(selection_span(e.session()).unwrap_or_else(|| default_region(e, at)))
    };
    let region = region.filter(|r| !r.is_empty() && *r != e.session().edit.loop_range);
    let ed = &mut e.session_mut().edit;
    ed.loop_playback = on;
    if let Some(r) = region {
        ed.loop_range = r;
        e.push_undo("Cycle On", before);
    }
    Ok(json!({"value": on}))
}

/// The region a selection asks for: the span of the selected clips (earliest start to latest end),
/// else the time selection when it is not empty, read from the session start (ADR 0052 decision
/// 7). `None` when nothing is selected.
pub(super) fn selection_span(s: &transit_model::Session) -> Option<transit_time::Range> {
    let (mut start, mut end) = (i64::MAX, i64::MIN);
    for id in &s.edit.selected_clips {
        if let Some((_, c)) = s.find_clip(*id) {
            start = start.min(c.start);
            end = end.max(c.end());
        }
    }
    if start < end {
        return Some(transit_time::Range::new(start, end));
    }
    let selection = crate::zone_read::selection(s);
    (!selection.is_empty()).then_some(selection)
}

fn default_region(e: &Engine, at: Option<i64>) -> transit_time::Range {
    let s = e.session();
    // Floored at the session start, and so is the region it gives (ADR 0052 decision 6).
    let floor = s.start();
    // While playing, the drawn playhead (ADR 0072 section 3).
    let at = at.unwrap_or(if e.transport.playing { e.transport.playhead() } else { s.edit.playhead }).max(floor);
    let r = four_bars(&s.tempo, s.sample_rate, at, s.content_end());
    transit_time::Range::new(r.start.max(floor), r.end)
}

/// Four bars from the bar holding `at`. Cut at `content` (the end of the content) when that lies
/// ahead of the start, unless the cut would leave less than a beat: then the full four bars.
fn four_bars(tempo: &transit_time::TempoMap, sr: transit_time::SampleRate, at: i64, content: i64) -> transit_time::Range {
    let bar = tempo.bar_beat_at(at, sr).bar;
    let start_tick = tempo.bar_start_tick(bar);
    let start = tempo.tick_to_samples(start_tick, sr);
    let mut end = tempo.tick_to_samples(tempo.bar_start_tick(bar + 4), sr);
    let beat = tempo.tick_to_samples(start_tick + tempo.meter_at_tick(start_tick).ticks_per_beat(), sr) - start;
    if content > start && content < end && content - start >= beat {
        end = content;
    }
    transit_time::Range::new(start, end)
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(view "options.middle_c", "Middle C", ["Options"], None, "{value?: \"C3\" | \"C4\"} (display only; commands always read C3 = 60)", always, |_, _| Err(bad("options.middle_c", "unavailable: requires the app machine-preference adapter"))),
        cmd!(view "options.reopen_last", "Reopen Last Session on Launch", ["Options"], None, "{value?: bool} (toggles when omitted); per machine, not a session edit: a launch that names no file opens the most recent session", always, |_, _| Err(bad("options.reopen_last", "unavailable: requires the app machine-preference adapter"))),
        cmd!(noundo "mix.rearm", "Re-arm Tracks", ["Track"], None, "{} — record-arms the tracks that were armed when this session was last open on this machine (opening never arms them, ADR 0011)", always, |_, _| Err(bad("mix.rearm", "unavailable: requires the app's per-machine session view"))),
        cmd!(view "options.low_latency", "Low Latency", ["Options"], None, "{value?: bool, limit_ms?: number}", always, |_, _| Err(bad("options.low_latency", "unavailable: requires the app machine-preference adapter"))),
        cmd!(view "options.monitor_armed", "Monitor Armed Tracks", ["Audio"], None, "{value?: bool} (toggles when omitted); per machine, not a session edit; off: arming an audio track does not monitor its input (Input Monitoring still does)", always, |_, _| Err(bad("options.monitor_armed", "unavailable: requires the app machine-preference adapter"))),
        toggle!("options.pre_post_roll", "Pre/Post-Roll", ["Options"], Some("Cmd+K"), pre_post_roll),
        cmd!(
            noundo
            "options.loop_playback",
            "Loop Playback",
            ["Options"],
            Some("Cmd+Shift+L"),
            "{value?: bool, at?: position (where the default region starts when none exists; the playhead when omitted)}",
            always,
            |e, p| loop_playback(e, p)
        ),
        toggle!("options.link_timeline_edit", "Link Timeline and Edit Selection", ["Options"], Some("Shift+/"), link_timeline_edit),
        toggle!("options.tab_to_transient", "Tab to Transient", ["Options"], Some("Cmd+Alt+Tab"), tab_to_transient),
        toggle!("options.automation_follows_edit", "Automation Follows Edit", ["Options"], None, automation_follows_edit),
        toggle!("options.click", "Click", ["Options"], None, click),
        toggle!("options.delay_compensation", "Delay Compensation", ["Options"], None, delay_compensation),
        cmd!(noundo "options.solo_mode", "Solo Mode", ["Options", "Solo Mode"], None, "{mode: sip|afl|pfl, latch?: bool, xor?: bool}", always, |e, p| {
            let m = str_param(p, "mode").unwrap_or("sip").to_string();
            let mut v = m.clone();
            if bool_or(p, "xor", false) { v.push_str("+xor") }
            e.session_mut().edit.solo_mode = v.clone();
            Ok(json!({"mode": v}))
        }),
        cmd!(noundo "options.pre_roll", "Pre-Roll Amount", [], None, "{length: samples|{seconds}}", always, |e, p| {
            let v = position_param(e, "options.pre_roll", p, "length")?.unwrap_or(0).max(0);
            e.session_mut().edit.pre_roll = v;
            Ok(json!({"pre_roll": v}))
        }),
        cmd!(
            "setup.session",
            "Session",
            ["Setup"],
            Some("Cmd+2"),
            "{frame_rate?: '29.97 Drop'…, bit_depth?: 16|24|32f, timecode_start?: position, name?, touch_return_ms?: 0..2000}",
            always,
            session_setup
        ),
        cmd!(noundo "setup.preferences", "Preferences...", ["Setup"], None, "{}", always, |e, _| Ok(json!({"edit": e.session().edit.clone()}))),
        cmd!(noundo "setup.reset_edit_state", "Reset Edit Settings", [], None, "{}", always, |e, _| {
            let s = e.session_mut();
            let keep = (s.edit.selection, s.edit.selected_tracks.clone());
            s.edit = EditState::default();
            s.edit.selection = keep.0;
            s.edit.selected_tracks = keep.1;
            Ok(json!({}))
        }),
    ]
}

fn session_setup(e: &mut Engine, p: &Value) -> Result<Value> {
    let fr = match str_param(p, "frame_rate") {
        Some(f) => {
            Some(FrameRate::ALL.into_iter().find(|r| r.label().eq_ignore_ascii_case(f)).ok_or_else(|| bad("setup.session", "unknown frame rate"))?)
        }
        None => None,
    };
    let bd = match p.get("bit_depth").map(|v| v.to_string().trim_matches('"').to_ascii_lowercase()) {
        Some(b) if b == "16" => Some(BitDepthSetting::Int16),
        Some(b) if b == "24" => Some(BitDepthSetting::Int24),
        Some(b) if b.starts_with("32") => Some(BitDepthSetting::Float32),
        Some(_) => return Err(bad("setup.session", "bit_depth must be 16, 24 or 32f")),
        None => None,
    };
    let ramp = p
        .get("touch_return_ms")
        .map(|v| {
            v.as_u64()
                .filter(|v| *v <= u64::from(Session::MAX_TOUCH_RETURN_MS))
                .map(|v| v as u16)
                .ok_or_else(|| bad("setup.session", "touch_return_ms must be an integer from 0 to 2000"))
        })
        .transpose()?;
    let tc = position_param(e, "setup.session", p, "timecode_start")?;
    let s = e.session_mut();
    if let Some(ms) = ramp {
        s.touch_return_ms = ms;
    }
    if let Some(f) = fr {
        s.frame_rate = f;
    }
    if let Some(b) = bd {
        s.bit_depth = b;
    }
    if let Some(t) = tc {
        s.timecode_start = t;
    }
    if let Some(n) = p.get("name").and_then(Value::as_str) {
        s.name = n.to_string();
    }
    Ok(json!({"frame_rate": s.frame_rate.label(), "bit_depth": s.bit_depth, "sample_rate": s.sample_rate.hz(), "touch_return_ms": s.touch_return_ms}))
}

#[cfg(test)]
mod tests {
    use super::four_bars;
    use transit_time::Range;

    #[test]
    fn a_promoted_region_is_never_shorter_than_a_beat() {
        let s = transit_model::Session::default();
        let (t, sr) = (&s.tempo, s.sample_rate);
        let bar = |n: i64| t.tick_to_samples(t.bar_start_tick(n), sr);
        let at = bar(2) + 5;
        assert_eq!(four_bars(t, sr, at, bar(2) + 10), Range::new(bar(2), bar(6)), "content 10 samples past the bar start: full four bars");
        let two = bar(2) + (bar(3) - bar(2)) * 2;
        assert_eq!(four_bars(t, sr, at, two), Range::new(bar(2), two), "a longer cut still applies");
        assert_eq!(four_bars(t, sr, at, 0), Range::new(bar(2), bar(6)), "no content ahead: no cut");
    }
}
