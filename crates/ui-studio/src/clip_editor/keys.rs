//! The audio editor's keys (ADR 0067 decision 7.1), while it has the keyboard and no text field
//! does: + and − zoom about the playhead or the standing cursor (when it is in view, else the view's center), Z zooms to
//! the clip (no range exists before slice 5), X returns, Page Up and Page Down scroll a view width,
//! Alt+Shift+Up and Alt+Shift+Down resize the pane by 20 points, Escape returns the keyboard to the
//! arrangement. Runs before the arrangement's keys, so + and − are the editor's while it is focused.

use super::MIN_H;
use crate::StudioApp;
use crate::shortcuts::{Action as A, pressed};
use crate::tokens::clip_editor as ce;

/// The zoom keys' factor: twice as close, or twice as far (the arrangement's).
pub const ZOOM_STEP: f64 = 2.0;

pub fn shortcuts(app: &mut StudioApp, ctx: &egui::Context) {
    if ctx.egui_wants_keyboard_input() || app.dialog.is_some() {
        return;
    }
    if !app.audio_editor_shown() || !app.clip_editor.active {
        return;
    }
    if pressed(ctx, A::ClipEditorLeave) {
        // A gesture first; then the keyboard goes back to the arrangement.
        if app.clip_editor.gesture.take().is_none() {
            app.clip_editor.active = false;
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
        }
        return;
    }
    let max_h = (ctx.content_rect().height() - 200.0).max(MIN_H);
    if pressed(ctx, A::ClipEditorTaller) {
        app.ui.keys.height = (app.ui.keys.height.clamp(MIN_H, max_h) + ce::PANE_RESIZE_KEY_STEP).min(max_h);
    }
    if pressed(ctx, A::ClipEditorShorter) {
        app.ui.keys.height = (app.ui.keys.height.clamp(MIN_H, max_h) - ce::PANE_RESIZE_KEY_STEP).max(MIN_H);
    }
    if app.clip_editor.clip.is_none() {
        return;
    }
    if pressed(ctx, A::ClipEditorZoomIn) {
        app.clip_editor_zoom(1.0 / ZOOM_STEP);
    }
    if pressed(ctx, A::ClipEditorZoomOut) {
        app.clip_editor_zoom(ZOOM_STEP);
    }
    if pressed(ctx, A::ClipEditorZoomToClip) {
        app.clip_editor_zoom_to_clip();
    }
    if pressed(ctx, A::ClipEditorZoomBack) {
        app.clip_editor_zoom_back();
    }
    if pressed(ctx, A::ClipEditorPageEarlier) {
        app.clip_editor_page(false);
    }
    if pressed(ctx, A::ClipEditorPageLater) {
        app.clip_editor_page(true);
    }
}

impl StudioApp {
    /// The stack's width and left edge as last drawn.
    fn clip_editor_width(&self) -> (f32, f32) {
        let w = self.clip_editor.layout.well;
        ((w[2] - w[0]).max(1.0), w[0])
    }

    /// Zoom by `factor` (below 1 zooms in) about the line drawn, the moving playhead or the standing
    /// edit cursor, when it is in view, else about the view's center (decision 7.3).
    pub fn clip_editor_zoom(&mut self, factor: f64) {
        let (width, x0) = self.clip_editor_width();
        let v = self.clip_editor.view;
        // The drawn (heard) playhead, so the anchor does not move under the zoom (ADR 0072 section 3):
        // while it plays a repeat, the one in the cycle, so a zoom never closes in on the repeat. With
        // none moving, for a muted clip or an inactive track too, the cursor that stands (#966).
        let moving = self.clip_editor.clip.filter(|_| self.clip_editor.layout.playhead_moving).and_then(|c| self.engine.session().find_clip(c));
        let at = moving
            .map_or_else(|| self.cursor(), |(_, c)| c.start.saturating_add(super::draw::folded(c, self.heard_position().saturating_sub(c.start))))
            as f64;
        let x = v.x(x0, at) - x0;
        let (anchor, ax) = if (0.0..=width).contains(&x) { (at, x) } else { (v.pos(x0, x0 + width / 2.0), width / 2.0) };
        let limits = self.clip_editor.layout.zoom_limits;
        let limits = if limits.1 > 0.0 { limits } else { (f64::MIN_POSITIVE, f64::MAX) };
        self.clip_editor.view = v.zoomed(factor, anchor, ax, limits);
        if crate::follow::changed(v.time(), self.clip_editor.view.time()) {
            self.clip_editor.hand.zoomed();
        }
    }

    /// Zoom to Clip (Z with no range, Decided 7): the clip fitted with the opening margin, a
    /// looped clip by its editable cycle (#966). The view before it is kept for X.
    pub fn clip_editor_zoom_to_clip(&mut self) {
        let Some((_, c)) = self.clip_editor.clip.and_then(|c| self.engine.session().find_clip(c)) else { return };
        let (width, _) = self.clip_editor_width();
        let mut fitted = super::draw::fitted(c, width);
        let before = self.clip_editor.view;
        let limits = self.clip_editor.layout.zoom_limits;
        if limits.1 > 0.0 {
            fitted.spp = fitted.spp.clamp(limits.0, limits.1);
        }
        if fitted != before {
            self.clip_editor.before_zoom = Some(before);
        }
        self.clip_editor.view = fitted;
        self.clip_editor.hand.resume();
    }

    /// X: back to the view before the last Zoom to Clip.
    pub fn clip_editor_zoom_back(&mut self) {
        if let Some(v) = self.clip_editor.before_zoom.take() {
            let before = std::mem::replace(&mut self.clip_editor.view, v);
            if crate::follow::changed(before.time(), v.time()) {
                self.clip_editor.hand.zoomed();
            }
        }
    }

    /// Page Up and Page Down: one view width earlier or later (decision 7.1).
    pub fn clip_editor_page(&mut self, later: bool) {
        let (width, _) = self.clip_editor_width();
        self.clip_editor.view = self.clip_editor.view.paged(width, later);
        self.clip_editor.hand.scrolled();
    }
}
