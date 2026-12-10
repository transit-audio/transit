//! The audio editor's header strip (ADR 0067 decision 4.2): the Editor, Mixer and Devices tabs, a
//! divider, the clip's color chip, its name in `label.hero` and the file line in
//! `readout.display`; at the right the Snap menu and Zoom to Clip. A narrow strip gives way in the
//! record's order ([`super::geometry::fit_header`]); every elided text is whole in its tooltip and
//! accessible name. The chip and the name are a display in 3a (their editing lands with 3b).

use super::format::{self, Known};
use super::geometry;
use super::{Layout, source_path};
use crate::StudioApp;
use crate::arrange::r4;
use crate::keys::Snap;
use crate::theme::TOKENS;
use crate::tokens::{self, layout as tl};
use crate::widgets;
use egui::{Align2, Rect, Sense, Stroke, StrokeKind, Ui, WidgetInfo, WidgetType, pos2, vec2};
use transit_audio_io::FormatState;
use transit_model::{Clip, Source};

/// The Zoom to Clip button's side (Lucide `scan`).
pub const ZOOM_BUTTON: f32 = 26.0;
/// The color chip's side.
pub const CHIP: f32 = 10.0;
/// Between the header's items.
pub const GAP: f32 = 8.0;

/// What the header needs of the open clip.
pub struct Shown<'a> {
    pub clip: &'a Clip,
    pub color: egui::Color32,
    pub source: Option<&'a Source>,
    /// The source's audio is missing from the session.
    pub missing: bool,
    pub disk: bool,
}

/// The format the editor knows for `src`, asking the worker for it the first time (step 3a0): a
/// header read off the UI thread through an opener in this app's file access.
pub fn known(app: &mut StudioApp, src: &Source, missing: bool) -> (String, String) {
    let session_rate = app.engine.session().sample_rate.hz();
    if src.unsaved {
        return (format::format_text(Known::Unsaved, src.channels, src.sample_rate, session_rate), "unsaved".into());
    }
    if missing {
        return (format::format_text(Known::Missing, src.channels, src.sample_rate, session_rate), "missing".into());
    }
    let Some(path) = source_path(app, src) else {
        return (format::format_text(Known::Unknown, src.channels, src.sample_rate, session_rate), "unknown".into());
    };
    let key = (src.id, path.clone());
    if app.clip_editor.probes.state(&key).is_none() {
        let ext = std::path::Path::new(&path).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
        let open = path.clone();
        app.clip_editor.probes.request(
            key.clone(),
            ext.as_deref(),
            Box::new(move || Ok(Box::new(std::fs::File::open(open)?) as Box<dyn transit_audio_io::ReadSeek>)),
        );
    }
    let (known, name) = match app.clip_editor.probes.state(&key) {
        Some(FormatState::Known(info)) => (format::format_text(Known::Format(info), src.channels, src.sample_rate, session_rate), "known"),
        Some(FormatState::Unknown(_)) => (format::format_text(Known::Unknown, src.channels, src.sample_rate, session_rate), "unknown"),
        _ => (format::format_text(Known::Pending, src.channels, src.sample_rate, session_rate), "pending"),
    };
    (known, name.into())
}

/// Paints the header band `r` and its controls; `shown` is the open clip (none: the empty Editor).
pub fn draw(app: &mut StudioApp, ui: &mut Ui, r: Rect, shown: Option<Shown<'_>>, l: &mut Layout) {
    let t = &TOKENS;
    let p = ui.painter();
    p.rect_filled(r, 0.0, t.bg_titlebar);
    p.line_segment([pos2(r.min.x, r.max.y - 0.5), pos2(r.max.x, r.max.y - 0.5)], Stroke::new(1.0, t.line));
    l.header = r4(r);
    let band = Rect::from_center_size(r.center(), vec2(r.width(), crate::keys::HEADER_H));
    let (x, tabs, clicked) = crate::keys::view::switcher(ui, band, [true, false, false], Sense::CLICK);
    l.tabs = tabs;
    match clicked {
        // The active Editor tab closes the Editor, back to the panes under it.
        Some(0) => app.close_clip_editor(),
        Some(which) => {
            app.close_clip_editor();
            if which == 1 {
                app.ui.show_mixer = true;
            } else {
                app.ui.show_devices = true;
            }
        }
        None => {}
    }
    let Some(shown) = shown else { return };
    let p = ui.painter();
    p.line_segment([pos2(x + GAP, r.min.y + 8.0), pos2(x + GAP, r.max.y - 8.0)], Stroke::new(1.0, t.line));
    let chip = Rect::from_min_size(pos2(x + 2.0 * GAP + 1.0, r.center().y - CHIP / 2.0), vec2(CHIP, CHIP));
    p.rect_filled(chip, crate::theme::RADIUS_SM, shown.color);
    let resp = ui.interact(chip, ui.id().with("clip_editor_chip"), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Other, true, "Clip color"));
    crate::help::hover(ui, &resp, crate::help::Id::ClipEditorHeader);
    l.chip = Some(r4(chip));

    // Right to left: Zoom to Clip, then the Snap menu.
    let right = r.max.x - GAP;
    let snap_text = crate::grid::label(app.engine.session(), app.clip_editor.view.spp, &app.arrange.grid).replace("Adaptive", "Auto");
    let snap_w = widgets::role_size(p, &tokens::VALUE, &snap_text).x + 6.0 + 6.0 + 10.0 + 6.0;

    // The file line: `file name · format · length`, `· disk` for a disk-backed source.
    let (file_name, rest) = match shown.source {
        Some(src) => {
            let (fmt, probe) = known(app, src, shown.missing);
            l.format = fmt.clone();
            l.probe = probe;
            let length = format::length_text(src.frames, src.sample_rate);
            (super::file_name(src), format::rest_text(&fmt, &length, shown.disk))
        }
        None => (String::new(), String::new()),
    };
    let name = if shown.clip.name.is_empty() { file_name.clone() } else { shown.clip.name.clone() };
    let p = ui.painter();
    let hero = |s: &str| widgets::role_size(p, &tokens::LABEL_HERO, s).x;
    let display = |s: &str| widgets::role_size(p, &tokens::READOUT_DISPLAY, s).x;
    let room_left = chip.max.x + GAP;
    let room = right - snap_w - GAP - room_left;
    let fit = geometry::fit_header(room, GAP, ZOOM_BUTTON, &name, &file_name, &rest, &hero, &display);
    let full_file = if file_name.is_empty() { String::new() } else { format!("{file_name} · {rest}") };
    l.name_full = name.clone();
    l.file_full = full_file.clone();
    l.name = fit.name.clone();
    l.file = fit.file.clone();

    let mut x = room_left;
    if !fit.name.is_empty() {
        let nr = widgets::role_text(ui.painter(), &tokens::LABEL_HERO, &fit.name, t.text, Align2::LEFT_CENTER, pos2(x, r.center().y));
        let resp = ui.interact(nr, ui.id().with("clip_editor_name"), Sense::hover()).on_hover_text(&name);
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, format!("Clip, {name}")));
        crate::help::hover(ui, &resp, crate::help::Id::ClipEditorHeader);
        l.name_rect = Some(r4(nr));
        x = nr.max.x + GAP;
    }
    if let Some(file) = &fit.file {
        let fr = widgets::role_text(ui.painter(), &tokens::READOUT_DISPLAY, file, t.text_faint, Align2::LEFT_CENTER, pos2(x, r.center().y));
        let resp = ui.interact(fr, ui.id().with("clip_editor_file"), Sense::hover()).on_hover_text(&full_file);
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, format!("File, {full_file}")));
        crate::help::hover(ui, &resp, crate::help::Id::ClipEditorFormat);
        l.file_rect = Some(r4(fr));
    }

    // The Snap menu, then Zoom to Clip at the right edge: registered in that order, so Tab moves
    // from Snap to Zoom to Clip (decision 7.4).
    let zoom_rect =
        fit.zoom.then(|| Rect::from_min_size(pos2(right - ZOOM_BUTTON, r.center().y - ZOOM_BUTTON / 2.0), vec2(ZOOM_BUTTON, ZOOM_BUTTON)));
    let rx = zoom_rect.map_or(right, |b| b.min.x - GAP);
    let snap =
        Rect::from_min_max(pos2(rx - snap_w, r.center().y - tl::DENSE_CONTROL_HEIGHT / 2.0), pos2(rx, r.center().y + tl::DENSE_CONTROL_HEIGHT / 2.0));
    snap_menu(app, ui, snap, &snap_text, l);
    if let Some(b) = zoom_rect {
        let resp = ui.interact(b, ui.id().with("clip_editor_zoom_to_clip"), Sense::click());
        let p = ui.painter();
        if resp.hovered() {
            p.rect_filled(b, tokens::radius::CONTROL, t.button_hover);
        }
        crate::icons::paint(p, b.center(), crate::icons::Icon::Scan, 14.0, t.text_muted);
        resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Zoom to Clip"));
        let resp = resp.on_hover_text(format!("Zoom to Clip ({})", crate::shortcuts::label(crate::shortcuts::Action::ClipEditorZoomToClip)));
        crate::help::hover(ui, &resp, crate::help::Id::ClipEditorZoomToClip);
        if resp.clicked() {
            app.clip_editor_zoom_to_clip();
        }
        l.zoom_button = Some(r4(b));
        l.zoom_id = Some(resp.id);
    }
}

/// The Snap menu: it shows and sets the arrangement's grid (ADR 0067 decision 7.1), never gives way.
fn snap_menu(app: &mut StudioApp, ui: &mut Ui, b: Rect, text: &str, l: &mut Layout) {
    let t = &TOKENS;
    let resp = ui.interact(b, ui.id().with("clip_editor_snap"), Sense::click());
    let p = ui.painter();
    let edge = if resp.hovered() { t.line_strong } else { t.line };
    p.rect(b, tokens::radius::CONTROL, t.surface_inset, Stroke::new(1.0, edge), StrokeKind::Inside);
    widgets::role_text(p, &tokens::VALUE, text, t.text, Align2::LEFT_CENTER, pos2(b.min.x + 6.0, b.center().y));
    let c = pos2(b.max.x - 9.0, b.center().y);
    p.add(egui::Shape::convex_polygon(
        vec![pos2(c.x - 3.0, c.y - 1.5), pos2(c.x + 3.0, c.y - 1.5), pos2(c.x, c.y + 2.0)],
        t.text_faint,
        Stroke::NONE,
    ));
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::ComboBox, true, format!("Snap, {text}")));
    let resp = resp.on_hover_text(format!(
        "Snap: the arrangement's grid, which a ruler click snaps to; Shift clicks without snapping ({} toggles snapping)",
        crate::shortcuts::label(crate::shortcuts::Action::GridSnap)
    ));
    crate::help::hover(ui, &resp, crate::help::Id::ClipEditorSnap);
    l.snap = r4(b);
    l.snap_id = Some(resp.id);
    l.snap_text = text.to_string();
    let current = Snap::of(&app.arrange.grid);
    let cue_hidden = l.cue_hidden;
    crate::chrome_pick::dropdown(&resp).width(120.0).show(|ui| {
        for snap in Snap::ALL {
            if crate::menus::check_button(ui, Some(snap) == current, snap.label()).clicked() {
                snap.apply(&mut app.arrange.grid);
                ui.close();
            }
        }
        if cue_hidden {
            ui.label("Cue flags hidden: the pane is too short");
        }
    });
}
