//! The switchable controller lane (#29) and its pitch bend kind (#676). Edits commit only on
//! release, one undo step per gesture.
//!
//! A control change runs 0..127 from the lane's floor. Pitch bend is drawn around a center line
//! (no bend) at its full 14-bit range, -8192..8191. A stored value is never changed by looking at
//! it, pressing it or moving it in time: a vertical drag changes it by the distance moved (never by
//! re-reading the pointer's position), and only a drag that crosses the center line or comes into
//! [`CENTER_SNAP`] of it from outside snaps it to no bend. Alt draws, drags and ramps without the
//! center snap; a double-click on a point types its exact value ([`super::cc_entry`]).
use super::*;
use transit_midi::{CtrlEvent, CtrlKind};

/// A bend dragged across the center line, or into this many points of it from farther out, snaps
/// to no bend. A value already inside the band is never snapped for being small: a nudge keeps it.
pub const CENTER_SNAP: f32 = 3.0;

/// A new bend drawn within this many points of the center line is no bend: the press lands on the
/// center line itself (it is drawn one point thick). The lane holds about 372 values per point
/// (16383 over its 44 points of travel), so the band is about ±186 and the smallest bend drawn
/// without Alt is 187: 0.05 semitone at a Bend Range of 2, 0.27 at 12 and 0.55 at 24 (a semitone
/// at 12 is 683, at 24 it is 341).
pub const DRAW_SNAP: f32 = 0.5;

/// A drag that moves a point less than this many points up or down keeps its value exactly, and
/// one that moves it less than this sideways keeps its tick. Past it, the dominant axis decides
/// ([`AXIS_RATIO`]).
pub const VERTICAL_HOLD: f32 = 1.0;

/// A drag whose travel on one axis is more than this many times its travel on the other is a move
/// along that axis alone: a drag in time keeps the value to the bit whatever the hand's wobble (at
/// 150% display scaling one pixel is 0.67 point), and a value nudge keeps the tick to the bit.
pub const AXIS_RATIO: f32 = 3.0;

/// What a point drag keeps exactly, by [`drag_axis_rule`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DragKeeps {
    /// The point's stored value (a drag in time).
    pub value: bool,
    /// The point's stored tick (a value drag).
    pub tick: bool,
}

/// The lane's drag-axis rule, for every lane kind (#676), in one place: a drag `press` → `pos` that
/// moves less than [`VERTICAL_HOLD`] up or down, or more than [`AXIS_RATIO`] times as far sideways,
/// keeps the value to the bit; one that moves less than `VERTICAL_HOLD` sideways, or more than
/// `AXIS_RATIO` times as far up or down, keeps the tick to the bit; between the two both move.
pub fn drag_axis_rule(press: Pos2, pos: Pos2) -> DragKeeps {
    let (dx, dy) = ((pos.x - press.x).abs(), (pos.y - press.y).abs());
    DragKeeps { value: dy < VERTICAL_HOLD || dy * AXIS_RATIO < dx, tick: dx < VERTICAL_HOLD || dx * AXIS_RATIO < dy }
}

/// What the lane under the piano roll shows (#676): note velocities, or one kind of controller
/// data on the lane's channel. `Ctrl` admits every kind a clip holds, so aftertouch and program
/// change lanes need no new type.
#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize)]
pub enum LaneKind {
    #[default]
    Velocity,
    Ctrl(CtrlKind),
}

impl LaneKind {
    /// The controller kind the lane shows, if it shows one.
    pub fn ctrl(self) -> Option<CtrlKind> {
        match self {
            LaneKind::Velocity => None,
            LaneKind::Ctrl(kind) => Some(kind),
        }
    }

    /// The short name on the selector's face (it is the key column's width).
    fn face(self) -> String {
        match self {
            LaneKind::Velocity => "Velocity".to_owned(),
            LaneKind::Ctrl(CtrlKind::Cc(64)) => "Sustain".to_owned(),
            LaneKind::Ctrl(CtrlKind::Cc(n)) => format!("CC {n}"),
            LaneKind::Ctrl(CtrlKind::PitchBend) => "Bend".to_owned(),
            LaneKind::Ctrl(kind) => kind_label(kind).to_owned(),
        }
    }
}

/// Whether the lane can show this kind in this build (aftertouch and program change follow later).
fn shows(kind: CtrlKind) -> bool {
    matches!(kind, CtrlKind::Cc(_) | CtrlKind::PitchBend)
}

/// A kind's name in menus and the "also in this clip" list.
pub fn kind_label(kind: CtrlKind) -> &'static str {
    match kind {
        CtrlKind::Cc(1) => "Mod wheel",
        CtrlKind::Cc(11) => "Expression",
        CtrlKind::Cc(64) => "Sustain",
        CtrlKind::Cc(_) => "Control change",
        CtrlKind::PitchBend => "Pitch bend",
        CtrlKind::ChannelPressure => "Channel aftertouch",
        CtrlKind::PolyPressure(_) => "Poly aftertouch",
        CtrlKind::Program => "Program change",
    }
}

#[derive(Debug, Clone, Copy)]
enum Drag {
    /// Moving point `index` of `clip`, pressed at `press`.
    Point { clip: ClipId, index: usize, old: CtrlEvent, press: Pos2 },
    /// Shift-drawing a straight ramp from `press`.
    Ramp { clip: ClipId, press: Pos2 },
}

#[derive(Debug, Default)]
pub struct State {
    pub kind: LaneKind,
    pub channel: u8,
    drag: Option<Drag>,
    /// A point's value being typed ([`super::cc_entry`]).
    pub entry: Option<super::cc_entry::Entry>,
    /// The press that ended the value field is still down: the lane does not act on it.
    swallow: bool,
}

impl State {
    pub(super) fn cancel(&mut self) {
        self.drag = None;
    }
}

/// How far from a point's center a press still takes the point.
pub const GRAB: f32 = 7.0;

/// Half the side of the press area a point keeps over the key column's fields and the chip: its
/// drawn dot (3.5 radius) and half a point.
pub const DOT: f32 = 4.0;

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Layout {
    pub selector: R4,
    pub channel: R4,
    /// The menu's rows: the kinds the clip holds first (#676), then the fixed ones.
    pub choices: Vec<(LaneKind, R4)>,
    /// How many of `choices` are kinds the clip holds.
    pub held_choices: usize,
    pub kind: LaneKind,
    /// Each point drawn: its sequence index (what `midi.cc_edit` addresses) and its handle.
    pub points: Vec<(usize, R4)>,
    pub sustain: Vec<R4>,
    /// The pitch bend lane's center line (no bend), as a y.
    pub center: Option<f32>,
    /// The bend under the pointer or being dragged, as the lane prints it.
    pub readout: Option<String>,
    /// Whether the value being dragged or drawn snapped to no bend.
    pub snapped: bool,
    /// Points whose grab reaches past the lane's plot (the key column at tick 0) or under the
    /// "also in this clip" chip: each takes its own presses, above both (sequence indices).
    pub over: Vec<usize>,
    /// The value field, while one is open.
    pub entry: super::cc_entry::Layout,
    /// The semitones each way of the track's instrument when it reports a Bend Range.
    pub bend_range: Option<f32>,
}

/// The kinds the lane can show that `ctrls` hold, in a stable order, with their event count over
/// every channel.
fn held(ctrls: &[CtrlEvent]) -> Vec<(CtrlKind, usize)> {
    let mut out: Vec<(CtrlKind, usize)> = Vec::new();
    for c in ctrls.iter().filter(|c| shows(c.kind)) {
        match out.iter_mut().find(|(k, _)| *k == c.kind) {
            Some((_, n)) => *n += 1,
            None => out.push((c.kind, 1)),
        }
    }
    out.sort_by_key(|(k, _)| match k {
        CtrlKind::PitchBend => 0,
        CtrlKind::Cc(n) => 1 + u16::from(*n),
        _ => u16::MAX,
    });
    out
}

/// Shows `kind`, on the first channel holding it when the lane's channel holds none of it.
pub(super) fn choose(app: &mut StudioApp, kind: LaneKind, ctrls: &[CtrlEvent]) {
    app.keys.cc.kind = kind;
    if let Some(k) = kind.ctrl()
        && !ctrls.iter().any(|c| c.kind == k && c.channel == app.keys.cc.channel)
        && let Some(first) = ctrls.iter().find(|c| c.kind == k)
    {
        app.keys.cc.channel = first.channel;
    }
}

pub(super) fn selector(app: &mut StudioApp, ui: &mut Ui, rect: Rect, ctrls: &[CtrlEvent], layout: &mut Layout) {
    let current = app.keys.cc.kind;
    let button = Rect::from_min_size(rect.min, vec2(rect.width(), 24.0));
    let resp = ui.put(button, egui::Button::new(current.face()).small());
    layout.selector = r4(resp.rect);
    let holds = held(ctrls);
    layout.held_choices = holds.len();
    crate::chrome_pick::dropdown(&resp).show(|ui| {
        if crate::chrome_pick::choice_label(ui, current == LaneKind::Velocity, "Velocity").clicked() {
            app.keys.cc.kind = LaneKind::Velocity;
            ui.close();
        }
        let row = |ui: &mut Ui, app: &mut StudioApp, kind: LaneKind, text: String, layout: &mut Layout| {
            let choice = crate::chrome_pick::choice_label(ui, current == kind, text);
            layout.choices.push((kind, r4(choice.rect)));
            if choice.clicked() {
                choose(app, kind, ctrls);
                ui.close();
            }
        };
        if !holds.is_empty() {
            ui.separator();
            crate::chrome::menu_note(ui, "In this clip");
            for (kind, count) in &holds {
                let name = match kind {
                    CtrlKind::Cc(n @ (1 | 11 | 64)) => format!("{} (CC {n})", kind_label(*kind)),
                    CtrlKind::Cc(n) => format!("CC {n}"),
                    _ => kind_label(*kind).to_owned(),
                };
                row(ui, app, LaneKind::Ctrl(*kind), format!("{name} · {count}"), layout);
            }
            ui.separator();
        }
        for (kind, label) in
            [(CtrlKind::PitchBend, "Pitch bend"), (CtrlKind::Cc(64), "Sustain"), (CtrlKind::Cc(1), "Mod wheel"), (CtrlKind::Cc(11), "Expression")]
        {
            if !holds.iter().any(|(k, _)| *k == kind) {
                row(ui, app, LaneKind::Ctrl(kind), label.to_owned(), layout);
            }
        }
        ui.horizontal(|ui| {
            ui.label("CC");
            let mut n = match current {
                LaneKind::Ctrl(CtrlKind::Cc(n)) => n,
                _ => 64,
            };
            if crate::chrome::field(ui, |ui| ui.add(egui::DragValue::new(&mut n).range(0..=127))).changed() {
                app.keys.cc.kind = LaneKind::Ctrl(CtrlKind::Cc(n));
            }
        });
    });
    if app.keys.cc.kind != LaneKind::Velocity {
        let r = Rect::from_min_size(pos2(rect.min.x, rect.min.y + 25.0), vec2(rect.width(), 24.0));
        let mut channel = app.keys.cc.channel.saturating_add(1).clamp(1, 16);
        let response = crate::chrome::field(ui, |ui| ui.put(r, egui::DragValue::new(&mut channel).range(1..=16).prefix("Ch ")));
        layout.channel = r4(response.rect);
        if app.keys.cc.channel != channel - 1 {
            app.keys.cc.drag = None;
        }
        app.keys.cc.channel = channel - 1;
    }
    if current != app.keys.cc.kind {
        app.keys.cc.drag = None;
        app.keys.cc.entry = None;
    }
    layout.kind = app.keys.cc.kind;
}

/// The lowest and highest value of `kind`.
fn bounds(kind: CtrlKind) -> (i32, i32) {
    let r = kind.values();
    (*r.start(), *r.end())
}

/// The y of `value` in the lane: the floor (4 in from the bottom) is the kind's lowest value, the
/// top (4 in) its highest. A control change maps exactly as the controller lane always has.
pub fn y_of(rect: Rect, kind: CtrlKind, value: i32) -> f32 {
    let (lo, hi) = bounds(kind);
    rect.max.y - 4.0 - (rect.height() - 8.0) * (value.clamp(lo, hi) - lo) as f32 / (hi - lo) as f32
}

/// The value at `y`, rounded and held to the kind's range.
fn value_at(rect: Rect, kind: CtrlKind, y: f32) -> i32 {
    let (lo, hi) = bounds(kind);
    (lo as f32 + (rect.max.y - 4.0 - y) / (rect.height() - 8.0).max(1.0) * (hi - lo) as f32).round().clamp(lo as f32, hi as f32) as i32
}

/// Whether a bend's y is within `band` points of the center line.
fn within(rect: Rect, kind: CtrlKind, value: i32, band: f32) -> bool {
    kind == CtrlKind::PitchBend && (y_of(rect, kind, value) - y_of(rect, kind, 0)).abs() <= band
}

/// A value the lane computed, and whether the center snap made it no bend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    pub value: i32,
    pub snapped: bool,
}

impl Placed {
    fn kept(value: i32) -> Self {
        Self { value, snapped: false }
    }
}

/// The value a new point gets from a press at `y`: a bend on the center line ([`DRAW_SNAP`]) is no
/// bend unless `free` (Alt).
fn drawn(rect: Rect, kind: CtrlKind, y: f32, free: bool) -> Placed {
    let value = value_at(rect, kind, y);
    if !free && value != 0 && within(rect, kind, value, DRAW_SNAP) { Placed { value: 0, snapped: true } } else { Placed::kept(value) }
}

/// The value point `old` gets from a drag `press` → `pos`: it moves by the distance dragged, and a
/// drag that keeps the value by [`drag_axis_rule`] keeps every bit. A bend snaps to no bend only when the drag
/// crosses the center line or comes into [`CENTER_SNAP`] from outside it, never for being small,
/// and never when `free` (Alt).
fn dragged(rect: Rect, kind: CtrlKind, old: i32, press: Pos2, pos: Pos2, free: bool) -> Placed {
    if drag_axis_rule(press, pos).value {
        return Placed::kept(old);
    }
    let dy = press.y - pos.y;
    let (lo, hi) = bounds(kind);
    let new = (old as f32 + dy / (rect.height() - 8.0).max(1.0) * (hi - lo) as f32).round().clamp(lo as f32, hi as f32) as i32;
    let crossed = (old > 0 && new < 0) || (old < 0 && new > 0);
    let band = |v: i32| within(rect, kind, v, CENTER_SNAP);
    if !free && new != 0 && band(new) && (crossed || !band(old)) { Placed { value: 0, snapped: true } } else { Placed::kept(new) }
}

fn at(map: &Map, rect: Rect, point: CtrlEvent) -> Pos2 {
    pos2(map.x(point.tick), y_of(rect, point.kind, point.value))
}

/// The semitones each way of the track's built-in instrument, when it has a Bend Range.
pub fn bend_range(s: &transit_model::Session, track: TrackId) -> Option<f32> {
    let insert = s.track(track)?.instrument.as_ref()?;
    let info = transit_dsp::plugin_info(&insert.plugin)?.params.iter().find(|p| p.id == "bend_range" && p.unit == transit_dsp::Unit::Semitones)?;
    Some(insert.params.get("bend_range").copied().unwrap_or(info.default))
}

/// A bend as the lane prints it: semitones as the instrument plays them (`value / 8192 × range`)
/// when it reports a Bend Range, else a signed percentage of full travel each way (+100% at 8191,
/// −100% at −8192); the raw 14-bit value after it.
pub fn bend_text(value: i32, range: Option<f32>) -> String {
    let amount = match range {
        Some(_) if value == 0 => "0.00 st".to_owned(),
        Some(r) => format!("{:+.2} st", value as f32 / 8192.0 * r),
        None if value == 0 => "0.0%".to_owned(),
        None => format!("{:+.1}%", value as f32 / if value < 0 { 8192.0 } else { 8191.0 } * 100.0),
    };
    format!("{} · {}", crate::fine::minus(amount), crate::fine::minus(value.to_string()))
}

/// `kind`'s parameters for the controller commands.
pub(super) fn kind_params(kind: CtrlKind, mut p: Value) -> Value {
    p["kind"] = json!(kind.name());
    match kind {
        CtrlKind::Cc(n) => p["controller"] = json!(n),
        CtrlKind::PolyPressure(key) => p["key"] = json!(key),
        _ => {}
    }
    p
}

/// The tick under `x`, on the grid when it snaps, inside the clip's edited span.
fn tick_at(map: &Map, cv: &ClipView, x: f32) -> i64 {
    map.round(map.tick(x)).clamp(0, cv.len.saturating_sub(1).max(0))
}

/// The controller lane, and the "also in this clip" chip over it (registered between the lane and
/// the points it covers, so a point under the chip stays reachable).
pub(super) fn lane(app: &mut StudioApp, ui: &mut Ui, map: &Map, rect: Rect, cv: &ClipView, layout: &mut Layout, also: &mut super::also::Layout) {
    let (Some(kind), Some(clip)) = (app.keys.cc.kind.ctrl().filter(|k| shows(*k)), app.keys.clip) else {
        super::also::chip(app, ui, rect, cv, also);
        return;
    };
    let channel = app.keys.cc.channel;
    let bend = kind == CtrlKind::PitchBend;
    // Each shown point with its sequence index, the index `midi.cc_edit` and `midi.cc_delete` address.
    let points: Vec<_> = cv.ctrl_src.iter().copied().zip(cv.ctrls.iter().copied()).filter(|(_, c)| c.kind == kind && c.channel == channel).collect();
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 0.0, TOKENS.panel);
    let range = if bend { bend_range(app.engine.session(), cv.track) } else { None };
    if bend {
        let center = y_of(rect, kind, 0);
        layout.center = Some(center);
        layout.bend_range = range;
        // Each bend holds until the next one (the last until the clip's end): a filled step from the center.
        for (i, (_, c)) in points.iter().enumerate() {
            let end = points.get(i + 1).map_or(cv.len, |(_, next)| next.tick).max(c.tick);
            let (x0, x1, y) = (map.x(c.tick), map.x(end), y_of(rect, kind, c.value));
            painter.rect_filled(Rect::from_two_pos(pos2(x0, center), pos2(x1, y)), 0.0, TOKENS.accent.gamma_multiply(0.18));
            painter.line_segment([pos2(x0, y), pos2(x1, y)], Stroke::new(1.0, TOKENS.accent));
            if let Some((_, next)) = points.get(i + 1) {
                painter.line_segment([pos2(x1, y), pos2(x1, y_of(rect, kind, next.value))], Stroke::new(1.0, TOKENS.accent));
            }
        }
        painter.line_segment([pos2(rect.min.x, center), pos2(rect.max.x, center)], Stroke::new(1.0, TOKENS.grid_bar));
    }
    let mut last = None;
    for (index, c) in &points {
        if !bend && let Some(prev) = last {
            let a = at(map, rect, prev);
            let b = at(map, rect, *c);
            painter.line_segment([a, pos2(b.x, a.y)], Stroke::new(1.0, TOKENS.text_dim));
        }
        last = Some(*c);
        let pos = at(map, rect, *c);
        let hit = Rect::from_center_size(pos, vec2(10.0, 10.0));
        if rect.intersects(hit) {
            painter.circle_filled(pos, 3.5, TOKENS.accent);
            layout.points.push((*index, r4(hit)));
        }
    }
    if kind == CtrlKind::Cc(64) {
        for (i, (_, point)) in points.iter().enumerate() {
            if point.value < 64 {
                continue;
            }
            let end = points.get(i + 1).map_or(cv.len, |(_, next)| next.tick).min(cv.len);
            if end <= point.tick {
                continue;
            }
            let region = Rect::from_min_max(pos2(map.x(point.tick.max(0)), rect.min.y), pos2(map.x(end), rect.max.y)).intersect(rect);
            if region.is_positive() {
                painter.rect_filled(region, 0.0, TOKENS.accent.gamma_multiply(0.18));
                layout.sustain.push(r4(region));
            }
        }
    }
    let near = |pos: Pos2| points.iter().rev().find(|(_, c)| at(map, rect, *c).distance(pos) <= GRAB).copied();
    let mut resp = ui.interact(rect, ui.id().with("keys_cc"), Sense::click_and_drag());
    super::also::chip(app, ui, rect, cv, also);
    // A point whose grab reaches past the plot's left edge (a bend reset at tick 0 lies on it, half
    // its grab over the key column's fields) or under the chip takes presses on its drawn dot
    // ([`DOT`]) above both; everywhere else the selector, the channel field and the chip keep
    // their own presses.
    let chip = also.chip.map(|r| Rect::from_min_max(pos2(r[0], r[1]), pos2(r[2], r[3])));
    for (index, c) in &points {
        let pos = at(map, rect, *c);
        let grab = Rect::from_center_size(pos, vec2(2.0 * GRAB, 2.0 * GRAB));
        let dot = Rect::from_center_size(pos, vec2(2.0 * DOT, 2.0 * DOT));
        let under_chip = chip.is_some_and(|r| r.intersects(dot));
        if !rect.intersects(grab) || !(grab.min.x < rect.min.x || under_chip) {
            continue;
        }
        resp = resp.union(ui.interact(dot, ui.id().with(("keys_cc_point", *index)), Sense::click_and_drag()));
        layout.over.push(*index);
        if under_chip {
            ui.painter().with_clip_rect(rect).circle_filled(pos, 3.5, TOKENS.accent);
        }
    }
    let with = |p: Value| kind_params(kind, p);
    // Alt draws, drags and ramps without the center snap (Alt frees the snap in the piano roll).
    let free = ui.input(|i| i.modifiers.alt);
    // The value field commits before the lane acts on this frame's press (and is drawn above the
    // lane): a press away from it only commits it.
    if super::cc_entry::field(app, ui, map, rect, kind, range, &mut layout.entry) {
        app.keys.cc.drag = None;
        app.keys.cc.swallow = true;
    }
    // The press that committed the field is spent: the lane ignores it until every button is up.
    if app.keys.cc.swallow {
        if !ui.input(|i| i.pointer.any_down()) {
            app.keys.cc.swallow = false;
        }
        return;
    }
    if resp.secondary_clicked()
        && let Some(pos) = resp.interact_pointer_pos()
        && let Some((index, _)) = near(pos)
    {
        let _ = app.run("midi.cc_delete", with(json!({"clip": clip.0, "index": index})));
    }
    if resp.double_clicked()
        && let Some(pos) = resp.interact_pointer_pos()
        && let Some((index, old)) = near(pos)
    {
        app.keys.cc.entry = Some(super::cc_entry::Entry::open(clip, index, old));
    }
    if resp.drag_started()
        && let Some(press) = ui.input(|i| i.pointer.press_origin())
    {
        app.keys.cc.drag = match near(press) {
            Some((index, old)) => Some(Drag::Point { clip, index, old, press }),
            None if rect.contains(press) && ui.input(|i| i.modifiers.shift) => Some(Drag::Ramp { clip, press }),
            None => None,
        };
    }
    let mut shown: Option<Placed> = None;
    if resp.dragged()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        match app.keys.cc.drag {
            Some(Drag::Point { old, press, .. }) => {
                let placed = dragged(rect, kind, old.value, press, pos, free);
                let tick = if drag_axis_rule(press, pos).tick { old.tick } else { tick_at(map, cv, pos.x) };
                let preview = CtrlEvent { tick, channel, kind, value: placed.value };
                painter.circle_stroke(at(map, rect, preview), 5.0, Stroke::new(2.0, TOKENS.accent));
                shown = Some(placed);
            }
            Some(Drag::Ramp { press, .. }) => {
                let a = pos2(map.x(tick_at(map, cv, press.x)), y_of(rect, kind, drawn(rect, kind, press.y, free).value));
                let placed = drawn(rect, kind, pos.y, free);
                painter.line_segment([a, pos2(map.x(tick_at(map, cv, pos.x)), y_of(rect, kind, placed.value))], Stroke::new(2.0, TOKENS.accent));
                shown = Some(placed);
            }
            None => {
                let placed = drawn(rect, kind, pos.y, free);
                painter.circle_stroke(pos2(map.x(tick_at(map, cv, pos.x)), y_of(rect, kind, placed.value)), 5.0, Stroke::new(2.0, TOKENS.accent));
                shown = Some(placed);
            }
        }
    } else if let Some(pos) = resp.hover_pos() {
        shown = Some(near(pos).map_or_else(|| drawn(rect, kind, pos.y, free), |(_, c)| Placed::kept(c.value)));
    }
    if (resp.clicked() || resp.drag_stopped())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let tick = tick_at(map, cv, pos.x);
        match app.keys.cc.drag.take() {
            // A clip switch or external edit during a drag must never edit a different point.
            Some(Drag::Point { clip: drag_clip, index, old, press }) => {
                let value = dragged(rect, kind, old.value, press, pos, free).value;
                let tick = if drag_axis_rule(press, pos).tick { old.tick } else { tick };
                if drag_clip == clip && cv.ctrl_at(index) == Some(&old) && (tick != old.tick || value != old.value) {
                    let _ = app.run("midi.cc_edit", with(json!({"clip": clip.0, "index": index, "tick": tick, "value": value})));
                }
            }
            Some(Drag::Ramp { clip: drag_clip, press }) => {
                let (mut a, mut b) =
                    ((tick_at(map, cv, press.x), drawn(rect, kind, press.y, free).value), (tick, drawn(rect, kind, pos.y, free).value));
                if a.0 > b.0 {
                    std::mem::swap(&mut a, &mut b);
                }
                let mut step = map.step.max(1);
                while (b.0 - a.0 - 1) / step + 2 > 4096 {
                    step *= 2;
                }
                if drag_clip == clip && b.0 > a.0 {
                    let p = json!({"clip": clip.0, "channel": channel, "from_tick": a.0, "to_tick": b.0, "from_value": a.1, "to_value": b.1, "step": step});
                    let _ = app.run("midi.cc_ramp", with(p));
                }
            }
            None if near(pos).is_none() && rect.contains(pos) && cv.len > 0 => {
                let value = drawn(rect, kind, pos.y, free).value;
                let _ = app.run("midi.cc_add", with(json!({"clip": clip.0, "tick": tick, "channel": channel, "value": value})));
            }
            None => {}
        }
    }
    if resp.drag_stopped() {
        app.keys.cc.cancel();
    }
    if bend && let Some(placed) = shown {
        let mut text = bend_text(placed.value, range);
        if placed.snapped {
            text.push_str(" · snapped to center");
        }
        painter.text(pos2(rect.min.x + 6.0, rect.min.y + 3.0), Align2::LEFT_TOP, &text, FontId::monospace(10.0), TOKENS.text_dim);
        layout.readout = Some(text);
        layout.snapped = placed.snapped;
    }
    resp.on_hover_text(if bend {
        "Click or drag empty space to draw a bend; Shift-drag draws a ramp; Alt draws or drags without the center snap. Drag a point to move it (dragged across or onto the center line it snaps to no bend); double-click a point to type its value (raw, semitones or percent); right-click a point to delete."
    } else {
        "Click or drag empty space to draw a CC point; Shift-drag draws a ramp. Drag a point to move it; double-click a point to type its value; right-click a point to delete. Values 64–127 hold sustain."
    });
}

/// The velocity lane's ramp: Shift-drag across empty space draws a straight line, and every note
/// whose stem lies between its ends takes the line's velocity at its stem (one undo step), as a
/// ramp in a controller lane replaces the points under it. A press on a stem still drags that
/// note's velocity. Returns whether the gesture is the ramp's.
pub(super) fn velocity_ramp(app: &mut StudioApp, ui: &Ui, vel: Rect, all: &Composite, layout: &KeysLayout, resp: &egui::Response) -> bool {
    let Some(clip) = app.keys.clip else { return false };
    let shown = |x: f32| layout.notes.iter().filter(|n| n.dimmed != Some(true)).any(|n| (n.vel_rect[0] + 1.5 - x).abs() <= 6.0);
    if resp.drag_started()
        && let Some(press) = ui.input(|i| i.pointer.press_origin())
        && ui.input(|i| i.modifiers.shift)
        && !shown(press.x)
    {
        app.keys.cc.drag = Some(Drag::Ramp { clip, press });
    }
    let Some(Drag::Ramp { clip: drag_clip, press }) = app.keys.cc.drag else { return false };
    let velocity = |y: f32| ((vel.max.y - y) / (vel.height() - 6.0) * 127.0).round().clamp(1.0, 127.0);
    if resp.dragged()
        && let Some(pos) = resp.interact_pointer_pos()
    {
        ui.painter().with_clip_rect(vel).line_segment([press, pos], Stroke::new(2.0, TOKENS.accent));
    }
    if resp.drag_stopped() {
        app.keys.cc.drag = None;
        let Some(pos) = resp.interact_pointer_pos() else { return true };
        let (a, b) = if press.x <= pos.x { (press, pos) } else { (pos, press) };
        if drag_clip != clip || b.x <= a.x {
            return true;
        }
        let pairs: Vec<(Note, Note)> = layout
            .notes
            .iter()
            .filter(|n| n.dimmed != Some(true))
            .filter_map(|n| {
                let x = n.vel_rect[0] + 1.5;
                let old = *all.notes.get(n.index)?;
                (a.x..=b.x).contains(&x).then(|| (old, Note { velocity: velocity(a.y + (b.y - a.y) * (x - a.x) / (b.x - a.x)) as u8, ..old }))
            })
            .collect();
        if !pairs.is_empty()
            && let Ok(sel) = app.keys_edit(&pairs)
        {
            app.keys.selection = sel;
        }
    }
    true
}

#[cfg(test)]
#[path = "cc_tests.rs"]
mod tests;
