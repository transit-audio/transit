//! Typing a controller point's value (#676): the pointer's resolution is never the limit of the
//! data's. A double-click on a point in the controller lane opens a field beside it on the point's
//! stored value, written exactly. It takes the raw value (0..127 for a control change, -8192..8191
//! for a bend); for a bend also semitones (`1.5 st`) when the track's instrument reports a Bend
//! Range, converted to the NEAREST 14-bit value, and a percentage of full travel (`-25%`). While the
//! text reads, the value it stores shows beside the field. Enter or a click elsewhere commits
//! (one undo step, `midi.cc_edit`), Escape cancels (the one value-field rule,
//! `widgets::value_typing`); the text it opened with, or a value equal to the stored one, writes
//! nothing. A value the kind cannot hold is refused with the reason, and after Enter the field
//! stays open on it with its error ring.
use super::*;
use transit_midi::{CtrlEvent, CtrlKind};

/// The field's size and its gap from the point.
pub const FIELD_W: f32 = 64.0;
pub const FIELD_H: f32 = 18.0;
const FIELD_GAP: f32 = 8.0;

/// An open value field.
#[derive(Debug, Clone)]
pub struct Entry {
    pub clip: ClipId,
    /// The point's sequence index and the point as it was when the field opened: a commit edits it
    /// only while it is still there, unchanged.
    pub index: usize,
    pub old: CtrlEvent,
    pub text: String,
    opened: String,
    fresh: bool,
    /// Why the last committed text was refused, while the field stays open on it.
    pub error: Option<String>,
}

impl Entry {
    pub fn open(clip: ClipId, index: usize, old: CtrlEvent) -> Self {
        let text = old.value.to_string();
        Self { clip, index, old, opened: text.clone(), text, fresh: true, error: None }
    }
}

/// The field as drawn, for tests and `ui.inspect`.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Layout {
    pub field: Option<R4>,
    /// What the text stores (`= 6144`), or why it cannot be stored.
    pub hint: Option<String>,
}

/// The value `text` stores for a point of `kind`, or the reason it cannot. `range` is the
/// instrument's Bend Range in semitones, when it reports one.
pub fn parse(text: &str, kind: CtrlKind, range: Option<f32>) -> Result<i32, String> {
    let t = text.trim().replace('\u{2212}', "-");
    let (lo, hi) = (*kind.values().start(), *kind.values().end());
    let bend = kind == CtrlKind::PitchBend;
    // A decimal comma reads as a decimal point (`1,5 st`).
    let number = |s: &str| s.trim().trim_start_matches('+').replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite());
    if let Some(p) = t.strip_suffix('%') {
        if !bend {
            return Err(format!("type a whole value, {lo}..{hi}"));
        }
        let p = number(p).ok_or_else(|| format!("\"{}\" is not a percentage", text.trim()))?;
        if p.abs() > 100.0 {
            return Err("a bend runs from -100% to +100%".to_owned());
        }
        return Ok((p / 100.0 * if p < 0.0 { 8192.0 } else { 8191.0 }).round() as i32);
    }
    let lower = t.to_ascii_lowercase();
    if let Some(s) = lower.strip_suffix("st") {
        if !bend {
            return Err(format!("type a whole value, {lo}..{hi}"));
        }
        let Some(r) = range.filter(|r| *r > 0.0) else {
            return Err("the instrument reports no Bend Range: type a value or a percentage".to_owned());
        };
        let s = number(s).ok_or_else(|| format!("\"{}\" is not a number of semitones", text.trim()))?;
        if s.abs() > f64::from(r) {
            return Err(format!("the Bend Range is ±{r} semitones"));
        }
        // The nearest 14-bit value; the top of the range is 8191, as the readout prints it.
        return Ok((s / f64::from(r) * 8192.0).round().clamp(f64::from(lo), f64::from(hi)) as i32);
    }
    let v = t.trim_start_matches('+').parse::<i64>().map_err(|_| {
        if bend {
            format!("\"{}\": type a whole value, semitones (1.5 st) or a percentage", text.trim())
        } else {
            format!("\"{}\": type a whole value, {lo}..{hi}", text.trim())
        }
    })?;
    if v < i64::from(lo) || v > i64::from(hi) {
        return Err(format!("value must be {lo}..{hi}"));
    }
    Ok(v as i32)
}

/// Where the point being typed is now in the live session: at its index when that still holds it,
/// else the first point equal to it (another edit can move it in the list), else nowhere.
fn locate(app: &StudioApp, e: &Entry) -> Option<usize> {
    let (_, clip) = app.engine.session().find_clip(e.clip)?;
    let transit_model::ClipContent::Midi { sequence } = &clip.content else { return None };
    if sequence.ctrls.get(e.index) == Some(&e.old) {
        return Some(e.index);
    }
    sequence.ctrls.iter().position(|c| *c == e.old)
}

/// Draws the open field beside its point, and commits or cancels it. Runs before the lane acts on
/// this frame's presses and finds its point in the live session, so a click away that commits can
/// never write the typed value to another point. Returns whether a press elsewhere ended the field
/// this frame: that press only commits (the lane does not also draw, delete or start a drag with it).
pub(super) fn field(app: &mut StudioApp, ui: &mut Ui, map: &Map, rect: Rect, kind: CtrlKind, range: Option<f32>, layout: &mut Layout) -> bool {
    use crate::widgets::value_typing::{Typing, typing};
    let Some(mut e) = app.keys.cc.entry.take() else { return false };
    // The lane changed (another clip, kind or channel): nothing to type into here.
    if Some(e.clip) != app.keys.clip || e.old.kind != kind || e.old.channel != app.keys.cc.channel {
        return false;
    }
    let Some(index) = locate(app, &e) else {
        app.status.set("The point being typed is gone; nothing was changed");
        return false;
    };
    e.index = index;
    let at = pos2(map.x(e.old.tick), cc::y_of(rect, kind, e.old.value));
    let x = (at.x + FIELD_GAP).min(rect.max.x - FIELD_W - 2.0).max(rect.min.x + 2.0);
    let y = (at.y - FIELD_H / 2.0).clamp(rect.min.y + 2.0, rect.max.y - FIELD_H - 2.0);
    let r = Rect::from_min_size(pos2(x, y), vec2(FIELD_W, FIELD_H));
    let id = ui.id().with("keys_cc_entry");
    let opened = e.fresh;
    if e.fresh {
        e.fresh = false;
        let n = e.text.chars().count();
        let mut st = egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
        st.store(ui.ctx(), id);
        ui.ctx().memory_mut(|m| m.request_focus(id));
    }
    let font = crate::theme::mono(ui.ctx(), 11.0);
    let side = crate::widgets::value_typing::margin(ui.ctx(), &e.text, font.clone(), r.width(), 3.0);
    let edit = egui::TextEdit::singleline(&mut e.text)
        .id(id)
        .font(font)
        .margin(vec2(side, 1.0))
        .horizontal_align(egui::Align::Center)
        .vertical_align(egui::Align::Center)
        .desired_width(r.width());
    let resp = crate::chrome::field(ui, |ui| ui.put(r, edit));
    layout.field = Some(r4(r));
    if e.error.is_some() {
        ui.painter().rect_stroke(r, crate::theme::RADIUS_SM, Stroke::new(1.5, TOKENS.meter_hot), StrokeKind::Inside);
    }
    let parsed = parse(&e.text, kind, range);
    let hint = match &parsed {
        Ok(v) if e.error.is_none() => format!("= {}", crate::fine::minus(v.to_string())),
        Ok(_) => String::new(),
        Err(why) => why.clone(),
    };
    let hint = e.error.clone().unwrap_or(hint);
    if !hint.is_empty() {
        let color = if e.error.is_some() || parsed.is_err() { TOKENS.meter_hot } else { TOKENS.text_dim };
        let font = FontId::monospace(10.0);
        let right = r.max.x + 4.0 + crate::widgets::value_typing::text_width(ui.ctx(), &hint, font.clone()) > rect.max.x;
        let (anchor, align) =
            if right { (pos2(r.min.x - 4.0, r.center().y), Align2::RIGHT_CENTER) } else { (pos2(r.max.x + 4.0, r.center().y), Align2::LEFT_CENTER) };
        ui.painter().text(anchor, align, &hint, font, color);
        layout.hint = Some(hint);
    }
    // A press anywhere else, with any button, commits in the frame it lands (egui gives a field's
    // keyboard up only on a primary click's release, after the lane has already acted on it).
    let pressed_away = !opened && ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !r.contains(p)));
    let state = if pressed_away {
        ui.memory_mut(|m| m.surrender_focus(id));
        Typing::Commit { enter: false }
    } else {
        typing(ui, &resp, opened)
    };
    if resp.changed() {
        e.error = None;
    }
    match state {
        Typing::Open => app.keys.cc.entry = Some(e),
        Typing::Cancel => {}
        Typing::Commit { enter } => {
            if e.text.trim() == e.opened.trim() {
                return pressed_away;
            }
            match parsed {
                Ok(v) if v == e.old.value => {}
                Ok(v) => {
                    let p = cc::kind_params(kind, json!({"clip": e.clip.0, "index": e.index, "value": v}));
                    if let Err(err) = app.run("midi.cc_edit", p) {
                        app.status.set(err.to_string());
                    }
                }
                Err(why) => {
                    app.status.set(why.clone());
                    if enter {
                        e.error = Some(why);
                        e.fresh = true;
                        app.keys.cc.entry = Some(e);
                    }
                }
            }
        }
    }
    pressed_away
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The parse rule in numbers. Negative control: drop `.round()` in the semitone branch (1 st at
    /// a range of 12 then stores 682, not the nearest 683).
    #[test]
    fn typed_values_store_the_nearest_value_the_kind_holds_or_say_why_not() {
        let bend = CtrlKind::PitchBend;
        assert_eq!(parse("4097", bend, None), Ok(4097));
        assert_eq!(parse(" -8192 ", bend, None), Ok(-8192));
        assert_eq!(parse("\u{2212}1", bend, None), Ok(-1));
        assert_eq!(parse("+8191", bend, None), Ok(8191));
        assert!(parse("8192", bend, None).unwrap_err().contains("-8192..8191"));
        assert_eq!(parse("1 st", bend, Some(12.0)), Ok(683), "8192 / 12 = 682.67: the nearest is 683");
        assert_eq!(parse("1.5st", bend, Some(2.0)), Ok(6144));
        assert_eq!(parse("1,5 st", bend, Some(2.0)), Ok(6144), "a decimal comma");
        assert_eq!(parse("-12,5%", bend, None), Ok(-1024));
        assert_eq!(parse("-2 st", bend, Some(2.0)), Ok(-8192));
        assert_eq!(parse("+2 ST", bend, Some(2.0)), Ok(8191), "the top of the range is 8191");
        assert_eq!(parse("0.01 st", bend, Some(24.0)), Ok(3), "8192 * 0.01 / 24 = 3.41");
        assert!(parse("3 st", bend, Some(2.0)).is_err());
        assert!(parse("1 st", bend, None).unwrap_err().contains("Bend Range"));
        assert_eq!(parse("50%", bend, None), Ok(4096), "8191 / 2 = 4095.5 rounds away from zero");
        assert_eq!(parse("-25%", bend, None), Ok(-2048));
        assert_eq!(parse("100%", bend, None), Ok(8191));
        assert!(parse("101%", bend, None).is_err());
        assert!(parse("1.5", bend, None).unwrap_err().contains("semitones"));
        let cc = CtrlKind::Cc(1);
        assert_eq!(parse("127", cc, None), Ok(127));
        assert_eq!(parse("0", cc, None), Ok(0));
        assert!(parse("128", cc, None).unwrap_err().contains("0..127"));
        assert!(parse("-1", cc, None).is_err());
        assert!(parse("50%", cc, None).is_err());
        assert!(parse("1 st", cc, Some(2.0)).is_err());
        assert!(parse("abc", cc, None).is_err());
    }
}
