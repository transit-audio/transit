//! The transport's tempo and meter fields. The tempo drags (a third of a BPM per point, Ctrl 0.1,
//! Shift 0.01), the wheel nudges it by 1 BPM (Ctrl 0.1, Shift 0.01), double-click types it; the meter opens a small
//! popup. Both edit the event in effect at the playhead with `event.tempo` / `event.meter`, so a
//! session with one tempo edits that one and a later change edits that change. A whole drag or
//! wheel gesture is one undo step; a value that does not change touches nothing.

use crate::StudioApp;
use crate::icons::Icon;
use crate::theme::{RADIUS, TOKENS};
use egui::{Align2, Rect, Sense, Ui, pos2, vec2};
use serde_json::json;

pub const BPM_MIN: f64 = 20.0;
pub const BPM_MAX: f64 = 999.0;
/// Pointer travel for one BPM.
pub const PT_PER_BPM: f32 = 3.0;
pub const WHEEL_BPM: f64 = 1.0;
pub const WHEEL_BPM_TENTH: f64 = 0.1;
pub const WHEEL_BPM_FINE: f64 = 0.01;
pub const DENOMINATORS: [u32; 4] = [2, 4, 8, 16];
pub const NUMERATOR_MAX: u32 = 32;

#[derive(Debug, Clone)]
pub struct Edit {
    pub text: String,
    /// The text the field opened with: committed as it is, it writes nothing (#778).
    opened: String,
    /// The exact tempo when the field opened on the rounded one (it did not fit): the tooltip.
    pub exact: Option<String>,
    /// The tempo event it edits: the one in effect when the field opened.
    tick: i64,
    fresh: bool,
}

#[derive(Debug, Clone, Copy)]
struct Drag {
    tick: i64,
    raw: f64,
    /// The tempo and the undo length when the gesture began.
    start: f64,
    undo_len: usize,
}

#[derive(Debug, Clone, Copy)]
struct Wheel {
    tick: i64,
    rect: Rect,
    last: f64,
}

/// The meter popup: the draft is its text ("3/4").
#[derive(Debug, Clone)]
pub struct MeterPopup {
    pub text: String,
    /// The meter event it edits: the one in effect when the popup opened.
    tick: i64,
    fresh: bool,
}

#[derive(Debug, Default)]
pub struct TempoUi {
    pub edit: Option<Edit>,
    pub meter: Option<MeterPopup>,
    drag: Option<Drag>,
    wheel: Option<Wheel>,
    serial: u64,
    /// Escape and Enter this frame, taken before any other handler sees them ([`keys`]).
    keys: (bool, bool),
}

/// The tempo event in effect at the playhead.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Governing {
    pub tick: i64,
    pub bpm: f64,
    pub bar: i64,
}

pub fn governing_tempo(app: &StudioApp) -> Governing {
    let s = app.engine.session();
    // Under the drawn playhead (ADR 0072 section 3).
    let tick = s.tempo.samples_to_ticks(app.heard_position().max(0), s.sample_rate);
    let ev = s.tempo.tempos().iter().rev().find(|e| e.tick <= tick).or(s.tempo.tempos().first()).copied();
    let (t, bpm) = ev.map_or((0, 120.0), |e| (e.tick, e.bpm));
    Governing { tick: t, bpm, bar: s.tempo.bar_beat_at_tick(t).bar }
}

/// The meter event in effect at the playhead: (tick, numerator, denominator).
pub fn governing_meter(app: &StudioApp) -> (i64, u32, u32) {
    let s = app.engine.session();
    // Under the drawn playhead (ADR 0072 section 3).
    let tick = s.tempo.samples_to_ticks(app.heard_position().max(0), s.sample_rate);
    let m = s.tempo.meter_at_tick(tick);
    (m.tick, m.numerator, m.denominator)
}

/// A typed tempo: "90", "93.5", "120 BPM"; clamped to 20..999 and rounded to two decimals.
pub fn parse_bpm(text: &str) -> Option<f64> {
    let lower = text.trim().to_ascii_lowercase();
    let t = lower.strip_suffix("bpm").unwrap_or(&lower).trim();
    let v: f64 = t.parse().ok()?;
    v.is_finite().then(|| round2(v.clamp(BPM_MIN, BPM_MAX)))
}

/// A typed meter: "3/4", "7/8".
pub fn parse_meter(text: &str) -> Option<(u32, u32)> {
    let (n, d) = text.trim().split_once('/')?;
    let (n, d): (u32, u32) = (n.trim().parse().ok()?, d.trim().parse().ok()?);
    ((1..=NUMERATOR_MAX).contains(&n) && DENOMINATORS.contains(&d)).then_some((n, d))
}

/// What the tempo field opens with: the stored tempo written exactly, with at least two decimals
/// (`120.00`, `93.456` where the display rounds to `93.46`) (#778).
pub fn edit_text_bpm(bpm: f64) -> String {
    // `f64`'s `Display` is the shortest text that reads back to the same bits.
    let t = format!("{bpm}");
    if t.split_once('.').is_some_and(|(_, d)| d.len() > 2) { t } else { format!("{bpm:.2}") }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// The step of a tempo gesture for the modifiers held: Shift 0.01 (it wins over Ctrl), Ctrl (Cmd
/// on macOS) 0.1, none 1 BPM.
fn bpm_step(shift: bool, tenths: bool) -> f64 {
    if shift {
        WHEEL_BPM_FINE
    } else if tenths {
        WHEEL_BPM_TENTH
    } else {
        WHEEL_BPM
    }
}

impl StudioApp {
    /// Sample position of a tempo-map tick (the engine's `at`).
    fn tick_at(&self, tick: i64) -> i64 {
        if tick == 0 {
            return 0;
        }
        let s = self.engine.session();
        s.tempo.tick_to_samples(tick, s.sample_rate)
    }

    /// Set the tempo of the event at `tick` to `bpm`. `key` joins a gesture's undo step; without
    /// one the change is a step of its own. Returns whether anything changed.
    pub fn set_tempo_at(&mut self, tick: i64, bpm: f64, key: Option<&str>) -> bool {
        let bpm = round2(bpm.clamp(BPM_MIN, BPM_MAX));
        let cur = self.engine.session().tempo.tempo_at_tick(tick);
        if (bpm - cur).abs() < 0.005 {
            return false;
        }
        let params = json!({"bpm": bpm, "at": self.tick_at(tick)});
        let result = match key {
            Some(k) => self.execute_ui_merged("event.tempo", &params, k),
            None => {
                self.engine.end_merge();
                self.tempo_ui.serial += 1;
                let k = format!("tempo:set:{}", self.tempo_ui.serial);
                let result = self.execute_ui_merged("event.tempo", &params, &k);
                self.engine.end_merge();
                result
            }
        };
        match &result {
            // Tempo is held while recording or rendering (ADR 0066 rule 1.10): the engine's text,
            // said once per gesture, not once per wheel or drag step.
            Err(transit_engine::EngineError::TempoLocked { again, lock }) => {
                if !again {
                    self.status.set(lock.text());
                }
            }
            // A refused change (a clip or loop the new tempo would squeeze away) says why.
            Err(e) => self.status.set(format!("Tempo not changed: {e}")),
            Ok(_) => {}
        }
        result.is_ok()
    }

    /// Set the meter of the event at `tick`, as one undo step.
    pub fn set_meter_at(&mut self, tick: i64, num: u32, den: u32) -> bool {
        let m = self.engine.session().tempo.meter_at_tick(tick);
        if (m.numerator, m.denominator) == (num, den) {
            return false;
        }
        let params = json!({"numerator": num, "denominator": den, "at": self.tick_at(tick)});
        self.engine.end_merge();
        let ok = self.execute_ui("event.meter", &params).is_ok();
        self.engine.end_merge();
        ok
    }

    /// Ends a tempo wheel gesture when the pointer leaves or [`crate::fine::WHEEL_MERGE_S`] pass.
    /// True while one is still going.
    pub(crate) fn drive_tempo_wheel(&mut self, ctx: &egui::Context, now: f64) -> bool {
        let Some(w) = self.tempo_ui.wheel else { return false };
        let inside = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| w.rect.contains(p));
        if inside && now - w.last <= crate::fine::WHEEL_MERGE_S {
            ctx.request_repaint_after_secs((crate::fine::WHEEL_MERGE_S - (now - w.last)).max(0.0) as f32 + 0.02);
            return true;
        }
        self.tempo_ui.wheel = None;
        self.engine.end_merge();
        false
    }

    /// A wheel nudge of the tempo in effect: `notches` of 1 BPM (`tenths` 0.1, `shift` 0.01; Shift
    /// wins when both). The result is rounded to hundredths, so clean values stay clean.
    pub fn wheel_tempo(&mut self, notches: f64, shift: bool, tenths: bool, rect: Rect, now: f64) {
        let g = governing_tempo(self);
        let step = bpm_step(shift, tenths);
        if self.tempo_ui.wheel.map(|w| w.tick) != Some(g.tick) {
            self.engine.end_merge();
        }
        self.tempo_ui.wheel = Some(Wheel { tick: g.tick, rect, last: now });
        self.set_tempo_at(g.tick, g.bpm + notches * step, Some(&format!("tempo:wheel:{}", g.tick)));
    }
}

/// While the tempo is typed or the meter popup is open, Escape and Enter belong to it: taken first
/// in the frame, before the arrangement's Escape (Select None) and Enter (Return to Zero) can.
pub fn keys(app: &mut StudioApp, ctx: &egui::Context) {
    use crate::shortcuts::{Action as A, pressed};
    if app.tempo_ui.edit.is_some() || app.tempo_ui.meter.is_some() {
        app.tempo_ui.keys = (pressed(ctx, A::ReadoutCancel), pressed(ctx, A::ReadoutApply));
    }
}

pub(crate) fn register(app: &mut StudioApp, name: &str, r: Rect) {
    app.arrange.layout.transport.insert(name.to_string(), [r.min.x, r.min.y, r.max.x, r.max.y]);
}

pub fn tempo_field(app: &mut StudioApp, ui: &mut Ui) {
    if let Some(followed) = app.followed_tempo() {
        read_only_field(app, ui, &followed);
        return;
    }
    let g = governing_tempo(app);
    let editing = app.tempo_ui.edit.is_some();
    let sense = if editing { Sense::hover() } else { Sense::click_and_drag() };
    let (r, resp) = ui.allocate_exact_size(vec2(92.0, 26.0), sense);
    register(app, "tempo", r);
    if editing {
        edit_field(app, ui, r);
        return;
    }
    let hot = resp.hovered() || resp.dragged();
    ui.painter().rect_filled(r, RADIUS, if hot { TOKENS.button_hover } else { TOKENS.bg });
    let color = if hot { TOKENS.accent } else { TOKENS.text };
    ui.painter().text(r.center(), Align2::CENTER_CENTER, format!("{:.2} BPM", g.bpm), crate::theme::mono(ui.ctx(), 13.0), color);
    let (mods, now) = ui.input(|i| (i.modifiers, i.time));
    if resp.drag_started() {
        app.engine.end_merge();
        app.tempo_ui.wheel = None;
        app.tempo_ui.drag = Some(Drag { tick: g.tick, raw: g.bpm, start: g.bpm, undo_len: app.engine.undo_history().len() });
    }
    if resp.dragged()
        && let Some(mut d) = app.tempo_ui.drag
    {
        let dy = ui.input(|i| {
            if resp.drag_started() {
                i.pointer.press_origin().zip(i.pointer.latest_pos()).map_or(0.0, |(a, b)| b.y - a.y)
            } else {
                i.pointer.delta().y
            }
        });
        let tenths = mods.command || mods.ctrl;
        let per_pt = bpm_step(mods.shift, tenths) / f64::from(PT_PER_BPM);
        d.raw = (d.raw - f64::from(dy) * per_pt).clamp(BPM_MIN, BPM_MAX);
        app.tempo_ui.drag = Some(d);
        let v = if mods.shift {
            round2(d.raw)
        } else if tenths {
            round1(d.raw)
        } else {
            d.raw.round()
        };
        app.set_tempo_at(d.tick, v, Some(&format!("tempo:drag:{}", d.tick)));
    }
    if resp.drag_stopped()
        && let Some(d) = app.tempo_ui.drag.take()
    {
        // A drag that ends where it began is no edit: take its step back. During an automation pass
        // the step also holds what the pass wrote meanwhile, so it stays (#847).
        let now = app.engine.session().tempo.tempo_at_tick(d.tick);
        let own = !crate::automation::passing(app) && app.engine.undo_history().len() == d.undo_len + 1;
        if (now - d.start).abs() < 0.005 && own {
            app.engine.undo();
        }
        app.engine.end_merge();
    }
    if resp.double_clicked() {
        app.engine.end_merge();
        // The exact tempo when it fits the field (its margins give way), else the display's
        // hundredths (the maintainer's decision, 2026-12-10).
        let font = crate::theme::mono(ui.ctx(), 13.0);
        let o = crate::widgets::value_typing::opening(ui.ctx(), edit_text_bpm(g.bpm), &format!("{:.2}", g.bpm), font, r.width());
        app.tempo_ui.edit = Some(Edit { opened: o.text.clone(), text: o.text, exact: o.exact, tick: g.tick, fresh: true });
    }
    if resp.hovered() && app.tempo_ui.drag.is_none() {
        let (notches, shift, tenths) = ui.input(|i| {
            let mut n = 0.0;
            let (mut shift, mut tenths) = (false, false);
            for e in &i.events {
                if let egui::Event::MouseWheel { unit, delta, modifiers, .. } = e {
                    let d = if delta.x.abs() > delta.y.abs() { delta.x } else { delta.y };
                    n += match unit {
                        egui::MouseWheelUnit::Point => d / 50.0,
                        _ => d,
                    };
                    shift |= modifiers.shift;
                    tenths |= modifiers.command || modifiers.ctrl;
                }
            }
            (n, shift, tenths)
        });
        if notches != 0.0 {
            app.wheel_tempo(f64::from(notches), shift, tenths, r, now);
        }
    }
    let tip = if g.tick > 0 { format!("Tempo at bar {}", g.bar) } else { "Tempo".to_string() };
    crate::help::hover(ui, &resp, crate::help::Id::TransportTempo);
    resp.on_hover_text(tempo_tip(&tip, cfg!(target_os = "macos")));
}

/// The tempo field while transit follows an external clock (ADR 0043 amendment 2026-12-07 (2) item
/// 7; clock follow slice 1): read-only whatever the transport phase, its usual 92 by 26 frame
/// without the hover fill or the drag, a 1 px `line.inset` edge and Lucide `lock` at 10 px in
/// `ink.arrow` left of the value; its hover is item 4.1's text.
fn read_only_field(app: &mut StudioApp, ui: &mut Ui, followed: &crate::midi_sync::clock_tempo::FollowedTempo) {
    const LOCK: f32 = 10.0;
    const GAP: f32 = 4.0;
    let (r, resp) = ui.allocate_exact_size(vec2(92.0, 26.0), Sense::hover());
    register(app, "tempo", r);
    let p = ui.painter();
    p.rect_filled(r, RADIUS, TOKENS.bg);
    p.rect_stroke(r, RADIUS, egui::Stroke::new(1.0, TOKENS.line_inset), egui::StrokeKind::Inside);
    let font = crate::theme::mono(ui.ctx(), 13.0);
    let text = followed.text();
    let width = p.layout_no_wrap(text.clone(), font.clone(), TOKENS.text).size().x;
    let left = r.center().x - (LOCK + GAP + width) / 2.0;
    crate::icons::paint(p, pos2(left + LOCK / 2.0, r.center().y), Icon::Lock, LOCK, TOKENS.ink_arrow);
    p.text(pos2(left + LOCK + GAP, r.center().y), Align2::LEFT_CENTER, text, font, TOKENS.text);
    resp.on_hover_text(crate::midi_sync::clock_tempo::TEMPO_FOLLOWS);
}

/// The field's tooltip: the tenths modifier is named for the platform (Cmd on macOS, Ctrl elsewhere).
pub(crate) fn tempo_tip(tip: &str, mac: bool) -> String {
    let key = if mac { "Cmd" } else { "Ctrl" };
    format!("{tip}. Drag to change, {key} for tenths, Shift for hundredths, double-click to type, wheel nudges")
}

/// The in-place field: Enter or a click elsewhere applies, Escape cancels (the one value-field
/// rule, `widgets::value_typing`, #484). The text it opened with, committed as it is, writes
/// nothing: a tempo outside the field's 20..999 (an imported 10 BPM) is not clamped by it (#778).
fn edit_field(app: &mut StudioApp, ui: &mut Ui, r: Rect) {
    use crate::widgets::value_typing::{Typing, typing};
    let Some(mut e) = app.tempo_ui.edit.take() else { return };
    let id = egui::Id::new("tempo_edit");
    let (esc, enter) = std::mem::take(&mut app.tempo_ui.keys);
    let opened = e.fresh;
    if e.fresh {
        e.fresh = false;
        select_all(ui.ctx(), id, &e.text);
    }
    let font = crate::theme::mono(ui.ctx(), 13.0);
    let side = crate::widgets::value_typing::margin(ui.ctx(), &e.text, font.clone(), r.width(), 3.0);
    let field = egui::TextEdit::singleline(&mut e.text)
        .id(id)
        .font(font)
        .margin(vec2(side, 1.0))
        .horizontal_align(egui::Align::Center)
        .vertical_align(egui::Align::Center)
        .desired_width(r.width());
    let resp = crate::chrome::field(ui, |ui| ui.put(r, field));
    let resp = match &e.exact {
        Some(exact) => resp.on_hover_text(format!("{exact} BPM")),
        None => resp,
    };
    if esc {
        return;
    }
    // Enter is taken for the field before the arrangement's handlers (`keys`); a click elsewhere
    // shows as the field letting go of the keyboard.
    let state = typing(ui, &resp, opened);
    if enter || matches!(state, Typing::Commit { .. }) {
        if e.text.trim() == e.opened.trim() {
            return;
        }
        match parse_bpm(&e.text) {
            Some(v) => {
                app.set_tempo_at(e.tick, v, None);
            }
            None => app.status.set(format!("\"{}\" is not a tempo", e.text.trim())),
        }
        return;
    }
    if state == Typing::Cancel {
        return;
    }
    app.tempo_ui.edit = Some(e);
}

/// Focus the field with all of its text selected, so typing replaces it.
fn select_all(ctx: &egui::Context, id: egui::Id, text: &str) {
    let n = text.chars().count();
    let mut st = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
    st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
    st.store(ctx, id);
    ctx.memory_mut(|m| m.request_focus(id));
}

pub fn meter_field(app: &mut StudioApp, ui: &mut Ui) {
    let (mtick, n, d) = governing_meter(app);
    let (r, resp) = ui.allocate_exact_size(vec2(40.0, 26.0), Sense::click());
    register(app, "meter", r);
    let open = app.tempo_ui.meter.is_some();
    let hot = resp.hovered() || open;
    ui.painter().rect_filled(r, RADIUS, if hot { TOKENS.button_hover } else { TOKENS.bg });
    let color = if hot { TOKENS.accent } else { TOKENS.text };
    ui.painter().text(r.center(), Align2::CENTER_CENTER, format!("{n}/{d}"), crate::theme::mono(ui.ctx(), 13.0), color);
    if resp.clicked() {
        app.tempo_ui.meter = if open { None } else { Some(MeterPopup { text: format!("{n}/{d}"), tick: mtick, fresh: true }) };
    }
    crate::help::hover(ui, &resp, crate::help::Id::TransportMeter);
    resp.on_hover_text("Meter. Click to change");
    if app.tempo_ui.meter.is_some() {
        popup(app, ui.ctx(), r);
    }
}

/// A popup button: its label as text, or an icon when `icon` is given.
pub(crate) fn small_button(ui: &mut Ui, label: &str, icon: Option<Icon>, w: f32, on: bool) -> (Rect, bool) {
    let (r, resp) = ui.allocate_exact_size(vec2(w, 24.0), Sense::click());
    let bg = if on {
        TOKENS.accent.gamma_multiply(0.35)
    } else if resp.hovered() {
        TOKENS.button_hover
    } else {
        TOKENS.button
    };
    ui.painter().rect_filled(r, RADIUS, bg);
    match icon {
        Some(i) => crate::icons::paint_in(ui.painter(), r, i, TOKENS.text),
        None => {
            ui.painter().text(r.center(), Align2::CENTER_CENTER, label, crate::theme::mono(ui.ctx(), 13.0), TOKENS.text);
        }
    }
    (r, resp.clicked())
}

fn popup(app: &mut StudioApp, ctx: &egui::Context, field: Rect) {
    let Some(mut m) = app.tempo_ui.meter.take() else { return };
    let (esc, enter) = std::mem::take(&mut app.tempo_ui.keys);
    if esc {
        return;
    }
    let current = {
        let e = app.engine.session().tempo.meter_at_tick(m.tick);
        (e.numerator, e.denominator)
    };
    let draft = parse_meter(&m.text).unwrap_or(current);
    let id = egui::Id::new("meter_edit");
    let mut apply = enter && parse_meter(&m.text).is_some();
    let mut bad = false;
    let mut rects: Vec<(String, Rect)> = Vec::new();
    let area = egui::Area::new(egui::Id::new("meter_popup")).order(egui::Order::Foreground).fixed_pos(pos2(field.min.x, field.max.y + 4.0)).show(
        ctx,
        |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                ui.horizontal(|ui| {
                    // A new area is laid out once before it takes input: ask until the field has it.
                    if m.fresh {
                        select_all(ui.ctx(), id, &m.text);
                    }
                    let resp = crate::chrome::text_field(
                        ui,
                        egui::TextEdit::singleline(&mut m.text).id(id).font(crate::theme::mono(ui.ctx(), 13.0)).desired_width(56.0),
                    );
                    if crate::widgets::value_typing::holds_keyboard(&resp) {
                        m.fresh = false;
                    }
                    rects.push(("meter_text".into(), resp.rect));
                    bad = enter && parse_meter(&m.text).is_none();
                    let (r, hit) = small_button(ui, "", Some(Icon::Minus), 24.0, false);
                    rects.push(("meter_dec".into(), r));
                    if hit {
                        m.text = format!("{}/{}", draft.0.saturating_sub(1).max(1), draft.1);
                    }
                    let (r, hit) = small_button(ui, "", Some(Icon::Plus), 24.0, false);
                    rects.push(("meter_inc".into(), r));
                    if hit {
                        m.text = format!("{}/{}", (draft.0 + 1).min(NUMERATOR_MAX), draft.1);
                    }
                });
                ui.horizontal(|ui| {
                    for den in DENOMINATORS {
                        let (r, hit) = small_button(ui, &format!("/{den}"), None, 32.0, draft.1 == den);
                        rects.push((format!("meter_den_{den}"), r));
                        if hit {
                            m.text = format!("{}/{den}", draft.0);
                        }
                    }
                    let (r, hit) = small_button(ui, "Set", None, 36.0, false);
                    rects.push(("meter_set".into(), r));
                    apply |= hit && parse_meter(&m.text).is_some();
                });
            });
        },
    );
    for (name, r) in rects {
        register(app, &name, r);
    }
    if bad {
        app.status.set(format!("\"{}\" is not a meter (1-32 over 2, 4, 8 or 16)", m.text.trim()));
    }
    if apply {
        if let Some((n, d)) = parse_meter(&m.text) {
            app.set_meter_at(m.tick, n, d);
        }
        return;
    }
    // A press outside the popup and the field closes it.
    let outside =
        ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !area.response.rect.contains(p) && !field.contains(p)));
    if outside {
        return;
    }
    app.tempo_ui.meter = Some(m);
}

#[cfg(test)]
#[path = "tempo_edit_lock_tests.rs"]
mod lock_tests;
