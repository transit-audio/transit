use super::*;

/// Travel position 0..1 of a level in dB for the paths that move a level without the strip's
/// fader: automation volume and send lanes, MIDI Learn's volume and send mappings, and the send
/// level bars (#357). It is the strip fader's own taper ([`fader_k`]), so all of them top out where
/// the fader does, at [`FADER_TOP_DB`] (+6 dB, as Ableton's and Logic's faders do). A stored level
/// above the top pins at 1 and keeps its value: its readout and lane text show it as it is.
pub fn db_to_k(db: f32) -> f32 {
    fader_k(db)
}

/// The inverse of [`db_to_k`]: a new edit through these paths reaches [`FADER_TOP_DB`] at most;
/// the bottom is silence.
pub fn k_to_db(k: f32) -> f32 {
    fader_db(k)
}

/// The panners for balance `b` (-1..1) on a track with `n` of them (plan 06, L10). Mono: the one
/// panner is `b`. Stereo: center keeps L hard left and R hard right; turning toward a side moves
/// the other channel's panner across, so at the end both sit on that side.
pub fn pans_for(b: f32, n: usize) -> Vec<f32> {
    let b = b.clamp(-1.0, 1.0);
    match n {
        0 => Vec::new(),
        1 => vec![b],
        _ => vec![-1.0 + 2.0 * b.max(0.0), 1.0 + 2.0 * b.min(0.0)],
    }
}

/// The balance a set of panners stands for (the inverse of [`pans_for`]).
pub fn balance_of(pan: &[f32]) -> f32 {
    match pan {
        [] => 0.0,
        [p] => *p,
        [l, r, ..] => ((l + r) / 2.0).clamp(-1.0, 1.0),
    }
}

/// The balance `b` reads back as once set on `panners` panners: `b` itself on a mono track, and on
/// a stereo one the balance of [`pans_for`], which between L25 and R25 can be off by an `f32` step
/// or more (R14 is stored as 0.13999999: the moving panner, -0.72, is held more coarsely than the
/// balance).
pub fn stored_balance(b: f32, panners: usize) -> f32 {
    if panners < 2 { b } else { balance_of(&pans_for(b, panners)) }
}

/// A fader position (0 at the bottom, 1 at the top) on the design's one taper
/// (`widgets::fader::taper`), shared by the strip's fader, its scale and its meter.
pub(crate) fn fader_k(db: f32) -> f32 {
    1.0 - crate::widgets::fader::taper(db)
}

/// The top of the design taper (+6 dB): the strip's fader, its gain field and its wheel stop
/// here, as Ableton's and Logic's do, and so do automation lanes, MIDI Learn and send levels
/// (#357). A higher gain stored before (an old session, the control channel) still reads
/// truthfully, with the cap pinned at the top of the travel, and is never rewritten until edited.
pub(crate) const FADER_TOP_DB: f32 = match crate::tokens::fader::TAPER[0].0 {
    Some(db) => db,
    None => 0.0,
};

/// The gain at a fader position (the inverse of [`fader_k`]); the bottom is silence.
pub(crate) fn fader_db(k: f32) -> f32 {
    let db = crate::widgets::fader::db_at(1.0 - k.clamp(0.0, 1.0));
    if db.is_finite() { db.max(fine::DB_MIN) } else { fine::DB_MIN }
}

/// A number under a control that is also a way in: double-click types a value in its place,
/// the wheel nudges it, Alt-click and Ctrl-click reset it.
pub(super) struct Readout {
    pub(super) target: Target,
    /// Tells apart two readouts of one control (a strip's and the device chain's).
    pub(super) salt: u64,
    /// Where the text is laid out, and where the pointer hits it.
    pub(super) draw: Rect,
    pub(super) hit: Rect,
    pub(super) text: String,
    /// The value the field's exact text is built from when it opens (never on a frame without a
    /// field: the pan's shortest-text search is not free), not the rounded `text`.
    pub(super) exact: Exact,
    pub(super) font: FontId,
    pub(super) color: Color32,
    pub(super) align: Align2,
    /// Also drag it like the control (a send's number).
    pub(super) drag: bool,
    /// A plain click opens the field (the gain field, a knob's value); otherwise a double-click.
    pub(super) click_to_type: bool,
}

/// The horizontal margin inside a readout's field, at most (`mixer::edit_field`).
pub(super) const FIELD_MARGIN: f32 = 3.0;

/// The value a readout's field writes exactly when it opens: a level in dB or a balance with the
/// number of panners that hold it.
#[derive(Debug, Clone, Copy)]
pub(super) enum Exact {
    Db(f32),
    Pan { b: f32, panners: usize },
}

impl Exact {
    /// The exact text (`fine::edit_text_db`, `fine::edit_text_pan`).
    pub(super) fn text(self) -> String {
        match self {
            Exact::Db(db) => fine::edit_text_db(db),
            Exact::Pan { b, panners } => fine::edit_text_pan(b, panners),
        }
    }
}

pub(super) fn readout(app: &mut StudioApp, ui: &mut Ui, p: &egui::Painter, clip: Rect, ro: Readout) {
    let id = ui.id().with(("readout", ro.target.salt(), ro.salt));
    if app.mixer.edit.as_ref().is_some_and(|e| e.target == ro.target && e.salt == ro.salt) {
        // In the Devices row, wholly outside the lane (by scrolling or a narrower window) the field is not drawn and its draft (the
        // edit) is discarded (`devices_row::outside_lane`). The Mixer keeps its draft.
        if app.mixer.in_devices_row && crate::devices_row::outside_lane(ro.draw, clip) {
            app.mixer.edit = None;
            return;
        }
        edit_field(app, ui, ro.draw, id.with("edit"), ro.font);
        return;
    }
    let sense = if ro.drag { Sense::click_and_drag() } else { Sense::click() };
    let resp = ui.interact(ro.hit.intersect(clip), id, sense);
    let color = if resp.hovered() { TOKENS.accent } else { ro.color };
    let at = ro.align.pos_in_rect(&ro.draw.shrink2(vec2(2.0, 0.0)));
    p.with_clip_rect(ro.draw.intersect(clip)).text(
        at + if ro.align == Align2::RIGHT_CENTER { vec2(0.0, -1.0) } else { vec2(0.0, 0.0) },
        ro.align,
        &ro.text,
        ro.font.clone(),
        color,
    );
    control(app, ui, &resp, ro.target, 1.0, ro.drag, false);
    let plain = ui.input(|i| !(i.modifiers.alt || i.modifiers.ctrl || i.modifiers.command));
    if resp.double_clicked() || (ro.click_to_type && resp.clicked() && plain) {
        // The exact text when it fits the field's box (`edit_field`: the readout's width), else the
        // readout's own text (the maintainer's decision, 2026-12-10).
        let opening = crate::widgets::value_typing::opening(ui.ctx(), ro.exact.text(), &ro.text, ro.font.clone(), ro.draw.width());
        app.mixer.edit = Some(fine::ReadoutEdit::open(ro.target, ro.salt, opening));
    }
}

/// What a fader, knob or send level does with the pointer, the wheel and the keyboard:
/// - drag moves it (Shift: ten times finer); a slow drag snaps to a mark;
/// - double-click (`dbl_reset`), Alt-click, Ctrl-click and Delete reset it (0 dB, or center);
/// - the wheel nudges it, and the nudges of one gesture are one undo step.
pub(super) fn control(app: &mut StudioApp, ui: &Ui, resp: &egui::Response, t: Target, height: f32, drag: bool, dbl_reset: bool) {
    let (mods, now) = ui.input(|i| (i.modifiers, i.time));
    if resp.hovered() || resp.dragged() {
        app.mixer.hover = Some(t);
        app.mixer.wheel_taken = true;
    }
    if (resp.clicked() && (mods.alt || mods.ctrl || mods.command)) || (dbl_reset && crate::widgets::reset_click(resp)) {
        app.reset_control(t);
        return;
    }
    if drag {
        if resp.drag_started() {
            // Refused beside a take that may be shifted: no gesture, so the drag moves nothing.
            begin_drag(app, t, height);
        }
        if resp.dragged()
            && let Some(mut g) = app.mixer.gesture.filter(|g| g.target == t)
        {
            let (step, now_delta) = ui.input(|i| {
                let d = if resp.drag_started() {
                    i.pointer.press_origin().zip(i.pointer.latest_pos()).map_or(vec2(0.0, 0.0), |(a, b)| b - a)
                } else {
                    i.pointer.delta()
                };
                (d, i.pointer.delta().length())
            });
            let ratio = if mods.shift { fine::FINE } else { 1.0 };
            let per_px = match t {
                Target::Fader(_) => -step.y / g.height,
                Target::Send(..) => (step.x - step.y) / 150.0,
                Target::Pan(_) => -step.y / 100.0,
                Target::SendPan(..) => (step.x - step.y) / 100.0,
            };
            let (lo, hi) = if t.is_pan() { (-1.0, 1.0) } else { (0.0, 1.0) };
            g.raw = (g.raw + per_px * ratio).clamp(lo, hi);
            app.mixer.gesture = Some(g);
            let slow = now_delta < fine::SLOW_PT && !mods.shift;
            let v = match t {
                Target::Pan(_) | Target::SendPan(..) if slow => fine::snap_pan(g.raw),
                Target::Pan(_) | Target::SendPan(..) => g.raw,
                Target::Fader(_) => {
                    let db = fader_db(g.raw);
                    if slow { fine::snap_db(db, &fine::DB_MARKS) } else { db }
                }
                Target::Send(..) => {
                    let db = k_to_db(g.raw);
                    if slow { fine::snap_db(db, &fine::SEND_MARKS) } else { db }
                }
            };
            let _ = app.set_value_merged(t, v, None);
        }
        if resp.drag_stopped() && app.mixer.gesture.is_some_and(|g| g.target == t) {
            app.mixer.gesture = None;
            if let Target::Fader(id) = t {
                crate::automation::grab::end(app, id);
            }
        }
    }
    if resp.hovered() && app.mixer.gesture.is_none() {
        let in_row = app.mixer.in_devices_row;
        let (notches, shift) = ui.input(|i| {
            let mut n = 0.0;
            let mut shift = false;
            for e in &i.events {
                if let egui::Event::MouseWheel { unit, delta, modifiers, .. } = e {
                    // In the Devices row a horizontal gesture or Shift and the wheel scrolls the
                    // row, never the value (ADR 0057 14.7, decided 2026-12-02).
                    if in_row && (modifiers.shift || delta.x.abs() > delta.y.abs()) {
                        continue;
                    }
                    let d = if delta.x.abs() > delta.y.abs() { delta.x } else { delta.y };
                    n += match unit {
                        egui::MouseWheelUnit::Point => d / 50.0,
                        _ => d,
                    };
                    shift |= modifiers.shift;
                }
            }
            (n, shift)
        });
        if notches != 0.0 {
            app.wheel_nudge(t, notches, shift, resp.rect, now);
        }
    }
}

/// A drag of the mixer control `t` begins (`height`: the fader's height in points): the gesture is
/// taken, unless writing it beside a take that may be shifted is refused (ADR 0073 Part 4 as amended
/// for v0.8.0), before anything changes. Returns whether it began.
pub(crate) fn begin_drag(app: &mut StudioApp, t: Target, height: f32) -> bool {
    let (track, _) = crate::automation::Lane::of_target(t);
    if app.refuse_shifted_write(track, None) {
        return false;
    }
    // A write pass (slice 7) holds one undo step for the pass and the drags in it.
    if !crate::automation::passing(app) {
        app.engine.end_merge();
    }
    app.mixer.wheel = None;
    let raw = app.shown_value(t).map_or(0.0, |v| match t {
        Target::Pan(_) | Target::SendPan(..) => v,
        Target::Fader(_) => fader_k(v),
        Target::Send(..) => db_to_k(v),
    });
    app.mixer.gesture = Some(MixGesture { target: t, raw, height });
    // A Volume fader's drag in Touch or Latch is a grab (the grab rule): its origin is what
    // the stage applies where it takes over, not the value shown at the heard playhead.
    if let Target::Fader(id) = t {
        crate::automation::grab::begin(app, id, fader_db(raw));
    }
    true
}
